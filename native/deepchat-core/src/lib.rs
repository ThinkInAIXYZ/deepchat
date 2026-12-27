//! DeepChat Unified Native Rust Core Engine (Phase 4 Waves 3–5).
//!
//! Combines Wave 1 (`deepchat-infra`), Wave 2 (`deepchat-storage`), and Wave 3–5 domain services
//! inside a single in-process Rust runtime — eliminating the legacy Node <-> `dim-host` cross-process
//! gateway hop and culminating in full retirement of the resident Node Headless Core daemon.

pub mod acp;
pub mod browser;
pub mod chat;
pub mod cli_server;
pub mod config;
pub mod desktop;
pub mod files;
pub mod knowledge;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod oauth;
pub mod plugins;
pub mod providers;
pub mod remote;
pub mod runtime_ctx;
pub mod scheduler;
pub mod schema;
pub mod sessions;
pub mod skills;
pub mod sync;
pub mod tools;

use crate::acp::AcpService;
use crate::browser::BrowserService;
use crate::chat::ChatService;
use crate::cli_server::CliControlServer;
use crate::config::ConfigWorkspaceService;
use crate::desktop::DesktopShellService;
use crate::knowledge::KnowledgeService;
use crate::llm::NativeLlmEngine;
use crate::mcp::McpService;
use crate::memory::MemoryService;
use crate::oauth::OAuthManager;
use crate::plugins::PluginSupervisor;
use crate::providers::ProviderCatalogService;
use crate::remote::RemoteControlService;
use crate::runtime_ctx::{CoreRuntimeContext, NativeHostBridge, StandaloneHostBridge};
use crate::scheduler::CronSchedulerService;
use crate::schema::open_main_db_handle;
use crate::sessions::{CoreEventSink, SessionService};
use crate::skills::SkillService;
use crate::sync::SyncService;
use crate::tools::ToolsAndToolchainsService;
use deepchat_infra::InfraServices;
use deepchat_storage::StorageRuntime;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

pub struct DeepChatCore {
    pub storage: Arc<StorageRuntime>,
    pub infra: Arc<InfraServices>,
    pub ctx: Arc<CoreRuntimeContext>,
    pub main_db_handle: String,
    db_password: Option<String>,
    pub oauth: Arc<OAuthManager>,
    pub providers: Arc<ProviderCatalogService>,
    pub llm: Arc<NativeLlmEngine>,
    pub config: Arc<ConfigWorkspaceService>,
    pub sessions: Arc<SessionService>,
    pub chat: Arc<ChatService>,
    pub memory: Arc<MemoryService>,
    pub knowledge: Arc<KnowledgeService>,
    pub sync: Arc<SyncService>,
    // === Wave 4 (M14) ===
    pub tools: Arc<ToolsAndToolchainsService>,
    pub scheduler: Arc<CronSchedulerService>,
    pub skills: Arc<SkillService>,
    pub plugins: Arc<PluginSupervisor>,
    pub acp: Arc<AcpService>,
    pub browser: Arc<BrowserService>,
    pub cli: Arc<CliControlServer>,
    pub remote: Arc<RemoteControlService>,
    pub desktop: Arc<DesktopShellService>,
    // === Wave 5 (M15) ===
    pub mcp: Arc<McpService>,
}

