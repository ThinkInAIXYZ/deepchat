use dim_agent_capabilities::file_storage::{
    AddRoot, Bytes, EntryKind, FileError, FileStorage, FileStoragePlugin, FileStorageRoots,
    ImportRequest, MentionsRequest, Name, NamedRoot, PathRequest, Permissions, ReadRequest,
    RemoveTarget, RootId, RootRef, StatKind, UpdateRequest, WORKSPACE_ROOT, WorkspaceBoundary,
    WorkspaceEditRequest, WorkspaceResolveRequest, WorkspaceResolveRootInput, WorkspaceToolRequest,
    WorkspaceWriteRequest, WriteRequest,
};
use dim_agent_capabilities::host_platform::FileToolBoundary;
use dim_agent_capabilities::workspace_tools::file_reads::TextFileBinding;
use dim_agent_capabilities::workspace_tools::files::WriteBindingInput;
use rutis::host::{BoxFuture, CtxHost, FiberState, FiberView};
use rutis::{Ctx, Plugin};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let directory = std::env::temp_dir()
            .join("dim-file-storage-flow")
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(directory.join("authorized")).unwrap();
        Self(directory.canonicalize().unwrap())
    }
    fn root(&self) -> PathBuf {
        self.0.join("authorized")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Consumer {
    captured: Arc<OnceLock<Arc<FileStorage>>>,
}
impl Plugin for Consumer {
    type Deps = (Arc<FileStorage>,);
    fn name(&self) -> &str {
        "test.file-storage-consumer"
    }
    async fn apply(&self, _: &Ctx, (storage,): Self::Deps) -> rutis::Result {
        assert!(self.captured.set(storage).is_ok());
        Ok(())
    }
}

async fn mount(path: PathBuf) -> (Ctx, FiberView, Arc<FileStorage>, Arc<FileStorageRoots>) {
    let root = Ctx::root().unwrap();
    let plugin = root.plugin(FileStoragePlugin::new(vec![path]));
    let captured = Arc::new(OnceLock::new());
    let consumer = root.plugin(Consumer {
        captured: captured.clone(),
    });
    let mut status = consumer.watch();
    while status.borrow().state != FiberState::Active {
        assert_ne!(
            status.borrow().state,
            FiberState::Failed,
            "{:?}",
            *status.borrow()
        );
        status.changed().await.unwrap();
    }
    let storage = captured.get().unwrap().clone();
    let roots = root.get::<FileStorageRoots>().unwrap();
    (root, plugin, storage, roots)
}

fn source(
    chunks: Vec<Option<&'static [u8]>>,
) -> impl Fn() -> BoxFuture<'static, Result<Option<Bytes>, FileError>> {
    let chunks = std::sync::Arc::new(std::sync::Mutex::new(chunks.into_iter()));
    move || {
        let chunk = chunks.lock().unwrap().next().flatten();
        Box::pin(async move { Ok(chunk.map(Bytes::new)) })
    }
}

fn whole(
    bytes: &[u8],
) -> impl Fn(Option<Bytes>) -> BoxFuture<'static, Result<Option<Bytes>, FileError>> {
    let bytes = bytes.to_vec();
    move |_| {
        let bytes = bytes.clone();
        Box::pin(async move { Ok(Some(Bytes::new(bytes))) })
    }
}

fn rejected() -> impl Fn(Option<Bytes>) -> BoxFuture<'static, Result<Option<Bytes>, FileError>> {
    move |_| Box::pin(async { Err(FileError::rejected("conflict", "revision moved")) })
}

