pub mod background;
pub mod exec;
pub mod file_reads;
pub mod files;
pub mod mentions;
mod pending;
pub mod repository;
pub mod resource_request;
pub mod tool_binding;
pub mod tool_executor;
pub use pending::call_positions;
pub use resource_request::{
    REQUEST_RESOURCE_ACCESS_TOOL, ResourceAccessRequest, is_human_required_tool,
};

use crate::{
    environment::{ResolvedSessionEnv, SessionEnvError, SessionEnvironments},
    host::{
        HostError, HostFuture, SessionFiles, ToolConcurrency, ToolDriver, ToolExecutionContext,
        ToolHost,
    },
    host_platform::{HostInfo, HostPlatform, OutputPageError},
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TimelineTree,
};
use background::BackgroundExecPlugin;
use dim_agent_runtime::{
    AgentBuilder, CAPABILITY_RELOADING, CollaborationRole, Names, PartRegistry, PartScope,
    SessionScope, line_owner,
};
use dim_agent_types::*;
use file_reads::{FileReads, FileReadsPlugin};
use files::{FileTools, FileWriteCoordinator};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use std::{path::PathBuf, sync::Arc};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub const TOOL_NAMES: [&str; 8] = [
    "read",
    "write",
    "edit",
    "glob",
    "grep",
    "exec",
    "exec_stop",
    REQUEST_RESOURCE_ACCESS_TOOL,
];
const OUTPUT_METHOD: &str = "session.exec.output";
const PAGE_OUTPUT_METHOD: &str = "session.exec.output.page";
const FILES_NAMESPACE: &str = "session.files";
const SEARCH_METHOD: &str = "session.files.search";
const CHANGES_METHOD: &str = "session.files.changes";

pub(crate) struct ConfiguredToolBoundary(pub(crate) Option<crate::host_platform::FileToolBoundary>);

#[derive(Debug, Clone)]
pub struct WorkspaceToolsConfig {
    pub output_root: PathBuf,
    pub boundary: Option<crate::host_platform::FileToolBoundary>,
}

pub fn install(builder: &mut AgentBuilder, config: WorkspaceToolsConfig) {
    builder.plugin(move |names| {
        Ok(Box::new(WorkspaceToolsOwner::new(names, config.clone())?) as Box<dyn DynPlugin>)
    });
    builder.require_part("WorkspaceTools");
    builder.require_part("FileReads");
    builder.require_part("BackgroundExec");
}

struct WorkspaceToolsOwner {
    parts: Key<PartRegistry>,
    config: WorkspaceToolsConfig,
}
impl WorkspaceToolsOwner {
    fn new(names: &Names<'_>, config: WorkspaceToolsConfig) -> rutis::Result<Self> {
        Ok(Self {
            parts: names.key()?,
            config,
        })
    }
}
impl DynPlugin for WorkspaceToolsOwner {
    fn name(&self) -> &str {
        "WorkspaceToolsOwner"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.parts.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let parts = ctx.require_at(&self.parts)?;
            ctx.provide_as::<mentions::MentionIndex>(Arc::new(mentions::MentionIndex::default()))?;
            ctx.provide_as::<FileWriteCoordinator>(Arc::new(FileWriteCoordinator::default()))?;
            if ctx
                .get::<crate::file_storage::images::ImageDecodeBudget>()
                .is_none()
            {
                ctx.provide_as::<crate::file_storage::images::ImageDecodeBudget>(Arc::default())?;
            }
            ctx.provide_as::<ConfiguredToolBoundary>(Arc::new(ConfiguredToolBoundary(
                self.config.boundary.clone(),
            )))?;
            let config = self.config.clone();
            parts.register(ctx, PartScope::Session, "WorkspaceTools", move |mount| {
                Ok(Some(
                    Box::new(WorkspaceToolsPlugin::new(mount.names, config.clone())?)
                        as Box<dyn DynPlugin>,
                ))
            })?;
            parts.register(ctx, PartScope::Branch, "FileReads", |mount| {
                Ok(Some(
                    Box::new(FileReadsPlugin::new(mount.names)?) as Box<dyn DynPlugin>
                ))
            })?;
            parts.register(ctx, PartScope::Branch, "BackgroundExec", |mount| {
                Ok(Some(
                    Box::new(BackgroundExecPlugin::new(mount.names)?) as Box<dyn DynPlugin>
                ))
            })?;
            Ok(Effect::Done)
        })
    }
}

