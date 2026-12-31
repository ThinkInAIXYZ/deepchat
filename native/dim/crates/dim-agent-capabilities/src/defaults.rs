pub mod adapters;
use crate::{
    agent_loop::LoopPlugin,
    agent_loop::input_queue::InputQueuePlugin,
    context::methods::ContextMethodsPlugin,
    context::preparation::ContextPreparationPlugin,
    context::summary_strategy::{ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin},
    defaults::adapters::*,
    history::HistoryRenderer,
    host::session_broadcast::{SessionBroadcastEndPlugin, SessionBroadcastPlugin},
    host::*,
    model_provider::ModelProviderPlugin,
    permission::approval::ApprovalPlugin,
    permission::{PermissionPlugin, PermissionRules},
    prompt::PromptPlugin,
    prompt::sources::PromptSourcesConfig,
    timeline_tree::{BranchToolConfig, TimelineTreePlugin, TreeTimelinePlugin},
    tool_registry::{ToolRegistryPlugin, live::ToolLivePlugin},
    workspace_tools::tool_binding::ToolBindingPlugin,
    workspace_tools::tool_executor::ToolExecutorPlugin,
};
use dim_agent_runtime::{AgentBuilder, Feature, Names};
use rutis::Error;
use std::sync::Arc;

pub fn install_headless(
    builder: &mut AgentBuilder,
    model_driver: Arc<dyn ModelDriver>,
    tool_driver: Arc<dyn ToolDriver>,
) {
    mock_model_hosts_with_model(builder, HistoryRenderer::default(), model_driver);
    tool_host(builder, tool_driver);
    install(builder);
}

pub fn install(builder: &mut AgentBuilder) {
    install_with_prompt(builder, Arc::new(EmptyPrompt), None);
}

pub fn install_with_branch_config(builder: &mut AgentBuilder, branch_text: BranchToolConfig) {
    install_profile(
        builder,
        Arc::new(EmptyPrompt),
        None,
        ModelProviderPlugin::new,
        branch_text,
    );
}

pub fn install_with_prompt(
    builder: &mut AgentBuilder,
    host: Arc<dyn LoadPrompt>,
    initial: Option<dim_agent_runtime::ConfigureUpdate>,
) {
    install_profile(
        builder,
        host,
        initial,
        ModelProviderPlugin::new,
        BranchToolConfig::default(),
    );
}

pub fn install_with_process_model(builder: &mut AgentBuilder) {
    install_profile(
        builder,
        Arc::new(EmptyPrompt),
        None,
        ModelProviderPlugin::process,
        BranchToolConfig::default(),
    );
}

fn install_profile(
    builder: &mut AgentBuilder,
    host: Arc<dyn LoadPrompt>,
    initial: Option<dim_agent_runtime::ConfigureUpdate>,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
    branch_text: BranchToolConfig,
) {
    crate::prompt::sources::install_fixed_raw(builder, host, initial);
    builder.session_value(Arc::new(PermissionRules::empty()));
    install_with_prompt_capability_and_branch(builder, model, true, branch_text);
}

pub fn install_with_prompt_capability(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
) {
    install_with_prompt_capability_and_branch(builder, model, true, BranchToolConfig::default());
}

pub fn install_with_prompt_capability_no_branch(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
) {
    install_with_prompt_capability_and_branch(builder, model, false, BranchToolConfig::default());
}