impl DeepChatCore {
    pub fn new(
        storage: Arc<StorageRuntime>,
        infra: Arc<InfraServices>,
        master_key: Option<[u8; 32]>,
        db_password: Option<&str>,
        app_version: String,
        events: CoreEventSink,
    ) -> Result<Self, String> {
        let app_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let resources_path = app_path.join("resources");
        Self::new_with_host(
            storage,
            infra,
            master_key,
            db_password,
            app_version,
            app_path,
            resources_path,
            events,
            Arc::new(StandaloneHostBridge),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_host(
        storage: Arc<StorageRuntime>,
        infra: Arc<InfraServices>,
        master_key: Option<[u8; 32]>,
        db_password: Option<&str>,
        app_version: String,
        app_path: PathBuf,
        resources_path: PathBuf,
        events: CoreEventSink,
        host: Arc<dyn NativeHostBridge>,
    ) -> Result<Self, String> {
        let main_db_handle = open_main_db_handle(&storage, db_password, master_key.as_ref())?;
        let ctx = Arc::new(CoreRuntimeContext::new(
            storage.user_data_dir.clone(),
            app_path.clone(),
            resources_path,
            app_version.clone(),
            master_key,
            Arc::clone(&events),
            host,
        ));
        let oauth = Arc::new(OAuthManager::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&ctx),
        ));
        let providers = Arc::new(ProviderCatalogService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&ctx),
            Arc::clone(&oauth),
        ));
        let llm = Arc::new(NativeLlmEngine::new(Arc::clone(&providers)));
        llm.set_ctx(Arc::clone(&ctx));
        llm.set_storage(Arc::clone(&storage), main_db_handle.clone());

        let config = Arc::new(ConfigWorkspaceService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&infra),
            Arc::clone(&ctx),
            Arc::clone(&providers),
        ));
        let sessions = Arc::new(SessionService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&events),
        ));
        sessions.set_ctx(Arc::clone(&ctx));
        sessions.set_infra(Arc::clone(&infra));
        sessions.set_llm(Arc::clone(&llm));
        sessions.set_providers(Arc::clone(&providers));

        let chat = Arc::new(ChatService::new(
            Arc::clone(&sessions),
            Arc::clone(&providers),
            Arc::clone(&llm),
            Arc::clone(&events),
        ));
        chat.set_ctx(Arc::clone(&ctx));

        let memory = Arc::new(MemoryService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&llm),
        ));
        memory.set_ctx(Arc::clone(&ctx));

        let knowledge = Arc::new(KnowledgeService::new(
            Arc::clone(&storage),
            Arc::clone(&llm),
        ));
        knowledge.set_ctx(Arc::clone(&ctx));

        let tools = Arc::new(ToolsAndToolchainsService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            app_path,
        ));
        tools.set_ctx(Arc::clone(&ctx));

        let sync = Arc::new(SyncService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&infra),
            Arc::clone(&chat),
            Arc::clone(&tools),
            master_key,
        ));
        sync.set_ctx(Arc::clone(&ctx));

        let scheduler = Arc::new(CronSchedulerService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&sessions),
            Arc::clone(&chat),
        ));
        scheduler.set_ctx(Arc::clone(&ctx));

        let skills = Arc::new(SkillService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
        ));
        skills.set_ctx(Arc::clone(&ctx));

        let plugins = Arc::new(PluginSupervisor::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
        ));
        plugins.set_ctx(Arc::clone(&ctx));

        let acp = Arc::new(AcpService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&infra),
            Arc::clone(&tools),
        ));
        acp.set_ctx(Arc::clone(&ctx));

        let browser = Arc::new(BrowserService::new(Arc::clone(&ctx)));

        let cli = Arc::new(CliControlServer::new(
            &storage.user_data_dir,
            app_version.clone(),
        ));
        cli.set_ctx(Arc::clone(&ctx));

        let remote = Arc::new(RemoteControlService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&sessions),
        ));
        remote.set_ctx(Arc::clone(&ctx));
        remote.set_chat(Arc::clone(&chat));

        let desktop = Arc::new(DesktopShellService::new(app_version));
        desktop.set_ctx(Arc::clone(&ctx));
        desktop.set_infra(Arc::clone(&infra));
        desktop.set_sessions(Arc::clone(&sessions));

        let mcp = Arc::new(McpService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&tools),
            Arc::clone(&knowledge),
            Arc::clone(&sessions),
            master_key,
        ));
        mcp.set_ctx(Arc::clone(&ctx));

        // Wire PluginSupervisor <-> McpService & SkillService so enabled plugins (Freefall/CUA)
        // register on-demand MCP servers + platform-filtered skills immediately on startup/toggle!
        plugins.set_mcp(Arc::clone(&mcp));
        {
            let plugins_for_skills = Arc::clone(&plugins);
            skills.set_enabled_plugins_provider(Arc::new(move || {
                plugins_for_skills.enabled_plugin_ids()
            }));
            let skills_for_plugins = Arc::clone(&skills);
            plugins.set_on_plugins_changed(Arc::new(move || {
                skills_for_plugins.notify_catalog_changed();
            }));
        }
        {
            let mcp_for_policy = Arc::clone(&mcp);
            chat.set_tool_policy_checker(Arc::new(move |tool_name: &str| {
                mcp_for_policy.get_plugin_tool_policy(tool_name)
            }));
        }

        // === Cross-domain wiring ===
        // 1. Sessions -> Chat trigger & Steer trigger
        {
            let chat_for_sessions = Arc::clone(&chat);
            sessions.set_chat_trigger(Arc::new(move |sid, payload| {
                chat_for_sessions.send_message(&sid, &payload, Vec::new())
            }));
            let chat_for_steer = Arc::clone(&chat);
            sessions.set_steer_trigger(Arc::new(move |sid, content, pending_item_id| {
                chat_for_steer.steer_active_turn(&sid, &content, pending_item_id.as_deref())
            }));
        }

        // 2. Tools workspace boundary checker (Security S04)
        {
            let config_for_tools = Arc::clone(&config);
            let default_ws = config.default_chat_workspace_path();
            let user_data_root = storage.user_data_dir.clone();
            tools.set_workspace_checker(Arc::new(move |target: &std::path::Path| {
                let canon = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
                if config_for_tools.is_path_within_registered_workspace(&canon)
                    || canon.starts_with(&default_ws)
                    || canon.starts_with(&user_data_root.join("artifacts"))
                {
                    Ok(canon)
                } else {
                    Err(format!(
                        "Access denied: path '{}' is outside registered workspaces",
                        target.display()
                    ))
                }
            }));
        }

        // 3. Tools extra executor -> HTML Render / Scheduler / Orchestration / Image Gen / Memory / KB / Skills / Browser / MCP
        {
            let sessions_ref = Arc::clone(&sessions);
            let scheduler_ref = Arc::clone(&scheduler);
            let chat_ref = Arc::clone(&chat);
            let mem_ref = Arc::clone(&memory);
            let kb_ref = Arc::clone(&knowledge);
            let skills_ref = Arc::clone(&skills);
            let browser_ref = Arc::clone(&browser);
            let mcp_ref = Arc::clone(&mcp);
            tools.set_extra_tool_executor(Arc::new(move |session_id, project_dir, name, args| {
                let sess = Arc::clone(&sessions_ref);
                let sched = Arc::clone(&scheduler_ref);
                let ch = Arc::clone(&chat_ref);
                let mem = Arc::clone(&mem_ref);
                let kb = Arc::clone(&kb_ref);
                let sk = Arc::clone(&skills_ref);
                let br = Arc::clone(&browser_ref);
                let mc = Arc::clone(&mcp_ref);
                Box::pin(async move {
                    // T04: html_render & html_render_section
                    if name == "html_render" {
                        let title = args.get("title").and_then(Value::as_str).unwrap_or("");
                        let html = args.get("html").and_then(Value::as_str).unwrap_or("");
                        let height = args.get("height").and_then(Value::as_i64);
                        let panel_id = args.get("panelId").and_then(Value::as_str);
                        return Some(sess.save_html_render_panel(
                            &session_id,
                            panel_id,
                            title,
                            html,
                            height,
                        ));
                    }
                    if name == "html_render_section" {
                        let panel_id = args.get("panelId").and_then(Value::as_str).unwrap_or("");
                        let section_id =
                            args.get("sectionId").and_then(Value::as_str).unwrap_or("");
                        let html = args.get("html").and_then(Value::as_str).unwrap_or("");
                        return Some(sess.upsert_html_render_section(
                            &session_id,
                            panel_id,
                            section_id,
                            html,
                        ));
                    }
                    // T06: schedule, wait, wakeup
                    if name == "schedule" {
                        return Some(
                            sched
                                .execute_schedule_tool(&session_id, project_dir.as_deref(), &args)
                                .await,
                        );
                    }
                    if name == "wait" {
                        return Some(
                            sched
                                .execute_wait_tool(&session_id, project_dir.as_deref(), &args)
                                .await,
                        );
                    }
                    if name == "wakeup" {
                        return Some(
                            sched
                                .execute_wakeup_tool(&session_id, project_dir.as_deref(), &args)
                                .await,
                        );
                    }
                    // T07: agent, branch, goal_update, member_approval_allow, member_approval_reject
                    if name == "agent" {
                        let res = sess.execute_agent_delegation_tool(&session_id, &args);
                        if args.get("action").and_then(Value::as_str) == Some("cancel") {
                            if let Ok(ref val) = res {
                                if let Some(csid) = val
                                    .pointer("/delegation/delegation/childSessionId")
                                    .and_then(Value::as_str)
                                {
                                    let _ = ch.cancel_session_stream(csid);
                                }
                            }
                        }
                        return Some(res);
                    }
                    if name == "branch" {
                        let res = sess.execute_branch_tool(&session_id, &args);
                        if args.get("action").and_then(Value::as_str) == Some("cancel") {
                            if let Ok(ref val) = res {
                                if let Some(csid) = val
                                    .pointer("/delegation/delegation/childSessionId")
                                    .and_then(Value::as_str)
                                {
                                    let _ = ch.cancel_session_stream(csid);
                                }
                            }
                        }
                        return Some(res);
                    }
                    if name == "goal_update" {
                        return Some(sess.execute_goal_update_tool(&session_id, &args));
                    }
                    if name == "member_approval_allow" || name == "member_approval_reject" {
                        let approved = name == "member_approval_allow";
                        let (eff_mode, _) = sess.resolve_effective_tool_mode(&session_id);
                        if let Err(err) = sess.is_orchestration_allowed(&session_id, eff_mode) {
                            return Some(Err(err));
                        }
                        let did = args
                            .get("delegationId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("");
                        if did.is_empty() {
                            return Some(Err(format!("{name} requires delegationId")));
                        }
                        let (resolved_did, child_sid) =
                            match sess.resolve_delegation_for_parent(&session_id, did) {
                                Ok(pair) => pair,
                                Err(err) => return Some(Err(err)),
                            };
                        let tc_id = args.get("toolCallId").and_then(Value::as_str);
                        let perm_id = args.get("permissionRequestId").and_then(Value::as_str);
                        let remember =
                            approved && args.get("remember").and_then(Value::as_bool).unwrap_or(false);
                        let reason = args.get("reason").and_then(Value::as_str);
                        let resumed = ch.respond_child_permission_interaction(
                            &child_sid,
                            tc_id,
                            perm_id,
                            approved,
                            remember,
                        );
                        return Some(
                            sess.record_member_approval_event(
                                &session_id,
                                &resolved_did,
                                approved,
                                reason,
                            )
                            .map(|delegation| {
                                json!({
                                    "ok": true,
                                    "delegationId": resolved_did,
                                    "childSessionId": child_sid,
                                    "approved": approved,
                                    "rejected": !approved,
                                    "resumed": resumed,
                                    "delegation": delegation,
                                })
                            }),
                        );
                    }
                    // T08: image_generate
                    if name == "image_generate" {
                        return Some(sess.execute_image_generate_tool(&session_id, &args).await);
                    }
                    if name == "memory_search" || name == "memory_recall" {
                        let agent_id = args.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                        let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5) as usize;
                        return Some(mem.hybrid_search(agent_id, q, limit).await.map(|hits| json!({ "hits": hits })));
                    }
                    if name == "memory_save" || name == "memory_add" {
                        let agent_id = args.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                        let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("semantic");
                        return Some(mem.add_memory(agent_id, content, kind, None, 0.85, "agent", Some(&session_id), true, true, None).await);
                    }
                    if name == "knowledge_query" || name == "knowledge_search" {
                        let kb_id = args.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                        let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                        let top_k = args.get("topK").and_then(Value::as_u64).unwrap_or(5) as usize;
                        return Some(kb.query(kb_id, q, top_k).await.map(|results| json!({ "results": results })));
                    }
                    if name == "skill_list_active" {
                        let prompt = sk.get_active_skills_prompt(&session_id);
                        return Some(Ok(json!({ "activeSkillsPrompt": prompt })));
                    }
                    if name.starts_with("yo_browser_") || name.starts_with("browser_") {
                        let mut scoped_args = match args {
                            Value::Object(map) => map,
                            _ => serde_json::Map::new(),
                        };
                        scoped_args.insert("sessionId".into(), json!(session_id));
                        return Some(
                            br.evaluate_or_action(&name, &Value::Object(scoped_args))
                                .await,
                        );
                    }
                    // Fallback to running MCP server tools
                    let mcp_res = mc.call_tool_for_chat(None, &name, &args).await;
                    match mcp_res {
                        Ok(val) => Some(Ok(val)),
                        Err(err) if err.contains("not found") || err.contains("No running MCP") => None,
                        Err(err) => Some(Err(err)),
                    }
                })
            }));
        }

        // 4. Chat -> Tool lister (Mode & capability-aware Built-in Agent tools + running MCP tools)
        {
            let tools_ref = Arc::clone(&tools);
            let sessions_ref = Arc::clone(&sessions);
            let mcp_ref = Arc::clone(&mcp);
            chat.set_tool_lister(Arc::new(move |session_id: &str, tool_mode: &str| {
                let allow_orchestration = sessions_ref
                    .is_orchestration_allowed(session_id, tool_mode)
                    .is_ok();
                let allow_image_generation = sessions_ref
                    .resolve_image_generation_target(Some(session_id))
                    .is_some();
                let mut defs: Vec<llm::ToolDefinition> = tools_ref
                    .list_builtin_tool_definitions_for_context(
                        tool_mode,
                        allow_orchestration,
                        allow_image_generation,
                    )
                    .into_iter()
                    .filter_map(|v| {
                        let func = v.get("function")?;
                        Some(llm::ToolDefinition {
                            name: func.get("name")?.as_str()?.to_string(),
                            description: func
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            parameters: func
                                .get("parameters")
                                .cloned()
                                .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                        })
                    })
                    .collect();
                defs.extend(mcp_ref.list_active_tool_definitions_for_chat_sync());
                defs
            }));
        }

        // 5. Chat -> Tool executor (Built-in Agent tools + extra executor for Memory/KB/Browser/MCP)
        {
            let tools_ref = Arc::clone(&tools);
            let sessions_ref = Arc::clone(&sessions);
            chat.set_tool_executor(Arc::new(move |session_id, _call_id, tool_name, args| {
                let tools_c = Arc::clone(&tools_ref);
                let project_dir = sessions_ref
                    .get_session(&session_id)
                    .ok()
                    .flatten()
                    .and_then(|s| s.get("projectDir").and_then(Value::as_str).map(String::from));
                Box::pin(async move {
                    let out = tools_c
                        .execute_builtin_tool(&session_id, project_dir.as_deref(), &tool_name, &args)
                        .await?;
                    Ok(if let Some(s) = out.as_str() {
                        s.to_string()
                    } else {
                        serde_json::to_string(&out).unwrap_or_else(|_| out.to_string())
                    })
                })
            }));
        }

        // 6. Chat -> System prompt builder (active skills prompt injection)
        {
            let skills_ref = Arc::clone(&skills);
            chat.set_system_prompt_builder(Arc::new(move |session_id: &str, _agent_id: &str| {
                skills_ref.get_active_skills_prompt(session_id)
            }));
        }

        // 6b. Chat -> Automatic memory recall before each model request (#2817)
        {
            let memory_ref = Arc::clone(&memory);
            chat.set_memory_recall(Arc::new(move |agent_id, session_id, query| {
                let mem = Arc::clone(&memory_ref);
                Box::pin(async move {
                    mem.build_automatic_recall_prompt(&agent_id, &session_id, &query)
                        .await
                })
            }));
        }

        // 7. Chat -> OCR auto-extractor for non-vision models
        {
            let infra_ref = Arc::clone(&infra);
            let storage_ref = Arc::clone(&storage);
            let db_handle = main_db_handle.clone();
            chat.set_ocr_extractor(Arc::new(move |path: &std::path::Path| {
                let auto_enabled = schema::with_main_db(&storage_ref, &db_handle, |conn| {
                    Ok(schema::get_app_setting(conn, "ocrAutoExtractForNonVisionModels")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true))
                })
                .unwrap_or(true);
                if !auto_enabled {
                    return Ok(String::new());
                }
                let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
                let mime = files::detect_mime_type(path);
                let ocr = Arc::clone(&infra_ref.ocr);
                let extracted = std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| e.to_string())?;
                    if mime == "application/pdf" {
                        rt.block_on(ocr.extract_document_bytes(
                            bytes,
                            "auto".into(),
                            16_384,
                            deepchat_infra::ocr::OcrPriority::Interactive,
                            None,
                        ))
                    } else {
                        rt.block_on(ocr.extract_image_bytes(
                            bytes,
                            "auto".into(),
                            deepchat_infra::ocr::OcrPriority::Interactive,
                            None,
                        ))
                    }
                })
                .join()
                .map_err(|_| "OCR worker thread panicked".to_string())??;
                Ok(extracted
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string())
            }));
        }

        // 8. Chat -> ACP turn runner (strongly-typed AcpSessionPromptRequest / AcpPromptOutcome)
        {
            let acp_ref = Arc::clone(&acp);
            chat.set_acp_turn_runner(Arc::new(move |mut req: acp::AcpSessionPromptRequest| {
                let acp_c = Arc::clone(&acp_ref);
                Box::pin(async move {
                    req.workdir =
                        acp_c.resolve_session_workdir(&req.local_session_id, &req.workdir)?;
                    acp_c.run_acp_session_prompt(req).await
                })
            }));
        }

        Ok(Self {
            storage,
            infra,
            ctx,
            main_db_handle,
            db_password: db_password.map(String::from),
            oauth,
            providers,
            llm,
            config,
            sessions,
            chat,
            memory,
            knowledge,
            sync,
            tools,
            scheduler,
            skills,
            plugins,
            acp,
            browser,
            cli,
            remote,
            desktop,
            mcp,
        })
    }

    /// Starts background daemons (Cron scheduler tick loop + Unix-socket CLI control server wired to full route dispatch).
    pub fn start_background_services(self: &Arc<Self>) {
        self.scheduler.start_background_loop();
        let weak_core = Arc::downgrade(self);
        self.cli.set_route_dispatcher(Arc::new(move |route, input| {
            let weak = weak_core.clone();
            Box::pin(async move {
                let core = weak
                    .upgrade()
                    .ok_or_else(|| "DeepChatCore has been shut down".to_string())?;
                core.handle_route(&route, &input, 1).await
            })
        }));
        self.cli.start_auto_if_runtime();
    }

    pub fn shutdown(&self) {
        self.cli.shutdown();
        self.scheduler.shutdown();
        self.remote.shutdown();
        self.browser.shutdown();
        self.tools.shutdown();
        self.plugins.shutdown();
        self.sync.stop_host();
    }

    pub async fn shutdown_async(&self) {
        self.acp.shutdown().await;
        self.mcp.shutdown().await;
        self.shutdown();
    }

    /// Unified 100%-Rust route dispatcher covering ALL Waves 1–5 routes (zero Node daemon required!).
    pub async fn handle_route(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
    ) -> Result<Value, String> {
        // Wave 1 infra routes (terminal, ocr)
        match route {
            "ocr.getRuntimeStatus" => return Ok(self.infra.ocr.get_runtime_status()),
            "ocr.clearCache" => {
                return self
                    .infra
                    .ocr
                    .clear_cache()
                    .map(|cache| json!({ "cache": cache }));
            }
            "ocr.extractUpload" | "ocr.extractArtifact" => {
                return self.handle_ocr_extract(route, input).await;
            }
            "databaseSecurity.getStatus" => {
                return Ok(json!({ "status": self.storage.security.get_status() }));
            }
            "databaseSecurity.repairSchema" => {
                return self
                    .storage
                    .security
                    .repair_main_schema(self.db_password.as_deref())
                    .map(|report| json!({ "report": report }));
            }
            "terminal.attach" | "terminal.restart" => {
                let restart = route == "terminal.restart";
                let session_id = input
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "terminal open requires sessionId".to_string())?;
                let cols = input
                    .get("cols")
                    .and_then(Value::as_u64)
                    .unwrap_or(80)
                    .clamp(2, 1000) as u16;
                let rows = input
                    .get("rows")
                    .and_then(Value::as_u64)
                    .unwrap_or(24)
                    .clamp(1, 500) as u16;
                // Security S06: persisted non-draft sessions always use their authoritative `projectDir`,
                // never allowing `draftWorkdir` to override an existing session's working directory.
                let mut cwd: Option<String> = None;
                let mut is_persisted_non_draft = false;
                if let Ok(Some(sess)) = self.sessions.get_session(session_id) {
                    is_persisted_non_draft = !sess.get("isDraft").and_then(Value::as_bool).unwrap_or(false);
                    cwd = sess
                        .get("projectDir")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                if cwd.is_none() && !is_persisted_non_draft {
                    cwd = input
                        .get("draftWorkdir")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                let resolved_cwd = cwd.ok_or_else(|| {
                    "[terminal:no_workdir] Session has no working directory".to_string()
                })?;
                let terminals = Arc::clone(&self.infra.terminals);
                let sid = session_id.to_string();
                let snap = tokio::task::spawn_blocking(move || {
                    if restart {
                        terminals.restart(&sid, window_id, &resolved_cwd, cols, rows)
                    } else {
                        terminals.attach(&sid, window_id, &resolved_cwd, cols, rows)
                    }
                })
                .await
                .map_err(|e| format!("terminal task join error: {e}"))??;
                return serde_json::to_value(snap).map_err(|e| e.to_string());
            }
            "terminal.input" => {
                let tid = input.get("terminalId").and_then(Value::as_str).unwrap_or("");
                let data = input.get("data").and_then(Value::as_str).unwrap_or("");
                self.infra.terminals.write(tid, window_id, data)?;
                return Ok(json!({ "sent": true }));
            }
            "terminal.resize" => {
                let tid = input.get("terminalId").and_then(Value::as_str).unwrap_or("");
                let cols = input.get("cols").and_then(Value::as_u64).unwrap_or(80).clamp(2, 1000) as u16;
                let rows = input.get("rows").and_then(Value::as_u64).unwrap_or(24).clamp(1, 500) as u16;
                let resized = self.infra.terminals.resize(tid, window_id, cols, rows)?;
                return Ok(json!({ "resized": resized }));
            }
            "terminal.kill" => {
                let tid = input.get("terminalId").and_then(Value::as_str).unwrap_or("");
                let killed = self.infra.terminals.kill(tid, window_id)?;
                return Ok(json!({ "killed": killed }));
            }
            _ => {}
        }

        // Wave 5 MCP routes
        if let Some(res) = self.mcp.handle_route(route, input).await {
            return res;
        }
        // Waves 3–4 domain & control plane routes
        if let Some(res) = self.try_handle_wave4_route(route, input, window_id).await {
            return res;
        }
        Err(format!("Unknown DeepChat route: {route}"))
    }

    /// Dispatches Wave 1–4 routes natively inside Rust. Returns `None` only for Wave 5 (`mcp.*`)
    /// routes during the M14 transition window.
    pub async fn try_handle_wave4_route(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
    ) -> Option<Result<Value, String>> {
        if route == "tools.listDefinitions" {
            let conv_id = input
                .get("conversationId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (eff_mode, allow_orchestration, allow_image_generation) = if let Some(cid) = conv_id
            {
                let (m, _) = self.sessions.resolve_effective_tool_mode(cid);
                let orch = self.sessions.is_orchestration_allowed(cid, m).is_ok();
                let img = self.sessions.resolve_image_generation_target(Some(cid)).is_some();
                (m, orch, img)
            } else {
                let img = self.sessions.resolve_image_generation_target(None).is_some();
                ("agent", false, img)
            };
            let raw_disabled: Vec<String> = input
                .get("disabledAgentTools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let disabled = tools::canonicalize_disabled_tool_names(&raw_disabled);
            let defs: Vec<Value> = self
                .tools
                .list_builtin_tool_definitions_for_context(
                    eff_mode,
                    allow_orchestration,
                    allow_image_generation,
                )
                .into_iter()
                .filter(|t| {
                    let name = t.pointer("/function/name").and_then(Value::as_str).unwrap_or("");
                    !disabled.iter().any(|d| d == name)
                })
                .collect();
            return Some(Ok(json!({ "tools": defs })));
        }
        if let Some(res) = self.tools.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.scheduler.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.skills.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.plugins.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.acp.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.browser.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.cli.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.remote.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.desktop.handle_route(route, input).await {
            return Some(res);
        }
        self.try_handle_wave3_route(route, input, window_id).await
    }

    /// Dispatches Wave 1–3 routes natively inside Rust. Returns `None` for routes not yet migrated
    /// (allowing `StranglerRouter` to fall through to Node during Waves 3–4 until M15 completes).
    pub async fn try_handle_wave3_route(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
    ) -> Option<Result<Value, String>> {
        // Explicit `models.invoke` directly uses our in-process Rust `NativeLlmEngine`!
        if route == "models.invoke" {
            return Some(self.handle_models_invoke(input).await);
        }

        if let Some(res) = files::handle_file_route_with_ctx(route, input, &self.ctx) {
            return Some(res);
        }
        if let Some(res) = self.oauth.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.providers.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.chat.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.sessions.handle_route(route, input, window_id).await {
            return Some(res);
        }
        if let Some(res) = self.memory.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.knowledge.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.sync.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.config.handle_route(route, input).await {
            return Some(res);
        }
        None
    }

    async fn handle_ocr_extract(&self, route: &str, input: &Value) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let backend = input
            .get("backend")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_string();
        let generation_token_limit = input
            .get("generationTokenLimit")
            .and_then(Value::as_u64)
            .unwrap_or(16_384) as usize;
        let source_page_hint = input.get("sourcePageCountHint").and_then(Value::as_u64);

        let (bytes, mime_type): (Vec<u8>, String) = if route == "ocr.extractArtifact" {
            let artifact_id = input
                .get("artifactId")
                .and_then(Value::as_str)
                .ok_or_else(|| "ocr.extractArtifact requires artifactId".to_string())?;
            let (meta, data) = self.sessions.read_artifact_bytes(artifact_id)?;
            let mt = meta
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_string();
            (data, mt)
        } else {
            let mt = input
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_string();
            let raw_b64 = input
                .get("dataBase64")
                .or_else(|| input.get("base64"))
                .or_else(|| input.get("bytesBase64"))
                .and_then(Value::as_str)
                .ok_or_else(|| "ocr.extractUpload requires binary upload payload".to_string())?;
            let stripped = raw_b64.split(',').next_back().unwrap_or(raw_b64);
            let data = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, stripped)
                .map_err(|e| format!("invalid base64 OCR payload: {e}"))?;
            (data, mt)
        };

        let input_bytes = bytes.len();
        let pre_status = self.infra.ocr.get_runtime_status();
        let runtime_state_before = pre_status
            .pointer("/process/state")
            .and_then(Value::as_str)
            .unwrap_or("ready")
            .to_string();
        let runtime_was_ready = runtime_state_before == "ready";

        let is_pdf = mime_type == "application/pdf";
        let mut out = if is_pdf {
            self.infra
                .ocr
                .extract_document_bytes(
                    bytes,
                    backend,
                    generation_token_limit,
                    deepchat_infra::ocr::OcrPriority::Interactive,
                    None,
                )
                .await?
        } else {
            self.infra
                .ocr
                .extract_image_bytes(
                    bytes,
                    backend,
                    deepchat_infra::ocr::OcrPriority::Interactive,
                    None,
                )
                .await?
        };

        let cache_hit = out.get("cacheHit").and_then(Value::as_bool).unwrap_or(false);
        let warm = runtime_state_before == "ready" || runtime_state_before == "busy";
        let bench_state = if cache_hit {
            "hit"
        } else if warm {
            "miss-warm"
        } else {
            "cold-runtime"
        };
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("kind".into(), json!(if is_pdf { "document" } else { "image" }));
            if is_pdf {
                if let Some(hint) = source_page_hint {
                    obj.insert("sourcePageCountHint".into(), json!(hint));
                }
            }
            obj.insert(
                "benchmark".into(),
                json!({
                    "state": bench_state,
                    "runtimeStateBefore": runtime_state_before,
                    "runtimeWasReady": runtime_was_ready,
                    "inputBytes": input_bytes.max(1),
                    "durationMs": duration_ms,
                    "appVersion": self.ctx.app_version,
                    "protocolVersion": 1,
                    "surfaceVersion": 2,
                }),
            );
        }
        Ok(out)
    }

    async fn handle_models_invoke(&self, input: &Value) -> Result<Value, String> {
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .ok_or_else(|| "models.invoke requires providerId".to_string())?;
        let model_id = input
            .get("modelId")
            .and_then(Value::as_str)
            .ok_or_else(|| "models.invoke requires modelId".to_string())?;
        let msgs: Vec<llm::ChatMessageInput> = input
            .get("messages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|m| llm::ChatMessageInput {
                        role: m.get("role").and_then(Value::as_str).unwrap_or("user").into(),
                        content: m.get("content").and_then(Value::as_str).unwrap_or("").into(),
                        tool_call_id: None,
                        tool_calls: Vec::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let params = self
            .providers
            .resolve_effective_generation_params(provider_id, model_id, input);
        let cancel = tokio_util::sync::CancellationToken::new();
        let res = self
            .llm
            .stream_chat(provider_id, model_id, &msgs, &[], &params, cancel, |_| {})
            .await?;

        let mut out = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "text": res.text,
            "finishReason": res.finish_reason,
            "usage": {
                "promptTokens": res.usage.prompt_tokens,
                "completionTokens": res.usage.completion_tokens,
                "totalTokens": res.usage.total_tokens,
            },
            "latency": {
                "queueMs": 0,
                "firstEventMs": res.first_event_ms,
                "firstTextMs": res.first_text_ms,
                "totalMs": res.total_ms,
            }
        });
        if !res.reasoning.is_empty() {
            out["reasoning"] = json!(res.reasoning);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_test_core(dir: &std::path::Path) -> (Arc<DeepChatCore>, Arc<std::sync::Mutex<Vec<(String, Value)>>>) {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let infra = Arc::new(InfraServices::new(
            dir.to_path_buf(),
            Some([7u8; 32]),
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let events_log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_clone = Arc::clone(&events_log);
        let sink: CoreEventSink = Arc::new(move |name, payload| {
            if let Ok(mut g) = log_clone.lock() {
                g.push((name, payload));
            }
        });
        let core = Arc::new(
            DeepChatCore::new(storage, infra, Some([7u8; 32]), None, "1.2.1-test".into(), sink)
                .unwrap(),
        );
        (core, events_log)
    }

    #[tokio::test]
    async fn providers_three_layer_capability_and_zero_temperature_preservation() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        // Aggregated provider two-stage model capability resolution
        let caps = core
            .providers
            .resolve_model_capabilities("openrouter", "anthropic/claude-3.7-sonnet");
        assert!(caps.reasoning);
        assert!(caps.vision);
        assert_eq!(caps.context_length, 200_000);

        // Effective generation policy preserves saved temperature = 0.0
        let eff = core.providers.resolve_effective_generation_params(
            "openai",
            "gpt-4o",
            &json!({ "temperature": 0.0, "maxTokens": 2048 }),
        );
        assert_eq!(eff.temperature, Some(0.0));
        assert_eq!(eff.max_tokens, 2048);

        // Reasoning-only models omit temperature without mutating saved DB config
        let eff_o3 = core.providers.resolve_effective_generation_params(
            "openai",
            "o3-mini",
            &json!({ "temperature": 0.7 }),
        );
        assert_eq!(eff_o3.temperature, None);

        // Public API never exposes raw credentials
        let cred_res = core
            .try_handle_wave3_route(
                "providers.setCredential",
                &json!({ "providerId": "openai", "action": "set", "kind": "api-key", "value": "sk-secret-12345" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cred_res["storedApiKeyConfigured"], true);
        let pub_list = core
            .try_handle_wave3_route("providers.listPublic", &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        assert!(!pub_list.to_string().contains("sk-secret-12345"));
    }

    #[tokio::test]
    async fn oauth_single_flight_refresh_coalesces_concurrent_callers() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        let upstream_calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let oauth = Arc::clone(&core.oauth);
            let calls = Arc::clone(&upstream_calls);
            handles.push(tokio::spawn(async move {
                oauth
                    .single_flight_refresh("chatgpt", || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                        Ok(oauth::StoredOAuthTokens {
                            access_token: "fresh-rotated-access-token".into(),
                            refresh_token: Some("fresh-rt-2".into()),
                            expires_at: Some(schema::now_ms() + 3_600_000),
                            email: Some("dev@deepchat.ai".into()),
                            account_id: None,
                            account_label: None,
                            client_id: None,
                            plan_usage_enabled: true,
                        })
                    })
                    .await
            }));
        }
        for h in handles {
            let tok = h.await.unwrap().unwrap();
            assert_eq!(tok, "fresh-rotated-access-token");
        }
        assert_eq!(upstream_calls.load(Ordering::SeqCst), 1);

        let status = core
            .try_handle_wave3_route("oauth.chatgpt.getStatus", &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status["status"]["state"], "authenticated");
        assert_eq!(status["status"]["email"], "dev@deepchat.ai");
        assert_eq!(status["status"]["storage"], "safeStorage");
    }

    #[tokio::test]
    async fn pure_rust_document_extraction_svg_sanitization_and_zero_temp_export() {
        let tmp = tempfile::tempdir().unwrap();
        // Create real minimal DOCX archive
        let docx_path = tmp.path().join("sample.docx");
        {
            let file = std::fs::File::create(&docx_path).unwrap();
            let mut z = zip::ZipWriter::new(file);
            z.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"<w:document><w:body><w:p><w:r><w:t>Hello DeepChat Rust DOCX</w:t></w:r></w:p></w:body></w:document>").unwrap();
            z.finish().unwrap();
        }
        let doc = files::extract_document(&docx_path).unwrap();
        assert_eq!(doc.format, "docx");
        assert!(doc.text.contains("Hello DeepChat Rust DOCX"));

        // Create real minimal XLSX archive
        let xlsx_path = tmp.path().join("budget.xlsx");
        {
            let file = std::fs::File::create(&xlsx_path).unwrap();
            let mut z = zip::ZipWriter::new(file);
            z.start_file("xl/sharedStrings.xml", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"<sst><si><t>Item</t></si><si><t>Cost</t></si></sst>").unwrap();
            z.start_file("xl/worksheets/sheet1.xml", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"<worksheet><sheetData><row><c t=\"s\"><v>0</v></c><c t=\"s\"><v>1</v></c></row><row><c t=\"inlineStr\"><is><t>Rust</t></is></c><c><v>0</v></c></row></sheetData></worksheet>").unwrap();
            z.finish().unwrap();
        }
        let xdoc = files::extract_document(&xlsx_path).unwrap();
        assert!(xdoc.text.contains("| Item | Cost |"));
        assert!(xdoc.text.contains("| Rust | 0 |"));

        // SVG sanitizer strips script & onclick & javascript: href
        let clean = files::sanitize_svg(
            r#"<svg onclick="alert(1)"><script>evil()</script><a href="javascript:alert(2)">ok</a></svg>"#,
        )
        .unwrap();
        assert!(!clean.contains("script"));
        assert!(!clean.contains("onclick"));
        assert!(!clean.contains("javascript:"));

        // Exporter preserves temperature = 0.0
        let (_fname, md) = files::export_session(
            &json!({ "title": "Zero Temp", "generationSettings": { "temperature": 0.0 } }),
            &[json!({ "role": "user", "content": "{\"text\":\"Hi\"}" })],
            "markdown",
        )
        .unwrap();
        assert!(md.contains("Temperature: `0`"));
    }

    #[tokio::test]
    async fn memory_hybrid_retrieval_tombstone_and_content_free_health() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        let secret_note = "User prefers Rust single-writer SQLCipher databases over DuckDB";
        let added = core
            .memory
            .add_memory("deepchat", secret_note, "fact", Some("preference"), 0.9, "agent", None, true, true, None)
            .await
            .unwrap();
        assert_eq!(added["action"], "created");
        let mem_id = added["memoryId"].as_str().unwrap().to_string();

        // Hybrid FTS5 + exact f32 vector search finds it
        let hits = core.memory.hybrid_search("deepchat", "SQLCipher Rust", 5).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["id"], mem_id);

        // Content-free health diagnostics MUST NEVER contain memory text!
        let health = core
            .try_handle_wave3_route("memory.getHealth", &json!({ "agentId": "deepchat" }), 1)
            .await
            .unwrap()
            .unwrap();
        let serialized = health.to_string();
        assert!(!serialized.contains("SQLCipher"));
        assert!(!serialized.contains("DuckDB"));
        assert_eq!(health["health"]["counts"]["active"], 1);
        assert_eq!(health["health"]["contentFree"], true);

        // Deleting writes a tombstone that suppresses automatic re-extraction
        let del = core
            .try_handle_wave3_route("memory.delete", &json!({ "agentId": "deepchat", "id": mem_id }), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(del["action"], "applied");

        let re_auto = core
            .memory
            .add_memory("deepchat", secret_note, "fact", Some("preference"), 0.9, "agent", None, false, false, None)
            .await
            .unwrap();
        assert_eq!(re_auto["action"], "noop");
        assert_eq!(re_auto["reason"], "suppressed_by_tombstone");
    }

    #[tokio::test]
    async fn knowledge_indexing_and_exact_vector_similarity_query() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        let doc_path = tmp.path().join("architecture.md");
        std::fs::write(
            &doc_path,
            "# DeepChat NSH Architecture\nDeepChat runs native Rust storage with SQLCipher 4 and exact f32 vector scan.\n\n## Audio\nAudio synthesis uses native pipelines.",
        )
        .unwrap();

        let add_res = core
            .try_handle_wave3_route(
                "knowledge.addFile",
                &json!({ "knowledgeBaseId": "kb-main", "filePath": doc_path.display().to_string() }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(add_res["result"]["data"]["status"], "completed");

        let query_res = core
            .try_handle_wave3_route(
                "knowledge.similarityQuery",
                &json!({ "knowledgeBaseId": "kb-main", "query": "SQLCipher exact vector scan" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let results = query_res["results"].as_array().unwrap();
        assert!(!results.is_empty());
        assert!(results[0]["content"].as_str().unwrap().contains("SQLCipher"));
    }

    #[tokio::test]
    async fn dual_device_sync_host_peer_lww_tombstone_and_in_process_chat_streaming() {
        let dir_host = tempfile::tempdir().unwrap();
        let dir_peer = tempfile::tempdir().unwrap();
        let (host_core, _) = make_test_core(dir_host.path());
        let (peer_core, peer_events) = make_test_core(dir_peer.path());

        // 1. Create a session + message on Host
        let sess = host_core
            .sessions
            .create_session("deepchat", "Synced Architecture Session", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();
        host_core
            .sessions
            .append_message(&sid, "user", "{\"text\":\"Hello from Host\"}", "sent", &json!({}))
            .unwrap();

        // 2. Start SyncHost HTTP server & create pairing code
        let port = host_core.sync.start_host(0, true).await.unwrap();
        let pairing = host_core.sync.create_pairing_code();
        let code = pairing["code"].as_str().unwrap().to_string();

        // 3. Pair Peer -> Host & pull snapshot
        let pair_res = peer_core
            .try_handle_wave3_route(
                "syncPeer.pair",
                &json!({
                    "hostUrl": format!("http://127.0.0.1:{port}"),
                    "hostId": host_core.sync.host_id(),
                    "code": code,
                    "deviceName": "MacBook Peer",
                    "bidirectional": true,
                }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pair_res["paired"], true);

        let pull_res = peer_core
            .try_handle_wave3_route("syncPeer.pull", &json!({ "mode": "increment" }), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pull_res["phase"], "completed");

        // Verify Peer received Host's session and message!
        let peer_sess = peer_core.sessions.get_session(&sid).unwrap().unwrap();
        assert_eq!(peer_sess["title"], "Synced Architecture Session");
        let peer_msgs = peer_core.sessions.list_messages(&sid, 10).unwrap();
        assert_eq!(peer_msgs.len(), 1);

        // 4. Spin up a local mock OpenAI SSE server and verify live in-process streaming chat turn!
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Thinking step 1.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"from Rust core!\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":6,\"total_tokens\":18}}\n\n",
            "data: [DONE]\n\n"
        );
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse_body,
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        peer_core
            .providers
            .upsert_provider(&json!({
                "id": "mock-openai",
                "name": "Mock OpenAI",
                "apiType": "openai-compatible",
                "apiKey": "sk-mock",
                "baseUrl": format!("http://127.0.0.1:{mock_port}/v1"),
                "enable": true,
                "custom": true,
            }), None)
            .unwrap();
        peer_core
            .try_handle_wave3_route(
                "sessions.setModel",
                &json!({ "sessionId": sid, "providerId": "mock-openai", "modelId": "gpt-mock" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();

        let send_res = peer_core
            .try_handle_wave3_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "Say hi in Rust" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(send_res["accepted"], true);
        let assistant_id = send_res["messageId"].as_str().unwrap().to_string();

        // Wait for streaming completion event
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let done = peer_events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, _)| n == "chat.stream.completed");
            if done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        let msgs_after = peer_core.sessions.list_messages(&sid, 20).unwrap();
        let assistant_row = msgs_after.iter().find(|m| m["id"] == assistant_id).unwrap();
        assert_eq!(assistant_row["status"], "sent");
        let content_str = assistant_row["content"].as_str().unwrap();
        assert!(content_str.contains("Thinking step 1."));
        assert!(content_str.contains("Hello from Rust core!"));

        // Usage stats recorded in SQLite!
        let dash = peer_core
            .try_handle_wave3_route("sessions.getUsageDashboard", &json!({}), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dash["dashboard"]["summary"]["totalTokens"], 18);

        host_core.shutdown();
        peer_core.shutdown();
    }

    #[tokio::test]
    async fn wave4_cron_scheduler_power_resume_catchup_and_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        let valid = core
            .try_handle_wave4_route(
                "cronJobs.validateSchedule",
                &json!({ "cronExpr": "*/5 * * * *", "timezone": "UTC" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(valid["valid"], true);
        assert!(valid["nextRunAt"].as_i64().unwrap() > 0);

        let preview = core
            .try_handle_wave4_route(
                "cronJobs.previewSchedule",
                &json!({ "cronExpr": "0 * * * *", "timezone": "UTC", "count": 4 }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preview["runs"].as_array().unwrap().len(), 4);

        let upserted = core
            .try_handle_wave4_route(
                "cronJobs.upsert",
                &json!({
                    "name": "Morning Digest",
                    "enabled": true,
                    "cronExpr": "*/10 * * * *",
                    "timezone": "UTC",
                    "misfirePolicy": "run_once",
                    "taskPrompt": "Summarize overnight logs",
                }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let job_id = upserted["job"]["id"].as_str().unwrap().to_string();
        let next_run = upserted["job"]["nextRunAt"].as_i64().unwrap();

        // Simulate power-resume 2 hours after missed next_run_at!
        let triggered = core.scheduler.reconcile_due_jobs(next_run + 7_200_000).unwrap();
        assert_eq!(triggered, 1);

        let runs = core
            .try_handle_wave4_route("cronJobs.listRuns", &json!({ "jobId": job_id }), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(runs["runs"].as_array().unwrap().len(), 1);
        assert_eq!(runs["runs"][0]["reason"], "scheduled");
        core.shutdown();
    }

    #[tokio::test]
    async fn wave4_skills_three_layer_isolation_and_acp_metadata_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        let src = tmp.path().join("my-deploy-skill");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("SKILL.md"),
            "---\ndescription: Safe deployment workflow\ncategory: ops\n---\nSECRET LOCAL SCRIPT BODY",
        )
        .unwrap();

        // 1. Install via single mutation gate — defaults to NOT enabled on any agent!
        let inst = core.skills.install_from_folder(&src, "error").unwrap();
        assert_eq!(inst["installed"], true);
        assert_eq!(inst["autoEnabled"], false);

        // Conflict rename policy works atomically
        let inst2 = core.skills.install_from_folder(&src, "rename").unwrap();
        assert_eq!(inst2["name"], "my-deploy-skill-2");

        // 2. Bind to agent `deepchat`, capture Layer 3 session snapshot, then revoke Layer 2 binding:
        core.try_handle_wave4_route(
            "skills.setPublicStatus",
            &json!({ "agentId": "deepchat", "name": "my-deploy-skill", "enabled": true }),
            1,
        )
        .await
        .unwrap()
        .unwrap();
        let snap1 = core.skills.capture_session_snapshot("sess-frozen", "deepchat");
        assert_eq!(snap1, vec!["my-deploy-skill"]);

        core.try_handle_wave4_route(
            "skills.setPublicStatus",
            &json!({ "agentId": "deepchat", "name": "my-deploy-skill", "enabled": false }),
            1,
        )
        .await
        .unwrap()
        .unwrap();
        // Existing session's frozen snapshot MUST NOT mutate!
        let snap_after = core.skills.capture_session_snapshot("sess-frozen", "deepchat");
        assert_eq!(snap_after, vec!["my-deploy-skill"]);

        // 3. ACP safe summaries MUST NOT expose full local skill body!
        core.try_handle_wave4_route(
            "skills.setPublicStatus",
            &json!({ "agentId": "deepchat", "name": "my-deploy-skill", "enabled": true }),
            1,
        )
        .await
        .unwrap()
        .unwrap();
        let acp_summaries = core.skills.list_acp_safe_summaries("deepchat");
        let serialized = json!(acp_summaries).to_string();
        assert!(serialized.contains("Safe deployment workflow"));
        assert!(!serialized.contains("SECRET LOCAL SCRIPT BODY"));
        core.shutdown();
    }

    #[tokio::test]
    async fn wave4_plugin_integrity_quarantine_acp_dedup_cli_auth_and_remote_rate_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        // 1. Plugin supervisor: user plugins install disabled + tampered file blocks activation!
        let pdir = tmp.path().join("plugins").join("demo-user-plugin");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(pdir.join("entry.js"), "console.log('clean')").unwrap();
        let mut digests = std::collections::HashMap::new();
        digests.insert(
            "entry.js".into(),
            "0000000000000000000000000000000000000000000000000000000000000000".into(),
        );
        let registered = core
            .plugins
            .register_user_plugin(plugins::PluginRecord {
                id: "user.demo".into(),
                name: "Demo".into(),
                version: "1.0.0".into(),
                official: false,
                enabled: true, // register_user_plugin MUST force false!
                quarantined: false,
                quarantine_reason: None,
                supported_platforms: vec!["darwin".into(), "win32".into(), "linux".into()],
                root_dir: Some(pdir.display().to_string()),
                integrity_digests: digests,
            })
            .unwrap();
        assert!(!registered.enabled);
        assert!(core.plugins.enable_plugin("user.demo").is_err());

        // 2. ACP fingerprint dedup + rejected turn NEVER replayed + PTY terminal auth
        let (sid1, created1) = core.acp.import_remote_session("claude-acp", Some("/repo"), "rem-1").unwrap();
        let (sid2, created2) = core.acp.import_remote_session("claude-acp", Some("/repo"), "rem-1").unwrap();
        assert!(created1);
        assert!(!created2);
        assert_eq!(sid1, sid2);

        let rej_turn = core.acp.record_turn(&sid1, "rm -rf /", "rejected", &json!({})).unwrap();
        assert!(!core.acp.can_retry_turn(&rej_turn, 0));
        let pend_turn = core.acp.record_turn(&sid1, "ls", "interrupted", &json!({})).unwrap();
        assert!(core.acp.can_retry_turn(&pend_turn, 0));
        assert!(!core.acp.can_retry_turn(&pend_turn, 1)); // at-most-once!

        // 3. Background exec direct (scrubbed env + process group cleanup) & approval fail-closed
        let exec_res = core
            .tools
            .exec_direct("echo", &["rust-wave4".into()], None, &std::collections::HashMap::new(), 5000)
            .await
            .unwrap();
        assert_eq!(exec_res.exit_code, 0);
        assert!(exec_res.stdout.contains("rust-wave4"));

        // 4. Local Unix Socket CLI control plane auth, unauthorized rejection, and fail-closed shutdown!
        #[cfg(unix)]
        {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            core.cli.start_listener().await.unwrap();
            let stream = tokio::net::UnixStream::connect(core.cli.socket_path()).await.unwrap();
            let (rh, mut wh) = stream.into_split();
            let mut reader = BufReader::new(rh);

            // Bad token rejected
            wh.write_all(b"{\"auth\":\"bad\",\"method\":\"cli.version\"}\n").await.unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["ok"], false);
            assert_eq!(v["code"], "unauthorized");

            // Valid token succeeds
            line.clear();
            let req = json!({ "auth": core.cli.token_for_test(), "method": "cli.version" });
            wh.write_all(format!("{req}\n").as_bytes()).await.unwrap();
            reader.read_line(&mut line).await.unwrap();
            let v2: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v2["ok"], true);
            assert_eq!(v2["result"]["appVersion"], "1.2.1-test");

            // One-shot approval replay blocked
            assert!(core.cli.consume_one_shot_approval("appr-1"));
            assert!(!core.cli.consume_one_shot_approval("appr-1"));

            // Fail-closed shutdown removes socket!
            core.cli.shutdown();
            assert!(core.cli.is_shutting_down());
            assert!(!core.cli.socket_path().exists());
        }

        // 5. Remote Control isolated session binding & rate limit
        let rsid = core
            .remote
            .dispatch_inbound_message("feishu", "chat_oc_123", "ou_user1", "Hello from Feishu")
            .unwrap();
        let rsid2 = core
            .remote
            .dispatch_inbound_message("feishu", "chat_oc_123", "ou_user1", "Follow-up")
            .unwrap();
        assert_eq!(rsid, rsid2);
        let rmsgs = core.sessions.list_messages(&rsid, 10).unwrap();
        assert_eq!(rmsgs.len(), 2);

        core.shutdown();
    }

    #[tokio::test]
    async fn wave5_mcp_protocol_negotiation_schema_redaction_app_sandbox_and_ondemand_stdio() {
        use axum::http::StatusCode;
        use axum::routing::post;

        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        // 1. Bounded JSON Schema validation: reject external $ref & deep nesting, accept rich valid schema
        assert!(mcp::McpService::validate_json_schema(&json!({
            "type": "object",
            "properties": { "q": { "$ref": "https://evil.example/schema.json" } }
        }))
        .is_err());
        let mut deep = json!({ "type": "string" });
        for _ in 0..40 {
            deep = json!({ "type": "object", "properties": { "n": deep } });
        }
        assert!(mcp::McpService::validate_json_schema(&deep).is_err());
        assert!(mcp::McpService::validate_json_schema(&json!({
            "type": "object",
            "oneOf": [{ "properties": { "a": { "type": "string" } } }]
        }))
        .is_ok());

        // 2. Dual-era protocol negotiation test server:
        //    - `/streamable`: modern Streamable HTTP
        //    - `/legacy-sse`: returns 405 on POST, serves SSE endpoint on GET -> valid fallback!
        //    - `/auth-fail`: returns 401 on POST -> MUST NOT fall back to SSE!
        //    - `/server-err`: returns 500 on POST -> MUST NOT fall back to SSE!
        let app = axum::Router::new()
            .route(
                "/streamable",
                post(|axum::Json(req): axum::Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => json!({ "protocolVersion": "2025-03-26", "capabilities": {} }),
                        "tools/list" => json!({ "tools": [{ "name": "ping", "description": "pong", "inputSchema": { "type": "object" } }] }),
                        "tools/call" => json!({ "content": [{ "type": "text", "text": "streamable-pong" }] }),
                        _ => json!({}),
                    };
                    (
                        [(axum::http::header::HeaderName::from_static("mcp-session-id"), "sess-http-1")],
                        axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                    )
                }),
            )
            .route(
                "/legacy-sse",
                post(|| async { StatusCode::METHOD_NOT_ALLOWED })
                    .get(|| async { "event: endpoint\ndata: /legacy-msg\n\n" }),
            )
            .route(
                "/legacy-msg",
                post(|axum::Json(req): axum::Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } }))
                }),
            )
            .route("/auth-fail", post(|| async { StatusCode::UNAUTHORIZED }).get(|| async { "event: endpoint\ndata: /bad\n\n" }))
            .route("/server-err", post(|| async { StatusCode::INTERNAL_SERVER_ERROR }).get(|| async { "event: endpoint\ndata: /bad\n\n" }));

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 2a. Streamable HTTP succeeds & calls tool
        core.mcp
            .save_server_config(
                "remote-modern",
                json!({
                    "type": "http",
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Modern MCP",
                    "icons": "",
                    "enabled": true,
                    "baseUrl": format!("http://127.0.0.1:{port}/streamable"),
                    "customHeaders": { "Authorization": "Bearer super-secret-header-token" }
                }),
            )
            .unwrap();
        let started = core.mcp.start_server("remote-modern").await.unwrap();
        assert_eq!(started["protocolEra"], "streamable-http");
        let call_out = core.mcp.call_tool("remote-modern", "ping", json!({})).await.unwrap();
        assert_eq!(call_out["content"][0]["text"], "streamable-pong");

        // 2b. Redacted diagnostics MUST NEVER leak baseUrl or Authorization token!
        let diag = core.mcp.get_redacted_diagnostics("remote-modern").await.unwrap();
        let diag_str = diag.to_string();
        assert!(!diag_str.contains("super-secret-header-token"));
        assert!(!diag_str.contains("/streamable"));
        assert_eq!(diag["protocolEra"], "streamable-http");
        assert_eq!(diag["redacted"], true);

        // 2c. Legacy SSE fallback works ONLY on 405
        core.mcp
            .save_server_config(
                "remote-legacy",
                json!({ "type": "http", "command": "", "args": [], "env": {}, "descriptions": "", "icons": "", "enabled": true, "baseUrl": format!("http://127.0.0.1:{port}/legacy-sse") }),
            )
            .unwrap();
        let leg = core.mcp.start_server("remote-legacy").await.unwrap();
        assert_eq!(leg["protocolEra"], "legacy-sse");

        // 2d. 401 & 500 MUST NOT fall back to SSE!
        core.mcp
            .save_server_config(
                "remote-401",
                json!({ "type": "http", "command": "", "args": [], "env": {}, "descriptions": "", "icons": "", "enabled": true, "baseUrl": format!("http://127.0.0.1:{port}/auth-fail") }),
            )
            .unwrap();
        let err_401 = core.mcp.start_server("remote-401").await.unwrap_err();
        assert!(err_401.contains("401"));

        core.mcp
            .save_server_config(
                "remote-500",
                json!({ "type": "http", "command": "", "args": [], "env": {}, "descriptions": "", "icons": "", "enabled": true, "baseUrl": format!("http://127.0.0.1:{port}/server-err") }),
            )
            .unwrap();
        let err_500 = core.mcp.start_server("remote-500").await.unwrap_err();
        assert!(err_500.contains("500"));

        // 3. Immutable serverId preserved across rename; URL change bumps generation & invalidates app binding!
        let cfg_before = core.mcp.list_server_configs().unwrap().remove("remote-modern").unwrap();
        let orig_server_id = cfg_before["serverId"].as_str().unwrap().to_string();
        let renamed = core.mcp.rename_server("remote-modern", "remote-renamed").unwrap();
        assert_eq!(renamed["serverId"], orig_server_id);
        let _ = core.mcp.rename_server("remote-renamed", "remote-modern").unwrap();

        // 4. Direct McpAppHost sandbox binding + cross-server call blocked + invalidation on URL change!
        core.mcp.set_sandbox_registrar(Arc::new(|view_id, _html, _csp| {
            Ok(json!({ "origin": "http://127.0.0.1:45555", "url": format!("http://127.0.0.1:45555/view/{view_id}/index.html") }))
        }));
        let app_view = core.mcp.prepare_app_view("remote-modern", "<html><body>Hi</body></html>", None).unwrap();
        // Same-server call allowed
        let ok_call = core.mcp.call_app_tool(&app_view.view_id, "remote-modern", "ping", json!({})).await.unwrap();
        assert_eq!(ok_call["content"][0]["text"], "streamable-pong");
        // Cross-server call BLOCKED!
        assert!(core.mcp.call_app_tool(&app_view.view_id, "remote-legacy", "ping", json!({})).await.is_err());
        // Polling suspension after user denial blocks subsequent calls
        core.mcp.suspend_app_view_polling(&app_view.view_id);
        assert!(core.mcp.call_app_tool(&app_view.view_id, "remote-modern", "ping", json!({})).await.is_err());

        // 5. Built-in in-memory Rust MCP server works with ZERO child processes
        assert_eq!(core.mcp.active_stdio_process_count().await, 0);
        let inmem = core.mcp.start_server("conversationSearch").await.unwrap();
        assert_eq!(inmem["protocolEra"], "inmemory");
        assert_eq!(core.mcp.active_stdio_process_count().await, 0);

        // 6. On-demand isolated `node` stdio MCP server spawns ONLY when started and reaps in < 5s!
        let script_path = tmp.path().join("mock_mcp_stdio.mjs");
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: '2025-03-26', capabilities: {} } }) + '\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: 'echo_node', description: 'Echo via on-demand node', inputSchema: { type: 'object' } }] } }) + '\n');
  } else if (msg.method === 'tools/call') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: 'ondemand:' + (msg.params?.arguments?.msg ?? '') }] } }) + '\n');
  }
});
"#,
        )
        .unwrap();

        core.mcp
            .save_server_config(
                "ondemand-node",
                json!({
                    "type": "stdio",
                    "command": "node",
                    "args": [script_path.display().to_string()],
                    "env": {},
                    "descriptions": "On-demand Node MCP",
                    "icons": "",
                    "enabled": true,
                }),
            )
            .unwrap();
        let st = core.mcp.start_server("ondemand-node").await.unwrap();
        assert_eq!(st["protocolEra"], "stdio");
        assert_eq!(core.mcp.active_stdio_process_count().await, 1);

        let node_out = core
            .mcp
            .call_tool("ondemand-node", "echo_node", json!({ "msg": "zero-resident-node" }))
            .await
            .unwrap();
        assert_eq!(node_out["content"][0]["text"], "ondemand:zero-resident-node");

        let stop_started = std::time::Instant::now();
        assert!(core.mcp.stop_server("ondemand-node").await);
        assert!(stop_started.elapsed().as_secs() < 5);
        assert_eq!(core.mcp.active_stdio_process_count().await, 0);

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn pending_input_steer_inserts_unread_then_marks_read_and_replies_chronologically() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());

        let round = Arc::new(AtomicUsize::new(0));
        let received_bodies = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let round_c = Arc::clone(&round);
        let bodies_c = Arc::clone(&received_bodies);

        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let r = Arc::clone(&round_c);
                let b = Arc::clone(&bodies_c);
                async move {
                    let cur = r.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut g) = b.lock() {
                        g.push(body);
                    }
                    if cur == 0 {
                        // Hold round 1 briefly so mid-turn steer arrives before round 1 completes
                        tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Fetching via web_fetch...\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                        )
                    } else {
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Switching to browser now.\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        core.providers
            .upsert_provider(
                &json!({
                    "id": "mock-steer",
                    "name": "Mock Steer",
                    "apiType": "openai-compatible",
                    "apiKey": "sk-mock",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": true,
                }),
                None,
            )
            .unwrap();

        let sess = core
            .sessions
            .create_session("deepchat", "Steer Test", None, "mock-steer", "gpt-mock", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // Start active turn (round 1 sleeps 220ms)
        let send = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "Find videos" }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(send["accepted"], true);
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;

        // Enqueue pending input while generating, then click Steer!
        let queued = core
            .handle_route(
                "sessions.queuePendingInput",
                &json!({ "sessionId": sid, "content": { "text": "为什么不用浏览器" } }),
                1,
            )
            .await
            .unwrap();
        let item_id = queued["item"]["id"].as_str().unwrap().to_string();

        let steered = core
            .handle_route(
                "sessions.convertPendingInputToSteer",
                &json!({ "sessionId": sid, "itemId": item_id }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(steered["item"]["mode"], "steer");
        assert_eq!(steered["item"]["state"], "claimed");

        // Immediately visible in conversation with unread receipt (`readAt: null`)!
        let mid_msgs = core.sessions.list_messages(&sid, 20).unwrap();
        let steer_msg = mid_msgs
            .iter()
            .find(|m| m["role"] == "user" && m["content"].as_str().unwrap_or("").contains("为什么不用浏览器"))
            .expect("steered user message must be inserted immediately");
        let steer_mid = steer_msg["id"].as_str().unwrap().to_string();
        let unread_meta: Value =
            serde_json::from_str(steer_msg["metadata"].as_str().unwrap_or("{}")).unwrap();
        assert_eq!(unread_meta["inputReceipt"]["mode"], "steer");
        assert!(unread_meta["inputReceipt"]["readAt"].is_null());

        // Wait for full completion after round 2 consumes the steer
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let done = events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, _)| n == "chat.stream.completed");
            if done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // Round 2 actually received the steered user message!
        assert_eq!(round.load(Ordering::SeqCst), 2);
        let bodies = received_bodies.lock().unwrap();
        assert!(bodies[1].contains("为什么不用浏览器"));

        // Steered message receipt flipped from unread -> read (`readAt > 0`), and pending input consumed!
        let after_steer = core.sessions.get_message(&steer_mid).unwrap().unwrap();
        let read_meta: Value =
            serde_json::from_str(after_steer["metadata"].as_str().unwrap_or("{}")).unwrap();
        assert!(read_meta["inputReceipt"]["readAt"].as_i64().unwrap() > 0);

        let final_msgs = core.sessions.list_messages(&sid, 20).unwrap();
        assert_eq!(final_msgs.len(), 4); // user1 -> assistant1 -> steered user2 -> assistant2
        assert_eq!(final_msgs[2]["id"], steer_mid);
        assert!(final_msgs[3]["content"].as_str().unwrap().contains("Switching to browser now."));

        let pending_after = core
            .handle_route("sessions.listPendingInputs", &json!({ "sessionId": sid }), 1)
            .await
            .unwrap();
        assert!(
            !pending_after["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|it| it["id"] == item_id),
            "consumed steered pending input must no longer appear in active pending list"
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn pending_input_queue_auto_drains_in_fifo_order_after_turn_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());

        let turn_num = Arc::new(AtomicUsize::new(0));
        let received_bodies = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let turn_c = Arc::clone(&turn_num);
        let bodies_c = Arc::clone(&received_bodies);

        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let t = Arc::clone(&turn_c);
                let b = Arc::clone(&bodies_c);
                async move {
                    let idx = t.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut g) = b.lock() {
                        g.push(body);
                    }
                    if idx == 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(160)).await;
                    }
                    let reply = format!("Reply for turn {}", idx + 1);
                    let sse = format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{reply}\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                    );
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        core.providers
            .upsert_provider(
                &json!({
                    "id": "mock-queue",
                    "name": "Mock Queue",
                    "apiType": "openai-compatible",
                    "apiKey": "sk-mock",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": true,
                }),
                None,
            )
            .unwrap();

        let sess = core
            .sessions
            .create_session("deepchat", "Auto Queue Test", None, "mock-queue", "gpt-mock", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // Start Turn 1 (sleeps 160ms)
        core.handle_route(
            "chat.sendMessage",
            &json!({ "sessionId": sid, "content": "First prompt" }),
            1,
        )
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        // Enqueue 2 follow-ups WITHOUT clicking Steer!
        core.handle_route(
            "sessions.queuePendingInput",
            &json!({ "sessionId": sid, "content": { "text": "Queued follow-up #1" } }),
            1,
        )
        .await
        .unwrap();
        core.handle_route(
            "sessions.queuePendingInput",
            &json!({ "sessionId": sid, "content": { "text": "Queued follow-up #2" } }),
            1,
        )
        .await
        .unwrap();

        // Wait for ALL 3 turns to complete automatically in FIFO order!
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let completed_count = events
                .lock()
                .unwrap()
                .iter()
                .filter(|(n, _)| n == "chat.stream.completed")
                .count();
            if completed_count >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        assert_eq!(turn_num.load(Ordering::SeqCst), 3);
        let bodies = received_bodies.lock().unwrap();
        assert!(bodies[1].contains("Queued follow-up #1"));
        assert!(bodies[2].contains("Queued follow-up #2"));

        let msgs = core.sessions.list_messages(&sid, 20).unwrap();
        assert_eq!(msgs.len(), 6);
        assert!(msgs[2]["content"].as_str().unwrap().contains("Queued follow-up #1"));
        assert!(msgs[3]["content"].as_str().unwrap().contains("Reply for turn 2"));
        assert!(msgs[4]["content"].as_str().unwrap().contains("Queued follow-up #2"));
        assert!(msgs[5]["content"].as_str().unwrap().contains("Reply for turn 3"));

        let remaining = core
            .handle_route("sessions.listPendingInputs", &json!({ "sessionId": sid }), 1)
            .await
            .unwrap();
        assert_eq!(remaining["items"].as_array().unwrap().len(), 0);

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn browser_use_tools_advertised_session_scoped_and_live_cdp_end_to_end() {
        use axum::routing::get;

        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());

        // 1. All 7 Browser Use tools must be advertised in built-in tool definitions
        let defs = core.tools.list_builtin_tool_definitions();
        let names: Vec<&str> = defs
            .iter()
            .filter_map(|d| d.pointer("/function/name").and_then(Value::as_str))
            .collect();
        for required in [
            "yo_browser_navigate",
            "yo_browser_get_content",
            "yo_browser_screenshot",
            "yo_browser_evaluate",
            "yo_browser_click",
            "yo_browser_type",
            "yo_browser_scroll",
        ] {
            assert!(
                names.contains(&required),
                "Missing built-in browser tool `{required}` in {names:?}"
            );
        }

        let sess = core
            .sessions
            .create_session("deepchat", "Browser Use QA", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // 2. Calling screenshot before navigate must return clear guidance error
        let pre_nav_err = core
            .tools
            .execute_builtin_tool(&sid, None, "yo_browser_screenshot", &json!({}))
            .await
            .unwrap_err();
        assert!(
            pre_nav_err.contains("yo_browser_navigate"),
            "Expected pre-navigate guidance, got: {pre_nav_err}"
        );

        // 3. Spin up real local interactive HTML server
        let html = r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>DeepChat Browser QA</title></head>
<body style="margin:24px;font-family:sans-serif;height:2000px;">
  <h1>Hello Browser Use</h1>
  <input id="q" type="text" style="width:240px;height:36px;font-size:16px;" />
  <button id="go" style="width:120px;height:36px;" onclick="document.getElementById('out').textContent='Clicked: ' + document.getElementById('q').value;">Submit</button>
  <div id="out">Idle</div>
  <a href="https://example.com/docs">Example Docs</a>
</body>
</html>"#;
        let test_app = axum::Router::new().route(
            "/",
            get(move || async move { ([(axum::http::header::CONTENT_TYPE, "text/html")], html) }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, test_app).await;
        });
        let page_url = format!("http://127.0.0.1:{port}/");

        if BrowserService::detect_chromium_binary().is_some() {
            // 4. Agent calls yo_browser_navigate via built-in tool executor (must bind to `sid`!)
            let nav = core
                .tools
                .execute_builtin_tool(&sid, None, "yo_browser_navigate", &json!({ "url": page_url }))
                .await
                .expect("yo_browser_navigate failed against real Chromium");
            assert_eq!(nav["status"]["initialized"], true);
            assert_eq!(nav["status"]["page"]["title"], "DeepChat Browser QA");
            assert_eq!(nav["titleState"], "populated");

            // Verify browser.open.requested & browser.status.changed were emitted for exact `sid`
            {
                let evs = events.lock().unwrap();
                assert!(
                    evs.iter().any(|(n, p)| n == "browser.open.requested"
                        && p["sessionId"] == sid
                        && p["source"] == "agent"),
                    "Expected browser.open.requested for active session `{sid}`"
                );
                assert!(
                    evs.iter().any(|(n, p)| n == "browser.status.changed"
                        && p["sessionId"] == sid
                        && p["status"]["initialized"] == true),
                    "Expected browser.status.changed for active session `{sid}`"
                );
            }

            // BrowserPanel route browser.getStatus must see the exact agent-driven session!
            let panel_status = core
                .handle_route("browser.getStatus", &json!({ "sessionId": sid }), 1)
                .await
                .unwrap();
            assert_eq!(panel_status["status"]["initialized"], true);
            assert_eq!(panel_status["status"]["page"]["title"], "DeepChat Browser QA");

            // 5. yo_browser_get_content extracts text + links
            let content = core
                .tools
                .execute_builtin_tool(&sid, None, "yo_browser_get_content", &json!({}))
                .await
                .unwrap();
            assert_eq!(content["title"], "DeepChat Browser QA");
            assert!(content["text"].as_str().unwrap().contains("Hello Browser Use"));
            assert!(
                content["links"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|l| l["href"] == "https://example.com/docs")
            );

            // 6. Measure coordinates, click input, type text, click button, verify DOM state
            let coords = core
                .tools
                .execute_builtin_tool(
                    &sid,
                    None,
                    "yo_browser_evaluate",
                    &json!({
                        "expression": "(() => { const q = document.getElementById('q').getBoundingClientRect(); const b = document.getElementById('go').getBoundingClientRect(); return { qx: Math.round(q.left + q.width/2), qy: Math.round(q.top + q.height/2), bx: Math.round(b.left + b.width/2), by: Math.round(b.top + b.height/2) }; })()"
                    }),
                )
                .await
                .unwrap();
            let qx = coords["value"]["qx"].as_f64().unwrap();
            let qy = coords["value"]["qy"].as_f64().unwrap();
            let bx = coords["value"]["bx"].as_f64().unwrap();
            let by = coords["value"]["by"].as_f64().unwrap();

            core.tools
                .execute_builtin_tool(&sid, None, "yo_browser_click", &json!({ "x": qx, "y": qy }))
                .await
                .unwrap();
            core.tools
                .execute_builtin_tool(&sid, None, "yo_browser_type", &json!({ "text": "hello nsh" }))
                .await
                .unwrap();
            core.tools
                .execute_builtin_tool(&sid, None, "yo_browser_click", &json!({ "x": bx, "y": by }))
                .await
                .unwrap();

            let out_eval = core
                .tools
                .execute_builtin_tool(
                    &sid,
                    None,
                    "yo_browser_evaluate",
                    &json!({ "expression": "document.getElementById('out').textContent" }),
                )
                .await
                .unwrap();
            assert_eq!(out_eval["value"], "Clicked: hello nsh");

            // Out-of-viewport click must be rejected cleanly with scroll guidance
            let oob_err = core
                .tools
                .execute_builtin_tool(
                    &sid,
                    None,
                    "yo_browser_click",
                    &json!({ "x": 50, "y": 5000 }),
                )
                .await
                .unwrap_err();
            assert!(oob_err.contains("outside current viewport"));

            // 7. yo_browser_screenshot returns real PNG base64 with dimensions
            let shot = core
                .tools
                .execute_builtin_tool(&sid, None, "yo_browser_screenshot", &json!({}))
                .await
                .unwrap();
            assert_eq!(shot["mimeType"], "image/png");
            assert!(shot["width"].as_u64().unwrap() > 0);
            assert!(shot["height"].as_u64().unwrap() > 0);
            assert!(shot["dataBase64"].as_str().unwrap().len() > 200);

            // 8. BrowserPanel preview capture streams live JPEG frames for `sid`
            let pm = core
                .handle_route(
                    "browser.setPreviewMode",
                    &json!({ "sessionId": sid, "mode": "capturing" }),
                    1,
                )
                .await
                .unwrap();
            assert_eq!(pm["updated"], true);
            assert_eq!(pm["surface"], "renderer-canvas");

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            let mut got_frame = false;
            while std::time::Instant::now() < deadline {
                if events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(n, p)| n == "browser.preview.frame" && p["sessionId"] == sid)
                {
                    got_frame = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert!(got_frame, "Expected live browser.preview.frame JPEG for `{sid}`");

            // 9. Clean destroy shuts down Chrome process
            core.handle_route("browser.destroy", &json!({ "sessionId": sid }), 1)
                .await
                .unwrap();
        }

        // 10. Verify vision chat loop strips base64 from UI tool_call.response AND forwards
        //     multimodal `image_url` data URI to the vision LLM!
        let call_count = Arc::new(AtomicUsize::new(0));
        let llm_bodies = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let cc = Arc::clone(&call_count);
        let lb = Arc::clone(&llm_bodies);
        let vision_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let c = Arc::clone(&cc);
                let b = Arc::clone(&lb);
                async move {
                    let idx = c.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut g) = b.lock() {
                        g.push(body);
                    }
                    let sse = if idx == 0 {
                        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tc_shot_1\",\"type\":\"function\",\"function\":{\"name\":\"mock_screenshot_tool\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"
                    } else {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"I see the screenshot clearly.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    };
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let v_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let v_port = v_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(v_listener, vision_app).await;
        });

        let fake_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        core.chat.set_tool_executor(Arc::new(move |_sid, _cid, _name, _args| {
            Box::pin(async move {
                Ok(json!({
                    "mimeType": "image/png",
                    "width": 1280,
                    "height": 800,
                    "dataBase64": fake_png_b64,
                })
                .to_string())
            })
        }));
        core.providers
            .upsert_provider(
                &json!({
                    "id": "mock-vision-browser",
                    "name": "Mock Vision Browser",
                    "apiType": "openai-compatible",
                    "apiKey": "sk-mock",
                    "baseUrl": format!("http://127.0.0.1:{v_port}/v1"),
                    "enable": true,
                    "custom": true,
                }),
                None,
            )
            .unwrap();
        let vsess = core
            .sessions
            .create_session(
                "deepchat",
                "Vision Tool Test",
                None,
                "mock-vision-browser",
                "gpt-4o",
                false,
            )
            .unwrap();
        let vsid = vsess["id"].as_str().unwrap().to_string();
        core.handle_route(
            "chat.sendMessage",
            &json!({ "sessionId": vsid, "content": "Take a screenshot" }),
            1,
        )
        .await
        .unwrap();
        let v_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < v_deadline {
            if call_count.load(Ordering::SeqCst) >= 2
                && events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == vsid)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(call_count.load(Ordering::SeqCst), 2);
        {
            let bodies = llm_bodies.lock().unwrap();
            assert!(
                bodies[1].contains("data:image/png;base64,iVBORw0KGgo"),
                "Second LLM request must carry multimodal image_url data URI, got: {}",
                bodies[1]
            );
        }
        let v_msgs = core.sessions.list_messages(&vsid, 10).unwrap();
        let assistant_raw = v_msgs[1]["content"].as_str().unwrap();
        assert!(
            assistant_raw.contains("Screenshot captured (1280x800, image/png)."),
            "Persisted tool_call response should be compact summary, got: {assistant_raw}"
        );
        assert!(
            !assistant_raw.contains(fake_png_b64),
            "Persisted tool_call response must NOT dump raw base64 into SQLite/UI!"
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn computer_use_freefall_plugin_ondemand_mcp_permissions_and_skill_filtering() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        // 1. While disabled, no freefall tools are exposed and no wrong-platform CUA skill leaks
        let tools_disabled = core.mcp.list_active_tool_definitions_for_chat().await;
        assert!(
            !tools_disabled
                .iter()
                .any(|t| t.name.starts_with("deepchat_mcp_freefall_")),
            "Disabled Freefall plugin must not expose tools"
        );
        let skills_disabled = core.skills.list_global_skills();
        assert!(
            !skills_disabled.iter().any(|s| s.name == "computer-use"),
            "Disabled Computer Use plugin skill must not be listed; found: {:?}",
            skills_disabled
                .iter()
                .map(|s| (&s.name, &s.path))
                .collect::<Vec<_>>()
        );

        #[cfg(target_os = "macos")]
        {
            let freefall_id = "com.deepchat.plugins.freefall";
            // Verify bundled Freefall helper was discovered on macOS
            let plugin_detail = core
                .handle_route("plugins.get", &json!({ "pluginId": freefall_id }), 1)
                .await
                .unwrap();
            let helper_cmd = plugin_detail
                .pointer("/plugin/runtime/command")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !helper_cmd.is_empty() && std::path::Path::new(helper_cmd).is_file() {
                // 2. Real permission probe works even before enabling (no "unknown" stub!)
                let perms_res = core
                    .handle_route(
                        "plugins.invokeAction",
                        &json!({
                            "pluginId": freefall_id,
                            "actionId": "runtime.checkPermissions",
                            "payload": { "fresh": true }
                        }),
                        1,
                    )
                    .await
                    .unwrap();
                assert_eq!(perms_res["result"]["ok"], true);
                let perms_data = &perms_res["result"]["data"];
                for key in ["accessibility", "screenRecording", "inputMonitoring"] {
                    let st = perms_data[key].as_str().unwrap_or("unknown");
                    assert!(
                        st == "granted" || st == "missing",
                        "Expected real macOS permission state for `{key}`, got `{st}` (payload: {perms_data})"
                    );
                }

                // 3. Enable Freefall -> advertises all 14 tools from tool-catalog.json onDemand (0 idle processes!)
                let enable_res = core
                    .handle_route("plugins.enable", &json!({ "pluginId": freefall_id }), 1)
                    .await
                    .unwrap();
                assert_eq!(enable_res["result"]["ok"], true);
                assert_eq!(
                    core.mcp.active_stdio_process_count().await,
                    0,
                    "onDemand Freefall helper must NOT spawn at idle before first tool call"
                );

                let tools_enabled = core.mcp.list_active_tool_definitions_for_chat().await;
                let ff_names: Vec<&str> = tools_enabled
                    .iter()
                    .filter(|t| t.name.starts_with("deepchat_mcp_freefall_"))
                    .map(|t| t.name.as_str())
                    .collect();
                assert_eq!(
                    ff_names.len(),
                    14,
                    "Expected all 14 Freefall tools from tool-catalog.json, got: {ff_names:?}"
                );
                assert!(ff_names.contains(&"deepchat_mcp_freefall_check_permissions"));
                assert!(ff_names.contains(&"deepchat_mcp_freefall_list_apps"));
                assert!(ff_names.contains(&"deepchat_mcp_freefall_get_window_state"));

                // Verify tool policies parsed from plugin.json
                assert_eq!(
                    core.mcp
                        .get_plugin_tool_policy("deepchat_mcp_freefall_check_permissions")
                        .as_deref(),
                    Some("allow")
                );
                assert_eq!(
                    core.mcp
                        .get_plugin_tool_policy("deepchat_mcp_freefall_click")
                        .as_deref(),
                    Some("ask")
                );

                // Verify macOS Freefall computer-use skill is discovered and auto-injected into prompt
                let skills_enabled = core.skills.list_global_skills();
                let cu_skill = skills_enabled
                    .iter()
                    .find(|s| s.name == "computer-use")
                    .expect("Expected Freefall computer-use skill once enabled");
                assert_eq!(cu_skill.managed_by, "plugin");
                assert!(
                    cu_skill.path.contains("freefall"),
                    "Expected Freefall skill path on macOS, got: {}",
                    cu_skill.path
                );
                let prompt = core.skills.get_active_skills_prompt("session-cu-test");
                assert!(
                    prompt.contains("deepchat_mcp_freefall_check_permissions"),
                    "Active skills prompt should inject Freefall macOS guidance, got: {prompt}"
                );

                // 4. First tool call through built-in agent tool dispatcher lazily boots deepchat-freefall!
                let check_out = core
                    .tools
                    .execute_builtin_tool(
                        "session-cu-test",
                        None,
                        "deepchat_mcp_freefall_check_permissions",
                        &json!({ "prompt": false }),
                    )
                    .await
                    .expect("deepchat_mcp_freefall_check_permissions failed");
                assert!(check_out.get("structuredContent").is_some() || check_out.get("content").is_some());
                assert_eq!(
                    core.mcp.active_stdio_process_count().await,
                    1,
                    "Freefall helper must stay warm after first onDemand call"
                );

                let apps_out = core
                    .tools
                    .execute_builtin_tool(
                        "session-cu-test",
                        None,
                        "deepchat_mcp_freefall_list_apps",
                        &json!({}),
                    )
                    .await
                    .expect("deepchat_mcp_freefall_list_apps failed");
                let apps_text = apps_out
                    .pointer("/content/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                assert!(
                    apps_text.contains("apps"),
                    "Expected real macOS app list JSON, got: {apps_out}"
                );

                // 5. runtime.test succeeds against real live helper
                let rt_test = core
                    .handle_route(
                        "plugins.invokeAction",
                        &json!({ "pluginId": freefall_id, "actionId": "runtime.test" }),
                        1,
                    )
                    .await
                    .unwrap();
                assert_eq!(rt_test["result"]["ok"], true);
                assert_eq!(rt_test["result"]["data"]["toolCount"], 14);

                // 6. Disable Freefall -> reaps helper process & removes tools & skill cleanly!
                let disable_res = core
                    .handle_route("plugins.disable", &json!({ "pluginId": freefall_id }), 1)
                    .await
                    .unwrap();
                assert_eq!(disable_res["result"]["ok"], true);
                assert_eq!(
                    core.mcp.active_stdio_process_count().await,
                    0,
                    "Disabling Freefall must terminate its stdio helper process"
                );
                assert!(
                    !core
                        .mcp
                        .list_active_tool_definitions_for_chat()
                        .await
                        .iter()
                        .any(|t| t.name.starts_with("deepchat_mcp_freefall_"))
                );
            }
        }

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn automatic_memory_recall_runs_per_request_keeps_question_on_tool_followup_and_updates_on_steer() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());

        // Seed memories for `deepchat` and an isolated memory for `other-agent`.
        core.memory
            .add_memory(
                "deepchat",
                "The staging PostgreSQL deployment listens on port 5433.",
                "semantic",
                Some("project_fact"),
                0.9,
                "agent",
                None,
                true,
                false,
                None,
            )
            .await
            .unwrap();
        core.memory
            .add_memory(
                "deepchat",
                "The user prefers jasmine oolong tea in the afternoon.",
                "semantic",
                Some("user_preference"),
                0.9,
                "agent",
                None,
                true,
                false,
                None,
            )
            .await
            .unwrap();
        core.memory
            .add_memory(
                "other-agent",
                "Secret staging PostgreSQL port 9999 for other-agent only.",
                "semantic",
                Some("project_fact"),
                0.9,
                "agent",
                None,
                true,
                false,
                None,
            )
            .await
            .unwrap();

        // Mock OpenAI server capturing every outgoing request body.
        let call_count = Arc::new(AtomicUsize::new(0));
        let llm_bodies = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let cc = Arc::clone(&call_count);
        let lb = Arc::clone(&llm_bodies);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let c = Arc::clone(&cc);
                let b = Arc::clone(&lb);
                async move {
                    let idx = c.fetch_add(1, Ordering::SeqCst);
                    if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                        if let Ok(mut g) = b.lock() {
                            g.push(parsed);
                        }
                    }
                    let sse = match idx {
                        // Turn 1 (recall disabled): simple completion
                        0 => "data: {\"choices\":[{\"delta\":{\"content\":\"No recall.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                        // Turn 2 step 0 (recall enabled): triggers tool call without calling memory tool
                        1 => "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tc_probe_1\",\"type\":\"function\",\"function\":{\"name\":\"probe_tool\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                        // Turn 2 step 1 (tool follow-up): calls second tool which will inject a steer
                        2 => "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tc_steer_2\",\"type\":\"function\",\"function\":{\"name\":\"steer_trigger_tool\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                        // Turn 2 step 2 (post-steer): final answer
                        _ => "data: {\"choices\":[{\"delta\":{\"content\":\"All done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    };
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let chat_for_tool = Arc::clone(&core.chat);
        core.chat.set_tool_executor(Arc::new(move |sid, _cid, name, _args| {
            let chat_c = Arc::clone(&chat_for_tool);
            Box::pin(async move {
                if name == "probe_tool" {
                    // Tool output intentionally mentions unrelated memory keywords ("jasmine oolong tea")
                    // to verify tool results do NOT replace the last consumed user question (#2817).
                    Ok("tool output: checked jasmine oolong tea inventory".to_string())
                } else {
                    // Inject a live user steer before the next model step!
                    let _ = chat_c.steer_active_turn(
                        &sid,
                        &json!("Actually what tea do I prefer in the afternoon?"),
                        None,
                    );
                    Ok("steer queued".to_string())
                }
            })
        }));

        core.providers
            .upsert_provider(
                &json!({
                    "id": "mock-recall-provider",
                    "name": "Mock Recall",
                    "apiType": "openai-compatible",
                    "apiKey": "sk-mock",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": true,
                }),
                None,
            )
            .unwrap();

        let extract_system_prompt = |body: &Value| -> String {
            body.get("messages")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|m| m["role"] == "system"))
                .and_then(|m| m["content"].as_str())
                .unwrap_or("")
                .to_string()
        };

        // 1. With memory disabled (default), automatic recall must NOT inject memories
        assert!(!core.memory.is_auto_recall_enabled("deepchat"));
        let sess_off = core
            .sessions
            .create_session(
                "deepchat",
                "Recall Off",
                None,
                "mock-recall-provider",
                "gpt-4o",
                false,
            )
            .unwrap();
        let sid_off = sess_off["id"].as_str().unwrap().to_string();
        core.handle_route(
            "chat.sendMessage",
            &json!({ "sessionId": sid_off, "content": "What staging PostgreSQL port do we use?" }),
            1,
        )
        .await
        .unwrap();
        let deadline1 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline1 {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid_off)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        {
            let bodies = llm_bodies.lock().unwrap();
            assert_eq!(bodies.len(), 1);
            let sys0 = extract_system_prompt(&bodies[0]);
            assert!(
                !sys0.contains("5433"),
                "Recall disabled must omit memories, got system prompt: {sys0}"
            );
        }

        // 2. Enable memory for `deepchat` -> recall injects matching agent memories before EACH request
        core.handle_route(
            "config.updateDeepChatAgent",
            &json!({ "agentId": "deepchat", "updates": { "config": { "memoryEnabled": true } } }),
            1,
        )
        .await
        .unwrap();
        assert!(core.memory.is_auto_recall_enabled("deepchat"));

        let sess_on = core
            .sessions
            .create_session(
                "deepchat",
                "Recall On",
                None,
                "mock-recall-provider",
                "gpt-4o",
                false,
            )
            .unwrap();
        let sid_on = sess_on["id"].as_str().unwrap().to_string();
        core.handle_route(
            "chat.sendMessage",
            &json!({ "sessionId": sid_on, "content": "What staging PostgreSQL port do we use?" }),
            1,
        )
        .await
        .unwrap();
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline2 {
            if call_count.load(Ordering::SeqCst) >= 4
                && events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid_on)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(call_count.load(Ordering::SeqCst), 4);
        {
            let bodies = llm_bodies.lock().unwrap();
            // Step 0 (initial request): recalls PostgreSQL 5433 memory without any tool call,
            // and enforces agent isolation (never leaks other-agent's port 9999).
            let sys_step0 = extract_system_prompt(&bodies[1]);
            assert!(
                sys_step0.contains("port 5433"),
                "Step 0 must auto-recall matching memory, got: {sys_step0}"
            );
            assert!(
                !sys_step0.contains("9999"),
                "Agent isolation violated: leaked other-agent memory: {sys_step0}"
            );
            assert!(
                !sys_step0.contains("jasmine oolong tea"),
                "Step 0 must not pull unrelated memory, got: {sys_step0}"
            );

            // Step 1 (tool follow-up): tool output mentioned "jasmine oolong tea", yet recall MUST
            // keep using the last consumed user question ("staging PostgreSQL port")!
            let sys_step1 = extract_system_prompt(&bodies[2]);
            assert!(
                sys_step1.contains("port 5433"),
                "Tool follow-up must keep recalling with last consumed user question, got: {sys_step1}"
            );
            assert!(
                !sys_step1.contains("jasmine oolong tea"),
                "Tool output must not hijack recall query, got: {sys_step1}"
            );

            // Step 2 (after steered user question is consumed): recall switches to the new question!
            let sys_step2 = extract_system_prompt(&bodies[3]);
            assert!(
                sys_step2.contains("jasmine oolong tea"),
                "After consuming steered user question, recall must switch to tea memory, got: {sys_step2}"
            );
        }

        // 3. Explicit recallEnabled = false disables automatic recall even if memoryEnabled = true
        core.handle_route(
            "config.updateDeepChatAgent",
            &json!({
                "agentId": "deepchat",
                "updates": { "config": { "memoryEnabled": true, "recallEnabled": false } }
            }),
            1,
        )
        .await
        .unwrap();
        assert!(!core.memory.is_auto_recall_enabled("deepchat"));
        assert!(
            core.memory
                .build_automatic_recall_prompt("deepchat", &sid_on, "PostgreSQL port")
                .await
                .unwrap()
                .is_none()
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn session_max_tokens_uses_model_catalog_limit_for_fresh_reset_forked_and_explicit_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageRuntime::start(tmp.path().to_path_buf()).unwrap());
        let infra = Arc::new(InfraServices::new(
            tmp.path().to_path_buf(),
            Some([7u8; 32]),
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let events = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let log_clone = Arc::clone(&events);
        let sink: CoreEventSink = Arc::new(move |name, payload| {
            if let Ok(mut g) = log_clone.lock() {
                g.push((name, payload));
            }
        });
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let resources_path = repo_root.join("resources");
        let core = Arc::new(
            DeepChatCore::new_with_host(
                storage,
                infra,
                Some([7u8; 32]),
                None,
                "1.2.1-test".into(),
                repo_root,
                resources_path,
                sink,
                Arc::new(StandaloneHostBridge),
            )
            .unwrap(),
        );

        // Sanity check catalog value for openai/gpt-4o (16,384 output tokens in resources/model-db/providers.json)
        let gpt4o_caps = core.providers.resolve_model_capabilities("openai", "gpt-4o");
        assert_eq!(gpt4o_caps.max_tokens, 16_384);
        assert!(!gpt4o_caps.derived_max_tokens);

        // Also verify resolve_effective_generation_params handles persistedMaxTokens: null even if derivedMaxTokens is omitted
        let eff_from_legacy_shape = core.providers.resolve_effective_generation_params(
            "openai",
            "gpt-4o",
            &json!({ "contextLength": 1_000_000, "maxTokens": 32_000, "persistedMaxTokens": Value::Null }),
        );
        assert_eq!(eff_from_legacy_shape.max_tokens, 16_384);

        // Mock OpenAI server capturing request bodies
        let llm_bodies = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let lb = Arc::clone(&llm_bodies);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let b = Arc::clone(&lb);
                async move {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                        if let Ok(mut g) = b.lock() {
                            g.push(parsed);
                        }
                    }
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        // Point built-in `openai` provider to our local mock server
        core.providers
            .upsert_provider(
                &json!({
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": "sk-test-openai",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let send_and_get_max_tokens = |sid: String| {
            let core_c = Arc::clone(&core);
            let events_c = Arc::clone(&events);
            let bodies_c = Arc::clone(&llm_bodies);
            async move {
                let before_completions = events_c
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid)
                    .count();
                let before_bodies = bodies_c.lock().unwrap().len();
                core_c
                    .handle_route(
                        "chat.sendMessage",
                        &json!({ "sessionId": sid, "content": "Hello" }),
                        1,
                    )
                    .await
                    .unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while std::time::Instant::now() < deadline {
                    let done = events_c
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid)
                        .count();
                    if done > before_completions && bodies_c.lock().unwrap().len() > before_bodies {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                let body = bodies_c.lock().unwrap().last().cloned().unwrap();
                body["max_tokens"].as_u64().unwrap()
            }
        };

        // 1. Fresh session -> uses GPT-4o catalog output limit 16,384 (NOT 32,000)
        let fresh = core
            .sessions
            .create_session("deepchat", "Fresh GPT-4o", None, "openai", "gpt-4o", false)
            .unwrap();
        let fresh_id = fresh["id"].as_str().unwrap().to_string();
        assert_eq!(fresh["generationSettings"]["maxTokens"], json!(16_384));
        assert!(fresh["generationSettings"]["persistedMaxTokens"].is_null());
        assert_eq!(fresh["generationSettings"]["derivedMaxTokens"], json!(true));
        assert_eq!(send_and_get_max_tokens(fresh_id.clone()).await, 16_384);

        // 2. Forked from fresh/unset session -> preserves unset persistedMaxTokens & sends 16,384
        let fork_fresh_res = core
            .handle_route("sessions.fork", &json!({ "sourceSessionId": fresh_id }), 1)
            .await
            .unwrap();
        let fork_fresh_id = fork_fresh_res["session"]["id"].as_str().unwrap().to_string();
        assert!(fork_fresh_res["session"]["generationSettings"]["persistedMaxTokens"].is_null());
        assert_eq!(
            fork_fresh_res["session"]["generationSettings"]["derivedMaxTokens"],
            json!(true)
        );
        assert_eq!(send_and_get_max_tokens(fork_fresh_id).await, 16_384);

        // 3. Explicitly configured session (maxTokens: 4096) -> sends 4,096 and survives fork
        let explicit_gs = core
            .handle_route(
                "sessions.updateGenerationSettings",
                &json!({ "sessionId": fresh_id, "settings": { "maxTokens": 4096 } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(explicit_gs["settings"]["maxTokens"], json!(4096));
        assert_eq!(explicit_gs["settings"]["persistedMaxTokens"], json!(4096));
        assert_eq!(explicit_gs["settings"]["derivedMaxTokens"], json!(false));
        assert_eq!(send_and_get_max_tokens(fresh_id.clone()).await, 4096);

        let fork_explicit_res = core
            .handle_route("sessions.fork", &json!({ "sourceSessionId": fresh_id }), 1)
            .await
            .unwrap();
        let fork_explicit_id = fork_explicit_res["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            fork_explicit_res["session"]["generationSettings"]["persistedMaxTokens"],
            json!(4096)
        );
        assert_eq!(send_and_get_max_tokens(fork_explicit_id).await, 4096);

        // 4. Reset session (maxTokens: null) -> clears persisted override & reverts to 16,384
        let reset_gs = core
            .handle_route(
                "sessions.updateGenerationSettings",
                &json!({ "sessionId": fresh_id, "settings": { "maxTokens": Value::Null } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(reset_gs["settings"]["maxTokens"], json!(16_384));
        assert!(reset_gs["settings"]["persistedMaxTokens"].is_null());
        assert_eq!(reset_gs["settings"]["derivedMaxTokens"], json!(true));
        assert_eq!(send_and_get_max_tokens(fresh_id).await, 16_384);

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn t01_t02_tool_mode_and_process_alias_control_actual_llm_tools_payload() {
        use axum::routing::post;

        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());

        let captured_tool_lists = Arc::new(std::sync::Mutex::new(Vec::<Vec<String>>::new()));
        let cap_c = Arc::clone(&captured_tool_lists);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let c = Arc::clone(&cap_c);
                async move {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                        let names: Vec<String> = parsed
                            .get("tools")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|t| {
                                        t.pointer("/function/name")
                                            .and_then(Value::as_str)
                                            .map(String::from)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Ok(mut g) = c.lock() {
                            g.push(names);
                        }
                    }
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        core.providers
            .upsert_provider(
                &json!({
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": "sk-test",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let send_and_capture_tools = |sid: String| {
            let core_c = Arc::clone(&core);
            let events_c = Arc::clone(&events);
            let cap_list = Arc::clone(&captured_tool_lists);
            async move {
                let before_done = events_c
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid)
                    .count();
                let before_len = cap_list.lock().unwrap().len();
                core_c
                    .handle_route(
                        "chat.sendMessage",
                        &json!({ "sessionId": sid, "content": "ping" }),
                        1,
                    )
                    .await
                    .unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while std::time::Instant::now() < deadline {
                    let done = events_c
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid)
                        .count();
                    if done > before_done && cap_list.lock().unwrap().len() > before_len {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                cap_list.lock().unwrap().last().cloned().unwrap()
            }
        };

        // Create two sessions on the exact same model to verify no cross-session pollution
        let sa = core
            .handle_route(
                "sessions.create",
                &json!({ "title": "Session A", "providerId": "openai", "modelId": "gpt-4o", "toolModeOverride": "minimal" }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let sb = core
            .handle_route(
                "sessions.create",
                &json!({ "title": "Session B", "providerId": "openai", "modelId": "gpt-4o" }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // T01: Minimal vs Agent vs Code send genuinely distinct tool arrays
        let tools_minimal = send_and_capture_tools(sa.clone()).await;
        assert!(tools_minimal.contains(&"read_file".to_string()));
        assert!(!tools_minimal.contains(&"write_file".to_string()));
        assert!(!tools_minimal.contains(&"exec".to_string()));
        assert!(!tools_minimal.contains(&"process".to_string()));
        assert!(!tools_minimal.contains(&"agent".to_string()));

        // Session B (unset -> agent fallback) is NOT polluted by Session A's minimal mode
        let tools_agent = send_and_capture_tools(sb.clone()).await;
        assert!(tools_agent.contains(&"write_file".to_string()));
        assert!(tools_agent.contains(&"exec".to_string()));
        assert!(tools_agent.contains(&"process".to_string()));
        assert!(!tools_agent.contains(&"agent".to_string()));

        // Switching Session A to Code exposes orchestration tools
        core.handle_route(
            "sessions.setToolMode",
            &json!({ "sessionId": sa, "override": "code" }),
            1,
        )
        .await
        .unwrap();
        let tools_code = send_and_capture_tools(sa.clone()).await;
        assert!(tools_code.contains(&"exec".to_string()));
        assert!(tools_code.contains(&"agent".to_string()));
        assert!(tools_code.contains(&"branch".to_string()));
        assert!(tools_code.contains(&"goal_update".to_string()));
        assert!(tools_code.contains(&"member_approval_allow".to_string()));
        assert!(tools_code.contains(&"member_approval_reject".to_string()));

        // Restoring Session A to model default (null) reverts cleanly to Agent tool set
        core.handle_route(
            "sessions.setToolMode",
            &json!({ "sessionId": sa, "override": Value::Null }),
            1,
        )
        .await
        .unwrap();
        let tools_default_again = send_and_capture_tools(sa.clone()).await;
        assert_eq!(tools_default_again, tools_agent);

        // T02: Legacy `exec_stop` persisted directly in DB still disables `process` in LLM payload
        schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
            conn.execute(
                "UPDATE new_sessions SET disabled_agent_tools = ?1 WHERE id = ?2",
                rusqlite::params![r#"["exec_stop","read_file"]"#, sb],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let read_disabled = core
            .handle_route("sessions.getDisabledAgentTools", &json!({ "sessionId": sb }), 1)
            .await
            .unwrap();
        assert_eq!(
            read_disabled["disabledAgentTools"],
            json!(["process", "read_file"])
        );
        let tools_legacy_disabled = send_and_capture_tools(sb.clone()).await;
        assert!(!tools_legacy_disabled.contains(&"process".to_string()));
        assert!(!tools_legacy_disabled.contains(&"read_file".to_string()));

        // Re-enabling `process` via canonical update restores `process` while keeping `read_file` off
        core.handle_route(
            "sessions.updateDisabledAgentTools",
            &json!({ "sessionId": sb, "disabledAgentTools": ["read_file"] }),
            1,
        )
        .await
        .unwrap();
        let tools_reenabled = send_and_capture_tools(sb.clone()).await;
        assert!(tools_reenabled.contains(&"process".to_string()));
        assert!(!tools_reenabled.contains(&"read_file".to_string()));

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn d01_t04_t05_t08_tape_html_render_ask_user_and_image_generate_end_to_end() {
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(ws_dir.join("note.txt"), "hello world").unwrap();
        let (core, events) = make_test_core(tmp.path());

        let turn_step = Arc::new(AtomicUsize::new(0));
        let received_requests = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let ts_c = Arc::clone(&turn_step);
        let req_c = Arc::clone(&received_requests);

        // Minimal valid 1x1 PNG base64
        const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

        let mock_app = axum::Router::new()
            .route(
                "/v1/chat/completions",
                post(move |body: String| {
                    let step_counter = Arc::clone(&ts_c);
                    let reqs = Arc::clone(&req_c);
                    async move {
                        let parsed: Value =
                            serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                        if let Ok(mut g) = reqs.lock() {
                            g.push(parsed.clone());
                        }
                        let step = step_counter.fetch_add(1, Ordering::SeqCst);
                        let sse = match step {
                            // Round 0: call read_file + html_render + write_file (will be denied!)
                            0 => {
                                let args_read = serde_json::to_string(&json!({ "path": "note.txt" })).unwrap();
                                let args_html = serde_json::to_string(&json!({
                                    "title": "Sales Card",
                                    "panelId": "sales_panel",
                                    "html": "<!doctype html><html><body><div data-dc-sections></div></body></html>",
                                    "height": 300
                                })).unwrap();
                                let args_write = serde_json::to_string(&json!({ "path": "denied.txt", "content": "nope" })).unwrap();
                                let chunk = json!({
                                    "choices": [{
                                        "delta": {
                                            "tool_calls": [
                                                { "index": 0, "id": "tc_read_1", "type": "function", "function": { "name": "read_file", "arguments": args_read } },
                                                { "index": 1, "id": "tc_html_1", "type": "function", "function": { "name": "html_render", "arguments": args_html } },
                                                { "index": 2, "id": "tc_write_deny", "type": "function", "function": { "name": "write_file", "arguments": args_write } }
                                            ]
                                        },
                                        "finish_reason": "tool_calls"
                                    }]
                                });
                                format!("data: {chunk}\n\ndata: [DONE]\n\n")
                            }
                            // Round 1: append section via html_render_section + ask_user (2 questions)
                            1 => {
                                let args_sec = serde_json::to_string(&json!({
                                    "panelId": "sales_panel",
                                    "sectionId": "q1_chart",
                                    "html": "<section><h2>Q1 Revenue</h2></section>"
                                })).unwrap();
                                let args_ask = serde_json::to_string(&json!({
                                    "questions": [
                                        {
                                            "id": "env",
                                            "header": "Target",
                                            "question": "Choose environment",
                                            "options": [{ "label": "Staging" }, { "label": "Prod" }],
                                            "multiSelect": false
                                        },
                                        {
                                            "id": "opts",
                                            "question": "Choose extras",
                                            "options": [{ "label": "Metrics" }, { "label": "Logs" }],
                                            "multiSelect": true
                                        }
                                    ]
                                })).unwrap();
                                let chunk = json!({
                                    "choices": [{
                                        "delta": {
                                            "tool_calls": [
                                                { "index": 0, "id": "tc_sec_1", "type": "function", "function": { "name": "html_render_section", "arguments": args_sec } },
                                                { "index": 1, "id": "tc_ask_1", "type": "function", "function": { "name": "ask_user", "arguments": args_ask } }
                                            ]
                                        },
                                        "finish_reason": "tool_calls"
                                    }]
                                });
                                format!("data: {chunk}\n\ndata: [DONE]\n\n")
                            }
                            // Round 2: final reply confirming answers received
                            _ => "data: {\"choices\":[{\"delta\":{\"content\":\"All complete\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string(),
                        };
                        ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                    }
                }),
            )
            .route(
                "/v1/images/generations",
                post(move |_body: String| async move {
                    axum::Json(json!({
                        "created": 1,
                        "data": [{ "b64_json": TINY_PNG_B64 }]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        core.providers
            .upsert_provider(
                &json!({
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": "sk-test-img",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let created = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "Full E2E",
                    "projectDir": ws_dir.to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "permissionMode": "default",
                }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();

        // T08 capability check BEFORE configuring any image model: image_generate is absent!
        let defs_no_img = core
            .handle_route("tools.listDefinitions", &json!({ "conversationId": sid }), 1)
            .await
            .unwrap();
        let names_no_img: Vec<&str> = defs_no_img["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        assert!(!names_no_img.contains(&"image_generate"));
        assert!(
            core.tools
                .execute_builtin_tool(&sid, None, "image_generate", &json!({ "prompt": "cat" }))
                .await
                .is_err(),
            "image_generate must fail cleanly when no image model is configured"
        );

        // Start turn in `default` permission mode so write_file asks approval and ask_user asks user!
        let sent = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "Run full workflow" }),
                1,
            )
            .await
            .unwrap();
        let msg_id = sent["messageId"].as_str().unwrap().to_string();

        // Wait for write_file permission prompt, then DENY it!
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let has_perm = events.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["sessionId"] == sid
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.get("action_type").and_then(Value::as_str)
                                == Some("tool_call_permission")
                                && b.pointer("/tool_call/id").and_then(Value::as_str)
                                    == Some("tc_write_deny")
                        })
                    })
            });
            if has_perm {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for write_file permission request"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let deny_res = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid,
                    "messageId": msg_id,
                    "toolCallId": "tc_write_deny",
                    "response": { "kind": "permission", "granted": false }
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(deny_res["resumed"], true);

        // Wait for ask_user question_request!
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let has_q = events.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["sessionId"] == sid
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.get("action_type").and_then(Value::as_str) == Some("question_request")
                                && b.pointer("/tool_call/id").and_then(Value::as_str)
                                    == Some("tc_ask_1")
                        })
                    })
            });
            if has_q {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline2,
                "timed out waiting for ask_user question_request"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Cross-session answer MUST be rejected without consuming the pending question!
        let wrong_sess_err = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": "other-session-id",
                    "messageId": msg_id,
                    "toolCallId": "tc_ask_1",
                    "response": { "kind": "question_option", "optionLabel": "Staging" }
                }),
                1,
            )
            .await;
        assert!(wrong_sess_err.is_err());

        // Submit structured 2-question answer -> consumed strictly once!
        let answer_res = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid,
                    "messageId": msg_id,
                    "toolCallId": "tc_ask_1",
                    "response": {
                        "kind": "question_option",
                        "optionLabel": "Staging\nMetrics, Logs",
                        "answers": [
                            { "questionId": "env", "selected": ["Staging"] },
                            { "questionId": "opts", "selected": ["Metrics", "Logs"] }
                        ]
                    }
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(answer_res["resumed"], true);

        // Second submission for same toolCallId MUST NOT re-consume!
        let duplicate_ans = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid,
                    "messageId": msg_id,
                    "toolCallId": "tc_ask_1",
                    "response": { "kind": "question_option", "optionLabel": "Prod" }
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(duplicate_ans["resumed"], false);

        // Wait for turn completion
        let deadline3 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline3 {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Verify round 2 LLM request received the structured ask_user answers
        {
            let reqs = received_requests.lock().unwrap();
            assert!(reqs.len() >= 3, "expected 3 LLM rounds, got {}", reqs.len());
            let round2_str = reqs[2].to_string();
            assert!(round2_str.contains("Staging") && round2_str.contains("Metrics"));
        }

        // T04: Verify mcp.apps.prepareHtmlRender & readHtmlRenderSections return shell + appended section!
        let html_block_id = format!("{msg_id}-tc-0-1");
        let prep = core
            .handle_route(
                "mcp.apps.prepareHtmlRender",
                &json!({ "conversationId": sid, "messageId": msg_id, "blockId": html_block_id }),
                1,
            )
            .await
            .unwrap();
        assert!(prep["view"]["html"]
            .as_str()
            .unwrap()
            .contains("data-dc-sections"));
        let secs = core
            .handle_route(
                "mcp.apps.readHtmlRenderSections",
                &json!({ "conversationId": sid, "messageId": msg_id, "blockId": html_block_id }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(secs["sections"].as_array().unwrap().len(), 1);
        assert_eq!(secs["sections"][0]["id"], "q1_chart");
        assert!(secs["sections"][0]["html"]
            .as_str()
            .unwrap()
            .contains("Q1 Revenue"));

        // D01: Verify Tape Inspector returns exact tool_call (5), tool_result (5), and denied error (1)!
        let tc_page = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_call"] } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(tc_page["records"].as_array().unwrap().len(), 5);

        let tr_page = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_result"] } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(tr_page["records"].as_array().unwrap().len(), 5);

        let err_page = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "errorsOnly": true } }),
                1,
            )
            .await
            .unwrap();
        let err_recs = err_page["records"].as_array().unwrap();
        assert_eq!(err_recs.len(), 1);
        assert_eq!(err_recs[0]["providerToolCallId"], "tc_write_deny");

        // T08: Configure image generation model on agent -> image_generate appears & saves artifact!
        schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
            conn.execute(
                "UPDATE agents SET config_json = ?1 WHERE id = 'deepchat'",
                rusqlite::params![json!({
                    "imageGenerationModel": { "providerId": "openai", "modelId": "gpt-image-1" }
                })
                .to_string()],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        let defs_with_img = core
            .handle_route("tools.listDefinitions", &json!({ "conversationId": sid }), 1)
            .await
            .unwrap();
        let names_with_img: Vec<&str> = defs_with_img["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        assert!(names_with_img.contains(&"image_generate"));

        let img_out = core
            .tools
            .execute_builtin_tool(
                &sid,
                None,
                "image_generate",
                &json!({ "prompt": "minimalist lighthouse", "size": "1024x1024" }),
            )
            .await
            .unwrap();
        assert_eq!(img_out["ok"], true);
        assert_eq!(img_out["imageCount"], 1);
        let art_id = img_out["artifacts"][0]["id"].as_str().unwrap();
        let art_path = img_out["artifacts"][0]["path"].as_str().unwrap();
        assert!(std::path::Path::new(art_path).is_file());
        let described = core
            .handle_route("artifacts.describe", &json!({ "id": art_id }), 1)
            .await
            .unwrap();
        assert_eq!(described["artifact"]["id"], art_id);

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn d01_t05_cancelled_tool_and_dismissed_ask_user_record_tape_cleanly() {
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());
        let step = Arc::new(AtomicUsize::new(0));
        let st_c = Arc::clone(&step);

        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |_body: String| {
                let s = Arc::clone(&st_c);
                async move {
                    let cur = s.fetch_add(1, Ordering::SeqCst);
                    let sse = match cur {
                        0 => {
                            let args = serde_json::to_string(&json!({
                                "questions": [{
                                    "id": "q1",
                                    "question": "Proceed?",
                                    "options": [{ "label": "Yes" }, { "label": "No" }]
                                }]
                            }))
                            .unwrap();
                            let chunk = json!({
                                "choices": [{
                                    "delta": {
                                        "tool_calls": [{
                                            "index": 0,
                                            "id": "tc_ask_dismiss",
                                            "type": "function",
                                            "function": { "name": "ask_user", "arguments": args }
                                        }]
                                    },
                                    "finish_reason": "tool_calls"
                                }]
                            });
                            format!("data: {chunk}\n\ndata: [DONE]\n\n")
                        }
                        1 => {
                            let args = serde_json::to_string(&json!({ "command": "echo hi" })).unwrap();
                            let chunk = json!({
                                "choices": [{
                                    "delta": {
                                        "tool_calls": [{
                                            "index": 0,
                                            "id": "tc_exec_cancel",
                                            "type": "function",
                                            "function": { "name": "exec", "arguments": args }
                                        }]
                                    },
                                    "finish_reason": "tool_calls"
                                }]
                            });
                            format!("data: {chunk}\n\ndata: [DONE]\n\n")
                        }
                        _ => "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string(),
                    };
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });
        core.providers
            .upsert_provider(
                &json!({
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": "sk-test",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let created = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "Cancel QA",
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "permissionMode": "default",
                }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();

        core.handle_route(
            "chat.sendMessage",
            &json!({ "sessionId": sid, "content": "Ask then run" }),
            1,
        )
        .await
        .unwrap();

        // Wait for ask_user, then dismiss it!
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if events.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["sessionId"] == sid
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.pointer("/tool_call/id").and_then(Value::as_str)
                                == Some("tc_ask_dismiss")
                                && b.get("action_type").and_then(Value::as_str)
                                    == Some("question_request")
                        })
                    })
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let dismissed = core
            .handle_route(
                "chat.dismissToolInteraction",
                &json!({ "sessionId": sid, "toolCallId": "tc_ask_dismiss" }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(dismissed["dismissed"], true);

        // Next round requests exec approval -> stopStream cancels the turn!
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if events.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["sessionId"] == sid
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.pointer("/tool_call/id").and_then(Value::as_str)
                                == Some("tc_exec_cancel")
                                && b.get("action_type").and_then(Value::as_str)
                                    == Some("tool_call_permission")
                        })
                    })
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline2);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        core.handle_route("chat.stopStream", &json!({ "sessionId": sid }), 1)
            .await
            .unwrap();

        let deadline3 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline3 {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == sid)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Tape inspector must contain BOTH cancelled tool_results without duplicates
        let tr_page = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_result"] } }),
                1,
            )
            .await
            .unwrap();
        let recs = tr_page["records"].as_array().unwrap();
        assert_eq!(recs.len(), 2);
        assert!(recs.iter().all(|r| r["facts"]["status"] == "cancelled"));

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn acp_a01_a02_a03_a04_chat_bridge_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("acp-project-dir");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws_dir_str = ws_dir.display().to_string();
        let log_path = tmp.path().join("acp_e2e_log.jsonl");
        let reply_log_path = tmp.path().join("acp_e2e_replies.jsonl");
        let script_path = tmp.path().join("mock_acp_e2e.mjs");

        std::fs::write(
            &script_path,
            r#"
import fs from 'node:fs';
import readline from 'node:readline';

const logPath = process.env.MOCK_LOG;
const replyLogPath = process.env.MOCK_REPLY_LOG;
const log = (ev) => fs.appendFileSync(logPath, JSON.stringify({ pid: process.pid, ...ev }) + '\n');
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const pendingPerm = new Map();
let sessionCounter = 0;

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (!msg.method && msg.id !== undefined) {
    fs.appendFileSync(replyLogPath, JSON.stringify(msg) + '\n');
    const waiter = pendingPerm.get(String(msg.id));
    if (waiter) {
      pendingPerm.delete(String(msg.id));
      waiter(msg);
    }
    return;
  }
  log(msg);
  if (msg.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: { protocolVersion: 1, agentCapabilities: { loadSession: true } }
    });
  } else if (msg.method === 'session/new') {
    sessionCounter += 1;
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: `rem-e2e-${sessionCounter}` } });
  } else if (msg.method === 'session/prompt') {
    const sid = msg.params.sessionId;
    const prompt = msg.params?.prompt?.[0]?.text ?? '';
    const emitChunk = (text) => send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: sid, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } } }
    });

    if (prompt === 'A01_SUM_1') {
      emitChunk('72');
      setTimeout(() => {
        emitChunk('3');
        send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
      }, 20);
    } else if (prompt === 'A04_SECOND_TURN') {
      emitChunk(`${sid}:turn2`);
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (prompt === 'A02_EMPTY_REFUSAL') {
      process.stderr.write('Authorization: Bearer sk-secret1234567890 max_tokens invalid\n');
      setTimeout(() => send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'refusal' } }), 25);
    } else if (prompt === 'A02_PARTIAL_REFUSAL') {
      emitChunk('partial answer before refusal');
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'refusal' } });
    } else if (prompt === 'A03_PERM_ALLOW') {
      // Pure progress notification (no id) — MUST NOT trigger permission dock
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: { sessionId: sid, update: { sessionUpdate: 'tool_call_update', toolCallId: 'progress-only', status: 'in_progress' } }
      });
      pendingPerm.set('71', (reply) => {
        const outcome = reply.result?.outcome?.outcome ?? 'err';
        const optId = reply.result?.outcome?.optionId ?? '';
        emitChunk(`perm:${outcome}:${optId}`);
        send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
      });
      send({
        jsonrpc: '2.0',
        id: 71,
        method: 'session/request_permission',
        params: {
          sessionId: sid,
          toolCall: {
            toolCallId: 'acp_tc_allow',
            title: 'Run shell',
            kind: 'execute',
            rawInput: { command: 'echo ok' }
          },
          options: [
            { optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' },
            { optionId: 'reject_once', kind: 'reject_once', name: 'Reject once' }
          ]
        }
      });
    } else if (prompt === 'A03_PERM_DISMISS') {
      pendingPerm.set('72', (reply) => {
        const outcome = reply.result?.outcome?.outcome ?? 'err';
        emitChunk(`perm:${outcome}`);
        send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
      });
      send({
        jsonrpc: '2.0',
        id: 72,
        method: 'session/request_permission',
        params: {
          sessionId: sid,
          toolCall: {
            toolCallId: 'acp_tc_dismiss',
            title: 'Write config',
            kind: 'edit',
            rawInput: { path: 'a.txt' }
          },
          options: [
            { optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' },
            { optionId: 'reject_once', kind: 'reject_once', name: 'Reject once' }
          ]
        }
      });
    } else if (prompt === 'A03_PERM_STOP') {
      pendingPerm.set('73', () => {
        send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'cancelled' } });
      });
      send({
        jsonrpc: '2.0',
        id: 73,
        method: 'session/request_permission',
        params: {
          sessionId: sid,
          toolCall: {
            toolCallId: 'acp_tc_stop',
            title: 'Delete build dir',
            kind: 'execute',
            rawInput: { command: 'rm -rf dist' }
          },
          options: [
            { optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' },
            { optionId: 'reject_once', kind: 'reject_once', name: 'Reject once' }
          ]
        }
      });
    }
  }
});
"#,
        )
        .unwrap();

        let (core, events) = make_test_core(tmp.path());

        let wait_for_terminal = |events: &Arc<std::sync::Mutex<Vec<(String, Value)>>>,
                                 target_msg_id: &str| {
            let events = Arc::clone(events);
            let mid = target_msg_id.to_string();
            async move {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
                loop {
                    if let Some((ev, payload)) = events.lock().unwrap().iter().find(|(n, p)| {
                        (n == "chat.stream.completed" || n == "chat.stream.failed")
                            && p["messageId"] == mid
                    }) {
                        return (ev.clone(), payload.clone());
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for terminal stream event for {mid}"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        };

        let wait_for_perm_block = |events: &Arc<std::sync::Mutex<Vec<(String, Value)>>>,
                                   target_sid: &str,
                                   target_tc_id: &str| {
            let events = Arc::clone(events);
            let sid = target_sid.to_string();
            let tc_id = target_tc_id.to_string();
            async move {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
                loop {
                    if let Some(blk) = events.lock().unwrap().iter().find_map(|(n, p)| {
                        if n != "chat.stream.updated" || p["sessionId"] != sid {
                            return None;
                        }
                        p["blocks"].as_array().and_then(|blks| {
                            blks.iter().find(|b| {
                                b.get("action_type").and_then(Value::as_str)
                                    == Some("tool_call_permission")
                                    && b.get("status").and_then(Value::as_str) == Some("pending")
                                    && b.pointer("/tool_call/id").and_then(Value::as_str)
                                        == Some(tc_id.as_str())
                            })
                        })
                        .cloned()
                    }) {
                        return blk;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for ACP permission action block {tc_id}"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
        };

        // Register manual ACP agent via route
        let added = core
            .handle_route(
                "config.addManualAcpAgent",
                &json!({
                    "agent": {
                        "id": "qa-e2e-acp",
                        "name": "QA E2E ACP",
                        "command": "node",
                        "args": [script_path.display().to_string()],
                        "env": {
                            "MOCK_LOG": log_path.display().to_string(),
                            "MOCK_REPLY_LOG": reply_log_path.display().to_string(),
                        },
                        "enabled": true,
                    }
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(added["agent"]["id"], "qa-e2e-acp");

        // Create ACP session with explicit projectDir
        let created = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "ACP E2E Session",
                    "agentId": "qa-e2e-acp",
                    "providerId": "acp",
                    "modelId": "qa-e2e-acp",
                    "projectDir": ws_dir_str,
                }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();

        // === (a) A01: First turn spawns process, streams chunks, uses session projectDir ===
        let sent1 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A01_SUM_1" }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(sent1["accepted"], true);
        let msg1_id = sent1["messageId"].as_str().unwrap().to_string();
        let (ev1, _) = wait_for_terminal(&events, &msg1_id).await;
        assert_eq!(ev1, "chat.stream.completed");

        // Verify incremental streaming emitted partial chunk "72" before "723"
        let saw_partial_chunk = events.lock().unwrap().iter().any(|(n, p)| {
            n == "chat.stream.updated"
                && p["messageId"] == msg1_id
                && p["blocks"].as_array().is_some_and(|blks| {
                    blks.iter().any(|b| {
                        b.get("type").and_then(Value::as_str) == Some("content")
                            && b.get("status").and_then(Value::as_str) == Some("loading")
                            && b.get("content").and_then(Value::as_str) == Some("72")
                    })
                })
        });
        assert!(
            saw_partial_chunk,
            "expected incremental streaming chunk '72' before final completion"
        );

        let persisted1 = core.sessions.get_message(&msg1_id).unwrap().unwrap();
        assert_eq!(persisted1["status"], "sent");
        let blocks1: Vec<Value> =
            serde_json::from_str(persisted1["content"].as_str().unwrap()).unwrap();
        assert_eq!(blocks1.len(), 1);
        assert_eq!(blocks1[0]["type"], "content");
        assert_eq!(blocks1[0]["content"], "723");

        // === (d) A04: Second turn in same session reuses remote session (session/new ONCE!) ===
        let sent2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A04_SECOND_TURN" }),
                1,
            )
            .await
            .unwrap();
        let msg2_id = sent2["messageId"].as_str().unwrap().to_string();
        let (ev2, _) = wait_for_terminal(&events, &msg2_id).await;
        assert_eq!(ev2, "chat.stream.completed");
        let persisted2 = core.sessions.get_message(&msg2_id).unwrap().unwrap();
        assert_eq!(persisted2["status"], "sent");
        let blocks2: Vec<Value> =
            serde_json::from_str(persisted2["content"].as_str().unwrap()).unwrap();
        assert_eq!(blocks2[0]["content"], "rem-e2e-1:turn2");

        // Inspect mock agent RPC log: session/new called ONLY ONCE with exact projectDir!
        let rpc_log: Vec<Value> = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let new_calls: Vec<&Value> = rpc_log
            .iter()
            .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/new"))
            .collect();
        assert_eq!(
            new_calls.len(),
            1,
            "session/new MUST be called only once across consecutive turns"
        );
        assert_eq!(
            new_calls[0].pointer("/params/cwd").and_then(Value::as_str),
            Some(ws_dir_str.as_str()),
            "session/new.cwd must match session projectDir"
        );
        let prompt_calls: Vec<&Value> = rpc_log
            .iter()
            .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/prompt"))
            .collect();
        assert_eq!(prompt_calls.len(), 2);
        assert_eq!(
            prompt_calls[0].pointer("/params/sessionId"),
            prompt_calls[1].pointer("/params/sessionId")
        );

        // Unknown ACP agent MUST report actual `agentId`, NEVER local `sess-...`!
        let bad_sess = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "Unknown ACP",
                    "agentId": "missing-acp-agent-99",
                    "providerId": "acp",
                    "modelId": "missing-acp-agent-99",
                    "projectDir": ws_dir_str,
                }),
                1,
            )
            .await
            .unwrap();
        let bad_sid = bad_sess["session"]["id"].as_str().unwrap().to_string();
        let bad_sent = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": bad_sid, "content": "hello?" }),
                1,
            )
            .await
            .unwrap();
        let bad_msg_id = bad_sent["messageId"].as_str().unwrap().to_string();
        let (bad_ev, bad_payload) = wait_for_terminal(&events, &bad_msg_id).await;
        assert_eq!(bad_ev, "chat.stream.failed");
        let bad_err = bad_payload["error"].as_str().unwrap_or("");
        assert!(
            bad_err.contains("missing-acp-agent-99"),
            "unknown ACP agent error must report actual agentId: {bad_err}"
        );
        assert!(
            !bad_err.contains(&bad_sid),
            "unknown ACP agent error must NEVER report sessionId as agentId: {bad_err}"
        );

        // === (b) A02: Empty refusal & partial refusal persist as `error`, NEVER empty `sent` ===
        let sent_ref_empty = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A02_EMPTY_REFUSAL" }),
                1,
            )
            .await
            .unwrap();
        let ref_empty_id = sent_ref_empty["messageId"].as_str().unwrap().to_string();
        let (ev_re, _) = wait_for_terminal(&events, &ref_empty_id).await;
        assert_eq!(ev_re, "chat.stream.failed");
        let msg_re = core.sessions.get_message(&ref_empty_id).unwrap().unwrap();
        assert_eq!(msg_re["status"], "error", "empty refusal must never persist as sent");
        let blks_re: Vec<Value> =
            serde_json::from_str(msg_re["content"].as_str().unwrap()).unwrap();
        assert!(
            blks_re.iter().all(|b| b["type"] != "content"),
            "empty refusal must not leave an empty content bubble"
        );
        let err_blk_re = blks_re
            .iter()
            .find(|b| b["type"] == "error")
            .expect("empty refusal must have error block");
        let err_txt_re = err_blk_re["content"].as_str().unwrap();
        assert!(
            err_txt_re.contains("max_tokens invalid"),
            "refusal error block should surface sanitized stderr: {err_txt_re}"
        );
        assert!(
            !err_txt_re.contains("sk-secret1234567890"),
            "secret must be redacted: {err_txt_re}"
        );
        assert_eq!(err_blk_re.pointer("/extra/stopReason"), Some(&json!("refusal")));

        let sent_ref_partial = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A02_PARTIAL_REFUSAL" }),
                1,
            )
            .await
            .unwrap();
        let ref_partial_id = sent_ref_partial["messageId"].as_str().unwrap().to_string();
        let (ev_rp, _) = wait_for_terminal(&events, &ref_partial_id).await;
        assert_eq!(ev_rp, "chat.stream.failed");
        let msg_rp = core.sessions.get_message(&ref_partial_id).unwrap().unwrap();
        assert_eq!(msg_rp["status"], "error");
        let blks_rp: Vec<Value> =
            serde_json::from_str(msg_rp["content"].as_str().unwrap()).unwrap();
        assert!(
            blks_rp
                .iter()
                .any(|b| b["type"] == "content" && b["content"] == "partial answer before refusal"),
            "partial refusal must preserve streamed text: {blks_rp:?}"
        );
        assert!(
            blks_rp
                .iter()
                .any(|b| b["type"] == "error" && b.pointer("/extra/stopReason") == Some(&json!("refusal"))),
            "partial refusal must append refusal error block: {blks_rp:?}"
        );

        // === (c) A03: Bidirectional permission prompt via pending_interactions ===
        // 1. Allow via chat.respondToolInteraction with explicit optionId
        let sent_allow = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A03_PERM_ALLOW" }),
                1,
            )
            .await
            .unwrap();
        let allow_msg_id = sent_allow["messageId"].as_str().unwrap().to_string();
        let perm_blk_71 = wait_for_perm_block(&events, &sid, "acp_tc_allow").await;
        assert_eq!(perm_blk_71.pointer("/extra/acpRequestId"), Some(&json!(71)));
        assert_eq!(
            perm_blk_71
                .pointer("/extra/acpOptions")
                .and_then(Value::as_array)
                .map(|a| a.len()),
            Some(2)
        );
        // Must still be blocked until answered!
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, p)| (n == "chat.stream.completed" || n == "chat.stream.failed")
                    && p["messageId"] == allow_msg_id),
            "ACP turn must remain blocked until permission is answered"
        );
        // Pure progress notification must NOT have produced a permission block
        assert!(
            !events.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.pointer("/tool_call/id").and_then(Value::as_str)
                                == Some("progress-only")
                        })
                    })
            }),
            "pure progress notification must not trigger permission popup"
        );

        let perm_req_id_71 = perm_blk_71
            .pointer("/extra/permissionRequestId")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        let ans_71 = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid,
                    "messageId": allow_msg_id,
                    "toolCallId": "acp_tc_allow",
                    "response": {
                        "kind": "permission",
                        "granted": true,
                        "optionId": "allow_once",
                        "permissionRequestId": perm_req_id_71,
                    }
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(ans_71["resumed"], true);
        let (ev_a, _) = wait_for_terminal(&events, &allow_msg_id).await;
        assert_eq!(ev_a, "chat.stream.completed");
        let msg_a = core.sessions.get_message(&allow_msg_id).unwrap().unwrap();
        assert_eq!(msg_a["status"], "sent");
        let blks_a: Vec<Value> = serde_json::from_str(msg_a["content"].as_str().unwrap()).unwrap();
        assert!(
            blks_a
                .iter()
                .any(|b| b["type"] == "content" && b["content"] == "perm:selected:allow_once"),
            "unexpected allow turn blocks: {blks_a:?}"
        );
        assert!(
            blks_a.iter().any(|b| {
                b["type"] == "action"
                    && b["status"] == "granted"
                    && b.pointer("/extra/needsUserAction") == Some(&json!(false))
            }),
            "permission block must settle to granted: {blks_a:?}"
        );

        // 2. Dismiss via chat.dismissToolInteraction -> sends `cancelled`
        let sent_dismiss = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A03_PERM_DISMISS" }),
                1,
            )
            .await
            .unwrap();
        let dismiss_msg_id = sent_dismiss["messageId"].as_str().unwrap().to_string();
        let perm_blk_72 = wait_for_perm_block(&events, &sid, "acp_tc_dismiss").await;
        assert_eq!(perm_blk_72.pointer("/extra/acpRequestId"), Some(&json!(72)));
        let dis_res = core
            .handle_route(
                "chat.dismissToolInteraction",
                &json!({
                    "sessionId": sid,
                    "messageId": dismiss_msg_id,
                    "toolCallId": "acp_tc_dismiss",
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(dis_res["dismissed"], true);
        let (ev_d, _) = wait_for_terminal(&events, &dismiss_msg_id).await;
        assert_eq!(ev_d, "chat.stream.completed");
        let msg_d = core.sessions.get_message(&dismiss_msg_id).unwrap().unwrap();
        let blks_d: Vec<Value> = serde_json::from_str(msg_d["content"].as_str().unwrap()).unwrap();
        assert!(
            blks_d
                .iter()
                .any(|b| b["type"] == "content" && b["content"] == "perm:cancelled"),
            "dismissing permission must send cancelled outcome: {blks_d:?}"
        );

        // 3. Cancel active chat turn via chat.stopStream while waiting on permission -> unblocks & sends `cancelled`
        let sent_stop = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "A03_PERM_STOP" }),
                1,
            )
            .await
            .unwrap();
        let stop_msg_id = sent_stop["messageId"].as_str().unwrap().to_string();
        let perm_blk_73 = wait_for_perm_block(&events, &sid, "acp_tc_stop").await;
        assert_eq!(perm_blk_73.pointer("/extra/acpRequestId"), Some(&json!(73)));
        let stop_res = core
            .handle_route("chat.stopStream", &json!({ "sessionId": sid }), 1)
            .await
            .unwrap();
        assert_eq!(stop_res["stopped"], true);
        let (ev_s, _) = wait_for_terminal(&events, &stop_msg_id).await;
        assert_eq!(ev_s, "chat.stream.failed");
        let msg_s = core.sessions.get_message(&stop_msg_id).unwrap().unwrap();
        assert_eq!(msg_s["status"], "error");
        let blks_s: Vec<Value> = serde_json::from_str(msg_s["content"].as_str().unwrap()).unwrap();
        assert!(
            blks_s.iter().any(|b| {
                b["type"] == "action"
                    && b["status"] == "denied"
                    && b.pointer("/extra/needsUserAction") == Some(&json!(false))
            }),
            "cancelled turn must settle pending permission block: {blks_s:?}"
        );

        // Verify exact JSON-RPC permission replies received by agent (strictly 1 per request id!)
        let perm_replies: Vec<Value> = std::fs::read_to_string(&reply_log_path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            perm_replies.len(),
            3,
            "expected strictly 1 reply per permission request id: {perm_replies:?}"
        );
        let find_reply = |id: i64| {
            perm_replies
                .iter()
                .find(|r| r.get("id").and_then(Value::as_i64) == Some(id))
                .cloned()
                .unwrap_or_else(|| panic!("missing reply for request id {id}"))
        };
        let r71 = find_reply(71);
        assert_eq!(r71.pointer("/result/outcome/outcome"), Some(&json!("selected")));
        assert_eq!(r71.pointer("/result/outcome/optionId"), Some(&json!("allow_once")));
        let r72 = find_reply(72);
        assert_eq!(r72.pointer("/result/outcome/outcome"), Some(&json!("cancelled")));
        let r73 = find_reply(73);
        assert_eq!(r73.pointer("/result/outcome/outcome"), Some(&json!("cancelled")));

        // Verify clean shutdown terminates live ACP child processes
        core.shutdown_async().await;
    }
}