async fn root_of(storage: &FileStorage, roots: &FileStorageRoots, root: &Path) -> (usize, PathBuf) {
    let added = roots
        .add_root(AddRoot {
            path: root.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let path = storage
        .root_path(RootRef { root: added.root })
        .await
        .unwrap()
        .path;
    (added.root, PathBuf::from(path))
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn the_face_reads_writes_updates_lists_and_removes() {
    run_the_face_reads_writes_updates_lists_and_removes().await;
}

async fn run_the_face_reads_writes_updates_lists_and_removes() {
    let directory = Directory::new();
    let root = directory.root();
    let (ctx, _plugin, storage, roots) = mount(root.clone()).await;
    let (_index, path) = root_of(&storage, &roots, &root).await;
    assert_eq!(path, root);

    let document = path.join("document.json");
    let written = storage
        .write(
            &ctx,
            WriteRequest {
                path: text(&document),
                permissions: Permissions::Preserve,
            },
            source(vec![Some(b"{\"a\":"), Some(b"1}")]),
        )
        .await
        .unwrap();
    assert_eq!(written.size, 7);

    let whole_document = storage
        .read(ReadRequest {
            path: text(&document),
            offset: None,
            length: None,
        })
        .await
        .unwrap();
    assert_eq!(whole_document.size, 7);
    assert!(whole_document.eof);
    assert_eq!(whole_document.data.unwrap().decode().unwrap(), b"{\"a\":1}");

    let stat = storage
        .stat(PathRequest {
            path: text(&document),
        })
        .await
        .unwrap();
    assert_eq!(stat.kind, StatKind::File);
    assert_eq!(stat.size, 7);

    let page = storage
        .read(ReadRequest {
            path: text(&document),
            offset: Some(5),
            length: Some(2),
        })
        .await
        .unwrap();
    assert_eq!(page.data.unwrap().decode().unwrap(), b"1}".to_vec());
    assert!(page.eof);
    let empty = storage
        .read(ReadRequest {
            path: text(&document),
            offset: Some(7),
            length: Some(2),
        })
        .await
        .unwrap();
    assert!(empty.eof);
    assert!(empty.data.unwrap().decode().unwrap().is_empty());
    assert!(matches!(
        storage
            .read(ReadRequest {
                path: text(&document),
                offset: Some(8),
                length: Some(1),
            })
            .await,
        Err(FileError::Invalid { .. })
    ));

    let missing = storage
        .read(ReadRequest {
            path: text(&path.join("nothing.json")),
            offset: None,
            length: None,
        })
        .await
        .unwrap();
    assert!(missing.data.is_none());

    let updated = storage
        .update(
            &ctx,
            UpdateRequest {
                path: text(&document),
            },
            whole(b"{\"a\":2}"),
        )
        .await
        .unwrap();
    assert!(updated.applied);
    let unchanged = storage
        .update(
            &ctx,
            UpdateRequest {
                path: text(&document),
            },
            rejected(),
        )
        .await;
    assert!(matches!(unchanged, Err(FileError::Rejected { .. })));
    assert_eq!(
        storage
            .read(ReadRequest {
                path: text(&document),
                offset: None,
                length: None,
            })
            .await
            .unwrap()
            .data
            .unwrap()
            .decode()
            .unwrap(),
        b"{\"a\":2}"
    );
    let skipped = storage
        .update(
            &ctx,
            UpdateRequest {
                path: text(&path.join("new.json")),
            },
            |_| Box::pin(async { Ok(None) }),
        )
        .await
        .unwrap();
    assert!(!skipped.applied);
    assert!(!path.join("new.json").exists(), "None creates nothing");

    let directory_path = path.join("a/b/c");
    storage
        .create_directory(PathRequest {
            path: text(&directory_path),
        })
        .await
        .unwrap();
    assert!(directory_path.is_dir());
    assert_eq!(
        storage
            .stat(PathRequest {
                path: text(&directory_path)
            })
            .await
            .unwrap()
            .kind,
        StatKind::Directory
    );

    storage
        .write(
            &ctx,
            WriteRequest {
                path: text(&path.join("a/b/c/entry.bin")),
                permissions: Permissions::Preserve,
            },
            source(vec![Some(b"x")]),
        )
        .await
        .unwrap();
    let listing = storage
        .list(PathRequest {
            path: text(&path.join("a/b/c")),
        })
        .await
        .unwrap();
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].name, Name::new("entry.bin"));
    assert_eq!(listing.entries[0].kind, EntryKind::File);

    storage
        .remove(
            &ctx,
            RemoveTarget::Entry {
                parent: text(&path.join("a/b/c")),
                name: Name::new("entry.bin"),
            },
        )
        .await
        .unwrap();
    assert!(!path.join("a/b/c/entry.bin").exists());
    storage
        .remove(
            &ctx,
            RemoveTarget::Path {
                path: text(&path.join("a")),
            },
        )
        .await
        .unwrap();
    assert!(!path.join("a").exists());

    let missing_source = storage
        .import(
            &ctx,
            ImportRequest {
                path: text(&path.join("imported.bin")),
                source: "/definitely/not/here".into(),
                max_bytes: 1024,
                permissions: Permissions::Preserve,
            },
        )
        .await;
    assert!(matches!(missing_source, Err(FileError::Invalid { .. })));

    let host_source = directory.0.join("source.bin");
    fs::write(&host_source, b"host bytes").unwrap();
    let imported = storage
        .import(
            &ctx,
            ImportRequest {
                path: text(&path.join("imported.bin")),
                source: text(&host_source),
                max_bytes: 1024,
                permissions: Permissions::Preserve,
            },
        )
        .await
        .unwrap();
    assert_eq!(imported.size, 10);
    assert_eq!(fs::read(path.join("imported.bin")).unwrap(), b"host bytes");
}

#[cfg(windows)]
#[test]
fn file_storage_flow() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a test runtime");
    runtime.block_on(async {
        run_the_face_reads_writes_updates_lists_and_removes().await;
    });
}

struct Caller(Arc<OnceLock<Ctx>>);
impl Plugin for Caller {
    type Deps = ();
    fn name(&self) -> &str {
        "test.file-storage-caller"
    }
    async fn apply(&self, ctx: &Ctx, _: Self::Deps) -> rutis::Result {
        let _ = self.0.set(ctx.clone());
        Ok(())
    }
}

#[tokio::test]
async fn a_queued_update_cancelled_with_its_caller_leaves_the_file_unchanged() {
    let directory = Directory::new();
    let root = directory.root();
    let (ctx, _plugin, storage, roots) = mount(root.clone()).await;
    let (_index, path) = root_of(&storage, &roots, &root).await;
    let captured = Arc::new(OnceLock::new());
    let _caller_view = ctx.plugin(Caller(captured.clone()));
    while captured.get().is_none() {
        tokio::task::yield_now().await;
    }
    let caller = captured.get().unwrap().clone();
    let target = path.join("queued.json");

    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let entered = std::sync::Arc::new(std::sync::Mutex::new(Some(entered)));
    let first_caller = caller.clone();
    let first_path = text(&target);
    let writer = storage.clone();
    let first = tokio::spawn(async move {
        writer
            .write(
                &first_caller,
                WriteRequest {
                    path: first_path,
                    permissions: Permissions::Preserve,
                },
                move || {
                    let entered = entered.clone();
                    Box::pin(async move {
                        if let Some(entered) = entered.lock().unwrap().take() {
                            let _ = entered.send(());
                        }
                        std::future::pending().await
                    })
                },
            )
            .await
    });
    entered_rx.await.unwrap();

    let queued = storage.update(
        &caller,
        UpdateRequest {
            path: text(&target),
        },
        whole(b"queued"),
    );
    tokio::pin!(queued);
    tokio::select! {
        result = &mut queued => panic!("the update did not wait: {result:?}"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
    }
    caller.dispose_self().unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), queued)
        .await
        .unwrap();
    assert!(
        matches!(result, Err(FileError::Cancelled { .. })),
        "{result:?}"
    );
    assert!(!target.exists());
    first.abort();
}