fn install_with_prompt_capability_and_branch(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
    branch_tool: bool,
    branch_text: BranchToolConfig,
) {
    crate::register_names(builder);
    builder
        .require_feature(
            Feature::new("SessionBroadcast")
                .session("SessionBroadcastEnd", |names| {
                    Ok(Box::new(SessionBroadcastEndPlugin::new(names)?))
                })
                .branch("SessionBroadcast", |names| {
                    Ok(Box::new(SessionBroadcastPlugin::new(names)?))
                }),
        )
        .require_feature(
            Feature::new("TimelineTree")
                .session("TimelineTree", |names| {
                    Ok(Box::new(TimelineTreePlugin::new(names)?))
                })
                .branch("TreeTimeline", |names| {
                    Ok(Box::new(TreeTimelinePlugin::new(names)?))
                }),
        )
        .require_feature(
            Feature::new("SessionMethods")
                .session("SessionMethods", crate::methods::SessionMethodsPlugin::part),
        )
        .require_feature(
            Feature::new("InputQueue")
                .session("InputMethods", |names| {
                    Ok(Box::new(
                        crate::agent_loop::input_queue::InputMethodsPlugin::new(names)?,
                    ))
                })
                .branch("InputQueue", |names| {
                    Ok(Box::new(InputQueuePlugin::new(names)?))
                }),
        )
        .require_feature(Feature::new("ToolLive").session("ToolLive", |names| {
            Ok(Box::new(ToolLivePlugin::new(names)?))
        }))
        .require_feature(
            Feature::new("ToolRegistry").session("ToolRegistry", |names| {
                Ok(Box::new(ToolRegistryPlugin::new(names)?))
            }),
        )
        .require_feature(
            Feature::new("ContextPreparation")
                .branch("ContextUsage", |names| {
                    Ok(Box::new(crate::context::usage::ContextUsagePlugin::new(
                        names,
                    )?))
                })
                .branch("ContextPreparation", |names| {
                    Ok(Box::new(ContextPreparationPlugin::new(names)?))
                }),
        )
        .require_feature(
            Feature::new("Prompt")
                .session("PromptGuide", |names| {
                    Ok(Box::new(crate::prompt::guide::PromptGuidePlugin::new(
                        names,
                    )?))
                })
                .branch("Prompt", |names| Ok(Box::new(PromptPlugin::new(names)?))),
        )
        .require_feature(
            Feature::new("Loop")
                .session("LoopMethods", |names| {
                    Ok(Box::new(crate::agent_loop::read::LoopMethodsPlugin::new(
                        names,
                    )?))
                })
                .branch("Loop", |names| Ok(Box::new(LoopPlugin::new(names)?))),
        )
        .require_feature(
            Feature::new("ModelProvider")
                .branch("ModelProvider", move |names| Ok(Box::new(model(names)?))),
        )
        .require_feature(
            Feature::new("Permission")
                .branch("Permission", |names| {
                    Ok(Box::new(PermissionPlugin::new(names)?))
                })
                .branch("Approval", |names| {
                    Ok(Box::new(ApprovalPlugin::new(names)?))
                }),
        )
        .require_feature(Feature::new("HostPlatformSession").session(
            "HostPlatformSession",
            |names| {
                Ok(Box::new(crate::host_platform::SessionTempScopePlugin::new(
                    names,
                )?))
            },
        ))
        .require_feature(
            Feature::new("ToolExecution")
                .session("ToolMethods", |names| {
                    Ok(Box::new(
                        crate::workspace_tools::tool_executor::read::ToolMethodsPlugin::new(names)?,
                    ))
                })
                .branch("ToolBinding", |names| {
                    Ok(Box::new(ToolBindingPlugin::new(names)?))
                })
                .branch("ToolExecutor", |names| {
                    Ok(Box::new(ToolExecutorPlugin::new(names)?))
                }),
        );
    if branch_tool {
        let line_text = branch_text.clone();
        builder.require_feature(
            Feature::new("BranchTool")
                .session("BranchTool", move |names| {
                    Ok(Box::new(
                        crate::timeline_tree::BranchToolPlugin::with_config(
                            names,
                            branch_text.clone(),
                        )?,
                    ))
                })
                .branch("BranchLine", move |names| {
                    Ok(Box::new(
                        crate::timeline_tree::BranchLinePlugin::with_config(
                            names,
                            line_text.clone(),
                        )?,
                    ))
                }),
        );
    }
}

pub fn install_minimal_execution(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
) {
    install_with_prompt_capability_no_branch(builder, model);
    builder.require_feature(
        Feature::new("ShellSession")
            .branch("BackgroundExec", |names| {
                Ok(Box::new(
                    crate::workspace_tools::background::BackgroundExecPlugin::new(names)?,
                ))
            })
            .branch("ShellSession", |names| {
                Ok(Box::new(
                    crate::shell::session::ShellSessionPlugin::session(names)?,
                ))
            }),
    );
    tool_host(builder, Arc::new(NoTools));
    crate::shell::tools::install(builder);
    crate::prompt::sources::install(builder);
    crate::skills::install(builder);
}

