use super::*;
use std::os::unix::fs::PermissionsExt;

#[derive(Default)]
struct Associations(AtomicUsize);
impl Associations {
    fn port(self: &Arc<Self>) -> file_access::WorktreeAssociations {
        let associations = self.clone();
        file_access::WorktreeAssociations::new(Arc::new(move |request| {
            let associations = associations.clone();
            Box::pin(async move {
                assert!(!request.session_id.is_empty());
                assert!(Path::new(&request.subtree).starts_with(&request.root));
                associations.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }))
    }
}
struct Probes {
    root: PathBuf,
    repo: PathBuf,
    tree: PathBuf,
}
impl Probes {
    fn new() -> Self {
        let root = temporary_directory("worktree-probes")
            .canonicalize()
            .unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(&repo)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ]);
        let tree = root.join("linked");
        git(&[
            "worktree",
            "add",
            "--detach",
            "-q",
            tree.to_str().unwrap(),
            "HEAD",
        ]);
        std::fs::create_dir(root.join("bin")).unwrap();
        let script = r#"#!/bin/sh
root=${0%/*}/..
printf '%s\n' "$*" >> "$root/calls"
if test -f "$root/pause"; then
  : > "$root/entered"
  while test -f "$root/pause"; do /bin/sleep 0.01; done
fi
exec /usr/bin/git "$@"
"#;
        let status = std::process::Command::new("/bin/sh")
            .current_dir(&root)
            .args(["-c", r#"printf '%s' "$1" > bin/git"#, "sh", script])
            .status()
            .unwrap();
        assert!(status.success(), "writing the Git wrapper failed: {status}");
        std::fs::set_permissions(root.join("bin/git"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        Self { root, repo, tree }
    }
    fn platform(&self) -> HostPlatform {
        let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
            code: "WORKTREE_TEST",
            reason: "No model shell is used".into(),
        })
        .unwrap();
        facts.env.retain(|(key, _)| key != "PATH");
        facts
            .env
            .push(("PATH".into(), self.root.join("bin").into_os_string()));
        facts
            .env
            .push(("GIT_DIR".into(), self.root.join("spoof").into_os_string()));
        facts.env.push((
            "GIT_WORK_TREE".into(),
            self.root.join("spoof").into_os_string(),
        ));
        testing::platform_with(facts)
    }
    fn count(&self) -> usize {
        std::fs::read_to_string(self.root.join("calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }
    async fn entered(
        &self,
        decision: &mut tokio::task::JoinHandle<std::result::Result<Decision, DecisionError>>,
    ) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !self.root.join("entered").exists() {
                tokio::select! {
                    result = &mut *decision => panic!("permission answered before the Git probe was held: {result:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {},
                }
            }
        })
        .await
        .expect("Git probe did not enter its held phase within 10 seconds");
    }
    fn call(&self, name: &str) -> ApprovalCallData {
        ApprovalCallData {
            name: "write".into(),
            input: serde_json::json!({"path":self.tree.join(name)})
                .as_object()
                .unwrap()
                .clone(),
        }
    }
}
impl Drop for Probes {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn writable() -> PermissionPolicy {
    PermissionPolicy {
        preset: PermissionPreset::WorkspaceWrite,
        allowed_tools: vec!["write".into()],
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_discovery_is_shared_caller_cancellation_is_local_and_cache_is_session_scoped() {
    let probes = Probes::new();
    let associations = Arc::new(Associations::default());
    let grants = TestGrants::new(vec![grant(
        probes.tree.join("granted.txt"),
        GrantKind::File,
        GrantMode::Write,
    )]);
    let agent = granted_agent_with(
        Arc::new(RiskTools::default()),
        grants,
        TestFiles::new(),
        probes.platform(),
        Some(associations.port()),
    )
    .await;
    let session = agent
        .create_session(
            config_in(
                &probes.repo,
                PermissionPolicy {
                    disallowed_tools: vec!["write".into()],
                    ..writable()
                },
            ),
            Default::default(),
        )
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    assert!(matches!(
        judge(
            &permission,
            &probes.call("denied.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Deny { .. }
    ));
    let version = permission.update(0, writable()).await.unwrap();
    assert_eq!(
        judge(
            &permission,
            &probes.call("granted.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Allow
    );
    assert_eq!(probes.count(), 0);
    std::fs::write(probes.root.join("pause"), "").unwrap();
    let cancel = CancellationToken::new();
    let mut first = {
        let permission = permission.clone();
        let call = probes.call("cancelled.txt");
        let cancel = cancel.clone();
        tokio::spawn(
            async move { judge(&permission, &call, Some("write_filesystem"), &cancel).await },
        )
    };
    probes.entered(&mut first).await;
    let second = {
        let permission = permission.clone();
        let call = probes.call("kept.txt");
        tokio::spawn(async move {
            judge(
                &permission,
                &call,
                Some("write_filesystem"),
                &CancellationToken::new(),
            )
            .await
        })
    };
    cancel.cancel();
    assert!(matches!(
        first.await.unwrap(),
        Err(DecisionError::Cancelled { .. })
    ));
    assert!(!second.is_finished());
    std::fs::remove_file(probes.root.join("pause")).unwrap();
    assert_eq!(second.await.unwrap().unwrap(), Decision::Allow);
    assert_eq!(probes.count(), 6);
    assert_eq!(associations.0.load(Ordering::SeqCst), 1);
    assert_eq!(
        judge(
            &permission,
            &probes.call("another/new.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Allow
    );
    permission
        .update(
            version,
            PermissionPolicy {
                preset: PermissionPreset::ReadOnly,
                ..writable()
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        judge(
            &permission,
            &probes.call("readonly.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Deny { .. }
    ));
    assert_eq!(probes.count(), 6);
    let other = agent
        .create_session(config_in(&probes.repo, writable()), Default::default())
        .await
        .unwrap();
    assert_eq!(
        judge(
            &other
                .line("main")
                .and_then(|owner| owner.service::<Permission>())
                .unwrap(),
            &probes.call("other.txt"),
            Some("write_filesystem"),
            &CancellationToken::new(),
        )
        .await
        .unwrap(),
        Decision::Allow
    );
    assert_eq!(probes.count(), 12);
    assert_eq!(associations.0.load(Ordering::SeqCst), 2);
    let calls = std::fs::read_to_string(probes.root.join("calls")).unwrap();
    assert!(!calls.contains("worktree list"), "{calls}");
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_tightened_during_git_discovery_decides_the_waiting_call() {
    let probes = Probes::new();
    let associations = Arc::new(Associations::default());
    let agent = granted_agent_with(
        Arc::new(RiskTools::default()),
        TestGrants::new(Vec::new()),
        TestFiles::new(),
        probes.platform(),
        Some(associations.port()),
    )
    .await;
    let session = agent
        .create_session(config_in(&probes.repo, writable()), Default::default())
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    std::fs::write(probes.root.join("pause"), "").unwrap();
    let mut pending = {
        let permission = permission.clone();
        let call = probes.call("waiting.txt");
        tokio::spawn(async move {
            judge(
                &permission,
                &call,
                Some("write_filesystem"),
                &CancellationToken::new(),
            )
            .await
        })
    };
    probes.entered(&mut pending).await;
    permission
        .update(
            0,
            PermissionPolicy {
                preset: PermissionPreset::ReadOnly,
                ..writable()
            },
        )
        .await
        .unwrap();
    std::fs::remove_file(probes.root.join("pause")).unwrap();
    assert!(matches!(
        pending.await.unwrap().unwrap(),
        Decision::Deny { .. }
    ));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn git_unavailability_timeout_reload_and_session_close_do_not_publish_permission() {
    const GUARD: Duration = Duration::from_secs(60);

    let probes = Probes::new();
    let associations = Arc::new(Associations::default());
    let agent = granted_agent_with(
        Arc::new(RiskTools::default()),
        TestGrants::new(Vec::new()),
        TestFiles::new(),
        probes.platform(),
        Some(associations.port()),
    )
    .await;
    let session = agent
        .create_session(config_in(&probes.repo, writable()), Default::default())
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    for directory in ["missing", "timeout", "closing"] {
        std::fs::create_dir(probes.tree.join(directory)).unwrap();
    }
    let git = probes.root.join("bin/git");
    let hidden = probes.root.join("hidden-git");
    std::fs::rename(&git, &hidden).unwrap();
    let missing = judge(
        &permission,
        &probes.call("missing/file.txt"),
        Some("write_filesystem"),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(
        matches!(&missing, Decision::Ask { reason } if reason.contains("Worktree discovery unavailable")),
        "missing Git: {missing:?}"
    );
    std::fs::rename(&hidden, &git).unwrap();
    std::fs::write(probes.root.join("pause"), "").unwrap();
    let timed = tokio::time::timeout(
        GUARD,
        judge(
            &permission,
            &probes.call("timeout/file.txt"),
            Some("write_filesystem"),
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("Git discovery did not report its timeout")
    .unwrap();
    assert!(
        matches!(&timed, Decision::Ask { reason } if reason.contains("timed out")),
        "Git timeout: {timed:?}"
    );
    assert_eq!(associations.0.load(Ordering::SeqCst), 0);
    let pending = {
        let permission = permission.clone();
        let call = probes.call("closing/file.txt");
        tokio::spawn(async move {
            judge(
                &permission,
                &call,
                Some("write_filesystem"),
                &CancellationToken::new(),
            )
            .await
        })
    };
    tokio::time::timeout(GUARD, async {
        while probes.count() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Git probe for Session close did not start");
    tokio::time::timeout(GUARD, session.close())
        .await
        .expect("Session did not close")
        .unwrap();
    assert_eq!(pending.await.unwrap(), Err(DecisionError::Closed));
    assert_eq!(
        judge(
            &permission,
            &probes.call("closing/after-close.txt"),
            Some("write_filesystem"),
            &CancellationToken::new(),
        )
        .await,
        Err(DecisionError::Closed)
    );
    assert_eq!(associations.0.load(Ordering::SeqCst), 0);
    let restored = agent
        .restore_session(session.id().to_owned(), Default::default())
        .await
        .unwrap();
    let permission = restored
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    let calls = probes.count();
    let pending = {
        let permission = permission.clone();
        let call = probes.call("reloading.txt");
        tokio::spawn(async move {
            judge(
                &permission,
                &call,
                Some("write_filesystem"),
                &CancellationToken::new(),
            )
            .await
        })
    };
    tokio::time::timeout(GUARD, async {
        while probes.count() == calls {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Git probe for reload did not start");
    tokio::time::timeout(GUARD, agent.loader().restart("FileAccessFacts"))
        .await
        .expect("FileAccessFacts did not restart")
        .unwrap();
    let reloaded = pending.await.unwrap();
    assert!(
        matches!(reloaded, Err(DecisionError::Cancelled { .. })),
        "FileAccessFacts reload: {reloaded:?}"
    );
    assert_eq!(associations.0.load(Ordering::SeqCst), 0);
    std::fs::remove_file(probes.root.join("pause")).unwrap();
    tokio::time::timeout(GUARD, async {
        while !restored.diagnostics().unwrap().plugins.iter().any(|part| {
            part.name == "FileAccessFacts" && part.state == rutis::host::FiberState::Active
        }) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("FileAccessFacts did not become active");
    assert_eq!(
        judge(
            &permission,
            &probes.call("retry.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Allow
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_that_becomes_a_git_worktree_is_rechecked_after_a_negative_probe() {
    let probes = Probes::new();
    let associations = Arc::new(Associations::default());
    let agent = granted_agent_with(
        Arc::new(RiskTools::default()),
        TestGrants::new(Vec::new()),
        TestFiles::new(),
        probes.platform(),
        Some(associations.port()),
    )
    .await;
    let session = agent
        .create_session(config_in(&probes.repo, writable()), Default::default())
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    std::fs::rename(probes.repo.join(".git"), probes.repo.join("saved-git")).unwrap();
    assert!(matches!(
        judge(
            &permission,
            &probes.call("new.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Ask { .. }
    ));
    assert_eq!(associations.0.load(Ordering::SeqCst), 0);
    std::fs::rename(probes.repo.join("saved-git"), probes.repo.join(".git")).unwrap();
    assert_eq!(
        judge(
            &permission,
            &probes.call("new.txt"),
            Some("write_filesystem"),
            &CancellationToken::new()
        )
        .await
        .unwrap(),
        Decision::Allow
    );
    assert_eq!(associations.0.load(Ordering::SeqCst), 1);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_probe_inside_the_associated_tree_keeps_the_original_target() {
    let probes = Probes::new();
    let associations = Arc::new(Associations::default());
    let agent = granted_agent_with(
        Arc::new(RiskTools::default()),
        TestGrants::new(vec![]),
        TestFiles::new(),
        probes.platform(),
        Some(associations.port()),
    )
    .await;
    std::fs::create_dir_all(probes.repo.join("pkg")).unwrap();
    let session = agent
        .create_session(
            config_in(&probes.repo.join("pkg"), writable()),
            Default::default(),
        )
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    let target = probes.tree.join("pkg/new.txt");
    let decision = judge(
        &permission,
        &ApprovalCallData {
            name: "write".into(),
            input: serde_json::json!({"path": target})
                .as_object()
                .unwrap()
                .clone(),
        },
        Some("write_filesystem"),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        decision,
        Decision::Allow,
        "the original target tree/pkg/new.txt maps to the relative subtree tree/pkg"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recreated_unrelated_tree_does_not_inherit_the_confirmed_identity() {
    let probes = Probes::new();
    let associations = Arc::new(Associations::default());
    let agent = granted_agent_with(
        Arc::new(RiskTools::default()),
        TestGrants::new(vec![]),
        TestFiles::new(),
        probes.platform(),
        Some(associations.port()),
    )
    .await;
    let session = agent
        .create_session(config_in(&probes.repo, writable()), Default::default())
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    let call = |name: &str| ApprovalCallData {
        name: "write".into(),
        input: serde_json::json!({"path": probes.tree.join(name)})
            .as_object()
            .unwrap()
            .clone(),
    };
    assert_eq!(
        judge(
            &permission,
            &call("confirmed.txt"),
            Some("write_filesystem"),
            &CancellationToken::new(),
        )
        .await
        .unwrap(),
        Decision::Allow,
        "the original linked tree is confirmed"
    );
    std::fs::remove_dir_all(&probes.tree).unwrap();
    std::fs::create_dir_all(&probes.tree).unwrap();
    std::fs::write(probes.tree.join("unrelated.txt"), "unrelated").unwrap();
    let decision = judge(
        &permission,
        &call("unrelated.txt"),
        Some("write_filesystem"),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(
        decision != Decision::Allow,
        "a recreated unrelated directory must not inherit the confirmed worktree identity: {decision:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_local_environment_cwd_invalidates_cached_worktree_roots() {
    let probes = Probes::new();
    let other_workspace = probes.root.join("other-workspace");
    std::fs::create_dir_all(&other_workspace).unwrap();
    let associations = Arc::new(Associations::default());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
            MemoryTimelineStore::default(),
        )))
        .session_value(Arc::new(PermissionRules::empty()))
        .session_value(Arc::new(SessionGrants::new(TestGrants::new(vec![]))))
        .process_value(Arc::new(SessionFiles::new(TestFiles::new())))
        .process_value(Arc::new(probes.platform()))
        .process_value(Arc::new(associations.port()));
    let storage_root = std::env::temp_dir().canonicalize().unwrap();
    builder.plugin(move |_| {
        Ok(Box::new(
            dim_agent_capabilities::file_storage::FileStoragePlugin::new(vec![
                storage_root.clone(),
            ]),
        ) as Box<dyn DynPlugin>)
    });
    prompt_sources::install(&mut builder);
    defaults::install_with_prompt_capability(&mut builder, ModelProviderPlugin::new);
    file_access::install(&mut builder);
    defaults::mock_model_hosts(&mut builder);
    defaults::tool_host(&mut builder, Arc::new(RiskTools::default()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(config_in(&probes.repo, writable()), Default::default())
        .await
        .unwrap();
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    assert_eq!(
        judge(
            &permission,
            &probes.call("before-switch.txt"),
            Some("write_filesystem"),
            &CancellationToken::new(),
        )
        .await
        .unwrap(),
        Decision::Allow,
        "linked worktree of initial repo is confirmed"
    );

    let envs = session
        .session_service::<dim_agent_capabilities::environment::SessionEnvironments>()
        .unwrap();
    let mut updated = std::collections::BTreeMap::new();
    updated.insert(
        "local".to_owned(),
        dim_agent_runtime::SessionEnvEntry {
            cwd: other_workspace.to_string_lossy().into_owned(),
        },
    );
    envs.set(dim_agent_runtime::SessionEnvironmentsConfig {
        envs: updated,
        default_env: "local".to_owned(),
    })
    .unwrap();

    let decision = judge(
        &permission,
        &probes.call("after-switch.txt"),
        Some("write_filesystem"),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(
        matches!(decision, Decision::Ask { .. }),
        "reattaching local to another directory must invalidate cached linked worktrees: {decision:?}"
    );
    agent.close().await.unwrap();
}