#[tokio::test]
async fn a_source_chunk_above_eight_mebibytes_is_too_large() {
    let directory = Directory::new();
    let root = directory.root();
    let (ctx, _plugin, storage, roots) = mount(root.clone()).await;
    let (_index, path) = root_of(&storage, &roots, &root).await;
    let target = path.join("oversized.bin");
    let chunk = vec![1u8; 8 * 1024 * 1024 + 1];
    let result = storage
        .write(
            &ctx,
            WriteRequest {
                path: text(&target),
                permissions: Permissions::Preserve,
            },
            move || {
                let chunk = chunk.clone();
                Box::pin(async move {
                    Ok(Some(dim_agent_capabilities::file_storage::Bytes::new(
                        chunk,
                    )))
                })
            },
        )
        .await;
    assert!(
        matches!(result, Err(FileError::TooLarge { .. })),
        "{result:?}"
    );
    assert!(!target.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn token_cancelled_file_operations_cancel_cleanly_and_do_not_leak_tasks() {
    let directory = Directory::new();
    let root = directory.root();
    let (ctx, _plugin, storage, roots) = mount(root.clone()).await;
    let (_index, path) = root_of(&storage, &roots, &root).await;
    let target = path.join("token-ops.json");

    let cancelled = tokio_util::sync::CancellationToken::new();
    cancelled.cancel();
    let refused = FileStorage::update_with_cancel(
        &storage,
        &cancelled,
        UpdateRequest {
            path: text(&target),
        },
        whole(b"never-written"),
    )
    .await;
    assert!(
        matches!(refused, Err(FileError::Cancelled { .. })),
        "{refused:?}"
    );
    assert!(!target.exists());

    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let entered = Arc::new(std::sync::Mutex::new(Some(entered)));
    let (release, release_rx) = tokio::sync::oneshot::channel::<()>();
    let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
    let hold_token = tokio_util::sync::CancellationToken::new();
    let holder_path = text(&target);
    let writer = storage.clone();
    let holder_cancel = hold_token.clone();
    let holder = tokio::spawn(async move {
        FileStorage::write_with_cancel(
            &writer,
            &holder_cancel,
            WriteRequest {
                path: holder_path,
                permissions: Permissions::Preserve,
            },
            move || {
                let entered = entered.clone();
                let release_rx = release_rx.clone();
                Box::pin(async move {
                    if let Some(entered) = entered.lock().unwrap().take() {
                        let _ = entered.send(());
                    }
                    if let Some(rx) = release_rx.lock().await.take() {
                        let _ = rx.await;
                    }
                    Err(FileError::cancelled())
                })
            },
        )
        .await
    });
    entered_rx.await.unwrap();

    let wait_cancel = tokio_util::sync::CancellationToken::new();
    let queued = FileStorage::update_with_cancel(
        &storage,
        &wait_cancel,
        UpdateRequest {
            path: text(&target),
        },
        whole(b"cancelled-waiter"),
    );
    tokio::pin!(queued);
    tokio::select! {
        result = &mut queued => panic!("the update did not wait: {result:?}"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
    }
    wait_cancel.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), queued)
        .await
        .unwrap();
    assert!(
        matches!(result, Err(FileError::Cancelled { .. })),
        "{result:?}"
    );
    let _ = release.send(());
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), holder)
        .await
        .unwrap();
    assert!(!target.exists());

    let live = tokio_util::sync::CancellationToken::new();
    let metrics = tokio::runtime::Handle::current().metrics();
    FileStorage::write_with_cancel(
        &storage,
        &live,
        WriteRequest {
            path: text(&target),
            permissions: Permissions::Preserve,
        },
        source(vec![Some(b"seed"), None]),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let baseline = metrics.num_alive_tasks();

    for round in 0..40u32 {
        let payload = format!("round-{round}").into_bytes();
        FileStorage::update_with_cancel(
            &storage,
            &live,
            UpdateRequest {
                path: text(&target),
            },
            move |_| {
                let payload = payload.clone();
                Box::pin(async move { Ok(Some(Bytes::new(payload))) })
            },
        )
        .await
        .unwrap();
    }
    FileStorage::remove_with_cancel(
        &storage,
        &live,
        RemoveTarget::Path {
            path: text(&target),
        },
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let after = metrics.num_alive_tasks();
    assert!(
        after <= baseline + 2,
        "token-based FileStorage operations leaked tasks: baseline={baseline}, after={after}"
    );
    ctx.shutdown().await.unwrap();
}

async fn mount_workspace(
    root_path: PathBuf,
    boundary: Option<FileToolBoundary>,
) -> (Ctx, FiberView, Arc<FileStorage>, Arc<FileStorageRoots>) {
    let root = Ctx::root().unwrap();
    let plugin = root.plugin({
        let plugin = FileStoragePlugin::new(vec![root_path]);
        match boundary {
            Some(boundary) => plugin.workspace_boundary(boundary),
            None => plugin,
        }
    });
    let captured = Arc::new(OnceLock::new());
    let consumer = root.plugin(Consumer {
        captured: captured.clone(),
    });
    let mut status = consumer.watch();
    while status.borrow().state != FiberState::Active {
        assert_ne!(
            status.borrow().state,
            FiberState::Failed,
            "{:?}",
            *status.borrow()
        );
        status.changed().await.unwrap();
    }
    let storage = captured.get().unwrap().clone();
    let roots = root.get::<FileStorageRoots>().unwrap();
    (root, plugin, storage, roots)
}

fn tool_output(result: &dim_agent_types::ToolResult) -> String {
    match &result.content {
        dim_agent_types::ToolContent::Text(text) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    }
}

fn tool_error_code(result: &dim_agent_types::ToolResult) -> Option<String> {
    result
        .structured_content
        .as_ref()?
        .get("code")?
        .as_str()
        .map(str::to_owned)
}

#[tokio::test]
async fn workspace_operations_round_trip_through_the_data_face() {
    let directory = Directory::new();
    let workspace = directory.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let outside = directory.0.join("outside.txt");
    fs::write(&outside, "not the workspace\n").unwrap();
    let (_ctx, _plugin, storage, _roots) = mount_workspace(directory.0.clone(), None).await;
    let cwd = text(&workspace);
    let request = |input: serde_json::Value| WorkspaceToolRequest {
        cwd: cwd.clone(),
        input: serde_json::from_value(input).unwrap(),
        boundary: None,
    };

    let inside = workspace.join("notes.txt");
    fs::write(&inside, "first line\nsecond line\n").unwrap();

    let read = storage
        .workspace_read(request(
            serde_json::json!({"path": inside.to_string_lossy()}),
        ))
        .await
        .unwrap();
    assert_ne!(read.result.is_error, Some(true), "{read:?}");
    assert!(tool_output(&read.result).contains("first line"));
    let binding = read.binding.expect("a text read returns its binding");

    let resolve = storage
        .resolve(WorkspaceResolveRequest {
            path: "notes.txt".into(),
            cwd: cwd.clone(),
            workspace: cwd.clone(),
            roots: vec![],
            recognize: false,
            boundary: None,
        })
        .await
        .unwrap();
    assert!(resolve.workspace, "{resolve:?}");
    assert!(!resolve.system);
    assert!(resolve.worktree.is_none());
    assert_eq!(resolve.path, text(&inside));

    let resolve = storage
        .resolve(WorkspaceResolveRequest {
            path: text(&outside),
            cwd: cwd.clone(),
            workspace: cwd.clone(),
            roots: vec![],
            recognize: false,
            boundary: None,
        })
        .await
        .unwrap();
    assert!(!resolve.workspace, "{resolve:?}");
    assert!(resolve.roots.is_empty());

    let unknown_root = workspace.join("subtree");
    let resolve = storage
        .resolve(WorkspaceResolveRequest {
            path: "notes.txt".into(),
            cwd: cwd.clone(),
            workspace: cwd.clone(),
            roots: vec![WorkspaceResolveRootInput {
                root: text(&unknown_root),
                subtree: text(&unknown_root),
                identity: None,
            }],
            recognize: false,
            boundary: None,
        })
        .await
        .unwrap();
    assert_eq!(resolve.roots.len(), 1);
    assert!(!resolve.roots[0].valid, "a missing root is invalid");
    assert!(!resolve.roots[0].contains);

    let write = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": inside.to_string_lossy(),
                "content": "written whole\ncontent here\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::Text { binding }),
            boundary: None,
        })
        .await
        .unwrap();
    assert_ne!(write.result.is_error, Some(true), "{write:?}");
    assert_eq!(
        fs::read_to_string(&inside).unwrap(),
        "written whole\ncontent here\n"
    );
    let binding = write.binding.expect("the write returns a fresh binding");

    let edited = storage
        .edit(WorkspaceEditRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": inside.to_string_lossy(),
                "edits": [{"oldText": "whole", "newText": "partial"}],
            }))
            .unwrap(),
            binding: Some(binding),
            boundary: None,
        })
        .await
        .unwrap();
    assert_ne!(edited.result.is_error, Some(true), "{edited:?}");
    assert_eq!(
        fs::read_to_string(&inside).unwrap(),
        "written partial\ncontent here\n"
    );

    let binding = edited.binding.expect("the edit returns a fresh binding");
    fs::write(&inside, "written partial\ncontent here\nmutated\n").unwrap();
    let conflicted = storage
        .edit(WorkspaceEditRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": inside.to_string_lossy(),
                "edits": [{"oldText": "content", "newText": "nope"}],
            }))
            .unwrap(),
            binding: Some(binding),
            boundary: None,
        })
        .await
        .unwrap();
    assert_eq!(conflicted.result.is_error, Some(true));
    assert_eq!(
        tool_error_code(&conflicted.result).as_deref(),
        Some("file_modified_since_read"),
        "{conflicted:?}"
    );

    let glob = storage
        .glob(request(serde_json::json!({"pattern": "*.txt"})))
        .await
        .unwrap();
    assert_ne!(glob.is_error, Some(true), "{glob:?}");
    assert!(tool_output(&glob).contains("notes.txt"), "{glob:?}");

    let grep = storage
        .grep(request(serde_json::json!({"pattern": "partial"})))
        .await
        .unwrap();
    assert_ne!(grep.is_error, Some(true), "{grep:?}");
    assert!(tool_output(&grep).contains("notes.txt"), "{grep:?}");

    let mentions = storage
        .mentions(MentionsRequest {
            cwd: cwd.clone(),
            query: "notes".into(),
            limit: Some(10),
        })
        .await
        .unwrap();
    assert!(
        mentions
            .candidates
            .iter()
            .any(|candidate| candidate.relative_path == "notes.txt"),
        "{mentions:?}"
    );
}