pub(crate) struct WorkspaceTools {
    ctx: Ctx,
    facts: Key<crate::permission::file_access::FileAccessFacts>,
    grants: Option<Key<crate::permission::session_grants::SessionGrants>>,
    platform: Arc<HostPlatform>,
    host: HostInfo,
    cwd: PathBuf,
    output_dir: PathBuf,
    owner: Option<Arc<SessionFiles>>,
    image_decode_budget: Arc<crate::file_storage::images::ImageDecodeBudget>,
    session_id: String,
    member: bool,
    interactive: bool,
    tree: Arc<TimelineTree>,
    scope: Arc<SessionScope>,
    files: FileTools,
    environments_key: Option<Key<SessionEnvironments>>,
    fallback_environments: Arc<SessionEnvironments>,
    lifecycle: CancellationToken,
    calls: TaskTracker,
}

fn tool_concurrency(name: &str) -> ToolConcurrency {
    match name {
        "read" | "glob" | "grep" => ToolConcurrency::Concurrent,
        _ => ToolConcurrency::Exclusive,
    }
}

impl WorkspaceTools {
    pub(crate) async fn local_sandbox_grants(
        &self,
        cancel: CancellationToken,
    ) -> Result<Vec<crate::host_platform::SandboxGrant>, HostError> {
        let active = match self.grants.as_ref().and_then(|key| self.ctx.get_at(key)) {
            Some(grants) => crate::permission::session_grants::read_grants(&grants, cancel).await?,
            None => Vec::new(),
        };
        let mut entries = crate::permission::session_grants::sandbox_grants(&active);
        entries.extend(
            crate::permission::session_grants::session_file_grants(
                self.owner.as_deref(),
                &self.session_id,
                &self.output_dir,
            )
            .await?,
        );
        Ok(entries)
    }

    fn environments(&self) -> Arc<SessionEnvironments> {
        self.environments_key
            .as_ref()
            .and_then(|key| self.ctx.get_at(key))
            .unwrap_or_else(|| self.fallback_environments.clone())
    }

    pub(crate) fn show_env_attribution(&self, target: &crate::environment::MountTarget) -> bool {
        !target.is_local() || !self.environments().get().snapshot().is_local_only()
    }

    pub(crate) fn resolve_env_checked(
        &self,
        input: &JsonObject,
        expected_cwd: Option<&str>,
    ) -> Result<ResolvedSessionEnv, Box<ToolResult>> {
        let resolved = self.resolve_env(input)?;
        if let Some(expected) = expected_cwd
            && resolved.cwd != expected
        {
            return Err(Box::new(ToolResult::error(format!(
                "Execution environment `{}` changed after approval; resend the tool call.",
                resolved.target
            ))));
        }
        Ok(resolved)
    }

    pub(crate) fn resolve_env(
        &self,
        input: &JsonObject,
    ) -> Result<ResolvedSessionEnv, Box<ToolResult>> {
        let requested = input.get("env").and_then(serde_json::Value::as_str);
        self.environments()
            .get()
            .resolve(requested)
            .map_err(|error| {
                Box::new(match error {
                    SessionEnvError::NotAllowed { target } => {
                        files::env_not_allowed_result(&target)
                    }
                    SessionEnvError::Offline { target } => {
                        if let Ok(parsed) = crate::environment::MountTarget::parse(&target) {
                            files::env_offline_result(&parsed)
                        } else {
                            files::env_not_allowed_result(&target)
                        }
                    }
                    other => ToolResult::error(other.to_string()),
                })
            })
    }

