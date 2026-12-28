mod archive;
mod archive_files;
mod archive_live;
mod archive_outputs;
mod archive_prune;
mod archive_rebase;
mod archive_selection;
mod archive_timeline;
mod archive_transfer;
mod child_mcp;
mod compaction;
mod context;
mod decisions;
mod desktop_events;
mod embeddings;
mod facts;
mod gateway;
mod html_history;
mod inputs;
mod legacy_queue;
mod media;
mod media_chat;
mod media_compat;
mod media_files;
mod media_history;
mod media_inputs;
mod media_tasks;
mod memory;
mod migration;
mod model_stream;
mod models;
mod payload;
mod permissions;
mod plugin_hooks;
mod product_tools;
mod profile;
mod provider_connections;
mod queue;
mod scopes;
mod secrets;
mod settings;
mod skill_catalog;
mod storage;
mod title_preferences;
mod video_compat;
mod vision_pins;
static CONTEXT_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static GATEWAY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
static GATEWAY_TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static PAYLOAD_ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn install(builder: &mut dim_agent_runtime::AgentBuilder) {
    archive::install(builder);
    dim_session_title::install(builder);
    title_preferences::install(builder);
    dim_agent_scheduler::install(builder);
    dim_goal::install(builder);
    builder
        .require_part("CodeModeSession")
        .require_part("CodeModeBranch");
    media::install(builder);
    media::install_tasks(
        builder,
        dim_modality::InstallOptions {
            ocr_helper: std::env::current_exe().ok(),
            ..Default::default()
        },
    );
    media_files::install(builder);
    let triggers = std::sync::Arc::new(compaction::PreparedTriggers::default());
    media_chat::install(builder, triggers.clone());
    context::install(builder, triggers);
    compaction::install(builder);
    media_inputs::install(builder);
    media_tasks::install(builder);
    settings::install(builder);
    permissions::install(builder);
    product_tools::install(builder);
    child_mcp::install(builder);
    models::install(builder);
    embeddings::install(builder);
    decisions::install(builder);
    secrets::install(builder);
    provider_connections::install(builder);
    inputs::install(builder);
    migration::install(builder);
    queue::install(builder);
    storage::install(builder);
    desktop_events::install(builder);
    memory::install(builder);
    plugin_hooks::install(builder);
    skill_catalog::install(builder);
    scopes::install(builder);
    profile::install(builder);
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("ocr-helper") {
        std::process::exit(dim_ocr::helper_main(
            std::env::args_os().skip(2),
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        ));
    }
    if std::env::args().nth(1).as_deref() != Some("app-server") {
        eprintln!("The DeepChat dim host requires app-server");
        std::process::exit(2);
    }
    let mut args = std::env::args().skip(2);
    let mut forwarded = Vec::new();
    let mut gateway = None;
    let mut context_enabled = false;
    while let Some(arg) = args.next() {
        if arg == "--deepchat-gateway" {
            gateway = args.next();
            if gateway.is_none() {
                std::process::exit(2);
            }
        } else if arg == "--deepchat-context" {
            context_enabled = true;
        } else {
            forwarded.push(arg);
        }
    }
    let _ = CONTEXT_ENABLED.set(context_enabled);
    if gateway.is_some() {
        use std::io::Read;
        let mut token = [0u8; 65];
        if std::io::stdin().read_exact(&mut token).is_err()
            || token[64] != b'\n'
            || token[..64]
                .iter()
                .any(|byte| !matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            eprintln!("Invalid desktop capability authentication");
            std::process::exit(2);
        }
        let _ = GATEWAY_TOKEN.set(String::from_utf8(token[..64].to_vec()).unwrap());
        let _ = dim_app_server::mcp::server::MCP_AUTH_REJECTED.set(|lease| {
            Box::pin(async move {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    gateway::request(
                        serde_json::json!({"kind": "mcp_auth_rejected", "lease": lease}),
                        tokio_util::sync::CancellationToken::new(),
                        1024,
                    ),
                )
                .await;
            })
        });
    }
    let _ = GATEWAY.set(gateway);
    if let Some(pair) = forwarded.windows(2).find(|pair| pair[0] == "--home") {
        let _ = PAYLOAD_ROOT.set(std::path::PathBuf::from(&pair[1]).join("deepchat-payloads"));
    }
    if let Err(error) = dim_app_server::cli::process_entry(forwarded, None, install) {
        eprintln!("dim host failed: {error}");
        std::process::exit(1);
    }
}