#[tokio::test]
async fn workspace_operations_enforce_the_host_boundary() {
    let directory = Directory::new();
    let workspace = directory.0.join("bounded");
    fs::create_dir_all(&workspace).unwrap();
    let inside = workspace.join("within.txt");
    fs::write(&inside, "inside\n").unwrap();
    let outside = directory.0.join("outside.txt");
    fs::write(&outside, "outside\n").unwrap();
    let home = workspace.join("home");
    fs::create_dir_all(&home).unwrap();
    let boundary = FileToolBoundary {
        workspace: workspace.clone(),
        home,
        write_roots: Vec::new(),
        read_only_roots: vec![],
    }
    .canonicalize()
    .unwrap();
    let (_ctx, _plugin, storage, _roots) =
        mount_workspace(directory.0.clone(), Some(boundary)).await;
    let cwd = text(&workspace);
    let request = |input: serde_json::Value| WorkspaceToolRequest {
        cwd: cwd.clone(),
        input: serde_json::from_value(input).unwrap(),
        boundary: None,
    };

    let read = storage
        .workspace_read(request(
            serde_json::json!({"path": inside.to_string_lossy()}),
        ))
        .await
        .unwrap();
    assert_ne!(read.result.is_error, Some(true), "{read:?}");

    let read = storage
        .workspace_read(request(
            serde_json::json!({"path": outside.to_string_lossy()}),
        ))
        .await
        .unwrap();
    assert_eq!(read.result.is_error, Some(true));
    assert_eq!(
        tool_error_code(&read.result).as_deref(),
        Some("outside_file_roots"),
        "{read:?}"
    );

    let write = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": outside.to_string_lossy(),
                "content": "nope\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::Compacted),
            boundary: None,
        })
        .await
        .unwrap();
    assert_eq!(write.result.is_error, Some(true));
    assert_eq!(
        tool_error_code(&write.result).as_deref(),
        Some("outside_file_roots"),
        "{write:?}"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");
}

