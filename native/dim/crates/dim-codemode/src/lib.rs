mod branch;
mod config;
mod discovery;
mod interpreter;
mod memory;
mod process;
mod session;
mod tool_state;

pub use branch::{CodeModeError, CodeModeLine, RunProgram};
pub use config::{CodeModeConfig, CodeModeConfigError, MAX_CONCURRENCY_PERMITS, MAX_RUNTIME_MS};
pub use process::{CodeModeSlots, CodeModeSlotsError};

use dim_agent_runtime::{AgentBuilder, BRANCH_GROUP, names::register};
use std::sync::Arc;

pub const RUN_JS_TOOL: &str = "run_js";

pub fn install(builder: &mut AgentBuilder) {
    install_with_config(builder, CodeModeConfig::default());
}

pub fn install_with_config(builder: &mut AgentBuilder, config: CodeModeConfig) {
    register::<CodeModeSlots>(builder.catalog_mut(), None);
    builder.catalog_mut().register_shared("codeModeSlots");
    register::<CodeModeLine>(builder.catalog_mut(), Some(BRANCH_GROUP));
    builder
        .catalog_mut()
        .register_shared_instance("codeModeLine", BRANCH_GROUP);
    let config = Arc::new(config);
    builder.plugin(move |names| {
        Ok(Box::new(process::CodeModeProcessPlugin::with_config(
            names,
            config.clone(),
        )?))
    });
}

pub fn install_required(builder: &mut AgentBuilder) {
    install_required_with_config(builder, CodeModeConfig::default());
}

pub fn install_required_with_config(builder: &mut AgentBuilder, config: CodeModeConfig) {
    install_with_config(builder, config);
    builder
        .require_part("CodeModeSession")
        .require_part("CodeModeBranch");
}
