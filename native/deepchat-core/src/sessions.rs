use crate::files::{estimate_tokens, export_session, extract_message_display_text};
use crate::schema::{now_ms, with_main_db};
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub type CoreEventSink = Arc<dyn Fn(String, Value) + Send + Sync + 'static>;

pub struct SessionService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    active_session_by_window: Mutex<HashMap<i32, String>>,
    active_runs: Mutex<HashMap<String, String>>, // runId -> sessionId
    events: CoreEventSink,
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
            active_runs: Mutex::new(HashMap::new()),
            events,
        }
    }

    pub fn active_run_count(&self) -> usize {
        self.active_runs.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn register_active_run(&self, run_id: &str, session_id: &str) {
        if let Ok(mut g) = self.active_runs.lock() {
            g.insert(run_id.to_string(), session_id.to_string());
        }
    }

    pub fn finish_active_run(&self, run_id: &str) {
        if let Ok(mut g) = self.active_runs.lock() {
            g.remove(run_id);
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
        let id = format!("sess-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO new_sessions (id, agent_id, title, project_dir, is_pinned, is_draft, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?6)",
                params![id, agent_id, title, project_dir, if is_draft { 1 } else { 0 }, now],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode, updated_at)
                 VALUES (?1, ?2, ?3, 'full_access', ?4)",
                params![id, provider_id, model_id, now],
            )
            .map_err(|e| e.to_string())?;
            let next_tape_id: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(entry_id), 0) + 1 FROM deepchat_tape_entries WHERE session_id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            let _ = conn.execute(
                "INSERT INTO deepchat_tape_entries (session_id, entry_id, kind, name, source_type, source_id, payload_json, created_at)
                 VALUES (?1, ?2, 'event', 'session.created', 'session', ?1, ?3, ?4)",
                params![id, next_tape_id, json!({ "agentId": agent_id, "providerId": provider_id, "modelId": model_id }).to_string(), now],
            );
            Ok(())
        })?;
        let session = self.get_session(&id)?.ok_or_else(|| "created session missing".to_string())?;
        (self.events)("sessions.updated".into(), json!({ "sessionId": id, "reason": "created" }));
        Ok(session)
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.is_draft,
                        s.active_skills, s.disabled_agent_tools, s.subagent_enabled, s.session_kind,
                        s.parent_session_id, s.orchestration_policy, s.tool_mode_override,
                        s.created_at, s.updated_at,
                        COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''),
                        COALESCE(d.permission_mode, 'full_access'), d.system_prompt,
                        d.temperature, d.top_p, d.context_length, d.max_tokens,
                        d.thinking_budget, d.reasoning_effort, d.reasoning_visibility, d.verbosity
                 FROM new_sessions s
                 LEFT JOIN deepchat_sessions d ON d.id = s.id
                 WHERE s.id = ?1",
                params![session_id],
                |r| {
                    let skills: Value = serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_else(|_| json!([]));
                    let disabled_tools: Value = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_else(|_| json!([]));
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "agentId": r.get::<_, String>(1)?,
                        "title": r.get::<_, String>(2)?,
                        "projectDir": r.get::<_, Option<String>>(3)?,
                        "isPinned": r.get::<_, i64>(4)? != 0,
                        "isDraft": r.get::<_, i64>(5)? != 0,
                        "activeSkills": skills,
                        "disabledAgentTools": disabled_tools,
                        "subagentEnabled": r.get::<_, i64>(8)? != 0,
                        "sessionKind": r.get::<_, String>(9)?,
                        "parentSessionId": r.get::<_, Option<String>>(10)?,
                        "orchestrationPolicy": r.get::<_, String>(11)?,
                        "toolModeOverride": r.get::<_, Option<String>>(12)?,
                        "createdAt": r.get::<_, i64>(13)?,
                        "updatedAt": r.get::<_, i64>(14)?,
                        "providerId": r.get::<_, String>(15)?,
                        "modelId": r.get::<_, String>(16)?,
                        "permissionMode": r.get::<_, String>(17)?,
                        "status": "idle",
                        "generationSettings": {
                            "systemPrompt": r.get::<_, Option<String>>(18)?.unwrap_or_default(),
                            "temperature": r.get::<_, Option<f64>>(19)?.unwrap_or(0.6),
                            "topP": r.get::<_, Option<f64>>(20)?,
                            "contextLength": r.get::<_, Option<i64>>(21)?.unwrap_or(128000),
                            "maxTokens": r.get::<_, Option<i64>>(22)?.unwrap_or(8192),
                            "timeout": 120000,
                            "thinkingBudget": r.get::<_, Option<i64>>(23)?,
                            "reasoningEffort": r.get::<_, Option<String>>(24)?,
                            "reasoningVisibility": r.get::<_, Option<String>>(25)?,
                            "verbosity": r.get::<_, Option<String>>(26)?,
                        }
                    }))
                },
            )
            .optional()
            .map_err(|e| e.to_string())
        })
    }

    pub fn list_sessions(&self, agent_id: Option<&str>, limit: i64) -> Result<Vec<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let sql = if agent_id.is_some() {
                "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.is_draft, s.session_kind, s.created_at, s.updated_at, COALESCE(d.provider_id, ''), COALESCE(d.model_id, '')
                 FROM new_sessions s LEFT JOIN deepchat_sessions d ON d.id = s.id
                 WHERE s.agent_id = ?1 AND s.is_draft = 0
                 ORDER BY s.is_pinned DESC, s.updated_at DESC LIMIT ?2"
            } else {
                "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.is_draft, s.session_kind, s.created_at, s.updated_at, COALESCE(d.provider_id, ''), COALESCE(d.model_id, '')
                 FROM new_sessions s LEFT JOIN deepchat_sessions d ON d.id = s.id
                 WHERE s.is_draft = 0
                 ORDER BY s.is_pinned DESC, s.updated_at DESC LIMIT ?1"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "agentId": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "projectDir": r.get::<_, Option<String>>(3)?,
                    "isPinned": r.get::<_, i64>(4)? != 0,
                    "isDraft": r.get::<_, i64>(5)? != 0,
                    "sessionKind": r.get::<_, String>(6)?,
                    "createdAt": r.get::<_, i64>(7)?,
                    "updatedAt": r.get::<_, i64>(8)?,
                    "providerId": r.get::<_, String>(9)?,
                    "modelId": r.get::<_, String>(10)?,
                    "status": "idle",
                }))
            };
            let items: Vec<Value> = if let Some(aid) = agent_id {
                stmt.query_map(params![aid, limit], mapper)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect()
            } else {
                stmt.query_map(params![limit], mapper)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect()
            };
            Ok(items)
        })
    }

    pub fn list_messages(&self, session_id: &str, limit: i64) -> Result<Vec<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at
                     FROM deepchat_messages WHERE session_id = ?1 ORDER BY order_seq ASC LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let items: Vec<Value> = stmt
                .query_map(params![session_id, limit], |r| {
                    let meta: Value = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_else(|_| json!({}));
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "sessionId": r.get::<_, String>(1)?,
                        "orderSeq": r.get::<_, i64>(2)?,
                        "role": r.get::<_, String>(3)?,
                        "content": r.get::<_, String>(4)?,
                        "status": r.get::<_, String>(5)?,
                        "isContextEdge": r.get::<_, i64>(6)?,
                        "metadata": meta,
                        "createdAt": r.get::<_, i64>(8)?,
                        "updatedAt": r.get::<_, i64>(9)?,
                    }))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            Ok(items)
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
        let id = format!("msg-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        let order_seq = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let next_seq: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(order_seq), 0) + 1 FROM deepchat_messages WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO deepchat_messages (id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?8)",
                params![id, session_id, next_seq, role, content_json, status, metadata.to_string(), now],
            )
            .map_err(|e| e.to_string())?;
            let _ = conn.execute(
                "UPDATE new_sessions SET is_draft = 0, updated_at = ?1, revision = revision + 1 WHERE id = ?2",
                params![now, session_id],
            );
            let next_tape_id: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(entry_id), 0) + 1 FROM deepchat_tape_entries WHERE session_id = ?1",
                    params![session_id],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            let _ = conn.execute(
                "INSERT INTO deepchat_tape_entries (session_id, entry_id, kind, name, source_type, source_id, payload_json, created_at)
                 VALUES (?1, ?2, 'message', ?3, 'message', ?4, ?5, ?6)",
                params![session_id, next_tape_id, format!("message.{role}"), id, json!({ "role": role, "status": status }).to_string(), now],
            );
            Ok(next_seq)
        })?;
        Ok(json!({
            "id": id,
            "sessionId": session_id,
            "orderSeq": order_seq,
            "role": role,
            "content": content_json,
            "status": status,
            "isContextEdge": 0,
            "metadata": metadata,
            "createdAt": now,
            "updatedAt": now,
        }))
    }

    pub fn update_message_content(
        &self,
        message_id: &str,
        content_json: &str,
        status: &str,
        metadata: Option<&Value>,
    ) -> Result<(), String> {
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            if let Some(meta) = metadata {
                conn.execute(
                    "UPDATE deepchat_messages SET content = ?1, status = ?2, metadata = ?3, updated_at = ?4 WHERE id = ?5",
                    params![content_json, status, meta.to_string(), now, message_id],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "UPDATE deepchat_messages SET content = ?1, status = ?2, updated_at = ?3 WHERE id = ?4",
                    params![content_json, status, now, message_id],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    pub fn record_usage(
        &self,
        message_id: &str,
        session_id: &str,
        provider_id: &str,
        model_id: &str,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
    ) {
        let now = now_ms();
        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let total = input_tokens + output_tokens;
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "INSERT INTO deepchat_usage_stats (usage_id, message_id, usage_category, session_id, usage_date, provider_id, model_id, input_tokens, output_tokens, total_tokens, cached_input_tokens, source, created_at, updated_at)
                 VALUES (?1, ?1, 'chat', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'live', ?10, ?10)
                 ON CONFLICT(usage_id) DO UPDATE SET
                   input_tokens = excluded.input_tokens, output_tokens = excluded.output_tokens, total_tokens = excluded.total_tokens, updated_at = excluded.updated_at",
                params![message_id, session_id, date, provider_id, model_id, input_tokens as i64, output_tokens as i64, total as i64, cached_tokens as i64, now],
            );
            Ok(())
        });
    }

    pub async fn handle_route(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
    ) -> Option<Result<Value, String>> {
        match route {
            "sessions.list" | "sessions.listLightweight" => {
                let agent_id = input.get("agentId").and_then(Value::as_str);
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(100).clamp(1, 500);
                Some(self.list_sessions(agent_id, limit).map(|items| {
                    json!({ "sessions": items, "items": items, "hasMore": false, "nextCursor": Value::Null })
                }))
            }
            "sessions.get" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.get_session(sid).map(|s| json!({ "session": s })))
            }
            "sessions.create" | "sessions.createDraft" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                let title = input.get("title").and_then(Value::as_str).unwrap_or("New Chat");
                let project_dir = input.get("projectDir").and_then(Value::as_str);
                let provider_id = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let is_draft = route == "sessions.createDraft";
                Some(self.create_session(agent_id, title, project_dir, provider_id, model_id, is_draft).map(|s| {
                    if let Some(id) = s.get("id").and_then(Value::as_str) {
                        if let Ok(mut g) = self.active_session_by_window.lock() {
                            g.insert(window_id, id.to_string());
                        }
                    }
                    json!({ "session": s })
                }))
            }
            "sessions.activate" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                if let Ok(mut g) = self.active_session_by_window.lock() {
                    g.insert(window_id, sid.to_string());
                }
                Some(self.get_session(sid).map(|s| json!({ "session": s, "activated": s.is_some() })))
            }
            "sessions.deactivate" => {
                if let Ok(mut g) = self.active_session_by_window.lock() {
                    g.remove(&window_id);
                }
                Some(Ok(json!({ "deactivated": true })))
            }
            "sessions.getActive" => {
                let sid = self.active_session_by_window.lock().ok().and_then(|g| g.get(&window_id).cloned());
                Some(match sid {
                    Some(id) => self.get_session(&id).map(|s| json!({ "session": s })),
                    None => Ok(json!({ "session": Value::Null })),
                })
            }
            "sessions.getMessages" | "sessions.listMessages" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(200);
                Some(self.list_messages(sid, limit).map(|msgs| {
                    json!({ "messages": msgs, "hasMore": false, "nextCursor": Value::Null })
                }))
            }
            "sessions.rename" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let title = input.get("title").and_then(Value::as_str).unwrap_or("Untitled");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "UPDATE new_sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
                        params![title, now_ms(), sid],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "renamed": true, "title": title }))
                }))
            }
            "sessions.togglePinned" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let pinned = input.get("pinned").and_then(Value::as_bool);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let cur: i64 = conn
                        .query_row("SELECT is_pinned FROM new_sessions WHERE id = ?1", params![sid], |r| r.get(0))
                        .unwrap_or(0);
                    let next = pinned.unwrap_or(cur == 0);
                    conn.execute(
                        "UPDATE new_sessions SET is_pinned = ?1, updated_at = ?2 WHERE id = ?3",
                        params![if next { 1 } else { 0 }, now_ms(), sid],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "isPinned": next }))
                }))
            }
            "sessions.delete" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute("DELETE FROM deepchat_messages WHERE session_id = ?1", params![sid]);
                    let _ = conn.execute("DELETE FROM deepchat_sessions WHERE id = ?1", params![sid]);
                    let _ = conn.execute("DELETE FROM deepchat_tape_entries WHERE session_id = ?1", params![sid]);
                    let changes = conn
                        .execute("DELETE FROM new_sessions WHERE id = ?1", params![sid])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "deleted": changes > 0 }))
                }))
            }
            "sessions.clearMessages" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute("DELETE FROM deepchat_messages WHERE session_id = ?1", params![sid])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "cleared": true }))
                }))
            }
            "sessions.deleteMessage" => {
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM deepchat_messages WHERE id = ?1", params![mid])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "deleted": changes > 0 }))
                }))
            }
            "sessions.editUserMessage" => {
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                let text = input.get("text").or_else(|| input.get("content")).and_then(Value::as_str).unwrap_or("");
                let content = json!({ "text": text }).to_string();
                Some(self.update_message_content(mid, &content, "sent", None).map(|_| json!({ "updated": true })))
            }
            "sessions.fork" => {
                let src_id = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let target_msg_id = input.get("targetMessageId").and_then(Value::as_str);
                Some((|| {
                    let src = self.get_session(src_id)?.ok_or_else(|| format!("session not found: {src_id}"))?;
                    let forked = self.create_session(
                        src["agentId"].as_str().unwrap_or("deepchat"),
                        &format!("{} (Fork)", src["title"].as_str().unwrap_or("Chat")),
                        src["projectDir"].as_str(),
                        src["providerId"].as_str().unwrap_or(""),
                        src["modelId"].as_str().unwrap_or(""),
                        false,
                    )?;
                    let new_id = forked["id"].as_str().unwrap_or("");
                    for msg in self.list_messages(src_id, 500)? {
                        let role = msg["role"].as_str().unwrap_or("user");
                        let content = msg["content"].as_str().unwrap_or("");
                        let status = msg["status"].as_str().unwrap_or("sent");
                        let _ = self.append_message(new_id, role, content, status, &msg["metadata"]);
                        if target_msg_id.is_some_and(|t| msg["id"].as_str() == Some(t)) {
                            break;
                        }
                    }
                    Ok(json!({ "session": forked }))
                })())
            }
            "sessions.setModel" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode, updated_at)
                         VALUES (?1, ?2, ?3, 'full_access', ?4)
                         ON CONFLICT(id) DO UPDATE SET provider_id = excluded.provider_id, model_id = excluded.model_id, updated_at = excluded.updated_at",
                        params![sid, pid, mid, now_ms()],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "updated": true }))
                }))
            }
            "sessions.setProjectDir" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let dir = input.get("projectDir").and_then(Value::as_str);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "UPDATE new_sessions SET project_dir = ?1, updated_at = ?2 WHERE id = ?3",
                        params![dir, now_ms(), sid],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "updated": true }))
                }))
            }
            "sessions.getPermissionMode" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mode: String = conn
                        .query_row("SELECT permission_mode FROM deepchat_sessions WHERE id = ?1", params![sid], |r| r.get(0))
                        .unwrap_or_else(|_| "full_access".into());
                    Ok(json!({ "mode": mode }))
                }))
            }
            "sessions.setPermissionMode" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let mode = input.get("mode").and_then(Value::as_str).unwrap_or("full_access");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode, updated_at)
                         VALUES (?1, '', '', ?2, ?3)
                         ON CONFLICT(id) DO UPDATE SET permission_mode = excluded.permission_mode, updated_at = excluded.updated_at",
                        params![sid, mode, now_ms()],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "mode": mode }))
                }))
            }
            "sessions.getGenerationSettings" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.get_session(sid).map(|s| {
                    let gs = s
                        .and_then(|v| v.get("generationSettings").cloned())
                        .unwrap_or_else(|| json!({ "systemPrompt": "", "temperature": 0.6, "contextLength": 128000, "maxTokens": 8192, "timeout": 120000 }));
                    json!({ "settings": gs })
                }))
            }
            "sessions.updateGenerationSettings" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let patch = input.get("settings").unwrap_or(input);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    // Explicitly preserve 0.0 temperature!
                    if let Some(sp) = patch.get("systemPrompt").and_then(Value::as_str) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET system_prompt = ?1 WHERE id = ?2", params![sp, sid]);
                    }
                    if let Some(t) = patch.get("temperature").and_then(Value::as_f64) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET temperature = ?1 WHERE id = ?2", params![t, sid]);
                    }
                    if let Some(tp) = patch.get("topP").and_then(Value::as_f64) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET top_p = ?1 WHERE id = ?2", params![tp, sid]);
                    }
                    if let Some(cl) = patch.get("contextLength").and_then(Value::as_i64) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET context_length = ?1 WHERE id = ?2", params![cl, sid]);
                    }
                    if let Some(mt) = patch.get("maxTokens").and_then(Value::as_i64) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET max_tokens = ?1 WHERE id = ?2", params![mt, sid]);
                    }
                    if let Some(tb) = patch.get("thinkingBudget").and_then(Value::as_i64) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET thinking_budget = ?1 WHERE id = ?2", params![tb, sid]);
                    }
                    if let Some(re) = patch.get("reasoningEffort").and_then(Value::as_str) {
                        let _ = conn.execute("UPDATE deepchat_sessions SET reasoning_effort = ?1 WHERE id = ?2", params![re, sid]);
                    }
                    let _ = conn.execute("UPDATE deepchat_sessions SET updated_at = ?1 WHERE id = ?2", params![now_ms(), sid]);
                    Ok(())
                }).and_then(|_| {
                    self.get_session(sid).map(|s| json!({ "settings": s.and_then(|v| v.get("generationSettings").cloned()).unwrap_or_else(|| json!({})) }))
                }))
            }
            "sessions.export" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let fmt = input.get("format").and_then(Value::as_str).unwrap_or("markdown");
                Some((|| {
                    let sess = self.get_session(sid)?.ok_or_else(|| format!("session not found: {sid}"))?;
                    let msgs = self.list_messages(sid, 1000)?;
                    let (filename, content) = export_session(&sess, &msgs, fmt)?;
                    Ok(json!({ "filename": filename, "content": content }))
                })())
            }
            "sessions.getUsageDashboard" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let (in_tok, out_tok, tot_tok, msg_cnt): (i64, i64, i64, i64) = conn
                    .query_row(
                        "SELECT COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), COALESCE(SUM(total_tokens), 0), COUNT(*) FROM deepchat_usage_stats",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .unwrap_or((0, 0, 0, 0));
                let mut stmt = conn
                    .prepare("SELECT usage_date, SUM(input_tokens), SUM(output_tokens), SUM(total_tokens), COUNT(*) FROM deepchat_usage_stats GROUP BY usage_date ORDER BY usage_date ASC LIMIT 90")
                    .map_err(|e| e.to_string())?;
                let daily: Vec<Value> = stmt
                    .query_map([], |r| {
                        Ok(json!({
                            "date": r.get::<_, String>(0)?,
                            "inputTokens": r.get::<_, i64>(1)?,
                            "outputTokens": r.get::<_, i64>(2)?,
                            "totalTokens": r.get::<_, i64>(3)?,
                            "messageCount": r.get::<_, i64>(4)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(json!({
                    "dashboard": {
                        "summary": {
                            "inputTokens": in_tok,
                            "outputTokens": out_tok,
                            "totalTokens": tot_tok,
                            "messageCount": msg_cnt,
                        },
                        "daily": daily,
                        "providers": [],
                        "models": [],
                    }
                }))
            })),
            "sessions.getContextOccupancy" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let msgs = self.list_messages(sid, 500)?;
                    let tokens: usize = msgs.iter().map(|m| estimate_tokens(&extract_message_display_text(m))).sum();
                    Ok(json!({
                        "snapshot": {
                            "freshness": "current",
                            "source": "estimated",
                            "occupiedTokens": tokens,
                            "contextWindowTokens": 128000,
                            "requestSeq": 1,
                            "manifestEntryId": Value::Null,
                            "providerAttemptEntryId": Value::Null,
                            "measuredAt": now_ms(),
                        }
                    }))
                })())
            }
            "sessions.listTapeInspectorPage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 200);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT entry_id, kind, name, source_type, source_id, created_at FROM deepchat_tape_entries WHERE session_id = ?1 ORDER BY entry_id ASC LIMIT ?2")
                        .map_err(|e| e.to_string())?;
                    let records: Vec<Value> = stmt
                        .query_map(params![sid, limit], |r| {
                            let eid: i64 = r.get(0)?;
                            let kind: String = r.get(1)?;
                            Ok(json!({
                                "recordType": "fact",
                                "key": format!("entry:{eid}"),
                                "entryId": eid,
                                "kind": kind,
                                "family": "other",
                                "name": r.get::<_, Option<String>>(2)?,
                                "sourceType": r.get::<_, Option<String>>(3)?,
                                "sourceId": r.get::<_, Option<String>>(4)?,
                                "createdAt": r.get::<_, i64>(5)?,
                            }))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "records": records, "hasMore": false, "nextCursor": Value::Null }))
                }))
            }
            "sessions.listMessageTraces" => {
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT id, message_id, provider_id, model_id, endpoint, headers_json, body_json, truncated, created_at FROM deepchat_message_traces WHERE message_id = ?1 ORDER BY created_at ASC")
                        .map_err(|e| e.to_string())?;
                    let traces: Vec<Value> = stmt
                        .query_map(params![mid], |r| {
                            Ok(json!({
                                "id": r.get::<_, String>(0)?,
                                "messageId": r.get::<_, String>(1)?,
                                "providerId": r.get::<_, String>(2)?,
                                "modelId": r.get::<_, String>(3)?,
                                "endpoint": r.get::<_, String>(4)?,
                                "headersJson": r.get::<_, String>(5)?,
                                "bodyJson": r.get::<_, String>(6)?,
                                "truncated": r.get::<_, i64>(7)? != 0,
                                "createdAt": r.get::<_, i64>(8)?,
                            }))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "traces": traces }))
                }))
            }
            "sessions.searchHistory" => {
                let query = input.get("query").and_then(Value::as_str).unwrap_or("").trim();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let pat = format!("%{}%", query);
                    let mut stmt = conn
                        .prepare(
                            "SELECT m.id, m.session_id, s.title, m.role, m.content, m.created_at
                             FROM deepchat_messages m JOIN new_sessions s ON s.id = m.session_id
                             WHERE m.content LIKE ?1 ORDER BY m.created_at DESC LIMIT 50",
                        )
                        .map_err(|e| e.to_string())?;
                    let hits: Vec<Value> = stmt
                        .query_map(params![pat], |r| {
                            Ok(json!({
                                "messageId": r.get::<_, String>(0)?,
                                "sessionId": r.get::<_, String>(1)?,
                                "sessionTitle": r.get::<_, String>(2)?,
                                "role": r.get::<_, String>(3)?,
                                "snippet": r.get::<_, String>(4)?.chars().take(200).collect::<String>(),
                                "createdAt": r.get::<_, i64>(5)?,
                            }))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "hits": hits, "results": hits }))
                }))
            }
            // === Orchestration ===
            "orchestration.getCapability" => Some(Ok(json!({
                "capability": {
                    "supported": true,
                    "policy": "explicit",
                    "maxConcurrentDelegations": 4,
                }
            }))),
            "orchestration.setPolicy" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let policy = input.get("policy").and_then(Value::as_str).unwrap_or("explicit");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE new_sessions SET orchestration_policy = ?1, updated_at = ?2 WHERE id = ?3",
                        params![policy, now_ms(), sid],
                    );
                    Ok(json!({
                        "applied": true,
                        "policy": policy,
                        "capability": { "supported": true, "policy": policy, "maxConcurrentDelegations": 4 },
                    }))
                }))
            }
            "orchestration.liveDelegation.list" => {
                let psid = input.get("parentSessionId").and_then(Value::as_str).unwrap_or("");
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT id, parent_session_id, child_session_id, target_agent_id, title, status, created_at, updated_at FROM live_delegations WHERE parent_session_id = ?1 ORDER BY updated_at DESC LIMIT ?2")
                        .map_err(|e| e.to_string())?;
                    let delegations: Vec<Value> = stmt
                        .query_map(params![psid, limit], |r| {
                            Ok(json!({
                                "id": r.get::<_, String>(0)?,
                                "parentSessionId": r.get::<_, String>(1)?,
                                "childSessionId": r.get::<_, Option<String>>(2)?,
                                "targetAgentId": r.get::<_, Option<String>>(3)?,
                                "title": r.get::<_, String>(4)?,
                                "status": r.get::<_, String>(5)?,
                                "createdAt": r.get::<_, i64>(6)?,
                                "updatedAt": r.get::<_, i64>(7)?,
                            }))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "delegations": delegations }))
                }))
            }
            // === Artifacts / Media / Audio ===
            "artifacts.describe" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                let path = Path::new(p);
                let exists = path.is_file();
                let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                Some(Ok(json!({ "exists": exists, "size": size, "path": p })))
            }
            "artifacts.read" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                Some(std::fs::read_to_string(p).map(|c| json!({ "content": c })).map_err(|e| e.to_string()))
            }
            "artifacts.delete" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                let ok = std::fs::remove_file(p).is_ok();
                Some(Ok(json!({ "deleted": ok })))
            }
            "media.generateImage" | "media.generateVideo" | "media.synthesizeSpeech" => {
                Some(Ok(json!({ "status": "unsupported_without_media_provider", "artifacts": [] })))
            }
            "audio.transcribeUpload" | "audio.transcribeArtifact" => {
                Some(Ok(json!({ "text": "", "language": "auto" })))
            }
            // Catch-all for remaining sessions.* auxiliary routes
            r if r.starts_with("sessions.") => Some(Ok(json!({ "ok": true }))),
            _ => None,
        }
    }
}