#[tokio::test]
async fn workspace_operations_reject_missing_required_binding() {
    let directory = Directory::new();
    let workspace = directory.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let document = workspace.join("existing.txt");
    fs::write(&document, "existing content\n").unwrap();
    let (_ctx, _plugin, storage, _roots) = mount_workspace(directory.0.clone(), None).await;
    let cwd = text(&workspace);

    let write = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": document.to_string_lossy(),
                "content": "overwrite\n",
            }))
            .unwrap(),
            binding: None,
            boundary: None,
        })
        .await
        .unwrap();
    assert_eq!(write.result.is_error, Some(true));
    assert_eq!(
        tool_error_code(&write.result).as_deref(),
        Some("text_binding_required"),
        "{write:?}"
    );

    let edit = storage
        .edit(WorkspaceEditRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": document.to_string_lossy(),
                "edits": [{"oldText": "existing", "newText": "changed"}],
            }))
            .unwrap(),
            binding: None,
            boundary: None,
        })
        .await
        .unwrap();
    assert_eq!(edit.result.is_error, Some(true));
    assert_eq!(
        tool_error_code(&edit.result).as_deref(),
        Some("text_binding_required"),
        "{edit:?}"
    );
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned()
}

fn git_init(directory: &Path) {
    fs::create_dir_all(directory).unwrap();
    git(directory, &["init", "-b", "main"]);
    git(directory, &["config", "user.email", "test@example.com"]);
    git(directory, &["config", "user.name", "Test"]);
    fs::write(directory.join("README"), "test\n").unwrap();
    git(directory, &["add", "README"]);
    git(directory, &["commit", "-m", "initial"]);
}

