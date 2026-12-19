use dim_agent_capabilities::{
    approval::Approval,
    host::HostFuture,
    host_platform::{
        ExecShellRuntime, HostPlatform, Os, ShellSource, ShellStatus, bind_exec_shell,
    },
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params, reply},
    permission::{
        AdmissionDecision, AdviseTool, Permission, PermissionState, ToolAdviceReply,
        ToolAdviceRequest,
    },
    prompt_state::PromptSnapshot,
    timeline_tree::TreeCommands,
    tool_binding::ToolBinding,
};
use dim_agent_runtime::{
    AgentBuilder, BRANCH_GROUP, Feature, Names, PublicService, SessionIdentity, StateCell, Timeline,
};
use dim_agent_types::{
    ApprovalCallData, ApprovalDecision, BranchSource, EventKind, PermissionPreset,
};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const REVIEW_TIMEOUT: Duration = Duration::from_secs(35);
const REVIEW_REPLY_BYTES: usize = 64 * 1024;
const EXEC_CONSENT: &str = "DeepChat requires consent to use exec in ";

pub fn install(builder: &mut AgentBuilder) {
    dim_agent_runtime::names::register::<CommandApprovals>(
        builder.catalog_mut(),
        Some(BRANCH_GROUP),
    );
    builder.require_feature(
        Feature::new("DeepChatConsent")
            .branch("DeepChatConsent", |names| {
                Ok(Box::new(Consent::new(names)?))
            })
            .session("DeepChatCommandApprovals", |names| {
                Ok(Box::new(CommandApprovalMethods {
                    tree: names.key()?,
                    methods: names.key()?,
                }))
            }),
    );
}

// Keep exact command approvals in this branch only. Auto must use the runtime
// selected by the host, even when the desktop has no explicit preference.
#[derive(PartialEq, Eq, Hash)]
struct CommandGrant {
    profile: &'static str,
    executable: PathBuf,
    distribution: Option<String>,
    arguments: [u8; 32],
}
impl CommandGrant {
    fn reason(&self) -> String {
        let mut reason = format!(
            "{EXEC_CONSENT}{} ({})",
            self.profile,
            self.executable.display()
        );
        if let Some(distribution) = &self.distribution {
            reason.push_str(&format!(" in {distribution}"));
        }
        reason
    }
}
struct CommandApprovals {
    ctx: Ctx,
    platform: Key<HostPlatform>,
    remembered: Mutex<HashSet<CommandGrant>>,
}
impl PublicService for CommandApprovals {}
impl CommandApprovals {
    async fn identify(&self, call: &ApprovalCallData) -> Option<(CommandGrant, ExecShellRuntime)> {
        if call.name != "exec" || !call.input.get("command")?.is_string() {
            return None;
        }
        let platform = self.ctx.get_at(&self.platform)?;
        if platform.os != Os::Windows {
            return None;
        }
        let ShellStatus::Available(shell) = platform.exec_shell().await else {
            return None;
        };
        let grant = CommandGrant {
            profile: shell.edition.name(),
            executable: shell.executable_path.clone(),
            distribution: match &shell.source {
                ShellSource::Wsl(name) => Some(name.clone()),
                _ => None,
            },
            arguments: Sha256::digest(serde_json::to_vec(&call.input).ok()?).into(),
        };
        Some((grant, shell))
    }