pub fn install_local_execution(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
    workspace: crate::workspace_tools::WorkspaceToolsConfig,
    branch_text: BranchToolConfig,
) {
    install_local_execution_with(
        builder,
        model,
        workspace,
        branch_text,
        PromptSourcesConfig::default(),
    );
}

pub fn install_local_execution_with(
    builder: &mut AgentBuilder,
    model: fn(&Names<'_>) -> Result<ModelProviderPlugin, Error>,
    workspace: crate::workspace_tools::WorkspaceToolsConfig,
    branch_text: BranchToolConfig,
    prompt_sources: PromptSourcesConfig,
) {
    install_with_prompt_capability_and_branch(builder, model, true, branch_text);
    crate::workspace_tools::install(builder, workspace);
    crate::agent_loop::wait::install(builder);
    crate::agent_loop::narrative::recall::install(builder);
    crate::shell::input::install(builder);
    crate::prompt::sources::install_with_config(
        builder,
        Arc::new(crate::prompt::sources::local_today),
        crate::prompt::sources::DATE_CHECK,
        prompt_sources,
    );
    builder.require_feature(
        Feature::new("ShellSession").branch("ShellSession", |names| {
            Ok(Box::new(
                crate::shell::session::ShellSessionPlugin::session(names)?,
            ))
        }),
    );
    crate::shell::tools::install(builder);
    crate::skills::install(builder);
}

pub fn install_compaction(
    builder: &mut AgentBuilder,
    model: Arc<dyn ResolveContextModel>,
    config: ProductSummaryStrategyConfig,
) {
    builder
        .session_value(Arc::new(ContextModelHost(Some(model))))
        .require_feature(
            Feature::new("ContextCompaction")
                .session("ProductSummaryStrategy", move |names| {
                    Ok(Box::new(ProductSummaryStrategyPlugin::new(
                        names,
                        config.clone(),
                    )?))
                })
                .session("ContextMethods", |names| {
                    Ok(Box::new(ContextMethodsPlugin::new(names)?))
                }),
        );
}

pub struct NoTools;

impl ToolDriver for NoTools {
    fn definitions(&self) -> Vec<dim_agent_types::ToolDefinition> {
        Vec::new()
    }

    fn execute(
        &self,
        _: dim_agent_types::ToolCall,
        _: crate::host::ToolExecutionContext,
        _: tokio_util::sync::CancellationToken,
    ) -> crate::host::HostFuture<'_, dim_agent_types::ToolResult> {
        Box::pin(async {
            Err(crate::host::HostError::failed(
                "this profile has no host tools",
            ))
        })
    }
}

pub fn tool_host(builder: &mut AgentBuilder, driver: Arc<dyn ToolDriver>) {
    crate::register_names(builder);
    builder.session_value(Arc::new(ToolHost::new(driver)));
}

pub fn mock_model_hosts(builder: &mut AgentBuilder) {
    mock_model_hosts_with_history(builder, HistoryRenderer::default());
}

pub fn mock_model_hosts_with_history(builder: &mut AgentBuilder, history: HistoryRenderer) {
    mock_model_hosts_with_model(builder, history, Arc::new(EchoModel));
}

pub fn mock_model_hosts_with_model(
    builder: &mut AgentBuilder,
    history: HistoryRenderer,
    model: Arc<dyn ModelDriver>,
) {
    crate::register_names(builder);
    builder
        .session_value(Arc::new(history))
        .process_value(Arc::new(ModelHost(model)))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
}
pub fn mock_hosts(builder: &mut AgentBuilder) {
    mock_hosts_with_model(builder, HistoryRenderer::default(), Arc::new(EchoModel));
}

pub fn mock_hosts_with_model(
    builder: &mut AgentBuilder,
    history: HistoryRenderer,
    model: Arc<dyn ModelDriver>,
) {
    mock_model_hosts_with_model(builder, history, model);
    tool_host(builder, Arc::new(MockTools));
}
