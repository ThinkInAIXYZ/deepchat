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
mod context;
mod decisions;
#[cfg(unix)]
mod desktop_acp;
#[cfg(target_os = "macos")]
mod desktop_acp_history;
#[cfg(unix)]
mod desktop_agent_settings;
#[cfg(unix)]
mod desktop_chat;
#[cfg(unix)]
mod desktop_compaction;
mod desktop_events;
#[cfg(test)]
mod desktop_history_tests;
#[cfg(unix)]
mod desktop_protocol;
#[cfg(unix)]
mod desktop_receipts;
#[cfg(unix)]
mod desktop_server;
#[cfg(unix)]
mod desktop_workspace_tool;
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
static CONTEXT_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static GATEWAY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
static GATEWAY_TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static PAYLOAD_ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn install(builder: &mut dim_agent_runtime::AgentBuilder) {
    #[cfg(unix)]
    let desktop = desktop_server::LAUNCH.get().is_some();
    #[cfg(not(unix))]
    let desktop = false;
    if !desktop {
        archive::install(builder);
    }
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
    media_chat::install(builder);
    context::install(builder);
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
    let _desktop_events = desktop_events::install(builder);
    #[cfg(unix)]
    if desktop {
        let compactions = std::sync::Arc::new(desktop_compaction::Compactions::default());
        desktop_compaction::install(builder, compactions.clone());
        let workspace = std::sync::Arc::new(desktop_workspace_tool::WorkspaceApprovals::new(
            desktop_server::LAUNCH.get().expect("desktop launch").product_home.clone(),
        ));
        desktop_workspace_tool::install(builder, workspace.clone());
        builder.plugin(move |_| {
            Ok(Box::new(desktop_server::RuntimeListener(
                _desktop_events.clone(),
                compactions.clone(),
                workspace.clone(),
            )))
        });
    }
    memory::install(builder);
    plugin_hooks::install(builder);
    if !desktop {
        skill_catalog::install(builder);
    }
    scopes::install(builder);
    profile::install(builder);
}

fn main() {
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("acp-session")) {
        std::process::exit(desktop_acp::main());
    }
    #[cfg(unix)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("acp-text")) {
        std::process::exit(desktop_acp::main());
    }
    if std::env::args().nth(1).as_deref() == Some("ocr-helper") {
        std::process::exit(dim_ocr::helper_main(
            std::env::args_os().skip(2),
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        ));
    }
    #[cfg(unix)]
    if std::env::args().nth(1).as_deref() == Some("desktop-server") {
        std::process::exit(desktop_server::probe_main(std::env::args().skip(2)));
    }
    if std::env::args().nth(1).as_deref() != Some("app-server") {
        eprintln!("The DeepChat dim host requires app-server");
        std::process::exit(2);
    }
    let mut args = std::env::args().skip(2);
    let mut forwarded = Vec::new();
    let mut gateway = None;
    let mut context_enabled = false;
    #[cfg(unix)]
    let mut desktop_socket = None;
    while let Some(arg) = args.next() {
        #[cfg(unix)]
        if arg == "--deepchat-desktop-socket" {
            let path = args.next().filter(|path| path.starts_with('/'));
            if desktop_socket.is_some() || path.is_none() {
                eprintln!("Use exactly one --deepchat-desktop-socket with an absolute path");
                std::process::exit(2);
            }
            desktop_socket = path;
            continue;
        }
        if arg == "--deepchat-gateway" {
            gateway = args.next();
            if gateway.is_none() {
                std::process::exit(2);
            }
        } else if arg == "--deepchat-context" {
            context_enabled = true;
        } else if arg == "--deepchat-no-automatic-skills" {
            eprintln!("The automatic Skill switch is internal to the desktop host");
            std::process::exit(2);
        } else {
            forwarded.push(arg);
        }
    }
    #[cfg(unix)]
    if let Some(path) = desktop_socket {
        // Older native launchers supplied a private runtime path. Accept the old
        // arguments without opening, checking or removing anything at that path.
        if let Some(index) = forwarded.iter().position(|arg| arg == "--unix") {
            if !forwarded
                .get(index + 1)
                .is_some_and(|socket| socket.starts_with('/') && socket != &path)
            {
                eprintln!("Invalid legacy desktop --unix argument");
                std::process::exit(2);
            }
            forwarded.drain(index..index + 2);
        }
        let mut product_homes = forwarded
            .windows(2)
            .filter(|pair| pair[0] == "--product-home");
        let product_home = product_homes.next().map(|pair| &pair[1]);
        if gateway.is_some()
            || !product_home.is_some_and(|home| !home.is_empty() && !home.starts_with('-'))
            || product_homes.next().is_some()
            || forwarded.iter().any(|arg| {
                matches!(
                    arg.as_str(),
                    "--ws"
                        | "--unix"
                        | "--pipe"
                        | "--mock-model"
                        | "--model-config"
                        | "--connect-pipe"
                        | "--export-timeline"
                        | "--vacuum"
                        | "--help"
                )
            })
        {
            eprintln!(
                "Desktop runtime requires --product-home and only the authenticated desktop endpoint"
            );
            std::process::exit(2);
        }
        let Some(token) = desktop_server::read_token() else {
            eprintln!("Invalid desktop capability authentication");
            std::process::exit(2);
        };
        dim_app_server::require_in_process_unix_clients();
        let _ = desktop_server::LAUNCH.set(desktop_server::Launch {
            path: path.into(),
            product_home: product_home.expect("validated desktop product home").into(),
            token: std::sync::Arc::new(token),
        });
        forwarded.extend([
            "--no-ws".into(),
            "--deepchat-parent-stdin".into(),
            "--deepchat-no-automatic-skills".into(),
        ]);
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
    }
    let _ = GATEWAY.set(gateway);
    if let Some(pair) = forwarded.windows(2).find(|pair| pair[0] == "--home") {
        let home = std::path::PathBuf::from(&pair[1]);
        #[cfg(target_os = "macos")]
        if desktop_server::LAUNCH.get().is_some() {
            desktop_chat::repair_imported_tool_history(&home);
        }
        let _ = PAYLOAD_ROOT.set(home.join("deepchat-payloads"));
    }
    if let Err(error) = dim_app_server::cli::process_entry(forwarded, None, install) {
        eprintln!("dim host failed: {error}");
        std::process::exit(1);
    }
}