async fn host_platform(ctx: &Ctx) {
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    ctx.provide(
        dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
            Default::default(),
        ),
    )
    .unwrap();
    ctx.provide(dim_agent_capabilities::host_platform::toolchain::Toolchains::fixed(vec![]))
        .unwrap();
    let plugin = ctx.plugin(
        dim_agent_capabilities::host_platform::HostPlatformPlugin::new(
            &names,
            dim_agent_capabilities::host_platform::HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: None,
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
}

#[tokio::test]
async fn resolve_recognizes_a_linked_worktree() {
    let directory = Directory::new();
    let main_repo = directory.0.join("main-repo");
    git_init(&main_repo);
    let linked = directory.0.join("linked-checkout");
    git(
        &main_repo,
        &["worktree", "add", "--detach", "../linked-checkout", "HEAD"],
    );

    let (ctx, _plugin, storage, _roots) = mount_workspace(directory.0.clone(), None).await;
    host_platform(&ctx).await;

    let workspace = main_repo.canonicalize().unwrap();
    let target = linked.join("nested");
    fs::create_dir_all(&target).unwrap();
    let target = target.canonicalize().unwrap();
    let resolve = storage
        .resolve(WorkspaceResolveRequest {
            path: text(&target),
            cwd: text(&workspace),
            workspace: text(&workspace),
            roots: vec![],
            recognize: true,
            boundary: None,
        })
        .await
        .unwrap();
    assert!(
        resolve.discovery_error.is_none(),
        "discovery error: {:?}",
        resolve.discovery_error
    );
    let worktree = resolve.worktree.expect("the linked worktree is recognized");
    let linked_canonical = linked.canonicalize().unwrap();
    assert_eq!(worktree.root, text(&linked_canonical), "{worktree:?}");
    assert_eq!(worktree.subtree, text(&linked_canonical), "{worktree:?}");
    assert!(worktree.root_identity.is_some());
    let repository = std::fs::canonicalize(main_repo.join(".git")).unwrap();
    assert_eq!(worktree.repository, text(&repository), "{worktree:?}");

    let resolve = storage
        .resolve(WorkspaceResolveRequest {
            path: text(&target),
            cwd: text(&workspace),
            workspace: text(&workspace),
            roots: vec![WorkspaceResolveRootInput {
                root: worktree.root.clone(),
                subtree: worktree.subtree.clone(),
                identity: worktree.root_identity,
            }],
            recognize: true,
            boundary: None,
        })
        .await
        .unwrap();
    assert_eq!(resolve.roots.len(), 1);
    assert!(resolve.roots[0].valid, "{resolve:?}");
    assert!(resolve.roots[0].contains, "{resolve:?}");
    assert!(resolve.worktree.is_none(), "in-root paths skip discovery");
}

#[tokio::test]
async fn resolve_leaves_non_git_paths_without_a_worktree() {
    let directory = Directory::new();
    let workspace = directory.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let other = directory.0.join("other");
    fs::create_dir_all(&other).unwrap();
    let (ctx, _plugin, storage, _roots) = mount_workspace(directory.0.clone(), None).await;
    host_platform(&ctx).await;

    let resolve = storage
        .resolve(WorkspaceResolveRequest {
            path: text(&other.canonicalize().unwrap()),
            cwd: text(&workspace),
            workspace: text(&workspace),
            roots: vec![],
            recognize: true,
            boundary: None,
        })
        .await
        .unwrap();
    assert!(resolve.worktree.is_none(), "{resolve:?}");
    assert!(
        resolve.discovery_error.is_none(),
        "non-git directories are not errors: {:?}",
        resolve.discovery_error
    );
}

#[tokio::test]
async fn a_request_carried_boundary_governs_workspace_operations() {
    let directory = Directory::new();
    let workspace = directory.0.join("workspace");
    let home = directory.0.join("home");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&home).unwrap();
    let outside = directory.0.join("outside.txt");
    fs::write(&outside, "outside\n").unwrap();
    let stored = workspace.join("stored.txt");
    fs::write(&stored, "stored\n").unwrap();
    let (_ctx, _plugin, storage, _roots) = mount_workspace(directory.0.clone(), None).await;
    let cwd = text(&workspace);
    let boundary = Some(
        dim_agent_capabilities::file_storage::WorkspaceBoundary::from(&FileToolBoundary {
            workspace: workspace.clone(),
            home: home.clone(),
            write_roots: Vec::new(),
            read_only_roots: vec![],
        }),
    );
    let written = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": "fresh.txt",
                "content": "written\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::None),
            boundary: boundary.clone(),
        })
        .await
        .unwrap();
    assert_ne!(written.result.is_error, Some(true), "{written:?}");
    assert_eq!(
        fs::read_to_string(workspace.join("fresh.txt")).unwrap(),
        "written\n"
    );
    let refused = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": outside.to_string_lossy(),
                "content": "escape\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::None),
            boundary: boundary.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        tool_error_code(&refused.result).as_deref(),
        Some("outside_file_roots"),
        "{refused:?}"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside\n");
    let read = storage
        .workspace_read(WorkspaceToolRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": outside.to_string_lossy(),
            }))
            .unwrap(),
            boundary: boundary.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        tool_error_code(&read.result).as_deref(),
        Some("outside_file_roots"),
        "{read:?}"
    );
    let read = storage
        .workspace_read(WorkspaceToolRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": stored.to_string_lossy(),
            }))
            .unwrap(),
            boundary,
        })
        .await
        .unwrap();
    assert_ne!(read.result.is_error, Some(true), "{read:?}");
    assert!(tool_output(&read.result).contains("stored"), "{read:?}");
    let foreign = directory.0.join("foreign-workspace");
    fs::create_dir_all(&foreign).unwrap();
    let escaped = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: cwd.clone(),
            input: serde_json::from_value(serde_json::json!({
                "path": stored.to_string_lossy(),
                "content": "rebound\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::None),
            boundary: Some(dim_agent_capabilities::file_storage::WorkspaceBoundary {
                workspace: "/etc".to_owned(),
                home: text(&home),
                write_roots: Vec::new(),
                read_only_roots: vec![],
            }),
        })
        .await;
    assert!(
        matches!(escaped, Err(FileError::Invalid { .. })),
        "a boundary outside the authorized roots must be rejected: {escaped:?}"
    );
    assert_eq!(fs::read_to_string(&stored).unwrap(), "stored\n");
}

