use crate::{
    config::CodeModeConfig,
    interpreter::run_program,
    process::{CodeModeSlots, CodeModeSlotsError},
    tool_state::{self, WatcherDeps},
};
use dim_agent_capabilities::{
    host::ToolExecutionContext,
    tool_registry::{ToolRegistry, ToolSourcesView},
    workspace_tools::tool_executor::ToolExecutor,
};
use dim_agent_runtime::{
    BRANCH_GROUP, BranchLifecycle, BranchOpening, Dispatcher, Names, PublicService, SESSION_GROUP,
    SessionScope, Timeline,
};
use dim_agent_types::ToolResult;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, InstanceId, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunProgram {
    pub outer_call_id: String,
    pub code: String,
    pub context: ToolExecutionContext,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum CodeModeError {
    #[error("{message}")]
    InvalidInput { message: String },
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    Runtime { message: String },
}

impl From<CodeModeSlotsError> for CodeModeError {
    fn from(error: CodeModeSlotsError) -> Self {
        match error {
            CodeModeSlotsError::Closed { message } => Self::Closed { message },
            CodeModeSlotsError::Cancelled { message } => Self::Cancelled { message },
            CodeModeSlotsError::WorkFailed { message, .. } => Self::Runtime { message },
        }
    }
}

#[derive(Clone)]
pub struct CodeModeLine {
    session_id: String,
    executor: Arc<ToolExecutor>,
    slots: Arc<CodeModeSlots>,
    config: Arc<CodeModeConfig>,
}

#[rutis::service(name = "codeModeLine")]
impl CodeModeLine {
    pub async fn run(&self, request: RunProgram) -> Result<ToolResult, CodeModeError> {
        if request.outer_call_id.trim().is_empty() {
            return Err(CodeModeError::InvalidInput {
                message: "outerCallId must not be empty".into(),
            });
        }
        if request.code.is_empty() {
            return Err(CodeModeError::InvalidInput {
                message: "code must not be empty".into(),
            });
        }
        if request.code.len() > self.config.max_code_bytes {
            return Err(CodeModeError::InvalidInput {
                message: format!(
                    "Code Mode program exceeds the {} byte code limit",
                    self.config.max_code_bytes
                ),
            });
        }
        if request.context.turn_id.trim().is_empty()
            || request.context.request_id.trim().is_empty()
            || request.context.branch_id.trim().is_empty()
        {
            return Err(CodeModeError::InvalidInput {
                message: "context identifiers must not be empty".into(),
            });
        }
        let cancel = self
            .executor
            .batch_cancel(&request.context)
            .unwrap_or_default();
        let executor = self.executor.clone();
        let config = self.config.clone();
        let memory = CodeModeSlots::memory_budget(&self.slots);
        let RunProgram {
            outer_call_id,
            code,
            context,
        } = request;
        CodeModeSlots::run_for_session(
            &self.slots,
            &self.session_id,
            cancel,
            move |run_cancel| async move {
                run_program(
                    executor,
                    config,
                    memory,
                    outer_call_id,
                    code,
                    context,
                    run_cancel,
                )
                .await
            },
        )
        .await
        .map_err(CodeModeError::from)?
    }
}

impl PublicService for CodeModeLine {}

pub struct CodeModeBranchPlugin {
    session: InstanceId,
    identity: Key<SessionScope>,
    executor: Key<ToolExecutor>,
    slots: Key<CodeModeSlots>,
    registry: Key<ToolRegistry>,
    sources: Key<ToolSourcesView>,
    timeline: Key<Timeline>,
    phase: Key<BranchLifecycle>,
    opening: Key<BranchOpening>,
    dispatcher: Key<Dispatcher>,
    line: Key<CodeModeLine>,
    config: Arc<CodeModeConfig>,
}

impl CodeModeBranchPlugin {
    pub(crate) fn with_config(
        names: &Names<'_>,
        config: Arc<CodeModeConfig>,
    ) -> Result<Self, Error> {
        Ok(Self {
            session: names.instance(SESSION_GROUP)?,
            identity: names.key()?,
            executor: names.key()?,
            slots: names.key()?,
            registry: names.key()?,
            sources: names.key()?,
            timeline: names.key()?,
            phase: names.key()?,
            opening: Key::of().instance(names.instance(BRANCH_GROUP)?),
            dispatcher: names.key()?,
            line: names.key()?,
            config,
        })
    }
}

impl DynPlugin for CodeModeBranchPlugin {
    fn name(&self) -> &str {
        "CodeModeBranch"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.identity.erase(),
            self.executor.erase(),
            self.slots.erase(),
            self.registry.erase(),
            self.sources.erase(),
            self.timeline.erase(),
            self.phase.erase(),
            self.opening.erase(),
            self.dispatcher.erase(),
        ]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let identity = ctx.require_at(&self.identity)?;
            let executor = ctx.require_at(&self.executor)?;
            let slots = ctx.require_at(&self.slots)?;
            let registry = ctx.require_at(&self.registry)?;
            let sources = ctx.require_at(&self.sources)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let phase = ctx.require_at(&self.phase)?;
            let opening = ctx.require_at(&self.opening)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            tool_state::install(
                ctx,
                WatcherDeps {
                    session: self.session,
                    registry,
                    sources,
                    timeline,
                    phase,
                    opening,
                    dispatcher,
                },
            )?;
            let line = Arc::new(CodeModeLine {
                session_id: identity.session_id(),
                executor,
                slots,
                config: self.config.clone(),
            });
            ctx.provide_at(self.line.clone(), line)?;
            Ok(Effect::Done)
        })
    }
}
