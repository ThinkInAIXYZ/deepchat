use crate::media_files::MediaFiles;
use dim_agent_capabilities::file_storage::FileStorage;
use dim_agent_capabilities::{
    host::ModelSelectionHost,
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, reply},
    prompt_state::PromptSnapshot,
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{AgentBuilder, ConfigureOutcome, ConfigureUpdate, Names, SessionConfig};
use dim_agent_types::{
    AnthropicThinkingType, ModelConfig, ModelId, ModelSelection, RequestMetadata,
};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn install(
    builder: &mut AgentBuilder,
    auto_compaction: Arc<crate::compaction::AutoCompactionTriggers>,
) {
    builder.require_feature(
        dim_agent_runtime::Feature::new("DeepChatNativeSettings")
            .session("DeepChatNativeSettings", move |names| {
                Ok(Box::new(Settings::new(names, auto_compaction.clone())?))
            }),
    );
}

/// Forces ContextUsage to rebuild each branch's limits from the host store. The native usage
/// configuration is only derived from branch configuration, so a Session-level trigger change
/// otherwise leaves every branch's stored limits stale. `session_id` is the branch's real
/// identity; toggling it does not carry the trigger or alter the provider request prefix.
fn refresh_usage_default() -> bool {
    true
}

async fn refresh_usage_branches(tree: &TreeCommands, session_id: &str) {
    for info in tree.list() {
        let Ok(branch) = tree.get(&info.id) else {
            continue;
        };
        let Some(current) = branch
            .get::<PromptSnapshot>()
            .and_then(|state| state.configuration)
        else {
            continue;
        };
        let mut metadata = current.metadata.clone().unwrap_or_default();
        metadata.session_id = None;
        let model = |metadata: Option<RequestMetadata>| ModelSelection {
            provider_id: current.provider_id.clone(),
            model_id: current.model_id.clone(),
            capability_snapshot: current.capability_snapshot.clone(),
            config: current.config.clone(),
            metadata,
        };
        if branch
            .configure(ConfigureUpdate {
                model: Some(model(Some(metadata.clone()))),
                ..Default::default()
            })
            .await
            .is_err()
        {
            continue;
        }
        metadata.session_id = Some(session_id.to_owned());
        let _ = branch
            .configure(ConfigureUpdate {
                model: Some(model(Some(metadata))),
                ..Default::default()
            })
            .await;
    }
}

