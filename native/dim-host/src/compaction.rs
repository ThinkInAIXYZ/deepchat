use dim_agent_capabilities::{
    context_model::adopted_config,
    context_preparation::{ContextOpError, ContextPreparation},
    host::{ContextCounter, ContextModel, ContextModelHost, HostError},
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params, reply},
    prompt_state::PromptSnapshot,
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{AgentBuilder, Feature};
use dim_agent_types::ModelRequest;
use dim_app_server::{protocol::SessionOrigin, storage::SessionStore};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

const DEFAULT_TRIGGER_PERCENT: f64 = 80.0;
const CAPACITY: usize = 256;

/// Authorization is part of the existing context reply. Associate it only with the exact
/// preparation, including its validation pass, never with the next step or another branch.
#[derive(Default)]
pub(crate) struct PreparedTriggers(Mutex<VecDeque<(String, String, Option<f64>)>>);

fn custom(value: Option<f64>) -> Option<f64> {
    value.filter(|v| (5.0..=95.0).contains(v) && *v != DEFAULT_TRIGGER_PERCENT)
}

impl PreparedTriggers {
    pub(crate) fn record(&self, session: &str, request: &str, percent: Option<f64>) {
        let mut entries = self.0.lock().unwrap();
        if entries.len() == CAPACITY {
            entries.pop_front();
        }
        entries.push_back((session.to_owned(), request.to_owned(), custom(percent)));
    }

    pub(crate) async fn resolve(
        &self,
        session: &str,
        root: &OnceCell<String>,
        sessions: &SessionStore,
        request: &ModelRequest,
        cancel: CancellationToken,
    ) -> Result<Option<f64>, HostError> {
        if !crate::CONTEXT_ENABLED.get().copied().unwrap_or(false) {
            return Ok(None);
        }
        if let Some(id) = request
            .metadata
            .as_ref()
            .filter(|m| m.turn_id.is_some() && m.session_id.as_deref() == Some(session))
            .and_then(|m| m.extensions.get("requestId"))
            .and_then(|v| v.as_str())
            && let Some((_, _, percent)) = self
                .0
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|(owner, key, _)| owner == session && key == id)
        {
            return Ok(*percent);
        }

        // Usage controls, restored sessions and evicted preparations have no live reply.
        // Only the immutable delegation ancestry is memoized. Ownership and settings can change.
        let owner = root
            .get_or_try_init(|| async {
                let mut current = session.to_owned();
                for _ in 0..32 {
                    let (origin, parent) = sessions
                        .creation_record(&current)
                        .await
                        .map_err(|_| HostError::failed("Native compaction owner unavailable"))?;
                    match (origin, parent) {
                        (SessionOrigin::Internal, Some(id)) => current = id,
                        _ => return Ok(current),
                    }
                }
                Err(HostError::failed(
                    "Native delegation exceeds its ancestry bound",
                ))
            })
            .await?;
        let value =
            crate::gateway::request(json!({"kind":"compaction","sessionId":owner}), cancel, 8192)
                .await?;
        Ok(custom(value.as_f64()))
    }
}

/// A more specific method namespace leaves the native manual command and strategy untouched.
pub(crate) fn install(builder: &mut AgentBuilder) {
    if crate::CONTEXT_ENABLED.get().copied().unwrap_or(false) {
        builder.require_feature(Feature::new("DeepChatContextUsage").session(
            "DeepChatContextUsage",
            |names| {
                Ok(Box::new(Usage {
                    tree: names.key()?,
                    methods: names.key()?,
                    model: names.key()?,
                }))
            },
        ));
    }
}

struct Usage {
    tree: Key<TreeCommands>,
    methods: Key<SessionMethods>,
    model: Key<ContextModelHost>,
}

