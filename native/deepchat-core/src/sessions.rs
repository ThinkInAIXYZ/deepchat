use crate::acp::{AcpDraftPrepareResult, AcpService};
use crate::chat::TaskInput;
use crate::config::resolved_agent_config;
use crate::files::{export_session, extract_message_display_text};
use crate::llm::{ChatMessageInput, NativeLlmEngine};
use crate::providers::{ModelCapabilities, ProviderCatalogService};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use deepchat_infra::InfraServices;
use deepchat_storage::StorageRuntime;
use deepchat_storage::fts::escape_like_pattern;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;

mod references;

pub type CoreEventSink = Arc<dyn Fn(String, Value) + Send + Sync + 'static>;
#[derive(Default, PartialEq)]
pub(crate) struct ConversationHistory {
    pub summary: Option<String>,
    pub rows: Vec<Value>,
}

pub(crate) struct CompactionPolicy {
    pub retain: usize,
    pub threshold: f64,
}

pub(crate) struct SteerSplit<'a> {
    pub previous: &'a str,
    pub blocks: &'a [Value],
    pub meta: &'a Value,
    pub header: &'a Value,
}

pub(crate) struct PreparedTurn {
    pub input_order: i64,
    pub messages: Vec<Value>,
    pub removed: Vec<String>,
}

pub(crate) type ChatTurnTrigger =
    Arc<dyn Fn(String, Value, Option<TaskInput>) -> Result<Value, String> + Send + Sync>;
pub type ChatSteerTrigger =
    Arc<dyn Fn(String, Value, Option<String>) -> Result<Value, String> + Send + Sync>;
pub type ChatCanceller = Arc<dyn Fn(&str, Option<&str>) -> bool + Send + Sync>;

const MAX_PENDING_INPUTS: usize = 10;

const DEFAULT_MODEL_CONTEXT_LENGTH: i64 = 1_000_000;
const DEFAULT_MODEL_MAX_TOKENS: i64 = 32_000;
const AGENT_REQUEST_MAX_OUTPUT_TOKENS_CAP: i64 = 131_072;

const ARTIFACT_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES: usize = 25 * 1024 * 1024;
const AUDIO_TRANSCRIPTION_MAX_TEXT_CHARS: usize = 1_000_000;

pub struct SessionService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    active_session_by_window: Mutex<HashMap<i32, String>>,
    // Serialize admission with transcript mutations. Only the affected session
    // remains reserved while cancellation and ACP cleanup are awaited.
    pub(crate) turn_start: Mutex<HashSet<String>>,
    run_finished: tokio::sync::Notify,
    active_runs: Mutex<HashMap<String, String>>, // runId -> sessionId
    session_statuses: Mutex<HashMap<String, String>>, // sessionId -> idle|generating|error
    tape_subscriptions: Mutex<HashMap<String, String>>, // subscriptionId -> sessionId
    events: CoreEventSink,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    infra: RwLock<Option<Arc<InfraServices>>>,
    chat_trigger: RwLock<Option<ChatTurnTrigger>>,
    steer_trigger: RwLock<Option<ChatSteerTrigger>>,
    chat_canceller: RwLock<Option<ChatCanceller>>,
    llm: RwLock<Option<Arc<NativeLlmEngine>>>,
    providers: RwLock<Option<Arc<ProviderCatalogService>>>,
    acp: RwLock<Option<Arc<AcpService>>>,
    modality: RwLock<Option<Arc<crate::chat::dim::modality::ModalityFacade>>>,
}

/// Only an explicit final outcome authorizes a request-backed message for delivery.
/// A steer can settle an earlier row while the same request is still running.
pub(crate) enum DeliveryAnswer {
    Pending { text: String, actions: Vec<Value> },
    Completed(String),
    Cancelled,
    Failed(Option<String>),
}

fn answer_text(raw: &str) -> String {
    let Ok(content) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    visible_answer(&content)
}

fn visible_answer(content: &Value) -> String {
    let answer = |block: &Value| {
        if !matches!(block["type"].as_str(), Some("content" | "text")) || block["status"] == "error"
        {
            return None;
        }
        block["content"]
            .as_str()
            .or_else(|| block["text"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    };
    match content {
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(answer)
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::String(text) => text.clone(),
        Value::Object(_) if content.get("type").is_none() => {
            content["text"].as_str().unwrap_or_default().into()
        }
        _ => answer(content).unwrap_or_default(),
    }
}

struct HistoryReset<'a> {
    sessions: &'a SessionService,
    id: &'a str,
}

impl Drop for HistoryReset<'_> {
    fn drop(&mut self) {
        self.sessions.turn_start.lock().unwrap().remove(self.id);
    }
}

impl SessionService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        events: CoreEventSink,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            active_session_by_window: Mutex::new(HashMap::new()),
            turn_start: Mutex::new(HashSet::new()),
            run_finished: tokio::sync::Notify::new(),
            active_runs: Mutex::new(HashMap::new()),
            session_statuses: Mutex::new(HashMap::new()),
            tape_subscriptions: Mutex::new(HashMap::new()),
            events,
            ctx: RwLock::new(None),
            infra: RwLock::new(None),
            chat_trigger: RwLock::new(None),
            steer_trigger: RwLock::new(None),
            chat_canceller: RwLock::new(None),
            llm: RwLock::new(None),
            providers: RwLock::new(None),
            acp: RwLock::new(None),
            modality: RwLock::new(None),
        }
    }

    pub(crate) fn set_modality(&self, modality: Arc<crate::chat::dim::modality::ModalityFacade>) {
        if let Ok(mut g) = self.modality.write() {
            *g = Some(modality);
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        if let Ok(mut g) = self.ctx.write() {
            *g = Some(ctx);
        }
    }

    pub fn set_infra(&self, infra: Arc<InfraServices>) {
        if let Ok(mut g) = self.infra.write() {
            *g = Some(infra);
        }
    }

    pub(crate) fn set_chat_trigger(&self, trigger: ChatTurnTrigger) {
        if let Ok(mut g) = self.chat_trigger.write() {
            *g = Some(trigger);
        }
    }

    pub fn set_steer_trigger(&self, trigger: ChatSteerTrigger) {
        if let Ok(mut g) = self.steer_trigger.write() {
            *g = Some(trigger);
        }
    }

    pub fn set_chat_canceller(&self, canceller: ChatCanceller) {
        if let Ok(mut g) = self.chat_canceller.write() {
            *g = Some(canceller);
        }
    }

    pub fn set_llm(&self, llm: Arc<NativeLlmEngine>) {
        if let Ok(mut g) = self.llm.write() {
            *g = Some(llm);
        }
    }

    pub fn set_providers(&self, providers: Arc<ProviderCatalogService>) {
        if let Ok(mut g) = self.providers.write() {
            *g = Some(providers);
        }
    }

    pub fn set_acp(&self, acp: Arc<AcpService>) {
        if let Ok(mut g) = self.acp.write() {
            *g = Some(acp);
        }
    }

    fn cancel_chat_turn(&self, session_id: &str, request: Option<&str>) {
        if let Ok(g) = self.chat_canceller.read()
            && let Some(canceller) = g.as_ref()
        {
            let _ = canceller(session_id, request);
        }
    }

    async fn begin_history_reset<'a>(&'a self, id: &'a str) -> Result<HistoryReset<'a>, String> {
        if !self
            .turn_start
            .lock()
            .map_err(|e| e.to_string())?
            .insert(id.into())
        {
            return Err("Session history is being cleared".into());
        }
        let guard = HistoryReset { sessions: self, id };
        self.cancel_chat_turn(id, None);
        loop {
            let finished = self.run_finished.notified();
            if !self.is_session_run_active(id) {
                return Ok(guard);
            }
            finished.await;
        }
    }

    pub fn has_active_run(&self, session_id: &str) -> bool {
        if let Ok(g) = self.active_runs.lock()
            && g.values().any(|s| s == session_id)
        {
            return true;
        }
        self.session_statuses
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned())
            .is_some_and(|s| s == "generating")
    }

    fn emit(&self, event: &str, payload: Value) {
        (self.events)(event.to_string(), payload);
    }

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Ok(g) = self.ctx.read()
            && let Some(ctx) = g.as_ref()
        {
            return ctx.http_client(timeout_secs);
        }
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .build()
            .map_err(|_| "Cannot initialize HTTP client".into())
    }

    fn dispose_session_terminal(&self, session_id: &str) {
        if let Ok(g) = self.infra.read()
            && let Some(infra) = g.as_ref()
        {
            infra.terminals.dispose_session(session_id);
        }
    }

    pub fn active_run_count(&self) -> usize {
        self.active_runs.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn get_session_status(&self, session_id: &str) -> String {
        if let Ok(g) = self.active_runs.lock()
            && g.values().any(|s| s == session_id)
        {
            return "generating".into();
        }
        self.session_statuses
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned())
            .filter(|s| matches!(s.as_str(), "idle" | "generating" | "error"))
            .unwrap_or_else(|| "idle".into())
    }

    pub fn set_session_status(&self, session_id: &str, status: &str) {
        let normalized = match status {
            "generating" => "generating",
            "error" => "error",
            _ => "idle",
        };
        if let Ok(mut g) = self.session_statuses.lock() {
            g.insert(session_id.to_string(), normalized.to_string());
        }
        self.emit(
            "sessions.status.changed",
            json!({
                "sessionId": session_id,
                "status": normalized,
                "version": now_ms(),
            }),
        );
    }

    pub fn register_active_run(&self, run_id: &str, session_id: &str) {
        if let Ok(mut g) = self.active_runs.lock() {
            g.insert(run_id.to_string(), session_id.to_string());
        }
        self.set_session_status(session_id, "generating");
    }

    pub fn is_session_run_active(&self, session_id: &str) -> bool {
        self.active_runs
            .lock()
            .map(|g| g.values().any(|s| s == session_id))
            .unwrap_or(false)
    }

    pub fn finish_active_run(&self, run_id: &str) {
        let sid_opt = self
            .active_runs
            .lock()
            .ok()
            .and_then(|mut g| g.remove(run_id));
        if let Some(sid) = sid_opt {
            self.run_finished.notify_waiters();
            let still_running = self
                .active_runs
                .lock()
                .map(|g| g.values().any(|s| s == &sid))
                .unwrap_or(false);
            if !still_running {
                let current = self
                    .session_statuses
                    .lock()
                    .ok()
                    .and_then(|g| g.get(&sid).cloned())
                    .unwrap_or_else(|| "idle".into());
                if current == "generating" {
                    self.set_session_status(&sid, "idle");
                }
            }
        }
    }

    pub fn create_session(
        &self,
        agent_id: &str,
        title: &str,
        project_dir: Option<&str>,
        provider_id: &str,
        model_id: &str,
        is_draft: bool,
    ) -> Result<Value, String> {
        self.create_populated_session(
            agent_id,
            title,
            project_dir,
            provider_id,
            model_id,
            is_draft,
            |conn, id, provider| {
                apply_session_assignment(conn, id, agent_id, provider, &Value::Null)
            },
        )
    }

    pub(crate) fn reusable_session(&self, id: &str, agent: &str) -> Result<Value, String> {
        let session = self
            .get_session(id)?
            .ok_or("Scheduled session no longer exists")?;
        if session["isDraft"] == true
            || session["sessionKind"] == "subagent"
            || session["agentId"] != agent
        {
            return Err("Scheduled session must be a regular session of the selected agent".into());
        }
        Ok(session)
    }

    pub(crate) fn create_scheduled_session(
        &self,
        job: &Value,
        (provider, model): (&str, &str),
    ) -> Result<Value, String> {
        let agent = job["agentId"]
            .as_str()
            .ok_or("Cron job requires an agent")?;
        let reuse = job["sessionMode"] == "reuse_session";
        let snap = &job["agentSnapshot"];
        let cfg = &snap["config"];
        let mut overrides = json!({});
        if job["toolPolicy"] == "snapshot" {
            overrides["disabledAgentTools"] = cfg["disabledAgentTools"].clone();
            overrides["toolModeOverride"] = cfg["defaultToolMode"].clone();
        }
        if job["permissionPolicy"] == "snapshot" {
            overrides["permissionMode"] = cfg["permissionMode"].clone();
        }
        if cfg.is_object() {
            overrides["generationSettings"] =
                json!({"systemPrompt": cfg["systemPrompt"].as_str().unwrap_or("")});
        }
        self.create_populated_session(
            agent,
            &format!("Cron: {}", job["name"].as_str().unwrap_or("Scheduled Task")),
            snap["workspace"].as_str(),
            provider,
            model,
            false,
            |db, id, pid| {
                apply_session_assignment(db, id, agent, pid, &overrides)?;
                if reuse {
                    let changed = db.execute(
                        "UPDATE cron_jobs SET reuse_session_id=?1 WHERE id=?2 AND agent_id=?3
                         AND session_mode='reuse_session' AND reuse_session_id IS NULL AND enabled=1",
                        params![id, job["id"].as_str(), agent],
                    ).map_err(|e| e.to_string())?;
                    if changed != 1 {
                        return Err("Scheduled session assignment changed".into());
                    }
                }
                Ok(())
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_populated_session(
        &self,
        agent_id: &str,
        title: &str,
        project_dir: Option<&str>,
        provider_id: &str,
        model_id: &str,
        is_draft: bool,
        populate: impl FnOnce(&Connection, &str, &str) -> Result<(), String>,
    ) -> Result<Value, String> {
        let id = format!("sess-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        let (eff_pid, eff_mid) = self.resolve_default_model_pair(agent_id, provider_id, model_id);
        with_main_db(&self.storage, &self.main_db_handle, |db| {
            let conn = db.unchecked_transaction().map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO new_sessions (id, agent_id, title, project_dir, is_pinned, is_draft, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?6)",
                params![id, agent_id, title, project_dir, if is_draft { 1 } else { 0 }, now],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
                 VALUES (?1, ?2, ?3, 'full_access')",
                params![id, eff_pid, eff_mid],
            )
            .map_err(|e| e.to_string())?;
            append_tape_entry(
                &conn,
                &id,
                "event",
                Some("session.created"),
                Some("session"),
                Some(&id),
                &json!({ "agentId": agent_id, "providerId": eff_pid, "modelId": eff_mid }),
                now,
            );
            populate(&conn, &id, &eff_pid)?;
            conn.commit().map_err(|e| e.to_string())
        })?;
        let session = self
            .get_session(&id)?
            .ok_or_else(|| "created session missing".to_string())?;
        self.emit(
            "sessions.updated",
            json!({
                "sessionIds": [&id],
                "reason": "created",
            }),
        );
        Ok(session)
    }

    fn resolve_default_model_pair(
        &self,
        agent_id: &str,
        provider_id: &str,
        model_id: &str,
    ) -> (String, String) {
        if !provider_id.is_empty() && !model_id.is_empty() {
            return (provider_id.to_string(), model_id.to_string());
        }
        // A07: ACP agents selected from `sessions.getAgents` automatically resolve to ("acp", agent_id)
        if provider_id.is_empty() {
            let is_acp = self
                .acp
                .read()
                .ok()
                .and_then(|g| g.clone())
                .is_some_and(|acp| acp.is_known_acp_agent(agent_id))
                || with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let atype: Option<String> = conn
                        .query_row(
                            "SELECT agent_type FROM agents WHERE id = ?1",
                            params![agent_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    Ok(atype.as_deref() == Some("acp"))
                })
                .unwrap_or(false);
            if is_acp {
                return (
                    "acp".to_string(),
                    if model_id.is_empty() {
                        agent_id.to_string()
                    } else {
                        model_id.to_string()
                    },
                );
            }
        }
        let found = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let cfg = resolved_agent_config(conn, agent_id)?;
            for preset in [&cfg["defaultModelPreset"], &cfg["defaultModel"]] {
                if let Some((p, m)) = model_pair(preset) {
                    return Ok(Some((p.to_owned(), m.to_owned())));
                }
            }
            // First enabled model from an enabled provider
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT ms.provider_id, ms.model_id
                     FROM model_status ms
                     JOIN providers p ON p.id = ms.provider_id
                     WHERE p.enabled = 1 AND ms.enabled = 1
                     ORDER BY p.sort_order ASC, ms.updated_at DESC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .ok()
                .flatten();
            if let Some((p, m)) = row {
                return Ok(Some((p, m)));
            }
            Ok(None)
        })
        .ok()
        .flatten();
        match found {
            Some((p, m)) => (
                if provider_id.is_empty() {
                    p
                } else {
                    provider_id.to_string()
                },
                if model_id.is_empty() {
                    m
                } else {
                    model_id.to_string()
                },
            ),
            None => (provider_id.to_string(), model_id.to_string()),
        }
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<Value>, String> {
        let status = self.get_session_status(session_id);
        let providers = self.providers.read().ok().and_then(|g| g.clone());
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            load_session_row(conn, session_id, &status, providers.as_deref())
        })
    }

    pub(crate) fn data_dir(&self) -> PathBuf {
        self.storage.user_data_dir.clone()
    }

    pub fn update_session_title(&self, session_id: &str, title: &str) -> Result<(), String> {
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "UPDATE new_sessions SET title = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                params![title, now, session_id],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        self.notify_title_change(session_id);
        Ok(())
    }

    pub(crate) fn notify_title_change(&self, session_id: &str) {
        self.emit(
            "sessions.updated",
            json!({ "sessionIds": [session_id], "reason": "updated" }),
        );
    }

    pub fn activate_skills(
        &self,
        session_id: &str,
        workspace: Option<&str>,
        skills: &[String],
    ) -> Result<(), String> {
        let incoming: Vec<String> = skills
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        if session_id.trim().is_empty() || incoming.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // A steer admitted in the old workspace must not select a replacement
            // package in the new one when Dim consumes it after the move.
            let existing: Option<(String, String)> = conn
                .query_row(
                    "SELECT agent_id, active_skills FROM new_sessions WHERE id = ?1 AND project_dir IS ?2",
                    params![session_id, workspace],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((agent, raw)) = existing else {
                return Ok(());
            };
            let mut merged: Vec<String> =
                serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default();
            merged.extend(incoming);
            crate::skills::retain_assigned(conn, &agent, workspace, &mut merged);
            let encoded = json!(merged).to_string();
            if encoded != raw {
                conn.execute(
                    "UPDATE new_sessions SET active_skills = ?1, updated_at = ?2 WHERE id = ?3",
                    params![encoded, now, session_id],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    pub fn apply_detached_run_options(
        &self,
        session_id: &str,
        system_prompt: Option<&str>,
        active_skills: Option<&[String]>,
        disabled_tools: Option<&[String]>,
    ) -> Result<(), String> {
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO deepchat_session_metadata (session_id, source, metadata_json, created_at, updated_at)
                 VALUES (?1, 'cli_run', '{}', ?2, ?2)",
                params![session_id, now],
            );
            if let Some(sp) = system_prompt {
                let _ = apply_generation_settings_patch(
                    conn,
                    session_id,
                    &json!({ "systemPrompt": sp }),
                );
            }
            if let Some(skills) = active_skills {
                let (agent, workspace): (String, Option<String>) = conn
                    .query_row(
                        "SELECT agent_id, project_dir FROM new_sessions WHERE id = ?1",
                        [session_id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .map_err(|e| e.to_string())?;
                let mut selected = skills.to_vec();
                crate::skills::retain_assigned(conn, &agent, workspace.as_deref(), &mut selected);
                let enc = json!(selected).to_string();
                let _ = conn.execute(
                    "UPDATE new_sessions SET active_skills = ?1, updated_at = ?2 WHERE id = ?3",
                    params![enc, now, session_id],
                );
            }
            if let Some(disabled) = disabled_tools {
                let canonical = crate::tools::canonicalize_disabled_tool_names(disabled);
                let enc = serde_json::to_string(&canonical).unwrap_or_else(|_| "[]".into());
                let _ = conn.execute(
                    "UPDATE new_sessions SET disabled_agent_tools = ?1, updated_at = ?2 WHERE id = ?3",
                    params![enc, now, session_id],
                );
            }
            Ok(())
        })
    }

    pub fn list_sessions(&self, agent_id: Option<&str>, limit: i64) -> Result<Vec<Value>, String> {
        self.list_sessions_filtered(agent_id, None, false, None, limit)
    }

    fn list_sessions_filtered(
        &self,
        agent_id: Option<&str>,
        project_dir: Option<&str>,
        include_subagents: bool,
        parent_session_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.is_draft,
                            s.session_kind, s.parent_session_id, s.subagent_meta_json,
                            s.orchestration_policy, s.tool_mode_override, s.revision,
                            s.created_at, s.updated_at,
                            COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''),
                            m.source, m.metadata_json
                     FROM new_sessions s
                     LEFT JOIN deepchat_sessions d ON d.id = s.id
                     LEFT JOIN deepchat_session_metadata m ON m.session_id = s.id
                     WHERE s.is_draft = 0
                     ORDER BY s.is_pinned DESC, s.updated_at DESC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    let id: String = r.get(0)?;
                    let aid: String = r.get(1)?;
                    let pdir: Option<String> = r.get(3)?;
                    let skind: String = r
                        .get::<_, Option<String>>(6)?
                        .unwrap_or_else(|| "regular".into());
                    let parent_id: Option<String> = r.get(7)?;
                    let sub_meta_raw: Option<String> = r.get(8)?;
                    let orch: String = r
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| "explicit".into());
                    let tmode: Option<String> = r.get(10)?;
                    let rev: i64 = r.get::<_, Option<i64>>(11)?.unwrap_or(0);
                    let meta_src: Option<String> = r.get(16)?;
                    let meta_json: Option<String> = r.get(17)?;
                    Ok((
                        id,
                        aid,
                        r.get::<_, String>(2)?,
                        pdir,
                        r.get::<_, i64>(4)? != 0,
                        r.get::<_, i64>(5)? != 0,
                        skind,
                        parent_id,
                        sub_meta_raw,
                        orch,
                        tmode,
                        rev,
                        r.get::<_, i64>(12)?,
                        r.get::<_, i64>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                        meta_src,
                        meta_json,
                    ))
                })
                .map_err(|e| e.to_string())?;

            let mut out = Vec::new();
            for row in rows.flatten() {
                let (
                    id,
                    aid,
                    title,
                    pdir,
                    is_pinned,
                    is_draft,
                    skind,
                    parent_id,
                    sub_meta_raw,
                    orch,
                    tmode,
                    rev,
                    created_at,
                    updated_at,
                    provider_id,
                    model_id,
                    meta_src,
                    meta_json,
                ) = row;
                if let Some(f_aid) = agent_id
                    && aid != f_aid
                {
                    continue;
                }
                if let Some(f_dir) = project_dir
                    && pdir.as_deref() != Some(f_dir)
                {
                    continue;
                }
                if let Some(f_parent) = parent_session_id {
                    if parent_id.as_deref() != Some(f_parent) {
                        continue;
                    }
                } else if !include_subagents && skind == "subagent" {
                    continue;
                }
                let status = self.get_session_status(&id);
                out.push(build_session_with_state(
                    &id,
                    &aid,
                    &title,
                    pdir,
                    is_pinned,
                    is_draft,
                    &skind,
                    parent_id,
                    sub_meta_raw.as_deref(),
                    &orch,
                    tmode.as_deref(),
                    rev,
                    created_at,
                    updated_at,
                    &status,
                    &provider_id,
                    &model_id,
                    meta_src.as_deref(),
                    meta_json.as_deref(),
                ));
                if out.len() >= limit as usize {
                    break;
                }
            }
            Ok(out)
        })
    }

    pub fn list_messages(&self, session_id: &str, limit: i64) -> Result<Vec<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Self::read_messages(conn, session_id, i64::MIN, limit, false)
        })
    }

    fn read_messages(
        conn: &Connection,
        session_id: &str,
        after: i64,
        limit: i64,
        with_context: bool,
    ) -> Result<Vec<Value>, String> {
        let mut stmt = conn.prepare(
            "SELECT id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at, dim_context
             FROM deepchat_messages WHERE session_id = ?1 AND order_seq > ?2 ORDER BY order_seq, id LIMIT ?3",
        ).map_err(|e| e.to_string())?;
        stmt.query_map(params![session_id, after, limit], |row| {
            let raw = read_raw_message_row(row)?;
            let saved = if with_context {
                row.get::<_, Option<String>>(10)?
            } else {
                None
            };
            Ok((raw, saved))
        })
        .map_err(|e| e.to_string())?
        .map(|row| {
            let (raw, mut saved) = row.map_err(|e| e.to_string())?;
            if with_context
                && raw.role == "assistant"
                && let Some(event) = message_metadata(&raw.metadata)["delegationEvent"].as_i64()
            {
                TaskInput::resolve_report(&mut saved, event, || {
                    Self::read_report(conn, session_id, false, Some(event))
                })?;
            }
            let mut message = finalize_message_record(conn, raw);
            if let Some(saved) = saved {
                message["dimContext"] = Value::String(saved);
            }
            Ok(message)
        })
        .collect()
    }

    pub(crate) fn history(
        conn: &Connection,
        sid: &str,
        through: i64,
    ) -> Result<ConversationHistory, String> {
        let saved: Option<(String, i64)> = conn
            .query_row(
                "SELECT summary_text, summary_cursor_order_seq FROM deepchat_sessions
             WHERE id = ?1 AND summary_verified = 1 AND length(summary_text) > 0
             AND summary_cursor_order_seq <= ?2",
                params![sid, through],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let after = saved.as_ref().map_or(i64::MIN, |(_, cursor)| *cursor);
        Ok(ConversationHistory {
            summary: saved.map(|(text, _)| text),
            rows: Self::read_messages(conn, sid, after, -1, true)?,
        })
    }

    pub fn list_messages_page(
        &self,
        session_id: &str,
        cursor_order_seq: Option<i64>,
        cursor_id: Option<&str>,
        limit: i64,
    ) -> Result<Value, String> {
        self.list_messages_page_through(session_id, cursor_order_seq, cursor_id, limit, None)
    }

    pub(crate) fn list_messages_page_through(
        &self,
        session_id: &str,
        mut cursor_order_seq: Option<i64>,
        mut cursor_id: Option<&str>,
        limit: i64,
        last_message_id: Option<&str>,
    ) -> Result<Value, String> {
        let _ = self.reconcile_interrupted_pending_messages(Some(session_id));
        let clamped = limit.clamp(1, 500);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // Clamp before pagination. A cleared or retried turn must not expose its replacement.
            if let Some(id) = last_message_id {
                let last: Option<i64> = conn
                    .query_row(
                        "SELECT order_seq FROM deepchat_messages WHERE session_id = ?1 AND id = ?2",
                        params![session_id, id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let Some(last) = last else {
                    return Ok(json!({"messages":[], "hasMore":false, "nextCursor":null}));
                };
                if cursor_order_seq.is_none_or(|seq| seq > last) {
                    cursor_order_seq = Some(last.saturating_add(1));
                    cursor_id = None;
                }
            }
            let mut raw_rows: Vec<RawMessageRow> = if let Some(c_seq) = cursor_order_seq {
                let cid = cursor_id.unwrap_or("");
                let mut stmt = conn
                    .prepare(
                        "SELECT id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at
                         FROM deepchat_messages
                         WHERE session_id = ?1 AND (order_seq < ?2 OR (order_seq = ?2 AND id < ?3))
                         ORDER BY order_seq DESC, id DESC LIMIT ?4",
                    )
                    .map_err(|e| e.to_string())?;
                stmt.query_map(
                    params![session_id, c_seq, cid, clamped + 1],
                    read_raw_message_row,
                )
                .map_err(|e| e.to_string())?
                .flatten()
                .collect()
            } else {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at
                         FROM deepchat_messages
                         WHERE session_id = ?1
                         ORDER BY order_seq DESC, id DESC LIMIT ?2",
                    )
                    .map_err(|e| e.to_string())?;
                stmt.query_map(params![session_id, clamped + 1], read_raw_message_row)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect()
            };

            let has_more = raw_rows.len() > clamped as usize;
            if has_more {
                raw_rows.truncate(clamped as usize);
            }
            raw_rows.reverse(); // chronological ascending order

            let next_cursor = if has_more {
                raw_rows.first().map(|oldest| {
                    json!({
                        "orderSeq": oldest.order_seq,
                        "id": oldest.id,
                    })
                })
            } else {
                None
            };

            let messages: Vec<Value> = raw_rows
                .into_iter()
                .map(|r| finalize_message_record(conn, r))
                .collect();

            Ok(json!({
                "messages": messages,
                "nextCursor": next_cursor.unwrap_or(Value::Null),
                "hasMore": has_more,
            }))
        })
    }

    pub(crate) fn delivery_answer(
        &self,
        session: &str,
        first_id: &str,
    ) -> Result<(String, DeliveryAnswer), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // Resolve the latest assistant for this request, never the latest unrelated session turn.
            let (id, status, content, metadata): (String,String,String,String) = conn.query_row(
                "SELECT m.id, m.status, m.content, m.metadata
                 FROM deepchat_messages first
                 JOIN deepchat_messages m ON m.session_id=first.session_id AND m.order_seq>=first.order_seq
                 WHERE first.id=?1 AND first.session_id=?2 AND first.role='assistant' AND m.role='assistant'
                 AND (m.id=first.id OR (
                    json_valid(m.metadata) AND json_valid(first.metadata)
                    AND nullif(json_extract(first.metadata, '$.requestId'), '')=json_extract(m.metadata, '$.requestId')
                 )) ORDER BY m.order_seq DESC LIMIT 1",
                params![first_id,session],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))
            ).map_err(|_| "Assistant message unavailable".to_string())?;
            let meta: Value =
                serde_json::from_str(&metadata).map_err(|_| "Invalid assistant metadata")?;
            let state = match (status.as_str(), meta["runOutcome"].as_str()) {
                (_, Some("cancelled")) => DeliveryAnswer::Cancelled,
                ("sent", Some("completed")) => DeliveryAnswer::Completed(answer_text(&content)),
                ("pending", None) => {
                    let blocks = serde_json::from_str::<Value>(&content).unwrap_or_default();
                    let text = visible_answer(&blocks);
                    let actions = match blocks {
                        Value::Array(items) => items
                            .into_iter()
                            .filter(|item| item["type"] == "action" && item["status"] == "pending")
                            .collect(),
                        _ => Vec::new(),
                    };
                    DeliveryAnswer::Pending { text, actions }
                }
                ("sent", None) if meta["requestId"].is_string() => DeliveryAnswer::Pending {
                    text: String::new(),
                    actions: Vec::new(),
                },
                ("error", Some("error")) if meta["providerId"] == "acp" => {
                    // Only the visible error belongs in the reply, never stderr or diagnosticDetail.
                    let blocks = serde_json::from_str::<Vec<Value>>(&content).unwrap_or_default();
                    let summary = blocks
                        .iter()
                        .rev()
                        .find(|b| b["type"] == "error")
                        .and_then(|block| block["content"].as_str())
                        .and_then(|text| crate::acp::sanitize_acp_diagnostic(text, 1024));
                    DeliveryAnswer::Failed(summary)
                }
                _ => DeliveryAnswer::Failed(None),
            };
            Ok((id, state))
        })
    }

    pub fn get_message(&self, message_id: &str) -> Result<Option<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row = conn
                .query_row(
                    "SELECT id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at
                     FROM deepchat_messages WHERE id = ?1",
                    params![message_id],
                    read_raw_message_row,
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(row.map(|r| finalize_message_record(conn, r)))
        })
    }

    pub fn append_message(
        &self,
        session_id: &str,
        role: &str,
        content_json: &str,
        status: &str,
        metadata: &Value,
    ) -> Result<Value, String> {
        let row = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Self::insert_message(conn, session_id, role, content_json, status, metadata)
        })?;
        self.notify_tape_head_if_subscribed(session_id);
        Ok(row)
    }

    fn insert_message(
        conn: &Connection,
        session_id: &str,
        role: &str,
        content_json: &str,
        status: &str,
        metadata: &Value,
    ) -> Result<Value, String> {
        Self::insert_message_with_id(
            conn,
            &format!("msg-{}", uuid::Uuid::new_v4()),
            session_id,
            role,
            content_json,
            status,
            metadata,
        )
    }

    fn insert_message_with_id(
        conn: &Connection,
        id: &str,
        session_id: &str,
        role: &str,
        content_json: &str,
        status: &str,
        metadata: &Value,
    ) -> Result<Value, String> {
        let now = now_ms();
        let norm_role = if role == "user" { "user" } else { "assistant" };
        let norm_status = normalize_message_status(status);
        let meta_str = if let Some(s) = metadata.as_str() {
            s.to_string()
        } else {
            metadata.to_string()
        };
        let order_seq: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(order_seq), 0) + 1 FROM deepchat_messages WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO deepchat_messages (id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?8)",
            params![id, session_id, order_seq, norm_role, content_json, norm_status, meta_str, now],
        )
        .map_err(|e| e.to_string())?;
        if norm_role == "assistant" {
            sync_assistant_blocks(conn, id, content_json, now)?;
        }
        conn.execute(
            "UPDATE new_sessions SET is_draft = 0, updated_at = ?1, revision = revision + 1 WHERE id = ?2",
            params![now, session_id],
        ).map_err(|e| e.to_string())?;
        append_tape_entry(
            conn,
            session_id,
            "message",
            Some(&format!("message.{norm_role}")),
            Some("message"),
            Some(id),
            &json!({ "role": norm_role, "status": norm_status }),
            now,
        );
        Ok(json!({
            "id": id,
            "sessionId": session_id,
            "orderSeq": order_seq,
            "role": norm_role,
            "content": content_json,
            "status": norm_status,
            "isContextEdge": 0,
            "metadata": meta_str,
            "createdAt": now,
            "updatedAt": now,
        }))
    }

    pub(crate) fn database<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        with_main_db(&self.storage, &self.main_db_handle, f)
    }

    pub fn update_message_metadata(
        &self,
        message_id: &str,
        metadata: &Value,
    ) -> Result<Option<Value>, String> {
        let now = now_ms();
        let meta_str = if let Some(s) = metadata.as_str() {
            s.to_string()
        } else {
            metadata.to_string()
        };
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "UPDATE deepchat_messages SET metadata = ?1, updated_at = ?2 WHERE id = ?3",
                params![meta_str, now, message_id],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        self.get_message(message_id)
    }

    // Claim the outbox item before publishing the input to Dim. Consumption
    // may happen immediately, even before the synchronous route returns.
    pub(crate) fn append_steer(
        &self,
        sid: &str,
        content: &mut Value,
        pending: Option<&str>,
        turn_project: Option<&str>,
    ) -> Result<Value, String> {
        let row = self.database(|db| {
            let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
            // A steer can target a turn still running in the previous project.
            // Filter before persisting the message and notifying Dim.
            if has_input_skills(content) && skill_workspace(&tx, sid)?.as_deref() != turn_project {
                retain_input_skills(content, |_| false);
            }
            let meta = json!({"inputReceipt":{"mode":"steer","readAt":null,"delivery":"accepted"}});
            let row = Self::insert_message(&tx, sid, "user", &content.to_string(), "sent", &meta)?;
            if let Some(item) = pending {
                let changed = tx.execute(
                    "UPDATE deepchat_pending_inputs
                     SET mode='steer', state='claimed', claimed_at=?1, updated_at=?1, message_ids_json=?2
                     WHERE id=?3 AND session_id=?4 AND state IN ('pending','retry_required')",
                    params![now_ms(), json!([row["id"]]).to_string(), item, sid],
                ).map_err(|e| e.to_string())?;
                if changed != 1 {
                    return Err("Pending input is no longer available".into());
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(row)
        })?;
        self.notify_tape_head_if_subscribed(sid);
        Ok(row)
    }

    pub(crate) fn settle_steer(
        &self,
        sid: &str,
        message: &str,
        pending: Option<&str>,
        split: Option<SteerSplit<'_>>,
    ) -> Result<Vec<Value>, String> {
        let now = now_ms();
        let applied = split.is_some();
        // A consumed steer is one projection boundary. Never leave an old
        // reply settled without the receipt and the new pending reply.
        let next = self.database(|db| {
            let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
            let changed = tx.execute(
                "UPDATE deepchat_messages SET metadata=json_set(metadata,
                    '$.inputReceipt.readAt',?1,'$.inputReceipt.delivery',?2), updated_at=?3
                 WHERE id=?4 AND session_id=?5",
                params![
                    applied.then_some(now),
                    if applied { "applied" } else { "failed" },
                    now,
                    message,
                    sid
                ],
            )
            .map_err(|e| e.to_string())?;
            if changed != 1 {
                return Err("Steer input no longer exists".into());
            }
            if let Some(item) = pending {
                tx.execute(
                    "UPDATE deepchat_pending_inputs SET
                        state=CASE WHEN ?1 THEN 'consumed' ELSE 'retry_required' END,
                        mode=CASE WHEN ?1 THEN 'steer' ELSE 'queue' END,
                        consumed_at=?2, updated_at=?3
                     WHERE id=?4 AND session_id=?5 AND state='claimed' AND mode='steer'
                       AND message_ids_json=?6",
                    params![
                        applied,
                        applied.then_some(now),
                        now,
                        item,
                        sid,
                        json!([message]).to_string()
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
            let next = if let Some(SteerSplit { previous, blocks, meta, header }) = split {
                let content = serde_json::to_string(blocks).map_err(|e| e.to_string())?;
                let changed = tx.execute(
                    "UPDATE deepchat_messages SET content=?1, metadata=?2, status='sent', updated_at=?3
                     WHERE id=?4 AND session_id=?5 AND role='assistant' AND status='pending'",
                    params![content, meta.to_string(), now, previous, sid],
                ).map_err(|e| e.to_string())?;
                if changed != 1 {
                    return Err("Steer target is no longer pending".into());
                }
                sync_assistant_blocks(&tx, previous, &content, now)?;
                Self::save_usage(&tx, previous, sid, meta, now)?;
                Some(Self::insert_message(&tx, sid, "assistant", "[]", "pending", header)?)
            } else {
                None
            };
            tx.commit().map_err(|e| e.to_string())?;
            Ok(next)
        })?;
        let mut updated = Vec::new();
        if let Some(SteerSplit { previous, .. }) = split {
            self.notify_tape_head_if_subscribed(sid);
            updated.extend(self.get_message(previous)?);
        }
        if pending.is_some() {
            self.emit_pending_inputs_changed(sid);
        }
        updated.extend(self.get_message(message)?);
        updated.extend(next);
        Ok(updated)
    }

    pub fn trigger_next_pending_queue_item(&self, session_id: &str) -> Result<bool, String> {
        self.resume_pending_queue_internal(session_id, None)
    }

    pub fn update_message_content(
        &self,
        message_id: &str,
        content_json: &str,
        status: &str,
        metadata: Option<&Value>,
    ) -> Result<(), String> {
        let now = now_ms();
        let norm_status = normalize_message_status(status);
        let (notify_sid, delegation) = self.database(|db| {
            let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
            let meta = metadata.map(|v| match v {
                Value::String(s) => s.clone(),
                _ => v.to_string(),
            });
            let (role, sid): (String, String) = tx.query_row(
                "UPDATE deepchat_messages SET content=?1, status=?2,
                    metadata=COALESCE(?3,metadata), updated_at=?4 WHERE id=?5 RETURNING role,session_id",
                params![content_json, norm_status, meta, now, message_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(|e| e.to_string())?;
            let finished = role == "assistant" && norm_status != "pending";
            let mut delegation = None;
            if role == "assistant" {
                sync_assistant_blocks(&tx, message_id, content_json, now)?;
            }
            if finished && let Some(meta) = metadata {
                Self::save_usage(&tx, message_id, &sid, meta, now)?;
                delegation = Self::settle_delegation(&tx, &sid, meta, content_json, now)?;
                if let Some(run) = meta["dimRunId"].as_str() {
                    if meta["runOutcome"] == "completed" {
                        crate::chat::recovery::advance(&tx, &sid, message_id, run)?;
                    } else {
                        // A stop or write failure can interrupt an external
                        // action. Keep its disposition with the visible reply.
                        let mut facts = json!({"dimRunId": run});
                        let recovered = crate::chat::recovery::reconcile(
                            &tx, &sid, message_id, &mut facts, &mut Vec::new(),
                        )?;
                        if recovered.terminal.is_some() {
                            crate::chat::recovery::advance(&tx, &sid, message_id, run)?;
                        } else if recovered.parked {
                            tx.execute(
                                "UPDATE deepchat_messages SET metadata=json_set(metadata,
                                    '$.dimRecovery',json(?1),'$.recoverable',json('false')) WHERE id=?2",
                                params![facts["dimRecovery"].to_string(), message_id],
                            ).map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
            tx.commit().map_err(|e|e.to_string())?;
            Ok((finished.then_some(sid), delegation))
        })?;
        if let Some(sid) = notify_sid {
            self.notify_tape_head_if_subscribed(&sid);
        }
        if let Some(summary) = delegation {
            self.publish_delegation(&summary);
            if let Some(parent) = summary["parentSessionId"].as_str() {
                self.notify_reports(parent);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_message_trace(
        &self,
        message_id: &str,
        session_id: &str,
        provider_id: &str,
        model_id: &str,
        request_seq: usize,
        logical_round: usize,
        physical_attempt: usize,
        body_json: &str,
    ) {
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO deepchat_message_traces
                 (id, message_id, session_id, provider_id, model_id, request_seq, endpoint,
                  headers_json, body_json, truncated, created_at, logical_round, physical_attempt)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '{}', ?8, 0, ?9, ?10, ?11)",
                params![
                    format!("trace-{}", uuid::Uuid::new_v4()),
                    message_id,
                    session_id,
                    provider_id,
                    model_id,
                    request_seq as i64,
                    format!("provider://{provider_id}/{model_id}"),
                    body_json,
                    now_ms(),
                    logical_round as i64,
                    physical_attempt as i64,
                ],
            )
            .map_err(|e| e.to_string())
        });
    }

    fn save_usage(
        conn: &Connection,
        message_id: &str,
        session_id: &str,
        meta: &Value,
        now: i64,
    ) -> Result<(), String> {
        let input_tokens = meta["inputTokens"].as_u64().unwrap_or_default();
        let output_tokens = meta["outputTokens"].as_u64().unwrap_or_default();
        let cached_tokens = meta["cachedInputTokens"].as_u64().unwrap_or_default();
        let total = input_tokens + output_tokens;
        if total == 0 {
            return Ok(());
        }
        let provider_id = meta["providerId"].as_str().unwrap_or_default();
        let model_id = meta["modelId"].as_str().unwrap_or_default();
        let date = chrono::Local::now().format("%Y-%m-%d").to_string();
        conn.execute(
                "INSERT INTO deepchat_usage_stats (usage_id, message_id, usage_category, session_id, usage_date, provider_id, model_id, input_tokens, output_tokens, total_tokens, cached_input_tokens, source, created_at, updated_at)
                 VALUES (?1, ?1, 'chat', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'live', ?10, ?10)
                 ON CONFLICT(usage_id) DO UPDATE SET
                   input_tokens = excluded.input_tokens,
                   output_tokens = excluded.output_tokens,
                   total_tokens = excluded.total_tokens,
                   cached_input_tokens = excluded.cached_input_tokens,
                   updated_at = excluded.updated_at",
                params![
                    message_id,
                    session_id,
                    date,
                    provider_id,
                    model_id,
                    input_tokens as i64,
                    output_tokens as i64,
                    total as i64,
                    cached_tokens as i64,
                    now,
                ],
            ).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn notify_tape_head_if_subscribed(&self, session_id: &str) {
        let has_sub = self
            .tape_subscriptions
            .lock()
            .map(|g| g.values().any(|s| s == session_id))
            .unwrap_or(false);
        if !has_sub {
            return;
        }
        if let Ok((incarnation, max_id)) =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                Ok(tape_incarnation_and_max(conn, session_id))
            })
        {
            self.emit(
                "sessions.tapeInspector.head.changed",
                json!({
                    "sessionId": session_id,
                    "tapeIncarnationId": incarnation,
                    "maxEntryId": max_id,
                }),
            );
        }
    }

    fn artifacts_dir(&self) -> PathBuf {
        self.storage.user_data_dir.join("artifacts")
    }

    fn validate_artifact_id(id: &str) -> Result<&str, String> {
        if id.len() < 16
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("invalid artifactId: must be 16-128 [A-Za-z0-9_-] characters".into());
        }
        Ok(id)
    }

    pub fn spool_artifact(
        &self,
        request_id: &str,
        owner: &str,
        mime_type: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<Value, String> {
        let dir = self.artifacts_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("failed creating artifacts dir: {e}"))?;
        let id = format!("art_{}", uuid::Uuid::new_v4().simple());
        let sha256 = sha256_hex(bytes);
        let created_at = now_ms();
        let expires_at = created_at + ARTIFACT_TTL_MS;
        let clean_name = sanitize_artifact_filename(filename);
        let clean_req = sanitize_request_id(request_id);
        let owner_norm = if owner == "agent" { "agent" } else { "human" };
        let meta = json!({
            "id": id,
            "requestId": clean_req,
            "owner": owner_norm,
            "mimeType": mime_type,
            "size": bytes.len(),
            "sha256": sha256,
            "filename": clean_name,
            "createdAt": created_at,
            "expiresAt": expires_at,
        });
        let bin_path = dir.join(format!("{id}.bin"));
        let meta_path = dir.join(format!("{id}.meta.json"));
        fs::write(&bin_path, bytes).map_err(|e| format!("failed writing artifact bin: {e}"))?;
        fs::write(&meta_path, meta.to_string())
            .map_err(|e| format!("failed writing artifact meta: {e}"))?;
        Ok(meta)
    }

    pub fn read_artifact_bytes(&self, artifact_id: &str) -> Result<(Value, Vec<u8>), String> {
        let id = Self::validate_artifact_id(artifact_id)?;
        let dir = self.artifacts_dir();
        let meta_path = dir.join(format!("{id}.meta.json"));
        let bin_path = dir.join(format!("{id}.bin"));
        if !meta_path.is_file() || !bin_path.is_file() {
            return Err(format!("artifact not found: {id}"));
        }
        let meta_raw = fs::read_to_string(&meta_path)
            .map_err(|e| format!("read artifact meta failed: {e}"))?;
        let meta: Value = serde_json::from_str(&meta_raw).map_err(|e| e.to_string())?;
        let bytes = fs::read(&bin_path).map_err(|e| format!("read artifact bin failed: {e}"))?;
        Ok((meta, bytes))
    }

    fn describe_artifact(&self, artifact_id: &str) -> Result<Value, String> {
        let id = Self::validate_artifact_id(artifact_id)?;
        let dir = self.artifacts_dir();
        let meta_path = dir.join(format!("{id}.meta.json"));
        let bin_path = dir.join(format!("{id}.bin"));
        if !meta_path.is_file() || !bin_path.is_file() {
            return Err(format!("artifact not found: {id}"));
        }
        let meta_raw = fs::read_to_string(&meta_path)
            .map_err(|e| format!("read artifact meta failed: {e}"))?;
        serde_json::from_str(&meta_raw).map_err(|e| e.to_string())
    }

    fn delete_artifact(&self, artifact_id: &str) -> Result<bool, String> {
        let id = Self::validate_artifact_id(artifact_id)?;
        let dir = self.artifacts_dir();
        let meta_path = dir.join(format!("{id}.meta.json"));
        let bin_path = dir.join(format!("{id}.bin"));
        if !meta_path.exists() && !bin_path.exists() {
            return Err(format!("artifact not found: {id}"));
        }
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&bin_path);
        Ok(true)
    }

    /// A08 (P0): Atomically discards ONLY a genuine empty draft (`is_draft = 1`, 0 messages,
    /// no active run). Promoted non-draft sessions, sessions with messages, or active runs are
    /// NEVER modified or deleted (`Ok(false)` with zero side effects).
    async fn discard_draft_internal_async(&self, session_id: &str) -> Result<bool, String> {
        let sid = session_id.trim();
        if sid.is_empty() || self.has_active_run(sid) {
            return Ok(false);
        }
        let discarded = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute_batch("SAVEPOINT discard_draft")
                .map_err(|e| format!("Failed starting discard_draft savepoint: {e}"))?;
            let tx_res: Result<bool, String> = (|| {
                let is_draft: Option<i64> = conn
                    .query_row(
                        "SELECT is_draft FROM new_sessions WHERE id = ?1",
                        params![sid],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if is_draft != Some(1) {
                    return Ok(false);
                }
                let msg_count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM deepchat_messages WHERE session_id = ?1",
                        params![sid],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if msg_count > 0 || self.has_active_run(sid) {
                    return Ok(false);
                }
                let _ = conn.execute(
                    "DELETE FROM deepchat_assistant_blocks WHERE message_id IN (SELECT id FROM deepchat_messages WHERE session_id = ?1)",
                    params![sid],
                );
                let _ = conn.execute(
                    "DELETE FROM deepchat_message_traces WHERE session_id = ?1",
                    params![sid],
                );
                let _ = conn.execute(
                    "DELETE FROM deepchat_message_search_results WHERE session_id = ?1",
                    params![sid],
                );
                let _ = conn.execute(
                    "DELETE FROM deepchat_pending_inputs WHERE session_id = ?1",
                    params![sid],
                );
                let _ = conn.execute(
                    "DELETE FROM deepchat_messages WHERE session_id = ?1",
                    params![sid],
                );
                let _ = conn.execute(
                    "DELETE FROM deepchat_tape_entries WHERE session_id = ?1",
                    params![sid],
                );
                let _ = conn.execute(
                    "DELETE FROM deepchat_session_metadata WHERE session_id = ?1",
                    params![sid],
                );
                let _ = conn.execute("DELETE FROM deepchat_sessions WHERE id = ?1", params![sid]);
                let _ = conn.execute("DELETE FROM acp_sessions WHERE id = ?1", params![sid]);
                let changes = conn
                    .execute(
                        "DELETE FROM new_sessions WHERE id = ?1 AND is_draft = 1",
                        params![sid],
                    )
                    .map_err(|e| e.to_string())?;
                Ok(changes > 0)
            })();
            match tx_res {
                Ok(true) => {
                    conn.execute_batch("RELEASE SAVEPOINT discard_draft")
                        .map_err(|e| format!("Failed committing discard_draft: {e}"))?;
                    Ok(true)
                }
                Ok(false) => {
                    let _ = conn.execute_batch(
                        "ROLLBACK TO SAVEPOINT discard_draft; RELEASE SAVEPOINT discard_draft;",
                    );
                    Ok(false)
                }
                Err(err) => {
                    let _ = conn.execute_batch(
                        "ROLLBACK TO SAVEPOINT discard_draft; RELEASE SAVEPOINT discard_draft;",
                    );
                    Err(err)
                }
            }
        })?;

        if !discarded {
            return Ok(false);
        }

        // Clean up terminal & ACP runtime / connection / binding so no orphan process or row remains!
        self.dispose_session_terminal(sid);
        if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
            acp.close_session_runtime(sid).await;
        }
        if let Ok(mut g) = self.active_session_by_window.lock() {
            g.retain(|_, v| v != sid);
        }
        if let Ok(mut g) = self.session_statuses.lock() {
            g.remove(sid);
        }
        self.emit(
            "sessions.updated",
            json!({ "sessionIds": [sid], "reason": "deleted" }),
        );
        Ok(true)
    }

    /// A22: Permanently deletes a session, cancelling active chat turns & pending interactions,
    /// tearing down its ACP subprocess & runtime state, disposing terminals, and clearing SQLite.
    async fn delete_session_internal_async(&self, session_id: &str) -> Result<bool, String> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Ok(false);
        }
        let _reset = self.begin_history_reset(sid).await?;
        if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
            acp.close_session_runtime(sid).await;
        }
        self.delete_session_internal(sid)
    }

    fn delete_session_internal(&self, session_id: &str) -> Result<bool, String> {
        self.dispose_session_terminal(session_id);
        let deleted = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "DELETE FROM deepchat_assistant_blocks WHERE message_id IN (SELECT id FROM deepchat_messages WHERE session_id = ?1)",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_message_traces WHERE session_id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_message_search_results WHERE session_id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_pending_inputs WHERE session_id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_messages WHERE session_id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_tape_entries WHERE session_id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_session_metadata WHERE session_id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM deepchat_sessions WHERE id = ?1",
                params![session_id],
            );
            let _ = conn.execute(
                "DELETE FROM acp_sessions WHERE id = ?1",
                params![session_id],
            );
            let changes = conn
                .execute(
                    "DELETE FROM new_sessions WHERE id = ?1",
                    params![session_id],
                )
                .map_err(|e| e.to_string())?;
            Ok(changes > 0)
        })?;
        if let Ok(mut g) = self.active_session_by_window.lock() {
            g.retain(|_, v| v != session_id);
        }
        if let Ok(mut g) = self.session_statuses.lock() {
            g.remove(session_id);
        }
        if deleted {
            self.emit(
                "sessions.updated",
                json!({ "sessionIds": [session_id], "reason": "deleted" }),
            );
        }
        Ok(deleted)
    }

    pub async fn handle_route(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
    ) -> Option<Result<Value, String>> {
        match route {
            // === Session creation & draft lifecycle ===
            "sessions.createDraft" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let project_dir = input.get("projectDir").and_then(Value::as_str);
                Some(
                    self.create_session(agent_id, "New Chat", project_dir, "", "", true)
                        .map(|s| {
                            let sid = s["id"].as_str().unwrap_or("").to_string();
                            json!({ "sessionId": sid })
                        }),
                )
            }
            "sessions.discardDraft" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.discard_draft_internal_async(sid)
                        .await
                        .map(|discarded| json!({ "discarded": discarded })),
                )
            }
            "sessions.create" => Some(self.handle_sessions_create(input, window_id)),
            "sessions.ensureAcpDraft" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp");
                let project_dir = input
                    .get("projectDir")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let perm = input
                    .get("permissionMode")
                    .and_then(Value::as_str)
                    .unwrap_or("full_access");
                let res = async {
                    let sess = self.create_session(
                        agent_id,
                        "New Chat",
                        if project_dir.is_empty() { None } else { Some(project_dir) },
                        "acp",
                        agent_id,
                        true,
                    )?;
                    let sid = sess["id"].as_str().unwrap_or("").to_string();
                    let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let _ = conn.execute(
                            "UPDATE deepchat_sessions SET permission_mode = ?1 WHERE id = ?2",
                            params![perm, sid],
                        );
                        let now = now_ms();
                        let _ = conn.execute(
                            "INSERT OR IGNORE INTO acp_sessions (id, agent_id, workdir, status, config_json, created_at, updated_at)
                             VALUES (?1, ?2, ?3, 'idle', '{}', ?4, ?4)",
                            params![sid, agent_id, project_dir, now],
                        );
                        Ok(())
                    });
                    if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
                        match acp.prepare_draft_session(&sid, agent_id, project_dir).await {
                            Ok(AcpDraftPrepareResult::Ready) => {
                                let refreshed = self.get_session(&sid)?.unwrap_or(sess);
                                Ok(json!({ "status": "ready", "session": refreshed }))
                            }
                            Ok(AcpDraftPrepareResult::AuthRequired(challenge)) => {
                                let refreshed = self.get_session(&sid)?.unwrap_or(sess);
                                Ok(json!({
                                    "status": "auth_required",
                                    "session": refreshed,
                                    "challenge": challenge,
                                }))
                            }
                            Err(err) => {
                                let _ = self.discard_draft_internal_async(&sid).await;
                                Err(err)
                            }
                        }
                    } else {
                        let refreshed = self.get_session(&sid)?.unwrap_or(sess);
                        Ok(json!({ "status": "ready", "session": refreshed }))
                    }
                }
                .await;
                Some(res)
            }

            // === Session listing, restore & activation ===
            "sessions.list" => {
                let agent_id = input.get("agentId").and_then(Value::as_str);
                let project_dir = input.get("projectDir").and_then(Value::as_str);
                let include_subagents = input
                    .get("includeSubagents")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let parent_session_id = input.get("parentSessionId").and_then(Value::as_str);
                let limit = input
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(200)
                    .clamp(1, 500);
                Some(
                    self.list_sessions_filtered(
                        agent_id,
                        project_dir,
                        include_subagents,
                        parent_session_id,
                        limit,
                    )
                    .map(|sessions| json!({ "sessions": sessions })),
                )
            }
            "sessions.listLightweight" => Some(self.handle_list_lightweight(input)),
            "sessions.getLightweightByIds" => {
                let ids: Vec<String> = input
                    .get("sessionIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                Some((|| {
                    let mut items = Vec::new();
                    for id in &ids {
                        if let Some(sess) = self.get_session(id)? {
                            items.push(to_lightweight_session(&sess));
                        }
                    }
                    Ok(json!({ "items": items }))
                })())
            }
            "sessions.get" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.get_session(sid).map(|s| json!({ "session": s })))
            }
            "sessions.restore" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let limit = input
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(100)
                    .clamp(1, 500);
                Some((|| {
                    let session = self.get_session(sid)?;
                    if session.is_none() {
                        return Ok(json!({
                            "session": Value::Null,
                            "messages": [],
                            "nextCursor": Value::Null,
                            "hasMore": false,
                        }));
                    }
                    let page = self.list_messages_page(sid, None, None, limit)?;
                    Ok(json!({
                        "session": session,
                        "messages": page["messages"],
                        "nextCursor": page["nextCursor"],
                        "hasMore": page["hasMore"],
                    }))
                })())
            }
            "sessions.listMessagesPage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let limit = input
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(100)
                    .clamp(1, 500);
                let cursor_seq = input.pointer("/cursor/orderSeq").and_then(Value::as_i64);
                let cursor_id = input.pointer("/cursor/id").and_then(Value::as_str);
                Some(self.list_messages_page(sid, cursor_seq, cursor_id, limit))
            }
            "sessions.getMessages" | "sessions.listMessages" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(200);
                let _ = self.reconcile_interrupted_pending_messages(Some(sid));
                Some(self.list_messages(sid, limit).map(
                    |msgs| json!({ "messages": msgs, "hasMore": false, "nextCursor": Value::Null }),
                ))
            }
            "sessions.getMessage" => {
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                Some(self.get_message(mid).map(|m| json!({ "message": m })))
            }
            "sessions.activate" | "sessions.setActive" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                if let Ok(mut g) = self.active_session_by_window.lock() {
                    g.insert(window_id, sid.to_string());
                }
                self.emit(
                    "sessions.updated",
                    json!({
                        "sessionIds": [sid],
                        "reason": "activated",
                        "activeSessionId": sid,
                    }),
                );
                Some(Ok(json!({ "activated": true })))
            }
            "sessions.deactivate" => {
                if let Ok(mut g) = self.active_session_by_window.lock() {
                    g.remove(&window_id);
                }
                self.emit(
                    "sessions.updated",
                    json!({
                        "sessionIds": [],
                        "reason": "deactivated",
                        "activeSessionId": Value::Null,
                    }),
                );
                Some(Ok(json!({ "deactivated": true })))
            }
            "sessions.getActive" => {
                let sid = self
                    .active_session_by_window
                    .lock()
                    .ok()
                    .and_then(|g| g.get(&window_id).cloned());
                Some(match sid {
                    Some(id) => self.get_session(&id).map(|s| json!({ "session": s })),
                    None => Ok(json!({ "session": Value::Null })),
                })
            }

            // === Session metadata mutations (ALL return full `{ session }` per Zod!) ===
            "sessions.rename" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let title = input
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled");
                Some((|| {
                    self.update_session_title(sid, title)?;
                    let sess = self
                        .get_session(sid)?
                        .ok_or_else(|| format!("Session not found: {sid}"))?;
                    Ok(json!({ "session": sess }))
                })())
            }
            "sessions.togglePinned" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let pinned = input.get("pinned").and_then(Value::as_bool);
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let cur: i64 = conn
                            .query_row(
                                "SELECT is_pinned FROM new_sessions WHERE id = ?1",
                                params![sid],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        let next = pinned.unwrap_or(cur == 0);
                        conn.execute(
                            "UPDATE new_sessions SET is_pinned = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                            params![if next { 1 } else { 0 }, now_ms(), sid],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    self.emit(
                        "sessions.updated",
                        json!({ "sessionIds": [sid], "reason": "updated" }),
                    );
                    let sess = self
                        .get_session(sid)?
                        .ok_or_else(|| format!("Session not found: {sid}"))?;
                    Ok(json!({ "session": sess }))
                })())
            }
            "sessions.setModel" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let pid = input
                    .get("providerId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let providers = self.providers.read().ok().and_then(|g| g.clone());
                Some((|| {
                    let now = now_ms();
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                        // Legacy sessions can carry a removed provider's 8K default. Clear only
                        // that inherited window on replacement, so the new model supplies its own.
                        tx.execute(
                            "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
                             VALUES (?1, ?2, ?3, 'full_access')
                             ON CONFLICT(id) DO UPDATE SET
                               context_length = CASE
                                 WHEN context_length = 8192 AND provider_id IS NOT excluded.provider_id
                                   AND excluded.provider_id != '' AND excluded.model_id != ''
                                   AND NOT EXISTS (SELECT 1 FROM providers WHERE id = deepchat_sessions.provider_id)
                                 THEN NULL ELSE context_length END,
                               provider_id = excluded.provider_id, model_id = excluded.model_id",
                            params![sid, pid, mid],
                        )
                        .map_err(|e| e.to_string())?;
                        if let Some(ref p) = providers
                            && !pid.is_empty()
                            && !mid.is_empty()
                        {
                            reconcile_session_generation_settings_for_model(&tx, sid, p, pid, mid)?;
                        }
                        tx.execute(
                            "UPDATE new_sessions SET updated_at = ?1, revision = revision + 1 WHERE id = ?2",
                            params![now, sid],
                        ).map_err(|e| e.to_string())?;
                        tx.commit().map_err(|e| e.to_string())
                    })?;
                    self.emit(
                        "sessions.updated",
                        json!({ "sessionIds": [sid], "reason": "updated" }),
                    );
                    let sess = self
                        .get_session(sid)?
                        .ok_or_else(|| format!("Session not found: {sid}"))?;
                    Ok(json!({ "session": sess }))
                })())
            }
            "sessions.setProjectDir" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let dir = input.get("projectDir").and_then(Value::as_str);
                Some((|| {
                    self.database(|conn| {
                        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                        set_session_project_dir(&tx, sid, dir, now_ms())?;
                        tx.commit().map_err(|e| e.to_string())
                    })?;
                    self.emit_pending_inputs_changed(sid);
                    self.emit(
                        "sessions.updated",
                        json!({ "sessionIds": [sid], "reason": "updated" }),
                    );
                    let sess = self
                        .get_session(sid)?
                        .ok_or_else(|| format!("Session not found: {sid}"))?;
                    Ok(json!({ "session": sess }))
                })())
            }
            "sessions.getPermissionMode" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mode: String = conn
                        .query_row(
                            "SELECT permission_mode FROM deepchat_sessions WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .unwrap_or_else(|_| "full_access".into());
                    Ok(json!({ "mode": normalize_permission_mode(&mode) }))
                }))
            }
            "sessions.setPermissionMode" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let mode = normalize_permission_mode(
                    input
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("full_access"),
                );
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
                             VALUES (?1, '', '', ?2)
                             ON CONFLICT(id) DO UPDATE SET permission_mode = excluded.permission_mode",
                            params![sid, mode],
                        )
                        .map_err(|e| e.to_string())?;
                        let _ = conn.execute(
                            "UPDATE new_sessions SET updated_at = ?1, revision = revision + 1 WHERE id = ?2",
                            params![now_ms(), sid],
                        );
                        Ok(())
                    })?;
                    self.emit(
                        "sessions.updated",
                        json!({ "sessionIds": [sid], "reason": "updated" }),
                    );
                    Ok(json!({ "updated": true }))
                })())
            }
            "sessions.getGenerationSettings" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let providers = self.providers.read().ok().and_then(|g| g.clone());
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let gs = load_generation_settings(conn, sid, providers.as_deref())?;
                    Ok(json!({ "settings": gs }))
                }))
            }
            "sessions.updateGenerationSettings" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let patch = input.get("settings").unwrap_or(input);
                let providers = self.providers.read().ok().and_then(|g| g.clone());
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    apply_generation_settings_patch(conn, sid, patch)?;
                    let gs = load_generation_settings(conn, sid, providers.as_deref())?
                        .unwrap_or_else(default_generation_settings);
                    Ok(json!({ "settings": gs }))
                }))
            }
            "sessions.getDisabledAgentTools" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let raw: String = conn
                        .query_row(
                            "SELECT disabled_agent_tools FROM new_sessions WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .unwrap_or_else(|_| "[]".into());
                    let arr: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
                    let canonical = crate::tools::canonicalize_disabled_tool_names(&arr);
                    Ok(json!({ "disabledAgentTools": canonical }))
                }))
            }
            "sessions.updateDisabledAgentTools" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let raw_tools: Vec<String> = input
                    .get("disabledAgentTools")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let tools = crate::tools::canonicalize_disabled_tool_names(&raw_tools);
                let encoded = serde_json::to_string(&tools).unwrap_or_else(|_| "[]".into());
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "UPDATE new_sessions SET disabled_agent_tools = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                        params![encoded, now_ms(), sid],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "disabledAgentTools": tools }))
                }))
            }
            "sessions.setToolMode" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let ovr =
                    normalize_tool_mode_override(input.get("override").and_then(Value::as_str));
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE new_sessions SET tool_mode_override = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                            params![ovr, now_ms(), sid],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    self.emit(
                        "sessions.updated",
                        json!({ "sessionIds": [sid], "reason": "updated" }),
                    );
                    let sess = self
                        .get_session(sid)?
                        .ok_or_else(|| format!("Session not found: {sid}"))?;
                    Ok(json!({ "session": sess }))
                })())
            }
            "sessions.getSubagentEnabled" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let en: i64 = conn
                        .query_row(
                            "SELECT subagent_enabled FROM new_sessions WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    Ok(json!({ "enabled": en != 0 }))
                }))
            }
            "sessions.setSubagentEnabled" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let en = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "UPDATE new_sessions SET subagent_enabled = ?1, updated_at = ?2 WHERE id = ?3",
                        params![if en { 1 } else { 0 }, now_ms(), sid],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "enabled": en }))
                }))
            }

            // === Message mutations & retry & fork ===
            "sessions.delete" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.delete_session_internal_async(sid)
                        .await
                        .map(|_| json!({ "deleted": true })),
                )
            }
            "sessions.clearMessages" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let res = async {
                    let _reset = self.begin_history_reset(sid).await?;
                    if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
                        acp.reset_session_binding(sid).await;
                    }
                    let removed: Vec<String> = self.database(|conn| {
                        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                        let ids = Self::remove_transcript_from(&tx, sid, i64::MIN)?;
                        references::reset_if_empty(&tx, sid)?;
                        for sql in [
                            "DELETE FROM deepchat_pending_inputs WHERE session_id = ?1",
                            "DELETE FROM deepchat_dim_events WHERE dim_id =
                                (SELECT dim_id FROM deepchat_dim_sessions WHERE session_id = ?1)",
                            "DELETE FROM deepchat_dim_sessions WHERE session_id = ?1",
                            "UPDATE deepchat_sessions SET summary_verified=0, summary_text=NULL,
                                summary_cursor_order_seq=1, summary_updated_at=NULL WHERE id=?1",
                        ] {
                            tx.execute(sql, [sid]).map_err(|e| e.to_string())?;
                        }
                        tx.execute(
                            "UPDATE new_sessions SET updated_at = ?1, revision = revision + 1 WHERE id = ?2",
                            params![now_ms(), sid],
                        ).map_err(|e| e.to_string())?;
                        tx.commit().map_err(|e| e.to_string())?;
                        Ok(ids)
                    })?;
                    self.emit(
                        "sessions.messages.changed",
                        json!({
                            "sessionId": sid,
                            "messages": [],
                            "removedMessageIds": removed,
                            "version": now_ms(),
                        }),
                    );
                    Ok(json!({ "cleared": true }))
                }
                .await;
                Some(res)
            }
            "sessions.deleteMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let starts = self.turn_start.lock().map_err(|e| e.to_string())?;
                    if starts.contains(sid) || self.is_session_run_active(sid) {
                        return Err("Cannot delete messages during a turn or reset".into());
                    }
                    let removed = self.database(|db| {
                        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
                        let seq: i64 = tx.query_row(
                            "SELECT order_seq FROM deepchat_messages WHERE id=?1 AND session_id=?2",
                            params![mid, sid], |r| r.get(0),
                        ).optional().map_err(|e| e.to_string())?
                            .ok_or("Message not found in session")?;
                        let pending: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM deepchat_pending_inputs
                                WHERE session_id=?1 AND state!='consumed')",
                            [sid], |r| r.get(0),
                        ).map_err(|e| e.to_string())?;
                        if pending {
                            return Err("Resolve pending inputs before deleting messages".into());
                        }
                        let removed = Self::remove_transcript_from(&tx, sid, seq)?;
                        references::reset_if_empty(&tx, sid)?;
                        tx.execute(
                            "UPDATE new_sessions SET updated_at=?1, revision=revision+1 WHERE id=?2",
                            params![now_ms(), sid],
                        ).map_err(|e|e.to_string())?;
                        tx.commit().map_err(|e| e.to_string())?;
                        Ok(removed)
                    })?;
                    drop(starts);
                    self.emit(
                        "sessions.messages.changed",
                        json!({"sessionId":sid, "messages":[], "removedMessageIds":removed, "version":now_ms()}),
                    );
                    Ok(json!({ "deleted": true }))
                })())
            }
            "sessions.editUserMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                let text = input
                    .get("text")
                    .or_else(|| input.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let inline_items = input.get("inlineItems");
                Some((|| {
                    let starts = self.turn_start.lock().map_err(|e| e.to_string())?;
                    let existing = self
                        .get_message(mid)?
                        .ok_or_else(|| format!("Message not found: {mid}"))?;
                    if existing["role"] != "user"
                        || (!sid.is_empty() && existing["sessionId"] != sid)
                    {
                        return Err("User message not found in session".into());
                    }
                    let owner = existing["sessionId"]
                        .as_str()
                        .ok_or("Missing message owner")?;
                    if starts.contains(owner) || self.is_session_run_active(owner) {
                        return Err("Cannot edit messages during a turn or reset".into());
                    }
                    let mut parsed: Value = existing
                        .get("content")
                        .and_then(Value::as_str)
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_else(|| json!({ "text": "", "files": [], "links": [], "search": false, "think": false }));
                    if !parsed.is_object() {
                        parsed = json!({});
                    }
                    if text.trim().is_empty()
                        && parsed["files"].as_array().is_none_or(Vec::is_empty)
                    {
                        return Err("A message needs text or an attachment".into());
                    }
                    parsed["text"] = json!(text);
                    if let Some(items) = inline_items {
                        parsed["inlineItems"] =
                            references::edited_items(&parsed["inlineItems"], items)?;
                    }
                    self.update_message_content(mid, &parsed.to_string(), "sent", None)?;
                    let updated = self
                        .get_message(mid)?
                        .ok_or_else(|| format!("Message disappeared: {mid}"))?;
                    drop(starts);
                    self.emit(
                        "sessions.messages.changed",
                        json!({
                            "sessionId": owner,
                            "messages": [&updated],
                            "version": now_ms(),
                        }),
                    );
                    Ok(json!({ "message": updated }))
                })())
            }
            "sessions.fork" => Some(self.handle_fork_session(input)),

            // === Pending input queue (ALL 10+ routes) ===
            "sessions.listPendingInputs" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.list_pending_inputs_internal(sid))
            }
            "sessions.queuePendingInput" | "sessions.enqueuePendingInput" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").unwrap_or(&Value::Null);
                Some(self.queue_pending_input_internal(sid, content, "queue"))
            }
            "sessions.updateQueuedInput" | "sessions.updatePendingInput" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let item_id = input
                    .get("itemId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let content = input.get("content").unwrap_or(&Value::Null);
                Some(self.update_pending_input_internal(sid, item_id, content))
            }
            "sessions.moveQueuedInput"
            | "sessions.movePendingInput"
            | "sessions.reorderPendingInputs" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let item_id = input
                    .get("itemId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let to_index = input.get("toIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
                Some(self.move_pending_input_internal(sid, item_id, to_index))
            }
            "sessions.convertPendingInputToSteer"
            | "sessions.steerPendingInput"
            | "sessions.promotePendingInput" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let item_id = input
                    .get("itemId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some(self.convert_pending_to_steer_internal(sid, item_id))
            }
            "sessions.deletePendingInput" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let item_id = input
                    .get("itemId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "DELETE FROM deepchat_pending_inputs WHERE id = ?1 AND session_id = ?2",
                            params![item_id, sid],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    self.emit_pending_inputs_changed(sid);
                    Ok(json!({ "deleted": true }))
                })())
            }
            "sessions.clearPendingInputs" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "DELETE FROM deepchat_pending_inputs WHERE session_id = ?1",
                            params![sid],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    self.emit_pending_inputs_changed(sid);
                    Ok(json!({ "cleared": true }))
                })())
            }
            "sessions.resumePendingQueue" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.resume_pending_queue_internal(sid, None)
                        .map(|started| json!({ "started": started })),
                )
            }
            "sessions.retryPendingQueueInput" | "sessions.consumePendingInput" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let item_id = input
                    .get("itemId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some((|| {
                    let updated = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let ch = conn
                            .execute(
                                "UPDATE deepchat_pending_inputs SET state = 'pending', updated_at = ?1 WHERE id = ?2 AND session_id = ?3",
                                params![now_ms(), item_id, sid],
                            )
                            .map_err(|e| e.to_string())?;
                        Ok(ch > 0)
                    })?;
                    let started = if updated {
                        self.resume_pending_queue_internal(sid, Some(item_id))?
                    } else {
                        false
                    };
                    Ok(json!({ "accepted": updated, "started": started }))
                })())
            }
            "sessions.resolveBlockedPendingInput" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let item_id = input.get("itemId").and_then(Value::as_str).unwrap_or("");
                let action = input
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("retry");
                Some(self.resolve_blocked_pending_input_internal(sid, item_id, action))
            }

            // === Context compaction & occupancy ===
            "sessions.getCompactionSnapshot" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.get_compaction_snapshot_internal(sid))
            }

            // === References & history search ===
            "sessions.searchReferenceCandidates" | "sessions.listTapeReferences" => {
                let project_dir = input.get("projectDir").and_then(Value::as_str);
                let query = input
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let exclude = input.get("excludeSessionId").and_then(Value::as_str);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let q_lower = query.to_lowercase();
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, substr(title, 1, 1024), project_dir, agent_id, updated_at
                             FROM new_sessions WHERE is_draft = 0 AND session_kind = 'regular'
                               AND (project_dir IS ?1 OR (?2 AND ?1 IS NULL))
                             ORDER BY updated_at DESC, id",
                        )
                        .map_err(|e| e.to_string())?;
                    let mut items = Vec::new();
                    let rows = stmt
                        .query_map(
                            params![project_dir, route == "sessions.listTapeReferences"],
                            |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, Option<String>>(2)?,
                                    r.get::<_, String>(3)?,
                                    r.get::<_, i64>(4)?,
                                ))
                            },
                        )
                        .map_err(|e| e.to_string())?;
                    for (id, title, pdir, aid, updated_at) in rows.flatten() {
                        if exclude == Some(id.as_str()) {
                            continue;
                        }
                        if !q_lower.is_empty() && !title.to_lowercase().contains(&q_lower) {
                            continue;
                        }
                        items.push(json!({
                            "sessionId": id,
                            "title": title,
                            "projectDir": pdir,
                            "agentId": aid,
                            "updatedAt": updated_at,
                        }));
                        if items.len() >= 20 {
                            break;
                        }
                    }
                    Ok(json!({ "items": items }))
                }))
            }
            "sessions.resolveReference" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.database(|conn| {
                    let reference = references::source(conn, sid)?;
                    if let Some(epoch) = input["expectedTapeIncarnationId"].as_str()
                        && reference["tapeIncarnationId"] != epoch
                    {
                        return Err("Session reference is stale after reset".into());
                    }
                    Ok(json!({ "reference": reference }))
                }))
            }
            "sessions.searchHistory" => Some(self.handle_search_history(input)),
            "sessions.getSearchResults" => {
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let raw: Option<String> = conn
                        .query_row(
                            "SELECT results_json FROM deepchat_message_search_results WHERE message_id = ?1 ORDER BY created_at DESC LIMIT 1",
                            params![mid],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    let results: Value = raw
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .filter(Value::is_array)
                        .unwrap_or_else(|| json!([]));
                    Ok(json!({ "results": results }))
                }))
            }

            // === Tape Inspector (ALL 9 routes) ===
            "sessions.getTapeContext" => Some(self.handle_get_tape_context(input)),
            "sessions.listTapeInspectorPage" => Some(self.handle_list_tape_inspector_page(input)),
            "sessions.listTapeInspectorEvidence" => {
                Some(self.handle_list_tape_inspector_evidence(input))
            }
            "sessions.resolveTapeInspectorEvidenceEntries" => {
                Some(self.handle_resolve_tape_inspector_evidence_entries(input))
            }
            "sessions.getTapeInspectorRecordDetail" | "sessions.getTapeInspectorEntry" => {
                Some(self.handle_get_tape_inspector_record_detail(input))
            }
            "sessions.exportTapeInspectorSupportTrace" => {
                Some(self.handle_export_tape_inspector_support_trace(input))
            }
            "sessions.subscribeTapeInspectorHead" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let sub_id = input
                    .get("subscriptionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !sub_id.is_empty()
                    && !sid.is_empty()
                    && let Ok(mut g) = self.tape_subscriptions.lock()
                {
                    g.insert(sub_id.to_string(), sid.to_string());
                }
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let (incarnation, max_id) = tape_incarnation_and_max(conn, sid);
                    Ok(json!({
                        "subscribed": true,
                        "tapeIncarnationId": incarnation,
                        "maxEntryId": max_id,
                    }))
                }))
            }
            "sessions.unsubscribeTapeInspectorHead" => {
                let sub_id = input
                    .get("subscriptionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Ok(mut g) = self.tape_subscriptions.lock() {
                    g.remove(sub_id);
                }
                Some(Ok(json!({ "unsubscribed": true })))
            }
            "sessions.listMessageTraces" => Some(self.handle_list_message_traces(input)),

            // === Agents, transfer, translation, usage & export ===
            "sessions.getAgents" => Some(self.handle_get_agents()),
            "sessions.getAgentTransferImpact" => {
                let aid = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                Some(self.handle_agent_transfer_impact(aid))
            }
            "sessions.moveAgentSessions" => {
                let from_id = input
                    .get("fromAgentId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let to_id = input.get("toAgentId").and_then(Value::as_str).unwrap_or("");
                Some(self.handle_move_agent_sessions(from_id, to_id).await)
            }
            "sessions.deleteAgentSessions" => {
                let aid = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                Some(self.handle_delete_agent_sessions_async(aid).await)
            }
            "sessions.moveToAgent" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let to_id = input.get("toAgentId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE new_sessions SET agent_id = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                            params![to_id, now_ms(), sid],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    self.emit(
                        "sessions.updated",
                        json!({ "sessionIds": [sid], "reason": "updated" }),
                    );
                    let sess = self
                        .get_session(sid)?
                        .ok_or_else(|| format!("Session not found: {sid}"))?;
                    Ok(json!({ "session": sess }))
                })())
            }
            "sessions.translateText" => Some(self.handle_translate_text(input).await),
            "sessions.getUsageDashboard" => Some(self.handle_usage_dashboard()),
            "sessions.export" => Some(self.handle_export_session(input)),
            "sessions.exportToObsidian" => Some(self.handle_export_to_obsidian(input)),

            // === ACP session options ===
            "sessions.getAcpWorkdir" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let wd: Option<String> = conn
                        .query_row(
                            "SELECT COALESCE(a.workdir, s.project_dir) FROM new_sessions s LEFT JOIN acp_sessions a ON a.id = s.id WHERE s.id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    Ok(json!({ "workdir": wd }))
                }))
            }
            "sessions.setAcpWorkdir" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let wd = input.get("workdir").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let now = now_ms();
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    set_session_project_dir(&tx, sid, Some(wd), now)?;
                    tx.execute(
                        "INSERT INTO acp_sessions (id, agent_id, workdir, status, config_json, created_at, updated_at)
                         VALUES (?1, 'acp', ?2, 'idle', '{}', ?3, ?3)
                         ON CONFLICT(id) DO UPDATE SET workdir = excluded.workdir, updated_at = excluded.updated_at",
                        params![sid, wd, now],
                    ).map_err(|e| e.to_string())?;
                    tx.commit().map_err(|e| e.to_string())?;
                    Ok(json!({ "workdir": wd }))
                }))
            }
            "sessions.getAcpSessionCommands" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
                    let commands = acp.get_session_commands(sid);
                    return Some(Ok(json!({ "commands": commands })));
                }
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let cfg_raw: Option<String> = conn
                        .query_row(
                            "SELECT config_json FROM acp_sessions WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    let commands = cfg_raw
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .and_then(|v| v.get("commands").cloned())
                        .filter(Value::is_array)
                        .unwrap_or_else(|| json!([]));
                    Ok(json!({ "commands": commands }))
                }))
            }
            "sessions.getAcpSessionConfigOptions" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
                    let state = acp.get_session_config_state(sid);
                    return Some(Ok(json!({ "state": state })));
                }
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let cfg_raw: Option<String> = conn
                        .query_row(
                            "SELECT config_json FROM acp_sessions WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    let state = cfg_raw
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .and_then(|v| v.get("configState").cloned())
                        .filter(|v| v.is_object())
                        .unwrap_or(Value::Null);
                    Ok(json!({ "state": state }))
                }))
            }
            "sessions.setAcpSessionConfigOption" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let config_id = input.get("configId").and_then(Value::as_str).unwrap_or("");
                let val = input.get("value").cloned().unwrap_or(Value::Null);
                if let Some(acp) = self.acp.read().ok().and_then(|g| g.clone()) {
                    return Some(
                        acp.set_session_config_option(sid, config_id, val)
                            .await
                            .map(|state| json!({ "state": state })),
                    );
                }
                Some((|| {
                    let (state, agent_id, workdir) = with_main_db(
                        &self.storage,
                        &self.main_db_handle,
                        |conn| {
                            let row: Option<(String, Option<String>, String)> = conn
                                .query_row(
                                    "SELECT agent_id, workdir, config_json FROM acp_sessions WHERE id = ?1",
                                    params![sid],
                                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                                )
                                .optional()
                                .ok()
                                .flatten();
                            let (aid, wd, raw_cfg) =
                                row.unwrap_or_else(|| ("acp".into(), None, "{}".into()));
                            let mut cfg: Value =
                                serde_json::from_str(&raw_cfg).unwrap_or_else(|_| json!({}));
                            if let Some(opts) = cfg
                                .pointer_mut("/configState/options")
                                .and_then(Value::as_array_mut)
                            {
                                for opt in opts {
                                    if opt.get("id").and_then(Value::as_str) == Some(config_id) {
                                        opt["currentValue"] = val.clone();
                                    }
                                }
                            }
                            let now = now_ms();
                            let _ = conn.execute(
                                "INSERT INTO acp_sessions (id, agent_id, workdir, status, config_json, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, 'idle', ?4, ?5, ?5)
                                 ON CONFLICT(id) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                                params![sid, aid, wd, cfg.to_string(), now],
                            );
                            let state = cfg
                                .get("configState")
                                .cloned()
                                .filter(|v| v.is_object())
                                .unwrap_or(Value::Null);
                            Ok((state, aid, wd.unwrap_or_default()))
                        },
                    )?;
                    if state.is_object() {
                        self.emit(
                            "sessions.acp.configOptions.ready",
                            json!({
                                "conversationId": sid,
                                "agentId": agent_id,
                                "workdir": workdir,
                                "configState": state,
                                "version": now_ms(),
                            }),
                        );
                    }
                    Ok(json!({ "state": state }))
                })())
            }

            // === Orchestration (ALL 5 routes, strictly matching orchestration.routes.ts!) ===
            "orchestration.getCapability" => Some(self.handle_orchestration_get_capability(input)),
            "orchestration.setPolicy" => Some(self.handle_orchestration_set_policy(input)),
            "orchestration.liveDelegation.list" => {
                Some(self.handle_orchestration_list_delegations(input))
            }
            "orchestration.liveDelegation.inspect" => {
                Some(self.handle_orchestration_inspect_delegation(input))
            }
            "orchestration.liveDelegation.interrupt" => {
                Some(self.handle_orchestration_interrupt_delegation(input))
            }

            // === Artifacts (S02 sandboxed strict ArtifactId routes!) ===
            "artifacts.describe" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.describe_artifact(id)
                        .map(|artifact| json!({ "artifact": artifact })),
                )
            }
            "artifacts.read" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.describe_artifact(id)
                        .map(|artifact| json!({ "artifact": artifact })),
                )
            }
            "artifacts.delete" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some(self.delete_artifact(id).map(|_| json!({ "deleted": true })))
            }

            // === Media Generation (K04 — exact routes!) ===
            "images.generate" => Some(self.handle_images_generate(input).await),
            "speech.generate" => Some(self.handle_speech_generate(input).await),
            "videos.generate" => Some(self.handle_videos_generate(input).await),

            // === Audio Transcription (K04 — exact routes!) ===
            "models.transcribeAudio" => {
                let audio = input
                    .get("audioBase64")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if audio.is_empty()
                    || audio.len() > 15_000_000
                    || input.get("mimeType").and_then(Value::as_str).is_none()
                    || ["modelId", "providerId"]
                        .iter()
                        .any(|key| input[*key].as_str().is_none_or(|id| id.trim().is_empty()))
                    || input.get("filename").is_some_and(|v| {
                        v.as_str()
                            .is_none_or(|name| name.is_empty() || name.chars().count() > 255)
                    })
                {
                    return Some(Err("Invalid audio payload or MIME type".into()));
                }
                Some(
                    self.handle_audio_transcribe_upload(input)
                        .await
                        .map(|result| json!({"text": result["text"]})),
                )
            }
            "audio.transcribeUpload" => Some(self.handle_audio_transcribe_upload(input).await),
            "audio.transcribeArtifact" => Some(self.handle_audio_transcribe_artifact(input).await),

            _ => None,
        }
    }

    fn handle_sessions_create(&self, input: &Value, window_id: i32) -> Result<Value, String> {
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("deepchat");
        let draft_id = input
            .get("draftSessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let message = input.get("message").and_then(Value::as_str).unwrap_or("");
        let files: Vec<Value> = input
            .get("files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let project_dir = input.get("projectDir").and_then(Value::as_str);
        let raw_pid = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
        let (provider_id, model_id) = self.resolve_default_model_pair(agent_id, raw_pid, raw_mid);
        let mut active_skills: Vec<String> = input
            .get("activeSkills")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(inlines) = input.get("inlineItems").and_then(Value::as_array) {
            for item in inlines {
                if item.get("type").and_then(Value::as_str) == Some("skill")
                    && let Some(name) = item
                        .get("skillName")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    && !active_skills.iter().any(|existing| existing == name)
                {
                    active_skills.push(name.to_string());
                }
            }
        }
        let orch_policy = normalize_orchestration_policy(
            input
                .get("orchestrationPolicy")
                .and_then(Value::as_str)
                .unwrap_or("explicit"),
        );
        let title = input
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| derive_title_from_message(message));

        let now = now_ms();
        let (session_id, skill_project) = self.database(|db| {
            let conn = db.unchecked_transaction().map_err(|e| e.to_string())?;
            // An omitted workspace inherits the warmed draft. The composer
            // sends an explicit null when the user has left the project.
            let draft_dir: Option<String> = if let Some(did) = draft_id
                .filter(|_| input.get("projectDir").is_none())
            {
                conn.query_row(
                    "SELECT project_dir FROM new_sessions WHERE id=?1 AND agent_id=?2 AND is_draft=1",
                    params![did, agent_id],
                    |row| row.get(0),
                ).optional().map_err(|e| e.to_string())?.flatten()
            } else {
                None
            };
            let project_dir = project_dir.or(draft_dir.as_deref());
            crate::skills::retain_assigned(&conn, agent_id, project_dir, &mut active_skills);
            let skills_json = json!(active_skills).to_string();
            let sid = if let Some(did) = draft_id {
                let changed = conn.execute(
                    "UPDATE new_sessions
                     SET title=?1, project_dir=?2, is_draft=0,
                         active_skills=?3, orchestration_policy=?4, updated_at=?5, revision=revision+1
                     WHERE id=?6 AND agent_id=?7 AND is_draft=1
                       AND NOT EXISTS (SELECT 1 FROM deepchat_messages WHERE session_id=?6)",
                    params![title, project_dir, skills_json, orch_policy, now, did, agent_id],
                ).map_err(|e| e.to_string())?;
                if changed != 1 {
                    return Err("Draft is no longer available for this agent".into());
                }
                did.to_owned()
            } else {
                let new_id = format!("sess-{}", uuid::Uuid::new_v4());
                conn.execute(
                    "INSERT INTO new_sessions (id, agent_id, title, project_dir, is_pinned, is_draft, active_skills, orchestration_policy, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, ?6, ?7, ?7)",
                    params![new_id, agent_id, title, project_dir, skills_json, orch_policy, now],
                ).map_err(|e| e.to_string())?;
                new_id
            };
            conn.execute(
                "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
                 VALUES (?1, ?2, ?3, 'full_access')
                 ON CONFLICT(id) DO UPDATE SET
                   provider_id = CASE WHEN excluded.provider_id != '' THEN excluded.provider_id ELSE deepchat_sessions.provider_id END,
                   model_id = CASE WHEN excluded.model_id != '' THEN excluded.model_id ELSE deepchat_sessions.model_id END",
                params![sid, provider_id, model_id],
            ).map_err(|e| e.to_string())?;
            apply_session_assignment(&conn, &sid, agent_id, &provider_id, input)?;
            append_tape_entry(
                &conn,
                &sid,
                "event",
                Some("session.created"),
                Some("session"),
                Some(&sid),
                &json!({ "agentId": agent_id, "providerId": provider_id, "modelId": model_id }),
                now,
            );
            conn.commit().map_err(|e|e.to_string())?;
            Ok((sid, project_dir.map(str::to_owned)))
        })?;

        if let Ok(mut g) = self.active_session_by_window.lock() {
            g.insert(window_id, session_id.clone());
        }

        // Launch initial turn if message, files, or inlineItems were provided!
        let has_inline_items = input
            .get("inlineItems")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        let mut initial_turn: Option<Value> = None;
        if !message.trim().is_empty() || !files.is_empty() || has_inline_items {
            let trigger = self.chat_trigger.read().ok().and_then(|g| g.clone());
            if let Some(trig) = trigger {
                let mut turn_payload = json!({
                    "text": message,
                    "files": files,
                });
                if let Some(inline) = input.get("inlineItems").filter(|v| v.is_array()) {
                    turn_payload["inlineItems"] = inline.clone();
                }
                if let Some(skills) = input.get("activeSkills").filter(|v| v.is_array()) {
                    turn_payload["activeSkills"] = skills.clone();
                }
                if input.get("search").and_then(Value::as_bool) == Some(true) {
                    turn_payload["search"] = json!(true);
                }
                if has_input_skills(&turn_payload) {
                    turn_payload["skillProjectDir"] = json!(skill_project);
                }
                match trig(session_id.clone(), turn_payload, None) {
                    Ok(res) => {
                        initial_turn = Some(json!({
                            "requestId": res.get("requestId").cloned().unwrap_or(Value::Null),
                            "messageId": res.get("messageId").cloned().unwrap_or(Value::Null),
                        }));
                    }
                    Err(e) => {
                        return Err(e);
                    }
                }
            }
        }

        let session = self
            .get_session(&session_id)?
            .ok_or_else(|| "created session missing".to_string())?;
        self.emit(
            "sessions.updated",
            json!({
                "sessionIds": [&session_id],
                "reason": "created",
                "activeSessionId": &session_id,
            }),
        );
        let mut out = json!({ "session": session });
        if let Some(turn) = initial_turn {
            out["initialTurn"] = turn;
        }
        Ok(out)
    }

    fn handle_list_lightweight(&self, input: &Value) -> Result<Value, String> {
        let limit = input
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 100);
        let include_subagents = input
            .get("includeSubagents")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_drafts = input
            .get("includeDrafts")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let project_dir = input.get("projectDir").and_then(Value::as_str);
        let project_dirs: Option<Vec<Option<String>>> = input
            .get("projectDirs")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| v.as_str().map(String::from)).collect());
        let is_pinned_filter = input.get("isPinned").and_then(Value::as_bool);
        let agent_id = input.get("agentId").and_then(Value::as_str);
        let prioritize_id = input.get("prioritizeSessionId").and_then(Value::as_str);
        let query = input
            .get("query")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let cursor_updated_at = input.pointer("/cursor/updatedAt").and_then(Value::as_i64);
        let cursor_id = input.pointer("/cursor/id").and_then(Value::as_str);

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.is_draft,
                            s.session_kind, s.parent_session_id, s.subagent_meta_json,
                            s.orchestration_policy, s.tool_mode_override, s.revision,
                            s.created_at, s.updated_at,
                            COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''),
                            m.source, m.metadata_json
                     FROM new_sessions s
                     LEFT JOIN deepchat_sessions d ON d.id = s.id
                     LEFT JOIN deepchat_session_metadata m ON m.session_id = s.id
                     ORDER BY s.is_pinned DESC, s.updated_at DESC, s.id DESC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i64>(4)? != 0,
                        r.get::<_, i64>(5)? != 0,
                        r.get::<_, Option<String>>(6)?
                            .unwrap_or_else(|| "regular".into()),
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?
                            .unwrap_or_else(|| "explicit".into()),
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, Option<i64>>(11)?.unwrap_or(0),
                        r.get::<_, i64>(12)?,
                        r.get::<_, i64>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, Option<String>>(16)?,
                        r.get::<_, Option<String>>(17)?,
                    ))
                })
                .map_err(|e| e.to_string())?;

            let mut filtered = Vec::new();
            for row in rows.flatten() {
                let (
                    id,
                    aid,
                    title,
                    pdir,
                    is_pinned,
                    is_draft,
                    skind,
                    parent_id,
                    sub_meta_raw,
                    orch,
                    tmode,
                    rev,
                    created_at,
                    updated_at,
                    provider_id,
                    model_id,
                    meta_src,
                    meta_json,
                ) = row;
                if !include_drafts && is_draft {
                    continue;
                }
                if !include_subagents && skind == "subagent" {
                    continue;
                }
                if let Some(f_aid) = agent_id
                    && aid != f_aid
                {
                    continue;
                }
                if let Some(f_pin) = is_pinned_filter
                    && is_pinned != f_pin
                {
                    continue;
                }
                if let Some(f_dir) = project_dir
                    && pdir.as_deref() != Some(f_dir)
                {
                    continue;
                }
                if let Some(ref dirs) = project_dirs
                    && !dirs.iter().any(|d| d.as_deref() == pdir.as_deref())
                {
                    continue;
                }
                if let Some(ref q) = query
                    && !title.to_ascii_lowercase().contains(q)
                {
                    continue;
                }
                if let Some(c_ts) = cursor_updated_at {
                    let cid = cursor_id.unwrap_or("");
                    if updated_at > c_ts || (updated_at == c_ts && id.as_str() >= cid) {
                        continue;
                    }
                }
                let status = self.get_session_status(&id);
                let full = build_session_with_state(
                    &id,
                    &aid,
                    &title,
                    pdir,
                    is_pinned,
                    is_draft,
                    &skind,
                    parent_id,
                    sub_meta_raw.as_deref(),
                    &orch,
                    tmode.as_deref(),
                    rev,
                    created_at,
                    updated_at,
                    &status,
                    &provider_id,
                    &model_id,
                    meta_src.as_deref(),
                    meta_json.as_deref(),
                );
                filtered.push(to_lightweight_session(&full));
            }

            if let Some(prio) = prioritize_id
                && let Some(pos) = filtered.iter().position(|s| s["id"].as_str() == Some(prio))
            {
                let item = filtered.remove(pos);
                filtered.insert(0, item);
            }

            let has_more = filtered.len() > limit as usize;
            if has_more {
                filtered.truncate(limit as usize);
            }
            let next_cursor = if has_more {
                filtered.last().map(|last| {
                    json!({
                        "updatedAt": last["updatedAt"],
                        "id": last["id"],
                    })
                })
            } else {
                None
            };
            Ok(json!({
                "items": filtered,
                "nextCursor": next_cursor.unwrap_or(Value::Null),
                "hasMore": has_more,
            }))
        })
    }

    // Remove the suffix and its projections in the caller's transaction.
    // Imported Electron profiles also keep normalized user and search rows.
    fn remove_transcript_from(
        tx: &Connection,
        sid: &str,
        first: i64,
    ) -> Result<Vec<String>, String> {
        for table in [
            "deepchat_assistant_blocks",
            "deepchat_message_traces",
            "deepchat_message_search_results",
            "deepchat_search_documents",
            "deepchat_user_message_links",
            "deepchat_user_message_files",
            "deepchat_user_messages",
            "deepchat_html_render_panels",
        ] {
            if crate::schema::table_columns(tx, table).contains("message_id") {
                tx.execute(
                    &format!(
                        "DELETE FROM {table} WHERE message_id IN
                        (SELECT id FROM deepchat_messages WHERE session_id=?1 AND order_seq>=?2)"
                    ),
                    params![sid, first],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        tx.prepare(
            "DELETE FROM deepchat_messages WHERE session_id=?1 AND order_seq>=?2 RETURNING id",
        )
        .and_then(|mut stmt| stmt.query_map(params![sid, first], |r| r.get(0))?.collect())
        .map_err(|e| e.to_string())
    }

    pub(crate) fn retry_input(
        &self,
        sid: &str,
        mid: Option<&str>,
    ) -> Result<(Value, Option<TaskInput>), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (row, mut saved) = conn.query_row(
                "SELECT id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at, dim_context
                 FROM deepchat_messages WHERE session_id = ?1 AND (role = 'user' OR (
                     role = 'assistant' AND json_valid(metadata)
                     AND json_type(metadata,'$.delegationEvent')='integer'))
                 AND (?2 IS NULL OR order_seq <= (SELECT order_seq FROM deepchat_messages WHERE session_id = ?1 AND id = ?2))
                 ORDER BY order_seq DESC LIMIT 1",
                params![sid, mid],
                |r| Ok((read_raw_message_row(r)?, r.get::<_,Option<String>>(10)?)),
            ).map_err(|e| format!("Cannot locate retry input: {e}"))?;
            let input = finalize_message_record(conn, row);
            let task = if input["role"] == "assistant" {
                // An event-only reply must not repeat the preceding operator's
                // tool calls or dispatch another child.
                let meta: Value = serde_json::from_str(input["metadata"].as_str().unwrap_or(""))
                    .map_err(|e| e.to_string())?;
                let event = meta["delegationEvent"]
                    .as_i64()
                    .ok_or("Missing task event")?;
                let report = TaskInput::resolve_report(&mut saved, event, || {
                    Self::read_report(conn, sid, false, Some(event))
                })?;
                Some(report.ok_or("Original delegation result is no longer available")?)
            } else {
                TaskInput::from_row(&input)
            };
            Ok((input, task))
        })
    }

    pub(crate) fn prepare_turn(
        tx: &rusqlite::Transaction<'_>,
        sid: &str,
        assistant_id: &str,
        retry: Option<&Value>,
        payload: &Value,
        input_metadata: Option<Value>,
        meta: &Value,
    ) -> Result<PreparedTurn, String> {
        let mut messages = Vec::new();
        let mut removed = Vec::new();
        // The outbox is visible immediately. Only an input committed by
        // Dim may be included when an edited transcript is re-imported.
        let pending = meta["dimRunId"].is_string();
        if let Some(input) = retry {
            let seq = input["orderSeq"].as_i64().ok_or("Invalid retry boundary")?;
            let report = meta["delegationEvent"].as_i64();
            let role = if report.is_some() {
                "assistant"
            } else {
                "user"
            };
            let unchanged: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM deepchat_messages WHERE session_id = ?1
                 AND id = ?2 AND order_seq = ?3 AND content = ?4 AND role = ?5
                 AND (?6 IS NULL OR json_extract(metadata,'$.delegationEvent')=?6))
                 AND NOT EXISTS(SELECT 1 FROM deepchat_messages WHERE session_id = ?1
                 AND order_seq > ?3 AND status = 'pending')",
                    params![
                        sid,
                        input["id"].as_str(),
                        seq,
                        input["content"].as_str(),
                        role,
                        report
                    ],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if !unchanged {
                return Err("Retry input changed".into());
            }
            // An event-only retry replaces the assistant itself. The original
            // inbox receipt is immutable, even when the reply is retried in a fork.
            let first = if report.is_some() {
                seq
            } else {
                seq.saturating_add(1)
            };
            removed = Self::remove_transcript_from(tx, sid, first)?;
        } else if let Some(event) = meta["delegationEvent"].as_i64() {
            if !matches!(Self::read_report(tx, sid, true, None)?,
                Some(TaskInput::Report { event: pending, .. }) if pending == event)
            {
                return Err("Delegation result can no longer wake this session".into());
            }
        } else {
            let mut metadata = input_metadata.unwrap_or_else(|| json!({}));
            if pending {
                metadata["dimInputPending"] = json!(true);
            }
            messages.push(Self::insert_message(
                tx,
                sid,
                "user",
                &payload.to_string(),
                "sent",
                &metadata,
            )?);
        }
        messages.push(Self::insert_message_with_id(
            tx,
            assistant_id,
            sid,
            "assistant",
            "[]",
            "pending",
            meta,
        )?);
        // A report starts at the assistant itself and has no operator row.
        let input_order = retry.unwrap_or(&messages[0])["orderSeq"]
            .as_i64()
            .ok_or("Invalid turn order")?;
        Ok(PreparedTurn {
            input_order,
            messages,
            removed,
        })
    }

    pub(crate) fn publish_turn(&self, sid: &str, turn: &PreparedTurn) {
        self.notify_tape_head_if_subscribed(sid);
        self.emit(
            "sessions.messages.changed",
            json!({
                "sessionId": sid,
                "messages": turn.messages,
                "removedMessageIds": turn.removed,
                "version": now_ms(),
            }),
        );
    }

    fn handle_fork_session(&self, input: &Value) -> Result<Value, String> {
        let src_id = input
            .get("sourceSessionId")
            .or_else(|| input.get("sessionId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_msg_id = input.get("targetMessageId").and_then(Value::as_str);
        let new_title_opt = input
            .get("newTitle")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        let src = self
            .get_session(src_id)?
            .ok_or_else(|| format!("session not found: {src_id}"))?;
        let title = new_title_opt
            .map(String::from)
            .unwrap_or_else(|| format!("{} (Fork)", src["title"].as_str().unwrap_or("Chat")));
        let forked = self.create_populated_session(
            src["agentId"].as_str().unwrap_or("deepchat"),
            &title,
            src["projectDir"].as_str(),
            src["providerId"].as_str().unwrap_or(""),
            src["modelId"].as_str().unwrap_or(""),
            false,
            |conn, new_id, _| {
                copy_session_settings(conn, src_id, new_id)?;
                let mut rows = Self::read_messages(conn, src_id, i64::MIN, -1, true)?;
                if let Some(target) = target_msg_id {
                    let index = rows
                        .iter()
                        .position(|row| row["id"] == target)
                        .ok_or("Fork target not found in source session")?;
                    rows.truncate(index + 1);
                }
                for row in rows {
                    let copy = Self::insert_message(
                        conn,
                        new_id,
                        row["role"].as_str().unwrap_or("user"),
                        row["content"].as_str().unwrap_or(""),
                        row["status"].as_str().unwrap_or("sent"),
                        &row["metadata"],
                    )?;
                    if let Some(context) = row["dimContext"].as_str() {
                        conn.execute(
                            "UPDATE deepchat_messages SET dim_context=?1 WHERE id=?2",
                            params![context, copy["id"].as_str()],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
                Ok(())
            },
        )?;
        Ok(json!({ "session": forked }))
    }

    fn emit_pending_inputs_changed(&self, session_id: &str) {
        let items = self.load_pending_input_rows(session_id).unwrap_or_default();
        self.emit(
            "sessions.pendingInputs.changed",
            json!({
                "sessionId": session_id,
                "items": items,
                "version": now_ms(),
            }),
        );
    }

    fn load_pending_input_rows(&self, session_id: &str) -> Result<Vec<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, session_id, mode, state, payload_json, queue_order, claimed_at, consumed_at,
                            created_at, updated_at, blocking_json, message_ids_json, assistant_message_id
                     FROM deepchat_pending_inputs
                     WHERE session_id = ?1 AND state != 'consumed'
                     ORDER BY COALESCE(queue_order, 2147483647) ASC, created_at ASC",
                )
                .map_err(|e| e.to_string())?;
            let items: Vec<Value> = stmt
                .query_map(params![session_id], map_pending_input_row)
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(items)
        })
    }

    fn list_pending_inputs_internal(&self, session_id: &str) -> Result<Value, String> {
        let items = self.load_pending_input_rows(session_id)?;
        let resume_available = items
            .iter()
            .any(|i| matches!(i["state"].as_str(), Some("pending" | "retry_required")))
            && self.get_session_status(session_id) != "generating";
        Ok(json!({
            "items": items,
            "resumeAvailable": resume_available,
        }))
    }

    fn queue_pending_input_internal(
        &self,
        session_id: &str,
        content: &Value,
        mode: &str,
    ) -> Result<Value, String> {
        // Serialize the check and insert with clear. Release before calling
        // listeners or resuming the queue, which may admit a turn.
        let starts = self.turn_start.lock().map_err(|e| e.to_string())?;
        if starts.contains(session_id) {
            return Err("Session history is being cleared".into());
        }
        let existing = self.load_pending_input_rows(session_id)?;
        let active_queue_count = existing
            .iter()
            .filter(|it| {
                it["mode"].as_str() == Some("queue")
                    && !matches!(it["state"].as_str(), Some("consumed" | "claimed"))
            })
            .count();
        if mode == "queue" && active_queue_count >= MAX_PENDING_INPUTS {
            return Err(format!(
                "Pending input queue is full (max {MAX_PENDING_INPUTS})"
            ));
        }

        let id = format!("pinp-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        let mut item = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let payload = normalize_pending_payload(conn, session_id, content)?;
            let next_order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(queue_order), -1) + 1 FROM deepchat_pending_inputs WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            conn.execute(
                "INSERT INTO deepchat_pending_inputs
                 (id, session_id, mode, state, payload_json, queue_order, created_at, updated_at, message_ids_json)
                 VALUES (?1, ?2, ?3, 'pending', ?4, ?5, ?6, ?6, '[]')",
                params![id, session_id, mode, payload.to_string(), next_order, now],
            )
            .map_err(|e| e.to_string())?;
            Ok(json!({
                "id": id,
                "sessionId": session_id,
                "mode": mode,
                "state": "pending",
                "payload": payload,
                "messageIds": [],
                "assistantMessageId": Value::Null,
                "blocking": Value::Null,
                "queueOrder": next_order,
                "claimedAt": Value::Null,
                "consumedAt": Value::Null,
                "createdAt": now,
                "updatedAt": now,
            }))
        })?;
        drop(starts);
        self.emit_pending_inputs_changed(session_id);

        // Race guard: if the previous turn finished just before `queuePendingInput` arrived and
        // no blocked/retry_required item is ahead of this message, start it immediately so it
        // never gets stranded in the queue!
        let has_blocking_ahead = existing.iter().any(|it| {
            it["mode"].as_str() == Some("queue")
                && matches!(it["state"].as_str(), Some("blocked" | "retry_required"))
        });
        if mode == "queue"
            && !has_blocking_ahead
            && self.get_session_status(session_id) != "generating"
            && self
                .resume_pending_queue_internal(session_id, Some(&id))
                .unwrap_or(false)
        {
            item["state"] = json!("consumed");
        }
        Ok(json!({ "item": item }))
    }

    fn update_pending_input_internal(
        &self,
        session_id: &str,
        item_id: &str,
        content: &Value,
    ) -> Result<Value, String> {
        let now = now_ms();
        let item = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let payload = normalize_pending_payload(conn, session_id, content)?;
            conn.execute(
                "UPDATE deepchat_pending_inputs SET payload_json = ?1, updated_at = ?2 WHERE id = ?3 AND session_id = ?4",
                params![payload.to_string(), now, item_id, session_id],
            )
            .map_err(|e| e.to_string())?;
            conn.query_row(
                "SELECT id, session_id, mode, state, payload_json, queue_order, claimed_at, consumed_at,
                        created_at, updated_at, blocking_json, message_ids_json, assistant_message_id
                 FROM deepchat_pending_inputs WHERE id = ?1",
                params![item_id],
                map_pending_input_row,
            )
            .map_err(|e| format!("pending input not found: {e}"))
        })?;
        self.emit_pending_inputs_changed(session_id);
        Ok(json!({ "item": item }))
    }

    fn move_pending_input_internal(
        &self,
        session_id: &str,
        item_id: &str,
        to_index: usize,
    ) -> Result<Value, String> {
        let mut items = self.load_pending_input_rows(session_id)?;
        if let Some(from_idx) = items.iter().position(|i| i["id"].as_str() == Some(item_id)) {
            let moved = items.remove(from_idx);
            let target = to_index.min(items.len());
            items.insert(target, moved);
            let now = now_ms();
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                for (idx, it) in items.iter_mut().enumerate() {
                    if let Some(id) = it["id"].as_str() {
                        let _ = conn.execute(
                            "UPDATE deepchat_pending_inputs SET queue_order = ?1, updated_at = ?2 WHERE id = ?3",
                            params![idx as i64, now, id],
                        );
                    }
                    it["queueOrder"] = json!(idx);
                }
                Ok(())
            })?;
        }
        self.emit_pending_inputs_changed(session_id);
        Ok(json!({ "items": items }))
    }

    fn convert_pending_to_steer_internal(
        &self,
        session_id: &str,
        item_id: &str,
    ) -> Result<Value, String> {
        let payload = self.database(|conn| {
            let raw: String = conn.query_row(
                "SELECT payload_json FROM deepchat_pending_inputs WHERE id = ?1 AND session_id = ?2",
                params![item_id, session_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("pending input not found: {e}"))?;
            let input = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            normalize_pending_payload(conn, session_id, &input)
        })?;

        let steer = self.steer_trigger.read().ok().and_then(|g| g.clone());
        let accepted = match steer {
            Some(send) => {
                send(session_id.to_owned(), payload, Some(item_id.to_owned()))?["accepted"] == true
            }
            None => false,
        };
        if !accepted {
            self.resume_pending_queue_internal(session_id, Some(item_id))?;
        }
        let item = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT id, session_id, mode, state, payload_json, queue_order, claimed_at, consumed_at,
                        created_at, updated_at, blocking_json, message_ids_json, assistant_message_id
                 FROM deepchat_pending_inputs WHERE id = ?1",
                params![item_id],
                map_pending_input_row,
            )
            .map_err(|e| format!("pending input not found: {e}"))
        })?;
        self.emit_pending_inputs_changed(session_id);
        Ok(json!({ "item": item }))
    }

    fn resolve_blocked_pending_input_internal(
        &self,
        session_id: &str,
        item_id: &str,
        action: &str,
    ) -> Result<Value, String> {
        let now = now_ms();
        let item = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw_payload: String = conn
                .query_row(
                    "SELECT payload_json FROM deepchat_pending_inputs WHERE id = ?1 AND session_id = ?2",
                    params![item_id, session_id],
                    |r| r.get(0),
                )
                .map_err(|e| format!("pending input not found: {e}"))?;
            let mut payload: Value =
                serde_json::from_str(&raw_payload).unwrap_or_else(|_| json!({ "text": "" }));
            if action == "send_without_image_content"
                && let Some(files) = payload.get_mut("files").and_then(Value::as_array_mut)
            {
                files.retain(|f| {
                    !f.get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .starts_with("image/")
                });
            }
            conn.execute(
                "UPDATE deepchat_pending_inputs
                 SET state = 'pending', blocking_json = NULL, payload_json = ?1, updated_at = ?2
                 WHERE id = ?3 AND session_id = ?4",
                params![payload.to_string(), now, item_id, session_id],
            )
            .map_err(|e| e.to_string())?;
            conn.query_row(
                "SELECT id, session_id, mode, state, payload_json, queue_order, claimed_at, consumed_at,
                        created_at, updated_at, blocking_json, message_ids_json, assistant_message_id
                 FROM deepchat_pending_inputs WHERE id = ?1",
                params![item_id],
                map_pending_input_row,
            )
            .map_err(|e| e.to_string())
        })?;
        self.emit_pending_inputs_changed(session_id);
        Ok(json!({ "item": item }))
    }

    fn resume_pending_queue_internal(
        &self,
        session_id: &str,
        only_item_id: Option<&str>,
    ) -> Result<bool, String> {
        if self.get_session_status(session_id) == "generating" {
            return Ok(false);
        }
        let items = self.load_pending_input_rows(session_id)?;
        let candidate = if let Some(target_id) = only_item_id {
            items.into_iter().find(|it| {
                it["id"].as_str() == Some(target_id)
                    && matches!(it["state"].as_str(), Some("pending" | "retry_required"))
            })
        } else {
            // Respect strict FIFO ordering: only examine queued items; if the head of the queue
            // is blocked or retry_required, pause automatic drain until the user resolves/retries it.
            let first_queue = items.into_iter().find(|it| {
                it["mode"].as_str() == Some("queue")
                    && !matches!(it["state"].as_str(), Some("consumed" | "claimed"))
            });
            match first_queue {
                Some(it) if it["state"].as_str() == Some("pending") => Some(it),
                _ => None,
            }
        };
        let Some(item) = candidate else {
            return Ok(false);
        };
        let item_id = item["id"].as_str().unwrap_or("").to_string();
        let trigger = self.chat_trigger.read().ok().and_then(|g| g.clone());
        let Some(trig) = trigger else {
            return Ok(false);
        };

        // Transition pending -> claimed before launching so the UI removes it from the pending bar
        // cleanly and duplicate resume clicks cannot double-send it.
        let claim_ts = now_ms();
        // An edit or a move can replace the payload after the FIFO lookup.
        // Capture the claimed value and its workspace under the same DB lock.
        let claimed = self.database(|conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let raw: Option<String> = tx
                .query_row(
                    "UPDATE deepchat_pending_inputs
                 SET state = 'claimed', claimed_at = ?1, updated_at = ?1
                 WHERE id = ?2 AND session_id = ?3 AND state IN ('pending', 'retry_required')
                 RETURNING payload_json",
                    params![claim_ts, item_id, session_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(raw) = raw else { return Ok(None) };
            let input = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let payload = normalize_pending_payload(&tx, session_id, &input)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(Some(payload))
        })?;
        let Some(payload) = claimed else {
            return Ok(false);
        };
        self.emit_pending_inputs_changed(session_id);

        match trig(session_id.to_string(), payload, None) {
            Ok(res) => {
                let done_ts = now_ms();
                let assistant_mid = res.get("messageId").and_then(Value::as_str);
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE deepchat_pending_inputs
                         SET state = 'consumed', consumed_at = ?1, assistant_message_id = ?2, updated_at = ?1
                         WHERE id = ?3 AND session_id = ?4",
                        params![done_ts, assistant_mid, item_id, session_id],
                    );
                    Ok(())
                });
                self.emit_pending_inputs_changed(session_id);
                Ok(true)
            }
            Err(err) => {
                // On launch failure, preserve the item in retry_required state so nothing is lost.
                let fail_ts = now_ms();
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE deepchat_pending_inputs
                         SET state = 'retry_required', updated_at = ?1
                         WHERE id = ?2 AND session_id = ?3",
                        params![fail_ts, item_id, session_id],
                    );
                    Ok(())
                });
                self.emit_pending_inputs_changed(session_id);
                Err(err)
            }
        }
    }

    pub(crate) fn compaction_policy(&self, agent: &str) -> Option<CompactionPolicy> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let cfg = conn
                .query_row(
                    "SELECT config_json FROM agents WHERE id = ?1",
                    [agent],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .unwrap_or_default();
            let setting = |key: &str| {
                cfg.get(key)
                    .cloned()
                    .or_else(|| get_app_setting(conn, key))
                    .unwrap_or_default()
            };
            if setting("autoCompactionEnabled") == false {
                return Ok(None);
            }
            let threshold = setting("autoCompactionTriggerThreshold")
                .as_f64()
                .filter(|v| (5.0..=95.0).contains(v))
                .unwrap_or(80.0);
            let retain = setting("autoCompactionRetainRecentPairs")
                .as_u64()
                .unwrap_or(2) as usize;
            Ok(Some(CompactionPolicy { retain, threshold }))
        })
        .ok()
        .flatten()
    }

    pub(crate) fn project_dim_summary(
        &self,
        session_id: &str,
        summary: &str,
        last_seq: i64,
    ) -> Result<(), String> {
        let now = now_ms();
        let anchor_id = self.database(|conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let conn = &tx;
            conn.execute(
                "UPDATE deepchat_sessions
                 SET summary_verified = 1, summary_text = ?1, summary_cursor_order_seq = ?2, summary_updated_at = ?3
                 WHERE id = ?4",
                params![summary, last_seq, now, session_id],
            )
            .map_err(|e| e.to_string())?;
            let eid = append_tape_entry(
                conn,
                session_id,
                "anchor",
                Some("compaction.summary"),
                Some("summary"),
                Some(session_id),
                &json!({ "cursorOrderSeq": last_seq, "summaryChars": summary.len() }),
                now,
            );
            tx.commit().map_err(|e| e.to_string())?;
            Ok(eid)
        })?;
        self.emit(
            "sessions.compaction.changed",
            json!({
                "sessionId": session_id,
                "status": "compacted",
                "cursorOrderSeq": last_seq,
                "summaryUpdatedAt": now,
                "boundaryReason": Value::Null,
                "emitSeq": now.max(1),
                "latestAnchorEntryId": anchor_id,
            }),
        );
        Ok(())
    }

    pub(crate) fn get_compaction_snapshot_internal(
        &self,
        session_id: &str,
    ) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row: Option<(Option<String>, i64, Option<i64>)> = conn
                .query_row(
                    "SELECT summary_text, COALESCE(summary_cursor_order_seq, 1), summary_updated_at
                     FROM deepchat_sessions WHERE id = ?1 AND summary_verified = 1",
                    params![session_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
            let (summary, cursor_seq, updated_at) = row.unwrap_or((None, 1, None));
            let latest_anchor: Option<i64> = conn
                .query_row(
                    "SELECT MAX(entry_id) FROM deepchat_tape_entries WHERE session_id = ?1 AND kind = 'anchor'",
                    params![session_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            let status = if summary.as_deref().is_some_and(|s| !s.is_empty()) {
                "compacted"
            } else {
                "idle"
            };
            Ok(json!({
                "state": {
                    "status": status,
                    "cursorOrderSeq": cursor_seq.max(1),
                    "summaryUpdatedAt": updated_at,
                    "boundaryReason": Value::Null,
                },
                "emitSeq": 0,
                "latestAnchorEntryId": latest_anchor,
            }))
        })
    }

    fn handle_search_history(&self, input: &Value) -> Result<Value, String> {
        let query = input
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let limit = input
            .pointer("/options/limit")
            .or_else(|| input.get("limit"))
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 200) as usize;
        if query.is_empty() {
            return Ok(json!({ "hits": [] }));
        }
        let pat = format!("%{}%", escape_like_pattern(query));
        let q_lower = query.to_ascii_lowercase();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut hits: Vec<Value> = Vec::new();
            // 1. Session title matches (`HistorySearchSessionHit`)
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, title, project_dir, updated_at
                 FROM new_sessions
                 WHERE is_draft = 0 AND title LIKE ?1 ESCAPE '\\'
                 ORDER BY updated_at DESC LIMIT ?2",
            ) && let Ok(rows) = stmt.query_map(params![pat, limit as i64], |r| {
                Ok(json!({
                    "kind": "session",
                    "sessionId": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "projectDir": r.get::<_, Option<String>>(2)?,
                    "updatedAt": r.get::<_, i64>(3)?,
                }))
            }) {
                for hit in rows.flatten() {
                    hits.push(hit);
                }
            }

            // 2. Message content matches (`HistorySearchMessageHit`, with clean plain-text snippet!)
            if hits.len() < limit {
                let remain = (limit - hits.len()) as i64;
                let mut stmt = conn
                    .prepare(
                        "SELECT m.id, m.session_id, s.title, m.role, m.content, m.updated_at
                         FROM deepchat_messages m
                         JOIN new_sessions s ON s.id = m.session_id
                         WHERE s.is_draft = 0 AND m.content LIKE ?1 ESCAPE '\\'
                         ORDER BY m.updated_at DESC LIMIT ?2",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![pat, remain], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, i64>(5)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                for (mid, sid, title, role, raw_content, updated_at) in rows.flatten() {
                    let plain = extract_message_display_text(&json!({ "content": raw_content }));
                    let snippet = extract_match_snippet(&plain, &q_lower, 200);
                    hits.push(json!({
                        "kind": "message",
                        "sessionId": sid,
                        "messageId": mid,
                        "title": title,
                        "role": if role == "user" { "user" } else { "assistant" },
                        "snippet": snippet,
                        "updatedAt": updated_at,
                    }));
                }
            }
            Ok(json!({ "hits": hits }))
        })
    }

    fn handle_get_tape_context(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let source_sid = input
            .pointer("/options/sourceSessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(sid);
        let requested_ids: Vec<i64> = input
            .get("entryIds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let before = input
            .pointer("/options/before")
            .and_then(Value::as_i64)
            .unwrap_or(2);
        let after = input
            .pointer("/options/after")
            .and_then(Value::as_i64)
            .unwrap_or(2);
        let limit = input
            .pointer("/options/limit")
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 100) as usize;
        let max_bytes = input
            .pointer("/options/maxBytesPerEntry")
            .and_then(Value::as_u64)
            .unwrap_or(4096) as usize;

        let mut want_ids: HashSet<i64> = HashSet::new();
        for &eid in &requested_ids {
            let lo = (eid - before).max(1);
            let hi = eid + after;
            for x in lo..=hi {
                want_ids.insert(x);
            }
        }
        let requested_set: HashSet<i64> = requested_ids.iter().copied().collect();

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT entry_id, kind, name, payload_json, created_at
                     FROM deepchat_tape_entries WHERE session_id = ?1 ORDER BY entry_id ASC",
                )
                .map_err(|e| e.to_string())?;
            let mut matched_ids = Vec::new();
            let mut entries = Vec::new();
            let rows = stmt
                .query_map(params![source_sid], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for (eid, kind, name, payload_json, created_at) in rows.flatten() {
                if !want_ids.contains(&eid) {
                    continue;
                }
                if requested_set.contains(&eid) {
                    matched_ids.push(eid);
                }
                let truncated = payload_json.len() > max_bytes;
                let text: String = if truncated {
                    payload_json.chars().take(max_bytes).collect()
                } else {
                    payload_json.clone()
                };
                entries.push(json!({
                    "entryId": eid,
                    "kind": normalize_tape_kind(&kind),
                    "name": name,
                    "summary": name.as_deref().unwrap_or(&kind),
                    "refs": {},
                    "evidence": {
                        "text": text,
                        "truncated": truncated,
                        "bytes": text.len(),
                    },
                    "createdAt": created_at,
                }));
                if entries.len() >= limit {
                    break;
                }
            }
            Ok(json!({
                "context": {
                    "sessionId": sid,
                    "sourceSessionId": source_sid,
                    "requestedEntryIds": requested_ids,
                    "matchedEntryIds": matched_ids,
                    "entries": entries,
                }
            }))
        })
    }

    fn handle_list_tape_inspector_page(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let expected_inc = input
            .get("expectedTapeIncarnationId")
            .and_then(Value::as_str);
        let mode = input.get("mode").and_then(Value::as_str).unwrap_or("tail");
        let limit = input
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 200) as usize;
        let cursor_eid = input.pointer("/cursor/entryId").and_then(Value::as_i64);
        let filters = input.get("filters");

        let filter_kinds: Option<HashSet<String>> = filters
            .and_then(|f| f.get("kinds"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .filter(|s: &HashSet<String>| !s.is_empty());
        let filter_families: Option<HashSet<String>> = filters
            .and_then(|f| f.get("families"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .filter(|s: &HashSet<String>| !s.is_empty());
        let filter_name = filters
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let filter_name_prefix = filters
            .and_then(|f| f.get("namePrefix"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let filter_fact_status = filters
            .and_then(|f| f.get("factStatus"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let filter_errors_only = filters
            .and_then(|f| f.get("errorsOnly"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let filter_message_id = filters
            .and_then(|f| f.get("messageId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let filter_request_seq = filters
            .and_then(|f| f.get("requestSeq"))
            .and_then(Value::as_i64);

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (incarnation, max_entry_id) = tape_incarnation_and_max(conn, sid);
            if let Some(exp) = expected_inc
                && exp != incarnation
            {
                return Ok(json!({
                    "status": "reset",
                    "tapeIncarnationId": incarnation,
                    "snapshotMaxEntryId": max_entry_id,
                }));
            }

            let mut stmt = conn
                .prepare(
                    "SELECT entry_id, kind, name, source_type, source_id, source_seq, payload_json, meta_json, created_at
                     FROM deepchat_tape_entries WHERE session_id = ?1 ORDER BY entry_id ASC",
                )
                .map_err(|e| e.to_string())?;
            let all_rows: Vec<_> = stmt
                .query_map(params![sid], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, i64>(8)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            let assistant_projections = load_session_assistant_projections(conn, sid);
            let mut filtered: Vec<Value> = all_rows
                .into_iter()
                .filter(|(eid, ..)| match (mode, cursor_eid) {
                    ("older", Some(c)) => *eid < c,
                    ("newer", Some(c)) => *eid > c,
                    _ => true,
                })
                .map(
                    |(eid, kind, name, st, sid_val, sseq, payload, meta, created_at)| {
                        let mut rec = build_tape_fact_record(
                            eid, &kind, name, st, sid_val, sseq, &payload, &meta, created_at,
                        );
                        if is_assistant_message_tape_record(&rec)
                            && let Some(mid) = rec.get("messageId").and_then(Value::as_str)
                            && let Some(proj) = assistant_projections.get(mid)
                        {
                            apply_assistant_projection_to_fact_record(&mut rec, proj);
                        }
                        rec
                    },
                )
                .filter(|rec| {
                    let rec_kind = rec.get("kind").and_then(Value::as_str).unwrap_or("");
                    let rec_family = rec.get("family").and_then(Value::as_str).unwrap_or("");
                    let rec_name = rec.get("name").and_then(Value::as_str).unwrap_or("");
                    let is_err = rec
                        .pointer("/facts/isError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(ref kinds) = filter_kinds {
                        let matched_kind =
                            kinds.contains(rec_kind) || (kinds.contains("error") && is_err);
                        if !matched_kind {
                            return false;
                        }
                    }
                    if let Some(ref families) = filter_families
                        && !families.contains(rec_family)
                    {
                        return false;
                    }
                    if let Some(want_name) = filter_name
                        && rec_name != want_name
                    {
                        return false;
                    }
                    if let Some(prefix) = filter_name_prefix
                        && !rec_name.starts_with(prefix)
                    {
                        return false;
                    }
                    if let Some(want_status) = filter_fact_status {
                        let got = rec
                            .pointer("/facts/status")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if got != want_status {
                            return false;
                        }
                    }
                    if filter_errors_only && !is_err {
                        return false;
                    }
                    if let Some(want_mid) = filter_message_id
                        && rec.get("messageId").and_then(Value::as_str) != Some(want_mid)
                    {
                        return false;
                    }
                    if let Some(want_seq) = filter_request_seq
                        && rec.get("requestSeq").and_then(Value::as_i64) != Some(want_seq)
                    {
                        return false;
                    }
                    true
                })
                .collect();

            let has_more = filtered.len() > limit;
            if mode == "tail" && filtered.len() > limit {
                let start = filtered.len() - limit;
                filtered = filtered.split_off(start);
            } else if filtered.len() > limit {
                filtered.truncate(limit);
            }
            let next_cursor = if has_more {
                filtered.first().and_then(|rec| {
                    rec["entryId"]
                        .as_i64()
                        .map(|eid| json!({ "sort": "entryId", "entryId": eid }))
                })
            } else {
                None
            };

            Ok(json!({
                "status": "ok",
                "tapeIncarnationId": incarnation,
                "snapshotMaxEntryId": max_entry_id,
                "records": filtered,
                "nextCursor": next_cursor.unwrap_or(Value::Null),
            }))
        })
    }

    fn handle_list_tape_inspector_evidence(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let limit = input
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 200);
        let filter_mid = input.get("messageId").and_then(Value::as_str);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, message_id, request_seq, logical_round, physical_attempt, provider_id, model_id, created_at, truncated
                     FROM deepchat_message_traces
                     WHERE session_id = ?1
                     ORDER BY created_at DESC, id DESC LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let mut records = Vec::new();
            let rows = stmt
                .query_map(params![sid, limit], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)? != 0,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for (tid, mid, rseq, lround, pattempt, pid, mod_id, cat, trunc) in rows.flatten() {
                if let Some(want) = filter_mid
                    && mid != want
                {
                    continue;
                }
                let mut rec = json!({
                    "recordType": "evidence",
                    "key": format!("trace:{tid}"),
                    "traceId": tid,
                    "messageId": mid,
                    "requestSeq": rseq.max(0),
                    "providerId": if pid.is_empty() { "unknown" } else { &pid },
                    "modelId": if mod_id.is_empty() { "unknown" } else { &mod_id },
                    "createdAt": cat.max(0),
                    "truncated": trunc,
                });
                if let Some(lr) = lround.filter(|&v| v >= 0) {
                    rec["logicalRound"] = json!(lr);
                }
                if let Some(pa) = pattempt.filter(|&v| v >= 0) {
                    rec["physicalAttempt"] = json!(pa);
                }
                records.push(rec);
            }
            Ok(json!({
                "records": records,
                "nextCursor": Value::Null,
                "newerCursor": Value::Null,
            }))
        })
    }

    fn handle_resolve_tape_inspector_evidence_entries(
        &self,
        input: &Value,
    ) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let expected_inc = input
            .get("expectedTapeIncarnationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let identities = input
            .get("identities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (incarnation, _) = tape_incarnation_and_max(conn, sid);
            if !expected_inc.is_empty() && expected_inc != incarnation {
                return Ok(json!({
                    "status": "reset",
                    "tapeIncarnationId": incarnation,
                }));
            }
            let mut resolutions = Vec::new();
            for ident in &identities {
                let mid = ident.get("messageId").and_then(Value::as_str).unwrap_or("");
                let rseq = ident.get("requestSeq").and_then(Value::as_i64).unwrap_or(1);
                let pa = ident
                    .get("physicalAttempt")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let eid: Option<i64> = conn
                    .query_row(
                        "SELECT entry_id FROM deepchat_tape_entries WHERE session_id = ?1 AND source_id = ?2 LIMIT 1",
                        params![sid, mid],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                resolutions.push(json!({
                    "messageId": mid,
                    "requestSeq": rseq,
                    "physicalAttempt": pa,
                    "entryId": eid,
                }));
            }
            Ok(json!({
                "status": "ok",
                "tapeIncarnationId": incarnation,
                "resolutions": resolutions,
            }))
        })
    }

    fn handle_get_tape_inspector_record_detail(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let expected_inc = input
            .get("expectedTapeIncarnationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let entry_id = input.get("entryId").and_then(Value::as_i64).unwrap_or(0);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (incarnation, _) = tape_incarnation_and_max(conn, sid);
            if !expected_inc.is_empty() && expected_inc != incarnation {
                return Ok(json!({
                    "status": "reset",
                    "tapeIncarnationId": incarnation,
                }));
            }
            let row = conn
                .query_row(
                    "SELECT entry_id, kind, name, source_type, source_id, source_seq, provenance_key, payload_json, meta_json, created_at
                     FROM deepchat_tape_entries WHERE session_id = ?1 AND entry_id = ?2",
                    params![sid, entry_id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, String>(7)?,
                            r.get::<_, String>(8)?,
                            r.get::<_, i64>(9)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((eid, kind, name, st, sid_val, sseq, prov_key, payload, meta, created_at)) =
                row
            else {
                return Ok(json!({
                    "status": "not_found",
                    "tapeIncarnationId": incarnation,
                }));
            };
            let mut detail = build_tape_record_detail(
                eid, &kind, name, st, sid_val, sseq, prov_key, &payload, &meta, created_at,
            );
            if let Some(rec) = detail.get("record")
                && is_assistant_message_tape_record(rec)
                && let Some(mid) = rec
                    .get("messageId")
                    .and_then(Value::as_str)
                    .map(String::from)
                && let Some(proj) = load_single_assistant_projection(conn, &mid)
            {
                apply_assistant_projection_to_record_detail(&mut detail, &proj);
            }
            Ok(json!({
                "status": "ok",
                "tapeIncarnationId": incarnation,
                "detail": detail,
            }))
        })
    }

    fn handle_export_tape_inspector_support_trace(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let expected_inc = input
            .get("expectedTapeIncarnationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (incarnation, max_id) = tape_incarnation_and_max(conn, sid);
            if !expected_inc.is_empty() && expected_inc != incarnation {
                return Ok(json!({
                    "status": "reset",
                    "tapeIncarnationId": incarnation,
                    "snapshotMaxEntryId": max_id,
                }));
            }
            let assistant_projections = load_session_assistant_projections(conn, sid);
            let mut stmt = conn
                .prepare(
                    "SELECT entry_id, kind, name, source_type, source_id, source_seq, provenance_key, payload_json, meta_json, created_at
                     FROM deepchat_tape_entries WHERE session_id = ?1 ORDER BY entry_id ASC LIMIT 201",
                )
                .map_err(|e| e.to_string())?;
            let mut facts: Vec<Value> = stmt
                .query_map(params![sid], |r| {
                    let mut detail = build_tape_record_detail(
                        r.get(0)?,
                        &r.get::<_, String>(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        &r.get::<_, String>(7)?,
                        &r.get::<_, String>(8)?,
                        r.get(9)?,
                    );
                    if let Some(rec) = detail.get("record")
                        && is_assistant_message_tape_record(rec)
                        && let Some(mid) = rec
                            .get("messageId")
                            .and_then(Value::as_str)
                            .map(String::from)
                        && let Some(proj) = assistant_projections.get(&mid)
                    {
                        apply_assistant_projection_to_record_detail(&mut detail, proj);
                    }
                    Ok(detail)
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            let facts_truncated = facts.len() > 200;
            facts.truncate(200);
            Ok(json!({
                "status": "ok",
                "trace": {
                    "schemaVersion": 1,
                    "exportedAt": now_ms(),
                    "sessionId": sid,
                    "tapeIncarnationId": incarnation,
                    "snapshotMaxEntryId": max_id,
                    "facts": facts,
                    "evidence": [],
                    "truncated": {
                        "facts": facts_truncated,
                        "evidence": false,
                        "detailData": false,
                    }
                }
            }))
        })
    }

    fn handle_list_message_traces(&self, input: &Value) -> Result<Value, String> {
        let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, message_id, session_id, provider_id, model_id, request_seq,
                            logical_round, physical_attempt, endpoint, headers_json, body_json, truncated, created_at
                     FROM deepchat_message_traces WHERE message_id = ?1 ORDER BY request_seq ASC, created_at ASC",
                )
                .map_err(|e| e.to_string())?;
            let traces: Vec<Value> = stmt
                .query_map(params![mid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "messageId": r.get::<_, String>(1)?,
                        "sessionId": r.get::<_, String>(2)?,
                        "providerId": r.get::<_, String>(3)?,
                        "modelId": r.get::<_, String>(4)?,
                        "requestSeq": r.get::<_, i64>(5)?,
                        "logicalRound": r.get::<_, Option<i64>>(6)?,
                        "physicalAttempt": r.get::<_, Option<i64>>(7)?,
                        "endpoint": r.get::<_, String>(8)?,
                        "headersJson": r.get::<_, String>(9)?,
                        "bodyJson": r.get::<_, String>(10)?,
                        "truncated": r.get::<_, i64>(11)? != 0,
                        "createdAt": r.get::<_, i64>(12)?,
                    }))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(json!({
                "traces": traces,
                "manifests": [],
                "nestedExecutions": {
                    "schemaVersion": 1,
                    "state": "unavailable",
                    "operations": [],
                    "truncated": false,
                }
            }))
        })
    }

    fn handle_get_agents(&self) -> Result<Value, String> {
        let db_agents: Vec<Value> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, agent_type, source, name, enabled, protected, description, icon, avatar_json, config_json
                     FROM agents ORDER BY protected DESC, created_at ASC",
                )
                .map_err(|e| e.to_string())?;
            let agents: Vec<Value> = stmt
                .query_map([], |r| {
                    let id: String = r.get(0)?;
                    let atype_raw: String = r.get(1)?;
                    let atype = if atype_raw == "acp" {
                        "acp"
                    } else {
                        "deepchat"
                    };
                    let src_raw: String = r
                        .get::<_, Option<String>>(2)?
                        .unwrap_or_else(|| "builtin".into());
                    let src = match src_raw.as_str() {
                        "manual" | "registry" => src_raw,
                        _ => "builtin".into(),
                    };
                    let name: String = r.get(3)?;
                    let enabled: bool = r.get::<_, i64>(4)? != 0;
                    let protected: bool = r.get::<_, i64>(5)? != 0;
                    let desc: Option<String> = r.get(6)?;
                    let icon: Option<String> = r.get(7)?;
                    let avatar_raw: Option<String> = r.get(8)?;
                    let cfg_raw: Option<String> = r.get(9)?;
                    let mut obj = json!({
                        "id": id,
                        "name": name,
                        "type": atype,
                        "agentType": atype,
                        "enabled": enabled,
                        "protected": protected,
                        "source": src,
                    });
                    if let Some(d) = desc.filter(|s| !s.is_empty()) {
                        obj["description"] = json!(d);
                    }
                    if let Some(ic) = icon.filter(|s| !s.is_empty()) {
                        obj["icon"] = json!(ic);
                    }
                    if let Some(av) =
                        avatar_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        && av.is_object()
                    {
                        obj["avatar"] = av;
                    }
                    if let Some(cfg) = cfg_raw.and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        && cfg.is_object()
                    {
                        obj["config"] = cfg;
                    }
                    Ok(obj)
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(agents)
        })?;

        // A07: Merge unified ACP agents (global acp.enabled + manual + registry) with SQLite `agents`
        // table, deduplicating by `id`. Disabling an ACP agent hides it from the selectable list
        // while keeping all historical sessions intact.
        let acp_opt = self.acp.read().ok().and_then(|g| g.clone());
        let Some(acp) = acp_opt else {
            return Ok(json!({ "agents": db_agents }));
        };

        let (acp_enabled, configured_acp_agents, known_acp_ids) = acp.list_configured_acp_agents();
        let configured_map: HashMap<String, Value> = configured_acp_agents
            .iter()
            .filter_map(|a| {
                a.get("id")
                    .and_then(Value::as_str)
                    .map(|id| (id.to_string(), a.clone()))
            })
            .collect();

        let mut merged: Vec<Value> =
            Vec::with_capacity(db_agents.len() + configured_acp_agents.len());
        let mut seen_ids: HashSet<String> = HashSet::new();

        for entry in db_agents {
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let is_acp_row = entry.get("type").and_then(Value::as_str) == Some("acp");
            if is_acp_row {
                if !acp_enabled {
                    continue;
                }
                if let Some(live_acp) = configured_map.get(&id) {
                    if seen_ids.insert(id) {
                        merged.push(live_acp.clone());
                    }
                } else if !known_acp_ids.contains(&id)
                    && entry
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                {
                    // Legacy standalone `agents` ACP row not managed in ACP settings
                    if seen_ids.insert(id) {
                        merged.push(entry);
                    }
                }
            } else if seen_ids.insert(id) {
                merged.push(entry);
            }
        }

        if acp_enabled {
            for acp_agent in configured_acp_agents {
                let id = acp_agent
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() && seen_ids.insert(id) {
                    merged.push(acp_agent);
                }
            }
        }

        Ok(json!({ "agents": merged }))
    }

    fn handle_agent_transfer_impact(&self, agent_id: &str) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, title, session_kind, is_draft, project_dir
                     FROM new_sessions WHERE agent_id = ?1 ORDER BY updated_at DESC",
                )
                .map_err(|e| e.to_string())?;
            let rows: Vec<_> = stmt
                .query_map(params![agent_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?
                            .unwrap_or_else(|| "regular".into()),
                        r.get::<_, i64>(3)? != 0,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            let mut regular = 0usize;
            let mut subagent = 0usize;
            let mut empty_drafts = 0usize;
            let mut movable = 0usize;
            let mut blocked = 0usize;
            let mut samples = Vec::new();
            for (id, title, kind, is_draft, pdir) in &rows {
                let norm_kind = if kind == "subagent" {
                    "subagent"
                } else {
                    "regular"
                };
                if norm_kind == "subagent" {
                    subagent += 1;
                } else {
                    regular += 1;
                }
                let status = self.get_session_status(id);
                let block_reason = if status == "generating" {
                    blocked += 1;
                    Some("active")
                } else if *is_draft {
                    empty_drafts += 1;
                    None
                } else {
                    movable += 1;
                    None
                };
                if samples.len() < 10 {
                    let mut sample = json!({
                        "id": id,
                        "title": title,
                        "sessionKind": norm_kind,
                        "isDraft": is_draft,
                        "projectDir": pdir,
                        "status": status,
                    });
                    if let Some(br) = block_reason {
                        sample["blockReason"] = json!(br);
                    }
                    samples.push(sample);
                }
            }
            Ok(json!({
                "impact": {
                    "agentId": agent_id,
                    "totalSessions": rows.len(),
                    "regularSessions": regular,
                    "subagentSessions": subagent,
                    "emptyDrafts": empty_drafts,
                    "movableSessions": movable,
                    "blockedSessions": blocked,
                    "samples": samples,
                }
            }))
        })
    }

    async fn handle_move_agent_sessions(
        &self,
        from_id: &str,
        to_id: &str,
    ) -> Result<Value, String> {
        let mut moved = Vec::new();
        let mut deleted = Vec::new();
        let rows: Vec<(String, bool)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT id, is_draft FROM new_sessions WHERE agent_id = ?1")
                    .map_err(|e| e.to_string())?;
                let list = stmt
                    .query_map(params![from_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(list)
            })?;
        let now = now_ms();
        for (sid, is_draft) in rows {
            if is_draft {
                if self.delete_session_internal_async(&sid).await? {
                    deleted.push(sid);
                }
            } else if self.get_session_status(&sid) != "generating" {
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE new_sessions SET agent_id = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                        params![to_id, now, sid],
                    );
                    Ok(())
                });
                moved.push(sid);
            }
        }
        if !moved.is_empty() {
            self.emit(
                "sessions.updated",
                json!({ "sessionIds": &moved, "reason": "updated" }),
            );
        }
        Ok(json!({
            "movedSessionIds": moved,
            "deletedSessionIds": deleted,
        }))
    }

    async fn handle_delete_agent_sessions_async(&self, agent_id: &str) -> Result<Value, String> {
        let ids: Vec<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare("SELECT id FROM new_sessions WHERE agent_id = ?1")
                .map_err(|e| e.to_string())?;
            let list = stmt
                .query_map(params![agent_id], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(list)
        })?;
        let mut deleted = Vec::new();
        for sid in ids {
            if self
                .delete_session_internal_async(&sid)
                .await
                .unwrap_or(false)
            {
                deleted.push(sid);
            }
        }
        Ok(json!({ "deletedSessionIds": deleted }))
    }

    async fn handle_translate_text(&self, input: &Value) -> Result<Value, String> {
        let text = input.get("text").and_then(Value::as_str).unwrap_or("");
        if text.trim().is_empty() {
            return Ok(json!({ "text": text }));
        }
        let locale = input
            .get("locale")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("en");
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("deepchat");
        let (pid, mid) = self.resolve_default_model_pair(agent_id, "", "");
        if pid.is_empty() || mid.is_empty() {
            return Ok(json!({ "text": text }));
        }
        let llm = self.llm.read().ok().and_then(|g| g.clone());
        let providers = self.providers.read().ok().and_then(|g| g.clone());
        if let (Some(llm), Some(providers)) = (llm, providers) {
            let params = providers.resolve_effective_generation_params(
                &pid,
                &mid,
                &json!({ "temperature": 0.2, "maxTokens": 2048 }),
            );
            let msgs = vec![
                ChatMessageInput::text(
                    "system",
                    format!(
                        "Translate the user's text faithfully into locale `{locale}`. Return only the translated text without commentary."
                    ),
                ),
                ChatMessageInput::text("user", text),
            ];
            if let Ok(res) = llm
                .stream_chat(
                    &pid,
                    &mid,
                    &msgs,
                    &[],
                    &params,
                    CancellationToken::new(),
                    |_| {},
                )
                .await
            {
                let translated = res.text.trim();
                if !translated.is_empty() {
                    return Ok(json!({ "text": translated }));
                }
            }
        }
        Ok(json!({ "text": text }))
    }

    fn handle_usage_dashboard(&self) -> Result<Value, String> {
        let now = now_ms();
        let today = chrono::Local::now().date_naive();
        let start_date = today - chrono::Duration::days((USAGE_CALENDAR_DAYS - 1) as i64);
        let start_date_str = start_date.format("%Y-%m-%d").to_string();

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (in_tok, out_tok, tot_tok, cached_tok, msg_cnt, sess_cnt, started_at): (
                i64,
                i64,
                i64,
                i64,
                i64,
                i64,
                Option<i64>,
            ) = conn
                .query_row(
                    "SELECT COALESCE(SUM(input_tokens), 0),
                            COALESCE(SUM(output_tokens), 0),
                            COALESCE(SUM(total_tokens), 0),
                            COALESCE(SUM(cached_input_tokens), 0),
                            COALESCE(SUM(CASE WHEN usage_category = 'chat' THEN 1 ELSE 0 END), 0),
                            COUNT(DISTINCT CASE WHEN usage_category = 'chat' THEN session_id END),
                            COALESCE(
                                MIN(CASE WHEN usage_category = 'chat' THEN created_at END),
                                MIN(created_at)
                            )
                     FROM deepchat_usage_stats",
                    [],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .unwrap_or((0, 0, 0, 0, 0, 0, None));

            let cache_hit_rate = if in_tok > 0 {
                (cached_tok as f64 / in_tok as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let (most_active_date, most_active_count): (Option<String>, i64) = conn
                .query_row(
                    "SELECT usage_date, COUNT(*) AS cnt
                     FROM deepchat_usage_stats
                     WHERE usage_category = 'chat'
                     GROUP BY usage_date
                     ORDER BY cnt DESC, usage_date ASC
                     LIMIT 1",
                    [],
                    |r| Ok((Some(r.get::<_, String>(0)?), r.get::<_, i64>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or((None, 0));

            let mut daily_stmt = conn
                .prepare(
                    "SELECT usage_date,
                            COUNT(*),
                            COALESCE(SUM(input_tokens), 0),
                            COALESCE(SUM(output_tokens), 0),
                            COALESCE(SUM(total_tokens), 0),
                            COALESCE(SUM(cached_input_tokens), 0)
                     FROM deepchat_usage_stats
                     WHERE usage_category = 'chat' AND usage_date >= ?1
                     GROUP BY usage_date
                     ORDER BY usage_date ASC",
                )
                .map_err(|e| e.to_string())?;
            let daily_buckets: HashMap<String, UsageCalendarBucket> = daily_stmt
                .query_map(params![start_date_str], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        UsageCalendarBucket {
                            message_count: r.get::<_, i64>(1)?.max(0),
                            input_tokens: r.get::<_, i64>(2)?.max(0),
                            output_tokens: r.get::<_, i64>(3)?.max(0),
                            total_tokens: r.get::<_, i64>(4)?.max(0),
                            cached_input_tokens: r.get::<_, i64>(5)?.max(0),
                        },
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            let calendar =
                build_usage_dashboard_calendar(today, &daily_buckets, USAGE_CALENDAR_DAYS);

            let mut prov_stmt = conn
                .prepare(
                    "SELECT u.provider_id, COALESCE(p.name, u.provider_id), COUNT(*),
                            COALESCE(SUM(u.input_tokens), 0), COALESCE(SUM(u.output_tokens), 0),
                            COALESCE(SUM(u.total_tokens), 0), COALESCE(SUM(u.cached_input_tokens), 0)
                     FROM deepchat_usage_stats u
                     LEFT JOIN providers p ON p.id = u.provider_id
                     GROUP BY u.provider_id ORDER BY COALESCE(SUM(u.total_tokens), 0) DESC LIMIT 50",
                )
                .map_err(|e| e.to_string())?;
            let provider_breakdown: Vec<Value> = prov_stmt
                .query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "label": r.get::<_, String>(1)?,
                        "messageCount": r.get::<_, i64>(2)?.max(0),
                        "inputTokens": r.get::<_, i64>(3)?.max(0),
                        "outputTokens": r.get::<_, i64>(4)?.max(0),
                        "totalTokens": r.get::<_, i64>(5)?.max(0),
                        "cachedInputTokens": r.get::<_, i64>(6)?.max(0),
                    }))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            let mut mod_stmt = conn
                .prepare(
                    "SELECT model_id, COUNT(*),
                            COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                            COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cached_input_tokens), 0)
                     FROM deepchat_usage_stats
                     GROUP BY model_id ORDER BY COALESCE(SUM(total_tokens), 0) DESC LIMIT 50",
                )
                .map_err(|e| e.to_string())?;
            let model_breakdown: Vec<Value> = mod_stmt
                .query_map([], |r| {
                    let mid: String = r.get(0)?;
                    Ok(json!({
                        "id": mid,
                        "label": mid,
                        "messageCount": r.get::<_, i64>(1)?.max(0),
                        "inputTokens": r.get::<_, i64>(2)?.max(0),
                        "outputTokens": r.get::<_, i64>(3)?.max(0),
                        "totalTokens": r.get::<_, i64>(4)?.max(0),
                        "cachedInputTokens": r.get::<_, i64>(5)?.max(0),
                    }))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            let mut cat_stmt = conn
                .prepare(
                    "SELECT usage_category, COUNT(*),
                            SUM(CASE WHEN total_tokens IS NOT NULL THEN 1 ELSE 0 END),
                            SUM(CASE WHEN total_tokens IS NULL THEN 1 ELSE 0 END),
                            COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                            COALESCE(SUM(total_tokens), 0)
                     FROM deepchat_usage_stats
                     GROUP BY usage_category",
                )
                .map_err(|e| e.to_string())?;
            let category_breakdown: Vec<Value> = cat_stmt
                .query_map([], |r| {
                    let cat_raw: String = r.get(0)?;
                    let id = if cat_raw == "compaction" {
                        "compaction"
                    } else {
                        "chat"
                    };
                    Ok(json!({
                        "id": id,
                        "eventCount": r.get::<_, i64>(1)?.max(0),
                        "knownUsageCount": r.get::<_, i64>(2)?.max(0),
                        "unknownUsageCount": r.get::<_, i64>(3)?.max(0),
                        "inputTokens": r.get::<_, i64>(4)?.max(0),
                        "outputTokens": r.get::<_, i64>(5)?.max(0),
                        "totalTokens": r.get::<_, i64>(6)?.max(0),
                    }))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            Ok(json!({
                "dashboard": {
                    "recordingStartedAt": started_at,
                    "backfillStatus": {
                        "status": "completed",
                        "startedAt": Value::Null,
                        "finishedAt": Value::Null,
                        "error": Value::Null,
                        "updatedAt": now,
                    },
                    "summary": {
                        "messageCount": msg_cnt.max(0),
                        "sessionCount": sess_cnt.max(0),
                        "inputTokens": in_tok.max(0),
                        "outputTokens": out_tok.max(0),
                        "totalTokens": tot_tok.max(0),
                        "cachedInputTokens": cached_tok.max(0),
                        "cacheHitRate": cache_hit_rate,
                        "mostActiveDay": {
                            "date": most_active_date,
                            "messageCount": most_active_count.max(0),
                        },
                    },
                    "calendar": calendar,
                    "providerBreakdown": provider_breakdown,
                    "modelBreakdown": model_breakdown,
                    "categoryBreakdown": category_breakdown,
                }
            }))
        })
    }

    fn handle_export_session(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let fmt = input
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("markdown");
        let sess = self
            .get_session(sid)?
            .ok_or_else(|| format!("session not found: {sid}"))?;
        let msgs = self.list_messages(sid, -1)?;
        let title = sess["title"].as_str().unwrap_or("DeepChat Session");
        let slug = sanitize_artifact_filename(title);

        let (filename, content) = match fmt {
            "txt" => {
                let mut out = format!("{title}\n{}\n\n", "=".repeat(title.chars().count().min(60)));
                for m in &msgs {
                    let role = if m["role"].as_str() == Some("user") {
                        "USER"
                    } else {
                        "ASSISTANT"
                    };
                    out.push_str(&format!(
                        "[{role}]\n{}\n\n",
                        extract_message_display_text(m)
                    ));
                }
                (format!("{slug}.txt"), out)
            }
            "nowledge-mem" => {
                let thread = json!({
                    "schema": "nowledge-mem-thread-v1",
                    "thread_id": sid,
                    "title": title,
                    "source": "deepchat",
                    "exported_at": now_ms(),
                    "messages": msgs.iter().map(|m| json!({
                        "id": m["id"],
                        "role": m["role"],
                        "content": extract_message_display_text(m),
                        "timestamp": m["createdAt"],
                    })).collect::<Vec<_>>(),
                });
                let body = serde_json::to_string_pretty(&thread).map_err(|e| e.to_string())?;
                (format!("{slug}.nowledge.json"), body)
            }
            _ => export_session(&sess, &msgs, fmt)?,
        };
        Ok(json!({ "filename": filename, "content": content }))
    }

    fn handle_export_to_obsidian(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let choose_vault = input
            .get("chooseVault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut vault_path = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "obsidianVaultPath")
                .and_then(|v| v.as_str().map(String::from))
                .filter(|s| !s.trim().is_empty()))
        })?;

        if choose_vault || vault_path.is_none() {
            let picked = self.ctx.read().ok().and_then(|g| {
                g.as_ref().and_then(|ctx| {
                    ctx.host
                        .show_open_dialog(&json!({
                            "title": "Select Obsidian Vault Folder",
                            "properties": ["openDirectory"],
                        }))
                        .ok()
                })
            });
            if let Some(res) = picked {
                let canceled = res.get("canceled").and_then(Value::as_bool).unwrap_or(true);
                let first = res
                    .get("filePaths")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from);
                if canceled || first.is_none() {
                    return Ok(json!({ "status": "canceled" }));
                }
                vault_path = first.clone();
                if let Some(vp) = &vault_path {
                    let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        set_app_setting(conn, "obsidianVaultPath", &json!(vp), false)
                    });
                }
            } else if vault_path.is_none() {
                return Ok(json!({ "status": "canceled" }));
            }
        }

        let Some(vp) = vault_path else {
            return Ok(json!({ "status": "canceled" }));
        };
        let exported = self.handle_export_session(&json!({
            "sessionId": sid,
            "format": "markdown",
        }))?;
        let filename = exported["filename"]
            .as_str()
            .unwrap_or("session.md")
            .to_string();
        let content = exported["content"].as_str().unwrap_or("");
        let target = Path::new(&vp).join(&filename);
        fs::write(&target, content).map_err(|e| format!("failed exporting to Obsidian: {e}"))?;
        Ok(json!({
            "status": "exported",
            "filename": filename,
            "filePath": target.display().to_string(),
            "vaultPath": vp,
        }))
    }

    // === Orchestration handlers (strict Zod match!) ===
    pub fn compute_orchestration_capability(
        &self,
        session_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Value {
        if let Some(sid) = session_id {
            let row = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT s.session_kind, s.agent_id, COALESCE(a.agent_type, 'deepchat'), a.config_json
                     FROM new_sessions s LEFT JOIN agents a ON a.id = s.agent_id
                     WHERE s.id = ?1",
                    params![sid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();
            let Some((kind, _aid, atype, cfg_raw)) = row else {
                return json!({ "available": false, "reason": "session_unavailable" });
            };
            if kind == "subagent" {
                return json!({ "available": false, "reason": "regular_parent_required" });
            }
            if atype != "deepchat" {
                return json!({ "available": false, "reason": "deepchat_agent_required" });
            }
            if agent_config_disables_subagents(cfg_raw.as_deref()) {
                return json!({ "available": false, "reason": "subagents_disabled" });
            }
            return json!({ "available": true });
        }
        if let Some(aid) = agent_id {
            let row = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT agent_type, config_json FROM agents WHERE id = ?1",
                    params![aid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();
            let Some((t, cfg_raw)) = row else {
                return json!({ "available": false, "reason": "agent_unavailable" });
            };
            if t != "deepchat" {
                return json!({ "available": false, "reason": "deepchat_agent_required" });
            }
            if agent_config_disables_subagents(cfg_raw.as_deref()) {
                return json!({ "available": false, "reason": "subagents_disabled" });
            }
            return json!({ "available": true });
        }
        json!({ "available": false, "reason": "session_unavailable" })
    }

    fn handle_orchestration_get_capability(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str);
        let aid = input.get("agentId").and_then(Value::as_str);
        Ok(json!({
            "capability": self.compute_orchestration_capability(sid, aid)
        }))
    }

    fn handle_orchestration_set_policy(&self, input: &Value) -> Result<Value, String> {
        let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let policy = normalize_orchestration_policy(
            input
                .get("policy")
                .and_then(Value::as_str)
                .unwrap_or("explicit"),
        );
        let capability = self.compute_orchestration_capability(Some(sid), None);
        let available = capability["available"].as_bool().unwrap_or(false);
        let applied = if available {
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let ch = conn
                    .execute(
                        "UPDATE new_sessions SET orchestration_policy = ?1, updated_at = ?2, revision = revision + 1 WHERE id = ?3",
                        params![policy, now_ms(), sid],
                    )
                    .map_err(|e| e.to_string())?;
                Ok(ch > 0)
            })?
        } else {
            false
        };
        if applied {
            self.emit(
                "sessions.updated",
                json!({ "sessionIds": [sid], "reason": "updated" }),
            );
        }
        Ok(json!({
            "applied": applied,
            "policy": policy,
            "capability": capability,
        }))
    }

    fn handle_orchestration_list_delegations(&self, input: &Value) -> Result<Value, String> {
        let psid = input
            .get("parentSessionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let limit = input
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 100);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                            title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision
                     FROM live_delegations
                     WHERE parent_session_id = ?1
                     ORDER BY updated_at DESC LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let delegations: Vec<Value> = stmt
                .query_map(params![psid, limit], map_live_delegation_summary)
                .map_err(|e| e.to_string())?
                .collect::<rusqlite::Result<_>>()
                .map_err(|e| e.to_string())?;
            Ok(json!({ "delegations": delegations }))
        })
    }

    fn handle_orchestration_inspect_delegation(&self, input: &Value) -> Result<Value, String> {
        let psid = input
            .get("parentSessionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let did = input
            .get("delegationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let summary = conn
                .query_row(
                    "SELECT delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                            title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision
                     FROM live_delegations
                     WHERE delegation_id = ?1 AND parent_session_id = ?2",
                    params![did, psid],
                    map_live_delegation_summary,
                )
                .optional()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("Delegation not found: {did}"))?;
            let turns = load_live_delegation_turns(conn, did)?;
            Ok(json!({
                "delegation": {
                    "delegation": summary,
                    "turns": turns,
                }
            }))
        })
    }

    fn handle_orchestration_interrupt_delegation(&self, input: &Value) -> Result<Value, String> {
        let psid = input
            .get("parentSessionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let did = input
            .get("delegationId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let now = now_ms();
        let (summary, turns, request) = self.database(|conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let summary = tx.query_row(
                "UPDATE live_delegations
                 SET status='interrupted', revision=revision+1, updated_at=?1
                 WHERE delegation_id=?2 AND parent_session_id=?3
                   AND status IN ('queued','running','waiting_permission','waiting_question')
                 RETURNING delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                           title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision",
                params![now, did, psid],
                map_live_delegation_summary,
            ).optional().map_err(|e| e.to_string())?.ok_or("Delegation is not active")?;
            let request = tx.query_row(
                "UPDATE live_delegation_turns SET status='interrupted', updated_at=?1, completed_at=?1
                 WHERE delegation_id=?2 AND seq=?3
                   AND status IN ('queued','running','waiting_permission','waiting_question')
                 RETURNING dim_request_id",
                params![now, did, summary["lastTurnSeq"].as_i64()],
                |r| r.get::<_, Option<String>>(0),
            ).map_err(|e| e.to_string())?;
            let turns = load_live_delegation_turns(&tx, did)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok((summary, turns, request))
        })?;
        if let (Some(child), Some(request)) =
            (summary["childSessionId"].as_str(), request.as_deref())
        {
            self.cancel_chat_turn(child, Some(request));
        }
        self.publish_delegation(&summary);
        Ok(json!({
            "delegation": {
                "delegation": summary,
                "turns": turns,
            }
        }))
    }

    // === Media Generation (images / speech / videos) & Audio Transcription ===
    async fn resolve_provider_http_target(
        &self,
        provider_id: &str,
    ) -> Result<(String, String, HashMap<String, String>), String> {
        let providers = self
            .providers
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "Provider catalog is not wired into SessionService".to_string())?;
        let provider = providers
            .get_provider(provider_id)?
            .ok_or_else(|| format!("Provider not found: {provider_id}"))?;
        let secret = providers.resolve_outbound_bearer(&provider).await?;
        let base = provider.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            return Err(format!(
                "Provider `{provider_id}` has no base URL configured"
            ));
        }
        Ok((base, secret, provider.custom_headers))
    }

    async fn handle_images_generate(&self, input: &Value) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
        let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
        let options = input.get("options").filter(|v| v.is_object()).cloned();
        if let Some(modality) = self.modality.read().ok().and_then(|g| g.clone()) {
            let mut params = json!({ "prompt": prompt });
            if let Some(ref opts) = options
                && let Some(obj) = opts.as_object()
                && let Some(map) = params.as_object_mut()
            {
                for (k, v) in obj {
                    map.insert(k.clone(), v.clone());
                }
            }
            if let Some(output) = modality
                .try_run_aimux_job(
                    provider_id,
                    model_id,
                    "image",
                    "generate",
                    params,
                    Vec::new(),
                    CancellationToken::new(),
                )
                .await?
            {
                let req_id = format!("img-{}", uuid::Uuid::new_v4().simple());
                let mut artifacts = Vec::new();
                for (idx, file) in output.files.iter().take(8).enumerate() {
                    if let Ok(bytes) = tokio::fs::read(&file.path).await {
                        let name = if file.name.trim().is_empty() {
                            format!("image_{idx}.png")
                        } else {
                            file.name.clone()
                        };
                        let art =
                            self.spool_artifact(&req_id, "human", &file.media_type, &name, &bytes)?;
                        artifacts.push(art);
                    }
                }
                if !artifacts.is_empty() {
                    let mut out = json!({
                        "providerId": provider_id,
                        "modelId": model_id,
                        "artifacts": artifacts,
                        "durationMs": started.elapsed().as_millis() as u64,
                    });
                    if let Some(opts) = options {
                        out["requestedOptions"] = opts;
                    }
                    return Ok(out);
                }
            }
        }
        let (base, secret, headers) = self.resolve_provider_http_target(provider_id).await?;

        let mut body = json!({
            "model": model_id,
            "prompt": prompt,
            "n": 1,
            "response_format": "b64_json",
        });
        let mut ext = "png";
        let mut mime = "image/png";
        if let Some(ref opts) = options {
            if let Some(sz) = opts.get("size").and_then(Value::as_str) {
                body["size"] = json!(sz);
            }
            if let Some(q) = opts.get("quality").and_then(Value::as_str) {
                body["quality"] = json!(q);
            }
            if let Some(fmt) = opts.get("outputFormat").and_then(Value::as_str) {
                body["output_format"] = json!(fmt);
                match fmt {
                    "jpeg" | "jpg" => {
                        ext = "jpg";
                        mime = "image/jpeg";
                    }
                    "webp" => {
                        ext = "webp";
                        mime = "image/webp";
                    }
                    _ => {}
                }
            }
            if let Some(bg) = opts.get("background").and_then(Value::as_str) {
                body["background"] = json!(bg);
            }
            if let Some(m) = opts.get("moderation").and_then(Value::as_str) {
                body["moderation"] = json!(m);
            }
        }

        let client = self.http_client(120)?;
        let url = format!("{base}/images/generations");
        let mut req = client.post(&url).json(&body);
        if !secret.is_empty() {
            req = req.bearer_auth(&secret);
        }
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("images.generate request failed: {e}"))?;
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!(
                "images.generate HTTP {st}: {}",
                txt.chars().take(400).collect::<String>()
            ));
        }
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        let req_id = format!("img-{}", uuid::Uuid::new_v4().simple());
        let mut artifacts = Vec::new();
        if let Some(items) = val.get("data").and_then(Value::as_array) {
            for (idx, item) in items.iter().take(8).enumerate() {
                let bytes = if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
                    BASE64
                        .decode(b64.trim())
                        .map_err(|e| format!("invalid image base64: {e}"))?
                } else if let Some(img_url) = item.get("url").and_then(Value::as_str) {
                    client
                        .get(img_url)
                        .send()
                        .await
                        .map_err(|e| format!("failed downloading generated image: {e}"))?
                        .bytes()
                        .await
                        .map_err(|e| e.to_string())?
                        .to_vec()
                } else {
                    continue;
                };
                let art = self.spool_artifact(
                    &req_id,
                    "human",
                    mime,
                    &format!("image_{idx}.{ext}"),
                    &bytes,
                )?;
                artifacts.push(art);
            }
        }
        if artifacts.is_empty() {
            return Err("Provider returned no image data".into());
        }
        let mut out = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "artifacts": artifacts,
            "durationMs": started.elapsed().as_millis() as u64,
        });
        if let Some(opts) = options {
            out["requestedOptions"] = opts;
        }
        Ok(out)
    }

    async fn handle_speech_generate(&self, input: &Value) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
        let text = input.get("text").and_then(Value::as_str).unwrap_or("");
        let options = input.get("options").filter(|v| v.is_object()).cloned();
        if let Some(modality) = self.modality.read().ok().and_then(|g| g.clone()) {
            let mut params = json!({ "text": text });
            if let Some(ref opts) = options
                && let Some(obj) = opts.as_object()
                && let Some(map) = params.as_object_mut()
            {
                for (k, v) in obj {
                    map.insert(k.clone(), v.clone());
                }
            }
            if let Some(output) = modality
                .try_run_aimux_job(
                    provider_id,
                    model_id,
                    "speech",
                    "synthesize",
                    params,
                    Vec::new(),
                    CancellationToken::new(),
                )
                .await?
            {
                let req_id = format!("tts-{}", uuid::Uuid::new_v4().simple());
                let mut artifacts = Vec::new();
                for (idx, file) in output.files.iter().take(4).enumerate() {
                    if let Ok(bytes) = tokio::fs::read(&file.path).await {
                        let name = if file.name.trim().is_empty() {
                            format!("speech_{idx}.mp3")
                        } else {
                            file.name.clone()
                        };
                        let art =
                            self.spool_artifact(&req_id, "human", &file.media_type, &name, &bytes)?;
                        artifacts.push(art);
                    }
                }
                if !artifacts.is_empty() {
                    let mut out = json!({
                        "providerId": provider_id,
                        "modelId": model_id,
                        "artifacts": artifacts,
                        "durationMs": started.elapsed().as_millis() as u64,
                    });
                    if let Some(opts) = options {
                        out["requestedOptions"] = opts;
                    }
                    return Ok(out);
                }
            }
        }
        let (base, secret, headers) = self.resolve_provider_http_target(provider_id).await?;

        let voice = options
            .as_ref()
            .and_then(|o| o.get("voice").and_then(Value::as_str))
            .unwrap_or("alloy");
        let fmt = options
            .as_ref()
            .and_then(|o| o.get("responseFormat").and_then(Value::as_str))
            .unwrap_or("mp3");
        let mut body = json!({
            "model": model_id,
            "input": text,
            "voice": voice,
            "response_format": fmt,
        });
        if let Some(sp) = options
            .as_ref()
            .and_then(|o| o.get("speed").and_then(Value::as_f64))
        {
            body["speed"] = json!(sp);
        }
        if let Some(inst) = options
            .as_ref()
            .and_then(|o| o.get("instructions").and_then(Value::as_str))
        {
            body["instructions"] = json!(inst);
        }

        let client = self.http_client(120)?;
        let url = format!("{base}/audio/speech");
        let mut req = client.post(&url).json(&body);
        if !secret.is_empty() {
            req = req.bearer_auth(&secret);
        }
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("speech.generate request failed: {e}"))?;
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!(
                "speech.generate HTTP {st}: {}",
                txt.chars().take(400).collect::<String>()
            ));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        let mime = match fmt {
            "wav" => "audio/wav",
            "opus" => "audio/opus",
            "aac" => "audio/aac",
            "flac" => "audio/flac",
            "pcm" => "audio/pcm",
            _ => "audio/mpeg",
        };
        let req_id = format!("tts-{}", uuid::Uuid::new_v4().simple());
        let art = self.spool_artifact(&req_id, "human", mime, &format!("speech.{fmt}"), &bytes)?;
        let mut out = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "artifacts": [art],
            "durationMs": started.elapsed().as_millis() as u64,
        });
        if let Some(opts) = options {
            out["requestedOptions"] = opts;
        }
        Ok(out)
    }

    async fn handle_videos_generate(&self, input: &Value) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
        let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
        let options = input.get("options").filter(|v| v.is_object()).cloned();
        if let Some(modality) = self.modality.read().ok().and_then(|g| g.clone()) {
            let mut params = json!({ "prompt": prompt });
            if let Some(ref opts) = options
                && let Some(obj) = opts.as_object()
                && let Some(map) = params.as_object_mut()
            {
                for (k, v) in obj {
                    map.insert(k.clone(), v.clone());
                }
            }
            if let Some(output) = modality
                .try_run_aimux_job(
                    provider_id,
                    model_id,
                    "video",
                    "generate",
                    params,
                    Vec::new(),
                    CancellationToken::new(),
                )
                .await?
            {
                let req_id = format!("vid-{}", uuid::Uuid::new_v4().simple());
                let mut artifacts = Vec::new();
                for (idx, file) in output.files.iter().take(4).enumerate() {
                    if let Ok(bytes) = tokio::fs::read(&file.path).await {
                        let name = if file.name.trim().is_empty() {
                            format!("video_{idx}.mp4")
                        } else {
                            file.name.clone()
                        };
                        let art =
                            self.spool_artifact(&req_id, "human", &file.media_type, &name, &bytes)?;
                        artifacts.push(art);
                    }
                }
                if !artifacts.is_empty() {
                    let mut out = json!({
                        "providerId": provider_id,
                        "modelId": model_id,
                        "artifacts": artifacts,
                        "durationMs": started.elapsed().as_millis() as u64,
                    });
                    if let Some(opts) = options {
                        out["requestedOptions"] = opts;
                    }
                    return Ok(out);
                }
            }
        }
        let (base, secret, headers) = self.resolve_provider_http_target(provider_id).await?;

        let mut body = json!({
            "model": model_id,
            "prompt": prompt,
        });
        if let Some(ref opts) = options
            && let Some(obj) = opts.as_object()
        {
            for (k, v) in obj {
                body[k] = v.clone();
            }
        }
        let client = self.http_client(300)?;
        let url = format!("{base}/videos/generations");
        let mut req = client.post(&url).json(&body);
        if !secret.is_empty() {
            req = req.bearer_auth(&secret);
        }
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("videos.generate request failed: {e}"))?;
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!(
                "videos.generate HTTP {st}: {}",
                txt.chars().take(400).collect::<String>()
            ));
        }
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        let req_id = format!("vid-{}", uuid::Uuid::new_v4().simple());
        let mut artifacts = Vec::new();
        let data_arr = val
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![val.clone()]);
        for (idx, item) in data_arr.iter().take(4).enumerate() {
            let bytes = if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
                BASE64
                    .decode(b64.trim())
                    .map_err(|e| format!("invalid video base64: {e}"))?
            } else if let Some(vurl) = item.get("url").and_then(Value::as_str) {
                client
                    .get(vurl)
                    .send()
                    .await
                    .map_err(|e| format!("failed downloading video: {e}"))?
                    .bytes()
                    .await
                    .map_err(|e| e.to_string())?
                    .to_vec()
            } else {
                continue;
            };
            let art = self.spool_artifact(
                &req_id,
                "human",
                "video/mp4",
                &format!("video_{idx}.mp4"),
                &bytes,
            )?;
            artifacts.push(art);
        }
        if artifacts.is_empty() {
            return Err("Provider returned no video artifact data".into());
        }
        let mut out = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "artifacts": artifacts,
            "durationMs": started.elapsed().as_millis() as u64,
        });
        if let Some(opts) = options {
            out["requestedOptions"] = opts;
        }
        Ok(out)
    }

    async fn transcribe_audio_bytes(
        &self,
        provider_id: &str,
        model_id: &str,
        mime_type: &str,
        filename: &str,
        bytes: &[u8],
    ) -> Result<Value, String> {
        let started = std::time::Instant::now();
        if bytes.is_empty() {
            return Err("audio payload cannot be empty".into());
        }
        if bytes.len() > AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES {
            return Err("audio payload exceeds 25 MB limit".into());
        }
        if mime_type.len() > 255
            || !mime_type.to_ascii_lowercase().starts_with("audio/")
            || mime_type.chars().any(char::is_control)
        {
            return Err("Invalid audio MIME type".into());
        }
        if let Some(modality) = self.modality.read().ok().and_then(|g| g.clone()) {
            let tmp_dir = self
                .artifacts_dir()
                .join("dim-modality-jobs")
                .join(format!("stt_{}", uuid::Uuid::new_v4().simple()));
            let _ = tokio::fs::create_dir_all(&tmp_dir).await;
            let safe_name = Path::new(filename)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("audio.wav");
            let audio_path = tmp_dir.join(safe_name);
            if tokio::fs::write(&audio_path, bytes).await.is_ok() {
                let job_file = dim_modality::JobFile {
                    name: safe_name.to_owned(),
                    media_type: mime_type.to_ascii_lowercase(),
                    path: audio_path,
                };
                let aimux_res = modality
                    .try_run_aimux_job(
                        provider_id,
                        model_id,
                        "speech",
                        "transcribe",
                        json!({}),
                        vec![job_file],
                        CancellationToken::new(),
                    )
                    .await;
                let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
                let aimux_output = match aimux_res {
                    Ok(v) => v,
                    Err(e) if e.contains("missing field `text`") || e.contains("missing text") => {
                        return Err(format!("Transcription response missing text field: {e}"));
                    }
                    Err(e) => return Err(e),
                };
                if let Some(output) = aimux_output {
                    let Some(extracted) = output
                        .data
                        .as_ref()
                        .and_then(|d| d.get("text").and_then(Value::as_str).or_else(|| d.as_str()))
                    else {
                        return Err("Transcription response missing text field".into());
                    };
                    let extracted = extracted.to_owned();
                    let truncated = extracted.chars().count() > AUDIO_TRANSCRIPTION_MAX_TEXT_CHARS;
                    let final_text: String = if truncated {
                        extracted
                            .chars()
                            .take(AUDIO_TRANSCRIPTION_MAX_TEXT_CHARS)
                            .collect()
                    } else {
                        extracted
                    };
                    return Ok(json!({
                        "providerId": provider_id,
                        "modelId": model_id,
                        "text": final_text,
                        "truncated": truncated,
                        "inputBytes": bytes.len(),
                        "mimeType": mime_type.to_ascii_lowercase(),
                        "durationMs": started.elapsed().as_millis() as u64,
                    }));
                }
            }
        }
        let (base, secret, headers) = self.resolve_provider_http_target(provider_id).await?;
        let boundary = format!("----DeepChatBoundary{}", uuid::Uuid::new_v4().simple());
        let body = build_multipart_audio_body(&boundary, model_id, filename, mime_type, bytes);
        let client = self.http_client(180)?;
        let url = format!("{base}/audio/transcriptions");
        let mut req = client
            .post(&url)
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        if !secret.is_empty() {
            req = req.bearer_auth(&secret);
        }
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("audio transcription request failed: {e}"))?;
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            let txt = resp.text().await.unwrap_or_default();
            return Err(format!(
                "audio transcription HTTP {st}: {}",
                txt.chars().take(400).collect::<String>()
            ));
        }
        let raw_text = resp
            .text()
            .await
            .map_err(|e| format!("audio transcription response failed: {e}"))?;
        let extracted = match serde_json::from_str::<Value>(&raw_text) {
            Ok(Value::Object(obj)) => obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("audio transcription response missing text")?
                .to_owned(),
            Ok(Value::String(text)) => text,
            _ if raw_text.trim_start().starts_with(['{', '[']) => {
                return Err("invalid audio transcription response".into());
            }
            _ => raw_text,
        };
        let truncated = extracted.chars().count() > AUDIO_TRANSCRIPTION_MAX_TEXT_CHARS;
        let final_text: String = if truncated {
            extracted
                .chars()
                .take(AUDIO_TRANSCRIPTION_MAX_TEXT_CHARS)
                .collect()
        } else {
            extracted
        };
        Ok(json!({
            "providerId": provider_id,
            "modelId": model_id,
            "text": final_text,
            "truncated": truncated,
            "inputBytes": bytes.len(),
            "mimeType": mime_type.to_ascii_lowercase(),
            "durationMs": started.elapsed().as_millis() as u64,
        }))
    }

    async fn handle_audio_transcribe_upload(&self, input: &Value) -> Result<Value, String> {
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
        let mime_type = input
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("audio/wav");
        let filename = input
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("audio.wav");
        let b64 = input
            .get("audioBase64")
            .or_else(|| input.get("dataBase64"))
            .or_else(|| input.get("contentBase64"))
            .and_then(Value::as_str)
            .ok_or_else(|| "audio.transcribeUpload requires uploaded audio bytes".to_string())?;
        let stripped = b64.split_once(',').map(|(_, b)| b).unwrap_or(b64).trim();
        let bytes = BASE64
            .decode(stripped)
            .map_err(|e| format!("invalid audio base64: {e}"))?;
        self.transcribe_audio_bytes(provider_id, model_id, mime_type, filename, &bytes)
            .await
    }

    async fn handle_audio_transcribe_artifact(&self, input: &Value) -> Result<Value, String> {
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
        let artifact_id = input
            .get("artifactId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (meta, bytes) = self.read_artifact_bytes(artifact_id)?;
        let mime_type = meta
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("audio/wav");
        let filename = meta
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("audio.wav");
        self.transcribe_audio_bytes(provider_id, model_id, mime_type, filename, &bytes)
            .await
    }

    // === T01: Unified effective toolMode resolution (session override -> model config -> fallback) ===
    pub fn resolve_effective_tool_mode(&self, session_id: &str) -> (&'static str, &'static str) {
        let row = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let sess_row: Option<(Option<String>, String, String)> = conn
                .query_row(
                    "SELECT s.tool_mode_override, COALESCE(d.provider_id, ''), COALESCE(d.model_id, '')
                     FROM new_sessions s
                     LEFT JOIN deepchat_sessions d ON d.id = s.id
                     WHERE s.id = ?1",
                    params![session_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((raw_override, pid, mid)) = sess_row else {
                return Ok(None);
            };
            if let Some(m) = normalize_tool_mode_override(raw_override.as_deref()) {
                return Ok(Some((m, "session")));
            }
            // Check model config default in `model_configs` then `provider_models`
            if !pid.is_empty() && !mid.is_empty() {
                let mc_raw: Option<String> = conn
                    .query_row(
                        "SELECT config_json FROM model_configs WHERE provider_id = ?1 AND model_id = ?2 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                        params![pid, mid],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(m) = mc_raw
                    .as_deref()
                    .and_then(extract_default_tool_mode_from_json_str)
                {
                    return Ok(Some((m, "model-catalog")));
                }
                let pm_raw: Option<String> = conn
                    .query_row(
                        "SELECT model_json FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 LIMIT 1",
                        params![pid, mid],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(m) = pm_raw
                    .as_deref()
                    .and_then(extract_default_tool_mode_from_json_str)
                {
                    return Ok(Some((m, "model-catalog")));
                }
            }
            Ok(Some(("__check_provider__", "")))
        })
        .ok()
        .flatten();

        match row {
            Some(("__check_provider__", _)) => {
                if let (Ok(Some(sess)), Some(providers)) = (
                    self.get_session(session_id),
                    self.providers.read().ok().and_then(|g| g.clone()),
                ) {
                    let pid = sess["providerId"].as_str().unwrap_or("");
                    let mid = sess["modelId"].as_str().unwrap_or("");
                    if !pid.is_empty() && !mid.is_empty() {
                        let caps_json = providers.build_full_model_capabilities_json(pid, mid);
                        if let Some(m) = normalize_tool_mode_override(
                            caps_json
                                .get("defaultToolMode")
                                .or_else(|| caps_json.get("default_tool_mode"))
                                .and_then(Value::as_str),
                        ) {
                            return (m, "model-catalog");
                        }
                    }
                }
                ("agent", "fallback")
            }
            Some((mode, source)) => (mode, source),
            None => ("agent", "fallback"),
        }
    }

    // === D01: Idempotent, lightweight, redacted tool_call & tool_result tape recording ===
    #[allow(clippy::too_many_arguments)]
    pub fn record_tool_tape_entry(
        &self,
        session_id: &str,
        kind: &str,
        run_id: &str,
        message_id: &str,
        tool_call_id: &str,
        tool_name: &str,
        status: &str,
        duration_ms: Option<i64>,
        error_summary: Option<&str>,
        summary: Option<&str>,
    ) -> Result<i64, String> {
        let norm_kind = if kind == "tool_result" {
            "tool_result"
        } else {
            "tool_call"
        };
        let norm_status = match status {
            "dispatched" | "success" | "error" | "denied" | "cancelled" | "interrupted"
            | "unconfirmed" => status,
            _ => {
                if norm_kind == "tool_call" {
                    "dispatched"
                } else {
                    "success"
                }
            }
        };
        let is_error = matches!(norm_status, "error" | "denied" | "interrupted");
        let prov_key = format!("tool:{session_id}:{run_id}:{tool_call_id}:{norm_kind}");
        let entry_name = format!("{norm_kind}.{tool_name}");
        let now = now_ms();

        let mut payload = Map::new();
        payload.insert("toolName".into(), json!(tool_name));
        payload.insert("toolCallId".into(), json!(tool_call_id));
        payload.insert("runId".into(), json!(run_id));
        if !message_id.is_empty() {
            payload.insert("messageId".into(), json!(message_id));
        }
        payload.insert("status".into(), json!(norm_status));
        payload.insert("isError".into(), json!(is_error));
        if let Some(dur) = duration_ms {
            payload.insert("durationMs".into(), json!(dur.max(0)));
        }
        if let Some(err) = error_summary.map(str::trim).filter(|s| !s.is_empty()) {
            payload.insert("errorSummary".into(), json!(redact_tape_text(err, 240)));
        }
        if let Some(sum) = summary.map(str::trim).filter(|s| !s.is_empty()) {
            payload.insert("summary".into(), json!(redact_tape_text(sum, 240)));
        }
        let meta = json!({
            "runId": run_id,
            "messageId": message_id,
            "toolCallId": tool_call_id,
            "toolName": tool_name,
        });

        let (entry_id, inserted) = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT entry_id FROM deepchat_tape_entries WHERE session_id = ?1 AND provenance_key = ?2 LIMIT 1",
                    params![session_id, prov_key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(eid) = existing {
                return Ok((eid, false));
            }
            let next_tape_id: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(entry_id), 0) + 1 FROM deepchat_tape_entries WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO deepchat_tape_entries
                 (session_id, entry_id, kind, name, source_type, source_id, provenance_key, payload_json, meta_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    session_id,
                    next_tape_id,
                    norm_kind,
                    entry_name,
                    norm_kind,
                    tool_call_id,
                    prov_key,
                    Value::Object(payload).to_string(),
                    meta.to_string(),
                    now,
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok((next_tape_id, true))
        })?;
        if inserted {
            self.notify_tape_head_if_subscribed(session_id);
        }
        Ok(entry_id)
    }

    // === T04: Sandboxed HTML Render Panel & Section Persistence ===
    pub fn save_html_render_panel(
        &self,
        session_id: &str,
        requested_panel_id: Option<&str>,
        title: &str,
        html: &str,
        height: Option<i64>,
    ) -> Result<Value, String> {
        if session_id.trim().is_empty() {
            return Err("html_render requires an active session".into());
        }
        let clean_title = title.trim();
        if clean_title.is_empty() || clean_title.chars().count() > 200 {
            return Err("html_render title must be 1 to 200 characters".into());
        }
        validate_renderable_html(html, false)?;
        let clamped_height = match height {
            Some(h) if !(80..=4000).contains(&h) => {
                return Err("html_render height must be between 80 and 4000 pixels".into());
            }
            other => other,
        };
        let panel_id =
            if let Some(pid) = requested_panel_id.map(str::trim).filter(|s| !s.is_empty()) {
                if !is_valid_html_render_id(pid) {
                    return Err("html_render panelId must match ^[A-Za-z0-9_-]{1,64}$".into());
                }
                pid.to_string()
            } else {
                format!("pnl_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
            };

        let now = now_ms();
        let replaced = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_html_render_panels_table(conn)?;
            let existing: Option<(String, Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT session_id, message_id, block_id FROM deepchat_html_render_panels WHERE panel_id = ?1",
                    params![panel_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some((owner_sid, prev_mid, prev_bid)) = existing {
                if owner_sid != session_id {
                    return Err(format!(
                        "Access denied: panel `{panel_id}` belongs to another session"
                    ));
                }
                conn.execute(
                    "UPDATE deepchat_html_render_panels
                     SET title = ?1, html = ?2, height = ?3, sections_json = '[]', updated_at = ?4
                     WHERE panel_id = ?5 AND session_id = ?6",
                    params![clean_title, html, clamped_height, now, panel_id, session_id],
                )
                .map_err(|e| e.to_string())?;
                if let (Some(mid), Some(bid)) = (prev_mid.as_deref(), prev_bid.as_deref()) {
                    let _ = update_message_html_render_block(
                        conn,
                        session_id,
                        mid,
                        bid,
                        clean_title,
                        Some(html),
                        clamped_height,
                        &[],
                        now,
                    );
                }
                Ok(true)
            } else {
                conn.execute(
                    "INSERT INTO deepchat_html_render_panels
                     (panel_id, session_id, message_id, block_id, title, html, height, sections_json, created_at, updated_at)
                     VALUES (?1, ?2, NULL, NULL, ?3, ?4, ?5, '[]', ?6, ?6)",
                    params![panel_id, session_id, clean_title, html, clamped_height, now],
                )
                .map_err(|e| e.to_string())?;
                Ok(false)
            }
        })?;

        let mut descriptor = json!({
            "schemaVersion": 1,
            "title": clean_title,
            "panelId": panel_id,
        });
        if let Some(h) = clamped_height {
            descriptor["height"] = json!(h);
        }
        Ok(json!({
            "ok": true,
            "panelId": panel_id,
            "replaced": replaced,
            "title": clean_title,
            "htmlRender": descriptor,
            "summary": format!("html_render succeeded. panelId: {panel_id}"),
        }))
    }

    pub fn upsert_html_render_section(
        &self,
        session_id: &str,
        panel_id: &str,
        section_id: &str,
        html: &str,
    ) -> Result<Value, String> {
        if session_id.trim().is_empty() {
            return Err("html_render_section requires an active session".into());
        }
        let pid = panel_id.trim();
        let sid = section_id.trim();
        if !is_valid_html_render_id(pid) {
            return Err("html_render_section panelId is invalid".into());
        }
        if !is_valid_html_render_id(sid) {
            return Err("html_render_section sectionId must match ^[A-Za-z0-9_-]{1,64}$".into());
        }
        validate_renderable_html(html, true)?;

        let now = now_ms();
        let (sections, replaced) = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_html_render_panels_table(conn)?;
            type HtmlPanelRow = (
                String,
                Option<String>,
                Option<String>,
                String,
                String,
                Option<i64>,
                String,
            );
            let row: Option<HtmlPanelRow> = conn
                .query_row(
                    "SELECT session_id, message_id, block_id, title, html, height, sections_json
                     FROM deepchat_html_render_panels WHERE panel_id = ?1",
                    params![pid],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((owner_sid, msg_id, blk_id, title, shell_html, height, sections_raw)) = row
            else {
                return Err(format!(
                    "No panel `{pid}` in this session. Create one with html_render and use its panelId."
                ));
            };
            if owner_sid != session_id {
                return Err(format!(
                    "Access denied: panel `{pid}` belongs to another session"
                ));
            }
            let mut sections: Vec<Value> = serde_json::from_str(&sections_raw).unwrap_or_default();
            let mut replaced = false;
            for item in &mut sections {
                if item.get("id").and_then(Value::as_str) == Some(sid) {
                    *item = json!({ "id": sid, "html": html });
                    replaced = true;
                    break;
                }
            }
            if !replaced {
                sections.push(json!({ "id": sid, "html": html }));
            }
            let total_bytes: usize = shell_html.len()
                + sections
                    .iter()
                    .filter_map(|s| s.get("html").and_then(Value::as_str))
                    .map(str::len)
                    .sum::<usize>();
            if total_bytes > 2 * 1024 * 1024 {
                return Err(
                    "The panel would exceed 2 MB. Start a new panel with html_render.".into(),
                );
            }
            let encoded = serde_json::to_string(&sections).unwrap_or_else(|_| "[]".into());
            conn.execute(
                "UPDATE deepchat_html_render_panels SET sections_json = ?1, updated_at = ?2 WHERE panel_id = ?3",
                params![encoded, now, pid],
            )
            .map_err(|e| e.to_string())?;
            if let (Some(mid), Some(bid)) = (msg_id.as_deref(), blk_id.as_deref()) {
                let _ = update_message_html_render_block(
                    conn, session_id, mid, bid, &title, None, height, &sections, now,
                );
            }
            Ok((sections, replaced))
        })?;

        Ok(json!({
            "ok": true,
            "panelId": pid,
            "sectionId": sid,
            "replaced": replaced,
            "sectionCount": sections.len(),
            "sections": sections,
            "summary": format!("html_render_section succeeded. panelId: {pid}; sectionId: {sid}"),
        }))
    }

    pub fn bind_html_render_panel_block(
        &self,
        session_id: &str,
        panel_id: &str,
        message_id: &str,
        block_id: &str,
    ) {
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_html_render_panels_table(conn)?;
            let _ = conn.execute(
                "UPDATE deepchat_html_render_panels
                 SET message_id = ?1, block_id = ?2, updated_at = ?3
                 WHERE panel_id = ?4 AND session_id = ?5",
                params![message_id, block_id, now_ms(), panel_id, session_id],
            );
            Ok(())
        });
    }

    pub fn get_html_render_panel(
        &self,
        session_id: &str,
        panel_id: &str,
    ) -> Result<Option<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_html_render_panels_table(conn)?;
            let row = conn
                .query_row(
                    "SELECT panel_id, session_id, message_id, block_id, title, html, height, sections_json, created_at, updated_at
                     FROM deepchat_html_render_panels WHERE panel_id = ?1 AND session_id = ?2",
                    params![panel_id, session_id],
                    |r| {
                        let sections: Value = serde_json::from_str(&r.get::<_, String>(7)?)
                            .unwrap_or_else(|_| json!([]));
                        Ok(json!({
                            "panelId": r.get::<_, String>(0)?,
                            "sessionId": r.get::<_, String>(1)?,
                            "messageId": r.get::<_, Option<String>>(2)?,
                            "blockId": r.get::<_, Option<String>>(3)?,
                            "title": r.get::<_, String>(4)?,
                            "html": r.get::<_, String>(5)?,
                            "height": r.get::<_, Option<i64>>(6)?,
                            "sections": sections,
                            "createdAt": r.get::<_, i64>(8)?,
                            "updatedAt": r.get::<_, i64>(9)?,
                        }))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(row)
        })
    }

    // === T11: Draft tool mode & orchestration capability resolution (parity with active sessions) ===
    pub fn resolve_draft_tool_mode(
        &self,
        explicit_tool_mode: Option<&str>,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> (&'static str, &'static str) {
        if let Some(m) = normalize_tool_mode_override(explicit_tool_mode) {
            return (m, "draft");
        }
        let pid = provider_id.map(str::trim).unwrap_or("");
        let mid = model_id.map(str::trim).unwrap_or("");
        if !pid.is_empty() && !mid.is_empty() {
            let db_mode = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mc_raw: Option<String> = conn
                    .query_row(
                        "SELECT config_json FROM model_configs WHERE provider_id = ?1 AND model_id = ?2 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                        params![pid, mid],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(m) = mc_raw
                    .as_deref()
                    .and_then(extract_default_tool_mode_from_json_str)
                {
                    return Ok(Some(m));
                }
                let pm_raw: Option<String> = conn
                    .query_row(
                        "SELECT model_json FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 LIMIT 1",
                        params![pid, mid],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                Ok(pm_raw
                    .as_deref()
                    .and_then(extract_default_tool_mode_from_json_str))
            })
            .ok()
            .flatten();
            if let Some(m) = db_mode {
                return (m, "model-catalog");
            }
            if let Some(providers) = self.providers.read().ok().and_then(|g| g.clone()) {
                let caps_json = providers.build_full_model_capabilities_json(pid, mid);
                if let Some(m) = normalize_tool_mode_override(
                    caps_json
                        .get("defaultToolMode")
                        .or_else(|| caps_json.get("default_tool_mode"))
                        .and_then(Value::as_str),
                ) {
                    return (m, "model-catalog");
                }
            }
        }
        ("agent", "fallback")
    }

    pub fn is_orchestration_allowed_for_draft(
        &self,
        agent_id: Option<&str>,
        effective_tool_mode: &str,
        chat_mode: Option<&str>,
    ) -> Result<(), String> {
        if chat_mode == Some("acp agent") {
            return Err("Orchestration is forbidden for ACP agent sessions".into());
        }
        let aid = agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("deepchat");
        let cap = self.compute_orchestration_capability(None, Some(aid));
        if !cap["available"].as_bool().unwrap_or(false) {
            let reason = cap["reason"].as_str().unwrap_or("agent_unavailable");
            if !(reason == "agent_unavailable" && aid == "deepchat") {
                return Err(format!(
                    "Orchestration is forbidden for this agent ({reason})"
                ));
            }
        }
        if effective_tool_mode == "minimal" {
            return Err("Orchestration tools are not available in minimal mode".into());
        }
        if effective_tool_mode == "code" {
            return Ok(());
        }
        Err("Orchestration tools require Code mode or enabled subagent orchestration".into())
    }

    pub fn resolve_image_generation_target_for_draft(
        &self,
        agent_id: Option<&str>,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> Option<(String, String)> {
        let providers = self.providers.read().ok().and_then(|g| g.clone());
        let provider_ready = |pid: &str| -> bool {
            if pid.is_empty() {
                return false;
            }
            if let Some(ref p) = providers {
                if let Ok(Some(rec)) = p.get_provider(pid) {
                    return rec.enable && !rec.base_url.trim().is_empty();
                }
                return false;
            }
            true
        };
        let aid = agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("deepchat");
        let agent_cfg: Option<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT config_json FROM agents WHERE id = ?1",
                params![aid],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| o.flatten())
            .map_err(|e| e.to_string())
        })
        .ok()
        .flatten();
        if let Some((cfg_pid, cfg_mid)) = agent_cfg
            .as_deref()
            .and_then(extract_image_model_pair_from_json_str)
            && provider_ready(&cfg_pid)
        {
            return Some((cfg_pid, cfg_mid));
        }
        let pid = provider_id.map(str::trim).unwrap_or("");
        let mid = model_id.map(str::trim).unwrap_or("");
        if !pid.is_empty() && !mid.is_empty() && provider_ready(pid) {
            if let Some(ref p) = providers {
                let caps = p.resolve_model_capabilities(pid, mid);
                let full = p.build_full_model_capabilities_json(pid, mid);
                if caps.model_type == "imageGeneration"
                    || full
                        .pointer("/mediaSettings/image")
                        .and_then(Value::as_bool)
                        == Some(true)
                {
                    return Some((pid.to_string(), mid.to_string()));
                }
            } else if looks_like_image_model_id(mid) {
                return Some((pid.to_string(), mid.to_string()));
            }
        }
        self.resolve_image_generation_target(None)
    }

    pub fn resolve_video_generation_target_for_draft(
        &self,
        agent_id: Option<&str>,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> Option<(String, String)> {
        let providers = self.providers.read().ok().and_then(|g| g.clone());
        let provider_ready = |pid: &str| -> bool {
            if pid.is_empty() {
                return false;
            }
            if let Some(ref p) = providers {
                if let Ok(Some(rec)) = p.get_provider(pid) {
                    return rec.enable && !rec.base_url.trim().is_empty();
                }
                return false;
            }
            true
        };
        let aid = agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("deepchat");
        let agent_cfg: Option<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT config_json FROM agents WHERE id = ?1",
                params![aid],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|o| o.flatten())
            .map_err(|e| e.to_string())
        })
        .ok()
        .flatten();
        if let Some((cfg_pid, cfg_mid)) = agent_cfg
            .as_deref()
            .and_then(extract_video_model_pair_from_json_str)
            && provider_ready(&cfg_pid)
        {
            return Some((cfg_pid, cfg_mid));
        }
        let pid = provider_id.map(str::trim).unwrap_or("");
        let mid = model_id.map(str::trim).unwrap_or("");
        if !pid.is_empty() && !mid.is_empty() && provider_ready(pid) {
            if let Some(ref p) = providers {
                let caps = p.resolve_model_capabilities(pid, mid);
                let full = p.build_full_model_capabilities_json(pid, mid);
                if caps.model_type == "videoGeneration"
                    || full
                        .pointer("/mediaSettings/video")
                        .and_then(Value::as_bool)
                        == Some(true)
                {
                    return Some((pid.to_string(), mid.to_string()));
                }
            } else if looks_like_video_model_id(mid) {
                return Some((pid.to_string(), mid.to_string()));
            }
        }
        self.resolve_video_generation_target(None)
    }

    // === T13: Idempotent restart/reopen recovery for stale pending turns & ask_user prompts ===
    pub fn reconcile_interrupted_pending_messages(
        &self,
        session_filter: Option<&str>,
    ) -> Result<usize, String> {
        if let Some(sid) = session_filter
            && (sid.trim().is_empty() || self.is_session_run_active(sid))
        {
            return Ok(0);
        }

        let active_sessions: HashSet<String> = self
            .active_runs
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();

        let now = now_ms();
        let (reconciled_count, touched_sessions) = with_main_db(
            &self.storage,
            &self.main_db_handle,
            |conn| {
                let candidates: Vec<(String, String, String, String)> =
                    if let Some(sid) = session_filter {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id, session_id, content, metadata
                             FROM deepchat_messages
                             WHERE session_id = ?1 AND role = 'assistant' AND status = 'pending'",
                            )
                            .map_err(|e| e.to_string())?;
                        stmt.query_map(params![sid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, Option<String>>(2)?
                                    .unwrap_or_else(|| "[]".into()),
                                r.get::<_, Option<String>>(3)?
                                    .unwrap_or_else(|| "{}".into()),
                            ))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect()
                    } else {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id, session_id, content, metadata
                             FROM deepchat_messages
                             WHERE role = 'assistant' AND status = 'pending'",
                            )
                            .map_err(|e| e.to_string())?;
                        stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, Option<String>>(2)?
                                    .unwrap_or_else(|| "[]".into()),
                                r.get::<_, Option<String>>(3)?
                                    .unwrap_or_else(|| "{}".into()),
                            ))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect()
                    };

                let mut count = 0usize;
                let mut touched: HashSet<String> = HashSet::new();

                let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                let conn = &tx;
                for (msg_id, sid, raw_content, raw_meta) in candidates {
                    if active_sessions.contains(&sid) {
                        continue;
                    }

                    let mut meta_val = message_metadata(&raw_meta);
                    let msg_run_id = meta_val
                        .get("requestId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();

                    let (mut blocks, _) =
                        stored_assistant_blocks(conn, &msg_id, &raw_content, &meta_val);

                    let recovery = crate::chat::recovery::reconcile(
                        conn,
                        &sid,
                        &msg_id,
                        &mut meta_val,
                        &mut blocks,
                    )?;
                    if let Some(status) = recovery.terminal {
                        let serialized = json!(blocks).to_string();
                        conn.execute(
                            "UPDATE deepchat_messages SET content=?1, status=?2, metadata=?3,
                                updated_at=?4 WHERE id=?5 AND status='pending'",
                            params![serialized, status, meta_val.to_string(), now, msg_id],
                        )
                        .map_err(|e| e.to_string())?;
                        sync_assistant_blocks(conn, &msg_id, &serialized, now)?;
                        Self::save_usage(conn, &msg_id, &sid, &meta_val, now)?;
                        Self::settle_delegation(conn, &sid, &meta_val, &serialized, now)?;
                        let run = meta_val["dimRunId"].as_str().ok_or("Missing Dim run")?;
                        crate::chat::recovery::advance(conn, &sid, &msg_id, run)?;
                        count += 1;
                        touched.insert(sid);
                        continue;
                    }
                    let retryable = !recovery.parked;
                    let mut had_interrupted_ask_user = false;
                    let mut had_interrupted_permission = false;
                    let mut interrupted_tcs: Vec<(String, String, String)> = Vec::new();
                    let mut seen_tc_ids: HashSet<String> = HashSet::new();

                    let mut push_tc = |tc_id: String, tc_name: String, run_id: String| {
                        if !tc_id.is_empty() && seen_tc_ids.insert(tc_id.clone()) {
                            let eff_name = if tc_name.is_empty() {
                                "tool".to_string()
                            } else {
                                tc_name
                            };
                            let eff_run = if run_id.is_empty() {
                                msg_run_id.clone()
                            } else {
                                run_id
                            };
                            interrupted_tcs.push((tc_id, eff_name, eff_run));
                        }
                    };

                    for blk in &mut blocks {
                        let btype = blk
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let action_type = blk
                            .get("action_type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let bstatus = blk
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let needs_user_action = blk
                            .pointer("/extra/needsUserAction")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let interaction_status = blk
                            .pointer("/extra/interactionStatus")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();

                        if (btype == "action" && action_type == "question_request")
                            || btype == "question"
                        {
                            let still_pending = bstatus == "pending"
                                || needs_user_action
                                || interaction_status == "pending";
                            if still_pending {
                                had_interrupted_ask_user = true;
                                blk["status"] = json!("error");
                                let tc_id = blk
                                    .pointer("/tool_call/id")
                                    .or_else(|| blk.pointer("/extra/toolCallId"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let run_id = blk
                                    .pointer("/extra/runId")
                                    .or_else(|| blk.pointer("/extra/dimRequestId"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                if let Some(obj) = blk.as_object_mut() {
                                    let ex =
                                        obj.entry("extra".to_string()).or_insert_with(|| json!({}));
                                    if let Some(ex_map) = ex.as_object_mut() {
                                        ex_map.insert("needsUserAction".into(), json!(false));
                                        ex_map.insert(
                                            "interactionStatus".into(),
                                            json!("interrupted"),
                                        );
                                        ex_map.insert(
                                            "questionResolution".into(),
                                            json!("interrupted"),
                                        );
                                        ex_map.insert("interrupted".into(), json!(true));
                                        ex_map.insert("recoverable".into(), json!(retryable));
                                        ex_map.insert("retryable".into(), json!(retryable));
                                        ex_map.insert(
                                            "interruptedReason".into(),
                                            json!("app_restarted_while_waiting_for_answer"),
                                        );
                                        ex_map.remove("interruptedMessage");
                                    }
                                }
                                push_tc(tc_id, "ask_user".into(), run_id);
                            }
                        } else if btype == "action" && action_type == "tool_call_permission" {
                            let still_pending = bstatus == "pending"
                                || needs_user_action
                                || interaction_status == "pending";
                            if still_pending {
                                had_interrupted_permission = true;
                                blk["status"] = json!("error");
                                let tc_id = blk
                                    .pointer("/tool_call/id")
                                    .or_else(|| blk.pointer("/extra/toolCallId"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let tc_name = blk
                                    .pointer("/tool_call/name")
                                    .or_else(|| blk.pointer("/extra/toolName"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_string();
                                let run_id = blk
                                    .pointer("/extra/runId")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                if let Some(obj) = blk.as_object_mut() {
                                    let ex =
                                        obj.entry("extra".to_string()).or_insert_with(|| json!({}));
                                    if let Some(ex_map) = ex.as_object_mut() {
                                        ex_map.insert("needsUserAction".into(), json!(false));
                                        ex_map.insert(
                                            "interactionStatus".into(),
                                            json!("interrupted"),
                                        );
                                        ex_map.insert(
                                            "permissionResolution".into(),
                                            json!("interrupted"),
                                        );
                                        ex_map.insert("interrupted".into(), json!(true));
                                        ex_map.insert("recoverable".into(), json!(retryable));
                                        ex_map.insert("retryable".into(), json!(retryable));
                                        ex_map.insert(
                                            "interruptedReason".into(),
                                            json!("permission_interrupted"),
                                        );
                                        ex_map.remove("interruptedMessage");
                                    }
                                }
                                push_tc(tc_id, tc_name, run_id);
                            }
                        } else if btype == "tool_call"
                            && matches!(
                                bstatus.as_str(),
                                "loading" | "pending" | "running" | "streaming"
                            )
                        {
                            blk["status"] = json!("error");
                            let tc_id = blk
                                .pointer("/tool_call/id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let tc_name = blk
                                .pointer("/tool_call/name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_string();
                            if tc_name == "ask_user" {
                                had_interrupted_ask_user = true;
                            }
                            let interrupted_err = if tc_name == "ask_user" {
                                "Interrupted before user answered"
                            } else {
                                "Interrupted when app closed before tool finished"
                            };
                            let has_resp = blk
                                .pointer("/tool_call/response")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty());
                            if !has_resp
                                && let Some(tc_obj) =
                                    blk.get_mut("tool_call").and_then(Value::as_object_mut)
                            {
                                tc_obj.insert(
                                    "response".into(),
                                    json!(
                                        json!({
                                            "ok": false,
                                            "isError": true,
                                            "status": "interrupted",
                                            "interrupted": true,
                                            "recoverable": retryable,
                                            "reason": if tc_name == "ask_user" {
                                                "app_restarted_while_waiting_for_answer"
                                            } else {
                                                "app_restarted_while_waiting"
                                            },
                                            "error": interrupted_err,
                                        })
                                        .to_string()
                                    ),
                                );
                            }
                            if let Some(obj) = blk.as_object_mut() {
                                let ex =
                                    obj.entry("extra".to_string()).or_insert_with(|| json!({}));
                                if let Some(ex_map) = ex.as_object_mut() {
                                    ex_map.insert("interrupted".into(), json!(true));
                                    ex_map.insert("recoverable".into(), json!(retryable));
                                    ex_map.insert("interactionStatus".into(), json!("interrupted"));
                                }
                            }
                            push_tc(tc_id, tc_name, msg_run_id.clone());
                        } else if matches!(btype.as_str(), "content" | "reasoning_content")
                            && bstatus == "loading"
                        {
                            blk["status"] = json!("success");
                        }
                    }

                    // Also discover any orphaned `tool_call` tape entries for this message/run that lack a `tool_result`.
                    let tape_calls: Vec<(String, String, String, String)> = {
                        let mut stmt = conn
                            .prepare(
                                "SELECT COALESCE(source_id, ''), COALESCE(name, ''), COALESCE(payload_json, '{}'), COALESCE(meta_json, '{}')
                                 FROM deepchat_tape_entries
                                 WHERE session_id = ?1 AND kind = 'tool_call'",
                            )
                            .map_err(|e| e.to_string())?;
                        stmt.query_map(params![sid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect()
                    };

                    for (src_id, entry_name, payload_raw, meta_raw_tape) in tape_calls {
                        let p: Value =
                            serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({}));
                        let m: Value =
                            serde_json::from_str(&meta_raw_tape).unwrap_or_else(|_| json!({}));
                        let t_msg_id = p
                            .get("messageId")
                            .or_else(|| m.get("messageId"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let t_run_id = p
                            .get("runId")
                            .or_else(|| m.get("runId"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let belongs = t_msg_id == msg_id
                            || (!msg_run_id.is_empty() && t_run_id == msg_run_id);
                        if !belongs {
                            continue;
                        }
                        let tc_id = p
                            .get("toolCallId")
                            .or_else(|| m.get("toolCallId"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&src_id)
                            .to_string();
                        if tc_id.is_empty() {
                            continue;
                        }
                        let has_result: i64 = conn
                            .query_row(
                                "SELECT COUNT(*) FROM deepchat_tape_entries
                                 WHERE session_id = ?1 AND kind = 'tool_result' AND source_id = ?2",
                                params![sid, tc_id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        if has_result > 0 {
                            continue;
                        }
                        let tc_name = p
                            .get("toolName")
                            .or_else(|| m.get("toolName"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                            .unwrap_or_else(|| {
                                entry_name
                                    .strip_prefix("tool_call.")
                                    .unwrap_or(&entry_name)
                                    .to_string()
                            });
                        if tc_name == "ask_user" {
                            had_interrupted_ask_user = true;
                        }
                        push_tc(tc_id, tc_name, t_run_id.to_string());
                    }

                    // Append idempotent terminal `tool_result` tape entry for each orphaned tool_call.
                    let mut interrupted_tc_ids: Vec<String> = Vec::new();
                    for (tc_id, tc_name, tc_run_id) in &interrupted_tcs {
                        interrupted_tc_ids.push(tc_id.clone());
                        let has_result: i64 = conn
                            .query_row(
                                "SELECT COUNT(*) FROM deepchat_tape_entries
                                 WHERE session_id = ?1 AND kind = 'tool_result' AND source_id = ?2",
                                params![sid, tc_id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        if has_result > 0 {
                            continue;
                        }
                        let prov_key = format!("tool:{sid}:{tc_run_id}:{tc_id}:tool_result");
                        let existing_prov: Option<i64> = conn
                            .query_row(
                                "SELECT entry_id FROM deepchat_tape_entries
                                 WHERE session_id = ?1 AND provenance_key = ?2 LIMIT 1",
                                params![sid, prov_key],
                                |r| r.get(0),
                            )
                            .optional()
                            .map_err(|e| e.to_string())?;
                        if existing_prov.is_some() {
                            continue;
                        }
                        let summary_text = if tc_name == "ask_user" {
                            "Interrupted before user answered"
                        } else {
                            "Interrupted before tool completed"
                        };
                        let next_tape_id: i64 = conn
                            .query_row(
                                "SELECT COALESCE(MAX(entry_id), 0) + 1 FROM deepchat_tape_entries WHERE session_id = ?1",
                                params![sid],
                                |r| r.get(0),
                            )
                            .unwrap_or(1);
                        let payload = json!({
                            "toolName": tc_name,
                            "toolCallId": tc_id,
                            "runId": tc_run_id,
                            "messageId": msg_id,
                            "status": "interrupted",
                            "isError": true,
                            "errorSummary": summary_text,
                            "summary": summary_text,
                        });
                        let tape_meta = json!({
                            "runId": tc_run_id,
                            "messageId": msg_id,
                            "toolCallId": tc_id,
                            "toolName": tc_name,
                        });
                        let _ = conn.execute(
                            "INSERT INTO deepchat_tape_entries
                             (session_id, entry_id, kind, name, source_type, source_id, provenance_key, payload_json, meta_json, created_at)
                             VALUES (?1, ?2, 'tool_result', ?3, 'tool_result', ?4, ?5, ?6, ?7, ?8)",
                            params![
                                sid,
                                next_tape_id,
                                format!("tool_result.{tc_name}"),
                                tc_id,
                                prov_key,
                                payload.to_string(),
                                tape_meta.to_string(),
                                now,
                            ],
                        );
                    }

                    // T21: Do NOT append a duplicate English `type: "error"` text block when an
                    // interrupted `question_request` / `tool_call_permission` action block already
                    // exists on this message (the UI renders one clean localized interrupted card +
                    // Retry button). Only append a fallback recovery error block when no question or
                    // permission block is present.
                    let _ = (had_interrupted_ask_user, had_interrupted_permission);
                    let has_interrupted_interaction_block = blocks.iter().any(|b| {
                        let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
                        let action_type =
                            b.get("action_type").and_then(Value::as_str).unwrap_or("");
                        let is_interaction = (btype == "action"
                            && matches!(action_type, "question_request" | "tool_call_permission"))
                            || btype == "question";
                        is_interaction
                            && b.pointer("/extra/interrupted").and_then(Value::as_bool)
                                == Some(true)
                    });
                    let already_has_interrupted_err = blocks.iter().any(|b| {
                        b.get("type").and_then(Value::as_str) == Some("error")
                            && b.pointer("/extra/interrupted").and_then(Value::as_bool)
                                == Some(true)
                    });
                    if !already_has_interrupted_err && !has_interrupted_interaction_block {
                        blocks.push(json!({
                            "id": format!("{msg_id}-interrupted"),
                            "type": "error",
                            "content": if retryable {
                                "The app closed before this response finished. You can retry this turn."
                            } else {
                                "This turn was interrupted. Check the effects of the previous actions before continuing."
                            },
                            "status": "error",
                            "timestamp": now,
                            "extra": {
                                "interrupted": true,
                                "recoverable": retryable,
                                "retryable": retryable,
                                "reason": "turn_interrupted",
                                "interruptedReason": "turn_interrupted",
                                "interruptedToolCallIds": interrupted_tc_ids,
                            },
                        }));
                    }

                    if let Some(m_obj) = meta_val.as_object_mut() {
                        m_obj.insert("runOutcome".into(), json!("interrupted"));
                        m_obj.insert("interrupted".into(), json!(true));
                        m_obj.insert("recoverable".into(), json!(retryable));
                    }
                    let serialized = serde_json::to_string(&blocks).unwrap_or_else(|_| "[]".into());
                    let changed = conn
                        .execute(
                            "UPDATE deepchat_messages
                             SET content = ?1, status = 'error', metadata = ?2, updated_at = ?3
                             WHERE id = ?4 AND status = 'pending'",
                            params![serialized, meta_val.to_string(), now, msg_id],
                        )
                        .map_err(|e| e.to_string())?;
                    if changed > 0 {
                        sync_assistant_blocks(conn, &msg_id, &serialized, now)?;
                        Self::save_usage(conn, &msg_id, &sid, &meta_val, now)?;
                        Self::settle_delegation(conn, &sid, &meta_val, &serialized, now)?;
                        count += 1;
                        touched.insert(sid);
                    }
                }

                if session_filter.is_none() && active_sessions.is_empty() {
                    crate::chat::recovery::release_orphans(conn)?;
                }
                tx.commit().map_err(|e| e.to_string())?;
                Ok((count, touched))
            },
        )?;

        for sid in touched_sessions {
            self.notify_tape_head_if_subscribed(&sid);
        }
        Ok(reconciled_count)
    }

    // === T07: Built-in Orchestration Policy & Live Delegation Execution ===
    pub fn is_orchestration_allowed(
        &self,
        session_id: &str,
        effective_tool_mode: &str,
    ) -> Result<(), String> {
        let cap = self.compute_orchestration_capability(Some(session_id), None);
        if !cap["available"].as_bool().unwrap_or(false) {
            let reason = cap["reason"].as_str().unwrap_or("session_unavailable");
            return Err(format!(
                "Orchestration is forbidden for this session ({reason})"
            ));
        }
        if effective_tool_mode == "minimal" {
            return Err("Orchestration tools are not available in minimal mode".into());
        }
        if effective_tool_mode == "code" {
            return Ok(());
        }
        let subagent_en = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let en: i64 = conn
                .query_row(
                    "SELECT subagent_enabled FROM new_sessions WHERE id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            Ok(en != 0)
        })
        .unwrap_or(false);
        if subagent_en {
            Ok(())
        } else {
            Err("Orchestration tools require Code mode or enabled subagent orchestration".into())
        }
    }

    pub fn execute_agent_delegation_tool(
        &self,
        parent_session_id: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let (eff_mode, _) = self.resolve_effective_tool_mode(parent_session_id);
        self.is_orchestration_allowed(parent_session_id, eff_mode)?;

        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                if args
                    .get("delegationId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    "send"
                } else {
                    "spawn"
                }
            });

        match action {
            "list" => self.handle_orchestration_list_delegations(&json!({
                "parentSessionId": parent_session_id,
                "limit": 50,
            })),
            "inspect" => {
                let did = args
                    .get("delegationId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "agent inspect requires delegationId".to_string())?;
                self.handle_orchestration_inspect_delegation(&json!({
                    "parentSessionId": parent_session_id,
                    "delegationId": did,
                }))
            }
            "cancel" => {
                let did = args
                    .get("delegationId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "agent cancel requires delegationId".to_string())?;
                self.handle_orchestration_interrupt_delegation(&json!({
                    "parentSessionId": parent_session_id,
                    "delegationId": did,
                }))
            }
            "send" => {
                let did = args
                    .get("delegationId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "agent send requires delegationId".to_string())?;
                let prompt = args
                    .get("prompt")
                    .or_else(|| args.get("task"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "agent send requires non-empty prompt".to_string())?;
                validate_delegation_prompt(prompt)?;
                let (_, child_sid) = self.resolve_delegation_for_parent(parent_session_id, did)?;
                let now = now_ms();
                let turn_seq = self.database(|conn| {
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    let seq = tx.query_row(
                        "UPDATE live_delegations SET status='queued', last_turn_seq=last_turn_seq+1,
                             revision=revision+1, updated_at=?1, last_summary=NULL, last_error=NULL
                         WHERE delegation_id=?2 AND parent_session_id=?3
                           AND status IN ('idle','failed','interrupted')
                           AND NOT EXISTS (SELECT 1 FROM live_delegation_turns t
                             WHERE t.delegation_id=?2 AND t.status IN ('running','waiting_permission','waiting_question'))
                         RETURNING last_turn_seq",
                        params![now, did, parent_session_id],
                        |r| r.get::<_, i64>(0),
                    ).optional().map_err(|e| e.to_string())?.ok_or("Delegation is busy")?;
                    apply_delegation_limits(&tx, parent_session_id, &child_sid, false)?;
                    queue_delegation_turn(&tx, did, seq, prompt, now)?;
                    tx.commit().map_err(|e| e.to_string())?;
                    Ok(seq)
                })?;
                self.dispatch_child_delegation_prompt(did, &child_sid, turn_seq, prompt)?;
                let final_summary = self
                    .load_delegation_summary(did)
                    .ok_or("Delegation no longer exists")?;
                self.publish_delegation(&final_summary);
                Ok(json!({
                    "delegationId": did,
                    "parentSessionId": parent_session_id,
                    "childSessionId": child_sid,
                    "turnSeq": turn_seq,
                    "status": final_summary["status"],
                    "delegation": final_summary,
                }))
            }
            "spawn" => {
                let prompt = args
                    .get("prompt")
                    .or_else(|| args.get("task"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "agent spawn requires non-empty prompt".to_string())?;
                let parent = self
                    .get_session(parent_session_id)?
                    .ok_or_else(|| format!("Session not found: {parent_session_id}"))?;
                let target_agent_id = args
                    .get("targetAgentId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| parent["agentId"].as_str().unwrap_or("deepchat"));
                let slot_id = args
                    .get("slotId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("default");
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| derive_title_from_message(prompt));
                validate_delegation_prompt(prompt)?;
                if [slot_id, target_agent_id]
                    .iter()
                    .any(|id| id.encode_utf16().count() > 256 || id.contains('\0'))
                {
                    return Err("Invalid delegation slot or agent ID".into());
                }
                let title = delegation_title(&title);
                let project_dir = parent["projectDir"].as_str();
                let provider_id = parent["providerId"].as_str().unwrap_or("");
                let model_id = parent["modelId"].as_str().unwrap_or("");
                let perm_mode = parent["permissionMode"].as_str().unwrap_or("full_access");

                let delegation_id =
                    format!("del_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
                let child_sid = format!("sess-sub-{}", uuid::Uuid::new_v4());
                let now = now_ms();
                let sub_meta = json!({
                    "slotId": slot_id,
                    "displayName": title,
                    "targetAgentId": target_agent_id,
                    "liveDelegation": { "delegationId": delegation_id },
                });

                self.database(|conn| {
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    tx.execute(
                        "INSERT INTO new_sessions
                         (id, agent_id, title, project_dir, is_pinned, is_draft, session_kind, parent_session_id, subagent_meta_json, orchestration_policy, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 0, 0, 'subagent', ?5, ?6, 'explicit', ?7, ?7)",
                        params![
                            child_sid,
                            target_agent_id,
                            title,
                            project_dir,
                            parent_session_id,
                            sub_meta.to_string(),
                            now,
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    tx.execute(
                        "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![child_sid, provider_id, model_id, perm_mode],
                    )
                    .map_err(|e| e.to_string())?;
                    apply_delegation_limits(&tx, parent_session_id, &child_sid, true)?;
                    tx.execute(
                        "INSERT INTO live_delegations
                         (delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id, title, status, last_turn_seq, created_at, updated_at, revision)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', 1, ?7, ?7, 1)",
                        params![
                            delegation_id,
                            parent_session_id,
                            child_sid,
                            slot_id,
                            target_agent_id,
                            title,
                            now,
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    queue_delegation_turn(&tx, &delegation_id, 1, prompt, now)?;
                    tx.commit().map_err(|e| e.to_string())
                })?;

                self.dispatch_child_delegation_prompt(&delegation_id, &child_sid, 1, prompt)?;
                let final_summary = self
                    .load_delegation_summary(&delegation_id)
                    .ok_or("Delegation no longer exists")?;
                self.publish_delegation(&final_summary);
                Ok(json!({
                    "delegationId": delegation_id,
                    "parentSessionId": parent_session_id,
                    "childSessionId": child_sid,
                    "slotId": slot_id,
                    "targetAgentId": target_agent_id,
                    "title": title,
                    "turnSeq": 1,
                    "status": final_summary["status"],
                    "delegation": final_summary,
                }))
            }
            other => Err(format!("Unsupported agent action: {other}")),
        }
    }

    pub fn execute_branch_tool(
        &self,
        parent_session_id: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let (eff_mode, _) = self.resolve_effective_tool_mode(parent_session_id);
        self.is_orchestration_allowed(parent_session_id, eff_mode)?;

        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("create");
        match action {
            "list" => {
                let all = self.handle_orchestration_list_delegations(&json!({
                    "parentSessionId": parent_session_id,
                    "limit": 50,
                }))?;
                let branches: Vec<Value> = all["delegations"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|d| {
                        d.get("slotId")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.starts_with("branch:"))
                    })
                    .collect();
                Ok(json!({ "branches": branches }))
            }
            "cancel" => {
                let did = args
                    .get("delegationId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "branch cancel requires delegationId".to_string())?;
                self.handle_orchestration_interrupt_delegation(&json!({
                    "parentSessionId": parent_session_id,
                    "delegationId": did,
                }))
            }
            "create" => {
                let parent = self
                    .get_session(parent_session_id)?
                    .ok_or_else(|| format!("Session not found: {parent_session_id}"))?;
                let raw_name = args
                    .get("name")
                    .or_else(|| args.get("title"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("branch");
                let slug: String = raw_name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .take(48)
                    .collect();
                let slot_id = format!("branch:{}", if slug.is_empty() { "default" } else { &slug });
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("Branch: {raw_name}"));
                let from_msg_id = args.get("fromMessageId").and_then(Value::as_str);
                let prompt = args
                    .get("prompt")
                    .or_else(|| args.get("goal"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let agent_id = parent["agentId"].as_str().unwrap_or("deepchat");
                if let Some(p) = prompt {
                    validate_delegation_prompt(p)?;
                }
                let title = delegation_title(&title);
                let forked = self.handle_fork_session(&json!({
                    "sourceSessionId": parent_session_id,
                    "targetMessageId": from_msg_id,
                    "newTitle": title,
                }))?;
                let child_sid = forked["session"]["id"]
                    .as_str()
                    .ok_or_else(|| "failed creating branch session".to_string())?
                    .to_string();
                let delegation_id =
                    format!("del_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
                let now = now_ms();
                let sub_meta = json!({
                    "slotId": slot_id,
                    "displayName": title,
                    "targetAgentId": agent_id,
                    "liveDelegation": { "delegationId": delegation_id },
                });

                self.database(|conn| {
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    tx.execute(
                        "UPDATE new_sessions
                         SET session_kind = 'subagent', parent_session_id = ?1, subagent_meta_json = ?2, updated_at = ?3
                         WHERE id = ?4",
                        params![parent_session_id, sub_meta.to_string(), now, child_sid],
                    )
                    .map_err(|e| e.to_string())?;
                    let initial_status = if prompt.is_some() { "queued" } else { "idle" };
                    let seq = if prompt.is_some() { 1 } else { 0 };
                    tx.execute(
                        "INSERT INTO live_delegations
                         (delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id, title, status, last_turn_seq, created_at, updated_at, revision)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, 1)",
                        params![
                            delegation_id,
                            parent_session_id,
                            child_sid,
                            slot_id,
                            agent_id,
                            title,
                            initial_status,
                            seq,
                            now,
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    if let Some(p) = prompt {
                        queue_delegation_turn(&tx, &delegation_id, 1, p, now)?;
                    }
                    tx.commit().map_err(|e| e.to_string())
                })?;

                if let Some(p) = prompt {
                    self.dispatch_child_delegation_prompt(&delegation_id, &child_sid, 1, p)?;
                }
                let final_summary = self
                    .load_delegation_summary(&delegation_id)
                    .ok_or("Delegation no longer exists")?;
                self.publish_delegation(&final_summary);
                Ok(json!({
                    "delegationId": delegation_id,
                    "parentSessionId": parent_session_id,
                    "branchSessionId": child_sid,
                    "childSessionId": child_sid,
                    "slotId": slot_id,
                    "title": title,
                    "status": final_summary["status"],
                    "delegation": final_summary,
                }))
            }
            other => Err(format!("Unsupported branch action: {other}")),
        }
    }

    pub fn execute_goal_update_tool(
        &self,
        parent_session_id: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let (eff_mode, _) = self.resolve_effective_tool_mode(parent_session_id);
        self.is_orchestration_allowed(parent_session_id, eff_mode)?;

        let goal = args
            .get("goal")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "goal_update requires non-empty goal".to_string())?;
        let status = match args
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("in_progress")
        {
            "completed" => "completed",
            "blocked" => "blocked",
            "cancelled" => "cancelled",
            _ => "in_progress",
        };
        let summary_text = args
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("{goal} — {s}"))
            .unwrap_or_else(|| goal.to_string());
        let delegation_id = args
            .get("delegationId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let now = now_ms();

        if let Some(did) = delegation_id {
            let _ = self.resolve_delegation_for_parent(parent_session_id, did)?;
            let updated = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let del_status = match status {
                    "completed" => "idle",
                    "cancelled" => "interrupted",
                    "blocked" => "waiting_permission",
                    _ => "running",
                };
                conn.execute(
                    "UPDATE live_delegations
                     SET last_summary = ?1, status = ?2, revision = revision + 1, updated_at = ?3
                     WHERE delegation_id = ?4 AND parent_session_id = ?5",
                    params![summary_text, del_status, now, did, parent_session_id],
                )
                .map_err(|e| e.to_string())?;
                append_tape_entry(
                    conn,
                    parent_session_id,
                    "event",
                    Some("orchestration.goal_update"),
                    Some("subagent"),
                    Some(did),
                    &json!({ "goal": goal, "status": status, "summary": summary_text }),
                    now,
                );
                conn.query_row(
                    "SELECT delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                            title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision
                     FROM live_delegations WHERE delegation_id = ?1",
                    params![did],
                    map_live_delegation_summary,
                )
                .map_err(|e| e.to_string())
            })?;
            self.publish_delegation(&updated);
            return Ok(json!({
                "ok": true,
                "parentSessionId": parent_session_id,
                "delegationId": did,
                "goal": goal,
                "status": status,
                "summary": summary_text,
                "delegation": updated,
            }));
        }

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            append_tape_entry(
                conn,
                parent_session_id,
                "event",
                Some("orchestration.goal_update"),
                Some("subagent"),
                Some(parent_session_id),
                &json!({ "goal": goal, "status": status, "summary": summary_text }),
                now,
            );
            Ok(())
        })?;
        self.notify_tape_head_if_subscribed(parent_session_id);
        Ok(json!({
            "ok": true,
            "parentSessionId": parent_session_id,
            "goal": goal,
            "status": status,
            "summary": summary_text,
        }))
    }

    pub fn resolve_delegation_for_parent(
        &self,
        parent_session_id: &str,
        delegation_id: &str,
    ) -> Result<(String, String), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row: Option<(String, Option<String>)> = conn
                .query_row(
                    "SELECT delegation_id, child_session_id FROM live_delegations
                     WHERE delegation_id = ?1 AND parent_session_id = ?2",
                    params![delegation_id, parent_session_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((did, child_opt)) = row else {
                return Err(format!(
                    "Delegation `{delegation_id}` not found in parent session `{parent_session_id}`"
                ));
            };
            let child_sid = child_opt
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("Delegation `{did}` has no child session"))?;
            Ok((did, child_sid))
        })
    }

    pub fn record_member_approval_event(
        &self,
        parent_session_id: &str,
        delegation_id: &str,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<Value, String> {
        let now = now_ms();
        let next_status = if approved { "running" } else { "interrupted" };
        let kind = if approved {
            "member_approval_allow"
        } else {
            "member_approval_reject"
        };
        let note = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if approved {
                "Approved by parent orchestrator"
            } else {
                "Rejected by parent orchestrator"
            });
        let updated = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let current_status: Option<String> = conn
                .query_row(
                    "SELECT status FROM live_delegations
                     WHERE delegation_id = ?1 AND parent_session_id = ?2",
                    params![delegation_id, parent_session_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(cur) = current_status else {
                return Err(format!("Delegation not found: {delegation_id}"));
            };
            if !matches!(cur.as_str(), "waiting_permission" | "running" | "queued") {
                return Err(format!(
                    "Delegation `{delegation_id}` is `{cur}` and has no active pending approval"
                ));
            }
            let ch = conn
                .execute(
                    "UPDATE live_delegations
                     SET status = ?1, last_error = ?2, revision = revision + (status != ?1), updated_at = ?3
                     WHERE delegation_id = ?4 AND parent_session_id = ?5
                       AND status IN ('waiting_permission', 'running', 'queued')",
                    params![
                        next_status,
                        if approved { None } else { Some(note) },
                        now,
                        delegation_id,
                        parent_session_id,
                    ],
                )
                .map_err(|e| e.to_string())?;
            if ch == 0 {
                return Err(format!(
                    "Delegation `{delegation_id}` is no longer awaiting approval"
                ));
            }
            append_tape_entry(
                conn,
                parent_session_id,
                "event",
                Some(kind),
                Some("subagent"),
                Some(delegation_id),
                &json!({ "note": note }),
                now,
            );
            conn.query_row(
                "SELECT delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                        title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision
                 FROM live_delegations WHERE delegation_id = ?1",
                params![delegation_id],
                map_live_delegation_summary,
            )
            .map_err(|e| e.to_string())
        })?;
        self.publish_delegation(&updated);
        Ok(updated)
    }

    fn load_delegation_summary(&self, delegation_id: &str) -> Option<Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                        title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision
                 FROM live_delegations WHERE delegation_id = ?1",
                params![delegation_id],
                map_live_delegation_summary,
            )
            .optional()
            .map_err(|e| e.to_string())
        })
        .ok()
        .flatten()
    }

    // Bind the delegated turn before a fast child can publish its first event.
    pub(crate) fn start_delegation(
        tx: &rusqlite::Transaction<'_>,
        child: &str,
        id: &str,
        seq: i64,
        request: &str,
    ) -> Result<(), String> {
        let now = now_ms();
        let claimed = tx.execute(
            "UPDATE live_delegations SET status='running', last_summary=NULL, last_error=NULL,
                 revision=revision+1, updated_at=?1
             WHERE delegation_id=?2 AND child_session_id=?3 AND last_turn_seq=?4 AND status='queued'",
            params![now, id, child, seq],
        ).map_err(|e| e.to_string())?;
        let bound = tx
            .execute(
                "UPDATE live_delegation_turns SET status='running', updated_at=?1, started_at=?1,
                 dim_request_id=?2, parent_message_id=(
                     SELECT m.id FROM live_delegations d JOIN deepchat_messages m
                         ON m.session_id=d.parent_session_id
                     JOIN deepchat_dim_sessions ds ON ds.session_id=d.parent_session_id
                     WHERE d.delegation_id=?3 AND m.role='assistant' AND m.status='pending'
                       AND json_extract(m.metadata,'$.dimRunId')=ds.open_run
                     ORDER BY m.order_seq DESC LIMIT 1)
             WHERE delegation_id=?3 AND seq=?4 AND status='queued'",
                params![now, request, id, seq],
            )
            .map_err(|e| e.to_string())?;
        if claimed != 1 || bound != 1 {
            return Err("Delegation is no longer queued".into());
        }
        Ok(())
    }

    // Only the bound Dim request can change a child's waiting state.
    pub(crate) fn delegation_progress(
        &self,
        id: &str,
        seq: i64,
        request: &str,
        status: &str,
    ) -> Result<(), String> {
        let summary = self.database(|db| {
            let now = now_ms();
            let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
            let changed = tx.execute(
                "UPDATE live_delegation_turns SET status=?1, updated_at=?2
                 WHERE delegation_id=?3 AND seq=?4 AND dim_request_id=?5 AND status!=?1
                   AND status IN ('running','waiting_permission','waiting_question')",
                params![status, now, id, seq, request],
            ).map_err(|e| e.to_string())?;
            if changed == 0 {
                return Ok(None);
            }
            let summary = tx.query_row(
                "UPDATE live_delegations SET status=?1, updated_at=?2, revision=revision+1
                 WHERE delegation_id=?3 AND last_turn_seq=?4 AND status!=?1
                   AND status IN ('running','waiting_permission','waiting_question')
                 RETURNING delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                           title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision",
                params![status, now, id, seq],
                map_live_delegation_summary,
            ).optional().map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(summary)
        })?;
        if let Some(summary) = summary {
            self.publish_delegation(&summary);
        }
        Ok(())
    }

    // The terminal projection and the parent's inbox must commit together.
    // A later chat, steer boundary or retry in the same child is not a new result.
    fn settle_delegation(
        tx: &rusqlite::Transaction<'_>,
        child: &str,
        meta: &Value,
        content: &str,
        now: i64,
    ) -> Result<Option<Value>, String> {
        let Some(request) = meta["requestId"].as_str() else {
            return Ok(None);
        };
        let (parent_status, status, error) = match meta["runOutcome"].as_str() {
            Some("completed") => ("idle", "completed", None),
            Some("cancelled") => ("interrupted", "cancelled", Some("Task cancelled")),
            Some("interrupted") => ("interrupted", "interrupted", Some("Task interrupted")),
            Some("error") => ("failed", "failed", Some("Task failed")),
            _ => return Ok(None),
        };
        let Some((id, parent, turn)) = tx.query_row(
            "SELECT d.delegation_id, d.parent_session_id, t.turn_id
             FROM live_delegations d JOIN live_delegation_turns t
               ON t.delegation_id=d.delegation_id AND t.seq=d.last_turn_seq
             WHERE d.child_session_id=?1 AND t.status IN ('running','waiting_permission','waiting_question')
               AND t.dim_request_id=?2",
            params![child, request],
            |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?, r.get::<_,String>(2)?)),
        ).optional().map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let summary = error.is_none().then(|| {
            delegation_preview(redact_tape_text(&answer_text(content), 2048).replace('\0', ""))
        });
        tx.execute(
            "UPDATE live_delegation_turns SET status=?1, result_summary=?2, error=?3, updated_at=?4, completed_at=?4
             WHERE turn_id=?5",
            params![status, summary, error, now, turn],
        )
        .map_err(|e| e.to_string())?;
        let delegation = tx.query_row(
            "UPDATE live_delegations SET status=?1, last_summary=?2, last_error=?3,
                 revision=revision+1, updated_at=?4 WHERE delegation_id=?5
             RETURNING delegation_id, parent_session_id, child_session_id, slot_id, target_agent_id,
                       title, status, last_turn_seq, last_summary, last_error, created_at, updated_at, revision",
            params![parent_status, summary, error, now, id],
            map_live_delegation_summary,
        ).map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO live_delegation_events
             (delegation_id, parent_session_id, direction, kind, content, related_turn_id, created_at)
             VALUES (?1,?2,'child_to_parent',?3,?4,?5,?6)",
            params![id, parent, format!("turn_{status}"), error.or(summary.as_deref()).unwrap_or(""),
                    turn, now],
        ).map_err(|e| e.to_string())?;
        Ok(Some(delegation))
    }

    fn publish_delegation(&self, summary: &Value) {
        self.emit(
            "orchestration.liveDelegation.changed",
            json!({ "schemaVersion": 1, "parentSessionId": summary["parentSessionId"], "delegation": summary }),
        );
    }

    pub(crate) fn next_report(&self, sid: &str, wake: bool) -> Result<Option<TaskInput>, String> {
        self.database(|db| Self::read_report(db, sid, wake, None))
    }

    // Check both when notified and when reserving the reply. Clearing the
    // transcript, replacing the originating reply or changing model must not
    // cause a late result to start a new turn on another account. A stopped
    // or failed follow-up also requires an explicit turn to drain the inbox.
    fn read_report(
        db: &Connection,
        sid: &str,
        wake: bool,
        retry: Option<i64>,
    ) -> Result<Option<TaskInput>, String> {
        db.query_row(
                "SELECT e.event_id, e.delegation_id, e.related_turn_id, e.kind, e.content
                 FROM live_delegation_events e
                 JOIN live_delegation_turns t ON e.delegation_id=t.delegation_id
                   AND e.related_turn_id=t.turn_id
                 JOIN deepchat_messages m ON m.session_id=e.parent_session_id
                   AND m.id=t.parent_message_id
                 JOIN deepchat_sessions s ON s.id=e.parent_session_id
                 WHERE e.parent_session_id=?1 AND e.direction='child_to_parent'
                   AND ((?3 IS NULL AND e.consumed_by_dim_run IS NULL)
                     OR (e.event_id=?3 AND e.consumed_by_dim_run IS NOT NULL))
                   AND (?2=0 OR ((m.status='pending' OR json_extract(m.metadata,'$.runOutcome')='completed')
                     AND s.provider_id=json_extract(m.metadata,'$.providerId')
                     AND s.model_id=json_extract(m.metadata,'$.modelId')
                     AND NOT EXISTS (SELECT 1 FROM deepchat_messages newer WHERE newer.session_id=?1
                       AND newer.order_seq>m.order_seq AND (newer.role='user'
                         OR CASE WHEN json_valid(newer.metadata) THEN
                              json_extract(newer.metadata,'$.delegationEvent') IS NULL
                              OR (newer.status!='pending' AND
                                 json_extract(newer.metadata,'$.runOutcome') IS NOT 'completed')
                            ELSE 1 END))))
                 ORDER BY e.event_id LIMIT 1",
                params![sid, wake, retry],
                |r| Ok(TaskInput::report(
                    r.get(0)?, &r.get::<_,String>(1)?, &r.get::<_,String>(2)?,
                    &r.get::<_,String>(3)?, &r.get::<_,String>(4)?
                )),
            ).optional().map_err(|e| e.to_string())
    }

    pub(crate) fn notify_reports(&self, sid: &str) {
        if let Ok(Some(report)) = self.next_report(sid, true)
            && let Some(trigger) = self.chat_trigger.read().ok().and_then(|g| g.clone())
        {
            // The record stays pending until Dim has committed the input.
            let _ = trigger(sid.into(), Value::Null, Some(report));
        }
    }

    fn dispatch_child_delegation_prompt(
        &self,
        delegation_id: &str,
        child_session_id: &str,
        turn_seq: i64,
        prompt: &str,
    ) -> Result<(), String> {
        let can_trigger = self
            .get_session(child_session_id)
            .ok()
            .flatten()
            .is_some_and(|s| {
                !s["providerId"].as_str().unwrap_or("").is_empty()
                    && !s["modelId"].as_str().unwrap_or("").is_empty()
            })
            && tokio::runtime::Handle::try_current().is_ok();

        if can_trigger && let Some(trigger) = self.chat_trigger.read().ok().and_then(|g| g.clone())
        {
            let task = TaskInput::Delegation {
                id: delegation_id.into(),
                seq: turn_seq,
            };
            let result = trigger(
                child_session_id.into(),
                json!({ "text": prompt }),
                Some(task),
            );
            if let Err(error) = result {
                self.database(|conn| {
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    let now = now_ms();
                    tx.execute(
                        "UPDATE live_delegation_turns SET status='failed', error='Task did not start',
                            updated_at=?1, completed_at=?1 WHERE delegation_id=?2 AND seq=?3 AND status='queued'",
                        params![now, delegation_id, turn_seq],
                    ).map_err(|e| e.to_string())?;
                    tx.execute(
                        "UPDATE live_delegations SET status='failed', last_error='Task did not start',
                            updated_at=?1, revision=revision+1 WHERE delegation_id=?2 AND last_turn_seq=?3 AND status='queued'",
                        params![now, delegation_id, turn_seq],
                    ).map_err(|e| e.to_string())?;
                    tx.commit().map_err(|e| e.to_string())
                })?;
                return Err(error);
            }
            return Ok(());
        }
        // Offline / unconfigured-provider path: persist prompt in isolated child session only
        self.append_message(
            child_session_id,
            "user",
            &json!({ "text": prompt }).to_string(),
            "sent",
            &TaskInput::Delegation {
                id: delegation_id.into(),
                seq: turn_seq,
            }
            .metadata(),
        )?;
        Ok(())
    }

    // === T08: Image Generation Capability Detection & Tool Execution ===
    pub fn resolve_image_generation_target(
        &self,
        session_id: Option<&str>,
    ) -> Option<(String, String)> {
        let providers = self.providers.read().ok().and_then(|g| g.clone());
        let provider_ready = |pid: &str| -> bool {
            if pid.is_empty() {
                return false;
            }
            if let Some(ref p) = providers {
                if let Ok(Some(rec)) = p.get_provider(pid) {
                    return rec.enable && !rec.base_url.trim().is_empty();
                }
                return false;
            }
            true
        };

        // 1. Agent config (`agents.config_json.imageGenerationModel` / `defaultImageGenerationModel`)
        if let Some(sid) = session_id {
            let sess_info = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT s.agent_id, COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''), a.config_json
                     FROM new_sessions s
                     LEFT JOIN deepchat_sessions d ON d.id = s.id
                     LEFT JOIN agents a ON a.id = s.agent_id
                     WHERE s.id = ?1",
                    params![sid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();

            if let Some((_aid, pid, mid, cfg_raw)) = sess_info {
                if let Some((cfg_pid, cfg_mid)) = cfg_raw
                    .as_deref()
                    .and_then(extract_image_model_pair_from_json_str)
                    && provider_ready(&cfg_pid)
                {
                    return Some((cfg_pid, cfg_mid));
                }
                // 2. Active session's own model supports image generation
                if !pid.is_empty() && !mid.is_empty() && provider_ready(&pid) {
                    if let Some(ref p) = providers {
                        let caps = p.resolve_model_capabilities(&pid, &mid);
                        let full = p.build_full_model_capabilities_json(&pid, &mid);
                        if caps.model_type == "imageGeneration"
                            || full
                                .pointer("/mediaSettings/image")
                                .and_then(Value::as_bool)
                                == Some(true)
                        {
                            return Some((pid, mid));
                        }
                    } else if looks_like_image_model_id(&mid) {
                        return Some((pid, mid));
                    }
                }
            }
        }

        // 3. Global app_settings (`imageGenerationModel` / `defaultImageGenerationModel`)
        let app_pair = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            for key in ["imageGenerationModel", "defaultImageGenerationModel"] {
                if let Some(val) = get_app_setting(conn, key)
                    && let Some(pair) = extract_image_model_pair_from_value(&val)
                {
                    return Ok(Some(pair));
                }
            }
            Ok(None)
        })
        .ok()
        .flatten();
        if let Some((pid, mid)) = app_pair
            && provider_ready(&pid)
        {
            return Some((pid, mid));
        }

        // 4. Any enabled provider with an enabled image-generation model in DB
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT p.id, ms.model_id, p.base_url, p.api_key, p.api_type
                     FROM providers p
                     JOIN model_status ms ON ms.provider_id = p.id AND ms.enabled = 1
                     WHERE p.enabled = 1
                     ORDER BY p.sort_order ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for (pid, mid, base_url, api_key, api_type) in rows.flatten() {
                if base_url.trim().is_empty() {
                    continue;
                }
                let has_auth_or_local = !api_key.trim().is_empty()
                    || api_type == "ollama"
                    || base_url.starts_with("http://127.0.0.1")
                    || base_url.starts_with("http://localhost");
                if !has_auth_or_local {
                    continue;
                }
                let is_img = if let Some(ref p) = providers {
                    let caps = p.resolve_model_capabilities(&pid, &mid);
                    let full = p.build_full_model_capabilities_json_with_conn(
                        Some(conn),
                        &pid,
                        &mid,
                        None,
                        None,
                    );
                    caps.model_type == "imageGeneration"
                        || full
                            .pointer("/mediaSettings/image")
                            .and_then(Value::as_bool)
                            == Some(true)
                } else {
                    looks_like_image_model_id(&mid)
                };
                if is_img {
                    return Ok(Some((pid, mid)));
                }
            }
            Ok(None)
        })
        .ok()
        .flatten()
    }

    pub async fn execute_image_generate_tool(
        &self,
        session_id: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "image_generate requires a non-empty prompt".to_string())?;
        if prompt.chars().count() > 8000 {
            return Err("image_generate prompt must be at most 8000 characters".into());
        }
        let Some((provider_id, model_id)) =
            self.resolve_image_generation_target(if session_id.trim().is_empty() {
                None
            } else {
                Some(session_id)
            })
        else {
            return Err(
                "Image generation is unavailable: no image generation model is configured for this session or provider"
                    .into(),
            );
        };

        // Merge session default imageGeneration options with per-call overrides
        let mut opts = Map::new();
        if !session_id.trim().is_empty()
            && let Ok(Some(sess)) = self.get_session(session_id)
            && let Some(defaults) = sess
                .pointer("/generationSettings/imageGeneration")
                .and_then(Value::as_object)
        {
            for (k, v) in defaults {
                opts.insert(k.clone(), v.clone());
            }
        }
        for key in [
            "size",
            "quality",
            "outputFormat",
            "background",
            "moderation",
        ] {
            if let Some(v) = args.get(key).filter(|v| !v.is_null()) {
                opts.insert(key.into(), v.clone());
            }
        }

        let generated = self
            .handle_images_generate(&json!({
                "providerId": provider_id,
                "modelId": model_id,
                "prompt": prompt,
                "options": Value::Object(opts),
            }))
            .await?;

        let gen_dir = self.artifacts_dir().join("generated");
        let _ = fs::create_dir_all(&gen_dir);
        let mut enriched_artifacts = Vec::new();
        if let Some(arr) = generated.get("artifacts").and_then(Value::as_array) {
            for art in arr {
                let mut item = art.clone();
                if let Some(id) = art.get("id").and_then(Value::as_str) {
                    let mime = art
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("image/png");
                    let ext = match mime {
                        "image/jpeg" => "jpg",
                        "image/webp" => "webp",
                        _ => "png",
                    };
                    let out_path = gen_dir.join(format!("{id}.{ext}"));
                    if let Ok((_, bytes)) = self.read_artifact_bytes(id) {
                        let _ = fs::write(&out_path, &bytes);
                    }
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("path".into(), json!(out_path.display().to_string()));
                    }
                }
                enriched_artifacts.push(item);
            }
        }

        Ok(json!({
            "ok": true,
            "providerId": provider_id,
            "modelId": model_id,
            "prompt": prompt,
            "durationMs": generated["durationMs"],
            "imageCount": enriched_artifacts.len(),
            "artifacts": enriched_artifacts,
        }))
    }

    /// Resolves a configured video generation target (`agents.config_json.videoGenerationModel`,
    /// session model with `model_type == "videoGeneration"`, `app_settings.videoGenerationModel`,
    /// or any enabled provider with an enabled `videoGeneration` model).
    pub fn resolve_video_generation_target(
        &self,
        session_id: Option<&str>,
    ) -> Option<(String, String)> {
        let providers = self.providers.read().ok().and_then(|g| g.clone());
        let provider_ready = |pid: &str| -> bool {
            if pid.is_empty() {
                return false;
            }
            if let Some(ref p) = providers {
                if let Ok(Some(rec)) = p.get_provider(pid) {
                    return rec.enable && !rec.base_url.trim().is_empty();
                }
                return false;
            }
            true
        };
        let extract_pair = |val: &Value| -> Option<(String, String)> {
            let pid = val.get("providerId").and_then(Value::as_str)?.trim();
            let mid = val.get("modelId").and_then(Value::as_str)?.trim();
            (!pid.is_empty() && !mid.is_empty()).then(|| (pid.to_owned(), mid.to_owned()))
        };

        if let Some(sid) = session_id {
            let sess_info = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''), a.config_json
                     FROM new_sessions s
                     LEFT JOIN deepchat_sessions d ON d.id = s.id
                     LEFT JOIN agents a ON a.id = s.agent_id
                     WHERE s.id = ?1",
                    params![sid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();

            if let Some((pid, mid, cfg_raw)) = sess_info {
                if let Some(cfg) = cfg_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                {
                    for key in ["videoGenerationModel", "defaultVideoGenerationModel"] {
                        if let Some((cfg_pid, cfg_mid)) = cfg.get(key).and_then(extract_pair)
                            && provider_ready(&cfg_pid)
                        {
                            return Some((cfg_pid, cfg_mid));
                        }
                    }
                }
                if !pid.is_empty()
                    && !mid.is_empty()
                    && provider_ready(&pid)
                    && let Some(ref p) = providers
                {
                    let caps = p.resolve_model_capabilities(&pid, &mid);
                    if caps.model_type == "videoGeneration" {
                        return Some((pid, mid));
                    }
                }
            }
        }

        let app_pair = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            for key in ["videoGenerationModel", "defaultVideoGenerationModel"] {
                if let Some(val) = get_app_setting(conn, key)
                    && let Some(pair) = extract_pair(&val)
                {
                    return Ok(Some(pair));
                }
            }
            Ok(None)
        })
        .ok()
        .flatten();
        if let Some((pid, mid)) = app_pair
            && provider_ready(&pid)
        {
            return Some((pid, mid));
        }

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT p.id, ms.model_id, p.base_url, p.api_key
                     FROM providers p
                     JOIN model_status ms ON ms.provider_id = p.id AND ms.enabled = 1
                     WHERE p.enabled = 1
                     ORDER BY p.sort_order ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for (pid, mid, base_url, api_key) in rows.flatten() {
                if base_url.trim().is_empty() {
                    continue;
                }
                let has_auth_or_local = !api_key.trim().is_empty()
                    || base_url.starts_with("http://127.0.0.1")
                    || base_url.starts_with("http://localhost");
                if !has_auth_or_local {
                    continue;
                }
                if let Some(ref p) = providers
                    && p.resolve_model_capabilities(&pid, &mid).model_type == "videoGeneration"
                {
                    return Ok(Some((pid, mid)));
                }
            }
            Ok(None)
        })
        .ok()
        .flatten()
    }

    /// Executes the `video_generate` product tool, merging `video_generation_options_json`
    /// session defaults with per-call overrides and routing through Dim's modality engine.
    pub async fn execute_video_generate_tool(
        &self,
        session_id: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "video_generate requires a non-empty prompt".to_string())?;
        if prompt.chars().count() > 4000 {
            return Err("video_generate prompt must be at most 4000 characters".into());
        }
        let Some((provider_id, model_id)) =
            self.resolve_video_generation_target(if session_id.trim().is_empty() {
                None
            } else {
                Some(session_id)
            })
        else {
            return Err(
                "Video generation is unavailable: no video generation model is configured for this session or provider"
                    .into(),
            );
        };

        let mut opts = Map::new();
        if !session_id.trim().is_empty()
            && let Ok(Some(sess)) = self.get_session(session_id)
            && let Some(defaults) = sess
                .pointer("/generationSettings/videoGeneration")
                .and_then(Value::as_object)
        {
            for (k, v) in defaults {
                opts.insert(k.clone(), v.clone());
            }
        }
        for key in ["duration", "aspectRatio", "resolution", "fps", "seed"] {
            if let Some(v) = args.get(key).filter(|v| !v.is_null()) {
                opts.insert(key.into(), v.clone());
            }
        }

        let generated = self
            .handle_videos_generate(&json!({
                "providerId": provider_id,
                "modelId": model_id,
                "prompt": prompt,
                "options": Value::Object(opts),
            }))
            .await?;

        let gen_dir = self.artifacts_dir().join("generated");
        let _ = fs::create_dir_all(&gen_dir);
        let mut enriched_artifacts = Vec::new();
        if let Some(arr) = generated.get("artifacts").and_then(Value::as_array) {
            for art in arr {
                let mut item = art.clone();
                if let Some(id) = art.get("id").and_then(Value::as_str) {
                    let out_path = gen_dir.join(format!("{id}.mp4"));
                    if let Ok((_, bytes)) = self.read_artifact_bytes(id) {
                        let _ = fs::write(&out_path, &bytes);
                    }
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("path".into(), json!(out_path.display().to_string()));
                    }
                }
                enriched_artifacts.push(item);
            }
        }

        Ok(json!({
            "ok": true,
            "providerId": provider_id,
            "modelId": model_id,
            "prompt": prompt,
            "durationMs": generated["durationMs"],
            "videoCount": enriched_artifacts.len(),
            "artifacts": enriched_artifacts,
        }))
    }
}

// ======================== Helpers ========================

struct RawMessageRow {
    id: String,
    session_id: String,
    order_seq: i64,
    role: String,
    content: String,
    status: String,
    is_context_edge: i64,
    metadata: String,
    created_at: i64,
    updated_at: i64,
}

fn read_raw_message_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawMessageRow> {
    Ok(RawMessageRow {
        id: r.get(0)?,
        session_id: r.get(1)?,
        order_seq: r.get(2)?,
        role: r.get(3)?,
        content: r.get(4)?,
        status: r
            .get::<_, Option<String>>(5)?
            .unwrap_or_else(|| "sent".into()),
        is_context_edge: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
        metadata: r
            .get::<_, Option<String>>(7)?
            .unwrap_or_else(|| "{}".into()),
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn message_metadata(raw: &str) -> Value {
    serde_json::from_str::<Value>(raw)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn valid_assistant_block(block: &Value) -> bool {
    // Includes older desktop reasoning, interaction and terminal states.
    if !matches!(
        block["type"].as_str(),
        Some(
            "content"
                | "text"
                | "search"
                | "reasoning_content"
                | "reasoning"
                | "artifact-thinking"
                | "plan"
                | "error"
                | "tool_call"
                | "action"
                | "image"
                | "question"
                | "approval"
                | "audio"
                | "video"
        )
    ) || !matches!(
        block["status"].as_str(),
        Some(
            "pending"
                | "success"
                | "error"
                | "loading"
                | "granted"
                | "denied"
                | "rejected"
                | "cancel"
                | "cancelled"
                | "canceled"
                | "interrupted"
                | "unconfirmed"
                | "running"
                | "streaming"
                | "warning"
        )
    ) {
        return false;
    }
    let strings = |object: &Value, keys: &[&str]| {
        keys.iter()
            .all(|k| object[*k].is_null() || object[*k].is_string())
    };
    let tc = &block["tool_call"];
    let image = &block["image_data"];
    strings(block, &["id", "content", "action_type"])
        && block.get("timestamp").is_none_or(Value::is_number)
        && (block["extra"].is_null() || block["extra"].is_object())
        && (tc.is_null()
            || (tc.is_object()
                && strings(tc, &["id", "name", "response"])
                && (tc["params"].is_object() || strings(tc, &["params"]))))
        && (image.is_null() || (image.is_object() && strings(image, &["data", "mimeType"])))
}

// The flag indicates that the caller needs a repaired JSON representation.
// Never replace a valid empty Dim projection with stale normalized rows.
// Older Electron messages used [] as a placeholder for normalized-only data.
fn stored_assistant_blocks(
    conn: &Connection,
    id: &str,
    raw: &str,
    meta: &Value,
) -> (Vec<Value>, bool) {
    let parsed = serde_json::from_str::<Vec<Value>>(raw);
    let dim = meta["dimRunId"].is_string() || meta.get("dimTimeline").is_some_and(|v| !v.is_null());
    if let Ok(blocks) = &parsed
        && (dim || !blocks.is_empty())
        && blocks.iter().all(valid_assistant_block)
    {
        return (parsed.unwrap(), false);
    }
    let normalized = load_assistant_blocks(conn, id);
    if !normalized.is_empty() {
        return (normalized, true);
    }
    match parsed {
        Ok(mut blocks) => {
            blocks.retain(valid_assistant_block);
            (blocks, true)
        }
        // Keep plain-text transcripts, but never send corrupt JSON as model output.
        Err(_) => (
            Vec::new(),
            dim || raw.trim_start().starts_with(['[', '{'])
                || serde_json::from_str::<Value>(raw).is_ok(),
        ),
    }
}

fn finalize_message_record(conn: &Connection, mut row: RawMessageRow) -> Value {
    let norm_role = if row.role == "user" {
        "user"
    } else {
        "assistant"
    };
    let norm_status = normalize_message_status(&row.status);
    let meta = message_metadata(&row.metadata);
    if meta.as_object().is_some_and(Map::is_empty) {
        row.metadata = "{}".into();
    }
    if norm_role == "assistant" {
        let (blocks, repaired) = stored_assistant_blocks(conn, &row.id, &row.content, &meta);
        if repaired {
            row.content = Value::Array(blocks).to_string();
        }
    }
    let trace_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM deepchat_message_traces WHERE message_id = ?1",
            params![row.id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let mut rec = json!({
        "id": row.id,
        "sessionId": row.session_id,
        "orderSeq": row.order_seq,
        "role": norm_role,
        "content": row.content,
        "status": norm_status,
        "isContextEdge": row.is_context_edge,
        "metadata": row.metadata,
        "createdAt": row.created_at,
        "updatedAt": row.updated_at,
    });
    if trace_count > 0 {
        rec["traceCount"] = json!(trace_count);
    }
    rec
}

fn load_assistant_blocks(conn: &Connection, message_id: &str) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT block_type, status, text_content, tool_call_id, tool_name, tool_params, tool_response,
                action_type, image_mime_type, reasoning_start_at, reasoning_end_at, extra_json, updated_at
         FROM deepchat_assistant_blocks
         WHERE message_id = ?1 ORDER BY block_index ASC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![message_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, Option<i64>>(9)?,
            r.get::<_, Option<i64>>(10)?,
            r.get::<_, Option<String>>(11)?,
            r.get::<_, i64>(12)?,
        ))
    }) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (
        btype,
        status,
        text_content,
        tc_id,
        tc_name,
        tc_params,
        tc_resp,
        action_type,
        img_mime,
        r_start,
        r_end,
        extra_json,
        updated_at,
    ) in rows.flatten()
    {
        let mut blk = json!({
            "type": btype,
            "status": normalize_block_status(&status),
            "timestamp": r_start.unwrap_or(updated_at),
        });
        if let Some(txt) = text_content {
            blk["content"] = json!(txt);
        }
        if let (Some(rs), Some(re)) = (r_start, r_end) {
            blk["reasoning_time"] = json!({ "start": rs, "end": re });
        }
        if tc_id.is_some() || tc_name.is_some() || tc_params.is_some() || tc_resp.is_some() {
            let mut tc = Map::new();
            if let Some(v) = tc_id {
                tc.insert("id".into(), json!(v));
            }
            if let Some(v) = tc_name {
                tc.insert("name".into(), json!(v));
            }
            if let Some(v) = tc_params {
                tc.insert("params".into(), json!(v));
            }
            if let Some(v) = tc_resp {
                tc.insert("response".into(), json!(v));
            }
            blk["tool_call"] = Value::Object(tc);
        }
        if let Some(at) = action_type {
            blk["action_type"] = json!(at);
        }
        let ex = extra_json
            .as_deref()
            .map(message_metadata)
            .unwrap_or_default();
        // Electron wraps block and tool extensions. Native rows can also store
        // the block extra directly. Typed columns take precedence over extras.
        if ex["id"].is_string() {
            blk["id"] = ex["id"].clone();
        }
        if ex["timestamp"].is_number() {
            blk["timestamp"] = ex["timestamp"].clone();
        }
        if let Some(extra) = ex["toolCallExtra"].as_object() {
            let mut tool = extra.clone();
            if let Some(fields) = blk["tool_call"].as_object() {
                tool.extend(fields.clone());
            }
            blk["tool_call"] = Value::Object(tool);
        }
        if let Some(mime) = img_mime
            && let Some(data) = ex["imageData"].as_str().or_else(|| blk["content"].as_str())
        {
            blk["image_data"] = json!({ "data": data, "mimeType": mime });
        }
        if ex["extra"].is_object() {
            blk["extra"] = ex["extra"].clone();
        } else if ex.is_object() && !ex["timestamp"].is_number() && ex.get("extra").is_none() {
            blk["extra"] = ex;
        }
        if valid_assistant_block(&blk) {
            out.push(blk);
        }
    }
    out
}

fn sync_assistant_blocks(
    conn: &Connection,
    message_id: &str,
    content_json: &str,
    now: i64,
) -> Result<(), String> {
    let Ok(Value::Array(blocks)) = serde_json::from_str::<Value>(content_json) else {
        return Ok(());
    };
    conn.execute(
        "DELETE FROM deepchat_assistant_blocks WHERE message_id = ?1",
        params![message_id],
    )
    .map_err(|e| e.to_string())?;
    for (idx, blk) in blocks
        .iter()
        .filter(|b| valid_assistant_block(b))
        .enumerate()
    {
        let btype = blk["type"].as_str().unwrap();
        let status = normalize_block_status(
            blk.get("status")
                .and_then(Value::as_str)
                .unwrap_or("success"),
        );
        let text = blk.get("content").and_then(Value::as_str);
        let tc = blk.get("tool_call");
        let tc_id = tc.and_then(|v| v.get("id")).and_then(Value::as_str);
        let tc_name = tc.and_then(|v| v.get("name")).and_then(Value::as_str);
        let tc_params = tc.and_then(|v| v.get("params")).and_then(Value::as_str);
        let tc_resp = tc.and_then(|v| v.get("response")).and_then(Value::as_str);
        let action_type = blk.get("action_type").and_then(Value::as_str);
        let img_mime = blk.pointer("/image_data/mimeType").and_then(Value::as_str);
        let r_start = blk.pointer("/reasoning_time/start").and_then(Value::as_i64);
        let r_end = blk.pointer("/reasoning_time/end").and_then(Value::as_i64);
        let extra_str = blk.get("extra").map(|v| v.to_string());
        let ts = blk.get("timestamp").and_then(Value::as_i64).unwrap_or(now);
        conn.execute(
            "INSERT OR REPLACE INTO deepchat_assistant_blocks
             (message_id, block_index, block_type, status, text_content, tool_call_id, tool_name,
              tool_params, tool_response, action_type, image_mime_type, reasoning_start_at, reasoning_end_at, extra_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                message_id,
                idx as i64,
                btype,
                status,
                text,
                tc_id,
                tc_name,
                tc_params,
                tc_resp,
                action_type,
                img_mime,
                r_start,
                r_end,
                extra_str,
                ts,
            ],
        ).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn load_session_row(
    conn: &Connection,
    session_id: &str,
    status: &str,
    providers: Option<&ProviderCatalogService>,
) -> Result<Option<Value>, String> {
    conn.query_row(
        "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.is_draft,
                s.active_skills, s.disabled_agent_tools, s.subagent_enabled, s.session_kind,
                s.parent_session_id, s.subagent_meta_json, s.orchestration_policy, s.tool_mode_override,
                s.revision, s.created_at, s.updated_at,
                COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''),
                COALESCE(d.permission_mode, 'full_access'),
                d.system_prompt, d.temperature, d.top_p, d.context_length, d.max_tokens,
                d.timeout_ms, d.thinking_budget, d.reasoning_effort, d.reasoning_visibility,
                d.verbosity, d.image_generation_options_json, d.video_generation_options_json,
                m.source, m.metadata_json
         FROM new_sessions s
         LEFT JOIN deepchat_sessions d ON d.id = s.id
         LEFT JOIN deepchat_session_metadata m ON m.session_id = s.id
         WHERE s.id = ?1",
        params![session_id],
        |r| {
            let id: String = r.get(0)?;
            let aid: String = r.get(1)?;
            let title: String = r.get(2)?;
            let pdir: Option<String> = r.get(3)?;
            let is_pinned = r.get::<_, i64>(4)? != 0;
            let is_draft = r.get::<_, i64>(5)? != 0;
            let skills: Value = serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_else(|_| json!([]));
            let raw_disabled: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default();
            let disabled: Value =
                json!(crate::tools::canonicalize_disabled_tool_names(&raw_disabled));
            let subagent_en = r.get::<_, i64>(8)? != 0;
            let skind = r.get::<_, Option<String>>(9)?.unwrap_or_else(|| "regular".into());
            let parent_id: Option<String> = r.get(10)?;
            let sub_meta_raw: Option<String> = r.get(11)?;
            let orch = r.get::<_, Option<String>>(12)?.unwrap_or_else(|| "explicit".into());
            let tmode: Option<String> = r.get(13)?;
            let rev = r.get::<_, Option<i64>>(14)?.unwrap_or(0);
            let created_at: i64 = r.get(15)?;
            let updated_at: i64 = r.get(16)?;
            let pid: String = r.get(17)?;
            let mid: String = r.get(18)?;
            let perm: String = r.get(19)?;
            let model_config = providers
                .filter(|_| !pid.is_empty() && !mid.is_empty())
                .and_then(|p| p.resolve_model_config_json(conn, &pid, &mid).ok());
            let model_caps = model_config
                .as_ref()
                .and_then(|v| serde_json::from_value::<ModelCapabilities>(v.clone()).ok())
                .or_else(|| {
                    providers
                        .filter(|_| !pid.is_empty() && !mid.is_empty())
                        .map(|p| p.resolve_model_capabilities(&pid, &mid))
                });
            let gs = build_generation_settings_json(
                r.get::<_, Option<String>>(20)?,
                r.get::<_, Option<f64>>(21)?,
                r.get::<_, Option<f64>>(22)?,
                r.get::<_, Option<i64>>(23)?,
                r.get::<_, Option<i64>>(24)?,
                r.get::<_, Option<i64>>(25)?,
                r.get::<_, Option<i64>>(26)?,
                r.get::<_, Option<String>>(27)?,
                r.get::<_, Option<String>>(28)?,
                r.get::<_, Option<String>>(29)?,
                r.get::<_, Option<String>>(30)?,
                r.get::<_, Option<String>>(31)?,
                model_caps.as_ref(),
                model_config.as_ref(),
            );
            let meta_src: Option<String> = r.get(32)?;
            let meta_json: Option<String> = r.get(33)?;
            let mut obj = build_session_with_state(
                &id,
                &aid,
                &title,
                pdir,
                is_pinned,
                is_draft,
                &skind,
                parent_id,
                sub_meta_raw.as_deref(),
                &orch,
                tmode.as_deref(),
                rev,
                created_at,
                updated_at,
                status,
                &pid,
                &mid,
                meta_src.as_deref(),
                meta_json.as_deref(),
            );
            if let Some(m) = obj.as_object_mut() {
                m.insert("activeSkills".into(), skills);
                m.insert("disabledAgentTools".into(), disabled);
                m.insert("subagentEnabled".into(), json!(subagent_en));
                m.insert("permissionMode".into(), json!(normalize_permission_mode(&perm)));
                m.insert("generationSettings".into(), gs);
            }
            Ok(obj)
        },
    )
    .optional()
    .map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
fn build_session_with_state(
    id: &str,
    agent_id: &str,
    title: &str,
    project_dir: Option<String>,
    is_pinned: bool,
    is_draft: bool,
    session_kind: &str,
    parent_session_id: Option<String>,
    subagent_meta_raw: Option<&str>,
    orchestration_policy: &str,
    tool_mode_override: Option<&str>,
    revision: i64,
    created_at: i64,
    updated_at: i64,
    status: &str,
    provider_id: &str,
    model_id: &str,
    meta_source: Option<&str>,
    meta_json: Option<&str>,
) -> Value {
    let norm_kind = if session_kind == "subagent" {
        "subagent"
    } else {
        "regular"
    };
    let norm_policy = normalize_orchestration_policy(orchestration_policy);
    let norm_tmode = normalize_tool_mode_override(tool_mode_override);
    let norm_status = match status {
        "generating" => "generating",
        "error" => "error",
        _ => "idle",
    };

    let mut map = Map::new();
    map.insert("id".into(), json!(id));
    map.insert("agentId".into(), json!(agent_id));
    map.insert("title".into(), json!(title));
    map.insert(
        "projectDir".into(),
        project_dir.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    map.insert("isPinned".into(), json!(is_pinned));
    map.insert("isDraft".into(), json!(is_draft));
    map.insert("sessionKind".into(), json!(norm_kind));
    if let Some(pid) = parent_session_id.filter(|s| !s.is_empty()) {
        map.insert("parentSessionId".into(), json!(pid));
    }
    if let Some(mut sub_meta) =
        subagent_meta_raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        && sub_meta.is_object()
    {
        // Early native sessions persisted title and delegationId at the top level.
        if !sub_meta["displayName"].is_string() && sub_meta["delegationId"].is_string() {
            sub_meta["displayName"] = json!(sub_meta["title"].as_str().unwrap_or(title));
            sub_meta["targetAgentId"] = json!(agent_id);
            sub_meta["liveDelegation"] = json!({ "delegationId": sub_meta["delegationId"] });
        }
        map.insert("subagentMeta".into(), sub_meta);
    }
    map.insert("orchestrationPolicy".into(), json!(norm_policy));
    map.insert(
        "toolModeOverride".into(),
        norm_tmode.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    map.insert("createdAt".into(), json!(created_at));
    map.insert("updatedAt".into(), json!(updated_at));
    map.insert("revision".into(), json!(revision.max(0)));
    if let Some(meta_obj) = parse_valid_session_metadata(meta_source, meta_json) {
        map.insert("metadata".into(), meta_obj);
    }
    map.insert("status".into(), json!(norm_status));
    map.insert("providerId".into(), json!(provider_id));
    map.insert("modelId".into(), json!(model_id));
    Value::Object(map)
}

fn to_lightweight_session(full: &Value) -> Value {
    let mut clone = full.clone();
    if let Some(m) = clone.as_object_mut() {
        m.remove("providerId");
        m.remove("modelId");
        m.remove("generationSettings");
        m.remove("permissionMode");
        m.remove("activeSkills");
        m.remove("disabledAgentTools");
        m.remove("subagentEnabled");
    }
    clone
}

fn parse_valid_session_metadata(source: Option<&str>, raw_json: Option<&str>) -> Option<Value> {
    match source {
        Some("cli_run") => Some(json!({ "source": "cli_run" })),
        Some("cron_job") => {
            let v: Value = raw_json.and_then(|s| serde_json::from_str(s).ok())?;
            let job_id = v.get("cronJobId").and_then(Value::as_str)?;
            let run_id = v.get("cronJobRunId").and_then(Value::as_str)?;
            let sched_at = v.get("scheduledAt").and_then(Value::as_i64)?;
            Some(json!({
                "source": "cron_job",
                "cronJobId": job_id,
                "cronJobRunId": run_id,
                "scheduledAt": sched_at,
            }))
        }
        _ => None,
    }
}

fn derive_session_max_tokens(context_length: i64) -> i64 {
    let ctx = context_length.max(1);
    (ctx / 2)
        .min(DEFAULT_MODEL_MAX_TOKENS)
        .clamp(1, AGENT_REQUEST_MAX_OUTPUT_TOKENS_CAP)
}

#[allow(clippy::too_many_arguments)]
fn build_generation_settings_json(
    system_prompt: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    context_length: Option<i64>,
    max_tokens: Option<i64>,
    timeout_ms: Option<i64>,
    thinking_budget: Option<i64>,
    reasoning_effort: Option<String>,
    reasoning_visibility: Option<String>,
    verbosity: Option<String>,
    image_gen_json: Option<String>,
    video_gen_json: Option<String>,
    model_caps: Option<&ModelCapabilities>,
    model_config: Option<&Value>,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "systemPrompt".into(),
        json!(system_prompt.unwrap_or_default()),
    );
    let resolved_temp = temperature
        .or_else(|| model_config.and_then(|c| c.get("temperature").and_then(Value::as_f64)))
        .unwrap_or(0.6);
    map.insert("temperature".into(), json!(resolved_temp));
    let resolved_top_p =
        top_p.or_else(|| model_config.and_then(|c| c.get("topP").and_then(Value::as_f64)));
    if let Some(tp) = resolved_top_p.filter(|v| (0.1..=1.0).contains(v)) {
        map.insert("topP".into(), json!(tp));
    }
    let resolved_context_length = context_length
        .filter(|&v| v > 0)
        .or_else(|| model_caps.map(|c| c.context_length as i64))
        .unwrap_or(DEFAULT_MODEL_CONTEXT_LENGTH);
    let persisted_max_tokens = max_tokens.filter(|&v| v > 0);
    let resolved_max_tokens = persisted_max_tokens.unwrap_or_else(|| {
        if let Some(c) = model_caps
            && !c.derived_max_tokens
        {
            return c.max_tokens as i64;
        }
        derive_session_max_tokens(resolved_context_length)
    });

    map.insert("contextLength".into(), json!(resolved_context_length));
    map.insert("maxTokens".into(), json!(resolved_max_tokens));
    map.insert(
        "persistedMaxTokens".into(),
        persisted_max_tokens
            .map(|v| json!(v))
            .unwrap_or(Value::Null),
    );
    map.insert(
        "derivedMaxTokens".into(),
        json!(persisted_max_tokens.is_none()),
    );
    let resolved_timeout = timeout_ms
        .filter(|&v| v > 0)
        .or_else(|| {
            model_config
                .and_then(|c| c.get("timeout").and_then(Value::as_i64))
                .filter(|&v| v > 0)
        })
        .unwrap_or(120_000);
    map.insert("timeout".into(), json!(resolved_timeout));
    let resolved_thinking_budget = thinking_budget
        .or_else(|| model_config.and_then(|c| c.get("thinkingBudget").and_then(Value::as_i64)));
    if let Some(tb) = resolved_thinking_budget {
        map.insert("thinkingBudget".into(), json!(tb));
    }
    let resolved_reasoning_effort = reasoning_effort.or_else(|| {
        model_config
            .and_then(|c| c.get("reasoningEffort").and_then(Value::as_str))
            .map(String::from)
    });
    if let Some(re) = resolved_reasoning_effort.filter(|s| {
        matches!(
            s.as_str(),
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        )
    }) {
        map.insert("reasoningEffort".into(), json!(re));
    }
    let resolved_reasoning_visibility = reasoning_visibility.or_else(|| {
        model_config
            .and_then(|c| c.get("reasoningVisibility").and_then(Value::as_str))
            .map(String::from)
    });
    if let Some(rv) = resolved_reasoning_visibility.filter(|s| {
        matches!(
            s.as_str(),
            "hidden" | "summary" | "full" | "mixed" | "omitted" | "summarized"
        )
    }) {
        map.insert("reasoningVisibility".into(), json!(rv));
    }
    let resolved_verbosity = verbosity.or_else(|| {
        model_config
            .and_then(|c| c.get("verbosity").and_then(Value::as_str))
            .map(String::from)
    });
    if let Some(vb) = resolved_verbosity.filter(|s| matches!(s.as_str(), "low" | "medium" | "high"))
    {
        map.insert("verbosity".into(), json!(vb));
    }
    if let Some(ig) = image_gen_json.and_then(|s| serde_json::from_str::<Value>(&s).ok())
        && ig.is_object()
    {
        map.insert("imageGeneration".into(), ig);
    }
    if let Some(vg) = video_gen_json.and_then(|s| serde_json::from_str::<Value>(&s).ok())
        && vg.is_object()
    {
        map.insert("videoGeneration".into(), vg);
    }
    Value::Object(map)
}

fn default_generation_settings() -> Value {
    build_generation_settings_json(
        None, None, None, None, None, None, None, None, None, None, None, None, None, None,
    )
}

fn load_generation_settings(
    conn: &Connection,
    session_id: &str,
    providers: Option<&ProviderCatalogService>,
) -> Result<Option<Value>, String> {
    conn.query_row(
        "SELECT COALESCE(provider_id, ''), COALESCE(model_id, ''),
                system_prompt, temperature, top_p, context_length, max_tokens, timeout_ms,
                thinking_budget, reasoning_effort, reasoning_visibility, verbosity,
                image_generation_options_json, video_generation_options_json
         FROM deepchat_sessions WHERE id = ?1",
        params![session_id],
        |r| {
            let pid: String = r.get(0)?;
            let mid: String = r.get(1)?;
            let model_config = providers
                .filter(|_| !pid.is_empty() && !mid.is_empty())
                .and_then(|p| p.resolve_model_config_json(conn, &pid, &mid).ok());
            let model_caps = model_config
                .as_ref()
                .and_then(|v| serde_json::from_value::<ModelCapabilities>(v.clone()).ok())
                .or_else(|| {
                    providers
                        .filter(|_| !pid.is_empty() && !mid.is_empty())
                        .map(|p| p.resolve_model_capabilities(&pid, &mid))
                });
            Ok(build_generation_settings_json(
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
                r.get(12)?,
                r.get(13)?,
                model_caps.as_ref(),
                model_config.as_ref(),
            ))
        },
    )
    .optional()
    .map_err(|e| e.to_string())
}

fn reconcile_session_generation_settings_for_model(
    conn: &Connection,
    session_id: &str,
    providers: &ProviderCatalogService,
    provider_id: &str,
    model_id: &str,
) -> Result<(), String> {
    struct StoredSessionGen {
        temperature: Option<f64>,
        top_p: Option<f64>,
        context_length: Option<i64>,
        max_tokens: Option<i64>,
        thinking_budget: Option<i64>,
        reasoning_effort: Option<String>,
    }
    let row = conn
        .query_row(
            "SELECT temperature, top_p, context_length, max_tokens, thinking_budget, reasoning_effort
             FROM deepchat_sessions WHERE id = ?1",
            params![session_id],
            |r| {
                Ok(StoredSessionGen {
                    temperature: r.get(0)?,
                    top_p: r.get(1)?,
                    context_length: r.get(2)?,
                    max_tokens: r.get(3)?,
                    thinking_budget: r.get(4)?,
                    reasoning_effort: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(StoredSessionGen {
        temperature: cur_temp,
        top_p: cur_top_p,
        context_length: cur_ctx,
        max_tokens: cur_max_tok,
        thinking_budget: cur_budget,
        reasoning_effort: cur_effort,
    }) = row
    else {
        return Ok(());
    };

    let caps = providers
        .configured_capabilities(conn, provider_id, model_id)
        .unwrap_or_else(|_| providers.resolve_model_capabilities(provider_id, model_id));
    let portrait =
        providers.resolve_reasoning_portrait_with_configured(provider_id, model_id, caps.reasoning);
    let supports_reasoning = caps.reasoning || portrait.is_some();
    let api_type =
        crate::providers::ProviderCatalogService::provider_api_type_with_conn(conn, provider_id)
            .unwrap_or_default();
    let is_bedrock = api_type == "aws-bedrock" || provider_id == "aws-bedrock";
    let is_non_budget_protocol = !is_bedrock
        && !matches!(api_type.as_str(), "anthropic" | "gemini" | "vertex")
        && !crate::providers::is_zenmux_anthropic_route(provider_id, model_id)
        && !crate::providers::is_opencode_go_anthropic_route(provider_id, model_id)
        && !matches!(provider_id, "anthropic" | "gemini" | "google" | "vertex");

    let next_effort: Option<String> = if !supports_reasoning || is_bedrock {
        None
    } else {
        cur_effort.and_then(|eff| {
            let trimmed = eff.trim();
            if trimmed.is_empty() {
                return None;
            }
            let Some(ref p) = portrait else {
                return Some(trimmed.to_string());
            };
            match p.mode.as_deref() {
                Some("budget" | "fixed") => None,
                _ => {
                    let allowed = p.effective_effort_options();
                    if allowed.is_empty() {
                        if p.mode.as_deref() == Some("level") {
                            None
                        } else {
                            Some(trimmed.to_string())
                        }
                    } else if allowed.iter().any(|o| o == trimmed)
                        || (trimmed == "none" && p.default_enabled == Some(false))
                    {
                        Some(trimmed.to_string())
                    } else {
                        None
                    }
                }
            }
        })
    };

    let next_budget: Option<i64> = if !supports_reasoning || is_non_budget_protocol {
        None
    } else {
        cur_budget.and_then(|b| {
            if let Some(ref p) = portrait {
                let mode = p.mode.as_deref();
                if matches!(mode, Some("level" | "fixed"))
                    || (mode == Some("effort") && p.budget_exclusive_with_effort != Some(true))
                {
                    return None;
                }
                if b == -1 {
                    return if p.budget.as_ref().and_then(|rb| rb.auto) == Some(-1) {
                        Some(-1)
                    } else {
                        None
                    };
                }
                if b == 0 {
                    return if p.allows_budget_off() { Some(0) } else { None };
                }
                if b > 0 {
                    let min_b = p
                        .budget
                        .as_ref()
                        .and_then(|rb| rb.min)
                        .unwrap_or(1024)
                        .max(1);
                    let max_b = p
                        .budget
                        .as_ref()
                        .and_then(|rb| rb.max)
                        .unwrap_or(caps.max_tokens as i64)
                        .min(caps.max_tokens as i64)
                        .max(min_b);
                    return Some(b.clamp(min_b, max_b));
                }
                return None;
            }
            if b > 0 {
                Some(b.min(caps.max_tokens as i64).max(1024))
            } else if b == 0 {
                Some(0)
            } else {
                None
            }
        })
    };

    let reasoning_enabled = if !supports_reasoning
        || next_effort.as_deref() == Some("none")
        || next_budget == Some(0)
    {
        Some(false)
    } else if next_effort.is_some() || next_budget.is_some_and(|b| b != 0) {
        Some(true)
    } else {
        portrait.as_ref().and_then(|p| p.default_enabled)
    };
    let policy = providers.resolve_request_policy_with_conn(
        Some(conn),
        provider_id,
        model_id,
        reasoning_enabled,
        None,
        supports_reasoning,
    );
    let next_temp = match policy.temperature {
        crate::providers::RequestParamPolicy::Omit => None,
        crate::providers::RequestParamPolicy::Fixed(v) => Some(v),
        crate::providers::RequestParamPolicy::Passthrough => cur_temp,
    };
    let next_top_p = match policy.top_p {
        crate::providers::RequestParamPolicy::Omit => None,
        crate::providers::RequestParamPolicy::Fixed(v) => Some(v),
        crate::providers::RequestParamPolicy::Passthrough => cur_top_p,
    };
    let next_ctx = cur_ctx.map(|c| c.min(caps.context_length as i64).max(1));
    let next_max_tok = cur_max_tok.map(|m| m.min(caps.max_tokens as i64).max(1));

    conn.execute(
        "UPDATE deepchat_sessions
         SET temperature = ?1, top_p = ?2, context_length = ?3, max_tokens = ?4,
             thinking_budget = ?5, reasoning_effort = ?6
         WHERE id = ?7",
        params![
            next_temp,
            next_top_p,
            next_ctx,
            next_max_tok,
            next_budget,
            next_effort,
            session_id
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn apply_generation_settings_patch(
    conn: &Connection,
    session_id: &str,
    patch: &Value,
) -> Result<(), String> {
    let _ = conn.execute(
        "INSERT OR IGNORE INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
         VALUES (?1, '', '', 'full_access')",
        params![session_id],
    );
    if let Some(sp) = patch.get("systemPrompt").and_then(Value::as_str) {
        let _ = conn.execute(
            "UPDATE deepchat_sessions SET system_prompt = ?1 WHERE id = ?2",
            params![sp, session_id],
        );
    }
    // Preserve exact 0.0 temperature! Allow explicit null to reset to model default.
    if let Some(t_val) = patch.get("temperature") {
        if t_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET temperature = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(t) = t_val.as_f64() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET temperature = ?1 WHERE id = ?2",
                params![t, session_id],
            );
        }
    }
    if let Some(tp_val) = patch.get("topP") {
        if tp_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET top_p = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(tp) = tp_val.as_f64() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET top_p = ?1 WHERE id = ?2",
                params![tp, session_id],
            );
        }
    }
    if let Some(cl_val) = patch.get("contextLength") {
        if cl_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET context_length = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(cl) = cl_val.as_i64().filter(|&v| v > 0) {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET context_length = ?1 WHERE id = ?2",
                params![cl, session_id],
            );
        }
    }
    let patch_derived_max = patch
        .get("derivedMaxTokens")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(pmt_val) = patch.get("persistedMaxTokens") {
        if pmt_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET max_tokens = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(mt) = pmt_val.as_i64().filter(|&v| v > 0) {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET max_tokens = ?1 WHERE id = ?2",
                params![mt, session_id],
            );
        }
    } else if patch_derived_max {
        let _ = conn.execute(
            "UPDATE deepchat_sessions SET max_tokens = NULL WHERE id = ?1",
            params![session_id],
        );
    } else if let Some(mt_val) = patch.get("maxTokens") {
        if mt_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET max_tokens = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(mt) = mt_val.as_i64().filter(|&v| v > 0) {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET max_tokens = ?1 WHERE id = ?2",
                params![mt, session_id],
            );
        }
    }
    if let Some(to) = patch.get("timeout").and_then(Value::as_i64) {
        let _ = conn.execute(
            "UPDATE deepchat_sessions SET timeout_ms = ?1 WHERE id = ?2",
            params![to, session_id],
        );
    }
    if let Some(tb_val) = patch.get("thinkingBudget") {
        if tb_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET thinking_budget = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(tb) = tb_val.as_i64() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET thinking_budget = ?1 WHERE id = ?2",
                params![tb, session_id],
            );
        }
    }
    if let Some(re_val) = patch.get("reasoningEffort") {
        if re_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET reasoning_effort = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(re) = re_val.as_str() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET reasoning_effort = ?1 WHERE id = ?2",
                params![re, session_id],
            );
        }
    }
    if let Some(rv_val) = patch.get("reasoningVisibility") {
        if rv_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET reasoning_visibility = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(rv) = rv_val.as_str() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET reasoning_visibility = ?1 WHERE id = ?2",
                params![rv, session_id],
            );
        }
    }
    if let Some(vb_val) = patch.get("verbosity") {
        if vb_val.is_null() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET verbosity = NULL WHERE id = ?1",
                params![session_id],
            );
        } else if let Some(vb) = vb_val.as_str() {
            let _ = conn.execute(
                "UPDATE deepchat_sessions SET verbosity = ?1 WHERE id = ?2",
                params![vb, session_id],
            );
        }
    }
    if let Some(ig) = patch.get("imageGeneration").filter(|v| v.is_object()) {
        let _ = conn.execute(
            "UPDATE deepchat_sessions SET image_generation_options_json = ?1 WHERE id = ?2",
            params![ig.to_string(), session_id],
        );
    }
    if let Some(vg) = patch.get("videoGeneration").filter(|v| v.is_object()) {
        let _ = conn.execute(
            "UPDATE deepchat_sessions SET video_generation_options_json = ?1 WHERE id = ?2",
            params![vg.to_string(), session_id],
        );
    }
    let _ = conn.execute(
        "UPDATE new_sessions SET updated_at = ?1, revision = revision + 1 WHERE id = ?2",
        params![now_ms(), session_id],
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn append_tape_entry(
    conn: &Connection,
    session_id: &str,
    kind: &str,
    name: Option<&str>,
    source_type: Option<&str>,
    source_id: Option<&str>,
    payload: &Value,
    now: i64,
) -> i64 {
    let next_tape_id: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(entry_id), 0) + 1 FROM deepchat_tape_entries WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .unwrap_or(1);
    let _ = conn.execute(
        "INSERT INTO deepchat_tape_entries (session_id, entry_id, kind, name, source_type, source_id, payload_json, meta_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '{}', ?8)",
        params![
            session_id,
            next_tape_id,
            kind,
            name,
            source_type,
            source_id,
            payload.to_string(),
            now,
        ],
    );
    next_tape_id
}

fn tape_incarnation_and_max(conn: &Connection, session_id: &str) -> (String, i64) {
    let max_id: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(entry_id), 0) FROM deepchat_tape_entries WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let created_at: i64 = conn
        .query_row(
            "SELECT created_at FROM new_sessions WHERE id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .unwrap_or(1);
    (format!("inc-{session_id}-{created_at}"), max_id.max(0))
}

#[allow(clippy::too_many_arguments)]
fn build_tape_fact_record(
    entry_id: i64,
    kind: &str,
    name: Option<String>,
    source_type: Option<String>,
    source_id: Option<String>,
    source_seq: Option<i64>,
    payload_json: &str,
    meta_json: &str,
    created_at: i64,
) -> Value {
    let norm_kind = normalize_tape_kind(kind);
    let family = match norm_kind {
        "anchor" => "anchor",
        "message" => "message",
        "tool_call" | "tool_result" => "tool",
        "context" => "context",
        _ => "other",
    };
    let parsed_payload = serde_json::from_str::<Value>(payload_json).ok();
    let parsed_meta = serde_json::from_str::<Value>(meta_json).ok();

    let mut rec = json!({
        "recordType": "fact",
        "key": format!("entry:{}", entry_id.max(1)),
        "entryId": entry_id.max(1),
        "kind": norm_kind,
        "family": family,
        "name": name,
        "createdAt": created_at.max(0),
        "hashes": {
            "payloadHash": sha256_hex(payload_json.as_bytes()),
            "metaHash": sha256_hex(meta_json.as_bytes()),
        },
        "integrity": "valid",
    });
    if let Some(st) = source_type.filter(|s| {
        matches!(
            s.as_str(),
            "session"
                | "message"
                | "assistant_block"
                | "tool_call"
                | "tool_result"
                | "runtime_event"
                | "migration"
                | "summary"
                | "fork"
                | "subagent"
        )
    }) {
        rec["sourceType"] = json!(st);
    }
    if let Some(ref sid) = source_id.as_ref().filter(|s| !s.is_empty()) {
        rec["sourceId"] = json!(sid);
        if norm_kind == "message" {
            rec["messageId"] = json!(sid);
        }
    }
    if let Some(sq) = source_seq.filter(|&v| v >= 0) {
        rec["sourceSeq"] = json!(sq);
    }

    let run_id = parsed_payload
        .as_ref()
        .and_then(|v| v.get("runId"))
        .or_else(|| parsed_meta.as_ref().and_then(|v| v.get("runId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(rid) = run_id {
        rec["runId"] = json!(rid);
    }
    let msg_id = parsed_payload
        .as_ref()
        .and_then(|v| v.get("messageId"))
        .or_else(|| parsed_meta.as_ref().and_then(|v| v.get("messageId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(mid) = msg_id {
        rec["messageId"] = json!(mid);
    }
    let tc_id = parsed_payload
        .as_ref()
        .and_then(|v| v.get("toolCallId"))
        .or_else(|| parsed_meta.as_ref().and_then(|v| v.get("toolCallId")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let Some(tid) = tc_id {
        rec["providerToolCallId"] = json!(tid);
    }

    let mut facts = Map::new();
    if let Some(ref payload) = parsed_payload {
        if let Some(tool_name) = payload.get("toolName").and_then(Value::as_str) {
            facts.insert("toolName".into(), json!(tool_name));
            facts.insert(
                "toolSource".into(),
                json!(
                    payload
                        .get("toolSource")
                        .and_then(Value::as_str)
                        .filter(|s| matches!(*s, "agent" | "mcp"))
                        .unwrap_or("agent")
                ),
            );
        }
        if let Some(status) = payload.get("status").and_then(Value::as_str) {
            facts.insert("status".into(), json!(status));
        }
        if let Some(is_err) = payload.get("isError").and_then(Value::as_bool) {
            facts.insert("isError".into(), json!(is_err));
        } else if let Some(status) = payload.get("status").and_then(Value::as_str)
            && matches!(status, "error" | "denied" | "interrupted")
        {
            facts.insert("isError".into(), json!(true));
        }
        if let Some(preview) = payload
            .get("summary")
            .or_else(|| payload.get("errorSummary"))
            .or_else(|| payload.get("contentPreview"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            facts.insert(
                "contentPreview".into(),
                json!(redact_tape_text(preview, 240)),
            );
        } else if let Some(tool_name) = payload.get("toolName").and_then(Value::as_str) {
            let st = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(norm_kind);
            facts.insert(
                "contentPreview".into(),
                json!(format!("{tool_name} ({st})")),
            );
        }
        if let Some(pid) = payload
            .get("providerId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            facts.insert("providerId".into(), json!(pid));
        }
        if let Some(mid) = payload
            .get("modelId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            facts.insert("modelId".into(), json!(mid));
        }
    }
    if !facts.is_empty() {
        rec["facts"] = Value::Object(facts);
    }
    rec
}

#[allow(clippy::too_many_arguments)]
fn build_tape_record_detail(
    entry_id: i64,
    kind: &str,
    name: Option<String>,
    source_type: Option<String>,
    source_id: Option<String>,
    source_seq: Option<i64>,
    provenance_key: Option<String>,
    payload_json: &str,
    meta_json: &str,
    created_at: i64,
) -> Value {
    let record = build_tape_fact_record(
        entry_id,
        kind,
        name,
        source_type.clone(),
        source_id.clone(),
        source_seq,
        payload_json,
        meta_json,
        created_at,
    );
    let mut prov = Map::new();
    if let Some(st) = record.get("sourceType").cloned() {
        prov.insert("sourceType".into(), st);
    }
    if let Some(sid) = source_id.filter(|s| !s.is_empty()) {
        prov.insert("sourceId".into(), json!(sid));
    }
    if let Some(sq) = source_seq.filter(|&v| v >= 0) {
        prov.insert("sourceSeq".into(), json!(sq));
    }
    if let Some(pk) = provenance_key.filter(|s| !s.is_empty()) {
        prov.insert("provenanceKey".into(), json!(pk));
    }
    let parsed_data = serde_json::from_str::<Value>(payload_json)
        .ok()
        .map(|v| redact_tape_json_value(&v, 0));
    let mut detail = json!({
        "record": record,
        "disclosure": if parsed_data.is_some() { "structured" } else { "metadata_only" },
        "provenance": Value::Object(prov),
        "hashes": {
            "payloadHash": sha256_hex(payload_json.as_bytes()),
            "metaHash": sha256_hex(meta_json.as_bytes()),
        },
        "sizes": {
            "payloadBytes": payload_json.len(),
            "metaBytes": meta_json.len(),
        },
    });
    if let Some(d) = parsed_data {
        detail["data"] = d;
    }
    detail
}

/// D02: Authoritative terminal projection for `message.assistant` tape facts, derived from
/// `deepchat_messages` so list, detail, support-trace export, and live subscriptions stay 100%
/// consistent without mutating append-only tape rows or creating duplicate terminal entries.
#[derive(Debug, Clone)]
struct AssistantMessageProjection {
    status: String,
    is_error: bool,
    error_summary: Option<String>,
}

fn is_assistant_message_tape_record(rec: &Value) -> bool {
    if rec.get("kind").and_then(Value::as_str) != Some("message") {
        return false;
    }
    rec.get("name").and_then(Value::as_str) == Some("message.assistant")
}

fn extract_concise_assistant_error_summary(blocks: &[Value], meta: &Value) -> String {
    if let Some(err_text) = blocks
        .iter()
        .rev()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("error"))
        .and_then(|b| b.get("content").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let first_line = err_text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or(err_text);
        return redact_tape_text(first_line, 200);
    }
    if blocks.iter().any(|b| {
        let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
        let atype = b.get("action_type").and_then(Value::as_str).unwrap_or("");
        ((btype == "action" && atype == "question_request") || btype == "question")
            && b.pointer("/extra/interrupted").and_then(Value::as_bool) == Some(true)
    }) {
        return "Interrupted while waiting for user answer".to_string();
    }
    if blocks.iter().any(|b| {
        b.get("type").and_then(Value::as_str) == Some("action")
            && b.get("action_type").and_then(Value::as_str) == Some("tool_call_permission")
            && b.pointer("/extra/interrupted").and_then(Value::as_bool) == Some(true)
    }) {
        return "Interrupted while waiting for tool approval".to_string();
    }
    if meta.get("interrupted").and_then(Value::as_bool) == Some(true)
        || meta.get("runOutcome").and_then(Value::as_str) == Some("interrupted")
    {
        return "Turn interrupted before completion".to_string();
    }
    if let Some(m_err) = meta
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let first_line = m_err
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or(m_err);
        return redact_tape_text(first_line, 200);
    }
    "Assistant message failed".to_string()
}

fn derive_assistant_message_projection(
    db_status: &str,
    content_json: &str,
    metadata_json: &str,
) -> AssistantMessageProjection {
    let norm = normalize_message_status(db_status);
    let meta: Value = serde_json::from_str(metadata_json).unwrap_or_else(|_| json!({}));
    let blocks: Vec<Value> = serde_json::from_str::<Value>(content_json)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();

    let run_outcome = meta.get("runOutcome").and_then(Value::as_str);
    let stop_reason = meta.get("stopReason").and_then(Value::as_str);
    let has_cancelled_acp_block = blocks.iter().any(|b| {
        b.get("type").and_then(Value::as_str) == Some("error")
            && (b.pointer("/extra/acpStatus").and_then(Value::as_str) == Some("cancelled")
                || b.pointer("/extra/stopReason").and_then(Value::as_str) == Some("cancelled"))
    });
    let is_cancelled = matches!(run_outcome, Some("cancelled" | "canceled"))
        || matches!(stop_reason, Some("cancelled" | "canceled"))
        || has_cancelled_acp_block;

    if is_cancelled && norm != "pending" {
        return AssistantMessageProjection {
            status: "cancelled".to_string(),
            is_error: false,
            error_summary: Some("Cancelled".to_string()),
        };
    }

    match norm {
        "error" => AssistantMessageProjection {
            status: "error".to_string(),
            is_error: true,
            error_summary: Some(extract_concise_assistant_error_summary(&blocks, &meta)),
        },
        "sent" => AssistantMessageProjection {
            status: "sent".to_string(),
            is_error: false,
            error_summary: None,
        },
        _ => AssistantMessageProjection {
            status: "pending".to_string(),
            is_error: false,
            error_summary: None,
        },
    }
}

fn load_session_assistant_projections(
    conn: &Connection,
    session_id: &str,
) -> HashMap<String, AssistantMessageProjection> {
    let mut map = HashMap::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, status, content, COALESCE(metadata, '{}')
         FROM deepchat_messages
         WHERE session_id = ?1 AND role = 'assistant'",
    ) else {
        return map;
    };
    let Ok(rows) = stmt.query_map(params![session_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    }) else {
        return map;
    };
    for (mid, status, content, meta) in rows.flatten() {
        map.insert(
            mid,
            derive_assistant_message_projection(&status, &content, &meta),
        );
    }
    map
}

fn load_single_assistant_projection(
    conn: &Connection,
    message_id: &str,
) -> Option<AssistantMessageProjection> {
    conn.query_row(
        "SELECT status, content, COALESCE(metadata, '{}')
         FROM deepchat_messages
         WHERE id = ?1 AND role = 'assistant'",
        params![message_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )
    .optional()
    .ok()
    .flatten()
    .map(|(status, content, meta)| derive_assistant_message_projection(&status, &content, &meta))
}

fn apply_assistant_projection_to_fact_record(rec: &mut Value, proj: &AssistantMessageProjection) {
    let Some(rec_obj) = rec.as_object_mut() else {
        return;
    };
    let facts = rec_obj
        .entry("facts".to_string())
        .or_insert_with(|| json!({}));
    if let Some(fmap) = facts.as_object_mut() {
        fmap.insert("status".into(), json!(proj.status));
        fmap.insert("isError".into(), json!(proj.is_error));
        if let Some(ref summary) = proj.error_summary {
            fmap.insert("contentPreview".into(), json!(summary));
        }
    }
}

fn apply_assistant_projection_to_record_detail(
    detail: &mut Value,
    proj: &AssistantMessageProjection,
) {
    if let Some(rec) = detail.get_mut("record") {
        apply_assistant_projection_to_fact_record(rec, proj);
    }
    if let Some(data_map) = detail.get_mut("data").and_then(Value::as_object_mut) {
        data_map.insert("status".into(), json!(proj.status));
        data_map.insert("isError".into(), json!(proj.is_error));
        if let Some(ref summary) = proj.error_summary {
            data_map.insert("errorSummary".into(), json!(summary));
        }
    }
}

fn map_pending_input_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let payload_raw: String = r.get(4)?;
    let payload: Value =
        serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({ "text": payload_raw }));
    let blocking_raw: Option<String> = r.get(10)?;
    let blocking: Value = blocking_raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let msg_ids_raw: String = r
        .get::<_, Option<String>>(11)?
        .unwrap_or_else(|| "[]".into());
    let msg_ids: Value = serde_json::from_str(&msg_ids_raw).unwrap_or_else(|_| json!([]));
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "sessionId": r.get::<_, String>(1)?,
        "mode": r.get::<_, String>(2)?,
        "state": r.get::<_, String>(3)?,
        "payload": payload,
        "queueOrder": r.get::<_, Option<i64>>(5)?,
        "claimedAt": r.get::<_, Option<i64>>(6)?,
        "consumedAt": r.get::<_, Option<i64>>(7)?,
        "createdAt": r.get::<_, i64>(8)?,
        "updatedAt": r.get::<_, i64>(9)?,
        "blocking": blocking,
        "messageIds": msg_ids,
        "assistantMessageId": r.get::<_, Option<String>>(12)?,
    }))
}

fn skill_workspace(db: &Connection, sid: &str) -> Result<Option<String>, String> {
    db.query_row(
        "SELECT project_dir FROM new_sessions WHERE id=?1",
        [sid],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

fn has_input_skills(input: &Value) -> bool {
    input["activeSkills"]
        .as_array()
        .is_some_and(|names| !names.is_empty())
        || input["inlineItems"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["type"] == "skill"))
}

fn retain_input_skills(input: &mut Value, keep: impl Fn(&str) -> bool) {
    if let Some(names) = input.get_mut("activeSkills").and_then(Value::as_array_mut) {
        names.retain(|name| name.as_str().is_some_and(&keep));
    }
    if let Some(items) = input.get_mut("inlineItems").and_then(Value::as_array_mut) {
        items.retain(|item| {
            item["type"] != "skill"
                || item["skillName"]
                    .as_str()
                    .or_else(|| item["name"].as_str())
                    .is_some_and(&keep)
        });
    }
}

fn normalize_pending_payload(db: &Connection, sid: &str, content: &Value) -> Result<Value, String> {
    let mut input = if let Some(s) = content.as_str() {
        json!({ "text": s })
    } else if content.is_object() {
        content.clone()
    } else {
        json!({ "text": "" })
    };
    if has_input_skills(&input) {
        let dir = skill_workspace(db, sid)?;
        if input
            .get("skillProjectDir")
            .is_some_and(|v| v.as_str() != dir.as_deref())
        {
            retain_input_skills(&mut input, |_| false);
        }
        // Null is a real workspace choice. Missing means a legacy input.
        input["skillProjectDir"] = json!(dir);
    }
    Ok(input)
}

fn validate_delegation_prompt(prompt: &str) -> Result<(), String> {
    if prompt.len() > 64 * 1024 || prompt.contains('\0') {
        return Err("Delegation prompt must be at most 64 KiB and contain no NUL".into());
    }
    Ok(())
}

fn queue_delegation_turn(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    seq: i64,
    prompt: &str,
    now: i64,
) -> Result<(), String> {
    let kind = if seq == 1 { "initial" } else { "follow_up" };
    tx.execute(
        "INSERT INTO live_delegation_turns
         (turn_id, delegation_id, seq, kind, prompt, status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?6)",
        params![uuid::Uuid::new_v4().to_string(), id, seq, kind, prompt, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn delegation_title(title: &str) -> String {
    // The shared contract bounds JS strings in UTF-16 code units.
    let mut units = 0;
    title
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 160
        })
        .collect()
}

fn delegation_preview(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(2048));
    text
}

fn map_live_delegation_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let id: String = r.get(0)?;
    let parent_sid: String = r.get(1)?;
    let child_sid: Option<String> = r.get(2)?;
    let slot_id: String = r
        .get::<_, Option<String>>(3)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".into());
    let target_aid: String = r
        .get::<_, Option<String>>(4)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "deepchat".into());
    let title_raw: String = r.get(5)?;
    let title = if title_raw.trim().is_empty() {
        "Subagent".to_string()
    } else {
        delegation_title(&title_raw)
    };
    let status_raw: String = r.get(6)?;
    let status = match status_raw.as_str() {
        "queued" | "running" | "waiting_permission" | "waiting_question" | "idle" | "failed"
        | "interrupted" => status_raw,
        _ => "idle".into(),
    };
    let last_turn_seq: i64 = r.get::<_, Option<i64>>(7)?.unwrap_or(0).max(0);
    let last_summary: Option<String> = r.get(8)?;
    let last_error: Option<String> = r.get(9)?;
    let created_at: i64 = r.get::<_, i64>(10)?.max(0);
    let updated_at: i64 = r.get::<_, i64>(11)?.max(0);
    let revision: i64 = r.get::<_, Option<i64>>(12)?.unwrap_or(0).max(0);
    Ok(json!({
        "schemaVersion": 1,
        "id": id,
        "parentSessionId": parent_sid,
        "childSessionId": child_sid,
        "slotId": slot_id,
        "targetAgentId": target_aid,
        "title": title,
        "status": status,
        "lastTurnSeq": last_turn_seq,
        "summaryPreview": last_summary.filter(|s| !s.is_empty()).map(delegation_preview),
        "errorPreview": last_error.filter(|s| !s.is_empty()).map(delegation_preview),
        "createdAt": created_at,
        "updatedAt": updated_at,
        "revision": revision,
    }))
}

fn delegation_evaluation(evaluation: Value, reference: Value) -> Value {
    if !reference["evaluationHash"].is_string()
        || reference["evaluationHash"] != evaluation["evaluationHash"]
    {
        return Value::Null;
    }
    let mut records = evaluation["records"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let status = if evaluation["schemaVersion"] == 1 {
        let mut format = "valid";
        for record in &mut records {
            let outcome = match record["outcome"].as_str() {
                Some("passed") => "valid",
                Some("failed") => "invalid",
                _ => "indeterminate",
            };
            if outcome == "invalid" || format == "valid" {
                format = outcome;
            }
            record["outcome"] = json!(outcome);
        }
        json!(format)
    } else {
        evaluation["formatStatus"].clone()
    };
    records.retain(|r| r["outcome"] != "valid");
    let omitted = evaluation["omittedRecordCount"]
        .as_u64()
        .unwrap_or(0)
        .saturating_add(records.len().saturating_sub(4) as u64);
    records.truncate(4);
    json!({
        "evaluationKind": "handoff_format",
        "formatStatus": status,
        "reasonCodes": evaluation["reasonCodes"],
        "candidate": evaluation["candidate"],
        "evidence": records,
        "evaluationRef": reference,
        "omittedEvidenceCount": omitted,
    })
}

fn load_live_delegation_turns(
    conn: &Connection,
    delegation_id: &str,
) -> Result<Vec<Value>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT turn_id, seq, kind, status, prompt, result_summary, error,
                    result_ref_json, tape_receipt_json, evaluation_json, evaluation_ref_json,
                    effect_state, effect_evidence_json, created_at, started_at, updated_at, completed_at
             FROM live_delegation_turns WHERE delegation_id = ?1 ORDER BY seq ASC LIMIT 20",
        )
        .map_err(|e| e.to_string())?;
    stmt.query_map(params![delegation_id], |r| {
        let stored = |index: usize| -> rusqlite::Result<Value> {
            Ok(r.get::<_, Option<String>>(index)?
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Value::Null))
        };
        let preview = |index: usize| -> rusqlite::Result<Option<String>> {
            Ok(r.get::<_, Option<String>>(index)?
                .filter(|s| !s.is_empty())
                .map(delegation_preview))
        };
        Ok(json!({
            "id": r.get::<_, String>(0)?,
            "delegationId": delegation_id,
            "seq": r.get::<_, i64>(1)?,
            "kind": r.get::<_, String>(2)?,
            "status": r.get::<_, String>(3)?,
            "promptPreview": delegation_preview(r.get(4)?),
            "resultPreview": preview(5)?,
            "errorPreview": preview(6)?,
            "resultRef": stored(7)?,
            "tapeReceipt": stored(8)?,
            "evaluation": delegation_evaluation(stored(9)?, stored(10)?),
            "effectState": r.get::<_, String>(11)?,
            "effectEvidence": stored(12)?,
            "createdAt": r.get::<_, i64>(13)?,
            "startedAt": r.get::<_, Option<i64>>(14)?,
            "updatedAt": r.get::<_, i64>(15)?,
            "completedAt": r.get::<_, Option<i64>>(16)?,
        }))
    })
    .map_err(|e| e.to_string())?
    .collect::<rusqlite::Result<Vec<_>>>()
    .map_err(|e| e.to_string())
}

pub(crate) fn set_session_project_dir(
    tx: &rusqlite::Transaction<'_>,
    sid: &str,
    dir: Option<&str>,
    now: i64,
) -> Result<(), String> {
    let (agent, previous, raw): (String, Option<String>, String) = tx
        .query_row(
            "SELECT agent_id, project_dir, active_skills FROM new_sessions WHERE id = ?1",
            [sid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    if previous.as_deref() == dir {
        return Ok(());
    }
    let mut selected: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
    let pending = tx
        .prepare(
            "SELECT id, payload_json FROM deepchat_pending_inputs
             WHERE session_id = ?1 AND state != 'consumed'",
        )
        .and_then(|mut stmt| {
            stmt.query_map([sid], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(|e| e.to_string())?;
    if !selected.is_empty() || !pending.is_empty() {
        let shared = crate::skills::shared_global_skills(tx, &agent, previous.as_deref(), dir);
        selected.retain(|name| shared.contains(name));
        // An unsent request can reselect a skill when the queue drains. Leave
        // committed history and the active Dim run's snapshot untouched.
        for (id, raw) in pending {
            let mut input: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            if has_input_skills(&input) {
                retain_input_skills(&mut input, |name| shared.contains(name));
                input["skillProjectDir"] = json!(dir);
                tx.execute(
                    "UPDATE deepchat_pending_inputs SET payload_json=?1, updated_at=?2 WHERE id=?3",
                    params![input.to_string(), now, id],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    tx.execute(
        "UPDATE new_sessions SET project_dir=?1, active_skills=?2, updated_at=?3,
         revision=revision+1 WHERE id=?4",
        params![dir, json!(selected).to_string(), now, sid],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn copy_session_settings(conn: &Connection, source: &str, destination: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE new_sessions SET (active_skills, disabled_agent_tools, orchestration_policy, tool_mode_override) =
            (SELECT active_skills, disabled_agent_tools, orchestration_policy, tool_mode_override
             FROM new_sessions WHERE id = ?1) WHERE id = ?2",
        params![source, destination],
    ).map_err(|e| e.to_string())?;
    // Copy stored overrides only. Derived context and output limits belong to the selected model.
    conn.execute(
        "UPDATE deepchat_sessions SET (permission_mode, system_prompt, temperature, top_p, context_length,
            max_tokens, timeout_ms, thinking_budget, reasoning_effort, reasoning_visibility, verbosity,
            force_interleaved_thinking_compat, image_generation_options_json, video_generation_options_json) =
            (SELECT permission_mode, system_prompt, temperature, top_p, context_length, max_tokens, timeout_ms,
             thinking_budget, reasoning_effort, reasoning_visibility, verbosity, force_interleaved_thinking_compat,
             image_generation_options_json, video_generation_options_json FROM deepchat_sessions WHERE id = ?1)
         WHERE id = ?2 AND EXISTS (SELECT 1 FROM deepchat_sessions WHERE id = ?1)",
        params![source, destination],
    ).map_err(|e| e.to_string())?;
    Ok(())
}

// Refresh the limits even for a restored child. A follow-up must not regain
// actions the parent or the target agent no longer permits.
fn apply_delegation_limits(
    conn: &rusqlite::Transaction<'_>,
    parent_id: &str,
    child_id: &str,
    first: bool,
) -> Result<(), String> {
    let parent =
        load_session_row(conn, parent_id, "idle", None)?.ok_or("Missing parent session")?;
    let child = load_session_row(conn, child_id, "idle", None)?.ok_or("Missing child session")?;
    if child["parentSessionId"] != parent_id || child["sessionKind"] != "subagent" {
        return Err("Delegation child does not belong to this parent".into());
    }
    let target = child["agentId"].as_str().ok_or("Missing child agent")?;
    let current = parent["agentId"].as_str().ok_or("Missing parent agent")?;
    let cfg = if target != current {
        let enabled: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE id=?1 AND enabled=1 AND agent_type='deepchat')",
            params![target], |r| r.get(0),
        ).map_err(|e| e.to_string())?;
        if !enabled {
            return Err("Subagent target is unavailable".into());
        }
        resolved_agent_config(conn, target)?
    } else {
        Value::Null
    };
    if first {
        copy_session_settings(conn, parent_id, child_id)?;
        if let Some(preset) = cfg.get("defaultModelPreset").filter(|v| !v.is_null()) {
            let (pid, mid) = model_pair(preset).ok_or("Invalid subagent model preset")?;
            let enabled: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM providers p JOIN model_status ms ON ms.provider_id=p.id
                 WHERE p.id=?1 AND ms.model_id=?2 AND p.enabled=1 AND ms.enabled=1)",
                params![pid, mid], |r| r.get(0),
            ).map_err(|e| e.to_string())?;
            if !enabled {
                return Err("Subagent default model is unavailable".into());
            }
            if child["providerId"] != pid || child["modelId"] != mid {
                // Model-specific limits are resolved from the target model.
                conn.execute(
                    "UPDATE deepchat_sessions SET provider_id=?1, model_id=?2, temperature=NULL,
                     top_p=NULL, context_length=NULL, max_tokens=NULL, timeout_ms=NULL,
                     thinking_budget=NULL, reasoning_effort=NULL, reasoning_visibility=NULL,
                     verbosity=NULL, force_interleaved_thinking_compat=NULL,
                     image_generation_options_json=NULL, video_generation_options_json=NULL
                     WHERE id=?3",
                    params![pid, mid, child_id],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        if let Some(prompt) = cfg["systemPrompt"].as_str() {
            conn.execute(
                "UPDATE deepchat_sessions SET system_prompt=?1 WHERE id=?2",
                params![prompt, child_id],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    let inputs = [&parent, &child, &cfg];
    let raw = inputs
        .iter()
        .filter_map(|source| source["disabledAgentTools"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect::<Vec<_>>();
    let tools = crate::tools::canonicalize_disabled_tool_names(&raw);
    let mode = inputs
        .iter()
        .filter_map(|source| source["permissionMode"].as_str())
        .min_by_key(|mode| match *mode {
            "full_access" => 2,
            "auto_approve" => 1,
            _ => 0,
        })
        .unwrap_or("default");
    let mode = normalize_permission_mode(mode);
    conn.execute(
        "UPDATE deepchat_sessions SET permission_mode=?1 WHERE id=?2",
        params![mode, child_id],
    )
    .map_err(|e| e.to_string())?;
    if parent["projectDir"] != child["projectDir"] {
        set_session_project_dir(conn, child_id, parent["projectDir"].as_str(), now_ms())?;
    }
    conn.execute(
        "UPDATE new_sessions SET disabled_agent_tools=?1 WHERE id=?2",
        params![json!(tools).to_string(), child_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn model_pair(preset: &Value) -> Option<(&str, &str)> {
    let provider = preset["providerId"].as_str()?.trim();
    let model = preset["modelId"].as_str()?.trim();
    (!provider.is_empty() && !model.is_empty()).then_some((provider, model))
}

// Resolve once at creation. An explicit empty list or cleared prompt overrides the agent.
fn apply_session_assignment(
    conn: &Connection,
    sid: &str,
    agent_id: &str,
    provider_id: &str,
    input: &Value,
) -> Result<(), String> {
    let cfg = if provider_id == "acp" {
        Value::Null
    } else {
        resolved_agent_config(conn, agent_id)?
    };
    let disabled = input["disabledAgentTools"]
        .as_array()
        .or_else(|| cfg["disabledAgentTools"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect::<Vec<_>>();
    let tools = crate::tools::canonicalize_disabled_tool_names(&disabled);
    let permission = normalize_permission_mode(
        input["permissionMode"]
            .as_str()
            .or_else(|| cfg["permissionMode"].as_str())
            .unwrap_or("full_access"),
    );
    let mode = normalize_tool_mode_override(
        input
            .get("toolModeOverride")
            .unwrap_or(&cfg["defaultToolMode"])
            .as_str(),
    );
    let workspace = input
        .get("projectDir")
        .unwrap_or(&cfg["defaultProjectPath"])
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    conn.execute(
        "UPDATE new_sessions SET disabled_agent_tools=?1, tool_mode_override=?2,
                project_dir=COALESCE(project_dir, ?3) WHERE id=?4",
        params![json!(tools).to_string(), mode, workspace, sid],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE deepchat_sessions SET permission_mode=?1, system_prompt=?2 WHERE id=?3",
        params![permission, cfg["systemPrompt"].as_str(), sid],
    )
    .map_err(|e| e.to_string())?;
    if let Some(gs) = input.get("generationSettings").filter(|v| v.is_object()) {
        apply_generation_settings_patch(conn, sid, gs)?;
    }
    Ok(())
}

fn normalize_permission_mode(mode: &str) -> &'static str {
    match mode {
        "full_access" => "full_access",
        "auto_approve" => "auto_approve",
        _ => "default",
    }
}

pub(crate) fn normalize_tool_mode_override(raw: Option<&str>) -> Option<&'static str> {
    match raw.map(str::trim) {
        Some("agent") => Some("agent"),
        Some("code") => Some("code"),
        Some("minimal") | Some("prompt") => Some("minimal"),
        _ => None,
    }
}

fn extract_default_tool_mode_from_json_str(raw: &str) -> Option<&'static str> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    normalize_tool_mode_override(
        val.get("defaultToolMode")
            .or_else(|| val.get("default_tool_mode"))
            .and_then(Value::as_str),
    )
}

fn agent_config_disables_subagents(cfg_raw: Option<&str>) -> bool {
    cfg_raw
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.get("subagentEnabled").and_then(Value::as_bool))
        == Some(false)
}

fn extract_image_model_pair_from_value(val: &Value) -> Option<(String, String)> {
    model_pair(val).map(|(provider, model)| (provider.to_owned(), model.to_owned()))
}

fn extract_image_model_pair_from_json_str(raw: &str) -> Option<(String, String)> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    for ptr in [
        "/imageGenerationModel",
        "/defaultImageGenerationModel",
        "/media/imageModel",
    ] {
        if let Some(v) = val.pointer(ptr)
            && let Some(pair) = extract_image_model_pair_from_value(v)
        {
            return Some(pair);
        }
    }
    None
}

fn looks_like_image_model_id(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    lower.contains("image")
        || lower.contains("dall-e")
        || lower.contains("flux")
        || lower.contains("imagen")
}

fn extract_video_model_pair_from_json_str(raw: &str) -> Option<(String, String)> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    for ptr in [
        "/videoGenerationModel",
        "/defaultVideoGenerationModel",
        "/media/videoModel",
    ] {
        if let Some(v) = val.pointer(ptr)
            && let Some(pair) = extract_image_model_pair_from_value(v)
        {
            return Some(pair);
        }
    }
    None
}

fn looks_like_video_model_id(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    lower.contains("video")
        || lower.contains("sora")
        || lower.contains("veo")
        || lower.contains("kling")
}

pub(crate) fn redact_tape_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars + 16));
    let mut tokens = raw.split_whitespace().peekable();
    let mut first = true;
    while let Some(tok) = tokens.next() {
        if !first {
            out.push(' ');
        }
        first = false;
        let lower = tok.to_ascii_lowercase();
        if lower == "bearer" || lower == "basic" {
            out.push_str(tok);
            if tokens.next().is_some() {
                out.push_str(" [REDACTED]");
            }
            continue;
        }
        if let Some((k, v)) = tok.split_once('=') {
            let kl = k.to_ascii_lowercase();
            if kl.contains("key")
                || kl.contains("token")
                || kl.contains("secret")
                || kl.contains("password")
                || kl.contains("passwd")
                || kl.contains("auth")
                || v.starts_with("sk-")
                || v.starts_with("ghp_")
            {
                out.push_str(k);
                out.push_str("=[REDACTED]");
                continue;
            }
        }
        if let Some((k, _)) = tok.split_once(':') {
            let kl = k.to_ascii_lowercase();
            if matches!(
                kl.as_str(),
                "authorization" | "x-api-key" | "api-key" | "apikey"
            ) {
                out.push_str(k);
                out.push_str(":[REDACTED]");
                continue;
            }
        }
        if tok.starts_with("sk-")
            || tok.starts_with("ghp_")
            || tok.starts_with("gho_")
            || tok.starts_with("AKIA")
            || tok.starts_with("dcn1:")
        {
            out.push_str("[REDACTED]");
            continue;
        }
        out.push_str(tok);
        if out.chars().count() >= max_chars {
            break;
        }
    }
    if out.chars().count() > max_chars {
        let truncated: String = out.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{truncated}...")
    } else {
        out
    }
}

fn redact_tape_json_value(val: &Value, depth: usize) -> Value {
    if depth > 6 {
        return json!("[TRUNCATED]");
    }
    match val {
        Value::String(s) => json!(redact_tape_text(s, 320)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(32)
                .map(|v| redact_tape_json_value(v, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let kl = k.to_ascii_lowercase();
                if kl.contains("secret")
                    || kl.contains("password")
                    || kl.contains("apikey")
                    || kl.contains("api_key")
                    || kl.contains("token")
                    || kl == "authorization"
                {
                    out.insert(k.clone(), json!("[REDACTED]"));
                } else {
                    out.insert(k.clone(), redact_tape_json_value(v, depth + 1));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub(crate) fn ensure_html_render_panels_table(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS deepchat_html_render_panels (
            panel_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            message_id TEXT,
            block_id TEXT,
            title TEXT NOT NULL,
            html TEXT NOT NULL,
            height INTEGER,
            sections_json TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_html_render_panels_session
            ON deepchat_html_render_panels(session_id, updated_at DESC);",
    )
    .map_err(|e| format!("failed ensuring deepchat_html_render_panels table: {e}"))
}

fn is_valid_html_render_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn validate_renderable_html(html: &str, is_section: bool) -> Result<(), String> {
    if html.trim().is_empty() {
        return Err("html cannot be empty".into());
    }
    if html.len() > 512 * 1024 {
        return Err("html must be at most 512 KB".into());
    }
    if html.contains("[omitted from context:") {
        return Err(
            "The html value is a context omission marker. Send the complete HTML instead.".into(),
        );
    }
    let lower = html.to_ascii_lowercase();
    if is_section {
        for forbidden in ["<!doctype", "<html", "<head", "<body"] {
            if lower.contains(forbidden) {
                return Err(
                    "Section html must be a fragment without doctype, html, head, or body tags."
                        .into(),
                );
            }
        }
    }
    for attr in ["src=", "href=", "url("] {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find(attr) {
            let after = rest[pos + attr.len()..]
                .trim_start()
                .trim_start_matches(['"', '\'']);
            if after.starts_with("http://")
                || after.starts_with("https://")
                || after.starts_with("//")
            {
                return Err(
                    "Remote external resources (http://, https://, //) are blocked in sandboxed html_render. Inline styles/scripts or use /lib/echarts.js."
                        .into(),
                );
            }
            rest = &rest[pos + attr.len()..];
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn update_message_html_render_block(
    conn: &Connection,
    session_id: &str,
    message_id: &str,
    block_id: &str,
    title: &str,
    new_html: Option<&str>,
    height: Option<i64>,
    sections: &[Value],
    now: i64,
) -> Result<(), String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT content FROM deepchat_messages WHERE id = ?1 AND session_id = ?2",
            params![message_id, session_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(content_str) = raw else {
        return Ok(());
    };
    let Ok(Value::Array(mut blocks)) = serde_json::from_str::<Value>(&content_str) else {
        return Ok(());
    };
    let mut changed = false;
    for blk in &mut blocks {
        let matches = blk.get("id").and_then(Value::as_str) == Some(block_id)
            || blk.pointer("/tool_call/id").and_then(Value::as_str) == Some(block_id);
        if !matches {
            continue;
        }
        if let Some(h) = new_html
            && let Some(tc) = blk.get_mut("tool_call").and_then(Value::as_object_mut)
        {
            let mut params_obj = tc
                .get("params")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            params_obj.insert("title".into(), json!(title));
            params_obj.insert("html".into(), json!(h));
            if let Some(ht) = height {
                params_obj.insert("height".into(), json!(ht));
            }
            tc.insert(
                "params".into(),
                json!(Value::Object(params_obj).to_string()),
            );
            if let Some(hr) = tc.get_mut("htmlRender").and_then(Value::as_object_mut) {
                hr.insert("title".into(), json!(title));
                if let Some(ht) = height {
                    hr.insert("height".into(), json!(ht));
                }
            }
        }
        let extra = blk
            .as_object_mut()
            .map(|obj| obj.entry("extra".to_string()).or_insert_with(|| json!({})));
        if let Some(Value::Object(ex)) = extra {
            ex.insert("sections".into(), Value::Array(sections.to_vec()));
            if let Some(h) = new_html {
                ex.insert("html".into(), json!(h));
            }
        }
        changed = true;
        break;
    }
    if changed {
        let serialized = serde_json::to_string(&blocks).unwrap_or(content_str);
        conn.execute(
            "UPDATE deepchat_messages SET content = ?1, updated_at = ?2 WHERE id = ?3",
            params![serialized, now, message_id],
        )
        .map_err(|e| e.to_string())?;
        sync_assistant_blocks(conn, message_id, &serialized, now)?;
    }
    Ok(())
}

fn normalize_orchestration_policy(policy: &str) -> &'static str {
    match policy {
        "proactive" => "proactive",
        _ => "explicit",
    }
}

fn normalize_message_status(status: &str) -> &'static str {
    match status {
        "pending" => "pending",
        "error" => "error",
        _ => "sent",
    }
}

fn normalize_block_status(status: &str) -> &'static str {
    match status {
        "pending" => "pending",
        "loading" | "running" | "streaming" => "loading",
        "error" => "error",
        "granted" => "granted",
        "denied" => "denied",
        "cancelled" | "canceled" | "cancel" => "cancelled",
        "rejected" => "rejected",
        "interrupted" => "interrupted",
        "unconfirmed" => "unconfirmed",
        "warning" => "warning",
        _ => "success",
    }
}

fn normalize_tape_kind(kind: &str) -> &'static str {
    match kind {
        "anchor" => "anchor",
        "message" => "message",
        "tool_call" => "tool_call",
        "tool_result" => "tool_result",
        "context" => "context",
        _ => "event",
    }
}

fn derive_title_from_message(message: &str) -> String {
    let first_line = message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if first_line.is_empty() {
        return "New Chat".into();
    }
    let truncated: String = first_line.chars().take(48).collect();
    truncated.trim().to_string()
}

fn extract_match_snippet(plain: &str, q_lower: &str, max_chars: usize) -> String {
    let clean = plain.replace('\n', " ");
    let lower = clean.to_ascii_lowercase();
    if let Some(byte_pos) = lower.find(q_lower) {
        let char_pos = clean[..byte_pos.min(clean.len())].chars().count();
        let start = char_pos.saturating_sub(40);
        return clean.chars().skip(start).take(max_chars).collect();
    }
    clean.chars().take(max_chars).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn sanitize_artifact_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_');
    if trimmed.is_empty() {
        "artifact.bin".into()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn sanitize_request_id(req_id: &str) -> String {
    let cleaned: String = req_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '.' | '_' | ':' | '-'))
        .take(120)
        .collect();
    if cleaned.is_empty() {
        format!("req-{}", uuid::Uuid::new_v4().simple())
    } else {
        cleaned
    }
}

fn build_multipart_audio_body(
    boundary: &str,
    model_id: &str,
    filename: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let safe_fname = sanitize_artifact_filename(filename);
    let mut body = Vec::with_capacity(bytes.len() + 512);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"model\"\r\n\r\n");
    body.extend_from_slice(model_id.as_bytes());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{safe_fname}\"\r\nContent-Type: {mime_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

const USAGE_CALENDAR_DAYS: usize = 365;

#[derive(Debug, Default, Clone, Copy)]
struct UsageCalendarBucket {
    message_count: i64,
    input_tokens: i64,
    output_tokens: i64,
    total_tokens: i64,
    cached_input_tokens: i64,
}

fn percentile_i64(sorted: &[i64], p: f64) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((p * (sorted.len() - 1) as f64).floor() as usize).min(sorted.len() - 1);
    sorted[idx]
}

fn build_usage_dashboard_calendar(
    today: chrono::NaiveDate,
    buckets: &HashMap<String, UsageCalendarBucket>,
    total_days: usize,
) -> Vec<Value> {
    if total_days == 0 {
        return Vec::new();
    }
    let start_date = today - chrono::Duration::days((total_days - 1) as i64);
    let mut rows: Vec<(String, UsageCalendarBucket)> = Vec::with_capacity(total_days);

    for offset in 0..total_days {
        let date = start_date + chrono::Duration::days(offset as i64);
        let key = date.format("%Y-%m-%d").to_string();
        let bucket = buckets.get(&key).copied().unwrap_or_default();
        rows.push((key, bucket));
    }

    let mut non_zero_totals: Vec<i64> = rows
        .iter()
        .map(|(_, b)| b.total_tokens)
        .filter(|&v| v > 0)
        .collect();
    non_zero_totals.sort_unstable();

    let q1 = percentile_i64(&non_zero_totals, 0.25);
    let q2 = percentile_i64(&non_zero_totals, 0.5);
    let q3 = percentile_i64(&non_zero_totals, 0.75);

    rows.into_iter()
        .map(|(date, bucket)| {
            let level: u8 = if bucket.total_tokens <= 0 {
                0
            } else if bucket.total_tokens <= q1 {
                1
            } else if bucket.total_tokens <= q2 {
                2
            } else if bucket.total_tokens <= q3 {
                3
            } else {
                4
            };
            json!({
                "date": date,
                "messageCount": bucket.message_count.max(0),
                "inputTokens": bucket.input_tokens.max(0),
                "outputTokens": bucket.output_tokens.max(0),
                "totalTokens": bucket.total_tokens.max(0),
                "cachedInputTokens": bucket.cached_input_tokens.max(0),
                "level": level,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::open_main_db_handle;

    #[tokio::test]
    async fn session_defaults_and_delegations_respect_agent_authority() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());
        let svc = &core.sessions;
        let ordinary = svc
            .create_session("deepchat", "Default", None, "openai", "model", false)
            .unwrap();
        assert_eq!(
            ordinary["disabledAgentTools"],
            json!(["html_render", "html_render_section", "schedule"])
        );
        svc.database(|db|{
            db.execute("UPDATE agents SET config_json=?1 WHERE id='deepchat'",
                params![json!({"systemPrompt":"Parent","defaultToolMode":"code",
                       "permissionMode":"auto_approve","disabledAgentTools":["apply_patch"]}).to_string()]).unwrap();
            db.execute("INSERT INTO agents (id,agent_type,source,name,enabled,protected,config_json,created_at,updated_at)
                   VALUES ('helper','deepchat','manual','Helper',1,0,?1,1,1)",
                params![json!({"systemPrompt":"Helper","permissionMode":"default",
                       "disabledAgentTools":["exec_stop"]}).to_string()]).unwrap();
            Ok(())
        }).unwrap();
        let parent = svc
            .handle_sessions_create(
                &json!({"agentId":"deepchat","providerId":"openai","modelId":"model"}),
                1,
            )
            .unwrap()["session"]
            .clone();
        let sid = parent["id"].as_str().unwrap();
        assert_eq!(parent["permissionMode"], "auto_approve");
        assert_eq!(parent["toolModeOverride"], "code");
        assert_eq!(parent["generationSettings"]["systemPrompt"], "Parent");
        assert_eq!(
            parent["disabledAgentTools"],
            json!(["edit_text", "write_file"])
        );
        let draft = || {
            svc.create_session(
                "deepchat",
                "Draft",
                tmp.path().to_str(),
                "openai",
                "model",
                true,
            )
            .unwrap()
        };
        let input = json!({
            "draftSessionId": draft()["id"], "disabledAgentTools": [],
            "toolModeOverride": null, "permissionMode": "default",
            "generationSettings": { "systemPrompt": "" }
        });
        let created = svc.handle_sessions_create(&input, 1).unwrap()["session"].clone();
        assert_eq!(created["id"], input["draftSessionId"]);
        assert_eq!(created["projectDir"], json!(tmp.path()));
        assert_eq!(created["disabledAgentTools"], json!([]));
        assert!(created["toolModeOverride"].is_null());
        assert_eq!(created["generationSettings"]["systemPrompt"], "");
        assert_eq!(created["permissionMode"], "default");
        assert!(svc.handle_sessions_create(&input, 1).is_err());
        let cleared = json!({"draftSessionId":draft()["id"], "projectDir":null});
        assert!(
            svc.handle_sessions_create(&cleared, 1).unwrap()["session"]["projectDir"].is_null()
        );

        svc.set_chat_trigger(Arc::new(|_, _, _| Ok(json!({}))));
        let spawn = |target: &str| {
            svc.execute_agent_delegation_tool(
                sid,
                &json!({
                   "targetAgentId":target,"prompt":"Check"
                }),
            )
        };
        assert!(spawn("missing").is_err());
        for (target, prompt, permission, disabled) in [
            (
                "deepchat",
                "Parent",
                "auto_approve",
                json!(["edit_text", "write_file"]),
            ),
            (
                "helper",
                "Helper",
                "default",
                json!(["edit_text", "process", "write_file"]),
            ),
        ] {
            let result = spawn(target).unwrap();
            let child = svc
                .get_session(result["childSessionId"].as_str().unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(child["generationSettings"]["systemPrompt"], prompt);
            assert_eq!(child["permissionMode"], permission);
            assert_eq!(child["disabledAgentTools"], disabled);
            assert_eq!(child["toolModeOverride"], "code");
        }
        core.shutdown_async().await;
    }

    #[test]
    fn stored_blocks_preserve_legacy_rows_and_empty_dim_projections() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let svc = &core.sessions;
        let session = svc
            .create_session("deepchat", "Imported", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid = session["id"].as_str().unwrap();
        let valid = json!({"type":"content","status":"success","content":"ok"});
        let row = svc
            .append_message(
                sid,
                "assistant",
                &json!([valid]).to_string(),
                "sent",
                &json!({}),
            )
            .unwrap();
        let id = row["id"].as_str().unwrap();
        let read = |raw: &str, meta: &str| {
            svc.database(|db| {
                db.execute(
                    "UPDATE deepchat_messages SET content=?1, metadata=?2 WHERE id=?3",
                    params![raw, meta, id],
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
            let row = svc.get_message(id).unwrap().unwrap();
            let blocks: Value = serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
            (blocks, row["metadata"].clone())
        };
        svc.database(|db| {
            db.execute(
                "UPDATE deepchat_assistant_blocks SET extra_json='null' WHERE message_id=?1",
                [id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let broken = json!([null,{"type":"image","status":"success","image_data":{"data":2}},
            {"type":"tool_call","status":"success","tool_call":{"name":["bad"]}},valid])
        .to_string();
        for raw in ["[]", "{", "null", &broken] {
            let (blocks, meta) = read(raw, "[]");
            assert_eq!(meta, "{}");
            assert_eq!(blocks[0]["content"], "ok");
            assert_eq!(blocks.as_array().unwrap().len(), 1);
            assert!(blocks[0]["timestamp"].is_number());
        }
        for meta in [r#"{"dimRunId":"live"}"#, r#"{"dimTimeline":{}}"#] {
            assert_eq!(read("[]", meta).0, json!([]));
        }
        svc.database(|db| {
            db.execute(
                "DELETE FROM deepchat_assistant_blocks WHERE message_id=?1",
                [id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(read(&broken, "null").0, json!([valid]));
        let _ = read("null", "invalid");
        svc.database(|db| {
            db.execute(
                "UPDATE deepchat_messages SET metadata='[]',status='pending' WHERE id=?1",
                [id],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(
            svc.reconcile_interrupted_pending_messages(Some(sid))
                .unwrap(),
            1
        );
        assert_eq!(svc.get_message(id).unwrap().unwrap()["status"], "error");
        core.shutdown();
    }

    #[test]
    fn usage_calendar_is_dense_365_days_monotonic_with_quartile_levels() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 26).expect("valid date");
        let mut buckets = HashMap::new();
        buckets.insert(
            "2026-01-10".to_string(),
            UsageCalendarBucket {
                message_count: 2,
                input_tokens: 70,
                output_tokens: 30,
                total_tokens: 100,
                cached_input_tokens: 10,
            },
        );
        buckets.insert(
            "2026-05-20".to_string(),
            UsageCalendarBucket {
                message_count: 4,
                input_tokens: 150,
                output_tokens: 50,
                total_tokens: 200,
                cached_input_tokens: 20,
            },
        );
        buckets.insert(
            "2026-09-15".to_string(),
            UsageCalendarBucket {
                message_count: 6,
                input_tokens: 210,
                output_tokens: 90,
                total_tokens: 300,
                cached_input_tokens: 30,
            },
        );
        buckets.insert(
            "2026-12-26".to_string(),
            UsageCalendarBucket {
                message_count: 9,
                input_tokens: 300,
                output_tokens: 100,
                total_tokens: 400,
                cached_input_tokens: 40,
            },
        );

        let cal = build_usage_dashboard_calendar(today, &buckets, USAGE_CALENDAR_DAYS);
        assert_eq!(cal.len(), 365);
        assert_eq!(cal.first().unwrap()["date"].as_str(), Some("2025-12-27"));
        assert_eq!(cal.last().unwrap()["date"].as_str(), Some("2026-12-26"));

        let mut prev_date: Option<chrono::NaiveDate> = None;
        for entry in &cal {
            let d = chrono::NaiveDate::parse_from_str(
                entry["date"].as_str().expect("date string"),
                "%Y-%m-%d",
            )
            .expect("valid YYYY-MM-DD");
            if let Some(prev) = prev_date {
                assert_eq!(d - prev, chrono::Duration::days(1));
            }
            prev_date = Some(d);
        }

        let by_date: HashMap<&str, &Value> = cal
            .iter()
            .map(|v| (v["date"].as_str().unwrap(), v))
            .collect();
        assert_eq!(by_date["2025-12-27"]["totalTokens"].as_i64(), Some(0));
        assert_eq!(by_date["2025-12-27"]["level"].as_u64(), Some(0));
        assert_eq!(by_date["2026-01-10"]["level"].as_u64(), Some(1));
        assert_eq!(by_date["2026-05-20"]["level"].as_u64(), Some(2));
        assert_eq!(by_date["2026-09-15"]["level"].as_u64(), Some(3));
        assert_eq!(by_date["2026-12-26"]["level"].as_u64(), Some(4));
    }

    #[test]
    fn handle_usage_dashboard_returns_dense_365_days_and_filters_chat_calendar() {
        let dir =
            std::env::temp_dir().join(format!("deepchat-usage-cal-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let storage =
            Arc::new(StorageRuntime::start_in_process(dir.clone()).expect("start storage runtime"));
        let db_handle = open_main_db_handle(&storage, None, None).expect("open main db");
        let events: CoreEventSink = Arc::new(|_, _| {});
        let svc = SessionService::new(Arc::clone(&storage), db_handle.clone(), events);

        let today = chrono::Local::now().date_naive();
        let day_1 = (today - chrono::Duration::days(3))
            .format("%Y-%m-%d")
            .to_string();
        let day_2 = (today - chrono::Duration::days(2))
            .format("%Y-%m-%d")
            .to_string();
        let day_3 = (today - chrono::Duration::days(1))
            .format("%Y-%m-%d")
            .to_string();
        let day_4 = today.format("%Y-%m-%d").to_string();
        let now = now_ms();

        with_main_db(&storage, &db_handle, |conn| {
            for (idx, (d, tot)) in [
                (&day_1, 100i64),
                (&day_2, 200i64),
                (&day_3, 300i64),
                (&day_4, 400i64),
            ]
            .into_iter()
            .enumerate()
            {
                conn.execute(
                    "INSERT INTO deepchat_usage_stats
                     (usage_id, message_id, usage_category, session_id, usage_date, provider_id, model_id, input_tokens, output_tokens, total_tokens, cached_input_tokens, source, created_at, updated_at)
                     VALUES (?1, ?1, 'chat', 's1', ?2, 'openai', 'gpt-5', ?3, 0, ?3, 0, 'live', ?4, ?4)",
                    params![format!("u-{idx}"), d, tot, now - ((4 - idx as i64) * 1000)],
                )
                .map_err(|e| e.to_string())?;
            }
            // Insert a compaction row on an otherwise empty date; it must not pollute the chat calendar.
            let compaction_day = (today - chrono::Duration::days(10))
                .format("%Y-%m-%d")
                .to_string();
            conn.execute(
                "INSERT INTO deepchat_usage_stats
                 (usage_id, message_id, usage_category, session_id, usage_date, provider_id, model_id, input_tokens, output_tokens, total_tokens, cached_input_tokens, source, created_at, updated_at)
                 VALUES ('u-comp', 'm-comp', 'compaction', 's1', ?1, 'openai', 'gpt-5', 5000, 0, 5000, 0, 'live', ?2, ?2)",
                params![compaction_day, now],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .expect("seed usage rows");

        let res = svc.handle_usage_dashboard().expect("usage dashboard");
        let cal = res["dashboard"]["calendar"]
            .as_array()
            .expect("calendar array");
        assert_eq!(cal.len(), 365);
        assert_eq!(cal.last().unwrap()["date"].as_str(), Some(day_4.as_str()));

        let by_date: HashMap<&str, &Value> = cal
            .iter()
            .map(|v| (v["date"].as_str().unwrap(), v))
            .collect();
        assert_eq!(by_date[day_1.as_str()]["level"].as_u64(), Some(1));
        assert_eq!(by_date[day_2.as_str()]["level"].as_u64(), Some(2));
        assert_eq!(by_date[day_3.as_str()]["level"].as_u64(), Some(3));
        assert_eq!(by_date[day_4.as_str()]["level"].as_u64(), Some(4));

        let compaction_day = (today - chrono::Duration::days(10))
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(
            by_date[compaction_day.as_str()]["messageCount"].as_i64(),
            Some(0)
        );
        assert_eq!(by_date[compaction_day.as_str()]["level"].as_u64(), Some(0));
        assert_eq!(
            res["dashboard"]["summary"]["messageCount"].as_i64(),
            Some(4)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_history_escapes_sql_like_wildcards() {
        let dir = std::env::temp_dir().join(format!(
            "deepchat-like-escape-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let storage =
            Arc::new(StorageRuntime::start_in_process(dir.clone()).expect("start storage runtime"));
        let db_handle = open_main_db_handle(&storage, None, None).expect("open main db");
        let svc = SessionService::new(Arc::clone(&storage), db_handle, Arc::new(|_, _| {}));

        let s_lit = svc
            .create_session(
                "deepchat",
                "100% done_now \\path",
                None,
                "openai",
                "gpt-5",
                false,
            )
            .unwrap();
        let s_other = svc
            .create_session(
                "deepchat",
                "1000 doneXnow /path",
                None,
                "openai",
                "gpt-5",
                false,
            )
            .unwrap();
        let s_lit_id = s_lit["id"].as_str().unwrap();
        let s_other_id = s_other["id"].as_str().unwrap();

        svc.append_message(
            s_lit_id,
            "user",
            &json!({ "text": "discount 50%_off open C:\\temp" }).to_string(),
            "sent",
            &json!({}),
        )
        .unwrap();
        svc.append_message(
            s_other_id,
            "user",
            &json!({ "text": "discount 500Xoff open C:/temp" }).to_string(),
            "sent",
            &json!({}),
        )
        .unwrap();

        // `%`, `_`, and `\` must match literally in session titles, not as SQL LIKE wildcards
        for q in ["100%", "done_now", "\\path"] {
            let res = svc.handle_search_history(&json!({ "query": q })).unwrap();
            let hits = res["hits"].as_array().unwrap();
            assert_eq!(hits.len(), 1, "expected 1 literal title hit for query={q}");
            assert_eq!(hits[0]["sessionId"].as_str(), Some(s_lit_id));
        }

        // `%`, `_`, and `\` in message bodies must match literally
        for q in ["50%_off", "\\"] {
            let res = svc.handle_search_history(&json!({ "query": q })).unwrap();
            let hits = res["hits"].as_array().unwrap();
            assert!(
                hits.iter()
                    .all(|h| h["sessionId"].as_str() == Some(s_lit_id)),
                "wildcard must not match s_other for query={q}: {hits:?}"
            );
            assert!(
                hits.iter().any(|h| h["kind"].as_str() == Some("message")),
                "expected message hit for query={q}: {hits:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn replacing_a_removed_provider_releases_only_the_legacy_context_window() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());
        for (provider, limit, expected) in [
            ("removed", 8_192, None),
            ("removed", 32_768, Some(32_768)),
            ("openai", 8_192, Some(8_192)),
        ] {
            let sid = core
                .sessions
                .create_session("deepchat", "Legacy", None, provider, "gpt-4o", false)
                .unwrap()["id"]
                .clone();
            core.handle_route(
                "sessions.updateGenerationSettings",
                &json!({
                    "sessionId":sid, "settings":{"contextLength":limit, "maxTokens":4096}
                }),
                1,
            )
            .await
            .unwrap();
            core.handle_route(
                "sessions.setModel",
                &json!({
                    "sessionId":sid, "providerId":"openai", "modelId":"gpt-4o"
                }),
                1,
            )
            .await
            .unwrap();
            let result = core
                .handle_route(
                    "sessions.getGenerationSettings",
                    &json!({"sessionId":sid}),
                    1,
                )
                .await
                .unwrap();
            let actual = result["settings"]["contextLength"].as_i64().unwrap();
            if let Some(expected) = expected {
                assert_eq!(actual, expected);
            } else {
                assert!(actual > 8192);
            }
            assert_eq!(result["settings"]["maxTokens"], 4096);
        }
    }

    #[tokio::test]
    async fn generation_settings_defaults_persisted_max_tokens_and_dynamic_rederivation() {
        let dir =
            std::env::temp_dir().join(format!("deepchat-gen-limits-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let storage =
            Arc::new(StorageRuntime::start_in_process(dir.clone()).expect("start storage runtime"));
        let db_handle = open_main_db_handle(&storage, None, None).expect("open main db");
        let svc = SessionService::new(Arc::clone(&storage), db_handle, Arc::new(|_, _| {}));

        let sess = svc
            .create_session("deepchat", "Limits Test", None, "openai", "gpt-5", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap();

        // 1. Fresh session defaults: 1_000_000 context, 32_000 derived output, persistedMaxTokens = null
        let initial = svc
            .handle_route(
                "sessions.getGenerationSettings",
                &json!({ "sessionId": sid }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(initial["settings"]["contextLength"], json!(1_000_000));
        assert_eq!(initial["settings"]["maxTokens"], json!(32_000));
        assert!(initial["settings"]["persistedMaxTokens"].is_null());

        // 2. Updating contextLength alone dynamically re-derives maxTokens without persisting an override
        let narrowed = svc
            .handle_route(
                "sessions.updateGenerationSettings",
                &json!({ "sessionId": sid, "settings": { "contextLength": 16_000 } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(narrowed["settings"]["contextLength"], json!(16_000));
        assert_eq!(narrowed["settings"]["maxTokens"], json!(8_000));
        assert!(narrowed["settings"]["persistedMaxTokens"].is_null());

        // Expanding contextLength again re-derives up to 32_000 cap
        let expanded = svc
            .handle_route(
                "sessions.updateGenerationSettings",
                &json!({ "sessionId": sid, "settings": { "contextLength": 200_000 } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(expanded["settings"]["contextLength"], json!(200_000));
        assert_eq!(expanded["settings"]["maxTokens"], json!(32_000));
        assert!(expanded["settings"]["persistedMaxTokens"].is_null());

        // 3. Explicit maxTokens persists and is honored across context updates
        let explicit = svc
            .handle_route(
                "sessions.updateGenerationSettings",
                &json!({ "sessionId": sid, "settings": { "maxTokens": 65_536 } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(explicit["settings"]["maxTokens"], json!(65_536));
        assert_eq!(explicit["settings"]["persistedMaxTokens"], json!(65_536));
        assert_eq!(explicit["settings"]["derivedMaxTokens"], json!(false));

        // 4. Forking an explicit session preserves persistedMaxTokens
        let forked_explicit = svc
            .handle_route("sessions.fork", &json!({ "sourceSessionId": sid }), 1)
            .await
            .unwrap()
            .unwrap();
        let forked_explicit_id = forked_explicit["session"]["id"].as_str().unwrap();
        let forked_explicit_gs = svc
            .handle_route(
                "sessions.getGenerationSettings",
                &json!({ "sessionId": forked_explicit_id }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(forked_explicit_gs["settings"]["maxTokens"], json!(65_536));
        assert_eq!(
            forked_explicit_gs["settings"]["persistedMaxTokens"],
            json!(65_536)
        );
        assert_eq!(
            forked_explicit_gs["settings"]["derivedMaxTokens"],
            json!(false)
        );

        // 5. Resetting maxTokens back to null restores derived state and survives fork without baking 32_000
        let reset = svc
            .handle_route(
                "sessions.updateGenerationSettings",
                &json!({ "sessionId": sid, "settings": { "maxTokens": Value::Null } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reset["settings"]["maxTokens"], json!(32_000));
        assert!(reset["settings"]["persistedMaxTokens"].is_null());
        assert_eq!(reset["settings"]["derivedMaxTokens"], json!(true));

        let forked_unset = svc
            .handle_route("sessions.fork", &json!({ "sourceSessionId": sid }), 1)
            .await
            .unwrap()
            .unwrap();
        let forked_unset_id = forked_unset["session"]["id"].as_str().unwrap();
        let forked_unset_gs = svc
            .handle_route(
                "sessions.getGenerationSettings",
                &json!({ "sessionId": forked_unset_id }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            forked_unset_gs["settings"]["persistedMaxTokens"].is_null(),
            "forking an unset session must NOT persist display default maxTokens"
        );
        assert_eq!(forked_unset_gs["settings"]["derivedMaxTokens"], json!(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tool_mode_persistence_fork_isolation_and_resolution_hierarchy() {
        let dir = std::env::temp_dir().join(format!("deepchat-t01-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let svc = SessionService::new(Arc::clone(&storage), handle.clone(), events);

        // 1. Create sessions with code, minimal, legacy prompt -> minimal, and unset
        let s_code = svc
            .handle_route(
                "sessions.create",
                &json!({ "title": "Code Sess", "toolModeOverride": "code" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let sid_code = s_code["session"]["id"].as_str().unwrap().to_string();
        assert_eq!(s_code["session"]["toolModeOverride"], json!("code"));
        assert_eq!(
            svc.resolve_effective_tool_mode(&sid_code),
            ("code", "session")
        );

        let s_min = svc
            .handle_route(
                "sessions.create",
                &json!({ "title": "Min Sess", "toolModeOverride": "minimal" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let sid_min = s_min["session"]["id"].as_str().unwrap().to_string();
        assert_eq!(s_min["session"]["toolModeOverride"], json!("minimal"));
        assert_eq!(
            svc.resolve_effective_tool_mode(&sid_min),
            ("minimal", "session")
        );

        let s_legacy = svc
            .handle_route(
                "sessions.create",
                &json!({ "title": "Legacy Prompt", "toolModeOverride": "prompt" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s_legacy["session"]["toolModeOverride"], json!("minimal"));

        // 2. Switching mode on session A never pollutes session B
        let updated_code = svc
            .handle_route(
                "sessions.setToolMode",
                &json!({ "sessionId": sid_code, "override": "minimal" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            updated_code["session"]["toolModeOverride"],
            json!("minimal")
        );
        let updated_min = svc
            .handle_route(
                "sessions.setToolMode",
                &json!({ "sessionId": sid_min, "override": "code" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated_min["session"]["toolModeOverride"], json!("code"));
        assert_eq!(
            svc.get_session(&sid_code).unwrap().unwrap()["toolModeOverride"],
            json!("minimal")
        );

        // 3. Fork preserves code/minimal override cleanly
        let forked = svc
            .handle_route("sessions.fork", &json!({ "sourceSessionId": sid_min }), 1)
            .await
            .unwrap()
            .unwrap();
        let forked_id = forked["session"]["id"].as_str().unwrap().to_string();
        assert_eq!(forked["session"]["toolModeOverride"], json!("code"));
        assert_eq!(
            svc.resolve_effective_tool_mode(&forked_id),
            ("code", "session")
        );

        // 4. Restoring model default clears tool_mode_override = NULL and falls back to model config / "agent"
        let reset = svc
            .handle_route(
                "sessions.setToolMode",
                &json!({ "sessionId": sid_min, "override": Value::Null }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(reset["session"]["toolModeOverride"].is_null());
        assert_eq!(
            svc.resolve_effective_tool_mode(&sid_min),
            ("agent", "fallback")
        );

        // Model config default takes precedence over fallback when session override is NULL
        with_main_db(&storage, &handle, |conn| {
            conn.execute(
                "UPDATE deepchat_sessions SET provider_id = 'p1', model_id = 'm-code' WHERE id = ?1",
                params![sid_min],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                 VALUES ('p1:m-code', 'p1', 'm-code', 'user', '{\"defaultToolMode\":\"code\"}', 1, 1)",
                [],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(
            svc.resolve_effective_tool_mode(&sid_min),
            ("code", "model-catalog")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tape_tool_entries_are_idempotent_redacted_and_filterable() {
        let dir = std::env::temp_dir().join(format!("deepchat-d01-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let svc = SessionService::new(Arc::clone(&storage), handle.clone(), events);

        let sess = svc
            .create_session("deepchat", "Tape QA", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // Idempotent writes: calling twice with same (session, run, call, kind) creates 1 row
        let e1 = svc
            .record_tool_tape_entry(
                &sid,
                "tool_call",
                "run-1",
                "msg-1",
                "tc-1",
                "read_file",
                "dispatched",
                None,
                None,
                Some("read_file(path) Authorization:Bearer sk-supersecret123456"),
            )
            .unwrap();
        let e1_dup = svc
            .record_tool_tape_entry(
                &sid,
                "tool_call",
                "run-1",
                "msg-1",
                "tc-1",
                "read_file",
                "dispatched",
                None,
                None,
                Some("read_file(path)"),
            )
            .unwrap();
        assert_eq!(e1, e1_dup);

        svc.record_tool_tape_entry(
            &sid,
            "tool_result",
            "run-1",
            "msg-1",
            "tc-1",
            "read_file",
            "success",
            Some(12),
            None,
            Some("read_file succeeded (42 bytes)"),
        )
        .unwrap();
        svc.record_tool_tape_entry(
            &sid,
            "tool_call",
            "run-1",
            "msg-1",
            "tc-2",
            "exec",
            "dispatched",
            None,
            None,
            Some("exec(command)"),
        )
        .unwrap();
        svc.record_tool_tape_entry(
            &sid,
            "tool_result",
            "run-1",
            "msg-1",
            "tc-2",
            "exec",
            "denied",
            Some(5),
            Some("Tool call denied by user; api_key=sk-secret999"),
            None,
        )
        .unwrap();

        // Filter tool_call
        let calls_page = svc
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_call"] } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let calls = calls_page["records"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|r| r["kind"] == "tool_call"));
        assert!(
            !calls[0]["facts"]["contentPreview"]
                .as_str()
                .unwrap_or("")
                .contains("sk-supersecret123456"),
            "secret must be redacted from tape preview"
        );

        // Filter tool_result
        let results_page = svc
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "kinds": ["tool_result"] } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(results_page["records"].as_array().unwrap().len(), 2);

        // Filter errorsOnly / kinds=["error"]
        let err_page = svc
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "errorsOnly": true } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let errs = err_page["records"].as_array().unwrap();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0]["providerToolCallId"], "tc-2");
        assert!(
            !errs[0]["facts"]["contentPreview"]
                .as_str()
                .unwrap_or("")
                .contains("sk-secret999")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn html_render_and_orchestration_enforce_ownership_and_policies() {
        let dir = std::env::temp_dir().join(format!("deepchat-t04-t07-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let svc = SessionService::new(Arc::clone(&storage), handle.clone(), events);

        let s1 = svc
            .create_session("deepchat", "Sess A", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid1 = s1["id"].as_str().unwrap().to_string();
        let s2 = svc
            .create_session("deepchat", "Sess B", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid2 = s2["id"].as_str().unwrap().to_string();

        // T04: create, replace same ID, append/replace section, reject cross-session & remote resource
        let created = svc
            .save_html_render_panel(
                &sid1,
                None,
                "Dashboard",
                "<!doctype html><html><body><div data-dc-sections></div></body></html>",
                Some(320),
            )
            .unwrap();
        let panel_id = created["panelId"].as_str().unwrap().to_string();

        let replaced = svc
            .save_html_render_panel(
                &sid1,
                Some(&panel_id),
                "Dashboard v2",
                "<!doctype html><html><body><h1>V2</h1><div data-dc-sections></div></body></html>",
                Some(400),
            )
            .unwrap();
        assert_eq!(replaced["replaced"], true);

        // Cross-session replace & section append MUST be rejected
        assert!(
            svc.save_html_render_panel(&sid2, Some(&panel_id), "Hijack", "<html></html>", None)
                .is_err()
        );
        assert!(
            svc.upsert_html_render_section(&sid2, &panel_id, "s1", "<p>hijack</p>")
                .is_err()
        );
        // Remote resource & full document wrapper in section MUST be rejected
        assert!(
            svc.save_html_render_panel(
                &sid1,
                None,
                "Bad",
                "<script src=\"https://evil.example/a.js\"></script>",
                None,
            )
            .is_err()
        );
        assert!(
            svc.upsert_html_render_section(&sid1, &panel_id, "bad", "<html><body>no</body></html>")
                .is_err()
        );

        let sec1 = svc
            .upsert_html_render_section(&sid1, &panel_id, "kpi", "<section>KPI 1</section>")
            .unwrap();
        assert_eq!(sec1["sectionCount"], 1);
        let sec1_upd = svc
            .upsert_html_render_section(&sid1, &panel_id, "kpi", "<section>KPI 2</section>")
            .unwrap();
        assert_eq!(sec1_upd["replaced"], true);
        assert_eq!(sec1_upd["sectionCount"], 1);
        let loaded = svc
            .get_html_render_panel(&sid1, &panel_id)
            .unwrap()
            .unwrap();
        assert_eq!(loaded["sections"][0]["html"], "<section>KPI 2</section>");

        // T07: orchestration rejected in agent/minimal mode, allowed in code mode
        assert!(
            svc.execute_agent_delegation_tool(&sid1, &json!({ "prompt": "Work" }))
                .is_err()
        );
        svc.handle_route(
            "sessions.setToolMode",
            &json!({ "sessionId": sid1, "override": "code" }),
            1,
        )
        .await
        .unwrap()
        .unwrap();

        let spawned = svc
            .execute_agent_delegation_tool(
                &sid1,
                &json!({ "action": "spawn", "title": "Subtask", "prompt": "Check logs" }),
            )
            .unwrap();
        let did = spawned["delegationId"].as_str().unwrap().to_string();
        let child_sid = spawned["childSessionId"].as_str().unwrap().to_string();
        assert_ne!(child_sid, sid1);
        // Parent messages remain isolated from child prompt
        assert!(svc.list_messages(&sid1, 20).unwrap().is_empty());
        assert_eq!(svc.list_messages(&child_sid, 20).unwrap().len(), 1);
        // Subagent child session cannot spawn further delegations
        assert!(
            svc.execute_agent_delegation_tool(&child_sid, &json!({ "prompt": "Nested" }))
                .is_err()
        );

        let branch = svc
            .execute_branch_tool(
                &sid1,
                &json!({ "action": "create", "name": "exp", "prompt": "Try alt" }),
            )
            .unwrap();
        assert!(branch["slotId"].as_str().unwrap().starts_with("branch:"));

        let goal = svc
            .execute_goal_update_tool(
                &sid1,
                &json!({ "delegationId": did, "goal": "Audit complete", "status": "completed" }),
            )
            .unwrap();
        assert_eq!(goal["ok"], true);

        // Cross-session delegation approval rejected
        assert!(svc.resolve_delegation_for_parent(&sid2, &did).is_err());

        // Agent with subagentEnabled: false forbids orchestration even in code mode
        with_main_db(&storage, &handle, |conn| {
            conn.execute(
                "UPDATE agents SET config_json = '{\"subagentEnabled\":false}' WHERE id = 'deepchat'",
                [],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        let cap = svc.compute_orchestration_capability(Some(&sid1), None);
        assert_eq!(cap["available"], false);
        assert_eq!(cap["reason"], "subagents_disabled");
        assert!(
            svc.execute_agent_delegation_tool(&sid1, &json!({ "prompt": "Blocked" }))
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn d02_tape_inspector_projects_terminal_assistant_status_consistently() {
        let dir = std::env::temp_dir().join(format!("deepchat-d02-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let head_events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let head_events_cb = Arc::clone(&head_events);
        let events: CoreEventSink = Arc::new(move |name, payload| {
            if name == "sessions.tapeInspector.head.changed" {
                head_events_cb.lock().unwrap().push(payload);
            }
        });
        let svc = SessionService::new(Arc::clone(&storage), handle.clone(), events);

        let sess = svc
            .create_session("acp", "D02 Trace", None, "acp", "dim", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // Subscribe live head notifications
        let sub = svc
            .handle_route(
                "sessions.subscribeTapeInspectorHead",
                &json!({ "sessionId": sid, "subscriptionId": "sub-d02" }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sub["subscribed"], true);

        // 1. Normal sent assistant message
        let m_sent = svc
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        svc.update_message_content(
            &m_sent,
            &json!([{ "id": "c1", "type": "content", "content": "Hello", "status": "success" }])
                .to_string(),
            "sent",
            Some(&json!({ "runOutcome": "completed" })),
        )
        .unwrap();

        // 2. Empty end_turn assistant error
        let m_empty = svc
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        svc.update_message_content(
            &m_empty,
            &json!([{
                "id": "e1",
                "type": "error",
                "content": "ACP agent finished the turn without producing any output.",
                "status": "error",
                "extra": { "acpStatus": "empty_output", "emptyOutput": true }
            }])
            .to_string(),
            "error",
            Some(&json!({ "runOutcome": "error" })),
        )
        .unwrap();

        // 3. Refusal assistant error (with raw multiline stderr + secret in diagnosticDetail that MUST NOT leak into list)
        let m_refusal = svc
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        svc.update_message_content(
            &m_refusal,
            &json!([{
                "id": "e2",
                "type": "error",
                "content": "ACP agent refused the prompt: 请求参数 max_tokens 无效",
                "status": "error",
                "extra": {
                    "acpStatus": "refused",
                    "diagnosticDetail": "117360 | text: responseBody\nRAW_STDERR_LINE\nBearer sk-topsecret123456"
                }
            }])
            .to_string(),
            "error",
            Some(&json!({ "runOutcome": "error" })),
        )
        .unwrap();

        // 4. Cancelled assistant message (NOT an error)
        let m_cancel = svc
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        svc.update_message_content(
            &m_cancel,
            &json!([{ "id": "c2", "type": "content", "content": "Partial", "status": "success" }])
                .to_string(),
            "sent",
            Some(&json!({ "runOutcome": "cancelled" })),
        )
        .unwrap();

        // 5. Pending message reconciled on restart -> becomes error
        let m_restart = svc
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            svc.reconcile_interrupted_pending_messages(Some(&sid))
                .unwrap(),
            1
        );
        // Second restart reconciliation is a no-op (zero duplicates)
        assert_eq!(
            svc.reconcile_interrupted_pending_messages(Some(&sid))
                .unwrap(),
            0
        );

        // 6. One tool error (must NOT be duplicated)
        svc.record_tool_tape_entry(
            &sid,
            "tool_result",
            "run-1",
            &m_sent,
            "tc-err-1",
            "exec",
            "error",
            Some(12),
            Some("exec timed out"),
            None,
        )
        .unwrap();

        // Live head notifications fired on terminal updates
        assert!(
            head_events.lock().unwrap().len() >= 5,
            "expected live tape head notifications on terminal assistant updates"
        );

        // Verify errorsOnly list finds the 3 failed assistant messages + 1 tool error (excludes sent & cancelled!)
        let err_page = svc
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({ "sessionId": sid, "mode": "tail", "filters": { "errorsOnly": true } }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let err_recs = err_page["records"].as_array().unwrap();
        let err_msg_ids: Vec<&str> = err_recs
            .iter()
            .filter(|r| r["name"] == "message.assistant")
            .filter_map(|r| r["messageId"].as_str())
            .collect();
        assert_eq!(
            err_msg_ids.len(),
            3,
            "expected empty, refusal, restart in errorsOnly: {err_recs:?}"
        );
        assert!(err_msg_ids.contains(&m_empty.as_str()));
        assert!(err_msg_ids.contains(&m_refusal.as_str()));
        assert!(err_msg_ids.contains(&m_restart.as_str()));
        assert!(!err_msg_ids.contains(&m_sent.as_str()));
        assert!(!err_msg_ids.contains(&m_cancel.as_str()));
        let tool_err_count = err_recs
            .iter()
            .filter(|r| r["kind"] == "tool_result")
            .count();
        assert_eq!(tool_err_count, 1, "tool error must not be duplicated");

        // Verify raw stderr never leaks into list preview
        let refusal_rec = err_recs
            .iter()
            .find(|r| r["messageId"] == m_refusal)
            .unwrap();
        let preview = refusal_rec
            .pointer("/facts/contentPreview")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(preview.contains("请求参数 max_tokens 无效"));
        assert!(!preview.contains("RAW_STDERR_LINE"));
        assert!(!preview.contains("sk-topsecret123456"));

        // Verify factStatus="error" + name="message.assistant"
        let fact_err_page = svc
            .handle_route(
                "sessions.listTapeInspectorPage",
                &json!({
                    "sessionId": sid,
                    "mode": "tail",
                    "filters": { "name": "message.assistant", "factStatus": "error" }
                }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fact_err_page["records"].as_array().unwrap().len(), 3);

        // Verify getTapeInspectorRecordDetail matches projected status & isError
        let inc = err_page["tapeIncarnationId"].as_str().unwrap();
        let refusal_eid = refusal_rec["entryId"].as_i64().unwrap();
        let detail_res = svc
            .handle_route(
                "sessions.getTapeInspectorRecordDetail",
                &json!({
                    "sessionId": sid,
                    "expectedTapeIncarnationId": inc,
                    "entryId": refusal_eid
                }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            detail_res.pointer("/detail/record/facts/status"),
            Some(&json!("error"))
        );
        assert_eq!(
            detail_res.pointer("/detail/record/facts/isError"),
            Some(&json!(true))
        );
        assert_eq!(
            detail_res.pointer("/detail/data/status"),
            Some(&json!("error"))
        );

        // Verify exportTapeInspectorSupportTrace has consistent statuses & zero duplicates
        let export = svc
            .handle_route(
                "sessions.exportTapeInspectorSupportTrace",
                &json!({ "sessionId": sid, "expectedTapeIncarnationId": inc }),
                1,
            )
            .await
            .unwrap()
            .unwrap();
        let exported_facts = export.pointer("/trace/facts").unwrap().as_array().unwrap();
        let exported_assistants: Vec<&Value> = exported_facts
            .iter()
            .filter(|f| {
                f.pointer("/record/name").and_then(Value::as_str) == Some("message.assistant")
            })
            .collect();
        assert_eq!(
            exported_assistants.len(),
            5,
            "zero duplicate message.assistant entries"
        );
        let exp_sent = exported_assistants
            .iter()
            .find(|f| {
                f.pointer("/record/messageId").and_then(Value::as_str) == Some(m_sent.as_str())
            })
            .unwrap();
        assert_eq!(
            exp_sent.pointer("/record/facts/status"),
            Some(&json!("sent"))
        );
        assert_eq!(
            exp_sent.pointer("/record/facts/isError"),
            Some(&json!(false))
        );
        let exp_cancel = exported_assistants
            .iter()
            .find(|f| {
                f.pointer("/record/messageId").and_then(Value::as_str) == Some(m_cancel.as_str())
            })
            .unwrap();
        assert_eq!(
            exp_cancel.pointer("/record/facts/status"),
            Some(&json!("cancelled"))
        );
        assert_eq!(
            exp_cancel.pointer("/record/facts/isError"),
            Some(&json!(false))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t21_reconcile_interrupted_ask_user_and_permission_avoids_duplicate_english_error_block() {
        let dir = std::env::temp_dir().join(format!("deepchat-t21-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let svc = SessionService::new(Arc::clone(&storage), handle, events);

        let sess = svc
            .create_session("deepchat", "T21", None, "openai", "gpt-4o", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // 1. Pending ask_user question_request message
        let ask_blocks = json!([{
            "id": "q-1",
            "type": "action",
            "action_type": "question_request",
            "status": "pending",
            "content": "Pick Plum or Lime",
            "tool_call": { "id": "tc-ask-1", "name": "ask_user", "params": "{}" },
            "extra": {
                "needsUserAction": true,
                "interactionStatus": "pending",
                "questionResolution": "asked",
                "toolCallId": "tc-ask-1",
                "runId": "run-ask-1"
            }
        }]);
        let m_ask = svc
            .append_message(
                &sid,
                "assistant",
                &ask_blocks.to_string(),
                "pending",
                &json!({ "requestId": "run-ask-1" }),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 2. Pending tool_call_permission message
        let perm_blocks = json!([{
            "id": "p-1",
            "type": "action",
            "action_type": "tool_call_permission",
            "status": "pending",
            "content": "Allow write_file?",
            "tool_call": { "id": "tc-perm-1", "name": "write_file", "params": "{}" },
            "extra": {
                "needsUserAction": true,
                "interactionStatus": "pending",
                "toolCallId": "tc-perm-1",
                "runId": "run-perm-1"
            }
        }]);
        let m_perm = svc
            .append_message(
                &sid,
                "assistant",
                &perm_blocks.to_string(),
                "pending",
                &json!({ "requestId": "run-perm-1" }),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 3. Pending plain message WITHOUT question/permission block -> gets fallback error block
        let plain_blocks = json!([{
            "id": "c-1",
            "type": "content",
            "status": "loading",
            "content": "Working..."
        }]);
        let m_plain = svc
            .append_message(
                &sid,
                "assistant",
                &plain_blocks.to_string(),
                "pending",
                &json!({ "requestId": "run-plain-1" }),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // First restart reconciliation
        assert_eq!(
            svc.reconcile_interrupted_pending_messages(Some(&sid))
                .unwrap(),
            3
        );
        // Second restart reconciliation -> strict idempotency
        assert_eq!(
            svc.reconcile_interrupted_pending_messages(Some(&sid))
                .unwrap(),
            0
        );

        // Verify ask_user block: clean interrupted fields, ZERO duplicate English error block!
        let ask_msg = svc.get_message(&m_ask).unwrap().unwrap();
        assert_eq!(ask_msg["status"], "error");
        let ask_blks: Vec<Value> =
            serde_json::from_str(ask_msg["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            ask_blks.iter().filter(|b| b["type"] == "error").count(),
            0,
            "interrupted ask_user must NOT append duplicate English error block: {ask_blks:?}"
        );
        let q = ask_blks
            .iter()
            .find(|b| b["action_type"] == "question_request")
            .unwrap();
        assert_eq!(q.pointer("/extra/interrupted"), Some(&json!(true)));
        assert_eq!(q.pointer("/extra/recoverable"), Some(&json!(true)));
        assert_eq!(q.pointer("/extra/needsUserAction"), Some(&json!(false)));
        assert_eq!(
            q.pointer("/extra/questionResolution"),
            Some(&json!("interrupted"))
        );
        assert_eq!(
            q.pointer("/extra/interactionStatus"),
            Some(&json!("interrupted"))
        );
        assert_eq!(
            q.pointer("/extra/interruptedReason"),
            Some(&json!("app_restarted_while_waiting_for_answer"))
        );

        // Verify tool_call_permission block: clean interrupted fields, ZERO duplicate English error block!
        let perm_msg = svc.get_message(&m_perm).unwrap().unwrap();
        assert_eq!(perm_msg["status"], "error");
        let perm_blks: Vec<Value> =
            serde_json::from_str(perm_msg["content"].as_str().unwrap()).unwrap();
        assert_eq!(perm_blks.iter().filter(|b| b["type"] == "error").count(), 0);
        let p = perm_blks
            .iter()
            .find(|b| b["action_type"] == "tool_call_permission")
            .unwrap();
        assert_eq!(p.pointer("/extra/interrupted"), Some(&json!(true)));
        assert_eq!(p.pointer("/extra/recoverable"), Some(&json!(true)));
        assert_eq!(p.pointer("/extra/needsUserAction"), Some(&json!(false)));
        assert_eq!(
            p.pointer("/extra/permissionResolution"),
            Some(&json!("interrupted"))
        );
        assert_eq!(
            p.pointer("/extra/interactionStatus"),
            Some(&json!("interrupted"))
        );
        assert_eq!(
            p.pointer("/extra/interruptedReason"),
            Some(&json!("permission_interrupted"))
        );

        // Verify plain crashed message DOES receive 1 fallback error block with interruptedReason="turn_interrupted"
        let plain_msg = svc.get_message(&m_plain).unwrap().unwrap();
        assert_eq!(plain_msg["status"], "error");
        let plain_blks: Vec<Value> =
            serde_json::from_str(plain_msg["content"].as_str().unwrap()).unwrap();
        let errs: Vec<&Value> = plain_blks.iter().filter(|b| b["type"] == "error").collect();
        assert_eq!(errs.len(), 1);
        assert_eq!(
            errs[0].pointer("/extra/interruptedReason"),
            Some(&json!("turn_interrupted"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