    async fn run(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        let _call = self.calls.token();
        if self.lifecycle.is_cancelled() {
            return Err(HostError::Cancelled(CAPABILITY_RELOADING.into()));
        }
        let combined = self.lifecycle.child_token();
        let link = async {
            cancel.cancelled().await;
            combined.cancel();
            std::future::pending::<()>().await
        };
        let work = async {
            if call.name == "exec" {
                let background =
                    line_owner::<background::BackgroundExec>(&self.scope, &context.branch_id)
                        .map_err(|error| HostError::from_agent(error.into()))?;
                exec::execute(self, &background, &call, &context, combined.clone()).await
            } else if call.name == "exec_stop" {
                let background =
                    line_owner::<background::BackgroundExec>(&self.scope, &context.branch_id)
                        .map_err(|error| HostError::from_agent(error.into()))?;
                exec::stop(&background, &call, &combined).await
            } else if call.name == REQUEST_RESOURCE_ACCESS_TOOL {
                resource_request::execute(self, &call, combined.clone()).await
            } else if FileTools::handles(&call.name) {
                let reads = line_owner::<FileReads>(&self.scope, &context.branch_id)
                    .map_err(|error| HostError::from_agent(error.into()))?;
                let resolved =
                    match self.resolve_env_checked(&call.input, context.env_cwd.as_deref()) {
                        Ok(resolved) => resolved,
                        Err(denied) => return Ok(*denied),
                    };
                let show_env = self.show_env_attribution(&resolved.target);
                let remote_host = if resolved.target.is_local() {
                    None
                } else {
                    match crate::environment::RemoteFsClient::resolve(&self.ctx, &resolved.target) {
                        Ok(client) => Some(files::FsHost::Remote(client)),
                        Err(crate::environment::RemoteEnvError::Offline { target })
                            if resolved.on_demand =>
                        {
                            return Ok(files::env_unknown_result(&target));
                        }
                        Err(crate::environment::RemoteEnvError::Offline { target }) => {
                            return Ok(files::env_offline_result(&target));
                        }
                        Err(error) => return Err(HostError::failed(error.to_string())),
                    }
                };
                self.files
                    .execute_for_env(
                        files::FileExecutionEnv {
                            target: &resolved.target,
                            cwd: std::path::Path::new(&resolved.cwd),
                            remote_host,
                            session_files: self.owner.as_deref(),
                            session_id: &self.session_id,
                            show_env,
                            on_demand: resolved.on_demand,
                        },
                        &call,
                        &reads,
                        combined.clone(),
                    )
                    .await
            } else {
                Ok(ToolResult::error(format!("Unknown tool: {}", call.name)))
            }
        };
        let result = tokio::select! {
            biased;
            _ = link => unreachable!("the link never completes"),
            result = work => result,
        };
        let mut result = match result {
            Err(HostError::Cancelled(_)) if self.lifecycle.is_cancelled() => {
                return Err(HostError::Cancelled(CAPABILITY_RELOADING.into()));
            }
            result => result?,
        };
        if let Some(owner) = &self.owner {
            crate::file_storage::session_files::store_result(
                owner,
                &self.session_id,
                &mut result,
                &self.image_decode_budget,
                &combined,
            )
            .await?;
        }
        self.register_output(&result).await?;
        Ok(result)
    }

    async fn register_output(&self, result: &ToolResult) -> Result<(), HostError> {
        let Some(owner) = &self.owner else {
            return Ok(());
        };
        let Some(fields) = &result.structured_content else {
            return Ok(());
        };
        if fields
            .get("env")
            .and_then(|value| value.as_str())
            .is_some_and(|env| env != crate::environment::LOCAL_TARGET)
        {
            return Ok(());
        }
        let Some(path) = fields.get("outputPath").and_then(|value| value.as_str()) else {
            return Ok(());
        };
        if path.starts_with(crate::host::BLOB_REF_PREFIX) {
            return Ok(());
        }
        let path = PathBuf::from(path);
        if !path.exists() {
            return Ok(());
        }
        if !path.starts_with(&self.output_dir) {
            return Err(HostError::failed(format!(
                "Output path {} is outside the Session's output directory",
                path.display()
            )));
        }
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner)
            .register(self.session_id.clone(), path)
            .await
            .map_err(|failure| HostError::failed(failure.to_string()))
    }
}

