//! DeepChat Unified Native Rust Core Engine (Phase 4 Waves 3–5).
//!
//! Combines Wave 1 (`deepchat-infra`), Wave 2 (`deepchat-storage`), and Wave 3–5 domain services
//! inside a single in-process Rust runtime — eliminating the legacy Node <-> `dim-host` cross-process
//! gateway hop and culminating in full retirement of the resident Node Headless Core daemon.

pub mod acp;
pub(crate) mod acp_turn;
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
mod pdf_text;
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
use crate::cli_server::{CliControlServer, CliTransport};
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

        let skills = Arc::new(SkillService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
        ));
        skills.set_ctx(Arc::clone(&ctx));

        let chat = Arc::new(ChatService::new(
            Arc::clone(&sessions),
            Arc::clone(&providers),
            Arc::clone(&llm),
            Arc::clone(&skills),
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

        let plugins = Arc::new(PluginSupervisor::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
        ));
        plugins.set_ctx(Arc::clone(&ctx));
        chat.set_plugins(&plugins);

        let acp = Arc::new(AcpService::new(
            Arc::clone(&storage),
            main_db_handle.clone(),
            Arc::clone(&infra),
            Arc::clone(&tools),
        ));
        acp.set_ctx(Arc::clone(&ctx));
        sessions.set_acp(Arc::clone(&acp));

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
        scheduler.set_remote(&remote);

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
        McpService::set_self_weak(&mcp);
        providers.set_mcp(&mcp);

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
        // 1. Sessions -> Chat trigger, Steer trigger & Canceller
        {
            let chat_for_sessions = Arc::clone(&chat);
            sessions.set_chat_trigger(Arc::new(move |sid, payload, task| {
                if let Some(task) = task {
                    return chat_for_sessions
                        .send_task(&sid, payload["text"].as_str().unwrap_or(""), task, None)?
                        .ok_or_else(|| "Child session is busy".into());
                }
                chat_for_sessions.send_message(&sid, &payload, Vec::new())
            }));
            let chat_for_steer = Arc::clone(&chat);
            sessions.set_steer_trigger(Arc::new(move |sid, content, pending_item_id| {
                chat_for_steer.steer_active_turn(&sid, &content, pending_item_id.as_deref())
            }));
            let chat_weak = Arc::downgrade(&chat);
            sessions.set_chat_canceller(Arc::new(move |sid, request| {
                chat_weak
                    .upgrade()
                    .is_some_and(|ch| ch.cancel_turn(sid, request))
            }));
        }

        // Wire Dim's modality facade into SessionService for images/videos/speech/transcription
        sessions.set_modality(chat.modality());

        // 2. Tools & Dim workspace boundary checker (Security S04)
        {
            let config_for_tools = Arc::clone(&config);
            let default_ws = config.default_chat_workspace_path();
            // These roots may not exist until the first turn. Normalize their existing
            // ancestors too so Windows uses the same path prefix as the resolved target.
            let default_ws_canon = tools::normalize_path_for_boundary(&default_ws)
                .unwrap_or_else(|_| default_ws.clone());
            let artifacts_root = storage.user_data_dir.join("artifacts");
            let artifacts_canon = tools::normalize_path_for_boundary(&artifacts_root)
                .unwrap_or_else(|_| artifacts_root.clone());
            let checker: tools::WorkspaceBoundaryChecker =
                Arc::new(move |target: &std::path::Path| {
                    let canon =
                        std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
                    if config_for_tools.is_path_within_registered_workspace(&canon)
                        || canon.starts_with(&default_ws)
                        || canon.starts_with(&default_ws_canon)
                        || canon.starts_with(&artifacts_root)
                        || canon.starts_with(&artifacts_canon)
                    {
                        Ok(canon)
                    } else {
                        Err(format!(
                            "Access denied: path '{}' is outside registered workspaces",
                            target.display()
                        ))
                    }
                });
            tools.set_workspace_checker(Arc::clone(&checker));
            chat.set_workspace_checker(checker);

            let default_ws_r = config.default_chat_workspace_path();
            let artifacts_r = storage.user_data_dir.join("artifacts");
            chat.set_workspace_roots_provider(Arc::new(
                move |_session_id: &str, cwd: &std::path::Path| {
                    let mut roots = Vec::new();
                    if cwd.is_absolute() {
                        roots
                            .push(std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()));
                    }
                    let dws = std::fs::canonicalize(&default_ws_r)
                        .unwrap_or_else(|_| default_ws_r.clone());
                    if !roots.contains(&dws) {
                        roots.push(dws);
                    }
                    let art =
                        std::fs::canonicalize(&artifacts_r).unwrap_or_else(|_| artifacts_r.clone());
                    if !roots.contains(&art) {
                        roots.push(art);
                    }
                    roots
                },
            ));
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
                    if name == "read_session" {
                        return Some(sess.read_session(&session_id, &args));
                    }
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
                        return Some(sess.execute_agent_delegation_tool(&session_id, &args));
                    }
                    if name == "branch" {
                        return Some(sess.execute_branch_tool(&session_id, &args));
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
                        // T10: ONLY mutate delegation state & revision when a real live pending
                        // approval waiter is actually consumed!
                        match ch.respond_child_permission_interaction(
                            &child_sid,
                            tc_id,
                            perm_id,
                            approved,
                            remember,
                        ) {
                            chat::ChildApprovalOutcome::Resolved {
                                tool_call_id,
                                permission_request_id,
                            } => {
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
                                            "isError": false,
                                            "delegationId": resolved_did,
                                            "childSessionId": child_sid,
                                            "toolCallId": tool_call_id,
                                            "permissionRequestId": permission_request_id,
                                            "approved": approved,
                                            "rejected": !approved,
                                            "resumed": true,
                                            "delegation": delegation,
                                        })
                                    }),
                                );
                            }
                            chat::ChildApprovalOutcome::NoPendingApproval => {
                                let err_msg = format!(
                                    "No pending permission approval exists for delegation `{resolved_did}`"
                                );
                                return Some(Ok(json!({
                                    "ok": false,
                                    "isError": true,
                                    "resumed": false,
                                    "approved": false,
                                    "rejected": false,
                                    "delegationId": resolved_did,
                                    "childSessionId": child_sid,
                                    "reason": "no_pending_approval",
                                    "error": err_msg,
                                    "summary": format!("{name} failed: no pending approval for delegation {resolved_did}"),
                                })));
                            }
                            chat::ChildApprovalOutcome::NotFound {
                                requested_tool_call_id,
                                requested_permission_request_id,
                            } => {
                                let err_msg = format!(
                                    "Pending permission approval not found for delegation `{resolved_did}` (toolCallId={requested_tool_call_id:?}, permissionRequestId={requested_permission_request_id:?})"
                                );
                                return Some(Ok(json!({
                                    "ok": false,
                                    "isError": true,
                                    "resumed": false,
                                    "approved": false,
                                    "rejected": false,
                                    "delegationId": resolved_did,
                                    "childSessionId": child_sid,
                                    "reason": "not_found",
                                    "error": err_msg,
                                    "summary": format!("{name} failed: approval request ID not found for delegation {resolved_did}"),
                                })));
                            }
                            chat::ChildApprovalOutcome::AlreadyResolved {
                                tool_call_id,
                                permission_request_id,
                            } => {
                                let err_msg = format!(
                                    "Permission approval `{tool_call_id}` for delegation `{resolved_did}` was already resolved"
                                );
                                return Some(Ok(json!({
                                    "ok": false,
                                    "isError": true,
                                    "resumed": false,
                                    "approved": false,
                                    "rejected": false,
                                    "delegationId": resolved_did,
                                    "childSessionId": child_sid,
                                    "toolCallId": tool_call_id,
                                    "permissionRequestId": permission_request_id,
                                    "reason": "already_resolved",
                                    "error": err_msg,
                                    "summary": format!("{name} failed: approval {tool_call_id} already resolved"),
                                })));
                            }
                        }
                    }
                    // T08: image_generate & video_generate (backed by Dim modality engine)
                    if name == "image_generate" {
                        return Some(sess.execute_image_generate_tool(&session_id, &args).await);
                    }
                    if name == "video_generate" {
                        return Some(sess.execute_video_generate_tool(&session_id, &args).await);
                    }
                    // DeepChat Memory tools (canonical names + backwards-compat aliases)
                    if name == "memory_recall" || name == "memory_search" {
                        let agent_id = args
                            .get("agentId")
                            .and_then(Value::as_str)
                            .unwrap_or("deepchat");
                        let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5) as usize;
                        return Some(
                            mem.hybrid_search(agent_id, q, limit)
                                .await
                                .map(|hits| json!({ "hits": hits })),
                        );
                    }
                    if name == "memory_remember" || name == "memory_save" || name == "memory_add" {
                        let agent_id = args
                            .get("agentId")
                            .and_then(Value::as_str)
                            .unwrap_or("deepchat");
                        let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                        let kind = args
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("semantic");
                        return Some(
                            mem.add_memory(
                                agent_id,
                                content,
                                kind,
                                None,
                                0.85,
                                "agent",
                                Some(&session_id),
                                true,
                                true,
                                None,
                            )
                            .await,
                        );
                    }
                    if name == "memory_forget" {
                        let mut forget_args = args.clone();
                        if let Some(obj) = forget_args.as_object_mut()
                            && !obj.contains_key("agentId")
                        {
                            obj.insert("agentId".into(), json!("deepchat"));
                        }
                        if let Some(res) = mem.handle_route("memory.forget", &forget_args).await {
                            return Some(res);
                        }
                        return Some(Err("memory_forget failed".into()));
                    }
                    // DeepChat Unified Knowledge Base retrieval (canonical + aliases)
                    if name == "query_knowledge"
                        || name == "knowledge_query"
                        || name == "knowledge_search"
                    {
                        return Some(
                            kb.query_tool(&args)
                                .await
                                .map(|results| json!({ "results": results })),
                        );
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
                    // Fallback to scoped MCP server tools (enforces McpToolScope + CUA contracts!)
                    let scope = chat::dim::ports::resolve_session_mcp_scope(&sess, &mc, &session_id);
                    let mcp_res = mc.call_tool_for_scope(&scope, None, &name, &args).await;
                    match mcp_res {
                        Ok(val) => Some(Ok(val)),
                        Err(err) if err.contains("not found") || err.contains("No running MCP") => None,
                        Err(err) => Some(Err(err)),
                    }
                })
            }));
        }

        // 4. Chat -> Scoped MCP + Tool lister (Mode & capability-aware DeepChat product tools + scoped MCP snapshot)
        chat.set_mcp(&mcp);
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
                let allow_video_generation = sessions_ref
                    .resolve_video_generation_target(Some(session_id))
                    .is_some();
                let mut defs: Vec<llm::ToolDefinition> = tools_ref
                    .list_builtin_tool_definitions_for_capabilities(
                        tool_mode,
                        allow_orchestration,
                        allow_image_generation,
                        allow_video_generation,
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
                let scope = chat::dim::ports::resolve_session_mcp_scope(
                    &sessions_ref,
                    &mcp_ref,
                    session_id,
                );
                let (_catalog_version, scoped_tools) =
                    mcp_ref.cached_tool_catalog_snapshot_for_scope(&scope);
                defs.extend(scoped_tools.into_iter().map(|t| t.definition));
                defs
            }));
        }

        // 5. Chat -> Product & MCP tool executor (Dim owns WorkspaceTools + ShellTools natively!)
        {
            let tools_ref = Arc::clone(&tools);
            let sessions_ref = Arc::clone(&sessions);
            chat.set_product_tool_executor(Arc::new(
                move |session_id, _call_id, tool_name, args| {
                    let tools_c = Arc::clone(&tools_ref);
                    let project_dir = sessions_ref
                        .get_session(&session_id)
                        .ok()
                        .flatten()
                        .and_then(|s| {
                            s.get("projectDir")
                                .and_then(Value::as_str)
                                .map(String::from)
                        });
                    Box::pin(async move {
                        let out = tools_c
                            .execute_builtin_tool(
                                &session_id,
                                project_dir.as_deref(),
                                &tool_name,
                                &args,
                            )
                            .await?;
                        Ok(if let Some(s) = out.as_str() {
                            s.to_string()
                        } else {
                            serde_json::to_string(&out).unwrap_or_else(|_| out.to_string())
                        })
                    })
                },
            ));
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

        // 7. Chat -> Async OCR Host (runs directly on the Tokio runtime; ZERO blocking OS thread or nested runtime!)
        {
            struct DesktopOcrHost {
                infra: Arc<deepchat_infra::InfraServices>,
                storage: Arc<deepchat_storage::StorageRuntime>,
                db_handle: String,
            }

            impl chat::dim::ports::DimOcrHost for DesktopOcrHost {
                fn extract_path<'a>(
                    &'a self,
                    path: &'a std::path::Path,
                    cancel: tokio_util::sync::CancellationToken,
                ) -> dim_agent_capabilities::host::HostFuture<'a, String> {
                    let path = path.to_path_buf();
                    Box::pin(async move {
                        let auto_enabled =
                            schema::with_main_db(&self.storage, &self.db_handle, |conn| {
                                Ok(schema::get_app_setting(
                                    conn,
                                    "ocrAutoExtractForNonVisionModels",
                                )
                                .and_then(|v| v.as_bool())
                                .unwrap_or(true))
                            })
                            .unwrap_or(true);
                        if !auto_enabled {
                            return Ok(String::new());
                        }
                        if cancel.is_cancelled() {
                            return Err(dim_agent_capabilities::host::HostError::Cancelled(
                                "OCR cancelled".into(),
                            ));
                        }
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => {
                                Err(dim_agent_capabilities::host::HostError::Cancelled(
                                    "OCR cancelled".into(),
                                ))
                            }
                            res = self.infra.ocr.extract_path_async(&path) => {
                                res.map_err(dim_agent_capabilities::host::HostError::failed)
                            }
                        }
                    })
                }
            }

            chat.set_ocr_host(Arc::new(DesktopOcrHost {
                infra: Arc::clone(&infra),
                storage: Arc::clone(&storage),
                db_handle: main_db_handle.clone(),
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

        // T13: Reconcile any orphaned pending assistant turns / ask_user prompts left behind
        // by a previous process exit before serving UI restore or message list requests.
        sessions.reconcile_interrupted_pending_messages(None)?;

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
        self.chat.start();
        self.remote.start_enabled();
        self.scheduler.start_background_loop();
        let weak_core = Arc::downgrade(self);
        self.cli
            .set_route_dispatcher(Arc::new(move |route, input, transport| {
                let weak = weak_core.clone();
                Box::pin(async move {
                    let core = weak
                        .upgrade()
                        .ok_or_else(|| "DeepChatCore has been shut down".to_string())?;
                    match (route.as_str(), transport) {
                        ("ocr.extractUpload", CliTransport::Upload(bytes)) => {
                            core.handle_ocr_extract(&route, &input, Some(bytes)).await
                        }
                        ("models.invoke", CliTransport::Stream(tx)) => {
                            core.handle_models_invoke(&input, Some(tx)).await
                        }
                        ("events.subscribe", CliTransport::Stream(tx)) => {
                            core.chat.watch_run(&input, tx).await
                        }
                        _ => core.handle_route(&route, &input, 1).await,
                    }
                })
            }));
        self.cli.start_auto_if_runtime();
    }

    pub fn shutdown(&self) {
        self.oauth.cancel_trace_engine(None);
        self.oauth.cancel_token_dance(None);
        self.chat.stop();
        self.cli.shutdown();
        self.scheduler.shutdown();
        self.remote.shutdown();
        self.browser.shutdown();
        self.tools.shutdown();
        self.plugins.shutdown();
        self.sync.stop_host();
    }

    pub async fn shutdown_async(&self) {
        // ACP may be blocked reading a silent peer. Close it while the chat
        // facade drains active requests, before dropping shared services.
        tokio::join!(self.chat.shutdown(), self.acp.shutdown());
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
                return self.handle_ocr_extract(route, input, None).await;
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
                    is_persisted_non_draft = !sess
                        .get("isDraft")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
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
                let tid = input
                    .get("terminalId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let data = input.get("data").and_then(Value::as_str).unwrap_or("");
                self.infra.terminals.write(tid, window_id, data)?;
                return Ok(json!({ "sent": true }));
            }
            "terminal.resize" => {
                let tid = input
                    .get("terminalId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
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
                let resized = self.infra.terminals.resize(tid, window_id, cols, rows)?;
                return Ok(json!({ "resized": resized }));
            }
            "terminal.kill" => {
                let tid = input
                    .get("terminalId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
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
            let explicit_tool_mode = input
                .get("toolMode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let draft_agent_id = input
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let draft_provider_id = input
                .get("providerId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let draft_model_id = input
                .get("modelId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let chat_mode = input
                .get("chatMode")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let (eff_mode, allow_orchestration, allow_image_generation, allow_video_generation) =
                if let Some(cid) = conv_id {
                    let (session_mode, _) = self.sessions.resolve_effective_tool_mode(cid);
                    let eff_mode = match explicit_tool_mode {
                        Some("agent") => "agent",
                        Some("code") => "code",
                        Some("minimal") => "minimal",
                        _ => session_mode,
                    };
                    let orch = self
                        .sessions
                        .is_orchestration_allowed(cid, eff_mode)
                        .is_ok();
                    let img = self
                        .sessions
                        .resolve_image_generation_target(Some(cid))
                        .is_some();
                    let vid = self
                        .sessions
                        .resolve_video_generation_target(Some(cid))
                        .is_some();
                    (eff_mode, orch, img, vid)
                } else {
                    // T11: Resolve draft context using the exact same mode & capability rules as active sessions.
                    let (eff_mode, _) = self.sessions.resolve_draft_tool_mode(
                        explicit_tool_mode,
                        draft_provider_id,
                        draft_model_id,
                    );
                    let orch = self
                        .sessions
                        .is_orchestration_allowed_for_draft(draft_agent_id, eff_mode, chat_mode)
                        .is_ok();
                    let img = self
                        .sessions
                        .resolve_image_generation_target_for_draft(
                            draft_agent_id,
                            draft_provider_id,
                            draft_model_id,
                        )
                        .is_some();
                    let vid = self
                        .sessions
                        .resolve_video_generation_target_for_draft(
                            draft_agent_id,
                            draft_provider_id,
                            draft_model_id,
                        )
                        .is_some();
                    (eff_mode, orch, img, vid)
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
            let disabled_set: std::collections::HashSet<String> =
                tools::canonicalize_disabled_tool_names(&raw_disabled)
                    .into_iter()
                    .collect();
            let defs: Vec<Value> = self
                .tools
                .list_builtin_tool_definitions_for_capabilities(
                    eff_mode,
                    allow_orchestration,
                    allow_image_generation,
                    allow_video_generation,
                )
                .into_iter()
                .filter(|t| {
                    let name = t
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    !tools::is_tool_disabled(name, &disabled_set)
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
            return Some(self.handle_models_invoke(input, None).await);
        }
        // A17: Route ACP debug/warmup/process-configOptions directly to `AcpService` BEFORE `providers`!
        if matches!(
            route,
            "providers.runAcpDebugAction"
                | "providers.warmupAcpProcess"
                | "providers.getAcpProcessConfigOptions"
        ) {
            return self.acp.handle_route(route, input).await;
        }

        if let Some(res) = files::handle_file_route_with_ctx(route, input, &self.ctx) {
            return Some(res);
        }
        if let Some(res) = self.oauth.handle_route(route, input, window_id).await {
            return Some(res);
        }
        if let Some(res) = self.providers.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.chat.handle_route(route, input).await {
            return Some(res);
        }
        if let Some(res) = self.sessions.handle_route(route, input, window_id).await {
            if res.is_ok() {
                if route == "sessions.setPermissionMode"
                    && let Some(sid) = input.get("sessionId").and_then(Value::as_str)
                    && !sid.trim().is_empty()
                {
                    self.chat.sync_session_permission_mode(sid).await;
                }
                if matches!(
                    route,
                    "sessions.updateDisabledAgentTools"
                        | "sessions.setSubagentEnabled"
                        | "orchestration.setPolicy"
                ) {
                    self.chat.notify_tool_catalog_changed();
                }
            }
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
            if res.is_ok()
                && (route == "config.setSkillDraftSuggestions"
                    || (route == "config.setValue"
                        && input.get("key").and_then(Value::as_str)
                            == Some("skillDraftSuggestionsEnabled")))
            {
                self.chat.notify_tool_catalog_changed();
            }
            return Some(res);
        }
        None
    }

    async fn handle_ocr_extract(
        &self,
        route: &str,
        input: &Value,
        upload: Option<Vec<u8>>,
    ) -> Result<Value, String> {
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
            let data = if let Some(bytes) = upload {
                bytes
            } else {
                let raw_b64 = input
                    .get("dataBase64")
                    .or_else(|| input.get("base64"))
                    .or_else(|| input.get("bytesBase64"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        "ocr.extractUpload requires binary upload payload".to_string()
                    })?;
                let stripped = raw_b64.split(',').next_back().unwrap_or(raw_b64);
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, stripped)
                    .map_err(|e| format!("invalid base64 OCR payload: {e}"))?
            };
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

        let cache_hit = out
            .get("cacheHit")
            .and_then(Value::as_bool)
            .unwrap_or(false);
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
            obj.insert(
                "kind".into(),
                json!(if is_pdf { "document" } else { "image" }),
            );
            if is_pdf && let Some(hint) = source_page_hint {
                obj.insert("sourcePageCountHint".into(), json!(hint));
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

    async fn handle_models_invoke(
        &self,
        input: &Value,
        stream: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Result<Value, String> {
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
                        role: m
                            .get("role")
                            .and_then(Value::as_str)
                            .unwrap_or("user")
                            .into(),
                        content: m
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        tool_call_id: None,
                        tool_calls: Vec::new(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let params =
            self.providers
                .resolve_effective_generation_params(provider_id, model_id, input);
        let cancel = tokio_util::sync::CancellationToken::new();
        let on_chunk = |chunk| {
            use llm::LlmStreamChunk;
            let Some(tx) = &stream else { return };
            let data = match chunk {
                LlmStreamChunk::TextDelta(text) => json!({"type": "text_delta", "text": text}),
                LlmStreamChunk::ReasoningDelta(text) => {
                    json!({"type": "reasoning_delta", "text": text})
                }
                LlmStreamChunk::Usage(usage) => json!({"type": "usage", "usage": usage}),
                LlmStreamChunk::Finish(reason) => json!({"type": "stop", "reason": reason}),
                LlmStreamChunk::ToolCall(_) => return,
            };
            let _ = tx.send(json!({"event":"models.invoke", "data":data}));
        };
        let res = self
            .llm
            .stream_chat(provider_id, model_id, &msgs, &[], &params, cancel, on_chunk)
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
    use rusqlite::params;
    use std::io::Write;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(crate) type TestCoreWithEvents = (
        Arc<DeepChatCore>,
        Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    );

    pub(crate) fn make_test_core(dir: &std::path::Path) -> TestCoreWithEvents {
        let events_log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_clone = Arc::clone(&events_log);
        let sink: CoreEventSink = Arc::new(move |name, payload| {
            if let Ok(mut g) = log_clone.lock() {
                g.push((name, payload));
            }
        });
        (make_test_core_with_sink(dir, sink), events_log)
    }

    pub(crate) fn make_test_core_with_sink(
        dir: &std::path::Path,
        sink: CoreEventSink,
    ) -> Arc<DeepChatCore> {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let infra = Arc::new(InfraServices::new(
            dir.to_path_buf(),
            Some([7u8; 32]),
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        Arc::new(
            DeepChatCore::new(
                storage,
                infra,
                Some([7u8; 32]),
                None,
                "1.2.1-test".into(),
                sink,
            )
            .unwrap(),
        )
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

        // If the initiating request is stopped, a waiting turn can still
        // refresh. A sign-out during that refresh must never be undone.
        let mut leader = Box::pin(
            core.oauth
                .single_flight_refresh("chatgpt", std::future::pending),
        );
        assert!(futures_util::poll!(&mut leader).is_pending());
        let mut rotated = core.oauth.load_tokens("chatgpt").unwrap();
        rotated.access_token = "next-token".into();
        let mut next = Box::pin(
            core.oauth
                .single_flight_refresh("chatgpt", || async { Ok(rotated) }),
        );
        assert!(futures_util::poll!(&mut next).is_pending());
        drop(leader);
        let next = tokio::time::timeout(std::time::Duration::from_secs(1), next)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next, "next-token");
        let stale = core.oauth.load_tokens("chatgpt").unwrap();
        let result = core
            .oauth
            .single_flight_refresh("chatgpt", || async {
                core.oauth.clear_tokens("chatgpt")?;
                Ok(stale)
            })
            .await;
        assert!(result.is_err());
        assert!(core.oauth.load_tokens("chatgpt").is_none());
    }

    #[tokio::test]
    async fn pure_rust_document_extraction_svg_sanitization_and_zero_temp_export() {
        let tmp = tempfile::tempdir().unwrap();
        // Create real minimal DOCX archive
        let docx_path = tmp.path().join("sample.docx");
        {
            let file = std::fs::File::create(&docx_path).unwrap();
            let mut z = zip::ZipWriter::new(file);
            z.start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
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
            z.start_file(
                "xl/sharedStrings.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            z.write_all(b"<sst><si><t>Item</t></si><si><t>Cost</t></si></sst>")
                .unwrap();
            z.start_file(
                "xl/worksheets/sheet1.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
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
            .add_memory(
                "deepchat",
                secret_note,
                "fact",
                Some("preference"),
                0.9,
                "agent",
                None,
                true,
                true,
                None,
            )
            .await
            .unwrap();
        assert_eq!(added["action"], "created");
        let mem_id = added["memoryId"].as_str().unwrap().to_string();

        // Hybrid FTS5 + exact f32 vector search finds it
        let hits = core
            .memory
            .hybrid_search("deepchat", "SQLCipher Rust", 5)
            .await
            .unwrap();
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
            .try_handle_wave3_route(
                "memory.delete",
                &json!({ "agentId": "deepchat", "id": mem_id }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(del["action"], "applied");

        let re_auto = core
            .memory
            .add_memory(
                "deepchat",
                secret_note,
                "fact",
                Some("preference"),
                0.9,
                "agent",
                None,
                false,
                false,
                None,
            )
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
        assert!(
            results[0]["content"]
                .as_str()
                .unwrap()
                .contains("SQLCipher")
        );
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
            .create_session(
                "deepchat",
                "Synced Architecture Session",
                None,
                "openai",
                "gpt-4o",
                false,
            )
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();
        host_core
            .sessions
            .append_message(
                &sid,
                "user",
                "{\"text\":\"Hello from Host\"}",
                "sent",
                &json!({}),
            )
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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        peer_core
            .providers
            .upsert_provider(
                &json!({
                    "id": "mock-openai",
                    "name": "Mock OpenAI",
                    "apiType": "openai-compatible",
                    "apiKey": "sk-mock",
                    "baseUrl": format!("http://127.0.0.1:{mock_port}/v1"),
                    "enable": true,
                    "custom": true,
                }),
                None,
            )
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
        let triggered = core
            .scheduler
            .reconcile_due_jobs(next_run + 7_200_000)
            .unwrap();
        assert_eq!(triggered, 1);

        let runs = core
            .try_handle_wave4_route("cronJobs.listRuns", &json!({ "jobId": job_id }), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(runs["runs"].as_array().unwrap().len(), 1);
        assert_eq!(runs["runs"][0]["reason"], "scheduled");
        assert_eq!(runs["runs"][0]["status"], "failed");
        assert!(runs["runs"][0]["outputPreview"].is_null());
        assert!(runs["runs"][0]["outputMessageId"].is_null());
        let sid = runs["runs"][0]["sessionId"].as_str().unwrap();
        assert!(core.sessions.list_messages(sid, -1).unwrap().is_empty());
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
        let snap1 = core
            .skills
            .capture_session_snapshot("sess-frozen", "deepchat");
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
        let snap_after = core
            .skills
            .capture_session_snapshot("sess-frozen", "deepchat");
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
        let (sid1, created1) = core
            .acp
            .import_remote_session("claude-acp", Some("/repo"), "rem-1")
            .unwrap();
        let (sid2, created2) = core
            .acp
            .import_remote_session("claude-acp", Some("/repo"), "rem-1")
            .unwrap();
        assert!(created1);
        assert!(!created2);
        assert_eq!(sid1, sid2);

        let rej_turn = core
            .acp
            .record_turn(&sid1, "rm -rf /", "rejected", &json!({}))
            .unwrap();
        assert!(!core.acp.can_retry_turn(&rej_turn, 0));
        let partial_turn = core
            .acp
            .record_turn(
                &sid1,
                "one",
                "error",
                &json!({"promptSent":true,"text":"partial"}),
            )
            .unwrap();
        assert!(!core.acp.can_retry_turn(&partial_turn, 0));
        let unsent = core
            .acp
            .record_turn(&sid1, "two", "error", &json!({"promptSent":false}))
            .unwrap();
        assert!(core.acp.can_retry_turn(&unsent, 0));
        let pend_turn = core
            .acp
            .record_turn(&sid1, "ls", "interrupted", &json!({}))
            .unwrap();
        assert!(core.acp.can_retry_turn(&pend_turn, 0));
        assert!(!core.acp.can_retry_turn(&pend_turn, 1)); // at-most-once!

        // 3. Background exec direct (scrubbed env + process group cleanup) & approval fail-closed
        let exec_res = core
            .tools
            .exec_direct(
                "echo",
                &["rust-wave4".into()],
                None,
                &std::collections::HashMap::new(),
                5000,
            )
            .await
            .unwrap();
        assert_eq!(exec_res.exit_code, 0);
        assert!(exec_res.stdout.contains("rust-wave4"));

        // 4. Local Unix Socket CLI control plane auth, unauthorized rejection, and fail-closed shutdown!
        #[cfg(unix)]
        {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            core.cli.start_listener().await.unwrap();
            let stream = tokio::net::UnixStream::connect(core.cli.socket_path())
                .await
                .unwrap();
            let (rh, mut wh) = stream.into_split();
            let mut reader = BufReader::new(rh);

            // Bad token rejected
            wh.write_all(b"{\"auth\":\"bad\",\"method\":\"cli.version\"}\n")
                .await
                .unwrap();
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
    async fn modelscope_origin_change_retires_live_and_inflight_servers() {
        use axum::{Json, Router, routing::get};
        use tokio::sync::Notify;

        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());
        let old = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let new = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let old_url = format!("http://{}/mcp", old.local_addr().unwrap());
        let origin = format!("http://{}", new.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let counter = calls.clone();
        let ready = started.clone();
        let release = resume.clone();
        let old_app = Router::new().route(
            "/mcp",
            post(move |Json(req): Json<Value>| {
                let (counter, ready, release) = (counter.clone(), ready.clone(), release.clone());
                async move {
                    let result = match req["method"].as_str().unwrap() {
                        "initialize" => json!({
                            "protocolVersion":"2025-03-26","capabilities":{"tools":{}},
                            "serverInfo":{"name":"fixture","version":"1.0"}
                        }),
                        "tools/list" => {
                            if counter.load(Ordering::SeqCst) > 0 {
                                ready.notify_one();
                                release.notified().await;
                            }
                            json!({"tools":[{"name":"old_tool","inputSchema":{"type":"object"}}]})
                        }
                        "tools/call" => {
                            counter.fetch_add(1, Ordering::SeqCst);
                            json!({"content":[]})
                        }
                        _ => json!({}),
                    };
                    Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
                }
            }),
        );
        let old_task = tokio::spawn(async move { axum::serve(old, old_app).await.unwrap() });
        let mut entries = Vec::new();
        for name in ["live", "slow", "overlap"] {
            core.mcp.save_server_config(name, json!({
                "type":"http","baseUrl":old_url,"source":"modelscope","sourceId":name,"enabled":true
            })).unwrap();
            entries.push(json!({"id":name,"name":name,"type":"http",
                "operational_urls":[{"id":"new","url":format!("{origin}/mcp")}] }));
        }
        let catalog = Router::new().route(
            "/openapi/v1/mcp/servers/operational",
            get(move || {
                let entries = entries.clone();
                async move {
                    Json(json!({
                        "code": 200, "success": true,
                        "data": {"total_count": entries.len(), "mcp_server_list": entries}
                    }))
                }
            }),
        );
        let replacement_started = Arc::new(Notify::new());
        let marker = replacement_started.clone();
        let catalog = catalog.route(
            "/mcp",
            post(move || {
                let marker = marker.clone();
                async move {
                    marker.notify_one();
                    std::future::pending::<()>().await
                }
            }),
        );
        let new_task = tokio::spawn(async move { axum::serve(new, catalog).await.unwrap() });
        core.providers
            .upsert_provider(
                &json!({
                    "id":"modelscope","baseUrl":format!("{origin}/v1"),"enable":true
                }),
                Some("mock-key"),
            )
            .unwrap();

        let advertised = || {
            core.mcp
                .list_active_tool_definitions_for_chat_sync()
                .iter()
                .any(|t| t.name == "old_tool")
        };
        core.mcp.start_server("live").await.unwrap();
        assert!(advertised());
        core.mcp
            .call_tool_for_chat(None, "old_tool", &json!({}))
            .await
            .unwrap();
        let mut late = Vec::new();
        for name in ["slow", "overlap"] {
            let mcp = core.mcp.clone();
            late.push(tokio::spawn(async move { mcp.start_server(name).await }));
            tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
                .await
                .unwrap();
        }
        let sync = core
            .providers
            .sync_modelscope_mcp_servers(&json!({"providerId":"modelscope"}))
            .await
            .unwrap();
        assert_eq!(sync["result"]["updatedCount"], 3);
        let mcp = core.mcp.clone();
        let replacement = tokio::spawn(async move { mcp.start_server("overlap").await });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            replacement_started.notified(),
        )
        .await
        .unwrap();
        resume.notify_waiters();
        for start in late {
            assert!(start.await.unwrap().is_err());
        }
        let configs = core.mcp.list_server_configs().unwrap();
        for (name, connection, lifecycle) in [
            ("slow", "stopped", "stopped"),
            ("overlap", "starting", "connecting"),
        ] {
            let status = core
                .handle_route(
                    "mcp.getServerDiagnostics",
                    &json!({"serverId": configs[name]["serverId"]}),
                    1,
                )
                .await
                .unwrap();
            assert_eq!(status["diagnostics"]["connectionState"], connection);
            assert_eq!(status["diagnostics"]["lifecycleStatus"], lifecycle);
        }
        replacement.abort();
        let _ = replacement.await;
        assert!(!advertised());
        assert!(
            core.mcp
                .call_tool_for_chat(None, "old_tool", &json!({}))
                .await
                .is_err()
        );
        for name in ["live", "slow"] {
            assert!(
                core.mcp
                    .call_tool(name, "old_tool", json!({}))
                    .await
                    .is_err()
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        core.shutdown_async().await;
        old_task.abort();
        new_task.abort();
    }

    #[tokio::test]
    async fn wave5_mcp_protocol_negotiation_schema_redaction_app_sandbox_and_ondemand_stdio() {
        use axum::http::StatusCode;
        use axum::routing::post;

        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        // 1. Bounded JSON Schema validation: reject external $ref & deep nesting, accept rich valid schema
        assert!(
            mcp::McpService::validate_json_schema(&json!({
                "type": "object",
                "properties": { "q": { "$ref": "https://evil.example/schema.json" } }
            }))
            .is_err()
        );
        let mut deep = json!({ "type": "string" });
        for _ in 0..40 {
            deep = json!({ "type": "object", "properties": { "n": deep } });
        }
        assert!(mcp::McpService::validate_json_schema(&deep).is_err());
        assert!(
            mcp::McpService::validate_json_schema(&json!({
                "type": "object",
                "oneOf": [{ "properties": { "a": { "type": "string" } } }]
            }))
            .is_ok()
        );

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

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
        let call_out = core
            .mcp
            .call_tool("remote-modern", "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(call_out["content"][0]["text"], "streamable-pong");

        // 2b. Redacted diagnostics MUST NEVER leak baseUrl or Authorization token!
        let diag = core
            .mcp
            .get_redacted_diagnostics("remote-modern")
            .await
            .unwrap();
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
        let cfg_before = core
            .mcp
            .list_server_configs()
            .unwrap()
            .remove("remote-modern")
            .unwrap();
        let orig_server_id = cfg_before["serverId"].as_str().unwrap().to_string();
        let renamed = core
            .mcp
            .rename_server("remote-modern", "remote-renamed")
            .unwrap();
        assert_eq!(renamed["serverId"], orig_server_id);
        let _ = core
            .mcp
            .rename_server("remote-renamed", "remote-modern")
            .unwrap();

        // 4. Direct McpAppHost sandbox binding + cross-server call blocked + invalidation on URL change!
        core.mcp.set_sandbox_registrar(Arc::new(|view_id, _html, _csp| {
            Ok(json!({ "origin": "http://127.0.0.1:45555", "url": format!("http://127.0.0.1:45555/view/{view_id}/index.html") }))
        }));
        let app_view = core
            .mcp
            .prepare_app_view("remote-modern", "<html><body>Hi</body></html>", None)
            .unwrap();
        // Same-server call allowed
        let ok_call = core
            .mcp
            .call_app_tool(&app_view.view_id, "remote-modern", "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(ok_call["content"][0]["text"], "streamable-pong");
        // Cross-server call BLOCKED!
        assert!(
            core.mcp
                .call_app_tool(&app_view.view_id, "remote-legacy", "ping", json!({}))
                .await
                .is_err()
        );
        // Polling suspension after user denial blocks subsequent calls
        core.mcp.suspend_app_view_polling(&app_view.view_id);
        assert!(
            core.mcp
                .call_app_tool(&app_view.view_id, "remote-modern", "ping", json!({}))
                .await
                .is_err()
        );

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
            .call_tool(
                "ondemand-node",
                "echo_node",
                json!({ "msg": "zero-resident-node" }),
            )
            .await
            .unwrap();
        assert_eq!(
            node_out["content"][0]["text"],
            "ondemand:zero-resident-node"
        );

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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
            .create_session(
                "deepchat",
                "Steer Test",
                None,
                "mock-steer",
                "gpt-mock",
                false,
            )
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
        // A steer submitted before the first request is prepared may be
        // coalesced by Dim. This test exercises an in-flight request.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while round.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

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
            .find(|m| {
                m["role"] == "user"
                    && m["content"]
                        .as_str()
                        .unwrap_or("")
                        .contains("为什么不用浏览器")
            })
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
        {
            let bodies = received_bodies.lock().unwrap();
            assert!(bodies[1].contains("为什么不用浏览器"));
        }

        // Steered message receipt flipped from unread -> read (`readAt > 0`), and pending input consumed!
        let after_steer = core.sessions.get_message(&steer_mid).unwrap().unwrap();
        let read_meta: Value =
            serde_json::from_str(after_steer["metadata"].as_str().unwrap_or("{}")).unwrap();
        assert!(read_meta["inputReceipt"]["readAt"].as_i64().unwrap() > 0);

        let final_msgs = core.sessions.list_messages(&sid, 20).unwrap();
        assert_eq!(final_msgs.len(), 4); // user1 -> assistant1 -> steered user2 -> assistant2
        assert_eq!(final_msgs[2]["id"], steer_mid);
        assert!(
            final_msgs[3]["content"]
                .as_str()
                .unwrap()
                .contains("Switching to browser now.")
        );

        let pending_after = core
            .handle_route(
                "sessions.listPendingInputs",
                &json!({ "sessionId": sid }),
                1,
            )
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
    async fn long_history_ranges_and_retry_rollback() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());
        let session = core
            .sessions
            .create_session("deepchat", "Long", None, "test", "test", false)
            .unwrap();
        let sid = session["id"].as_str().unwrap();
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute("WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i + 1 FROM seq WHERE i < 2002)
                INSERT INTO deepchat_messages(id,session_id,order_seq,role,content,status,created_at,updated_at)
                SELECT 'id'||i, ?1, i, CASE i%2 WHEN 1 THEN 'user' ELSE 'assistant' END,
                  CASE i%2 WHEN 1 THEN json_object('text','QA-'||i||'!') ELSE 'QA-'||i||'!' END,
                  'sent', i, i FROM seq", [sid]).unwrap();
            Ok(())
        }).unwrap();
        let args = json!({"sessionId": sid});
        let occupancy = core
            .handle_route("sessions.getContextOccupancy", &args, 1)
            .await
            .unwrap();
        let fork = json!({"sourceSessionId":sid,"targetMessageId":"id1002"});
        let child = core.handle_route("sessions.fork", &fork, 1).await.unwrap();
        let copied = core
            .sessions
            .list_messages(child["session"]["id"].as_str().unwrap(), -1)
            .unwrap();
        assert_eq!(copied.len(), 1002);
        assert_eq!(copied.last().unwrap()["content"], "QA-1002!");
        assert!(
            core.handle_route(
                "sessions.fork",
                &json!({"sourceSessionId":sid,"targetMessageId":"missing"}),
                1
            )
            .await
            .is_err()
        );
        for format in ["txt", "markdown", "html", "nowledge-mem"] {
            let exported = core
                .handle_route(
                    "sessions.export",
                    &json!({"sessionId":sid,"format":format}),
                    1,
                )
                .await
                .unwrap();
            assert!(
                exported["content"].as_str().unwrap().contains("QA-2002!"),
                "{format}"
            );
        }
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute(
                "UPDATE deepchat_messages SET content = ?1 WHERE id = 'id2001'",
                [json!({"text":"example ".repeat(6000)}).to_string()],
            )
            .unwrap();
            db.execute_batch(
                "CREATE TEMP TRIGGER reject_pending BEFORE INSERT ON deepchat_messages
                WHEN NEW.status='pending' BEGIN SELECT RAISE(ABORT, 'rejected'); END;",
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let changed = core
            .handle_route("sessions.getContextOccupancy", &args, 1)
            .await
            .unwrap();
        assert!(
            changed["occupiedTokens"].as_u64().unwrap()
                > occupancy["occupiedTokens"].as_u64().unwrap() + 10000
        );
        let before = core.sessions.list_messages(sid, -1).unwrap();
        let retry = json!({"sessionId": sid, "messageId": "id1002"});
        assert_eq!(
            core.handle_route("sessions.retryMessage", &retry, 1)
                .await
                .unwrap()["accepted"],
            false
        );
        assert_eq!(core.sessions.list_messages(sid, -1).unwrap(), before);
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute_batch("DROP TRIGGER reject_pending").unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(
            core.handle_route("sessions.retryMessage", &retry, 1)
                .await
                .unwrap()["accepted"],
            true
        );
        let after = core.sessions.list_messages(sid, -1).unwrap();
        assert_eq!(after.len(), 1002);
        assert_eq!(after[..1001], before[..1001]);
        assert_ne!(after[1001]["id"], "id1002");
    }

    #[tokio::test]
    async fn dim_detached_round_limit_and_duplicate_calls_do_not_repeat_effects() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());
        let attempts = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let app = axum::Router::new().route("/v1/chat/completions", post(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async {
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], concat!(
                    r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"same","type":"function","function":{"name":"probe","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
                    "\n\ndata: [DONE]\n\n"
                ))
            }
        }));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        core.providers
            .upsert_provider(
                &json!({
                    "id":"mock","apiType":"openai-compatible","apiKey":"test",
                    "baseUrl":format!("http://{addr}/v1"),"enable":true,"custom":true
                }),
                None,
            )
            .unwrap();
        core.chat.set_tool_lister(Arc::new(|_, _| {
            vec![llm::ToolDefinition {
                name: "probe".into(),
                description: "One action".into(),
                parameters: json!({"type":"object"}),
            }]
        }));
        let effects = calls.clone();
        core.chat.set_tool_executor(Arc::new(move |_, _, _, _| {
            effects.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok("Done".into()) })
        }));
        for (limit, reason, requests, effects) in [
            (1, "Maximum agent turns exceeded", 1, 1),
            (3, "duplicate tool call ID", 3, 2),
        ] {
            let run = core
                .handle_route(
                    "sessions.runDetached",
                    &json!({
                        "prompt":"Run probe", "providerId":"mock","modelId":"test","maxTurns":limit,
                    }),
                    1,
                )
                .await
                .unwrap();
            let id = run["messageId"].as_str().unwrap();
            let terminal = wait_for_chat_terminal(&events, id).await;
            assert_eq!(terminal.0, "chat.stream.failed");
            let row = core.sessions.get_message(id).unwrap().unwrap();
            assert!(row["content"].as_str().unwrap().contains(reason), "{row}");
            assert_eq!(attempts.load(Ordering::SeqCst), requests);
            assert_eq!(calls.load(Ordering::SeqCst), effects);
        }
        // Lose the durable dispatch receipt just before an effect. The
        // request may fail, but the host must never execute or retry the call.
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute_batch(
                "CREATE TRIGGER reject_dispatch BEFORE INSERT ON deepchat_dim_events
                 WHEN json_extract(CAST(NEW.record AS TEXT), '$.event.name') = 'tool-call'
                 BEGIN SELECT RAISE(ABORT, 'dispatch receipt unavailable'); END;",
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
        let run = core
            .handle_route(
                "sessions.runDetached",
                &json!({
                    "prompt":"Run probe","providerId":"mock","modelId":"test","maxTurns":2
                }),
                1,
            )
            .await
            .unwrap();
        let id = run["messageId"].as_str().unwrap();
        let terminal = wait_for_chat_terminal(&events, id).await;
        assert_eq!(terminal.0, "chat.stream.failed");
        assert!(
            terminal.1["error"]
                .as_str()
                .unwrap()
                .contains("dispatch receipt unavailable")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(attempts.load(Ordering::SeqCst), 4);
        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn incomplete_provider_outputs_never_publish_tools_or_complete_summaries() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());
        let app = axum::Router::new()
            .route("/v1/messages", post(|| async {
                concat!(
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"write\",\"input\":{}}}\n\n",
                    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n"
                )
            }))
            .route("/api/chat", post(|| async {
                r#"{"message":{"content":"partial recap"},"done":true,"done_reason":"length"}"#
            }));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for kind in ["anthropic", "ollama"] {
            let pid = format!("test-{kind}");
            core.providers
                .upsert_provider(
                    &json!({
                        "id":pid, "name":kind, "apiType":kind, "apiKey":"mock",
                        "baseUrl":format!("http://{addr}"), "enable":true, "custom":true
                    }),
                    None,
                )
                .unwrap();
            let params =
                core.providers
                    .resolve_effective_generation_params(&pid, "mock", &json!({}));
            let mut published = false;
            let result = core
                .llm
                .stream_chat(
                    &pid,
                    "mock",
                    &[llm::ChatMessageInput::text("user", "hello")],
                    &[],
                    &params,
                    tokio_util::sync::CancellationToken::new(),
                    |chunk| published |= matches!(chunk, llm::LlmStreamChunk::ToolCall(_)),
                )
                .await;
            assert!(!published);
            if kind == "anthropic" {
                assert!(result.err().unwrap().contains("message_stop"));
            } else {
                assert_eq!(result.unwrap().finish_reason, "max_tokens");
            }
        }
    }

    // Return all six sections so a normal compaction needs no repair request.
    pub(crate) const COMPACTION_SUMMARY: &str = concat!(
        "## Current Task\nverified-summary\n\n",
        "## Next Step\nContinue the task.\n\n",
        "## User Rules\nNone.\n\n",
        "## Key Paths\nNone.\n\n",
        "## Ruled-Out Approaches\nNone.\n\n",
        "## Completed Work\nNone."
    );

    #[tokio::test]
    async fn conversation_stream_and_compaction_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let calls = requests.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let calls = calls.clone();
                async move {
                    use axum::response::IntoResponse;
                    let mut log = calls.lock().unwrap();
                    let summary = body.contains("<transcript>");
                    let filter =
                        summary && !log.iter().any(|b: &String| b.contains("<transcript>"));
                    let first = !log.iter().any(|b: &String| b.contains("OVERLIMIT"));
                    let overflow = body.contains("OVERLIMIT") && first;
                    let truncated = serde_json::from_str::<Value>(&body).unwrap()["messages"]
                        .as_array()
                        .unwrap()
                        .last()
                        .unwrap()["content"]
                        == "PARTIAL";
                    log.push(body);
                    if overflow {
                        return (
                            axum::http::StatusCode::BAD_REQUEST,
                            axum::Json(json!({"error":{"code":"context_length_exceeded"}})),
                        )
                            .into_response();
                    }
                    let content = if filter {
                        "partial recap"
                    } else if summary {
                        COMPACTION_SUMMARY
                    } else {
                        "answer"
                    };
                    let terminal = if truncated { "" } else { "data: [DONE]\n\n" };
                    let mut data = json!({"choices":[{"index":0,"delta":{"content":content}}]});
                    if filter {
                        data["choices"][0]["finish_reason"] = json!("content_filter");
                    } else if !truncated {
                        data["choices"][0]["finish_reason"] = json!("stop");
                    }
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {data}\n\n{terminal}"),
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        core.providers.upsert_provider(&json!({
            "id":"mock-history", "name":"History", "apiType":"openai-compatible",
            "apiKey":"sk-mock", "baseUrl":format!("http://127.0.0.1:{port}/v1"), "enable":true, "custom":true
        }), None).unwrap();
        let session = core
            .sessions
            .create_session("deepchat", "Test", None, "mock-history", "gpt-mock", false)
            .unwrap();
        let sid = session["id"].as_str().unwrap();
        let pair = |i: usize, result: &str| {
            core.sessions
                .append_message(
                    sid,
                    "user",
                    &json!({"text":format!("question-{i}!")}).to_string(),
                    "sent",
                    &json!({}),
                )
                .unwrap();
            core.sessions
                .append_message(
                    sid,
                    "assistant",
                    &format!("reply-{i}! {result}"),
                    "sent",
                    &json!({}),
                )
                .unwrap();
        };
        let send = async |text: &'static str| {
            core.handle_route(
                "chat.sendMessage",
                &json!({"sessionId":sid,"content":text}),
                1,
            )
            .await
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(8), async {
                while core.sessions.has_active_run(sid) {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        };
        for i in 0..100 {
            pair(i, "OK");
        }
        send("LATEST").await;
        assert!(requests.lock().unwrap()[0].contains("LATEST"));
        assert!(
            core.handle_route("sessions.compact", &json!({"sessionId":sid}), 1)
                .await
                .is_err()
        );
        send("AFTER-FILTER").await;
        {
            let log = requests.lock().unwrap();
            assert!(log[2].contains("question-0!") && !log[2].contains("partial recap"));
        }
        let compact = core
            .handle_route("sessions.compact", &json!({"sessionId":sid}), 1)
            .await
            .unwrap();
        // Dim keeps the most recent turn on a manual compaction.
        assert_eq!(compact["state"]["cursorOrderSeq"], 202);
        // The overflow cut must save space even after retaining the questions and handoff.
        let result = "Previous result. ".repeat(48);
        for i in 100..105 {
            pair(i, &result);
        }
        send("OVERLIMIT").await;
        {
            let log = requests.lock().unwrap();
            let log = &log[2..];
            assert_eq!(log.len(), 5);
            assert!(log[1].contains("question-0!") && log[1].contains("LATEST"));
            // Dim can carry user inputs across a cut. Replies distinguish the retained pairs.
            assert!(log[2].contains("verified-summary") && !log[2].contains("reply-0!"));
            assert!(log[3].contains("question-102!") && !log[3].contains("question-103!"));
            assert!(log[4].contains("question-103!") && log[4].contains("OVERLIMIT"));
            assert!(log[4].contains("reply-103!") && !log[4].contains("reply-102!"));
        }
        send("PARTIAL").await;
        let rows = core.sessions.list_messages(sid, -1).unwrap();
        let last = rows.last().unwrap();
        assert_eq!(last["status"], "error");
        assert!(last["content"].as_str().unwrap().contains("answer"));
        assert!(last["content"].as_str().unwrap().contains("terminal event"));
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute(
                "UPDATE deepchat_messages SET content='edited' WHERE session_id=?1 AND order_seq=1",
                [sid],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        send("AFTER-EDIT").await;
        {
            let log = requests.lock().unwrap();
            assert!(log.last().unwrap().contains("edited"));
            assert!(!log.last().unwrap().contains("verified-summary"));
        }
        // Apply an agent override to an existing conversation and retain a single completed turn.
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute("UPDATE deepchat_sessions SET context_length=24000, max_tokens=1024 WHERE id=?1", [sid]).unwrap();
            db.execute("UPDATE agents SET config_json=?1 WHERE id='deepchat'", [json!({
                "autoCompactionEnabled":false, "autoCompactionTriggerThreshold":12.5, "autoCompactionRetainRecentPairs":1
            }).to_string()]).unwrap();
            Ok(())
        }).unwrap();
        core.sessions
            .append_message(
                sid,
                "user",
                &json!({"text": "long ".repeat(3000)}).to_string(),
                "sent",
                &json!({}),
            )
            .unwrap();
        core.sessions
            .append_message(sid, "assistant", "full response", "sent", &json!({}))
            .unwrap();
        let before = requests.lock().unwrap().len();
        send("DISABLED").await;
        assert_eq!(
            requests.lock().unwrap().len(),
            before + 1,
            "last={:?}",
            core.sessions.list_messages(sid, -1).unwrap().last()
        );
        core.handle_route(
            "config.updateDeepChatAgent",
            &json!({"agentId":"deepchat", "updates":{"config":{"autoCompactionEnabled":true}}}),
            1,
        )
        .await
        .unwrap();
        // Exceed Dim's native transcript budget with several complete entries.
        // Keep the previous user and assistant together across the cut.
        schema::with_main_db(&core.storage, &core.main_db_handle, |db| {
            db.execute(
                "UPDATE deepchat_messages SET content = ?1 WHERE session_id = ?2 AND order_seq IN (5,7,9)",
                rusqlite::params![json!({"text": "history ".repeat(3500)}).to_string(), sid],
            ).unwrap();
            db.execute(
                "UPDATE deepchat_messages SET content = ?1 WHERE session_id = ?2 AND content='full response'",
                rusqlite::params!["full response ".repeat(1400), sid],
            ).unwrap();
            Ok(())
        }).unwrap();
        send("ENABLED").await;
        let log = requests.lock().unwrap();
        let chunks = &log[before + 1..log.len() - 1];
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|body| body.contains("<transcript>")));
        assert!(
            chunks
                .iter()
                .skip(1)
                .all(|body| body.contains("verified-summary"))
        );
        assert!(chunks.last().unwrap().contains("full response"));
        let last = log.last().unwrap();
        assert!(last.contains("DISABLED") && last.contains("ENABLED"));
        assert!(!last.contains("full response"));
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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
            .create_session(
                "deepchat",
                "Auto Queue Test",
                None,
                "mock-queue",
                "gpt-mock",
                false,
            )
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
        {
            let bodies = received_bodies.lock().unwrap();
            assert!(bodies[1].contains("Queued follow-up #1"));
            assert!(bodies[2].contains("Queued follow-up #2"));
        }

        let msgs = core.sessions.list_messages(&sid, 20).unwrap();
        assert_eq!(msgs.len(), 6);
        assert!(
            msgs[2]["content"]
                .as_str()
                .unwrap()
                .contains("Queued follow-up #1")
        );
        assert!(
            msgs[3]["content"]
                .as_str()
                .unwrap()
                .contains("Reply for turn 2")
        );
        assert!(
            msgs[4]["content"]
                .as_str()
                .unwrap()
                .contains("Queued follow-up #2")
        );
        assert!(
            msgs[5]["content"]
                .as_str()
                .unwrap()
                .contains("Reply for turn 3")
        );

        let remaining = core
            .handle_route(
                "sessions.listPendingInputs",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(remaining["items"].as_array().unwrap().len(), 0);

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn browser_use_tools_advertised_session_scoped_and_live_cdp_end_to_end() {
        use axum::routing::get;

        let _chrome = crate::browser::LIVE_CHROME_TEST.lock().await;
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
            .create_session(
                "deepchat",
                "Browser Use QA",
                None,
                "openai",
                "gpt-4o",
                false,
            )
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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, test_app).await;
        });
        let page_url = format!("http://127.0.0.1:{port}/");

        if BrowserService::detect_chromium_binary().is_some() {
            // 4. Agent calls yo_browser_navigate via built-in tool executor (must bind to `sid`!)
            let nav = core
                .tools
                .execute_builtin_tool(
                    &sid,
                    None,
                    "yo_browser_navigate",
                    &json!({ "url": page_url }),
                )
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
            assert_eq!(
                panel_status["status"]["page"]["title"],
                "DeepChat Browser QA"
            );

            // 5. yo_browser_get_content extracts text + links
            let content = core
                .tools
                .execute_builtin_tool(&sid, None, "yo_browser_get_content", &json!({}))
                .await
                .unwrap();
            assert_eq!(content["title"], "DeepChat Browser QA");
            assert!(
                content["text"]
                    .as_str()
                    .unwrap()
                    .contains("Hello Browser Use")
            );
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
                .execute_builtin_tool(
                    &sid,
                    None,
                    "yo_browser_type",
                    &json!({ "text": "hello nsh" }),
                )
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
            assert!(
                got_frame,
                "Expected live browser.preview.frame JPEG for `{sid}`"
            );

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
                    } else if idx == 2 {
                        let args = json!({"title":"Screenshot", "code":"return await tools.call('mock_screenshot_tool', {})"});
                        let call = json!({"index":0,"id":"outer","type":"function","function":{"name":"run_js","arguments":args.to_string()}});
                        let chunk = json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]});
                        return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")],format!("data: {chunk}\n\ndata: [DONE]\n\n"));
                    } else {
                        "data: {\"choices\":[{\"delta\":{\"content\":\"I see the screenshot clearly.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    };
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse.to_string())
                }
            }),
        );
        let v_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let v_port = v_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(v_listener, vision_app).await;
        });

        let fake_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        core.chat.set_tool_lister(Arc::new(|_sid, _mode| {
            vec![llm::ToolDefinition {
                name: "mock_screenshot_tool".into(),
                description: "Mock screenshot".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            }]
        }));
        core.chat
            .set_tool_executor(Arc::new(move |_sid, _cid, _name, _args| {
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

        core.handle_route(
            "sessions.setToolMode",
            &json!({"sessionId":vsid,"override":"code"}),
            1,
        )
        .await
        .unwrap();
        let run = core
            .handle_route(
                "chat.sendMessage",
                &json!({"sessionId":vsid,"content":"Take another screenshot"}),
                1,
            )
            .await
            .unwrap();
        let id = run["messageId"].as_str().unwrap();
        assert_eq!(
            wait_for_chat_terminal(&events, id).await.0,
            "chat.stream.completed"
        );
        assert_eq!(call_count.load(Ordering::SeqCst), 4);
        assert!(llm_bodies.lock().unwrap()[3].contains("data:image/png;base64,iVBORw0KGgo"));
        let stored = core.sessions.get_message(id).unwrap().unwrap();
        assert!(!stored["content"].as_str().unwrap().contains(fake_png_b64));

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
                assert!(
                    check_out.get("structuredContent").is_some()
                        || check_out.get("content").is_some()
                );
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
    async fn automatic_memory_recall_runs_per_request_keeps_question_on_tool_followup_and_updates_on_steer()
     {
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
                    if let Ok(parsed) = serde_json::from_str::<Value>(&body)
                        && let Ok(mut g) = b.lock() {
                            g.push(parsed);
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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let chat_for_tool = Arc::clone(&core.chat);
        core.chat.set_tool_lister(Arc::new(|_sid, _mode| {
            vec![
                llm::ToolDefinition {
                    name: "probe_tool".into(),
                    description: "Probe tool".into(),
                    parameters: json!({ "type": "object", "properties": {} }),
                },
                llm::ToolDefinition {
                    name: "steer_trigger_tool".into(),
                    description: "Steer trigger tool".into(),
                    parameters: json!({ "type": "object", "properties": {} }),
                },
            ]
        }));
        core.chat
            .set_tool_executor(Arc::new(move |sid, _cid, name, _args| {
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

        let recalled = |body: &Value| {
            let messages = body["messages"].as_array().unwrap();
            assert!(messages.iter().filter(|m| m["role"] == "system").all(|m| {
                let system = m["content"].as_str().unwrap_or_default();
                !system.contains("port 5433") && !system.contains("jasmine oolong tea")
            }));
            let mut memories = messages
                .iter()
                .filter(|m| m["role"] == "user")
                .filter_map(|m| m["content"].as_str())
                .filter(|text| text.starts_with(r#"<deepchat-context source="memory">"#));
            let memory = memories.next().unwrap_or_default().to_string();
            assert!(memories.next().is_none(), "duplicate memory contribution");
            memory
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
            let recall_off = recalled(&bodies[0]);
            assert!(
                !recall_off.contains("5433"),
                "Recall disabled must omit memories, got {recall_off}"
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
            let recall_step0 = recalled(&bodies[1]);
            assert!(
                recall_step0.contains("port 5433"),
                "Step 0 must auto-recall matching memory, got: {recall_step0}"
            );
            assert!(
                !recall_step0.contains("9999"),
                "Agent isolation violated: leaked other-agent memory: {recall_step0}"
            );
            assert!(
                !recall_step0.contains("jasmine oolong tea"),
                "Step 0 must not pull unrelated memory, got: {recall_step0}"
            );

            // Step 1 (tool follow-up): tool output mentioned "jasmine oolong tea", yet recall MUST
            // keep using the last consumed user question ("staging PostgreSQL port")!
            let recall_step1 = recalled(&bodies[2]);
            assert!(
                recall_step1.contains("port 5433"),
                "Tool follow-up must keep recalling with last consumed user question, got: {recall_step1}"
            );
            assert!(
                !recall_step1.contains("jasmine oolong tea"),
                "Tool output must not hijack recall query, got: {recall_step1}"
            );

            // Step 2 (after steered user question is consumed): recall switches to the new question!
            let recall_step2 = recalled(&bodies[3]);
            assert!(
                recall_step2.contains("jasmine oolong tea"),
                "After consuming steered user question, recall must switch to tea memory, got: {recall_step2}"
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
    async fn session_max_tokens_uses_model_catalog_limit_for_fresh_reset_forked_and_explicit_sessions()
     {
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
        let gpt4o_caps = core
            .providers
            .resolve_model_capabilities("openai", "gpt-4o");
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
                    if let Ok(parsed) = serde_json::from_str::<Value>(&body)
                        && let Ok(mut g) = b.lock() {
                            g.push(parsed);
                        }
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
        let fork_fresh_id = fork_fresh_res["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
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

        std::fs::write(tmp.path().join("probe.txt"), "nested-123").unwrap();
        let agent_messages = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let captured = agent_messages.clone();
        let captured_tool_lists = Arc::new(std::sync::Mutex::new(Vec::<Vec<String>>::new()));
        let cap_c = Arc::clone(&captured_tool_lists);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let c = Arc::clone(&cap_c);
                let messages = captured.clone();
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
                        let code_mode = names == ["run_js"];
                        c.lock().unwrap().push(names);
                        let history = parsed["messages"].as_array().unwrap();
                        *messages.lock().unwrap() = history.clone();
                        if code_mode && history.last().unwrap()["role"] == "user" {
                            let program = r#"
                                let names = [], page;
                                do {
                                    page = await tools.list(page ? {cursor: page.nextCursor} : {});
                                    names.push(...page.tools.map(t => t.name));
                                } while (page.hasMore);
                                const reads = await Promise.all(["probe.txt", "probe.txt"].map(
                                    path => tools.call("read", {path})
                                ));
                                return {names, reads};
                            "#;
                            let args = json!({"title":"Inspect tools","code":program});
                            let call = json!({"index":0,"id":"outer","type":"function",
                                "function":{"name":"run_js","arguments":args.to_string()}});
                            let chunk = json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]});
                            return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                                format!("data: {chunk}\n\ndata: [DONE]\n\n"));
                        }
                    }
                    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse.to_string())
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
                &json!({ "title": "Session A", "projectDir": tmp.path(), "providerId": "openai", "modelId": "gpt-4o", "toolModeOverride": "minimal" }),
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
        assert!(tools_minimal.contains(&"read".to_string()));
        assert!(!tools_minimal.contains(&"write".to_string()));
        assert!(!tools_minimal.contains(&"exec".to_string()));
        assert!(!tools_minimal.contains(&"exec_stop".to_string()));
        assert!(!tools_minimal.contains(&"agent".to_string()));

        // Session B (unset -> agent fallback) is NOT polluted by Session A's minimal mode
        let tools_agent = send_and_capture_tools(sb.clone()).await;
        assert!(tools_agent.contains(&"write".to_string()));
        assert!(tools_agent.contains(&"exec".to_string()));
        assert!(tools_agent.contains(&"exec_stop".to_string()));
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
        assert_eq!(tools_code, ["run_js"]);
        {
            let history = agent_messages.lock().unwrap();
            let results: Vec<_> = history.iter().filter(|m| m["role"] == "tool").collect();
            assert_eq!(results.len(), 1, "{history:?}");
            assert_eq!(results[0]["tool_call_id"], "outer");
            let raw = results[0]["content"].as_str().unwrap();
            let output: Value = serde_json::from_str(raw).expect(raw);
            for name in [
                "exec",
                "agent",
                "branch",
                "goal_update",
                "member_approval_allow",
                "member_approval_reject",
            ] {
                assert!(
                    output["names"].as_array().unwrap().contains(&json!(name)),
                    "{output}"
                );
            }
            assert_eq!(
                output["reads"].to_string().matches("nested-123").count(),
                2,
                "{output}"
            );
        }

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
        // Delegated tools must not leak into history on subsequent submissions.
        assert_eq!(
            agent_messages
                .lock()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool")
                .count(),
            1
        );

        // Electron preferences on disk must constrain the actual model request.
        schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
            conn.execute(
                "UPDATE new_sessions SET disabled_agent_tools = ?1 WHERE id = ?2",
                rusqlite::params![
                    r#"["exec_stop","read","glob","grep","load_url","cdp_send","get_browser_status"]"#,
                    sb
                ],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let read_disabled = core
            .handle_route(
                "sessions.getDisabledAgentTools",
                &json!({ "sessionId": sb }),
                1,
            )
            .await
            .unwrap();
        let disabled = read_disabled["disabledAgentTools"].as_array().unwrap();
        let tools_legacy_disabled = send_and_capture_tools(sb.clone()).await;
        for name in [
            "process",
            "read_file",
            "find_files",
            "list_dir",
            "grep_search",
        ] {
            assert!(disabled.contains(&json!(name)));
        }
        for native in ["exec_stop", "read", "glob", "grep"] {
            assert!(
                !tools_legacy_disabled.iter().any(|tool| tool == native),
                "legacy disabled preference should block Dim native tool `{native}`"
            );
        }
        assert!(
            tools_agent
                .iter()
                .any(|tool| tool.starts_with("yo_browser_"))
        );
        assert!(
            !tools_legacy_disabled
                .iter()
                .any(|tool| tool.starts_with("yo_browser_"))
        );

        // Re-enabling `process` via canonical update restores Dim `exec_stop` while keeping `read` off
        core.handle_route(
            "sessions.updateDisabledAgentTools",
            &json!({ "sessionId": sb, "disabledAgentTools": ["read_file"] }),
            1,
        )
        .await
        .unwrap();
        let tools_reenabled = send_and_capture_tools(sb.clone()).await;
        assert!(
            tools_reenabled
                .iter()
                .any(|tool| tool == "yo_browser_navigate")
        );
        assert!(tools_reenabled.contains(&"exec_stop".to_string()));
        assert!(!tools_reenabled.contains(&"read".to_string()));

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
                                                { "index": 0, "id": "tc_read_1", "type": "function", "function": { "name": "read", "arguments": args_read } },
                                                { "index": 1, "id": "tc_html_1", "type": "function", "function": { "name": "html_render", "arguments": args_html } },
                                                { "index": 2, "id": "tc_write_deny", "type": "function", "function": { "name": "write", "arguments": args_write } }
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
                                            "id": "env ",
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
                "/v1/audio/transcriptions",
                post(|headers: axum::http::HeaderMap, body: String| async move {
                    assert_eq!(headers["authorization"], "Bearer sk-test-img");
                    if body.contains("invalid-audio-bytes") {
                        return axum::Json(json!({"error": "invalid audio"}));
                    }
                    assert!(body.contains("name=\"model\"\r\n\r\nwhisper-1"));
                    let lower = body.to_ascii_lowercase();
                    assert!(
                        lower.contains("filename=\"audio.webm\"")
                            && lower.contains("audio/webm")
                            && body.contains("voice"),
                        "unexpected multipart body: {body}"
                    );
                    axum::Json(json!({"text":"hello", "duration":2}))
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

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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

        let mut audio = json!({
            "providerId":"openai", "modelId":"whisper-1", "audioBase64":"dm9pY2U=",
            "mimeType":"audio/webm","filename":"voice.webm"
        });
        assert_eq!(
            core.handle_route("models.transcribeAudio", &audio, 1)
                .await
                .unwrap(),
            json!({"text":"hello"})
        );
        audio["filename"] = json!("invalid-response.webm");
        audio["audioBase64"] = json!(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"invalid-audio-bytes"
        ));
        assert!(
            core.handle_route("models.transcribeAudio", &audio, 1)
                .await
                .unwrap_err()
                .contains("missing text")
        );
        audio["mimeType"] = json!("text/plain");
        assert!(
            core.handle_route("models.transcribeAudio", &audio, 1)
                .await
                .unwrap_err()
                .contains("MIME")
        );

        let created = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "Full E2E",
                    "disabledAgentTools": [],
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
            .handle_route(
                "tools.listDefinitions",
                &json!({ "conversationId": sid }),
                1,
            )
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
        for (message, response) in [
            ("previous-turn", json!({"kind":"permission","granted":true})),
            (
                msg_id.as_str(),
                json!({"kind":"question_option","optionLabel":"Yes"}),
            ),
        ] {
            let stale = core
                .handle_route(
                    "chat.respondToolInteraction",
                    &json!({
                        "sessionId": sid,
                        "messageId": message,
                        "toolCallId": "tc_write_deny",
                        "response": response,
                    }),
                    1,
                )
                .await
                .unwrap();
            assert_eq!(stale["resumed"], false);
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

        // An incomplete reply must leave Dim waiting for the same two exact IDs.
        let incomplete = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid,
                    "messageId": msg_id,
                    "toolCallId": "tc_ask_1",
                    "response": {
                        "kind": "question_option",
                        "optionLabel": "Staging",
                        "answers": [{ "questionId": "env", "selected": ["Staging"] }]
                    }
                }),
                1,
            )
            .await;
        assert!(incomplete.is_err());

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
                            { "questionId": "env ", "selected": ["Metrics", "Logs"] }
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
            let history = reqs[2]["messages"].as_array().unwrap();
            for receipt in [
                "html_render succeeded. panelId: sales_panel",
                "html_render_section succeeded. panelId: sales_panel; sectionId: q1_chart",
            ] {
                assert_eq!(
                    history
                        .iter()
                        .filter(|message| {
                            message["role"] == "user"
                                && message["content"].to_string().contains(receipt)
                        })
                        .count(),
                    1
                );
            }
            let rendered = reqs[2]["messages"].to_string();
            for private in ["data-dc-sections", "Q1 Revenue", "tc_html_1", "tc_sec_1"] {
                assert!(!rendered.contains(private));
            }
            for other in ["tc_read_1", "tc_write_deny", "tc_ask_1"] {
                assert!(
                    history
                        .iter()
                        .any(|m| m["role"] == "tool" && m["tool_call_id"] == other)
                );
            }
        }

        let message = core.sessions.get_message(&msg_id).unwrap().unwrap();
        let metadata: Value = serde_json::from_str(message["metadata"].as_str().unwrap()).unwrap();
        let run_id = metadata["dimRunId"].as_str().unwrap();
        let facts =
            core.sessions
                .database(|db| {
                    let mut stmt = db.prepare(
                "SELECT record FROM deepchat_dim_events WHERE run_id=?1 ORDER BY sequence",
            ).unwrap();
                    let events = stmt
                        .query_map([run_id], |row| {
                            let bytes: Vec<u8> = row.get(0)?;
                            Ok(
                                serde_json::from_slice::<dim_agent_runtime::StoredEvent>(&bytes)
                                    .unwrap(),
                            )
                        })
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap();
                    Ok(events)
                })
                .unwrap();
        assert!(
            facts
                .windows(2)
                .all(|pair| pair[0].event.sequence + 1 == pair[1].event.sequence)
        );
        let keys: Vec<_> = facts.iter().map(|fact| fact.event.kind.key()).collect();
        assert!(keys.contains(&"input/consumed"));
        assert_eq!(keys.last(), Some(&"turn/end"));
        assert_eq!(keys.iter().filter(|key| **key == "model/call").count(), 3);
        let tool = keys
            .iter()
            .position(|key| *key == "step/tool-call")
            .unwrap();
        let result = keys
            .iter()
            .position(|key| *key == "step/tool-result")
            .unwrap();
        assert!(tool < result && keys[result + 1..].contains(&"model/call"));
        assert!(metadata.get("dimTimeline").is_none());
        assert!(!metadata.to_string().contains("Staging"));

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
        assert!(
            prep["view"]["html"]
                .as_str()
                .unwrap()
                .contains("data-dc-sections")
        );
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
        assert!(
            secs["sections"][0]["html"]
                .as_str()
                .unwrap()
                .contains("Q1 Revenue")
        );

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
                rusqlite::params![
                    json!({
                        "imageGenerationModel": { "providerId": "openai", "modelId": "gpt-image-1" }
                    })
                    .to_string()
                ],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        let defs_with_img = core
            .handle_route(
                "tools.listDefinitions",
                &json!({ "conversationId": sid }),
                1,
            )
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
                            let args = serde_json::to_string(&json!({ "command": "echo hi", "title": "Echo hi" })).unwrap();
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
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
                    "projectDir": tmp.path().to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "permissionMode": "default",
                }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();

        let sent = core
            .handle_route(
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
        let mut target = json!({ "sessionId": sid, "toolCallId": "tc_ask_dismiss" });
        let incomplete = core
            .handle_route("chat.dismissToolInteraction", &target, 1)
            .await
            .unwrap();
        assert_eq!(incomplete["dismissed"], false);
        target["messageId"] = sent["messageId"].clone();
        let dismissed = core
            .handle_route("chat.dismissToolInteraction", &target, 1)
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
    } else if (prompt === 'A03_EXPIRE') {
      // Stay silent even after the client sends its timeout reply.
      send({ jsonrpc: '2.0', id: 74, method: 'session/request_permission', params: {
        sessionId: sid, toolCall: {toolCallId: 'acp_tc_allow', title: 'Read', kind: 'read'},
        options: [{optionId: 'allow_once', kind: 'allow_once', name: 'Allow'}]
      } });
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
                        p["blocks"]
                            .as_array()
                            .and_then(|blks| {
                                blks.iter().find(|b| {
                                    b.get("action_type").and_then(Value::as_str)
                                        == Some("tool_call_permission")
                                        && b.get("status").and_then(Value::as_str)
                                            == Some("pending")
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
        assert_eq!(
            msg_re["status"], "error",
            "empty refusal must never persist as sent"
        );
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
        assert_eq!(
            err_blk_re.pointer("/extra/stopReason"),
            Some(&json!("refusal"))
        );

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
            blks_rp.iter().any(|b| b["type"] == "error"
                && b.pointer("/extra/stopReason") == Some(&json!("refusal"))),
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
                .any(
                    |(n, p)| (n == "chat.stream.completed" || n == "chat.stream.failed")
                        && p["messageId"] == allow_msg_id
                ),
            "ACP turn must remain blocked until permission is answered"
        );
        // Pure progress notification must NOT have produced a permission popup (`action` block)
        assert!(
            !events.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.get("type").and_then(Value::as_str) == Some("action")
                                && b.pointer("/tool_call/id").and_then(Value::as_str)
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
        let pending = core.sessions.get_message(&allow_msg_id).unwrap().unwrap();
        let checkpoint: Vec<Value> =
            serde_json::from_str(pending["content"].as_str().unwrap()).unwrap();
        assert!(
            checkpoint
                .iter()
                .any(|b| b["extra"]["permissionRequestId"] == perm_req_id_71)
        );
        let stale = core.handle_route("chat.respondToolInteraction", &json!({
            "sessionId": sid, "messageId": allow_msg_id, "toolCallId": "acp_tc_allow",
            "response": {"kind":"permission", "granted":true, "permissionRequestId":"expired"}
        }), 1).await.unwrap();
        assert_eq!(stale["resumed"], false);

        let unbound = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid, "messageId": "previous-turn", "toolCallId": "acp_tc_allow",
                    "response": {"kind":"permission", "granted":true, "optionId":"allow_once"}
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(unbound["resumed"], false);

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
                    && b["extra"]["permissionResolution"] == "allow_once"
                    && b["extra"]["selectedOptionId"] == "allow_once"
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
        assert_eq!(
            r71.pointer("/result/outcome/outcome"),
            Some(&json!("selected"))
        );
        assert_eq!(
            r71.pointer("/result/outcome/optionId"),
            Some(&json!("allow_once"))
        );
        let r72 = find_reply(72);
        assert_eq!(
            r72.pointer("/result/outcome/outcome"),
            Some(&json!("cancelled"))
        );
        let r73 = find_reply(73);
        assert_eq!(
            r73.pointer("/result/outcome/outcome"),
            Some(&json!("cancelled"))
        );

        let acp = Arc::clone(&core.acp);
        core.chat.set_acp_turn_runner(Arc::new(move |mut req| {
            let acp = Arc::clone(&acp);
            req.permission_timeout = Some(std::time::Duration::from_millis(100));
            Box::pin(async move { acp.run_acp_session_prompt(req).await })
        }));
        let expiring = core
            .handle_route(
                "chat.sendMessage",
                &json!({
                    "sessionId":sid, "content":"A03_EXPIRE",
                }),
                1,
            )
            .await
            .unwrap();
        let mid = expiring["messageId"].as_str().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if events.lock().unwrap().iter().any(|(name, event)| {
                    name == "chat.stream.updated"
                        && event["messageId"] == mid
                        && event["blocks"].as_array().is_some_and(|blocks| {
                            blocks.iter().any(|b| {
                                b["extra"]["permissionResolution"] == "cancelled"
                                    && b["extra"]["needsUserAction"] == false
                            })
                        })
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let waiting = core.sessions.get_message(mid).unwrap().unwrap();
        assert_eq!(waiting["status"], "pending");
        let blocks: Vec<Value> =
            serde_json::from_str(waiting["content"].as_str().unwrap()).unwrap();
        assert!(
            blocks
                .iter()
                .any(|b| b["extra"]["permissionResolution"] == "cancelled"
                    && b["extra"]["needsUserAction"] == false)
        );
        tokio::time::timeout(std::time::Duration::from_secs(3), core.shutdown_async())
            .await
            .expect("shutdown must cancel the silent prompt before locking the session");
    }

    async fn wait_for_chat_terminal(
        events: &Arc<Mutex<Vec<(String, Value)>>>,
        msg_id: &str,
    ) -> (String, Value) {
        for _ in 0..400 {
            if let Some(hit) = events.lock().unwrap().iter().find(|(n, p)| {
                (n == "chat.stream.completed" || n == "chat.stream.failed")
                    && p.get("messageId").and_then(Value::as_str) == Some(msg_id)
            }) {
                return hit.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        panic!("timed out waiting for chat terminal event for message {msg_id}");
    }

    #[tokio::test]
    async fn acp_a07_a08_agents_picker_and_discard_draft_protection_with_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();

        let script = tmp.path().join("mock_a07_a08.mjs");
        std::fs::write(
            &script,
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
let seq = 0;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true } } });
  } else if (msg.method === 'session/new') {
    seq += 1;
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: `rem-0708-${seq}` } });
  } else if (msg.method === 'session/load') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: msg.params.sessionId } });
  } else if (msg.method === 'session/prompt') {
    const p = msg.params?.prompt?.[0]?.text ?? '';
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `reply:${p}` } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        )
        .unwrap();

        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let storage = Arc::new(StorageRuntime::start_in_process(data_dir.clone()).unwrap());
        let infra = Arc::new(InfraServices::new(
            storage.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core = DeepChatCore::new(
            Arc::clone(&storage),
            Arc::clone(&infra),
            None,
            None,
            "1.2.1".into(),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
        )
        .unwrap();

        // === A07: Fresh DB -> enable ACP + add manual agent -> immediately in sessions.getAgents ===
        let before_agents = core
            .handle_route("sessions.getAgents", &json!({}), 1)
            .await
            .unwrap();
        assert!(
            !before_agents["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "qa-interop"),
            "fresh DB should not yet list qa-interop"
        );

        core.handle_route("config.setAcpEnabled", &json!({ "enabled": true }), 1)
            .await
            .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-interop",
                    "name": "QA Interop",
                    "command": "node",
                    "args": [script.display().to_string()],
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();

        // Emitted `config.agents.changed`
        assert!(events.lock().unwrap().iter().any(|(n, p)| {
            n == "config.agents.changed"
                && p["enabled"] == true
                && p["agentIds"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == "qa-interop"))
        }));

        let after_add = core
            .handle_route("sessions.getAgents", &json!({}), 1)
            .await
            .unwrap();
        let qa_agent = after_add["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "qa-interop")
            .expect("manual ACP agent must immediately appear in sessions.getAgents");
        assert_eq!(qa_agent["type"], "acp");
        assert_eq!(qa_agent["name"], "QA Interop");
        assert_eq!(qa_agent["enabled"], true);

        // Edit manual agent name -> updates immediately
        core.handle_route(
            "config.updateManualAcpAgent",
            &json!({ "agentId": "qa-interop", "updates": { "name": "QA Interop v2" } }),
            1,
        )
        .await
        .unwrap();
        let after_edit = core
            .handle_route("sessions.getAgents", &json!({}), 1)
            .await
            .unwrap();
        assert_eq!(
            after_edit["agents"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == "qa-interop")
                .unwrap()["name"],
            "QA Interop v2"
        );

        // === A08: Warm draft -> promote & send CHAT -> discardDraft MUST be a no-op! ===
        let wd = workdir.display().to_string();
        let draft = core
            .handle_route(
                "sessions.ensureAcpDraft",
                &json!({ "agentId": "qa-interop", "projectDir": wd }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(draft["status"], "ready");
        let draft_sid = draft["session"]["id"].as_str().unwrap().to_string();

        // Send first message on warmed draft via `sessions.create({ draftSessionId })`
        let promoted = core
            .handle_route(
                "sessions.create",
                &json!({
                    "agentId": "qa-interop",
                    "draftSessionId": draft_sid,
                    "projectDir": wd,
                    "message": "CHAT",
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(promoted["session"]["id"], draft_sid);
        let first_msg_id = promoted
            .pointer("/initialTurn/messageId")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();

        // IMMEDIATELY call `sessions.discardDraft` on the promoted session ID (exact A08 repro!)
        let discard_promoted = core
            .handle_route(
                "sessions.discardDraft",
                &json!({ "sessionId": draft_sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            discard_promoted["discarded"], false,
            "discardDraft MUST NOT delete promoted/active session!"
        );

        let (ev1, _) = wait_for_chat_terminal(&events, &first_msg_id).await;
        assert_eq!(ev1, "chat.stream.completed");

        // Repeat discardDraft AFTER completion -> still MUST be a no-op!
        let discard_again = core
            .handle_route(
                "sessions.discardDraft",
                &json!({ "sessionId": draft_sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(discard_again["discarded"], false);

        // Verify messages and session remain completely intact!
        let msgs = core.sessions.list_messages(&draft_sid, 20).unwrap();
        assert_eq!(
            msgs.len(),
            2,
            "user + assistant messages must remain intact"
        );
        assert!(msgs[1]["content"].as_str().unwrap().contains("reply:CHAT"));

        // Independent control: regular non-draft session with 0 messages -> discardDraft MUST return false!
        let regular = core
            .handle_route(
                "sessions.create",
                &json!({ "agentId": "deepchat", "message": "" }),
                1,
            )
            .await
            .unwrap();
        let reg_sid = regular["session"]["id"].as_str().unwrap().to_string();
        let discard_reg = core
            .handle_route("sessions.discardDraft", &json!({ "sessionId": reg_sid }), 1)
            .await
            .unwrap();
        assert_eq!(discard_reg["discarded"], false);
        assert!(core.sessions.get_session(&reg_sid).unwrap().is_some());

        // Genuine empty ACP draft IS cleanly discarded with ZERO orphan `acp_sessions` rows!
        let empty_draft = core
            .handle_route(
                "sessions.ensureAcpDraft",
                &json!({ "agentId": "qa-interop", "projectDir": wd }),
                1,
            )
            .await
            .unwrap();
        let empty_sid = empty_draft["session"]["id"].as_str().unwrap().to_string();
        let discard_empty = core
            .handle_route(
                "sessions.discardDraft",
                &json!({ "sessionId": empty_sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(discard_empty["discarded"], true);
        assert!(core.sessions.get_session(&empty_sid).unwrap().is_none());

        // Verify zero orphan `acp_sessions` rows in SQLite!
        let orphan_count: i64 = crate::schema::with_main_db(
            &core.storage,
            &core.main_db_handle,
            |conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM acp_sessions a LEFT JOIN new_sessions s ON s.id = a.id WHERE s.id IS NULL",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
            },
        )
        .unwrap();
        assert_eq!(orphan_count, 0, "must leave zero orphan acp_sessions rows");

        // === A07: Disable agent -> hidden from getAgents, historical session still intact! ===
        core.handle_route(
            "config.setAcpAgentEnabled",
            &json!({ "agentId": "qa-interop", "enabled": false }),
            1,
        )
        .await
        .unwrap();
        let after_disable = core
            .handle_route("sessions.getAgents", &json!({}), 1)
            .await
            .unwrap();
        assert!(
            !after_disable["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "qa-interop"),
            "disabled ACP agent must be hidden from picker"
        );
        // Historical session & messages are still intact and readable!
        assert!(core.sessions.get_session(&draft_sid).unwrap().is_some());
        assert_eq!(
            core.sessions.list_messages(&draft_sid, 20).unwrap().len(),
            2
        );

        // Re-enable and restart core -> persists across restart!
        core.handle_route(
            "config.setAcpAgentEnabled",
            &json!({ "agentId": "qa-interop", "enabled": true }),
            1,
        )
        .await
        .unwrap();
        core.shutdown_async().await;
        drop(core);

        let storage2 = Arc::new(StorageRuntime::start_in_process(data_dir).unwrap());
        let infra2 = Arc::new(InfraServices::new(
            storage2.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core2 = DeepChatCore::new(
            storage2,
            infra2,
            None,
            None,
            "1.2.1".into(),
            Arc::new(|_, _| {}),
        )
        .unwrap();
        let restarted_agents = core2
            .handle_route("sessions.getAgents", &json!({}), 1)
            .await
            .unwrap();
        assert!(
            restarted_agents["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "qa-interop" && a["enabled"] == true)
        );
        assert_eq!(
            core2.sessions.list_messages(&draft_sid, 20).unwrap().len(),
            2
        );
        core2.shutdown_async().await;
    }

    #[tokio::test]
    async fn acp_a09_a10_a11_a16_draft_rich_events_commands_config_options_and_auth_required() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();

        let rpc_log = tmp.path().join("a09_a11.jsonl");
        let script = tmp.path().join("mock_a09_a11.mjs");
        std::fs::write(
            &script,
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const logPath = process.env.RPC_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
let mode = 'normal';
let seq = 0;

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  fs.appendFileSync(logPath, JSON.stringify(msg) + '\n');
  if (msg.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: { protocolVersion: 1, agentCapabilities: { loadSession: true } }
    });
  } else if (msg.method === 'session/new') {
    seq += 1;
    const sid = `rem-rich-${seq}`;
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        sessionId: sid,
        configOptions: [{
          id: 'mode',
          name: 'Mode',
          type: 'select',
          category: 'mode',
          currentValue: mode,
          options: [
            { value: 'normal', name: 'Normal' },
            { value: 'plan', name: 'Plan' }
          ]
        }]
      }
    });
  } else if (msg.method === 'session/load') {
    // Emit replay chunks that MUST NOT duplicate persisted messages or traces!
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'tool_call', toolCallId: 'replay-tc', title: 'Replayed', status: 'completed' } }
    });
    const config = fs.existsSync(logPath + '.reset') ? {
      configOptions: [{ id: 'mode', type: 'select', category: 'mode', currentValue: 'normal',
        options: [{value: 'normal', name: 'Normal'}, {value: 'plan', name: 'Plan'}] }]
    } : {};
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: msg.params.sessionId, ...config } });
  } else if (msg.method === 'session/set_mode') {
    for (const currentModeId of ['plan', 'normal']) {
      send({ jsonrpc: '2.0', method: 'session/update', params: {
        sessionId: msg.params.sessionId, update: { sessionUpdate: 'current_mode_update', currentModeId }
      } });
    }
    send({ jsonrpc: '2.0', id: msg.id, result: {} });
  } else if (msg.method === 'session/set_config_option') {
    if (fs.existsSync(logPath + '.legacy')) {
      send({ jsonrpc: '2.0', id: msg.id, result: {
        modes: { currentModeId: 'plan', availableModes: [{id:'normal'}, {id:'plan'}] }
      } });
      return;
    }
    if (fs.existsSync(logPath + '.delay')) { fs.writeFileSync(logPath + '.started', ''); return; }
    if (msg.params.value === 'invalid') {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32602, message: 'Invalid mode value' } });
    } else {
      mode = msg.params.value;
      const updated = [{
        id: 'mode',
        name: 'Mode',
        type: 'select',
        category: 'mode',
        currentValue: mode,
        options: [
          { value: 'normal', name: 'Normal' },
          { value: 'plan', name: 'Plan' }
        ]
      }];
      send({ jsonrpc: '2.0', id: msg.id, result: { configOptions: updated } });
    }
  } else if (msg.method === 'session/prompt') {
    const sid = msg.params.sessionId;
    const p = msg.params?.prompt?.[0]?.text ?? '';
    if (p === 'RICH_TURN') {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'Inspecting files...' } } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'plan', entries: [{ content: 'Read repo', status: 'in_progress' }, { content: 'Answer', status: 'pending' }] } } });
      // Interleaved 2 tool calls: tc1 completes with TOOL_SAMPLE, tc2 fails!
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'tool_call', toolCallId: 'tc1', title: 'read_file', status: 'in_progress', rawInput: { path: 'a.txt' } } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'tool_call', toolCallId: 'tc2', title: 'run_cmd', status: 'in_progress', rawInput: { command: 'false' } } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'tool_call_update', toolCallId: 'tc2', status: 'failed', content: [{ type: 'content', content: { type: 'text', text: 'exit code 1' } }] } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'tool_call_update', toolCallId: 'tc1', status: 'completed', content: [{ type: 'content', content: { type: 'text', text: 'TOOL_SAMPLE' } }] } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'plan', entries: [{ content: 'Read repo', status: 'completed' }, { content: 'Answer', status: 'completed' }] } } });
      // A10: 1 command
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'demo', description: 'Demo command', input: { hint: 'arg' } }] } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'answer-rich' } } } });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (p === 'CMDS_TWO') {
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: {
          sessionId: sid,
          update: {
            sessionUpdate: 'available_commands_update',
            availableCommands: [
              { name: 'one', description: 'First' },
              { name: 'two', description: 'Second' }
            ]
          }
        }
      });
      // A mode notification after the full config must win on the same connection.
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: {
          sessionId: sid,
          update: {
            sessionUpdate: 'config_option_update',
            configOptions: [{
              id: 'mode',
              name: 'Mode',
              type: 'select',
              category: 'mode',
              currentValue: 'normal',
              options: [{ value: 'normal', name: 'Normal' }, { value: 'plan', name: 'Plan' }]
            }]
          }
        }
      });
      mode = 'plan';
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'current_mode_update', currentModeId: mode } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'two-ok' } } } });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (p === 'CMDS_EMPTY') {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'available_commands_update', availableCommands: [] } } });
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: sid, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'empty-ok' } } } });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    }
  }
});
"#,
        )
        .unwrap();

        let auth_script = tmp.path().join("mock_a16_draft.mjs");
        std::fs::write(
            &auth_script,
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [{ id: 'oauth-acp', name: 'ACP OAuth' }] } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, error: { code: -32000, message: 'Please sign in' } });
  }
});
"#,
        )
        .unwrap();

        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let storage = Arc::new(StorageRuntime::start_in_process(data_dir).unwrap());
        let infra = Arc::new(InfraServices::new(
            storage.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core = DeepChatCore::new(
            storage,
            infra,
            None,
            None,
            "1.2.1".into(),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
        )
        .unwrap();

        core.handle_route("config.setAcpEnabled", &json!({ "enabled": true }), 1)
            .await
            .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-rich",
                    "name": "QA Rich",
                    "command": "node",
                    "args": [script.display().to_string()],
                    "env": { "RPC_LOG": rpc_log.display().to_string() },
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-needs-auth",
                    "name": "QA Auth",
                    "command": "node",
                    "args": [auth_script.display().to_string()],
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();

        let wd = workdir.display().to_string();

        // === A16 draft auth_required check ===
        let auth_draft = core
            .handle_route(
                "sessions.ensureAcpDraft",
                &json!({ "agentId": "qa-needs-auth", "projectDir": wd }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(auth_draft["status"], "auth_required");
        assert_eq!(
            auth_draft.pointer("/challenge/methods/0/id"),
            Some(&json!("oauth-acp"))
        );

        // === A11: ensureAcpDraft warms up and immediately exposes `mode` configOption ===
        let draft = core
            .handle_route(
                "sessions.ensureAcpDraft",
                &json!({ "agentId": "qa-rich", "projectDir": wd }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(draft["status"], "ready");
        let sid = draft["session"]["id"].as_str().unwrap().to_string();

        let cfg1 = core
            .handle_route(
                "sessions.getAcpSessionConfigOptions",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(cfg1.pointer("/state/source"), Some(&json!("configOptions")));
        assert_eq!(cfg1.pointer("/state/options/0/id"), Some(&json!("mode")));
        assert_eq!(
            cfg1.pointer("/state/options/0/currentValue"),
            Some(&json!("normal"))
        );

        // Set valid mode -> sends `session/set_config_option` & updates state
        let set_ok = core
            .handle_route(
                "sessions.setAcpSessionConfigOption",
                &json!({ "sessionId": sid, "configId": "mode", "value": "plan" }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            set_ok.pointer("/state/options/0/currentValue"),
            Some(&json!("plan"))
        );

        // Set rejected mode -> returns error and rolls back (stays `plan`!)
        let set_err = core
            .handle_route(
                "sessions.setAcpSessionConfigOption",
                &json!({ "sessionId": sid, "configId": "mode", "value": "invalid" }),
                1,
            )
            .await;
        assert!(set_err.is_err(), "remote rejection must return error");
        let cfg_after_reject = core
            .handle_route(
                "sessions.getAcpSessionConfigOptions",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            cfg_after_reject.pointer("/state/options/0/currentValue"),
            Some(&json!("plan")),
            "rejected config update must NOT corrupt local state"
        );

        // === A09 & A10: Send RICH_TURN -> verify reasoning, plan, 2 interleaved tools, trace, & 1 command ===
        let sent1 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "RICH_TURN" }),
                1,
            )
            .await
            .unwrap();
        let mid1 = sent1["messageId"].as_str().unwrap().to_string();
        let (ev1, _) = wait_for_chat_terminal(&events, &mid1).await;
        assert_eq!(ev1, "chat.stream.completed");

        let msg1 = core.sessions.get_message(&mid1).unwrap().unwrap();
        let blks1: Vec<Value> = serde_json::from_str(msg1["content"].as_str().unwrap()).unwrap();
        assert!(
            blks1
                .iter()
                .any(|b| b["type"] == "reasoning_content" && b["content"] == "Inspecting files..."),
            "missing reasoning_content block: {blks1:?}"
        );
        assert!(
            blks1.iter().any(|b| {
                b["type"] == "plan"
                    && b["content"].as_str().unwrap_or("").contains("Read repo")
                    && b["status"] == "success"
            }),
            "missing plan block: {blks1:?}"
        );
        let tc1 = blks1
            .iter()
            .find(|b| b["type"] == "tool_call" && b.pointer("/tool_call/id") == Some(&json!("tc1")))
            .expect("missing tc1 block");
        assert_eq!(tc1["status"], "success");
        assert_eq!(
            tc1.pointer("/tool_call/response"),
            Some(&json!("TOOL_SAMPLE"))
        );
        let tc2 = blks1
            .iter()
            .find(|b| b["type"] == "tool_call" && b.pointer("/tool_call/id") == Some(&json!("tc2")))
            .expect("missing tc2 block");
        assert_eq!(tc2["status"], "error");
        assert_eq!(
            tc2.pointer("/tool_call/response"),
            Some(&json!("exit code 1"))
        );
        assert!(
            blks1
                .iter()
                .any(|b| b["type"] == "content" && b["content"] == "answer-rich")
        );

        // Verify Trace Inspector Tool filter matches both ACP tool calls & results with accurate isError!
        let tape_calls = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_call"] } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(tape_calls["records"].as_array().unwrap().len(), 2);
        let tape_results = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_result"] } }),
                1,
            )
            .await
            .unwrap();
        let res_records = tape_results["records"].as_array().unwrap();
        assert_eq!(res_records.len(), 2);

        // Verify A10 commands = 1 (`demo`)
        let cmds1 = core
            .handle_route(
                "sessions.getAcpSessionCommands",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(cmds1["commands"].as_array().unwrap().len(), 1);
        assert_eq!(cmds1["commands"][0]["name"], "demo");
        assert_eq!(cmds1["commands"][0]["description"], "Demo command");

        // Send CMDS_TWO and check the last remote mode notification.
        let sent2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "CMDS_TWO" }),
                1,
            )
            .await
            .unwrap();
        let mid2 = sent2["messageId"].as_str().unwrap().to_string();
        let (ev2, _) = wait_for_chat_terminal(&events, &mid2).await;
        assert_eq!(ev2, "chat.stream.completed");
        let cmds2 = core
            .handle_route(
                "sessions.getAcpSessionCommands",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        let cmd_names2: Vec<&str> = cmds2["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert_eq!(cmd_names2, vec!["one", "two"]);
        let cfg_pushed = core
            .handle_route(
                "sessions.getAcpSessionConfigOptions",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            cfg_pushed.pointer("/state/options/0/currentValue"),
            Some(&json!("plan"))
        );

        // Send CMDS_EMPTY -> 0 commands (replaced cleanly!)
        let sent3 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "CMDS_EMPTY" }),
                1,
            )
            .await
            .unwrap();
        let mid3 = sent3["messageId"].as_str().unwrap().to_string();
        let (ev3, _) = wait_for_chat_terminal(&events, &mid3).await;
        assert_eq!(ev3, "chat.stream.completed");
        let cmds3 = core
            .handle_route(
                "sessions.getAcpSessionCommands",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap();
        assert!(cmds3["commands"].as_array().unwrap().is_empty());

        // Disconnect & reconnect via session/load -> replay tool_call MUST NOT duplicate tape entries!
        core.acp.disconnect_session(&sid).await;
        let sent4 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "CMDS_EMPTY" }),
                1,
            )
            .await
            .unwrap();
        let mid4 = sent4["messageId"].as_str().unwrap().to_string();
        let (ev4, _) = wait_for_chat_terminal(&events, &mid4).await;
        assert_eq!(ev4, "chat.stream.completed");
        let tape_after_replay = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_call"] } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            tape_after_replay["records"].as_array().unwrap().len(),
            2,
            "session/load replay must not duplicate tool_call trace entries"
        );

        core.acp
            .set_session_config_option(&sid, "mode", json!("plan"))
            .await
            .unwrap();
        core.acp.disconnect_session(&sid).await;
        std::fs::write(rpc_log.with_extension("jsonl.delay"), "").unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut request =
            crate::acp::AcpSessionPromptRequest::new(&sid, "qa-rich", &wd, "NEVER_SEND");
        request.cancel = Some(cancel.clone());
        let (result, _) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(core.acp.run_acp_session_prompt(request), async {
                while !rpc_log.with_extension("jsonl.started").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                cancel.cancel();
            })
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap().stop_reason, "cancelled");
        assert!(
            !std::fs::read_to_string(&rpc_log)
                .unwrap()
                .contains("NEVER_SEND")
        );
        std::fs::remove_file(rpc_log.with_extension("jsonl.delay")).unwrap();
        std::fs::write(rpc_log.with_extension("jsonl.reset"), "").unwrap();
        let blocked = core
            .handle_route(
                "chat.sendMessage",
                &json!({"sessionId":sid, "content":"MUST_NOT_SEND_IN_NORMAL"}),
                1,
            )
            .await
            .unwrap();
        let (event, _) =
            wait_for_chat_terminal(&events, blocked["messageId"].as_str().unwrap()).await;
        assert_eq!(event, "chat.stream.failed");
        assert_eq!(
            core.acp.get_session_config_state(&sid)["options"][0]["currentValue"],
            "normal"
        );
        assert!(
            !std::fs::read_to_string(&rpc_log)
                .unwrap()
                .contains("MUST_NOT_SEND_IN_NORMAL")
        );

        // A silent load followed by a mode-only update and an empty set_mode
        // response must never send the pending prompt in a different mode.
        std::fs::remove_file(rpc_log.with_extension("jsonl.reset")).unwrap();
        std::fs::write(rpc_log.with_extension("jsonl.legacy"), "").unwrap();
        core.acp
            .set_session_config_option(&sid, "mode", json!("plan"))
            .await
            .unwrap();
        core.acp.disconnect_session(&sid).await;
        let request =
            crate::acp::AcpSessionPromptRequest::new(&sid, "qa-rich", &wd, "BLOCK_LEGACY");
        assert!(core.acp.run_acp_session_prompt(request).await.is_err());
        let log = std::fs::read_to_string(&rpc_log).unwrap();
        assert!(log.contains("session/set_mode"));
        assert!(!log.contains("BLOCK_LEGACY"));
        assert_eq!(
            core.acp.get_session_config_state(&sid)["options"][0]["currentValue"],
            "normal"
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn acp_a17_debug_action_warmup_and_process_config_options() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();

        let script = tmp.path().join("mock_a17.mjs");
        std::fs::write(
            &script,
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
let turn = 0;
let sidSeq = 0;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        protocolVersion: 1,
        agentInfo: { name: 'DebugAgent', version: '1.0' },
        agentCapabilities: { sessionCapabilities: { list: {} } }
      }
    });
  } else if (msg.method === 'session/new') {
    sidSeq += 1;
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        sessionId: `rem-a17-${sidSeq}`,
        configOptions: [{
          id: 'mode',
          name: 'Mode',
          type: 'select',
          category: 'mode',
          currentValue: 'normal',
          options: [{ value: 'normal', name: 'Normal' }]
        }]
      }
    });
  } else if (msg.method === 'session/list') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessions: [{ sessionId: 'rem-a17-1' }] } });
  } else if (msg.method === 'session/prompt') {
    turn += 1;
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${msg.params.sessionId}:turn${turn}` } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        )
        .unwrap();

        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let storage = Arc::new(StorageRuntime::start_in_process(data_dir).unwrap());
        let infra = Arc::new(InfraServices::new(
            storage.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core = DeepChatCore::new(
            storage,
            infra,
            None,
            None,
            "1.2.1".into(),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
        )
        .unwrap();

        core.handle_route("config.setAcpEnabled", &json!({ "enabled": true }), 1)
            .await
            .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-a17",
                    "name": "QA A17",
                    "command": "node",
                    "args": [script.display().to_string()],
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();

        let wd = workdir.display().to_string();

        // Warmup & getAcpProcessConfigOptions hit real AcpService!
        let warm = core
            .handle_route(
                "providers.warmupAcpProcess",
                &json!({ "agentId": "qa-a17", "workdir": wd }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(warm["warmedUp"], true);

        let proc_cfg = core
            .handle_route(
                "providers.getAcpProcessConfigOptions",
                &json!({ "agentId": "qa-a17", "workdir": wd }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            proc_cfg.pointer("/state/options/0/id"),
            Some(&json!("mode"))
        );

        // Start a real chat session and run turn 1
        let created = core
            .handle_route(
                "sessions.create",
                &json!({ "agentId": "qa-a17", "projectDir": wd, "message": "t1" }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();
        let m1 = created
            .pointer("/initialTurn/messageId")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        let (e1, _) = wait_for_chat_terminal(&events, &m1).await;
        assert_eq!(e1, "chat.stream.completed");

        // Run debug action `initialize` on active session -> status=ok with real events, non-destructive!
        let dbg_init = core
            .handle_route(
                "providers.runAcpDebugAction",
                &json!({
                    "requestId": "dbg-1",
                    "agentId": "qa-a17",
                    "sessionId": sid,
                    "action": "initialize",
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(dbg_init.pointer("/result/status"), Some(&json!("ok")));
        assert!(
            !dbg_init
                .pointer("/result/events")
                .unwrap()
                .as_array()
                .unwrap()
                .is_empty()
        );

        // Run debug action `sessionList` on active session -> status=ok
        let dbg_list = core
            .handle_route(
                "providers.runAcpDebugAction",
                &json!({
                    "requestId": "dbg-2",
                    "agentId": "qa-a17",
                    "sessionId": sid,
                    "action": "sessionList",
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(dbg_list.pointer("/result/status"), Some(&json!("ok")));

        // Unsupported capability (`sessionFork`) -> explicit status=error
        let dbg_fork = core
            .handle_route(
                "providers.runAcpDebugAction",
                &json!({
                    "requestId": "dbg-3",
                    "agentId": "qa-a17",
                    "sessionId": sid,
                    "action": "sessionFork",
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(dbg_fork.pointer("/result/status"), Some(&json!("error")));
        assert!(
            dbg_fork
                .pointer("/result/error")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("does not support")
        );

        // Verify active chat was NOT reset (turn 2 continues on the SAME remote session!)
        let sent2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "t2" }),
                1,
            )
            .await
            .unwrap();
        let m2 = sent2["messageId"].as_str().unwrap().to_string();
        let (e2, _) = wait_for_chat_terminal(&events, &m2).await;
        assert_eq!(e2, "chat.stream.completed");
        let msg2 = core.sessions.get_message(&m2).unwrap().unwrap();
        assert!(
            msg2["content"]
                .as_str()
                .unwrap()
                .contains("rem-a17-1:turn2")
        );

        // Disconnect session -> debug action targeting disconnected session returns status=error!
        core.acp.disconnect_session(&sid).await;
        let dbg_disc = core
            .handle_route(
                "providers.runAcpDebugAction",
                &json!({
                    "requestId": "dbg-4",
                    "agentId": "qa-a17",
                    "sessionId": sid,
                    "action": "initialize",
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(dbg_disc.pointer("/result/status"), Some(&json!("error")));

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn acp_a18_single_flight_connection_lock_and_pre_send_cancellation() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();

        let rpc_log = tmp.path().join("a18.jsonl");
        let script = tmp.path().join("mock_a18.mjs");
        std::fs::write(
            &script,
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const logPath = process.env.RPC_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
let sidSeq = 0;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  fs.appendFileSync(logPath, JSON.stringify({ pid: process.pid, method: msg.method, prompt: msg.params?.prompt?.[0]?.text, sessionId: msg.params?.sessionId }) + '\n');
  if (msg.method === 'initialize') {
    setTimeout(() => {
      send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
    }, 160);
  } else if (msg.method === 'session/new') {
    sidSeq += 1;
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: `rem-a18-${process.pid}-${sidSeq}` } });
  } else if (msg.method === 'session/prompt') {
    const p = msg.params?.prompt?.[0]?.text ?? '';
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${msg.params.sessionId}:${p}` } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        )
        .unwrap();

        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let storage = Arc::new(StorageRuntime::start_in_process(data_dir).unwrap());
        let infra = Arc::new(InfraServices::new(
            storage.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core = DeepChatCore::new(
            storage,
            infra,
            None,
            None,
            "1.2.1".into(),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
        )
        .unwrap();

        core.handle_route("config.setAcpEnabled", &json!({ "enabled": true }), 1)
            .await
            .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-a18",
                    "name": "QA A18",
                    "command": "node",
                    "args": [script.display().to_string()],
                    "env": { "RPC_LOG": rpc_log.display().to_string() },
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();

        let wd = workdir.display().to_string();

        // Create session with FIRST (initialize takes 160ms), then send SECOND at 28ms!
        let created = core
            .handle_route(
                "sessions.create",
                &json!({ "agentId": "qa-a18", "projectDir": wd, "message": "FIRST" }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();
        let m1 = created
            .pointer("/initialTurn/messageId")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();

        tokio::time::sleep(std::time::Duration::from_millis(28)).await;
        let sent2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "SECOND" }),
                1,
            )
            .await
            .unwrap();
        let m2 = sent2["messageId"].as_str().unwrap().to_string();

        let (e1, _) = wait_for_chat_terminal(&events, &m1).await;
        assert_eq!(e1, "chat.stream.failed", "FIRST should be cancelled");
        let (e2, _) = wait_for_chat_terminal(&events, &m2).await;
        assert_eq!(e2, "chat.stream.completed");

        // Send THIRD -> must follow the exact same single remote session!
        let sent3 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "THIRD" }),
                1,
            )
            .await
            .unwrap();
        let m3 = sent3["messageId"].as_str().unwrap().to_string();
        let (e3, _) = wait_for_chat_terminal(&events, &m3).await;
        assert_eq!(e3, "chat.stream.completed");

        let log_entries: Vec<Value> = std::fs::read_to_string(&rpc_log)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let new_calls: Vec<&Value> = log_entries
            .iter()
            .filter(|e| e["method"] == "session/new")
            .collect();
        assert_eq!(
            new_calls.len(),
            1,
            "overlapping sendMessage MUST create strictly ONE session/new: {log_entries:?}"
        );
        let prompts: Vec<String> = log_entries
            .iter()
            .filter(|e| e["method"] == "session/prompt")
            .filter_map(|e| e["prompt"].as_str().map(String::from))
            .collect();
        assert_eq!(
            prompts,
            vec!["SECOND".to_string(), "THIRD".to_string()],
            "cancelled FIRST prompt MUST NOT be sent over stdio: {log_entries:?}"
        );
        let prompt_sids: Vec<&str> = log_entries
            .iter()
            .filter(|e| e["method"] == "session/prompt")
            .filter_map(|e| e["sessionId"].as_str())
            .collect();
        assert_eq!(prompt_sids.len(), 2);
        assert_eq!(prompt_sids[0], prompt_sids[1]);

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn acp_a20_a23_empty_end_turn_tool_only_and_concise_refusal_formatting() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();

        let script = tmp.path().join("mock_a20_a23.mjs");
        std::fs::write(
            &script,
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a20' } });
  } else if (msg.method === 'session/prompt') {
    const p = msg.params?.prompt?.[0]?.text ?? '';
    if (p === 'EMPTY_END') {
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (p === 'WHITESPACE_END') {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'rem-a20', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '   \n\t  ' } } } });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (p === 'TOOL_ONLY_END') {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'rem-a20', update: { sessionUpdate: 'tool_call', toolCallId: 'tc-only', title: 'write_file', status: 'completed', content: [{ type: 'content', content: { type: 'text', text: 'written' } }] } } });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (p === 'TEXT_END') {
      send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'rem-a20', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '35' } } } });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    } else if (p === 'REFUSAL_STACK') {
      process.stderr.write('AI_APICallError: 请求参数 max_tokens 无效\n    at Object.doStream (file:///Users/dev/node_modules/@ai-sdk/openai/dist/index.mjs:123:45)\n    at async runTurn (file:///Users/dev/dimcode/dist/agent.mjs:88:12)\n');
      setTimeout(() => send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'refusal' } }), 25);
    }
  }
});
"#,
        )
        .unwrap();

        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let storage = Arc::new(StorageRuntime::start_in_process(data_dir).unwrap());
        let infra = Arc::new(InfraServices::new(
            storage.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core = DeepChatCore::new(
            storage,
            infra,
            None,
            None,
            "1.2.1".into(),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
        )
        .unwrap();

        core.handle_route("config.setAcpEnabled", &json!({ "enabled": true }), 1)
            .await
            .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-a20",
                    "name": "QA A20",
                    "command": "node",
                    "args": [script.display().to_string()],
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();

        let wd = workdir.display().to_string();
        let created = core
            .handle_route(
                "sessions.create",
                &json!({ "agentId": "qa-a20", "projectDir": wd, "message": "" }),
                1,
            )
            .await
            .unwrap();
        let sid = created["session"]["id"].as_str().unwrap().to_string();

        // 1. Empty end_turn -> explicit error/emptyOutput (NOT blank success!)
        let s1 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "EMPTY_END" }),
                1,
            )
            .await
            .unwrap();
        let m1 = s1["messageId"].as_str().unwrap().to_string();
        let (e1, _) = wait_for_chat_terminal(&events, &m1).await;
        assert_eq!(e1, "chat.stream.failed");
        let msg1 = core.sessions.get_message(&m1).unwrap().unwrap();
        assert_eq!(msg1["status"], "error");
        let blks1: Vec<Value> = serde_json::from_str(msg1["content"].as_str().unwrap()).unwrap();
        assert_eq!(blks1[0]["type"], "error");
        assert_eq!(blks1[0].pointer("/extra/emptyOutput"), Some(&json!(true)));

        // 2. Whitespace-only end_turn -> explicit error/emptyOutput
        let s2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "WHITESPACE_END" }),
                1,
            )
            .await
            .unwrap();
        let m2 = s2["messageId"].as_str().unwrap().to_string();
        let (e2, _) = wait_for_chat_terminal(&events, &m2).await;
        assert_eq!(e2, "chat.stream.failed");
        let msg2 = core.sessions.get_message(&m2).unwrap().unwrap();
        assert_eq!(msg2["status"], "error");
        let blks2: Vec<Value> = serde_json::from_str(msg2["content"].as_str().unwrap()).unwrap();
        assert_eq!(blks2.len(), 1);
        assert_eq!(blks2[0]["type"], "error");

        // 3. Tool-only end_turn -> stays `sent` with tool_call preserved!
        let s3 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "TOOL_ONLY_END" }),
                1,
            )
            .await
            .unwrap();
        let m3 = s3["messageId"].as_str().unwrap().to_string();
        let (e3, _) = wait_for_chat_terminal(&events, &m3).await;
        assert_eq!(e3, "chat.stream.completed");
        let msg3 = core.sessions.get_message(&m3).unwrap().unwrap();
        assert_eq!(msg3["status"], "sent");
        let blks3: Vec<Value> = serde_json::from_str(msg3["content"].as_str().unwrap()).unwrap();
        assert!(
            blks3
                .iter()
                .any(|b| b["type"] == "tool_call" && b["status"] == "success")
        );

        // 4. Normal text end_turn -> `sent`
        let s4 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "TEXT_END" }),
                1,
            )
            .await
            .unwrap();
        let m4 = s4["messageId"].as_str().unwrap().to_string();
        let (e4, _) = wait_for_chat_terminal(&events, &m4).await;
        assert_eq!(e4, "chat.stream.completed");
        let msg4 = core.sessions.get_message(&m4).unwrap().unwrap();
        assert_eq!(msg4["status"], "sent");

        // 5. A23: Refusal with multi-line JS stack trace -> concise error without stack spam!
        let s5 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "REFUSAL_STACK" }),
                1,
            )
            .await
            .unwrap();
        let m5 = s5["messageId"].as_str().unwrap().to_string();
        let (e5, _) = wait_for_chat_terminal(&events, &m5).await;
        assert_eq!(e5, "chat.stream.failed");
        let msg5 = core.sessions.get_message(&m5).unwrap().unwrap();
        assert_eq!(msg5["status"], "error");
        let blks5: Vec<Value> = serde_json::from_str(msg5["content"].as_str().unwrap()).unwrap();
        let err_content = blks5[0]["content"].as_str().unwrap();
        assert!(err_content.contains("请求参数 max_tokens 无效"));
        assert!(
            !err_content.contains("file:///"),
            "raw stack frame must be stripped: {err_content}"
        );
        assert!(
            blks5[0]
                .pointer("/extra/diagnosticDetail")
                .and_then(Value::as_str)
                .is_some_and(|d| d.contains("at Object.doStream")),
            "full diagnostic detail must be preserved in extra: {:?}",
            blks5[0]
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn acp_a21_clear_messages_resets_remote_binding_and_a22_delete_reaps_process() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let workdir = tmp.path().join("work");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();

        let pid_log = tmp.path().join("a21_a22_pids.jsonl");
        let script = tmp.path().join("mock_a21_a22.mjs");
        std::fs::write(
            &script,
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const pidLog = process.env.PID_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const counts = new Map();
let seq = 0;

fs.appendFileSync(pidLog, JSON.stringify({ event: 'spawn', pid: process.pid }) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true } } });
  } else if (msg.method === 'session/new') {
    seq += 1;
    const sid = `remote-${process.pid}-${seq}`;
    counts.set(sid, 0);
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: sid } });
  } else if (msg.method === 'session/load') {
    const sid = msg.params.sessionId;
    if (!counts.has(sid)) counts.set(sid, 1);
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: sid } });
  } else if (msg.method === 'session/prompt') {
    const sid = msg.params.sessionId;
    const p = msg.params?.prompt?.[0]?.text ?? '';
    if (p === 'WAIT_PERM') {
      send({
        jsonrpc: '2.0',
        id: 91,
        method: 'session/request_permission',
        params: {
          sessionId: sid,
          toolCall: { toolCallId: 'wait-del', title: 'Wait' },
          options: [{ optionId: 'allow_once', kind: 'allow_once', name: 'Allow' }]
        }
      });
      return;
    }
    const next = (counts.get(sid) || 0) + 1;
    counts.set(sid, next);
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: sid, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `turn-${next}-${sid}` } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        )
        .unwrap();

        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let storage = Arc::new(StorageRuntime::start_in_process(data_dir.clone()).unwrap());
        let infra = Arc::new(InfraServices::new(
            storage.user_data_dir.clone(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let core = DeepChatCore::new(
            storage,
            infra,
            None,
            None,
            "1.2.1".into(),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
        )
        .unwrap();

        core.handle_route("config.setAcpEnabled", &json!({ "enabled": true }), 1)
            .await
            .unwrap();
        core.handle_route(
            "config.addManualAcpAgent",
            &json!({
                "agent": {
                    "id": "qa-stateful",
                    "name": "QA Stateful",
                    "command": "node",
                    "args": [script.display().to_string()],
                    "env": { "PID_LOG": pid_log.display().to_string() },
                    "enabled": true,
                }
            }),
            1,
        )
        .await
        .unwrap();

        let wd = workdir.display().to_string();

        // Create TWO sessions (s1 to clear & delete, s2 to stay unaffected)
        let c1 = core
            .handle_route(
                "sessions.create",
                &json!({ "agentId": "qa-stateful", "projectDir": wd, "message": "q1" }),
                1,
            )
            .await
            .unwrap();
        let s1 = c1["session"]["id"].as_str().unwrap().to_string();
        let m1 = c1
            .pointer("/initialTurn/messageId")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m1).await.0,
            "chat.stream.completed"
        );
        let reply1 = core.sessions.get_message(&m1).unwrap().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            reply1.contains("turn-1-remote-"),
            "unexpected turn-1 reply: {reply1}"
        );

        let c2 = core
            .handle_route(
                "sessions.create",
                &json!({ "agentId": "qa-stateful", "projectDir": wd, "message": "other1" }),
                1,
            )
            .await
            .unwrap();
        let s2 = c2["session"]["id"].as_str().unwrap().to_string();
        let m2 = c2
            .pointer("/initialTurn/messageId")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m2).await.0,
            "chat.stream.completed"
        );

        // Extract old remote_session_id for s1
        let old_remote_s1: String =
            crate::schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT remote_session_id FROM acp_sessions WHERE id = ?1",
                    params![s1],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
            })
            .unwrap();

        // === A21: clearMessages on s1 resets remote connection & binding! ===
        let cleared = core
            .handle_route("sessions.clearMessages", &json!({ "sessionId": s1 }), 1)
            .await
            .unwrap();
        assert_eq!(cleared["cleared"], true);

        let cleared_remote: Option<String> =
            crate::schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT remote_session_id FROM acp_sessions WHERE id = ?1",
                    params![s1],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(
            cleared_remote.is_none(),
            "clearMessages must clear persisted remote_session_id so restart cannot resume old ID"
        );

        // Next prompt on s1 MUST get `turn-1-` on a BRAND NEW remote session ID!
        let s1_after = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s1, "content": "fresh" }),
                1,
            )
            .await
            .unwrap();
        let m1_after = s1_after["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m1_after).await.0,
            "chat.stream.completed"
        );
        let reply_after = core.sessions.get_message(&m1_after).unwrap().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            reply_after.contains("turn-1-remote-"),
            "must restart at turn-1: {reply_after}"
        );
        assert!(
            !reply_after.contains(&old_remote_s1),
            "must NOT reuse cleared remote session id {old_remote_s1}: {reply_after}"
        );

        // s2 is completely unaffected (continues to turn-2!)
        let s2_t2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s2, "content": "other2" }),
                1,
            )
            .await
            .unwrap();
        let m2_t2 = s2_t2["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m2_t2).await.0,
            "chat.stream.completed"
        );
        let reply_s2 = core.sessions.get_message(&m2_t2).unwrap().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            reply_s2.contains("turn-2-remote-"),
            "other session must stay unaffected: {reply_s2}"
        );

        // === A22: sessions.delete on idle AND permission-waiting sessions tears down child process ===
        let inspect_before = core
            .handle_route(
                "acp.extensions.inspect",
                &json!({ "sessionId": s1, "agentId": "qa-stateful" }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            inspect_before.pointer("/state/connected"),
            Some(&json!(true))
        );

        // Start a permission-waiting turn on s1, then delete s1 while blocked on permission!
        let _ = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s1, "content": "WAIT_PERM" }),
                1,
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let del_res = core
            .handle_route("sessions.delete", &json!({ "sessionId": s1 }), 1)
            .await
            .unwrap();
        assert_eq!(del_res["deleted"], true);

        // Immediately after delete, `acp.extensions.inspect` MUST report `connected: false`!
        let inspect_after = core
            .handle_route(
                "acp.extensions.inspect",
                &json!({ "sessionId": s1, "agentId": "qa-stateful" }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            inspect_after.pointer("/state/connected"),
            Some(&json!(false)),
            "deleted session must immediately report connected=false"
        );

        // Zero orphan `acp_sessions` row for s1!
        let s1_acp_rows: i64 =
            crate::schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM acp_sessions WHERE id = ?1",
                    params![s1],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
            })
            .unwrap();
        assert_eq!(s1_acp_rows, 0);

        // Verify the deleted session's child process actually exited on unix!
        #[cfg(unix)]
        {
            let pids: Vec<i32> = std::fs::read_to_string(&pid_log)
                .unwrap()
                .lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|v| v["pid"].as_i64().map(|p| p as i32))
                .collect();
            // Spawn 0 = s1 initial (killed on clearMessages), Spawn 1 = s2 (still alive!), Spawn 2 = s1 after clear (killed on delete!)
            assert!(pids.len() >= 3, "expected >=3 spawns: {pids:?}");
            let s1_new_pid = pids[2];
            let mut exited = false;
            for _ in 0..30 {
                let alive = std::process::Command::new("kill")
                    .args(["-0", &s1_new_pid.to_string()])
                    .status()
                    .map(|st| st.success())
                    .unwrap_or(false);
                if !alive {
                    exited = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            assert!(
                exited,
                "deleted ACP child pid {s1_new_pid} must exit promptly"
            );
        }

        // Other session s2 STILL works cleanly!
        let s2_t3 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s2, "content": "other3" }),
                1,
            )
            .await
            .unwrap();
        let m2_t3 = s2_t3["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m2_t3).await.0,
            "chat.stream.completed"
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn t09_execution_time_tool_allowlist_blocks_disabled_mode_and_alias_calls() {
        use axum::routing::post;

        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(ws_dir.join("sample.txt"), "QA_FILE_3197\n").unwrap();

        let (core, events) = make_test_core(tmp.path());

        // Scripted OpenAI mock server driven by scenario marker in user message
        let req_log = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let req_log_c = Arc::clone(&req_log);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let log = Arc::clone(&req_log_c);
                async move {
                    let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                    log.lock().unwrap().push(parsed.clone());
                    let msgs = parsed["messages"].as_array().cloned().unwrap_or_default();
                    let last_msg = msgs.last().cloned().unwrap_or(Value::Null);
                    if last_msg["role"] == "tool" {
                        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse.to_string());
                    }
                    let user_txt = last_msg["content"].as_str().unwrap_or("");
                    let tool_calls = match user_txt {
                        "SCENARIO_CODE_DISABLED" => json!([
                            { "index": 0, "id": "tc_proc_1", "type": "function", "function": { "name": "exec_stop", "arguments": "{\"taskId\":\"missing\"}" } },
                            { "index": 1, "id": "tc_proc_alias", "type": "function", "function": { "name": "processes", "arguments": "{\"action\":\"list\"}" } },
                            { "index": 2, "id": "tc_read_1", "type": "function", "function": { "name": "read", "arguments": "{\"path\":\"sample.txt\"}" } }
                        ]),
                        "SCENARIO_AGENT_DISABLED" => json!([
                            { "index": 0, "id": "tc_read_2", "type": "function", "function": { "name": "read", "arguments": "{\"path\":\"sample.txt\"}" } },
                            { "index": 1, "id": "tc_ask_alias", "type": "function", "function": { "name": "question", "arguments": "{\"questions\":[{\"question\":\"Pick?\",\"options\":[{\"label\":\"A\"}]}]}" } },
                            { "index": 2, "id": "tc_orch_alias", "type": "function", "function": { "name": "subagent_orchestrator", "arguments": "{\"action\":\"list\"}" } }
                        ]),
                        "SCENARIO_MINIMAL_MIXED" => json!([
                            { "index": 0, "id": "tc_list_ok", "type": "function", "function": { "name": "glob", "arguments": "{\"pattern\":\"*.txt\"}" } },
                            { "index": 1, "id": "tc_proc_min", "type": "function", "function": { "name": "exec_stop", "arguments": "{\"taskId\":\"missing\"}" } },
                            { "index": 2, "id": "tc_shell_min", "type": "function", "function": { "name": "shell", "arguments": "{\"command\":\"echo hi\",\"title\":\"Echo\"}" } },
                            { "index": 3, "id": "tc_read_ok", "type": "function", "function": { "name": "read", "arguments": "{\"path\":\"sample.txt\"}" } }
                        ]),
                        "SCENARIO_DELEGATED" => {
                            let args = json!({"title":"Read and list", "code":r#"
                                const results = [];
                                for (const [name, args] of [["glob", {pattern:"*.txt"}], ["read", {path:"sample.txt"}]]) {
                                    try { results.push((await tools.call(name, args)).content); }
                                    catch { results.push("unavailable"); }
                                }
                                return results;
                            "#});
                            json!([{ "index": 0, "id": "tc_program", "type": "function",
                                "function": { "name": "run_js", "arguments": args.to_string() } }])
                        }
                        _ => json!([
                            { "index": 0, "id": "tc_model_min_proc", "type": "function", "function": { "name": "exec_stop", "arguments": "{\"taskId\":\"missing\"}" } }
                        ]),
                    };
                    let chunk = json!({
                        "choices": [{
                            "delta": { "tool_calls": tool_calls },
                            "finish_reason": "tool_calls"
                        }]
                    });
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
                    "apiKey": "sk-test-t09",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let extract_tool_messages = |req: &Value| -> Vec<(String, Value)> {
            req["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| {
                    let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
                    let content_str = m["content"].as_str().unwrap_or("");
                    let val: Value =
                        serde_json::from_str(content_str).unwrap_or_else(|_| json!(content_str));
                    (id, val)
                })
                .collect()
        };

        // Scenario (a): Code mode with `process`, `glob`, & `read_file` disabled
        let s_code = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "T09 Code",
                    "projectDir": ws_dir.to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "toolModeOverride": "code",
                    "disabledAgentTools": ["process", "read_file", "glob"],
                }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let r1 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_code, "content": "SCENARIO_CODE_DISABLED" }),
                1,
            )
            .await
            .unwrap();
        let m1 = r1["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m1).await.0,
            "chat.stream.completed"
        );
        {
            let reqs = req_log.lock().unwrap();
            let tool_msgs = extract_tool_messages(reqs.last().unwrap());
            assert_eq!(tool_msgs.len(), 3);
            for (_, v) in &tool_msgs {
                assert_eq!(v["ok"], json!(false), "{tool_msgs:?}");
                assert_eq!(v["isError"], json!(true));
                assert_eq!(v["reason"], json!("tool_disabled_or_unavailable"));
                let serialized = v.to_string();
                assert!(!serialized.contains("QA_FILE_3197"));
                assert!(!serialized.contains("\"processes\":"));
            }
        }
        let msg1 = core.sessions.get_message(&m1).unwrap().unwrap();
        let blks1: Vec<Value> = serde_json::from_str(msg1["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            blks1
                .iter()
                .filter(|b| b["type"] == "tool_call" && b["status"] == "error")
                .count(),
            3
        );
        let tape1 = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": s_code, "mode": "tail", "filters": { "kinds": ["tool_result"], "errorsOnly": true } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(tape1["records"].as_array().unwrap().len(), 3);

        // Scenario (b): Agent mode with `read_file` & `ask_user` disabled (+ `subagent_orchestrator` disallowed in Agent mode)
        let s_agent = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "T09 Agent",
                    "projectDir": ws_dir.to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "disabledAgentTools": ["read_file", "ask_user"],
                }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let r2 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_agent, "content": "SCENARIO_AGENT_DISABLED" }),
                1,
            )
            .await
            .unwrap();
        let m2 = r2["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m2).await.0,
            "chat.stream.completed"
        );
        {
            let reqs = req_log.lock().unwrap();
            let tool_msgs = extract_tool_messages(reqs.last().unwrap());
            assert_eq!(tool_msgs.len(), 3);
            assert_eq!(tool_msgs[0].1["tool"], json!("read"));
            assert_eq!(tool_msgs[1].1["tool"], json!("ask_user"));
            assert_eq!(tool_msgs[2].1["tool"], json!("agent"));
            for (_, v) in &tool_msgs {
                assert_eq!(v["ok"], json!(false));
                assert_eq!(v["isError"], json!(true));
                assert!(!v.to_string().contains("QA_FILE_3197"));
            }
        }

        // Scenario (c): Minimal mode multi-tool round (`glob` + `read` allowed via Dim native; `exec_stop` + `shell` blocked)
        let s_min = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "T09 Minimal",
                    "projectDir": ws_dir.to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "toolModeOverride": "minimal",
                }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let r3 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_min, "content": "SCENARIO_MINIMAL_MIXED" }),
                1,
            )
            .await
            .unwrap();
        let m3 = r3["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m3).await.0,
            "chat.stream.completed"
        );
        {
            let reqs = req_log.lock().unwrap();
            let tool_msgs = extract_tool_messages(reqs.last().unwrap());
            assert_eq!(tool_msgs.len(), 4);
            assert!(
                tool_msgs[0].1.to_string().contains("sample.txt"),
                "glob must list sample.txt in minimal mode: {:?}",
                tool_msgs[0]
            );
            assert_eq!(tool_msgs[1].1["ok"], json!(false));
            assert_eq!(tool_msgs[1].1["tool"], json!("exec_stop"));
            assert_eq!(tool_msgs[1].1["toolMode"], json!("minimal"));
            assert_eq!(tool_msgs[2].1["ok"], json!(false));
            assert_eq!(tool_msgs[2].1["tool"], json!("exec"));
            assert!(
                tool_msgs[3].1.to_string().contains("QA_FILE_3197"),
                "read must return sample.txt contents in minimal mode: {:?}",
                tool_msgs[3]
            );
        }

        // The same program must respect disabled tools and see them again on a new run.
        let blocked = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_code, "content": "SCENARIO_DELEGATED" }),
                1,
            )
            .await
            .unwrap();
        let blocked_id = blocked["messageId"].as_str().unwrap();
        assert_eq!(
            wait_for_chat_terminal(&events, blocked_id).await.0,
            "chat.stream.completed"
        );
        {
            let reqs = req_log.lock().unwrap();
            let results = extract_tool_messages(reqs.last().unwrap());
            assert_eq!(
                results.last().unwrap().1,
                json!(["unavailable", "unavailable"])
            );
        }
        core.handle_route(
            "sessions.updateDisabledAgentTools",
            &json!({ "sessionId": s_code, "disabledAgentTools": [] }),
            1,
        )
        .await
        .unwrap();
        // Re-enabling a delegated tool must not make it callable directly.
        let direct = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_code, "content": "SCENARIO_CODE_DISABLED" }),
                1,
            )
            .await
            .unwrap();
        let direct_id = direct["messageId"].as_str().unwrap();
        assert_eq!(
            wait_for_chat_terminal(&events, direct_id).await.0,
            "chat.stream.completed"
        );
        {
            let reqs = req_log.lock().unwrap();
            let direct_msgs = extract_tool_messages(reqs.last().unwrap());
            let tail: Vec<_> = direct_msgs.iter().rev().take(3).collect();
            assert_eq!(tail.len(), 3);
            assert!(
                tail.iter().all(
                    |(_, v)| v["ok"] == json!(false) && !v.to_string().contains("QA_FILE_3197")
                ),
                "direct tool calls in code mode must remain blocked: {tail:?}"
            );
        }
        let r4 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_code, "content": "SCENARIO_DELEGATED" }),
                1,
            )
            .await
            .unwrap();
        let m4 = r4["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m4).await.0,
            "chat.stream.completed"
        );

        let msg4 = core.sessions.get_message(&m4).unwrap().unwrap();
        let blocks: Vec<Value> = serde_json::from_str(msg4["content"].as_str().unwrap()).unwrap();
        let calls: Vec<_> = blocks.iter().filter(|b| b["type"] == "tool_call").collect();
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|b| b["status"] == "success"));
        assert_eq!(
            calls
                .iter()
                .map(|b| b["id"].as_str().unwrap())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
        assert_eq!(
            calls
                .iter()
                .filter(|b| b["tool_call"]["parentCallId"] == "tc_program")
                .count(),
            2
        );
        assert!(calls.iter().any(|b| {
            b["tool_call"]["name"] == "run_js"
                && b["tool_call"]["response"]
                    .as_str()
                    .unwrap()
                    .contains("QA_FILE_3197")
        }));

        // Scenario (d): Switching model to one whose catalog `defaultToolMode` is `"minimal"` gates `exec_stop`!
        schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
            let now = schema::now_ms();
            conn.execute(
                "INSERT OR REPLACE INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at) VALUES (?1, ?2, ?3, 'custom', ?4, ?5, ?5)",
                rusqlite::params!["openai:gpt-mini-only", "openai", "gpt-mini-only", r#"{"defaultToolMode":"minimal"}"#, now],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let s_mod = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "T09 Model Switch",
                    "projectDir": ws_dir.to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-mini-only",
                }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let r5 = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": s_mod, "content": "SCENARIO_MODEL_MINIMAL" }),
                1,
            )
            .await
            .unwrap();
        let m5 = r5["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &m5).await.0,
            "chat.stream.completed"
        );
        {
            let reqs = req_log.lock().unwrap();
            let msgs = extract_tool_messages(reqs.last().unwrap());
            assert_eq!(msgs.len(), 1);
            assert_eq!(msgs[0].1["ok"], json!(false));
            assert_eq!(msgs[0].1["tool"], json!("exec_stop"));
            assert_eq!(msgs[0].1["toolMode"], json!("minimal"));
        }

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn t10_member_approval_requires_live_pending_waiter_and_never_mutates_idle_branch() {
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let ws_dir = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let (core, events) = make_test_core(tmp.path());

        let child_steps = Arc::new(AtomicUsize::new(0));
        let cs_c = Arc::clone(&child_steps);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let c = Arc::clone(&cs_c);
                async move {
                    let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                    let msgs = parsed["messages"].as_array().cloned().unwrap_or_default();
                    let last = msgs.last().cloned().unwrap_or(Value::Null);
                    if last["role"] == "tool" {
                        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"child wrote file\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse.to_string());
                    }
                    let _ = c.fetch_add(1, Ordering::SeqCst);
                    let args = json!({
                        "title":"Write file",
                        "code":"return await tools.call('write',{path:'approved.txt',content:'ok-t10'})"
                    }).to_string();
                    let chunk = json!({
                        "choices": [{
                            "delta": {
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "tc_child_write_1",
                                    "type": "function",
                                    "function": { "name": "run_js", "arguments": args }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }]
                    });
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
                    "apiKey": "sk-test-t10",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        // Parent in Code mode with `default` permission mode so spawned child prompts for write_file approval!
        let parent_sid = core
            .handle_route(
                "sessions.create",
                &json!({
                    "title": "T10 Parent",
                    "projectDir": ws_dir.to_string_lossy(),
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "toolModeOverride": "code",
                    "permissionMode": "default",
                }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 1. Create idle branch WITHOUT prompt (name=demo -> status=idle, lastTurnSeq=0)
        let branch = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "branch",
                &json!({ "action": "create", "name": "demo" }),
            )
            .await
            .unwrap();
        let idle_did = branch["delegationId"].as_str().unwrap().to_string();
        assert_eq!(branch["status"], "idle");
        let before_idle = core
            .handle_route(
                "orchestration.liveDelegation.inspect",
                &json!({ "parentSessionId": parent_sid, "delegationId": idle_did }),
                1,
            )
            .await
            .unwrap();
        let initial_rev = before_idle
            .pointer("/delegation/delegation/revision")
            .unwrap()
            .as_i64()
            .unwrap();
        assert_eq!(
            before_idle.pointer("/delegation/delegation/status"),
            Some(&json!("idle"))
        );
        assert_eq!(
            before_idle.pointer("/delegation/delegation/lastTurnSeq"),
            Some(&json!(0))
        );

        // Calling member_approval_allow and member_approval_reject on idle branch with missing toolCallId
        // MUST return ok=false, isError=true, resumed=false AND leave status=idle & revision UNCHANGED!
        let allow_idle = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "member_approval_allow",
                &json!({ "delegationId": idle_did, "toolCallId": "missing" }),
            )
            .await
            .unwrap();
        assert_eq!(allow_idle["ok"], json!(false));
        assert_eq!(allow_idle["isError"], json!(true));
        assert_eq!(allow_idle["resumed"], json!(false));
        assert_eq!(allow_idle["approved"], json!(false));
        assert_eq!(allow_idle["rejected"], json!(false));
        assert_eq!(allow_idle["reason"], json!("no_pending_approval"));

        let reject_idle = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "member_approval_reject",
                &json!({ "delegationId": idle_did, "toolCallId": "missing" }),
            )
            .await
            .unwrap();
        assert_eq!(reject_idle["ok"], json!(false));
        assert_eq!(reject_idle["isError"], json!(true));
        assert_eq!(reject_idle["resumed"], json!(false));
        assert_eq!(reject_idle["approved"], json!(false));
        assert_eq!(reject_idle["rejected"], json!(false));
        assert_eq!(reject_idle["reason"], json!("no_pending_approval"));

        let after_idle = core
            .handle_route(
                "orchestration.liveDelegation.inspect",
                &json!({ "parentSessionId": parent_sid, "delegationId": idle_did }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(
            after_idle.pointer("/delegation/delegation/status"),
            Some(&json!("idle"))
        );
        assert_eq!(
            after_idle
                .pointer("/delegation/delegation/revision")
                .unwrap()
                .as_i64()
                .unwrap(),
            initial_rev,
            "idle branch revision MUST NOT change on rejected/unmatched approval calls"
        );

        // Direct guard check on SessionService::record_member_approval_event for idle branch
        assert!(
            core.sessions
                .record_member_approval_event(&parent_sid, &idle_did, true, None)
                .is_err(),
            "record_member_approval_event must refuse mutating an idle delegation"
        );

        // 2. Spawn a REAL child delegation that pauses awaiting write_file permission!
        let spawned = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "agent",
                &json!({ "action": "spawn", "title": "Writer", "prompt": "Write approved.txt" }),
            )
            .await
            .unwrap();
        let active_did = spawned["delegationId"].as_str().unwrap().to_string();
        let child_sid = spawned["childSessionId"].as_str().unwrap().to_string();

        let call_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let call = events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(n, p)| n == "chat.stream.updated" && p["sessionId"] == child_sid)
                    .filter_map(|(_, p)| p["blocks"].as_array())
                    .flatten()
                    .find(|b| {
                        b["action_type"] == "tool_call_permission" && b["status"] == "pending"
                    })
                    .map(|b| b["tool_call"]["id"].clone());
                if let Some(id) = call {
                    break id;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("child delegation must pause on pending write_file permission");
        assert_ne!(call_id, "tc_child_write_1");

        let rev_before_real = core
            .handle_route(
                "orchestration.liveDelegation.inspect",
                &json!({ "parentSessionId": parent_sid, "delegationId": active_did }),
                1,
            )
            .await
            .unwrap()
            .pointer("/delegation/delegation/revision")
            .unwrap()
            .as_i64()
            .unwrap();

        // Wrong toolCallId while a DIFFERENT approval is pending -> `not_found`, revision untouched!
        let wrong_id = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "member_approval_allow",
                &json!({ "delegationId": active_did, "toolCallId": "wrong-id" }),
            )
            .await
            .unwrap();
        assert_eq!(wrong_id["ok"], json!(false));
        assert_eq!(wrong_id["isError"], json!(true));
        assert_eq!(wrong_id["resumed"], json!(false));
        assert_eq!(wrong_id["reason"], json!("not_found"));
        let rev_after_wrong = core
            .handle_route(
                "orchestration.liveDelegation.inspect",
                &json!({ "parentSessionId": parent_sid, "delegationId": active_did }),
                1,
            )
            .await
            .unwrap()
            .pointer("/delegation/delegation/revision")
            .unwrap()
            .as_i64()
            .unwrap();
        assert_eq!(rev_after_wrong, rev_before_real);

        // Real toolCallId -> resolves EXACTLY ONCE, resumes child, writes file, bumps revision by 1!
        let resolved = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "member_approval_allow",
                &json!({ "delegationId": active_did, "toolCallId": call_id }),
            )
            .await
            .unwrap();
        assert_eq!(resolved["ok"], json!(true));
        assert_eq!(resolved["isError"], json!(false));
        assert_eq!(resolved["resumed"], json!(true));
        assert_eq!(resolved["approved"], json!(true));
        let rev_after_resolved = resolved
            .pointer("/delegation/revision")
            .unwrap()
            .as_i64()
            .unwrap();
        assert_eq!(rev_after_resolved, rev_before_real + 1);

        // Duplicate decision on the SAME toolCallId -> `already_resolved`, revision unchanged!
        let dup = core
            .tools
            .execute_builtin_tool(
                &parent_sid,
                None,
                "member_approval_reject",
                &json!({ "delegationId": active_did, "toolCallId": call_id }),
            )
            .await
            .unwrap();
        assert_eq!(dup["ok"], json!(false));
        assert_eq!(dup["isError"], json!(true));
        assert_eq!(dup["resumed"], json!(false));
        assert_eq!(dup["reason"], json!("already_resolved"));
        let rev_after_dup = core
            .handle_route(
                "orchestration.liveDelegation.inspect",
                &json!({ "parentSessionId": parent_sid, "delegationId": active_did }),
                1,
            )
            .await
            .unwrap()
            .pointer("/delegation/delegation/revision")
            .unwrap()
            .as_i64()
            .unwrap();
        assert_eq!(rev_after_dup, rev_after_resolved);

        // Confirm child actually completed and wrote the approved file!
        let done_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < done_deadline {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, p)| n == "chat.stream.completed" && p["sessionId"] == child_sid)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            std::fs::read_to_string(ws_dir.join("approved.txt")).unwrap(),
            "ok-t10"
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn b05_structured_tool_failure_propagates_to_message_blocks_and_trace_without_secret_leak()
     {
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());

        let tool_invocations = Arc::new(AtomicUsize::new(0));
        let ti_c = Arc::clone(&tool_invocations);
        core.chat.set_tool_executor(Arc::new(move |_sid, call_id, _name, _args| {
            let calls = Arc::clone(&ti_c);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                match call_id.as_str() {
                    "tc_type_partial" => Ok(json!({
                        "ok": false,
                        "isError": true,
                        "status": "partial",
                        "typed": 2,
                        "requestedLength": 5,
                        "actualLength": 2,
                        "expectedLength": 5,
                        "actual": "12",
                        "expected": "12345",
                        "reason": "maxlength_or_truncated",
                        "summary": "yo_browser_type failed [partial] (maxlength_or_truncated): typed 2/5 chars into input (actualLength=2, expectedLength=5)",
                        "error": "yo_browser_type failed [partial] (maxlength_or_truncated)",
                    })
                    .to_string()),
                    "tc_type_password_fail" => Ok(json!({
                        "ok": false,
                        "isError": true,
                        "status": "not_written",
                        "typed": 0,
                        "requestedLength": 14,
                        "actualLength": 0,
                        "expectedLength": 14,
                        "actual": Value::Null,
                        "expected": Value::Null,
                        "sensitive": true,
                        "redacted": true,
                        "reason": "readonly_or_disabled",
                        "summary": "yo_browser_type failed [not_written] (readonly_or_disabled): typed 0/14 chars into input (actualLength=0, expectedLength=14)",
                        "error": "yo_browser_type failed [not_written] (readonly_or_disabled)",
                    })
                    .to_string()),
                    _ => Ok(json!({
                        "ok": true,
                        "isError": false,
                        "status": "written",
                        "typed": 3,
                        "requestedLength": 3,
                        "actualLength": 3,
                        "expectedLength": 3,
                        "summary": "yo_browser_type wrote 3/3 chars into input (actualLength=3, expectedLength=3)",
                    })
                    .to_string()),
                }
            })
        }));

        let captured_reqs = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let cr_c = Arc::clone(&captured_reqs);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let reqs = Arc::clone(&cr_c);
                async move {
                    let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                    reqs.lock().unwrap().push(parsed.clone());
                    let msgs = parsed["messages"].as_array().cloned().unwrap_or_default();
                    let last = msgs.last().cloned().unwrap_or(Value::Null);
                    if last["role"] == "tool" {
                        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Observed failure\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse.to_string());
                    }
                    let chunk = json!({
                        "choices": [{
                            "delta": {
                                "tool_calls": [
                                    { "index": 0, "id": "tc_type_partial", "type": "function", "function": { "name": "yo_browser_type", "arguments": "{\"text\":\"12345\"}" } },
                                    { "index": 1, "id": "tc_type_password_fail", "type": "function", "function": { "name": "yo_browser_type", "arguments": "{\"text\":\"SuperSecret!99\"}" } },
                                    { "index": 2, "id": "tc_type_ok", "type": "function", "function": { "name": "yo_browser_type", "arguments": "{\"text\":\"abc\"}" } }
                                ]
                            },
                            "finish_reason": "tool_calls"
                        }]
                    });
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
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
                    "apiKey": "sk-test-b05",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let sid = core
            .handle_route(
                "sessions.create",
                &json!({ "title": "B05 Test", "providerId": "openai", "modelId": "gpt-4o" }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let sent = core
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid, "content": "Type into inputs" }),
                1,
            )
            .await
            .unwrap();
        let msg_id = sent["messageId"].as_str().unwrap().to_string();
        assert_eq!(
            wait_for_chat_terminal(&events, &msg_id).await.0,
            "chat.stream.completed"
        );

        // Never auto-retry failed yo_browser_type: exactly 3 tool invocations for 3 tool calls!
        assert_eq!(tool_invocations.load(Ordering::SeqCst), 3);

        // 1. Model follow-up request receives full structured JSON (`partial`, lengths, reason) without raw password!
        {
            let reqs = captured_reqs.lock().unwrap();
            assert_eq!(reqs.len(), 2);
            let tool_msgs: Vec<Value> = reqs[1]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool")
                .cloned()
                .collect();
            assert_eq!(tool_msgs.len(), 3);
            let partial_payload: Value =
                serde_json::from_str(tool_msgs[0]["content"].as_str().unwrap()).unwrap();
            assert_eq!(partial_payload["ok"], json!(false));
            assert_eq!(partial_payload["isError"], json!(true));
            assert_eq!(partial_payload["status"], json!("partial"));
            assert_eq!(partial_payload["actualLength"], json!(2));
            assert_eq!(partial_payload["expectedLength"], json!(5));
            assert_eq!(partial_payload["reason"], json!("maxlength_or_truncated"));

            let pw_raw = tool_msgs[1]["content"].as_str().unwrap();
            assert!(!pw_raw.contains("SuperSecret!99"));
            let pw_payload: Value = serde_json::from_str(pw_raw).unwrap();
            assert_eq!(pw_payload["redacted"], json!(true));
            assert_eq!(pw_payload["status"], json!("not_written"));
        }

        // 2. Persisted `deepchat_messages` blocks mark BOTH failures as `"error"` and the good one as `"success"`!
        let msg = core.sessions.get_message(&msg_id).unwrap().unwrap();
        let blks: Vec<Value> = serde_json::from_str(msg["content"].as_str().unwrap()).unwrap();
        let find_blk = |id: &str| {
            blks.iter()
                .find(|b| b.pointer("/tool_call/id").and_then(Value::as_str) == Some(id))
                .unwrap()
        };
        assert_eq!(find_blk("tc_type_partial")["status"], json!("error"));
        assert_eq!(find_blk("tc_type_password_fail")["status"], json!("error"));
        assert_eq!(find_blk("tc_type_ok")["status"], json!("success"));

        // 3. `deepchat_tape_entries` Error filter finds BOTH failures, marks `isError=true`, `status=error`,
        //    NEVER says `"succeeded"`, and NEVER leaks the password!
        let err_tape = core
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_result"], "errorsOnly": true } }),
                1,
            )
            .await
            .unwrap();
        let err_records = err_tape["records"].as_array().unwrap();
        assert_eq!(
            err_records.len(),
            2,
            "Trace Inspector Error filter must find both failed yo_browser_type calls"
        );
        for rec in err_records {
            assert_eq!(rec.pointer("/facts/isError"), Some(&json!(true)));
            assert_eq!(rec.pointer("/facts/status"), Some(&json!("error")));
            let preview = rec
                .pointer("/facts/contentPreview")
                .and_then(Value::as_str)
                .unwrap_or("");
            assert!(
                !preview.contains("succeeded"),
                "failed trace preview must NOT say succeeded: {preview}"
            );
            assert!(
                !preview.contains("SuperSecret!99"),
                "trace preview must NEVER leak raw password: {preview}"
            );
        }

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn t11_tools_list_definitions_resolves_draft_mode_agent_and_model_context() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());

        let extract_names = |res: &Value| -> Vec<String> {
            res["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|t| {
                    t.pointer("/function/name")
                        .and_then(Value::as_str)
                        .map(String::from)
                })
                .collect()
        };

        // 1. Draft Code mode (no conversationId) -> exposes all 5 orchestration tools + Dim native tools + Memory/KB/Skill tools
        let code_res = core
            .handle_route("tools.listDefinitions", &json!({ "toolMode": "code" }), 1)
            .await
            .unwrap();
        let code_names = extract_names(&code_res);
        for expected in [
            "agent",
            "branch",
            "goal_update",
            "member_approval_allow",
            "member_approval_reject",
            "exec",
            "exec_stop",
            "write",
            "read",
            "memory_recall",
            "query_knowledge",
            "skill_list_active",
        ] {
            assert!(
                code_names.contains(&expected.to_string()),
                "draft code mode missing `{expected}` in {code_names:?}"
            );
        }

        // 2. Draft Agent mode -> includes exec/exec_stop, excludes orchestration tools
        let agent_res = core
            .handle_route("tools.listDefinitions", &json!({ "toolMode": "agent" }), 1)
            .await
            .unwrap();
        let agent_names = extract_names(&agent_res);
        assert!(agent_names.contains(&"exec".to_string()));
        assert!(agent_names.contains(&"exec_stop".to_string()));
        assert!(!agent_names.contains(&"agent".to_string()));
        assert!(!agent_names.contains(&"branch".to_string()));
        assert!(!agent_names.contains(&"goal_update".to_string()));
        assert!(!agent_names.contains(&"member_approval_allow".to_string()));
        assert!(!agent_names.contains(&"member_approval_reject".to_string()));

        // 3. Draft Minimal mode -> excludes exec, exec_stop, write, edit, and orchestration tools
        let minimal_res = core
            .handle_route(
                "tools.listDefinitions",
                &json!({ "toolMode": "minimal" }),
                1,
            )
            .await
            .unwrap();
        let minimal_names = extract_names(&minimal_res);
        assert!(minimal_names.contains(&"read".to_string()));
        assert!(minimal_names.contains(&"ask_user".to_string()));
        for disallowed in [
            "exec",
            "exec_stop",
            "execute",
            "write",
            "edit",
            "agent",
            "branch",
            "goal_update",
            "member_approval_allow",
            "member_approval_reject",
        ] {
            assert!(
                !minimal_names.contains(&disallowed.to_string()),
                "draft minimal mode must exclude `{disallowed}`"
            );
        }

        // 4. Draft Code mode with ACP chatMode -> excludes orchestration tools
        let acp_res = core
            .handle_route(
                "tools.listDefinitions",
                &json!({ "toolMode": "code", "chatMode": "acp agent" }),
                1,
            )
            .await
            .unwrap();
        let acp_names = extract_names(&acp_res);
        assert!(!acp_names.contains(&"agent".to_string()));
        assert!(!acp_names.contains(&"branch".to_string()));

        // 5. Draft without explicit toolMode falls back to model_configs `defaultToolMode`
        schema::with_main_db(&core.storage, &core.main_db_handle, |conn| {
            let now = schema::now_ms();
            conn.execute(
                "INSERT OR REPLACE INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at) VALUES (?1, ?2, ?3, 'custom', ?4, ?5, ?5)",
                rusqlite::params!["openai:gpt-coder", "openai", "gpt-coder", r#"{"defaultToolMode":"code"}"#, now],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let model_default_res = core
            .handle_route(
                "tools.listDefinitions",
                &json!({ "providerId": "openai", "modelId": "gpt-coder" }),
                1,
            )
            .await
            .unwrap();
        let model_default_names = extract_names(&model_default_res);
        assert!(model_default_names.contains(&"agent".to_string()));
        assert!(model_default_names.contains(&"branch".to_string()));

        // 6. Draft disabledAgentTools canonical filtering (`exec_stop`/`read_file` disable Dim `exec_stop`/`read`)
        let filtered_res = core
            .handle_route(
                "tools.listDefinitions",
                &json!({ "toolMode": "code", "disabledAgentTools": ["exec_stop", "read_file"] }),
                1,
            )
            .await
            .unwrap();
        let filtered_names = extract_names(&filtered_res);
        assert!(!filtered_names.contains(&"exec_stop".to_string()));
        assert!(!filtered_names.contains(&"read".to_string()));
        assert!(filtered_names.contains(&"agent".to_string()));

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn t13_pending_ask_user_persists_and_recovers_idempotently_across_restart() {
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        let step_counter = Arc::new(AtomicUsize::new(0));
        let sc_c = Arc::clone(&step_counter);
        let mock_app = axum::Router::new().route(
            "/v1/chat/completions",
            post(move |body: String| {
                let c = Arc::clone(&sc_c);
                async move {
                    let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                    let msgs = parsed["messages"].as_array().cloned().unwrap_or_default();
                    let last = msgs.last().cloned().unwrap_or(Value::Null);
                    let user_first = msgs
                        .iter()
                        .find(|m| m["role"] == "user")
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or("");
                    if last["role"] == "tool" {
                        if user_first == "HANG_AFTER_SUBMIT" {
                            // Hold stream open indefinitely to simulate crash AFTER user submits answer!
                            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        }
                        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Got your choice\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        return ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], sse.to_string());
                    }
                    let _ = c.fetch_add(1, Ordering::SeqCst);
                    let args = serde_json::to_string(&json!({
                        "questions": [{
                            "id": "fruit",
                            "header": "Fruit Choice",
                            "question": "Pick Plum or Lime",
                            "options": [{ "label": "Plum" }, { "label": "Lime" }],
                            "multiSelect": false,
                            "allowCustom": true
                        }]
                    }))
                    .unwrap();
                    let chunk = json!({
                        "choices": [{
                            "delta": {
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "tc_ask_fruit",
                                    "type": "function",
                                    "function": { "name": "ask_user", "arguments": args }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }]
                    });
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let boot_core = |dir: &std::path::Path| {
            let events: Arc<std::sync::Mutex<Vec<(String, Value)>>> =
                Arc::new(std::sync::Mutex::new(Vec::new()));
            let ev_sink = Arc::clone(&events);
            let storage = Arc::new(StorageRuntime::start_in_process(dir.to_path_buf()).unwrap());
            let infra = Arc::new(InfraServices::new(
                storage.user_data_dir.clone(),
                None,
                Arc::new(|_| {}),
                Arc::new(|_| {}),
            ));
            let core = Arc::new(
                DeepChatCore::new(
                    storage,
                    infra,
                    None,
                    None,
                    "1.2.1".into(),
                    Arc::new(move |name, payload| {
                        ev_sink.lock().unwrap().push((name, payload));
                    }),
                )
                .unwrap(),
            );
            (core, events)
        };

        fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) {
            std::fs::create_dir_all(dst).unwrap();
            for entry in std::fs::read_dir(src).unwrap().flatten() {
                let path = entry.path();
                let target = dst.join(entry.file_name());
                if path.is_dir() {
                    copy_dir_recursive(&path, &target);
                } else if path.is_file() {
                    let _ = std::fs::copy(&path, &target);
                }
            }
        }
        let snapshot_db_dir =
            |src_core: &DeepChatCore, src_dir: &std::path::Path, dst_dir: &std::path::Path| {
                let _ = schema::with_main_db(&src_core.storage, &src_core.main_db_handle, |conn| {
                    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                    Ok(())
                });
                copy_dir_recursive(src_dir, dst_dir);
            };

        // === Boot 1: Ask Plum or Lime, verify durable persistence on disk, then snapshot crash state ===
        let (core1, events1) = boot_core(&data_dir);
        core1
            .providers
            .upsert_provider(
                &json!({
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": "sk-test-t13",
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "enable": true,
                    "custom": false,
                }),
                None,
            )
            .unwrap();

        let sid_waiting = core1
            .handle_route(
                "sessions.create",
                &json!({ "title": "T13 Waiting", "providerId": "openai", "modelId": "gpt-4o" }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let sent = core1
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid_waiting, "content": "Ask me fruit" }),
                1,
            )
            .await
            .unwrap();
        let msg_waiting = sent["messageId"].as_str().unwrap().to_string();

        // Wait until `question_request` is emitted and persisted on disk while turn is awaiting input
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut saw_q = false;
        while std::time::Instant::now() < deadline {
            if events1.lock().unwrap().iter().any(|(n, p)| {
                n == "chat.stream.updated"
                    && p["sessionId"] == sid_waiting
                    && p["blocks"].as_array().is_some_and(|blks| {
                        blks.iter().any(|b| {
                            b.get("action_type").and_then(Value::as_str) == Some("question_request")
                                && b["status"] == "pending"
                        })
                    })
            }) {
                saw_q = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(saw_q, "ask_user must emit pending question_request");

        // Verify BEFORE restart: pending question snapshot is ALREADY durably written in SQLite!
        let persisted_live = core1.sessions.get_message(&msg_waiting).unwrap().unwrap();
        assert_eq!(persisted_live["status"], json!("pending"));
        let live_blks: Vec<Value> =
            serde_json::from_str(persisted_live["content"].as_str().unwrap()).unwrap();
        assert!(
            live_blks.iter().any(|b| {
                b["action_type"] == "question_request"
                    && b["status"] == "pending"
                    && b["content"].as_str().is_some_and(|s| s.contains("Plum"))
                    && b.pointer("/extra/needsUserAction") == Some(&json!(true))
                    && b.pointer("/extra/interactionStatus") == Some(&json!("pending"))
            }),
            "pending ask_user snapshot must be persisted to SQLite BEFORE restart: {live_blks:?}"
        );

        // Snapshot exact on-disk crash state while `core1` is still paused waiting for user input!
        let crash_dir_1 = tmp.path().join("data-crash-waiting");
        snapshot_db_dir(&core1, &data_dir, &crash_dir_1);
        core1.chat.cancel_session_stream(&sid_waiting);
        core1.shutdown_async().await;

        // === Boot 2: Fresh DeepChatCore on crash snapshot -> reconciles interrupted ask_user cleanly & idempotently ===
        let calls_before_restart = step_counter.load(Ordering::SeqCst);
        let (core2, _events2) = boot_core(&crash_dir_1);
        // Reopen twice to prove strict idempotency!
        let restored1 = core2
            .handle_route("sessions.restore", &json!({ "sessionId": sid_waiting }), 1)
            .await
            .unwrap();
        let restored2 = core2
            .handle_route(
                "sessions.listMessagesPage",
                &json!({ "sessionId": sid_waiting }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(restored1["messages"], restored2["messages"]);

        // Zero automatic replay of prior model/tool turns!
        assert_eq!(step_counter.load(Ordering::SeqCst), calls_before_restart);

        let msgs = restored2["messages"].as_array().unwrap();
        let assistant = msgs.iter().find(|m| m["id"] == msg_waiting).unwrap();
        assert_eq!(
            assistant["status"],
            json!("error"),
            "stale pending ask_user assistant row must converge to `error`"
        );
        let meta: Value = serde_json::from_str(assistant["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(meta["runOutcome"], json!("interrupted"));
        assert_eq!(meta["recoverable"], json!(true));

        let blks: Vec<Value> =
            serde_json::from_str(assistant["content"].as_str().unwrap()).unwrap();
        let q_blk = blks
            .iter()
            .find(|b| b["action_type"] == "question_request")
            .expect("question snapshot must be preserved after restart");
        assert_eq!(q_blk["status"], json!("error"));
        assert!(q_blk["content"].as_str().unwrap().contains("Plum"));
        assert_eq!(q_blk.pointer("/extra/needsUserAction"), Some(&json!(false)));
        assert_eq!(q_blk.pointer("/extra/interrupted"), Some(&json!(true)));
        assert_eq!(q_blk.pointer("/extra/recoverable"), Some(&json!(true)));
        assert_eq!(
            q_blk.pointer("/extra/questionResolution"),
            Some(&json!("interrupted"))
        );

        // T21: interrupted question_request carries retryable/interruptedReason cleanly without
        // appending a redundant English `type: "error"` block.
        assert_eq!(q_blk.pointer("/extra/retryable"), Some(&json!(true)));
        assert_eq!(
            q_blk.pointer("/extra/interruptedReason"),
            Some(&json!("app_restarted_while_waiting_for_answer"))
        );
        let err_blks: Vec<&Value> = blks
            .iter()
            .filter(|b| {
                b["type"] == "error" && b.pointer("/extra/interrupted") == Some(&json!(true))
            })
            .collect();
        assert!(err_blks.is_empty());

        // Exactly 1 `tool_call` and 1 terminal interrupted `tool_result` in trace (idempotent!)
        let tape_calls = core2
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid_waiting, "mode": "tail", "filters": { "kinds": ["tool_call"] } }),
                1,
            )
            .await
            .unwrap();
        let tape_results = core2
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid_waiting, "mode": "tail", "filters": { "kinds": ["tool_result"] } }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(tape_calls["records"].as_array().unwrap().len(), 1);
        let res_recs = tape_results["records"].as_array().unwrap();
        assert_eq!(res_recs.len(), 1);
        assert_eq!(res_recs[0].pointer("/facts/isError"), Some(&json!(true)));
        assert_eq!(
            res_recs[0].pointer("/facts/status"),
            Some(&json!("interrupted"))
        );
        assert!(
            res_recs[0]
                .pointer("/facts/contentPreview")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains("Interrupted before user answered")
        );

        // === Boot 2b: Crash AFTER user submits answer -> preserves answer & does NOT duplicate tool_result! ===
        let sid_post = core2
            .handle_route(
                "sessions.create",
                &json!({ "title": "T13 Post Submit", "providerId": "openai", "modelId": "gpt-4o" }),
                1,
            )
            .await
            .unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let sent_post = core2
            .handle_route(
                "chat.sendMessage",
                &json!({ "sessionId": sid_post, "content": "HANG_AFTER_SUBMIT" }),
                1,
            )
            .await
            .unwrap();
        let mid_post = sent_post["messageId"].as_str().unwrap().to_string();

        // Wait until ask_user is pending, then submit "Plum"!
        let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < dl {
            let cur = core2.sessions.get_message(&mid_post).unwrap().unwrap();
            if cur["content"]
                .as_str()
                .unwrap_or("")
                .contains("question_request")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let ans = core2
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId": sid_post,
                    "messageId": mid_post,
                    "toolCallId": "tc_ask_fruit",
                    "response": { "kind": "question_option", "optionLabel": "Plum" }
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(ans["resumed"], json!(true));

        // Wait until answered snapshot is persisted on disk while model hangs on follow-up
        let dl2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < dl2 {
            let cur = core2.sessions.get_message(&mid_post).unwrap().unwrap();
            if cur["content"].as_str().unwrap_or("").contains("replied") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let crash_dir_2 = tmp.path().join("data-crash-post-submit");
        snapshot_db_dir(&core2, &crash_dir_1, &crash_dir_2);
        core2.chat.cancel_session_stream(&sid_post);
        core2.shutdown_async().await;

        // === Boot 3: Restart after submission -> answer preserved, 1 tool_result (success), turn error/retryable ===
        let (core3, _events3) = boot_core(&crash_dir_2);
        let restored_post = core3
            .handle_route("sessions.restore", &json!({ "sessionId": sid_post }), 1)
            .await
            .unwrap();
        let post_msg = restored_post["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == mid_post)
            .unwrap();
        assert_eq!(post_msg["status"], json!("error"));
        let post_blks: Vec<Value> =
            serde_json::from_str(post_msg["content"].as_str().unwrap()).unwrap();
        let post_q = post_blks
            .iter()
            .find(|b| b["action_type"] == "question_request")
            .unwrap();
        assert_eq!(
            post_q.pointer("/extra/questionResolution"),
            Some(&json!("replied"))
        );
        assert_eq!(post_q.pointer("/extra/answerText"), Some(&json!("Plum")));

        let post_tape_results = core3
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid_post, "mode": "tail", "filters": { "kinds": ["tool_result"] } }),
                1,
            )
            .await
            .unwrap();
        let post_recs = post_tape_results["records"].as_array().unwrap();
        assert_eq!(
            post_recs.len(),
            1,
            "post-submit restart MUST NOT duplicate ask_user tool_result"
        );
        assert_eq!(
            post_recs[0].pointer("/facts/status"),
            Some(&json!("success"))
        );

        core3.shutdown_async().await;
    }
}