    async fn approve(
        &self,
        approval: &Approval,
        request_id: &str,
        remember: bool,
    ) -> Result<(), RpcError> {
        // Read the pending call from Approval. The desktop supplies neither
        // the command nor the shell to be trusted for future invocations.
        let mut pending = None;
        approval.replay(|request| {
            if request.approval_id == request_id {
                pending = Some(request.clone());
            }
        });
        let request =
            pending.ok_or_else(|| RpcError::invalid("Command approval is no longer pending"))?;
        let (grant, _) = self
            .identify(&request.call)
            .await
            .filter(|(grant, _)| request.reason == grant.reason())
            .ok_or_else(|| {
                RpcError::invalid(
                    "The command shell changed. Reject this request and retry the command.",
                )
            })?;
        // Dispatch releases the tool before respond wakes. A repeat must wait
        // for the accepted grant, but a rejected response must publish nothing.
        let remembered = if remember {
            Some(self.remembered.lock().await)
        } else {
            None
        };
        approval
            .respond(request_id, ApprovalDecision::Allow)
            .await
            .map_err(|error| RpcError::invalid(error.to_string()))?;
        if let Some(mut remembered) = remembered {
            remembered.insert(grant);
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApproveCommand {
    #[serde(rename = "sessionId")]
    _session_id: String,
    branch_id: String,
    request_id: String,
    remember: bool,
}
struct CommandApprovalMethods {
    tree: Key<TreeCommands>,
    methods: Key<SessionMethods>,
}
impl DynPlugin for CommandApprovalMethods {
    fn name(&self) -> &str {
        "DeepChatCommandApprovals"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            ctx.require_at(&self.methods)?.register(
                ctx,
                "session.deepchat_commands",
                vec![MethodDecl::new(
                    "session.deepchat_commands.approve",
                    true,
                    Interruption::Report,
                )],
                Arc::new(move |call, _, _| {
                    let tree = tree.clone();
                    Box::pin(async move {
                        let p: ApproveCommand = params(call.params)?;
                        let branch = tree.get(&p.branch_id)?;
                        let approval = branch.service::<Approval>()?;
                        branch
                            .service::<CommandApprovals>()?
                            .approve(&approval, &p.request_id, p.remember)
                            .await?;
                        reply(json!({}))
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

struct Consent {
    commands: Key<CommandApprovals>,
    platform: Key<HostPlatform>,
    permission: Key<Permission>,
    binding: Key<ToolBinding>,
    timeline: Key<Timeline>,
    prompt: Key<StateCell<PromptSnapshot>>,
    policy: Key<StateCell<PermissionState>>,
    identity: Key<SessionIdentity>,
}
impl Consent {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            commands: names.key()?,
            platform: names.key()?,
            permission: names.key()?,
            binding: names.key()?,
            timeline: names.key()?,
            prompt: names.state_cell()?,
            policy: names.state_cell()?,
            identity: names.key()?,
        })
    }
}
struct Advice {
    commands: Arc<CommandApprovals>,
    prompt: Arc<StateCell<PromptSnapshot>>,
    policy: Arc<StateCell<PermissionState>>,
    session_id: String,
}
impl AdviseTool for Advice {
    fn advise(
        &self,
        request: ToolAdviceRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolAdviceReply> {
        let snapshot = self.prompt.get();
        let full_access = self.policy.get().policy.preset == PermissionPreset::FullAccess;
        let mode = snapshot
            .configuration
            .as_ref()
            .and_then(|configuration| configuration.metadata.as_ref())
            .and_then(|metadata| metadata.extensions.get("deepchatPermissionMode"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(if full_access {
                "full_access"
            } else {
                "default"
            });
        // Only the active branch's full-access grant covers desktop interaction.
        // During a mode change, keep asking until the preset and settings agree.
        if request.risk.as_deref() == Some("product_approval")
            || (request.risk.as_deref() == Some("computer_use")
                && !(full_access && mode == "full_access"))
        {
            return Box::pin(async move {
                Ok(ToolAdviceReply::Ask {
                    reason: format!("DeepChat requires consent to use {}", request.call.name),
                })
            });
        }
        if mode == "auto_approve"
            && !matches!(request.risk.as_deref(), Some("read_filesystem" | "session"))
        {
            return Box::pin(review(self.session_id.clone(), request, cancel));
        }
        if mode != "default"
            || matches!(request.risk.as_deref(), Some("read_filesystem" | "session"))
        {
            return Box::pin(async { Ok(ToolAdviceReply::None) });
        }
        Box::pin(async move {
            if request.risk.as_deref() == Some("execute_process")
                && matches!(request.source, BranchSource::Tool { .. })
                && let Some((grant, shell)) = self.commands.identify(&request.call).await
            {
                bind_exec_shell(shell);
                return Ok(if self.commands.remembered.lock().await.contains(&grant) {
                    ToolAdviceReply::Allow
                } else {
                    ToolAdviceReply::Ask {
                        reason: grant.reason(),
                    }
                });
            }
            Ok(ToolAdviceReply::Ask {
                reason: format!("DeepChat requires consent to use {}", request.call.name),
            })
        })
    }
}

async fn review(
    session_id: String,
    request: ToolAdviceRequest,
    cancel: CancellationToken,
) -> Result<ToolAdviceReply, dim_agent_capabilities::host::HostError> {
    let ask = || ToolAdviceReply::Ask {
        reason: format!(
            "DeepChat auto-review needs consent for {}",
            request.call.name
        ),
    };
    let call_id = match &request.source {
        BranchSource::Tool { call_id, .. } => call_id.clone(),
        _ => return Ok(ToolAdviceReply::None),
    };
    let reply = tokio::time::timeout(
        REVIEW_TIMEOUT,
        super::gateway::request(
            json!({
                "kind": "tool_review",
                "sessionId": session_id,
                "callId": call_id,
                "toolName": request.call.name,
                "arguments": request.call.input,
                "risk": request.risk,
            }),
            cancel.clone(),
            REVIEW_REPLY_BYTES,
        ),
    )
    .await;
    if cancel.is_cancelled() {
        return Err(dim_agent_capabilities::host::HostError::Cancelled(
            "Tool review cancelled.".into(),
        ));
    }
    let decision = match reply {
        Ok(Ok(value)) => value
            .get("decision")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        _ => None,
    };
    Ok(match decision.as_deref() {
        Some("auto_allow") if request.decision == AdmissionDecision::Ask => ToolAdviceReply::Allow,
        Some("auto_allow") => ToolAdviceReply::None,
        Some("block") => ToolAdviceReply::Deny {
            reason: format!("DeepChat auto-review blocked {}", request.call.name),
        },
        _ => ask(),
    })
}
fn bridged_tool_label(binding: &ToolBinding, request_id: &str, name: &str) -> Option<String> {
    if !name.starts_with("deepchat_mcp_") {
        return None;
    }
    let tool = binding.handler(request_id, name).ok()?;
    let metadata = &tool.definition.metadata.as_ref()?.extensions;
    let server = metadata.get("deepchatServer")?.as_str()?;
    let name = metadata.get("deepchatMcpTool")?.as_str()?;
    Some(format!("{server} / {name}"))
}

impl DynPlugin for Consent {
    fn name(&self) -> &str {
        "DeepChatConsent"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.permission.erase(),
            self.binding.erase(),
            self.timeline.erase(),
            self.prompt.erase(),
            self.policy.erase(),
            self.identity.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let binding = ctx.require_at(&self.binding)?;
            let commands = Arc::new(CommandApprovals {
                ctx: ctx.clone(),
                platform: self.platform.clone(),
                remembered: Mutex::default(),
            });
            ctx.provide_at(self.commands.clone(), commands.clone())?;
            ctx.require_at(&self.timeline)?.before(
                ctx,
                "deepchat-tool-labels",
                &["approval/request", "step/tool-call"],
                move |mut draft| {
                    match &mut draft.kind {
                        EventKind::ApprovalRequest(request) => {
                            if request.call.name == "exec"
                                && let Some(shell) = request.reason.strip_prefix(EXEC_CONSENT)
                                && let Some((profile, _)) = shell.split_once(" (")
                            {
                                draft
                                    .tags
                                    .get_or_insert_default()
                                    .push(format!("deepchat:exec-shell:{profile}"));
                            }
                            if let BranchSource::Tool { request_id, .. } = &request.source
                                && let Some(label) =
                                    bridged_tool_label(&binding, request_id, &request.call.name)
                            {
                                request.reason = request.reason.replace(&request.call.name, &label);
                                draft
                                    .tags
                                    .get_or_insert_default()
                                    .push(format!("deepchat:mcp-tool:{label}"));
                            }
                        }
                        EventKind::ToolCall(batch) => {
                            for call in &batch.calls {
                                if let Some(label) =
                                    bridged_tool_label(&binding, &batch.request_id, &call.name)
                                {
                                    draft
                                        .tags
                                        .get_or_insert_default()
                                        .push(format!("deepchat:mcp-call:{}:{label}", call.name));
                                }
                            }
                        }
                        _ => {}
                    }
                    Ok(draft)
                },
            )?;
            ctx.require_at(&self.permission)?.register_advice(
                ctx,
                "deepchat-consent",
                Arc::new(Advice {
                    commands,
                    prompt: ctx.require_at(&self.prompt)?,
                    policy: ctx.require_at(&self.policy)?,
                    session_id: ctx.require_at(&self.identity)?.session_id.clone(),
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_capabilities::{
        approval::{AdmitCall, Approval},
        defaults,
        host_platform::{
            ExecShellRuntime, HostPlatform, Os, OutputEncoding, ShellEdition, ShellSource,
            ShellStatus,
        },
        methods::{RpcError, SessionMethods},
        permission::Decision,
    };
    use dim_agent_runtime::{AgentConfig, Session, SessionConfig, testing::MinimalHost};
    use dim_agent_types::ApprovalCallData;

    fn windows(edition: ShellEdition) -> HostPlatform {
        let source = match edition {
            ShellEdition::Wsl => ShellSource::Wsl("Ubuntu".into()),
            _ => ShellSource::Explicit,
        };
        windows_shell(edition, source)
    }

    fn windows_shell(edition: ShellEdition, source: ShellSource) -> HostPlatform {
        let mut platform = HostPlatform::current(ShellStatus::Available(ExecShellRuntime {
            executable_path: format!("{}.exe", edition.name()).into(),
            edition,
            source,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        platform.os = Os::Windows;
        platform
    }

    fn exec(command: &str) -> AdmitCall {
        AdmitCall {
            source: BranchSource::Tool {
                turn_id: "turn".into(),
                request_id: "request".into(),
                call_id: "call".into(),
            },
            call: ApprovalCallData {
                name: "exec".into(),
                input: [("command".into(), json!(command))].into_iter().collect(),
            },
        }
    }

    async fn decision(session: &Session, command: &str) -> Decision {
        let request = exec(command);
        session
            .service::<Permission>("main")
            .unwrap()
            .admit_decision(
                &request.call,
                &request.source,
                Some("execute_process"),
                &CancellationToken::new(),
            )
            .await
            .unwrap()
            .decision
    }

    async fn approve(
        session: &Session,
        request_id: &str,
        remember: bool,
    ) -> Result<serde_json::Value, RpcError> {
        let method = "session.deepchat_commands.approve";
        session.session_service::<SessionMethods>().unwrap().provider(method)
            .expect("the host must handle shell-scoped command approvals")
            .accept(method.into(), json!({
                "sessionId":session.id(), "branchId":"main", "requestId":request_id, "remember":remember
            }), None, CancellationToken::new(), |_| {}).unwrap()
            .reply.await.unwrap()
    }

    #[tokio::test]
    async fn a_reused_grant_pins_the_shell_through_process_construction() {
        use dim_agent_capabilities::{
            host::{ToolDriver, ToolExecutionContext},
            tool_registry::definition,
        };
        use dim_agent_types::{InputMode, ToolCall, ToolDefinition, ToolResult};

        // Simulate a preference change after the repeat has passed admission.
        // Build the actual process spec, without spawning a process.
        #[derive(Default)]
        struct ExecProbe(std::sync::Mutex<Vec<PathBuf>>);
        impl ToolDriver for ExecProbe {
            fn definitions(&self) -> Vec<ToolDefinition> {
                vec![ToolDefinition {
                    risk: Some("execute_process".into()),
                    ..definition("exec", "Check shell", json!({"type":"object"}))
                }]
            }

            fn execute(
                &self,
                call: ToolCall,
                _: ToolExecutionContext,
                _: CancellationToken,
            ) -> HostFuture<'_, ToolResult> {
                Box::pin(async move {
                    let current = if self.0.lock().unwrap().is_empty() {
                        windows(ShellEdition::Cmd)
                    } else {
                        windows_shell(ShellEdition::Wsl, ShellSource::Wsl("Debian".into()))
                    };
                    let command = call.input["command"].as_str().unwrap();
                    let (spec, _) = current
                        .build_process_spec(command, &std::env::temp_dir())
                        .await
                        .unwrap();
                    if spec.executable == PathBuf::from("wsl.exe") {
                        assert_eq!(&spec.args[..2], ["--distribution", "Ubuntu"]);
                    }
                    self.0.lock().unwrap().push(spec.executable);
                    Ok(ToolResult::text("ok"))
                })
            }
        }

        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::install(&mut builder);
        defaults::mock_model_hosts(&mut builder);
        let tools = Arc::new(ExecProbe::default());
        defaults::tool_host(&mut builder, tools.clone());
        install(&mut builder);
        let host = MinimalHost::start(&builder).await.unwrap();
        let platform = host.root().provide(windows(ShellEdition::Cmd)).unwrap();
        let mut config = SessionConfig::default();
        config.tools = Some(vec!["exec".into()]);
        config.permission_policy.preset = PermissionPreset::WorkspaceWrite;
        let session = host.create_session(config).await.unwrap();
        let approval = session.service::<Approval>("main").unwrap();
        let run = async |ask: bool| {
            session
                .submit(
                    r#"tool:exec {"command":"git status"}"#.into(),
                    InputMode::Queue,
                    "main",
                )
                .await
                .unwrap();
            if ask {
                let id = pending_id(&approval).await;
                approve(&session, &id, true).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(5), session.idle("main"))
                .await
                .unwrap()
                .unwrap();
        };
        run(true).await;
        run(false).await;
        platform.dispose().await.unwrap();
        host.root().provide(windows(ShellEdition::Wsl)).unwrap();
        run(true).await;
        assert_eq!(
            *tools.0.lock().unwrap(),
            ["cmd.exe", "cmd.exe", "wsl.exe"].map(PathBuf::from)
        );
        session.close().await.unwrap();
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn cmd_approval_does_not_cover_wsl() {
        check_scope(windows(ShellEdition::Cmd), windows(ShellEdition::Wsl)).await;
    }

    #[tokio::test]
    async fn wsl_approval_does_not_cover_git_bash() {
        check_scope(windows(ShellEdition::Wsl), windows(ShellEdition::GitBash)).await;
    }

    #[tokio::test]
    async fn changing_the_default_distribution_invalidates_pending_and_saved_grants() {
        check_scope(
            windows(ShellEdition::Wsl),
            windows_shell(ShellEdition::Wsl, ShellSource::Wsl("Debian".into())),
        )
        .await;
    }

    async fn start_host() -> MinimalHost {
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::install(&mut builder);
        defaults::mock_hosts(&mut builder);
        install(&mut builder);
        MinimalHost::start(&builder).await.unwrap()
    }

    #[tokio::test]
    async fn a_repeat_after_dispatch_sees_only_an_accepted_grant() {
        use futures_util::poll;
        use std::pin::pin;

        let host = start_host().await;
        host.root().provide(windows(ShellEdition::Cmd)).unwrap();
        let mut config = SessionConfig::default();
        config.permission_policy.preset = PermissionPreset::WorkspaceWrite;
        let session = host.create_session(config).await.unwrap();
        let approval = session.service::<Approval>("main").unwrap();
        let commands = session.service::<CommandApprovals>("main").unwrap();
        let command = "git status";
        for denied in [true, false] {
            let mut call = pin!(approval.admit(
                exec(command),
                Some("execute_process"),
                CancellationToken::new(),
            ));
            assert!(poll!(&mut call).is_pending());
            let mut id = None;
            approval.replay(|request| id = Some(request.approval_id.clone()));
            let id = id.unwrap();
            // Queue a competing denial first to exercise a rejected response.
            let mut deny = pin!(approval.respond(&id, ApprovalDecision::Deny));
            if denied {
                assert!(poll!(&mut deny).is_pending());
            }
            let mut reply = pin!(commands.approve(&approval, &id, true));
            assert!(poll!(&mut reply).is_pending());
            // Let the tool finish while the RPC future remains suspended.
            let result = tokio::time::timeout(Duration::from_secs(5), call)
                .await
                .unwrap();
            let (repeat, response) = tokio::join!(biased; decision(&session, command), reply);
            if denied {
                deny.await.unwrap();
                assert!(result.is_err() && response.is_err());
                assert!(matches!(repeat, Decision::Ask { .. }));
            } else {
                result.unwrap();
                response.unwrap();
                assert_eq!(repeat, Decision::Allow);
            }
        }
        session.close().await.unwrap();
        host.close().await.unwrap();
    }

    async fn pending_id(approval: &Approval) -> String {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut id = None;
                approval.replay(|request| id = Some(request.approval_id.clone()));
                if let Some(id) = id {
                    break id;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }

    async fn check_scope(active: HostPlatform, other: HostPlatform) {
        let host = start_host().await;
        let mut platform = host.root().provide(active.clone()).unwrap();
        let mut config = SessionConfig::default();
        config.permission_policy.preset = PermissionPreset::WorkspaceWrite;
        let session = host.create_session(config).await.unwrap();
        let approval = session.service::<Approval>("main").unwrap();
        let command = "git status";
        for remember in [false, true] {
            assert!(matches!(
                decision(&session, command).await,
                Decision::Ask { .. }
            ));
            let pending = tokio::spawn({
                let approval = approval.clone();
                async move {
                    approval
                        .admit(
                            exec(command),
                            Some("execute_process"),
                            CancellationToken::new(),
                        )
                        .await
                }
            });
            let id = pending_id(&approval).await;
            platform.dispose().await.unwrap();
            let switched = host.root().provide(other.clone()).unwrap();
            assert!(approve(&session, &id, remember).await.is_err());
            switched.dispose().await.unwrap();
            platform = host.root().provide(active.clone()).unwrap();
            approve(&session, &id, remember).await.unwrap();
            pending.await.unwrap().unwrap();
            assert!(approve(&session, &id, true).await.is_err());
        }
        assert_eq!(decision(&session, command).await, Decision::Allow);
        assert!(matches!(
            decision(&session, "git status --short").await,
            Decision::Ask { .. }
        ));
        platform.dispose().await.unwrap();
        let switched = host.root().provide(other).unwrap();
        assert!(matches!(
            decision(&session, command).await,
            Decision::Ask { .. }
        ));
        switched.dispose().await.unwrap();
        host.root().provide(active).unwrap();
        assert_eq!(decision(&session, command).await, Decision::Allow);
        session.close().await.unwrap();
        host.close().await.unwrap();
    }
}