impl ToolDriver for WorkspaceTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = FileTools::definitions();
        definitions.push(exec::definition_for(&self.host));
        definitions.push(exec::stop_definition());
        if !self.member && self.interactive {
            definitions.push(resource_request::definition());
        }
        definitions
    }
    fn concurrency(&self, call: &ToolCall) -> ToolConcurrency {
        tool_concurrency(&call.name)
    }
    fn resolve_write(
        &self,
        mut call: ToolCall,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolCall> {
        Box::pin(async move {
            if self.lifecycle.is_cancelled() {
                return Err(HostError::Cancelled(CAPABILITY_RELOADING.into()));
            }
            if matches!(call.name.as_str(), "write" | "edit")
                && let Some(path) = call.input.get("path").and_then(|value| value.as_str())
                && !path.is_empty()
            {
                let Ok(resolved) = self.resolve_env(&call.input) else {
                    return Ok(call);
                };
                let remote_host = if resolved.target.is_local() {
                    None
                } else {
                    match crate::environment::RemoteFsClient::resolve(&self.ctx, &resolved.target) {
                        Ok(client) => Some(files::FsHost::Remote(client)),
                        Err(_) => return Ok(call),
                    }
                };
                let cwd = PathBuf::from(&resolved.cwd);
                let resolve =
                    self.files
                        .resolve_write_target_in(&cwd, remote_host.as_ref(), path, &cancel);
                let path = tokio::select! {
                    target = resolve => target
                        .map_err(|error| HostError::failed(error.to_string()))?,
                    _ = cancel.cancelled() => {
                        return Err(HostError::Cancelled("Tool execution cancelled.".into()));
                    }
                };
                let path = path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| HostError::failed("The resolved write path is not UTF-8"))?;
                call.input
                    .insert("path".into(), serde_json::Value::String(path));
                if call.input.get("env").is_none_or(serde_json::Value::is_null) {
                    call.input.insert(
                        "env".into(),
                        serde_json::Value::String(resolved.target.as_str().to_owned()),
                    );
                }
            }
            Ok(call)
        })
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(self.run(call, context, cancel))
    }
}

struct WorkspaceToolsPlugin {
    facts: Key<crate::permission::file_access::FileAccessFacts>,
    grants: Option<Key<crate::permission::session_grants::SessionGrants>>,
    host: Key<ToolHost>,
    platform: Key<HostPlatform>,
    session_config: Key<SessionScope>,
    identity: Key<SessionScope>,
    tree: Key<TimelineTree>,
    methods: Key<SessionMethods>,
    mentions: Key<mentions::MentionIndex>,
    environments: Option<Key<SessionEnvironments>>,
    config: WorkspaceToolsConfig,
    coordinator: Key<FileWriteCoordinator>,
}
impl WorkspaceToolsPlugin {
    fn new(names: &Names<'_>, config: WorkspaceToolsConfig) -> rutis::Result<Self> {
        Ok(Self {
            facts: names.key()?,
            grants: names
                .registered::<crate::permission::session_grants::SessionGrants>()
                .then(|| names.key::<crate::permission::session_grants::SessionGrants>())
                .transpose()?,
            host: names.key()?,
            platform: names.key()?,
            session_config: names.key()?,
            identity: names.key()?,
            tree: names.key()?,
            methods: names.key()?,
            mentions: names.key()?,
            environments: names
                .registered::<SessionEnvironments>()
                .then(|| names.key::<SessionEnvironments>())
                .transpose()?,
            config,
            coordinator: Key::of(),
        })
    }
}
fn line_face_error<'a>(
    scope: &'a dim_agent_runtime::SessionScope,
    line: &'a str,
) -> impl Fn(dim_agent_runtime::RouteError) -> RpcError + 'a {
    move |error| match dim_agent_runtime::line_selection(scope, line) {
        dim_agent_runtime::LineSelection::Ended => {
            RpcError::from(dim_agent_runtime::AgentError::BranchEnded(line.to_owned()))
        }
        dim_agent_runtime::LineSelection::Absent => RpcError::app(
            -32000,
            "session_invalid_input",
            "branchId names no line of this Session",
        ),
        dim_agent_runtime::LineSelection::Live | dim_agent_runtime::LineSelection::Closing => {
            RpcError::from(error)
        }
    }
}

