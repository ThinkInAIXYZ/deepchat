use super::*;

fn host_with(env: &[(&str, &str)], toolchains: Option<Vec<InstalledToolchain>>) -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.env = env
        .iter()
        .map(|(key, value)| (OsString::from(key), OsString::from(value)))
        .collect();
    facts.toolchain = toolchains.map(Toolchains::fixed);
    testing::platform_with(facts)
}

fn toolchain(bin: &str) -> InstalledToolchain {
    let bin = PathBuf::from(bin);
    let root = bin.parent().expect("a parent").to_path_buf();
    InstalledToolchain { bin, root }
}

fn joined(entries: &[&str]) -> String {
    std::env::join_paths(entries)
        .expect("the entries are PATH components")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn the_child_path_is_the_embedding_directories_then_the_base_path_then_the_toolchain() {
    let platform = host_with(
        &[],
        Some(vec![
            toolchain("/runtimes/node/bin"),
            toolchain("/runtimes/python/bin"),
        ]),
    );
    let base = joined(&["/base/a", "/base/b"]);
    let composed = platform
        .child_path_process(&["/host/bin".into()], OsStr::new(&base))
        .unwrap();
    assert_eq!(
        composed.to_str().unwrap(),
        joined(&[
            "/host/bin",
            "/base/a",
            "/base/b",
            "/runtimes/node/bin",
            "/runtimes/python/bin"
        ])
    );
}

#[test]
fn a_toolchain_directory_already_on_the_path_is_not_added_twice() {
    let platform = host_with(
        &[],
        Some(vec![toolchain("/base/a"), toolchain("/runtimes/node/bin")]),
    );
    let base = joined(&["/base/a", "/base/b"]);
    let composed = platform.child_path_process(&[], OsStr::new(&base)).unwrap();
    assert_eq!(
        composed.to_str().unwrap(),
        joined(&["/base/a", "/base/b", "/runtimes/node/bin"])
    );
    let base = joined(&["/base", "/runtimes/node/bin"]);
    let installed = host_with(&[], Some(vec![toolchain("/runtimes/node/bin")]));
    assert!(
        installed
            .child_path_process(&[], OsStr::new(&base))
            .is_none(),
        "a runtime already on the PATH changes nothing"
    );
}

#[test]
fn a_child_path_without_an_addition_answers_none() {
    let platform = host_with(&[], None);
    assert!(
        platform
            .child_path(ChildPathRequest {
                directories: Vec::new(),
                base: joined(&["/base"]),
            })
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn the_native_child_path_preserves_a_non_utf8_base() {
    use std::os::unix::ffi::OsStrExt;
    let platform = host_with(&[], Some(vec![toolchain("/runtimes/node/bin")]));
    let base = OsStr::from_bytes(b"/base/\xff");
    let composed = platform.child_path_process(&[], base).unwrap();
    assert_eq!(&composed.as_bytes()[..base.len()], base.as_bytes());
    assert!(composed.as_bytes().ends_with(b"/runtimes/node/bin"));
}

#[test]
fn a_platform_without_the_port_leaves_the_path_as_it_is() {
    assert!(
        host_with(&[], None)
            .child_path_process(&[], OsStr::new("/base"))
            .is_none()
    );
    assert!(
        host_with(&[], Some(vec![]))
            .child_path_process(&[], OsStr::new("/base"))
            .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_posix_command_gets_the_toolchain_after_the_login_shell_path() {
    let shell = ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    });
    let platform = HostPlatform::current(shell.clone()).unwrap();
    let (spec, _) = platform
        .build_process_spec("true", Path::new("/"))
        .await
        .unwrap();
    assert_eq!(
        spec.args.last().unwrap(),
        "true",
        "without the port the command is unchanged"
    );

    let mut facts = HostFacts::from_process(shell).unwrap();
    facts.env = vec![];
    facts.toolchain = Some(Toolchains::fixed(vec![toolchain("/runtimes/node/bin")]));
    let installed = testing::platform_with(facts);
    let (spec, _) = installed
        .build_process_spec("true", Path::new("/"))
        .await
        .unwrap();
    assert_eq!(
        spec.args.last().unwrap(),
        "export PATH=\"$PATH\":'/runtimes/node/bin'; true"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_confined_command_reads_the_installed_runtimes_directory() {
    use crate::host_platform::execution_settings::Switches;
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!(
        "dim-toolchain-confined-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let archive = base.join("runtimes").join("node-v-test");
    let bin = archive.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let tool = bin.join("fixturetool");
    std::fs::write(&tool, "#!/bin/sh\necho confined-fixture\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let workspace = base.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.env = vec![];
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
        sandbox: true,
        network: false,
        strict: false,
        env: Vec::new(),
    })));
    facts.toolchain = Some(Toolchains::fixed(vec![InstalledToolchain {
        bin: bin.clone(),
        root: archive.clone(),
    }]));
    let platform = testing::platform_with(facts);
    let (spec, _) = platform
        .build_process_spec("fixturetool", &workspace)
        .await
        .unwrap();
    let prepared = platform
        .prepare_isolated_process(spec, std::slice::from_ref(&workspace), None, &[], None)
        .await
        .unwrap();
    let canonical = |path: &Path| std::fs::canonicalize(path).unwrap();
    let granted: Vec<PathBuf> = prepared
        .spec
        .args
        .iter()
        .filter_map(|arg| arg.to_str())
        .filter_map(|arg| arg.strip_prefix("ROOT_"))
        .filter_map(|rest| rest.split_once('='))
        .map(|(_, path)| {
            let path = PathBuf::from(path);
            std::fs::canonicalize(&path).unwrap_or(path)
        })
        .collect();
    let mut tree = platform
        .spawn_prepared_tree(prepared, SpawnStdin::Null)
        .unwrap();
    let mut stdout = tree.stdout();
    let mut stderr = tree.stderr();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let (read, wrote) = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
    read.unwrap();
    wrote.unwrap();
    assert!(
        tree.wait().await.unwrap().success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&err)
    );
    assert_eq!(String::from_utf8_lossy(&out).trim(), "confined-fixture");
    assert!(
        granted.iter().any(|path| path == &canonical(&archive)),
        "the archive directory is the granted root: {granted:?}"
    );
    assert!(
        !granted.iter().any(|path| path == &canonical(&bin)),
        "the bin directory is not a root of its own: {granted:?}"
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn shell_request_omits_default_confine_and_empty_grants_for_previous_wire_contract() {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct PreviousShellRequest {
        task_id: String,
        cwd: String,
        workspace: String,
        roots: Vec<String>,
        output_dir: String,
        cols: u16,
        rows: u16,
    }

    let request = ShellRequest {
        task_id: "shell-1".into(),
        cwd: "/workspace".into(),
        workspace: "/workspace".into(),
        roots: vec!["/workspace".into()],
        grants: Vec::new(),
        output_dir: "/tmp/out".into(),
        cols: 80,
        rows: 24,
        confine: SpawnConfine::Settings,
        temp_scope: None,
    };
    let encoded = serde_json::to_value(&request).unwrap();
    let map = encoded.as_object().unwrap();
    assert!(!map.contains_key("confine"), "encoded={encoded}");
    assert!(!map.contains_key("grants"), "encoded={encoded}");
    assert!(!map.contains_key("tempScope"), "encoded={encoded}");
    let decoded: PreviousShellRequest = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(decoded.task_id, "shell-1");
    assert_eq!(decoded.cwd, "/workspace");
    assert_eq!(decoded.workspace, "/workspace");
    assert_eq!(decoded.roots, vec!["/workspace"]);
    assert_eq!(decoded.output_dir, "/tmp/out");
    assert_eq!(decoded.cols, 80);
    assert_eq!(decoded.rows, 24);
    let round_trip: ShellRequest = serde_json::from_value(encoded).unwrap();
    assert_eq!(round_trip.confine, SpawnConfine::Settings);
    assert!(round_trip.grants.is_empty());
    assert!(round_trip.temp_scope.is_none());

    let scoped = ShellRequest {
        temp_scope: Some("session-1".into()),
        ..request
    };
    let encoded_scoped = serde_json::to_value(&scoped).unwrap();
    assert_eq!(encoded_scoped["tempScope"], "session-1");
    let decoded_scoped: ShellRequest = serde_json::from_value(encoded_scoped).unwrap();
    assert_eq!(decoded_scoped.temp_scope.as_deref(), Some("session-1"));

    let unsandboxed = ShellRequest {
        confine: SpawnConfine::Unsandboxed,
        temp_scope: None,
        ..scoped
    };
    let encoded_unsandboxed = serde_json::to_value(&unsandboxed).unwrap();
    assert_eq!(encoded_unsandboxed["confine"], "unsandboxed");
    let decoded_unsandboxed: ShellRequest = serde_json::from_value(encoded_unsandboxed).unwrap();
    assert_eq!(decoded_unsandboxed.confine, SpawnConfine::Unsandboxed);
}

#[test]
fn launch_boundary_refuses_unavailable_backend_under_strict_boundary() {
    let default_switches = Switches::default();
    let strict_switches = Switches {
        strict: true,
        ..Switches::default()
    };
    let unavailable = SandboxBackend::Unavailable {
        reason: "no host sandbox backend",
    };

    assert_eq!(
        launch_boundary(unavailable, true, &default_switches),
        LaunchBoundary::Refused {
            kind: RefusalKind::BackendUnavailable,
            reason: "no host sandbox backend",
        }
    );
    assert_eq!(
        launch_boundary(unavailable, false, &strict_switches),
        LaunchBoundary::Refused {
            kind: RefusalKind::BackendUnavailable,
            reason: "no host sandbox backend",
        }
    );
    assert_eq!(
        launch_boundary(unavailable, false, &default_switches),
        LaunchBoundary::Open
    );
    assert_eq!(
        launch_boundary(unavailable, true, &Switches::unsandboxed()),
        LaunchBoundary::Open
    );
    assert_eq!(
        launch_boundary(SandboxBackend::Available, true, &default_switches),
        LaunchBoundary::StrictWorkspace
    );
    assert_eq!(
        launch_boundary(
            SandboxBackend::WriteOnly {
                reason: "write only",
            },
            true,
            &default_switches,
        ),
        LaunchBoundary::Refused {
            kind: RefusalKind::BackendUnavailable,
            reason: WRITE_ONLY_STRICT_UNSUPPORTED,
        }
    );
    assert_eq!(
        launch_boundary(
            SandboxBackend::Failed {
                reason: "probe failed",
            },
            true,
            &default_switches,
        ),
        LaunchBoundary::Refused {
            kind: RefusalKind::BackendFailed,
            reason: "probe failed",
        }
    );
}