impl DynPlugin for Usage {
    fn name(&self) -> &str {
        "DeepChatContextUsage"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.methods.erase(), self.model.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let model = ctx.require_at(&self.model)?;
            let method = "session.context.usage";
            ctx.require_at(&self.methods)?.register(
                ctx,
                method,
                vec![MethodDecl::new(method, false, Interruption::Report)],
                Arc::new(move |call, cancel, _| {
                    let tree = tree.clone();
                    let model = model.clone();
                    Box::pin(async move {
                        #[derive(serde::Deserialize)]
                        #[serde(rename_all = "camelCase")]
                        struct Params {
                            branch_id: String,
                        }
                        let p: Params = params(call.params)?;
                        let branch = tree.get(&p.branch_id)?;
                        let mut usage = branch
                            .service::<ContextPreparation>()?
                            .usage(cancel.clone())
                            .await
                            .map_err(usage_error)?;
                        // The private usage counter snapshots limits on configuration changes.
                        // Resolve the current control model without publishing a fake configuration.
                        if let Some(resolver) = &model.0
                            && let Some(settings) =
                                branch.get::<PromptSnapshot>().and_then(|s| s.configuration)
                        {
                            let mut request =
                                ModelRequest::new(settings.provider_id, settings.model_id, vec![]);
                            request.config = adopted_config(
                                settings.capability_snapshot.as_ref(),
                                settings.config.as_ref(),
                            );
                            request.capability_snapshot = settings.capability_snapshot;
                            request.metadata = settings.metadata;
                            let current = resolver
                                .resolve(Arc::new(request), cancel)
                                .await
                                .map_err(|err| usage_error(ContextOpError::Model(err)))?;
                            // The branch can adopt a different model while usage is being read.
                            // Never combine one window's estimate with another window's trigger.
                            if current.context_window() != usage.context_window
                                || current.output_tokens() != usage.output_tokens
                            {
                                return Err(usage_error(ContextOpError::Model(HostError::failed(
                                    "Context limits changed while reading usage",
                                ))));
                            }
                            usage.threshold_tokens = current.threshold_tokens();
                        }
                        reply(usage)
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

fn usage_error(error: ContextOpError) -> RpcError {
    match error {
        ContextOpError::NotConfigured => {
            RpcError::app(-32000, "context_not_configured", error.to_string())
        }
        ContextOpError::Model(error) => {
            RpcError::app(-32000, "context_model_failed", error.to_string())
        }
        ContextOpError::Read(error) => error.into(),
    }
}

/// Wraps a native context model so that a custom product trigger can only move the automatic
/// compaction threshold earlier. Window, output allowance, counting and counter identity remain
/// the native model's.
pub(crate) fn apply(base: Arc<dyn ContextModel>, percent: Option<f64>) -> Arc<dyn ContextModel> {
    match percent {
        Some(percent) if percent != DEFAULT_TRIGGER_PERCENT => {
            Arc::new(TriggeredContext { base, percent })
        }
        _ => base,
    }
}

struct TriggeredContext {
    base: Arc<dyn ContextModel>,
    percent: f64,
}

impl ContextModel for TriggeredContext {
    fn context_window(&self) -> f64 {
        self.base.context_window()
    }
    fn output_tokens(&self) -> f64 {
        self.base.output_tokens()
    }
    fn threshold_tokens(&self) -> f64 {
        let budget = (self.base.context_window() - self.base.output_tokens()).max(0.0);
        self.base
            .threshold_tokens()
            .min(budget * self.percent / 100.0)
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        self.base.count_tokens(request)
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        self.base.contribution_counter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Facts {
        window: f64,
        output: f64,
        threshold: f64,
    }

    impl ContextModel for Facts {
        fn context_window(&self) -> f64 {
            self.window
        }
        fn output_tokens(&self) -> f64 {
            self.output
        }
        fn threshold_tokens(&self) -> f64 {
            self.threshold
        }
        fn count_tokens(&self, _: &ModelRequest) -> f64 {
            0.0
        }
    }

    fn facts(window: f64, output: f64, threshold: f64) -> Arc<dyn ContextModel> {
        Arc::new(Facts {
            window,
            output,
            threshold,
        })
    }

    #[test]
    fn default_and_absent_leave_the_native_threshold() {
        let base = facts(1_000_000.0, 8_000.0, 892_800.0);
        assert_eq!(apply(base.clone(), None).threshold_tokens(), 892_800.0);
        assert_eq!(
            apply(base, Some(DEFAULT_TRIGGER_PERCENT)).threshold_tokens(),
            892_800.0
        );
    }

    #[test]
    fn custom_percent_uses_the_effective_input_budget() {
        let base = facts(70_000.0, 4_000.0, 52_800.0);
        assert_eq!(apply(base, Some(50.0)).threshold_tokens(), 33_000.0);
    }

    #[test]
    fn native_threshold_stays_when_it_is_earlier() {
        let base = facts(70_000.0, 4_000.0, 30_000.0);
        assert_eq!(apply(base, Some(50.0)).threshold_tokens(), 30_000.0);
    }

    #[test]
    fn a_custom_trigger_can_only_lower_the_requested_threshold() {
        let base = facts(1_000_000.0, 8_000.0, 892_800.0);
        assert_eq!(apply(base, Some(95.0)).threshold_tokens(), 892_800.0);
        let base = facts(70_000.0, 4_000.0, 52_800.0);
        assert_eq!(apply(base, Some(95.0)).threshold_tokens(), 52_800.0);
    }
}