impl DynPlugin for WorkspaceToolsPlugin {
    fn name(&self) -> &str {
        "WorkspaceTools"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.platform.erase(),
            self.session_config.erase(),
            self.identity.erase(),
            self.tree.erase(),
            self.methods.erase(),
            self.mentions.erase(),
            self.coordinator.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            #[cfg(not(any(unix, windows)))]
            if self.config.boundary.is_some() {
                return Err(rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                    "the file-tool root boundary needs handle-based path operations, which this platform does not provide".into(),
                )));
            }
            let platform = ctx.require_at(&self.platform)?;
            let host = platform
                .info()
                .await
                .map_err(|error| rutis::Error::msg(error.to_string()))?;
            let config = Arc::new(
                ctx.require_at(&self.session_config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let identity = ctx.require_at(&self.identity)?;
            let tree = ctx.require_at(&self.tree)?;
            let methods = ctx.require_at(&self.methods)?;
            let coordinator = ctx.require_at(&self.coordinator)?;
            let cwd = PathBuf::from(&config.cwd);
            let output_dir = self.config.output_root.join(identity.session_id());
            let home = self.config.boundary.as_ref().map_or_else(
                || PathBuf::from(&host.home),
                |boundary| boundary.home.clone(),
            );
            let fallback_environments = Arc::new(crate::environment::resolve_session_environments(
                ctx,
                &identity.session_id(),
                &config,
            )?);
            let image_decode_budget = ctx
                .get::<crate::file_storage::images::ImageDecodeBudget>()
                .unwrap_or_default();
            let tools = Arc::new(WorkspaceTools {
                ctx: ctx.clone(),
                facts: self.facts.clone(),
                grants: self.grants.clone(),
                files: FileTools::with_coordinator(
                    cwd.clone(),
                    home,
                    output_dir.clone(),
                    coordinator,
                    self.config.boundary.clone(),
                )
                .with_image_decode_budget(image_decode_budget.clone())
                .with_fs_host_resolver({
                    let ctx = ctx.clone();
                    Arc::new(move |cancel: CancellationToken| {
                        let ctx = ctx.clone();
                        Box::pin(async move {
                            let storage = {
                                let lookup = ctx.clone();
                                tokio::task::spawn_blocking(move || {
                                    lookup.get::<crate::file_storage::FileStorage>()
                                })
                            };
                            tokio::select! {
                                resolved = storage => resolved.ok().flatten()
                                    .map(crate::workspace_tools::files::FsHost::Local),
                                _ = cancel.cancelled() => None,
                            }
                        })
                    })
                }),
                output_dir,
                owner: ctx.get::<SessionFiles>(),
                image_decode_budget,
                session_id: identity.session_id().clone(),
                member: config.collaboration_role == CollaborationRole::Member,
                interactive: config.interactive,
                cwd,
                platform,
                host,
                tree,
                scope: identity.clone(),
                environments_key: self.environments.clone(),
                fallback_environments,
                lifecycle: CancellationToken::new(),
                calls: TaskTracker::new(),
            });
            let owner = tools.clone();
            ctx.effect(move || async move {
                owner.lifecycle.cancel();
                owner.calls.close();
                owner.calls.wait().await;
                Ok(())
            })?;
            let mentions = ctx.require_at(&self.mentions)?;
            let search_root = tools.cwd.clone();
            let tools_host = tools.clone();
            SessionMethods::register_handler(
                &methods,
                ctx,
                FILES_NAMESPACE,
                vec![
                    MethodDecl::new(SEARCH_METHOD, false, Interruption::Report),
                    MethodDecl::new(CHANGES_METHOD, false, Interruption::Report),
                ],
                Arc::new(move |call, cancel, _| {
                    let MethodCall {
                        method,
                        params: value,
                        ..
                    } = call;
                    let files_host = tools_host.clone();
                    let (root, mentions) = (search_root.clone(), mentions.clone());
                    Box::pin(async move {
                        if method == CHANGES_METHOD {
                            #[derive(serde::Deserialize)]
                            #[serde(rename_all = "camelCase", deny_unknown_fields)]
                            struct ChangesParams {
                                session_id: String,
                            }
                            let ChangesParams { session_id } = params(value)?;
                            if session_id.is_empty() {
                                return Err(RpcError::invalid("sessionId must not be empty"));
                            }
                            return reply(repository::workspace_changes(&root, &cancel).await?);
                        }
                        #[derive(serde::Deserialize)]
                        #[serde(rename_all = "camelCase", deny_unknown_fields)]
                        struct Params {
                            session_id: String,
                            query: String,
                            limit: Option<usize>,
                        }
                        let Params {
                            session_id,
                            query,
                            limit,
                        } = params(value)?;
                        if session_id.is_empty() {
                            return Err(RpcError::invalid("sessionId must not be empty"));
                        }
                        let active_env =
                            files_host
                                .environments()
                                .get()
                                .resolve(None)
                                .map_err(|error| {
                                    RpcError::app(-32000, "env_invalid", error.to_string())
                                })?;
                        let (active_root, fs_host) = if !active_env.target.is_local() {
                            let client = crate::environment::RemoteFsClient::resolve(
                                &files_host.ctx,
                                &active_env.target,
                            )
                            .map_err(|error| {
                                RpcError::app(-32000, "env_offline", error.to_string())
                            })?;
                            (
                                PathBuf::from(active_env.cwd),
                                Some(files::FsHost::Remote(client)),
                            )
                        } else {
                            (
                                PathBuf::from(active_env.cwd),
                                files_host.files.resolve_fs_host(&cancel).await,
                            )
                        };
                        let candidates = match fs_host {
                            Some(host) => {
                                let found = host
                                    .mentions(&active_root, query, limit, cancel)
                                    .await
                                    .map_err(|error| {
                                        RpcError::app(
                                            -32000,
                                            "session_files_failed",
                                            error.into_host_error().to_string(),
                                        )
                                    })?;
                                found
                                    .candidates
                                    .iter()
                                    .map(|candidate| {
                                        serde_json::json!({
                                            "relativePath": candidate.relative_path,
                                            "absolutePath": candidate.absolute_path,
                                            "dir": candidate.dir,
                                        })
                                    })
                                    .collect::<Vec<_>>()
                            }
                            None => {
                                let (index, root, query) =
                                    (mentions.clone(), root.clone(), query.clone());
                                let limit = crate::workspace_tools::mentions::parse_limit(limit);
                                let found = tokio::task::spawn_blocking(move || {
                                    index.search(&root, &query, limit)
                                })
                                .await
                                .map_err(|error| {
                                    RpcError::app(
                                        -32000,
                                        "session_files_failed",
                                        format!("the mention search failed: {error}"),
                                    )
                                })?;
                                found
                                    .iter()
                                    .map(|candidate| {
                                        serde_json::json!({
                                            "relativePath": candidate.relative_path,
                                            "absolutePath": candidate.absolute_path.to_string_lossy(),
                                            "dir": candidate.dir,
                                        })
                                    })
                                    .collect::<Vec<_>>()
                            }
                        };
                        reply(serde_json::json!({"candidates": candidates}))
                    })
                }),
            )?;
            let pending_tree = tools.tree.clone();
            SessionMethods::register_handler(
                &methods,
                ctx,
                "session.exec.pending",
                vec![MethodDecl::new(
                    "session.exec.pending",
                    false,
                    Interruption::Report,
                )],
                Arc::new(move |call, cancel, _| {
                    let tree = pending_tree.clone();
                    Box::pin(async move { pending::read(&tree, call.params, &cancel).await })
                }),
            )?;
            let finished_tree = tools.tree.clone();
            SessionMethods::register_handler(
                &methods,
                ctx,
                "session.exec.finished",
                vec![MethodDecl::new(
                    "session.exec.finished",
                    false,
                    Interruption::Report,
                )],
                Arc::new(move |call, cancel, _| {
                    let tree = finished_tree.clone();
                    Box::pin(async move { pending::finished(&tree, call.params, &cancel).await })
                }),
            )?;
            let scope = tools.scope.clone();
            SessionMethods::register_handler(
                &methods,
                ctx,
                OUTPUT_METHOD,
                vec![
                    MethodDecl::new(OUTPUT_METHOD, false, Interruption::Report),
                    MethodDecl::new(PAGE_OUTPUT_METHOD, false, Interruption::Report),
                ],
                Arc::new(move |call, _, _| {
                    let MethodCall {
                        method,
                        params: value,
                        ..
                    } = call;
                    let identity = scope.clone();
                    Box::pin(async move {
                        if method == PAGE_OUTPUT_METHOD {
                            #[derive(serde::Deserialize)]
                            #[serde(rename_all = "camelCase", deny_unknown_fields)]
                            struct PageParams {
                                session_id: String,
                                branch_id: String,
                                task_id: String,
                                cursor: Option<u64>,
                                limit: Option<u64>,
                            }
                            let PageParams {
                                session_id,
                                branch_id,
                                task_id,
                                cursor,
                                limit,
                            } = params(value)?;
                            if session_id.is_empty() || branch_id.is_empty() || task_id.is_empty() {
                                return Err(RpcError::invalid(
                                    "sessionId, branchId and taskId must not be empty",
                                ));
                            }
                            let limit =
                                limit.unwrap_or(crate::host_platform::output::OUTPUT_PAGE_BYTES);
                            let page = line_owner::<background::BackgroundExec>(
                                &identity,
                                &branch_id,
                            )
                            .map_err(line_face_error(&identity, &branch_id))?
                            .output_page(task_id, cursor.unwrap_or(0), limit)
                                .await
                                .map_err(|error| match error {
                                    OutputPageError::Unknown => RpcError::app(
                                        -32000,
                                        "exec_task_unknown",
                                        "No such task is known on this branch",
                                    ),
                                    OutputPageError::Unavailable => RpcError::app(
                                        -32000,
                                        "exec_output_unavailable",
                                        "The task's output file is no longer available; it was removed or its Session was deleted",
                                    ),
                                    OutputPageError::EnvOffline { target } => RpcError::app(
                                        -32000,
                                        "env_offline",
                                        format!(
                                            "Environment `{target}` is offline; the task's output cannot be read while it is disconnected"
                                        ),
                                    ),
                                    OutputPageError::Closed => RpcError::reloading(),
                                    OutputPageError::InvalidLimit => {
                                        RpcError::invalid("limit must be at least 1")
                                    }
                                    OutputPageError::Read(error) => error.into(),
                                })?;
                            return reply(page);
                        }
                        #[derive(serde::Deserialize)]
                        #[serde(rename_all = "camelCase", deny_unknown_fields)]
                        struct Params {
                            session_id: String,
                            branch_id: String,
                            task_id: String,
                        }
                        let Params {
                            session_id,
                            branch_id,
                            task_id,
                        } = params(value)?;
                        if session_id.is_empty() || branch_id.is_empty() || task_id.is_empty() {
                            return Err(RpcError::invalid(
                                "sessionId, branchId and taskId must not be empty",
                            ));
                        }
                        let text = line_owner::<background::BackgroundExec>(&identity, &branch_id)
                            .map_err(line_face_error(&identity, &branch_id))?
                            .output(task_id)
                            .await
                            .map_err(|error| match error {
                                background::TaskError::Unknown => RpcError::app(
                                    -32000,
                                    "exec_task_unknown",
                                    "No live output is available for this task",
                                ),
                                background::TaskError::EnvOffline { target } => RpcError::app(
                                    -32000,
                                    "env_offline",
                                    format!(
                                        "Environment `{target}` is offline; live output cannot be read while it is disconnected"
                                    ),
                                ),
                                background::TaskError::Closed => RpcError::reloading(),
                                background::TaskError::Read(error) => error.into(),
                                background::TaskError::Running => RpcError::app(
                                    -32000,
                                    "exec_task_running",
                                    "The task is still running",
                                ),
                            })?;
                        Ok(serde_json::json!({"text":text}))
                    })
                }),
            )?;
            ctx.provide_at(self.host.clone(), Arc::new(ToolHost::new(tools)))?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_reads_share_a_step_and_every_other_tool_orders() {
        for name in ["read", "glob", "grep"] {
            assert_eq!(
                tool_concurrency(name),
                ToolConcurrency::Concurrent,
                "{name} changes nothing another call of the batch can observe"
            );
        }
        for name in ["write", "edit", "exec", "exec_stop", "unknown"] {
            assert_eq!(
                tool_concurrency(name),
                ToolConcurrency::Exclusive,
                "{name} changes state or is not declared"
            );
        }
    }
}