struct Settings {
    tree: Key<TreeCommands>,
    methods: Key<SessionMethods>,
    selection: Key<ModelSelectionHost>,
    creation: Key<SessionConfig>,
    files: Key<FileStorage>,
    media: Key<MediaFiles>,
    auto_compaction: Arc<crate::compaction::AutoCompactionTriggers>,
}
impl Settings {
    fn new(
        names: &Names<'_>,
        auto_compaction: Arc<crate::compaction::AutoCompactionTriggers>,
    ) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            methods: names.key()?,
            selection: names.key()?,
            creation: names.key()?,
            files: names.key()?,
            media: names.key()?,
            auto_compaction,
        })
    }
}
impl DynPlugin for Settings {
    fn name(&self) -> &str {
        "DeepChatNativeSettings"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.tree.erase(),
            self.methods.erase(),
            self.selection.erase(),
            self.creation.erase(),
            self.files.erase(),
            self.media.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let methods = ctx.require_at(&self.methods)?;
            let selection = ctx.require_at(&self.selection)?;
            let creation = ctx.require_at(&self.creation)?;
            let files = ctx.require_at(&self.files)?;
            let media = ctx.require_at(&self.media)?;
            let auto_compaction = self.auto_compaction.clone();
            methods.register(
                ctx,
                "session.deepchat_native",
                vec![
                    MethodDecl::new(
                        "session.deepchat_native.identity",
                        false,
                        Interruption::Report,
                    ),
                    MethodDecl::new(
                        "session.deepchat_native.settings",
                        false,
                        Interruption::Report,
                    ),
                    MethodDecl::new(
                        "session.deepchat_native.configure",
                        true,
                        Interruption::Report,
                    ),
                    MethodDecl::new(
                        "session.deepchat_native.compaction",
                        true,
                        Interruption::Report,
                    ),
                ],
                Arc::new(move |call, cancel, _| {
                    let tree = tree.clone();
                    let selection = selection.clone();
                    let creation = creation.clone();
                    let files = files.clone();
                    let media = media.clone();
                    let auto_compaction = auto_compaction.clone();
                    Box::pin(async move {
                        let MethodCall {
                            method,
                            params: value,
                            ..
                        } = call;
                        if method.ends_with(".compaction") {
                            #[derive(Deserialize)]
                            #[serde(rename_all = "camelCase", deny_unknown_fields)]
                            struct CompactionParams {
                                session_id: String,
                                branch_id: String,
                                auto_compaction_trigger_percent: f64,
                                #[serde(default = "refresh_usage_default")]
                                refresh_usage: bool,
                            }
                            let p: CompactionParams =
                                crate::payload::decode(value, &files, &cancel).await?;
                            if p.session_id.is_empty()
                                || p.branch_id.is_empty()
                                || !p.auto_compaction_trigger_percent.is_finite()
                                || !(5.0..=95.0).contains(&p.auto_compaction_trigger_percent)
                            {
                                return Err(RpcError::invalid(
                                    "Invalid auto compaction trigger percent",
                                ));
                            }
                            let refresh = auto_compaction.set(
                                &p.session_id,
                                p.auto_compaction_trigger_percent,
                            );
                            if refresh && p.refresh_usage {
                                refresh_usage_branches(&tree, &p.session_id).await;
                            }
                            return reply(json!({"applied": true}));
                        }
                        #[derive(Deserialize)]
                        #[serde(rename_all = "camelCase", deny_unknown_fields)]
                        struct Params {
                            session_id: String,
                            branch_id: String,
                            #[serde(default)]
                            config: Option<ModelConfig>,
                            #[serde(default)]
                            replace: bool,
                            #[serde(default)]
                            expected_model: Option<ModelId>,
                            #[serde(default)]
                            limits: Option<Limits>,
                            #[serde(default)]
                            product_permission_mode: Option<String>,
                            #[serde(default)]
                            tool_mode: Option<String>,
                            #[serde(default)]
                            media_options: Option<Value>,
                        }
                        let p: Params = crate::payload::decode(value, &files, &cancel).await?;
                        let branch = tree.get(&p.branch_id)?;
                        if method.ends_with(".identity") {
                            return reply(json!({"cwd":creation.cwd,"tools":creation.tools,"excludedTools":creation.excluded_tools}));
                        }
                        let current = branch
                            .get::<PromptSnapshot>()
                            .and_then(|state| state.configuration)
                            .ok_or_else(|| {
                                RpcError::invalid("No native model configuration is adopted")
                            })?;
                        if method.ends_with(".settings") {
                            return reply(current);
                        }
                        if p.expected_model.is_some_and(|target| {
                            target.provider_id != current.provider_id
                                || target.model_id != current.model_id
                        }) {
                            return Err(RpcError::service(
                                "configuration_superseded",
                                "Native model selection changed",
                            ));
                        }
                        let mut capabilities = current.capability_snapshot;
                        if let Some(limits) = p.limits {
                            if limits.context_window == 0 || limits.max_output_tokens == 0 {
                                return Err(RpcError::invalid(
                                    "Native model limits must be positive",
                                ));
                            }
                            let baseline = selection
                                .0
                                .resolve(
                                    Some(ModelId {
                                        provider_id: current.provider_id.clone(),
                                        model_id: current.model_id.clone(),
                                    }),
                                    None,
                                    cancel.clone(),
                                )
                                .await
                                .map_err(|_| {
                                    RpcError::service(
                                        "model_unavailable",
                                        "Cannot resolve native model limits",
                                    )
                                })?;
                            let mut snapshot = baseline.capability_snapshot.ok_or_else(|| {
                                RpcError::invalid("Native model limits are unavailable")
                            })?;
                            snapshot.capabilities.context_window = snapshot
                                .capabilities
                                .context_window
                                .min(limits.context_window);
                            snapshot.capabilities.max_output_tokens = snapshot
                                .capabilities
                                .max_output_tokens
                                .min(limits.max_output_tokens);
                            capabilities = Some(snapshot);
                        }
                        let patch = p.config.ok_or_else(|| {
                            RpcError::invalid("A model configuration patch is required")
                        })?;
                        let base = current.config.unwrap_or_default();
                        let base = if p.replace {
                            ModelConfig {
                                max_tokens: base.max_tokens,
                                ..Default::default()
                            }
                        } else {
                            base
                        };
                        let config = merge(base, patch)?;
                        let mut metadata = current.metadata;
                        // This is the branch's real native Session identity, not a threshold
                        // carrier: ContextUsage rebuilds its control request from this
                        // configuration and needs the Session key to read the host store.
                        metadata
                            .get_or_insert_with(Default::default)
                            .session_id = Some(p.session_id.clone());
                        if let Some(mode) = p.tool_mode {
                            if !["agent", "code", "minimal"].contains(&mode.as_str()) {
                                return Err(RpcError::invalid("Invalid native tool mode"));
                            }
                            metadata.get_or_insert_with(Default::default).extensions
                                .insert("deepchatToolMode".into(), json!(mode));
                        }
                        if let Some(options) = p.media_options {
                            if !options.is_object() {
                                return Err(RpcError::invalid(
                                    "Invalid media conversation options",
                                ));
                            }
                            metadata
                                .get_or_insert_with(Default::default)
                                .extensions
                                .insert(
                                    "deepchatMedia".into(),
                                    media
                                        .store_options(&p.session_id, options, &cancel)
                                        .await?,
                                );
                        }
                        if let Some(mode) = p.product_permission_mode {
                            if !["default", "auto_approve", "full_access"].contains(&mode.as_str())
                            {
                                return Err(RpcError::invalid("Invalid product permission mode"));
                            }
                            metadata
                                .get_or_insert_with(Default::default)
                                .extensions
                                .insert("deepchatPermissionMode".into(), json!(mode));
                        }
                        let outcome = branch
                            .configure(ConfigureUpdate {
                                model: Some(ModelSelection {
                                    provider_id: current.provider_id,
                                    model_id: current.model_id,
                                    capability_snapshot: capabilities,
                                    metadata,
                                    config: Some(config),
                                }),
                                ..Default::default()
                            })
                            .await?;
                        if outcome == ConfigureOutcome::Superseded {
                            return Err(RpcError::service(
                                "configuration_superseded",
                                "Native configuration was superseded",
                            ));
                        }
                        reply(json!({"adopted": true}))
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Limits {
    context_window: u64,
    max_output_tokens: u64,
}

pub fn merge(base: ModelConfig, patch: ModelConfig) -> Result<ModelConfig, RpcError> {
    validate(&patch)?;
    let mut value = serde_json::to_value(base)
        .map_err(|_| RpcError::invalid("Cannot encode model configuration"))?;
    let Value::Object(fields) = serde_json::to_value(patch)
        .map_err(|_| RpcError::invalid("Cannot encode model configuration"))?
    else {
        unreachable!()
    };
    for (name, field) in fields {
        value
            .as_object_mut()
            .expect("ModelConfig")
            .insert(name, field);
    }
    let mut merged: ModelConfig = serde_json::from_value(value)
        .map_err(|_| RpcError::invalid("Invalid model configuration"))?;
    validate(&merged)?;
    if matches!(
        merged
            .provider_options
            .as_ref()
            .and_then(|options| options.anthropic.as_ref())
            .and_then(|options| options.thinking.as_ref())
            .and_then(|thinking| thinking.thinking_type),
        Some(AnthropicThinkingType::Enabled | AnthropicThinkingType::Adaptive)
    ) {
        merged.temperature = None;
        merged.top_p = None;
        merged.top_k = None;
    }
    Ok(merged)
}

pub fn validate(config: &ModelConfig) -> Result<(), RpcError> {
    if config
        .temperature
        .is_some_and(|value| !value.is_finite() || !(0.0..=2.0).contains(&value))
        || config
            .top_p
            .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
        || config
            .max_tokens
            .is_some_and(|value| !value.is_finite() || value <= 0.0 || value.fract() != 0.0)
    {
        return Err(RpcError::invalid("Invalid generation parameter"));
    }
    Ok(())
}
