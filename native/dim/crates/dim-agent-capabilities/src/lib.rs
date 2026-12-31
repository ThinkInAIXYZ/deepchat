pub mod agent_loop;
pub mod build;
pub mod context;
pub mod defaults;
pub mod environment;
pub mod file_storage;
pub mod history;
pub mod hooks;
pub mod host;
pub mod host_platform;
pub mod methods;
pub mod model_provider;
pub mod permission;
pub mod prompt;
pub mod settings;
pub mod shell;
pub mod skills;
pub mod timeline_tree;
pub mod tool_registry;
pub mod workspace_tools;

#[cfg(feature = "testing")]
pub use host::port_faces::process_activity_with_shutdown;
pub use host::port_faces::{
    CallRequest, CreateWorktree, CreatedWorktreeReply, DefaultBranchReply, Empty, ExistsReply,
    HistoryPage, HistoryRequest, LaunchModelRequest, LaunchOrigin, LaunchReply, LaunchRequest,
    MetadataError, ProcessActivity, ProcessActivityError, ProcessFault, ProcessPublication,
    SessionDeleted, SessionMetadata, SessionPermissions, SessionPermissionsService, SessionRef,
    SessionRequest, Sessions, SessionsError, SessionsErrorKind, SessionsService, ShutdownError,
    ShutdownReply, ShutdownRequest, Title, TitleReply, TitleRequest, TitleSource,
    TitleUnavailableReason, closing_token, forced, is_ready, is_shutdown_requested,
    make_session_permissions, make_sessions, open, optional_worktree, request_shutdown,
    settle_shutdown, settled, shutdown_requested, take_fault, try_pause,
};
pub use tool_registry::host_config;

use dim_agent_runtime::PublicService;
pub fn register_names(builder: &mut dim_agent_runtime::AgentBuilder) {
    register_names_in(builder.catalog_mut());
}

pub fn catalog() -> dim_agent_runtime::names::ServiceCatalog {
    let mut catalog = dim_agent_runtime::names::catalog();
    register_names_in(&mut catalog);
    catalog
}