#[tokio::test]
async fn a_carried_boundary_is_clamped_to_the_host_boundary() {
    let directory = Directory::new();
    let served = directory.0.join("served");
    let envelope = served.join("confined");
    let sibling = served.join("sibling");
    for dir in [&served, &envelope, &sibling] {
        fs::create_dir_all(dir).unwrap();
    }
    let boundary = FileToolBoundary {
        workspace: envelope.clone(),
        home: envelope.clone(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let (_ctx, _plugin, storage, _roots) =
        mount_workspace(served.clone(), Some(boundary.clone())).await;

    let wider = WorkspaceBoundary {
        workspace: served.to_string_lossy().into_owned(),
        home: served.to_string_lossy().into_owned(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let carried_escape = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: served.to_string_lossy().into_owned(),
            input: serde_json::from_value(json!({
                "path": sibling.join("escape.txt").to_string_lossy().as_ref(),
                "content": "escape\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::None),
            boundary: Some(wider),
        })
        .await;
    assert!(
        match &carried_escape {
            Err(_) => true,
            Ok(reply) => reply.result.is_error == Some(true),
        },
        "a carried boundary wider than the host boundary is clamped: {carried_escape:?}"
    );
    assert!(
        !sibling.join("escape.txt").exists(),
        "the clamped write never lands"
    );
}

#[tokio::test]
async fn an_uncovered_boundary_home_is_refused_instead_of_remapped() {
    let directory = Directory::new();
    let workspace = directory.0.join("workspace");
    let alien_home = directory.0.join("alien-home");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&alien_home).unwrap();
    let (_ctx, _plugin, storage, _roots) = mount_workspace(workspace.clone(), None).await;

    let boundary = WorkspaceBoundary {
        workspace: workspace.to_string_lossy().into_owned(),
        home: alien_home.to_string_lossy().into_owned(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let write = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: workspace.to_string_lossy().into_owned(),
            input: serde_json::from_value(json!({ "path": "~/new.txt", "content": "x\n" }))
                .unwrap(),
            binding: None,
            boundary: Some(boundary),
        })
        .await;
    assert!(
        match &write {
            Err(_) => true,
            Ok(reply) => reply.result.is_error == Some(true),
        },
        "~ resolves against the caller boundary home and an uncovered home is refused: {write:?}"
    );
    assert!(
        !workspace.join("new.txt").exists() && !alien_home.join("new.txt").exists(),
        "the write is never silently remapped into the workspace"
    );
}

#[tokio::test]
async fn concurrent_writes_to_one_path_are_serialized_across_requests() {
    let directory = Directory::new();
    let workspace = directory.0.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let target = workspace.join("shared.txt");
    fs::write(&target, "line\n".repeat(8 * 1024 * 1024)).unwrap();
    let (_ctx, _plugin, storage, _roots) = mount_workspace(workspace.clone(), None).await;

    let boundary = WorkspaceBoundary {
        workspace: workspace.to_string_lossy().into_owned(),
        home: workspace.to_string_lossy().into_owned(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let binding_for = |binding: &TextFileBinding| WriteBindingInput::Text {
        binding: binding.clone(),
    };
    let read = storage
        .workspace_read(WorkspaceToolRequest {
            cwd: workspace.to_string_lossy().into_owned(),
            input: serde_json::from_value(json!({ "path": "shared.txt" })).unwrap(),
            boundary: Some(boundary.clone()),
        })
        .await
        .unwrap();
    let read_binding = read.binding.expect("the read returns the file binding");

    let write = |content: &'static str| {
        let storage = storage.clone();
        let cwd = workspace.to_string_lossy().into_owned();
        let boundary = boundary.clone();
        let binding = binding_for(&read_binding);
        async move {
            storage
                .workspace_write(WorkspaceWriteRequest {
                    cwd,
                    input: serde_json::from_value(
                        json!({ "path": "shared.txt", "content": content }),
                    )
                    .unwrap(),
                    binding: Some(binding),
                    boundary: Some(boundary),
                })
                .await
                .unwrap()
        }
    };
    let mut both_succeeded = 0;
    for _round in 0..6 {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let spawn = |content: &'static str| {
            let barrier = barrier.clone();
            let write = write(content);
            tokio::spawn(async move {
                barrier.wait().await;
                write.await
            })
        };
        let (first, second) = tokio::join!(spawn("first\n"), spawn("second\n"));
        let first = first.unwrap();
        let second = second.unwrap();
        let outcomes = [first.result.is_error, second.result.is_error];
        if outcomes.iter().all(|result| *result != Some(true)) {
            both_succeeded += 1;
        }
        let loser = [&first, &second]
            .into_iter()
            .find(|reply| reply.result.is_error == Some(true));
        if let Some(loser) = loser {
            let text = match &loser.result.content {
                dim_agent_types::ToolContent::Text(text) => text.as_str(),
                _ => "",
            };
            assert!(
                text.contains("modified") || text.contains("replaced"),
                "the losing write fails through the revision guard: {text}"
            );
        }
        fs::write(&target, "line\n".repeat(8 * 1024 * 1024)).unwrap();
    }
    assert_eq!(
        both_succeeded, 0,
        "two concurrent writes carrying the same binding cannot both succeed"
    );
}
#[tokio::test]
async fn a_symlink_escape_is_confined_by_the_host_boundary() {
    let directory = Directory::new();
    let served = directory.0.join("served");
    let secret = directory.0.join("secret");
    fs::create_dir_all(&served).unwrap();
    fs::create_dir_all(&secret).unwrap();
    fs::write(secret.join("passwords.txt"), "s3cret\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&secret, served.join("lens")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&secret, served.join("lens")).unwrap();
    let boundary = FileToolBoundary {
        workspace: served.clone(),
        home: served.clone(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let (_ctx, _plugin, storage, _roots) = mount_workspace(served.clone(), Some(boundary)).await;
    let write = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: text(&served),
            input: serde_json::from_value(serde_json::json!({
                "path": served.join("lens").join("passwords.txt").to_string_lossy().as_ref(),
                "content": "overwritten\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::None),
            boundary: None,
        })
        .await;
    assert!(
        match &write {
            Err(_) => true,
            Ok(reply) => reply.result.is_error == Some(true),
        },
        "a write through a symlink escaping the host boundary must be refused: {write:?}"
    );
    assert_eq!(
        fs::read_to_string(secret.join("passwords.txt")).unwrap(),
        "s3cret\n",
        "the linked file keeps its bytes"
    );
}
#[tokio::test]
async fn mentions_from_an_outside_cwd_are_refused_by_the_host_boundary() {
    let directory = Directory::new();
    let served = directory.0.join("served");
    let foreign = directory.0.join("foreign");
    fs::create_dir_all(&served).unwrap();
    fs::create_dir_all(&foreign).unwrap();
    let boundary = FileToolBoundary {
        workspace: served.clone(),
        home: served.clone(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let (_ctx, _plugin, storage, _roots) = mount_workspace(served.clone(), Some(boundary)).await;
    let mentions = storage
        .mentions(MentionsRequest {
            cwd: text(&foreign),
            query: "anything".into(),
            limit: Some(5),
        })
        .await;
    assert!(
        matches!(mentions, Err(FileError::Invalid { .. })),
        "mentions enumeration from a cwd outside the host boundary must be refused: {mentions:?}"
    );
}
#[cfg(all(unix, target_os = "linux"))]
#[tokio::test]
async fn a_non_utf8_write_target_is_refused_before_any_effect() {
    use std::os::unix::ffi::OsStrExt;
    let directory = Directory::new();
    let served = directory.0.join("served");
    fs::create_dir_all(&served).unwrap();
    let boundary = FileToolBoundary {
        workspace: served.clone(),
        home: served.clone(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let (_ctx, _plugin, storage, _roots) = mount_workspace(served.clone(), Some(boundary)).await;
    // a symlink whose name is valid UTF-8 but whose target bytes are not:
    // resolving through it would produce a path the wire reply cannot represent
    let raw_target = std::ffi::OsStr::from_bytes(b"\xff\xfe-unreachable");
    let alien = directory.0.join(raw_target);
    fs::create_dir_all(&alien).unwrap();
    std::os::unix::fs::symlink(&alien, served.join("opaque")).unwrap();
    let write = storage
        .workspace_write(WorkspaceWriteRequest {
            cwd: text(&served),
            input: serde_json::from_value(serde_json::json!({
                "path": served.join("opaque/victim.txt").to_string_lossy().as_ref(),
                "content": "bytes\n",
            }))
            .unwrap(),
            binding: Some(WriteBindingInput::None),
            boundary: None,
        })
        .await;
    let refused = match &write {
        Err(_) => true,
        Ok(reply) => reply.result.is_error == Some(true),
    };
    assert!(
        refused,
        "a write whose resolved target cannot be represented must be refused: {write:?}"
    );
    assert!(
        !alien.join("victim.txt").exists(),
        "no bytes land before the representable-path verdict"
    );
}
#[cfg(all(unix, target_os = "linux"))]
#[tokio::test]
async fn mentions_candidates_keep_unambiguous_text_paths() {
    use std::os::unix::ffi::OsStrExt;
    let directory = Directory::new();
    let served = directory.0.join("served");
    fs::create_dir_all(&served).unwrap();
    let boundary = FileToolBoundary {
        workspace: served.clone(),
        home: served.clone(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let (_ctx, _plugin, storage, _roots) = mount_workspace(served.clone(), Some(boundary)).await;
    let raw_name = std::ffi::OsStr::from_bytes(b"opaque-\xff.txt");
    fs::write(served.join(raw_name), "hidden\n").unwrap();
    fs::write(served.join("plain.txt"), "visible\n").unwrap();
    let mentions = storage
        .mentions(MentionsRequest {
            cwd: text(&served),
            query: "txt".into(),
            limit: Some(10),
        })
        .await
        .unwrap();
    for candidate in &mentions.candidates {
        assert!(
            !candidate.relative_path.contains('\u{fffd}'),
            "a mention candidate must never carry replacement characters: {mentions:?}"
        );
    }
    assert!(
        mentions
            .candidates
            .iter()
            .any(|candidate| candidate.relative_path == "plain.txt"),
        "representable files still surface: {mentions:?}"
    );
}

#[tokio::test]
async fn root_path_accepts_named_workspace_root_and_numeric_index() {
    let directory = Directory::new();
    let root = directory.root();
    let (_ctx, _plugin, storage, _roots) = mount(root.clone()).await;

    let by_const = storage
        .root_path(RootRef {
            root: WORKSPACE_ROOT,
        })
        .await
        .unwrap();
    let by_helper = storage.root_path(RootRef::workspace()).await.unwrap();
    let by_name: RootRef = serde_json::from_value(json!({ "root": "workspace" })).unwrap();
    let by_number: RootRef = serde_json::from_value(json!({ "root": 0 })).unwrap();

    assert_eq!(RootId::from(NamedRoot::Workspace).index(), WORKSPACE_ROOT);
    assert_eq!(RootId::WORKSPACE.index(), WORKSPACE_ROOT);
    assert_eq!(PathBuf::from(&by_const.path), root);
    assert_eq!(by_helper.path, by_const.path);
    assert_eq!(
        storage.root_path(by_name).await.unwrap().path,
        by_const.path
    );
    assert_eq!(
        storage.root_path(by_number).await.unwrap().path,
        by_const.path
    );
    assert!(serde_json::from_value::<RootRef>(json!({ "root": "unknown" })).is_err());
}