fn register_names_in(catalog: &mut dim_agent_runtime::names::ServiceCatalog) {
    use dim_agent_runtime::{
        BRANCH_GROUP, SESSION_GROUP,
        names::{name_of, register},
    };
    let session = Some(SESSION_GROUP);
    register::<timeline_tree::TimelineTree>(catalog, session);
    catalog.register_shared_instance("timelineTree", SESSION_GROUP);
    register::<tool_registry::live::ToolLive>(catalog, session);
    register::<tool_registry::ToolRegistry>(catalog, session);
    catalog.register_shared_instance("toolRegistry", SESSION_GROUP);
    register::<tool_registry::ToolSourcesView>(catalog, session);
    catalog.register_shared_instance("toolSourcesView", SESSION_GROUP);
    register::<history::HistoryRenderer>(catalog, session);
    register::<prompt::guide::GuideEntries>(catalog, session);
    catalog.register_shared_instance("guideEntries", SESSION_GROUP);
    register::<prompt::sources::PromptSources>(catalog, session);
    catalog.register_shared_instance("promptSources", SESSION_GROUP);
    register::<prompt::sources::SessionLanguage>(catalog, session);
    catalog.register_shared_instance("sessionLanguage", SESSION_GROUP);
    register::<environment::SessionEnvironments>(catalog, session);
    catalog.register_shared_instance("sessionEnvironments", SESSION_GROUP);
    register::<host::PrepareModelHost>(catalog, session);
    register::<host::PrepareContextHost>(catalog, session);
    register::<host::ContextModelHost>(catalog, session);
    register::<host::CompactionStrategyHost>(catalog, session);
    register::<host::ToolHost>(catalog, session);
    catalog.register_shared_instance("toolHost", SESSION_GROUP);
    register::<permission::PermissionRules>(catalog, session);
    catalog.register_shared_instance(name_of::<permission::PermissionRules>(), SESSION_GROUP);
    register::<host_platform::execution_settings::ExecutionSettings>(catalog, None);
    catalog.register_shared(name_of::<
        host_platform::execution_settings::ExecutionSettings,
    >());
    register::<prompt::settings::PromptSettings>(catalog, None);
    catalog.register_shared(name_of::<prompt::settings::PromptSettings>());
    register::<hooks::HookSources>(catalog, session);
    catalog.register_shared_instance(name_of::<hooks::HookSources>(), SESSION_GROUP);
    register::<hooks::HooksRuntime>(catalog, session);
    register::<agent_loop::input_queue::SubmitChecks>(catalog, session);
    catalog.register_shared_instance("submitChecks", SESSION_GROUP);
    register::<permission::session_grants::SessionGrants>(catalog, session);
    catalog.register_shared_instance(
        name_of::<permission::session_grants::SessionGrants>(),
        SESSION_GROUP,
    );
    register::<permission::session_grants::SessionGrantStore>(catalog, session);
    register::<permission::file_access::FileAccessFacts>(catalog, session);
    catalog.register_shared(dim_agent_runtime::names::name_of::<
        permission::file_access::WorktreeAssociations,
    >());
    register::<ProcessActivity>(catalog, None);
    register::<Sessions>(catalog, None);
    register::<SessionPermissions>(catalog, None);
    catalog.register_shared(name_of::<SessionPermissions>());
    register::<file_storage::plugin_files::PluginFiles>(catalog, None);
    register::<settings::Settings>(catalog, None);
    register::<methods::ManagementMethods>(catalog, None);
    catalog.register_shared(name_of::<methods::ManagementMethods>());
    register::<methods::SessionMethods>(catalog, session);
    let branch = Some(BRANCH_GROUP);
    register::<agent_loop::input_queue::InputQueue>(catalog, branch);
    catalog.register_shared_instance("inputQueue", BRANCH_GROUP);
    register::<agent_loop::AgentLoop>(catalog, branch);
    register::<prompt::Prompt>(catalog, branch);
    catalog.register_shared_instance("prompt", BRANCH_GROUP);
    register::<context::preparation::ContextPreparation>(catalog, branch);
    catalog.register_shared_instance("contextPreparation", BRANCH_GROUP);
    catalog.register_shared_instance(
        dim_agent_runtime::names::name_of::<agent_loop::AgentLoop>(),
        BRANCH_GROUP,
    );
    register::<context::usage::ContextUsage>(catalog, branch);
    register::<model_provider::ModelProvider>(catalog, branch);
    catalog.register_shared_instance("modelProvider", BRANCH_GROUP);
    register::<context::preparation::ConfigurationPublisher>(catalog, branch);
    register::<workspace_tools::tool_executor::ToolExecutor>(catalog, branch);
    register::<workspace_tools::tool_binding::ToolBinding>(catalog, branch);
    register::<permission::Permission>(catalog, branch);
    register::<permission::approval::Approval>(catalog, branch);
    catalog.register_shared_instance("approval", BRANCH_GROUP);
    register::<skills::SkillsBranch>(catalog, branch);
    catalog.register_shared_instance("skillsBranch", BRANCH_GROUP);
    register::<workspace_tools::background::BackgroundExec>(catalog, branch);
    catalog.register_shared_instance("backgroundExec", BRANCH_GROUP);
    register::<shell::session::ShellSession>(catalog, branch);
    catalog.register_shared_instance("shellSession", BRANCH_GROUP);
    register::<agent_loop::wait::Wait>(catalog, branch);
    catalog.register_shared_instance("wait", BRANCH_GROUP);
    register::<workspace_tools::file_reads::FileReads>(catalog, branch);
    catalog.register_shared_instance("branchLine", BRANCH_GROUP);
    register::<host_platform::HostPlatform>(catalog, None);
    catalog.register_shared("hostPlatform");
    catalog.register::<file_storage::FileStorage>("fileStorage");
    catalog.register_shared("fileStorage");
    register::<host::ModelHost>(catalog, None);
    register::<host::ProviderConnectionResolver>(catalog, None);
    register::<model_provider::service::ProviderService>(catalog, None);
    catalog.register_shared("providerService");
    catalog.register_shared(name_of::<host::CredentialVariables>());
    catalog.register_shared("sessionFiles");
    register::<workspace_tools::mentions::MentionIndex>(catalog, None);
    register::<skills::SkillsCatalog>(catalog, None);
    catalog.register_shared(name_of::<agent_loop::environment_clients::Connection>());
    catalog.register_shared(name_of::<host_platform::toolchain::Toolchains>());
    catalog.register_shared("skillsCatalog");
}
impl PublicService for permission::approval::Approval {}
impl PublicService for agent_loop::input_queue::InputQueue {}
impl PublicService for agent_loop::input_queue::SubmitChecks {}
impl PublicService for permission::Permission {}
impl PublicService for workspace_tools::background::BackgroundExec {}
impl PublicService for shell::session::ShellSession {}
impl PublicService for workspace_tools::file_reads::FileReads {}
impl PublicService for timeline_tree::BranchLine {}
impl PublicService for tool_registry::ToolRegistry {}
impl PublicService for timeline_tree::TimelineTree {}
impl PublicService for agent_loop::wait::Wait {}
impl PublicService for skills::SkillsBranch {}
impl PublicService for skills::SkillsCatalog {}
impl PublicService for prompt::Prompt {}
impl PublicService for prompt::guide::GuideEntries {}
impl PublicService for prompt::sources::PromptSources {}
impl PublicService for prompt::sources::SessionLanguage {}
impl PublicService for environment::SessionEnvironments {}
impl PublicService for tool_registry::ToolSourcesView {}
impl PublicService for methods::SessionMethods {}
impl PublicService for agent_loop::AgentLoop {}
impl PublicService for context::preparation::ContextPreparation {}
impl PublicService for model_provider::ModelProvider {}
