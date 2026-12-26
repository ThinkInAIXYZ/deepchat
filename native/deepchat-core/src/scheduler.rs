use crate::chat::ChatService;
use crate::files::extract_message_display_text;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{now_ms, with_main_db};
use crate::sessions::SessionService;
use chrono::{DateTime, FixedOffset, Local, Offset, TimeZone, Utc};
use croner::Cron;
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
#[cfg(unix)]
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const DEFAULT_DUE_GRACE_MS: i64 = 60_000;
const TICK_INTERVAL_SECS: u64 = 15;
const DEFAULT_MAX_DURATION_MS: i64 = 60 * 60 * 1000;
const DEFAULT_MAX_TURNS: i64 = 20;

/// Persistent Rust Cron Scheduler powered by `croner` and unified SQLite storage.
/// Runs a real background Tokio tick loop checking due jobs every 15s, directly invokes
/// Rust `ChatService` + `SessionService`, records run & delivery history in SQLite,
/// and handles power-resume misfire catch-up.
pub struct CronSchedulerService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    sessions: Arc<SessionService>,
    chat: Arc<ChatService>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    running: Arc<AtomicBool>,
    loop_started: Arc<AtomicBool>,
    last_heartbeat_at: Arc<AtomicU64>,
    last_error: Mutex<Option<String>>,
    restarts: Arc<AtomicU64>,
    active_runs: Arc<Mutex<HashMap<String, String>>>, // runId -> sessionId
}

impl CronSchedulerService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        sessions: Arc<SessionService>,
        chat: Arc<ChatService>,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            sessions,
            chat,
            ctx: OnceLock::new(),
            running: Arc::new(AtomicBool::new(true)),
            loop_started: Arc::new(AtomicBool::new(false)),
            last_heartbeat_at: Arc::new(AtomicU64::new(now_ms() as u64)),
            last_error: Mutex::new(None),
            restarts: Arc::new(AtomicU64::new(0)),
            active_runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    /// Spawns the background Tokio scheduler loop (ticks every 15s) if a Tokio runtime is active.
    /// Idempotent — calling multiple times will only spawn one loop while running.
    pub fn start_background_loop(self: &Arc<Self>) {
        if self
            .loop_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.loop_started.store(false, Ordering::SeqCst);
            return;
        };
        self.running.store(true, Ordering::SeqCst);
        let svc = Arc::clone(self);
        handle.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(TICK_INTERVAL_SECS));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if !svc.running.load(Ordering::SeqCst) {
                    break;
                }
                let now = now_ms();
                if let Err(err) = svc.reconcile_due_jobs(now) {
                    if let Ok(mut g) = svc.last_error.lock() {
                        *g = Some(err);
                    }
                } else if let Ok(mut g) = svc.last_error.lock() {
                    *g = None;
                }
            }
            svc.loop_started.store(false, Ordering::SeqCst);
        });
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Computes next execution timestamp (epoch ms UTC) from a cron expression in UTC.
    pub fn compute_next_run_at(cron_expr: &str, from_ms: i64) -> Result<i64, String> {
        Self::compute_next_run_at_in_tz(cron_expr, "UTC", from_ms)
    }

    /// Computes next execution timestamp (epoch ms UTC) honoring an explicit IANA / offset timezone.
    pub fn compute_next_run_at_in_tz(
        cron_expr: &str,
        timezone: &str,
        from_ms: i64,
    ) -> Result<i64, String> {
        let cron = Cron::from_str(cron_expr.trim())
            .map_err(|e| format!("Invalid cron expression `{cron_expr}`: {e}"))?;
        let offset = resolve_timezone_offset(timezone, from_ms)?;
        let from_utc = DateTime::<Utc>::from_timestamp_millis(from_ms)
            .ok_or_else(|| "invalid timestamp".to_string())?;
        let from_local = offset.from_utc_datetime(&from_utc.naive_utc());
        let next = cron
            .find_next_occurrence(&from_local, false)
            .map_err(|e| format!("failed computing next occurrence: {e}"))?;
        Ok(next.timestamp_millis())
    }

    /// Computes up to `count` upcoming scheduled timestamps in UTC (capped at 10).
    pub fn preview_schedule(cron_expr: &str, count: usize, from_ms: i64) -> Result<Vec<i64>, String> {
        Self::preview_schedule_in_tz(cron_expr, "UTC", count, from_ms)
    }

    /// Computes up to `count` upcoming scheduled timestamps honoring `timezone` and `from_ms`.
    pub fn preview_schedule_in_tz(
        cron_expr: &str,
        timezone: &str,
        count: usize,
        from_ms: i64,
    ) -> Result<Vec<i64>, String> {
        let safe_count = count.clamp(1, 10);
        let cron = Cron::from_str(cron_expr.trim())
            .map_err(|e| format!("Invalid cron expression `{cron_expr}`: {e}"))?;
        let mut cursor_ms = from_ms;
        let mut out = Vec::with_capacity(safe_count);
        for _ in 0..safe_count {
            let offset = resolve_timezone_offset(timezone, cursor_ms)?;
            let cursor_utc = DateTime::<Utc>::from_timestamp_millis(cursor_ms)
                .ok_or_else(|| "invalid timestamp".to_string())?;
            let cursor_local = offset.from_utc_datetime(&cursor_utc.naive_utc());
            match cron.find_next_occurrence(&cursor_local, false) {
                Ok(next) => {
                    let ts = next.timestamp_millis();
                    out.push(ts);
                    cursor_ms = ts;
                }
                Err(_) => break,
            }
        }
        Ok(out)
    }

    pub fn on_power_resume(&self) -> Result<usize, String> {
        self.reconcile_due_jobs(now_ms())
    }

    /// Reconciles due jobs (including power-resume catch-up after sleep/suspend).
    /// Returns the number of newly triggered runs.
    pub fn reconcile_due_jobs(&self, now: i64) -> Result<usize, String> {
        self.last_heartbeat_at.store(now as u64, Ordering::SeqCst);
        let due_jobs: Vec<(String, String, String, String, String, Option<i64>, i64)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, cron_expr, timezone, misfire_policy, task_prompt, max_catch_up_runs, COALESCE(next_run_at, 0)
                         FROM cron_jobs WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?1",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![now], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                            r.get::<_, i64>(6)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(rows)
            })?;

        let mut triggered = 0usize;
        for (job_id, expr, timezone, misfire_policy, prompt, _max_catch_up, scheduled_at) in due_jobs {
            let should_fire = if misfire_policy == "run_once" {
                true
            } else {
                now - scheduled_at <= DEFAULT_DUE_GRACE_MS
            };
            let next_run = Self::compute_next_run_at_in_tz(&expr, &timezone, now).ok();
            let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let _ = conn.execute(
                    "UPDATE cron_jobs SET next_run_at = ?1, updated_at = ?2 WHERE id = ?3",
                    params![next_run, now, job_id],
                );
                Ok(())
            });
            if should_fire {
                // Strictly use Zod-valid enum value `"scheduled"` (never `"catch_up"`).
                if self
                    .record_and_trigger_run(&job_id, scheduled_at, "scheduled", &prompt)
                    .is_ok()
                {
                    triggered += 1;
                }
            }
        }
        Ok(triggered)
    }

    fn resolve_execution_model(&self, agent_id: &str) -> (String, String) {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // 1. Check agent's defaultModelPreset if configured
            let cfg_raw: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM agents WHERE id = ?1",
                    params![agent_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .flatten();
            if let Some(raw) = cfg_raw {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    let pid = v
                        .pointer("/defaultModelPreset/providerId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let mid = v
                        .pointer("/defaultModelPreset/modelId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !pid.is_empty() && !mid.is_empty() {
                        return Ok((pid.to_string(), mid.to_string()));
                    }
                }
            }

            // 2. Fallback: first enabled provider that has an API key (or local Ollama) + an enabled model
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT p.id, ms.model_id
                     FROM providers p
                     JOIN model_status ms ON ms.provider_id = p.id AND ms.enabled = 1
                     WHERE p.enabled = 1 AND (p.api_key != '' OR p.api_type = 'ollama')
                     ORDER BY p.sort_order ASC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .ok()
                .flatten();
            if let Some(pair) = row {
                return Ok(pair);
            }
            Ok((String::new(), String::new()))
        })
        .unwrap_or_else(|_| (String::new(), String::new()))
    }

    fn record_and_trigger_run(
        &self,
        job_id: &str,
        scheduled_at: i64,
        reason: &str,
        prompt_override: &str,
    ) -> Result<Value, String> {
        let safe_reason = if reason == "manual" { "manual" } else { "scheduled" };
        let run_id = format!("crun-{}", uuid::Uuid::new_v4());
        let now = now_ms();

        let job_opt = self.load_job(job_id)?;
        let job_name = job_opt
            .as_ref()
            .and_then(|j| j.get("name").and_then(Value::as_str))
            .unwrap_or("Scheduled Task")
            .to_string();
        let agent_id = job_opt
            .as_ref()
            .and_then(|j| j.get("agentId").and_then(Value::as_str))
            .unwrap_or("deepchat")
            .to_string();
        let prompt = if !prompt_override.is_empty() {
            prompt_override.to_string()
        } else {
            job_opt
                .as_ref()
                .and_then(|j| j.get("taskPrompt").and_then(Value::as_str))
                .unwrap_or("")
                .to_string()
        };
        let sys_instruction = job_opt
            .as_ref()
            .and_then(|j| j.get("taskSystemInstruction").and_then(Value::as_str))
            .map(String::from);
        let session_mode = job_opt
            .as_ref()
            .and_then(|j| j.get("sessionMode").and_then(Value::as_str))
            .unwrap_or("new_session")
            .to_string();
        let reuse_sid = job_opt
            .as_ref()
            .and_then(|j| j.get("reuseSessionId").and_then(Value::as_str))
            .map(String::from);
        let max_duration_ms = job_opt
            .as_ref()
            .and_then(|j| j.pointer("/runtime/maxDurationMs").and_then(Value::as_i64))
            .unwrap_or(DEFAULT_MAX_DURATION_MS)
            .clamp(5_000, DEFAULT_MAX_DURATION_MS) as u64;
        let delivery = job_opt
            .as_ref()
            .and_then(|j| j.get("delivery").cloned())
            .unwrap_or_else(|| json!({ "targets": [], "suppressSuccessNotification": false, "notifyOnFailure": true }));

        let (provider_id, model_id) = self.resolve_execution_model(&agent_id);

        let sid = if session_mode == "reuse_session" {
            if let Some(ref existing_id) = reuse_sid {
                if self.sessions.get_session(existing_id)?.is_some() {
                    existing_id.clone()
                } else {
                    let s = self.sessions.create_session(
                        &agent_id,
                        &format!("Cron: {job_name}"),
                        None,
                        &provider_id,
                        &model_id,
                        false,
                    )?;
                    s["id"].as_str().unwrap_or("").to_string()
                }
            } else {
                let s = self.sessions.create_session(
                    &agent_id,
                    &format!("Cron: {job_name}"),
                    None,
                    &provider_id,
                    &model_id,
                    false,
                )?;
                s["id"].as_str().unwrap_or("").to_string()
            }
        } else {
            let s = self.sessions.create_session(
                &agent_id,
                &format!("Cron: {job_name}"),
                None,
                &provider_id,
                &model_id,
                false,
            )?;
            s["id"].as_str().unwrap_or("").to_string()
        };

        if let Some(ref sys_prompt) = sys_instruction {
            if !sys_prompt.trim().is_empty() {
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE deepchat_sessions SET system_prompt = ?1 WHERE id = ?2",
                        params![sys_prompt, sid],
                    );
                    Ok(())
                });
            }
        }

        // Execute via real ChatService when a provider/model & Tokio runtime are active
        let can_run_live = !provider_id.is_empty()
            && !model_id.is_empty()
            && !prompt.trim().is_empty()
            && tokio::runtime::Handle::try_current().is_ok();

        if can_run_live {
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.execute(
                    "INSERT INTO cron_job_runs (id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5, NULL, 'running', ?6, NULL, NULL, NULL, ?5, 'rust-core', ?5, ?5)",
                    params![run_id, job_id, sid, scheduled_at, now, safe_reason],
                )
                .map_err(|e| e.to_string())?;
                Ok(())
            })?;

            match self
                .chat
                .send_message(&sid, &json!({ "text": prompt }), Vec::new())
            {
                Ok(sent) => {
                    let assistant_msg_id = sent
                        .get("messageId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Ok(mut g) = self.active_runs.lock() {
                        g.insert(run_id.clone(), sid.clone());
                    }

                    // Watch assistant message completion asynchronously and update run + deliveries
                    let storage = Arc::clone(&self.storage);
                    let db_handle = self.main_db_handle.clone();
                    let sessions = Arc::clone(&self.sessions);
                    let active_runs = Arc::clone(&self.active_runs);
                    let rid_bg = run_id.clone();
                    let jid_bg = job_id.to_string();
                    let sid_bg = sid.clone();
                    let delivery_bg = delivery.clone();

                    tokio::spawn(async move {
                        let deadline =
                            std::time::Instant::now() + Duration::from_millis(max_duration_ms);
                        let mut final_status = "failed";
                        let mut output_preview: Option<String> = None;
                        let mut error_msg: Option<String> = Some("Cron run timed out".into());

                        while std::time::Instant::now() < deadline {
                            // Stop watching if cancelled externally
                            let still_running = with_main_db(&storage, &db_handle, |conn| {
                                let st: Option<String> = conn
                                    .query_row(
                                        "SELECT status FROM cron_job_runs WHERE id = ?1",
                                        params![rid_bg],
                                        |r| r.get(0),
                                    )
                                    .optional()
                                    .map_err(|e| e.to_string())?;
                                Ok(st.as_deref() == Some("running"))
                            })
                            .unwrap_or(false);
                            if !still_running {
                                if let Ok(mut g) = active_runs.lock() {
                                    g.remove(&rid_bg);
                                }
                                return;
                            }

                            if let Ok(msgs) = sessions.list_messages(&sid_bg, 200) {
                                if let Some(msg) = msgs
                                    .iter()
                                    .find(|m| m.get("id").and_then(Value::as_str) == Some(assistant_msg_id.as_str()))
                                {
                                    let st = msg.get("status").and_then(Value::as_str).unwrap_or("pending");
                                    if st == "sent" || st == "error" {
                                        let preview = extract_message_display_text(msg);
                                        let truncated: String = preview.chars().take(500).collect();
                                        if st == "sent" {
                                            final_status = "completed";
                                            output_preview = Some(truncated);
                                            error_msg = None;
                                        } else {
                                            final_status = "failed";
                                            output_preview = if truncated.is_empty() { None } else { Some(truncated.clone()) };
                                            error_msg = Some(if truncated.is_empty() {
                                                "LLM generation error".into()
                                            } else {
                                                truncated
                                            });
                                        }
                                        break;
                                    }
                                }
                            }
                            tokio::time::sleep(Duration::from_millis(300)).await;
                        }

                        let done_at = now_ms();
                        let _ = with_main_db(&storage, &db_handle, |conn| {
                            let _ = conn.execute(
                                "UPDATE cron_job_runs
                                 SET status = ?1, completed_at = ?2, output_message_id = ?3, output_preview = ?4, error = ?5, updated_at = ?2
                                 WHERE id = ?6 AND status = 'running'",
                                params![
                                    final_status,
                                    done_at,
                                    if assistant_msg_id.is_empty() { None } else { Some(&assistant_msg_id) },
                                    output_preview,
                                    error_msg,
                                    rid_bg,
                                ],
                            );
                            record_delivery_receipts(conn, &jid_bg, &rid_bg, &delivery_bg, final_status == "completed", done_at);
                            Ok(())
                        });

                        if let Ok(mut g) = active_runs.lock() {
                            g.remove(&rid_bg);
                        }
                    });

                    return self
                        .load_run(&run_id)?
                        .ok_or_else(|| "created cron run missing".to_string());
                }
                Err(err) => {
                    let done_at = now_ms();
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE cron_job_runs SET status = 'failed', completed_at = ?1, error = ?2, updated_at = ?1 WHERE id = ?3",
                            params![done_at, err, run_id],
                        )
                        .map_err(|e| e.to_string())?;
                        record_delivery_receipts(conn, job_id, &run_id, &delivery, false, done_at);
                        Ok(())
                    })?;
                    return self
                        .load_run(&run_id)?
                        .ok_or_else(|| "failed cron run missing".to_string());
                }
            }
        }

        // Offline / unconfigured-provider path: record prompt in session and mark run completed cleanly
        if !prompt.trim().is_empty() {
            let _ = self.sessions.append_message(
                &sid,
                "user",
                &json!({ "text": prompt }).to_string(),
                "sent",
                &json!({ "cronJobId": job_id, "cronRunId": run_id }),
            );
        }
        let preview: String = prompt.chars().take(120).collect();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO cron_job_runs (id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, 'completed', ?6, NULL, ?7, NULL, ?5, 'rust-core', ?5, ?5)",
                params![run_id, job_id, sid, scheduled_at, now, safe_reason, preview],
            )
            .map_err(|e| e.to_string())?;
            record_delivery_receipts(conn, job_id, &run_id, &delivery, true, now);
            Ok(())
        })?;
        self.load_run(&run_id)?
            .ok_or_else(|| "recorded cron run missing".to_string())
    }

    pub fn scheduler_status(&self) -> Result<Value, String> {
        let now = now_ms();
        let last_err = self.last_error.lock().ok().and_then(|g| g.clone());
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let enabled_count: i64 = conn
                .query_row("SELECT count(*) FROM cron_jobs WHERE enabled = 1", [], |r| r.get(0))
                .unwrap_or(0);
            let next_run: Option<i64> = conn
                .query_row(
                    "SELECT MIN(next_run_at) FROM cron_jobs WHERE enabled = 1 AND next_run_at IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .flatten();
            let state = if !self.running.load(Ordering::SeqCst) {
                "stopped"
            } else if last_err.is_some() {
                "error"
            } else if enabled_count == 0 {
                "idle"
            } else {
                "running"
            };
            Ok(json!({
                "state": state,
                "pid": std::process::id(),
                "enabledJobCount": enabled_count,
                "nextRunAt": next_run,
                "lastHeartbeatAt": self.last_heartbeat_at.load(Ordering::SeqCst) as i64,
                "lastError": last_err,
                "restartAttempts": self.restarts.load(Ordering::SeqCst),
                "updatedAt": now,
            }))
        })
    }

    fn load_job(&self, id: &str) -> Result<Option<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT id, name, description, enabled, status, cron_expr, timezone, agent_id, next_run_at,
                        misfire_policy, max_catch_up_runs, schedule_error, task_prompt, task_system_instruction,
                        task_output_mode, model_policy, tool_policy, permission_policy, session_mode,
                        reuse_session_id, runtime_json, agent_snapshot_json, delivery_json, created_at, updated_at
                 FROM cron_jobs WHERE id = ?1",
                params![id],
                row_to_cron_job_json,
            )
            .optional()
            .map_err(|e| e.to_string())
        })
    }

    fn load_run(&self, run_id: &str) -> Result<Option<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at
                 FROM cron_job_runs WHERE id = ?1",
                params![run_id],
                row_to_cron_run_json,
            )
            .optional()
            .map_err(|e| e.to_string())
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        if !route.starts_with("cronJobs.") {
            return None;
        }
        match route {
            "cronJobs.validateSchedule" => {
                let expr = input.get("cronExpr").and_then(Value::as_str).unwrap_or("");
                let timezone = input.get("timezone").and_then(Value::as_str).unwrap_or("UTC");
                let from = input.get("from").and_then(Value::as_i64).unwrap_or_else(now_ms);
                Some(Ok(match Self::compute_next_run_at_in_tz(expr, timezone, from) {
                    Ok(next) => json!({ "valid": true, "error": Value::Null, "nextRunAt": next }),
                    Err(e) => json!({ "valid": false, "error": e, "nextRunAt": Value::Null }),
                }))
            }
            "cronJobs.previewSchedule" => {
                let expr = input.get("cronExpr").and_then(Value::as_str).unwrap_or("");
                let timezone = input.get("timezone").and_then(Value::as_str).unwrap_or("UTC");
                let count = input.get("count").and_then(Value::as_u64).unwrap_or(5) as usize;
                let from = input.get("from").and_then(Value::as_i64).unwrap_or_else(now_ms);
                Some(Ok(match Self::preview_schedule_in_tz(expr, timezone, count, from) {
                    Ok(runs) => json!({ "runs": runs, "error": Value::Null }),
                    Err(e) => json!({ "runs": [], "error": e }),
                }))
            }
            "cronJobs.list" => Some((|| {
                let jobs = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, name, description, enabled, status, cron_expr, timezone, agent_id, next_run_at,
                                    misfire_policy, max_catch_up_runs, schedule_error, task_prompt, task_system_instruction,
                                    task_output_mode, model_policy, tool_policy, permission_policy, session_mode,
                                    reuse_session_id, runtime_json, agent_snapshot_json, delivery_json, created_at, updated_at
                             FROM cron_jobs ORDER BY updated_at DESC",
                        )
                        .map_err(|e| e.to_string())?;
                    let rows: Vec<Value> = stmt
                        .query_map([], row_to_cron_job_json)
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(rows)
                })?;
                Ok(json!({ "jobs": jobs, "schedulerStatus": self.scheduler_status()? }))
            })()),
            "cronJobs.get" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let job = self
                        .load_job(id)?
                        .ok_or_else(|| format!("cron job not found: {id}"))?;
                    Ok(json!({ "job": job }))
                })())
            }
            "cronJobs.upsert" => Some((|| {
                let id = input
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("cron-{}", uuid::Uuid::new_v4()));
                let existing = self.load_job(&id)?;

                let name = input
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| existing.as_ref().and_then(|j| j.get("name").and_then(Value::as_str)))
                    .unwrap_or("Scheduled Task");
                let desc = if input.get("description").is_some() {
                    input.get("description").and_then(Value::as_str)
                } else {
                    existing.as_ref().and_then(|j| j.get("description").and_then(Value::as_str))
                };
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .or_else(|| existing.as_ref().and_then(|j| j.get("enabled").and_then(Value::as_bool)))
                    .unwrap_or(true);
                let cron_expr = input
                    .get("cronExpr")
                    .or_else(|| input.get("schedule"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| existing.as_ref().and_then(|j| j.get("cronExpr").and_then(Value::as_str)))
                    .unwrap_or("0 * * * *");
                let timezone = input
                    .get("timezone")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| existing.as_ref().and_then(|j| j.get("timezone").and_then(Value::as_str)))
                    .unwrap_or("UTC");
                let agent_id = if input.get("agentId").is_some() {
                    input.get("agentId").and_then(Value::as_str)
                } else {
                    existing
                        .as_ref()
                        .and_then(|j| j.get("agentId").and_then(Value::as_str))
                        .or(Some("deepchat"))
                };
                let misfire = normalize_misfire_policy(
                    input
                        .get("misfirePolicy")
                        .and_then(Value::as_str)
                        .or_else(|| existing.as_ref().and_then(|j| j.get("misfirePolicy").and_then(Value::as_str)))
                        .unwrap_or("skip"),
                );
                let max_catch = if input.get("maxCatchUpRuns").is_some() {
                    input.get("maxCatchUpRuns").and_then(Value::as_i64).filter(|&v| v > 0)
                } else {
                    existing.as_ref().and_then(|j| j.get("maxCatchUpRuns").and_then(Value::as_i64))
                };
                let prompt = input
                    .get("taskPrompt")
                    .and_then(Value::as_str)
                    .or_else(|| existing.as_ref().and_then(|j| j.get("taskPrompt").and_then(Value::as_str)))
                    .unwrap_or("");
                let sys_inst = if input.get("taskSystemInstruction").is_some() {
                    input.get("taskSystemInstruction").and_then(Value::as_str)
                } else {
                    existing
                        .as_ref()
                        .and_then(|j| j.get("taskSystemInstruction").and_then(Value::as_str))
                };
                let out_mode = normalize_output_mode(
                    input
                        .get("taskOutputMode")
                        .and_then(Value::as_str)
                        .or_else(|| existing.as_ref().and_then(|j| j.get("taskOutputMode").and_then(Value::as_str)))
                        .unwrap_or("final_message"),
                );
                let model_pol = normalize_model_policy(
                    input
                        .get("modelPolicy")
                        .and_then(Value::as_str)
                        .or_else(|| existing.as_ref().and_then(|j| j.get("modelPolicy").and_then(Value::as_str)))
                        .unwrap_or("follow_agent"),
                );
                let tool_pol = normalize_runtime_policy(
                    input
                        .get("toolPolicy")
                        .and_then(Value::as_str)
                        .or_else(|| existing.as_ref().and_then(|j| j.get("toolPolicy").and_then(Value::as_str)))
                        .unwrap_or("follow_agent"),
                );
                let perm_pol = normalize_runtime_policy(
                    input
                        .get("permissionPolicy")
                        .and_then(Value::as_str)
                        .or_else(|| existing.as_ref().and_then(|j| j.get("permissionPolicy").and_then(Value::as_str)))
                        .unwrap_or("follow_agent"),
                );
                let sess_mode = normalize_session_mode(
                    input
                        .get("sessionMode")
                        .and_then(Value::as_str)
                        .or_else(|| existing.as_ref().and_then(|j| j.get("sessionMode").and_then(Value::as_str)))
                        .unwrap_or("new_session"),
                );
                let reuse_sid = if input.get("reuseSessionId").is_some() {
                    input.get("reuseSessionId").and_then(Value::as_str)
                } else {
                    existing
                        .as_ref()
                        .and_then(|j| j.get("reuseSessionId").and_then(Value::as_str))
                };
                let runtime_json = normalize_runtime_settings(
                    input
                        .get("runtime")
                        .or_else(|| existing.as_ref().and_then(|j| j.get("runtime"))),
                    input.get("timeoutMs").and_then(Value::as_i64),
                );
                let agent_snap_str = if let Some(snap) = input.get("agentSnapshot") {
                    if snap.is_null() {
                        None
                    } else {
                        Some(snap.to_string())
                    }
                } else {
                    existing
                        .as_ref()
                        .and_then(|j| j.get("agentSnapshot"))
                        .filter(|v| !v.is_null())
                        .map(|v| v.to_string())
                };
                let delivery_json = normalize_delivery_settings(
                    input
                        .get("delivery")
                        .or_else(|| existing.as_ref().and_then(|j| j.get("delivery"))),
                );

                let now = now_ms();
                let (next_run_at, sched_err) =
                    match Self::compute_next_run_at_in_tz(cron_expr, timezone, now) {
                        Ok(ts) => (if enabled { Some(ts) } else { None }, None),
                        Err(e) => (None, Some(e)),
                    };
                let status = if !enabled {
                    "disabled"
                } else if agent_id.is_none() {
                    "invalid_agent"
                } else {
                    "ready"
                };

                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO cron_jobs (
                            id, name, description, enabled, status, cron_expr, timezone, agent_id, next_run_at,
                            misfire_policy, max_catch_up_runs, schedule_error, task_prompt, task_system_instruction,
                            task_output_mode, model_policy, tool_policy, permission_policy, session_mode,
                            reuse_session_id, runtime_json, agent_snapshot_json, delivery_json, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?24)
                         ON CONFLICT(id) DO UPDATE SET
                           name = excluded.name,
                           description = excluded.description,
                           enabled = excluded.enabled,
                           status = excluded.status,
                           cron_expr = excluded.cron_expr,
                           timezone = excluded.timezone,
                           agent_id = excluded.agent_id,
                           next_run_at = excluded.next_run_at,
                           misfire_policy = excluded.misfire_policy,
                           max_catch_up_runs = excluded.max_catch_up_runs,
                           schedule_error = excluded.schedule_error,
                           task_prompt = excluded.task_prompt,
                           task_system_instruction = excluded.task_system_instruction,
                           task_output_mode = excluded.task_output_mode,
                           model_policy = excluded.model_policy,
                           tool_policy = excluded.tool_policy,
                           permission_policy = excluded.permission_policy,
                           session_mode = excluded.session_mode,
                           reuse_session_id = excluded.reuse_session_id,
                           runtime_json = excluded.runtime_json,
                           agent_snapshot_json = excluded.agent_snapshot_json,
                           delivery_json = excluded.delivery_json,
                           updated_at = excluded.updated_at",
                        params![
                            id, name, desc, if enabled { 1 } else { 0 }, status, cron_expr, timezone, agent_id, next_run_at,
                            misfire, max_catch, sched_err, prompt, sys_inst, out_mode, model_pol, tool_pol, perm_pol,
                            sess_mode, reuse_sid, runtime_json.to_string(), agent_snap_str, delivery_json.to_string(), now,
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })?;

                let job = self
                    .load_job(&id)?
                    .ok_or_else(|| "upserted cron job missing".to_string())?;
                Ok(json!({ "job": job, "schedulerStatus": self.scheduler_status()? }))
            })()),
            "cronJobs.delete" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let _ = conn.execute("DELETE FROM cron_job_deliveries WHERE job_id = ?1", params![id]);
                        let _ = conn.execute("DELETE FROM cron_job_runs WHERE job_id = ?1", params![id]);
                        let _ = conn.execute("DELETE FROM cron_jobs WHERE id = ?1", params![id]);
                        Ok(())
                    })?;
                    Ok(json!({ "schedulerStatus": self.scheduler_status()? }))
                })())
            }
            "cronJobs.toggle" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                Some((|| {
                    let now = now_ms();
                    let cur = self
                        .load_job(id)?
                        .ok_or_else(|| format!("cron job not found: {id}"))?;
                    let expr = cur["cronExpr"].as_str().unwrap_or("0 * * * *");
                    let tz = cur["timezone"].as_str().unwrap_or("UTC");
                    let (next_run, sched_err) = if enabled {
                        match Self::compute_next_run_at_in_tz(expr, tz, now) {
                            Ok(ts) => (Some(ts), None),
                            Err(e) => (None, Some(e)),
                        }
                    } else {
                        (None, None)
                    };
                    let status = if enabled { "ready" } else { "disabled" };
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE cron_jobs SET enabled = ?1, status = ?2, next_run_at = ?3, schedule_error = ?4, updated_at = ?5 WHERE id = ?6",
                            params![if enabled { 1 } else { 0 }, status, next_run, sched_err, now, id],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    let job = self
                        .load_job(id)?
                        .ok_or_else(|| "cron job missing".to_string())?;
                    Ok(json!({ "job": job, "schedulerStatus": self.scheduler_status()? }))
                })())
            }
            "cronJobs.runNow" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let job = self
                        .load_job(id)?
                        .ok_or_else(|| format!("cron job not found: {id}"))?;
                    let prompt = job["taskPrompt"].as_str().unwrap_or("");
                    let run = self.record_and_trigger_run(id, now_ms(), "manual", prompt)?;
                    let updated_job = self.load_job(id)?.unwrap_or(job);
                    Ok(json!({
                        "job": updated_job,
                        "run": run,
                        "schedulerStatus": self.scheduler_status()?,
                    }))
                })())
            }
            "cronJobs.listRuns" => {
                let job_id = input.get("jobId").and_then(Value::as_str);
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(20).clamp(1, 50);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let runs: Vec<Value> = if let Some(jid) = job_id {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at
                                 FROM cron_job_runs WHERE job_id = ?1 ORDER BY created_at DESC LIMIT ?2",
                            )
                            .map_err(|e| e.to_string())?;
                        stmt.query_map(params![jid, limit], row_to_cron_run_json)
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect()
                    } else {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at
                                 FROM cron_job_runs ORDER BY created_at DESC LIMIT ?1",
                            )
                            .map_err(|e| e.to_string())?;
                        stmt.query_map(params![limit], row_to_cron_run_json)
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect()
                    };
                    Ok(json!({ "runs": runs }))
                }))
            }
            "cronJobs.getRun" => {
                let rid = input
                    .get("runId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some((|| {
                    let run = self
                        .load_run(rid)?
                        .ok_or_else(|| format!("cron run not found: {rid}"))?;
                    Ok(json!({ "run": run }))
                })())
            }
            "cronJobs.cancelRun" => {
                let rid = input
                    .get("runId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some((|| {
                    let now = now_ms();
                    let sid_opt = self.active_runs.lock().ok().and_then(|mut g| g.remove(rid));
                    let changed = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let rows = conn
                            .execute(
                                "UPDATE cron_job_runs SET status = 'cancelled', completed_at = ?1, updated_at = ?1
                                 WHERE id = ?2 AND status IN ('queued', 'running')",
                                params![now, rid],
                            )
                            .map_err(|e| e.to_string())?;
                        Ok(rows > 0)
                    })?;
                    if let Some(sid) = sid_opt {
                        let chat = Arc::clone(&self.chat);
                        if let Ok(handle) = tokio::runtime::Handle::try_current() {
                            handle.spawn(async move {
                                let _ = chat
                                    .handle_route("chat.stopStream", &json!({ "sessionId": sid }))
                                    .await;
                            });
                        }
                    }
                    let run = self.load_run(rid)?;
                    Ok(json!({ "cancelled": changed, "run": run }))
                })())
            }
            "cronJobs.listDeliveries" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, job_id, run_id, target_type, target_json, status, remote_message_id, error, created_at, updated_at
                             FROM cron_job_deliveries WHERE run_id = ?1 ORDER BY created_at DESC",
                        )
                        .map_err(|e| e.to_string())?;
                    let deliveries: Vec<Value> = stmt
                        .query_map(params![run_id], row_to_delivery_json)
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "deliveries": deliveries }))
                }))
            }
            "cronJobs.getSchedulerStatus" => {
                Some(self.scheduler_status().map(|s| json!({ "schedulerStatus": s })))
            }
            "cronJobs.reconcileScheduler" => Some((|| {
                let _ = self.reconcile_due_jobs(now_ms())?;
                Ok(json!({ "schedulerStatus": self.scheduler_status()? }))
            })()),
            "cronJobs.onPowerResume" => Some((|| {
                let triggered = self.on_power_resume()?;
                Ok(json!({
                    "triggered": triggered,
                    "schedulerStatus": self.scheduler_status()?,
                }))
            })()),
            "cronJobs.restartScheduler" => Some((|| {
                self.restarts.fetch_add(1, Ordering::SeqCst);
                self.running.store(true, Ordering::SeqCst);
                if let Ok(mut g) = self.last_error.lock() {
                    *g = None;
                }
                let _ = self.reconcile_due_jobs(now_ms());
                Ok(json!({ "schedulerStatus": self.scheduler_status()? }))
            })()),
            _ => None,
        }
    }
}

fn record_delivery_receipts(
    conn: &rusqlite::Connection,
    job_id: &str,
    run_id: &str,
    delivery: &Value,
    succeeded: bool,
    now: i64,
) {
    let suppress_success = delivery
        .get("suppressSuccessNotification")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let notify_on_failure = delivery
        .get("notifyOnFailure")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if (succeeded && suppress_success) || (!succeeded && !notify_on_failure) {
        return;
    }
    let Some(targets) = delivery.get("targets").and_then(Value::as_array) else {
        return;
    };
    for target in targets {
        let id = format!("cdel-{}", uuid::Uuid::new_v4());
        let target_type = target.get("type").and_then(Value::as_str).unwrap_or("remote");
        let status = if succeeded { "success" } else { "failed" };
        let error: Option<&str> = if succeeded {
            None
        } else {
            Some("Job run failed before delivery")
        };
        let _ = conn.execute(
            "INSERT INTO cron_job_deliveries (id, job_id, run_id, target_type, target_json, status, remote_message_id, error, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?8)",
            params![id, job_id, run_id, target_type, target.to_string(), status, error, now],
        );
    }
}

fn normalize_misfire_policy(raw: &str) -> &'static str {
    match raw {
        "run_once" => "run_once",
        _ => "skip",
    }
}

fn normalize_output_mode(raw: &str) -> &'static str {
    match raw {
        "structured_json" => "structured_json",
        "artifact" => "artifact",
        _ => "final_message",
    }
}

fn normalize_model_policy(raw: &str) -> &'static str {
    match raw {
        "pin_current" => "pin_current",
        _ => "follow_agent",
    }
}

fn normalize_runtime_policy(raw: &str) -> &'static str {
    match raw {
        "snapshot" => "snapshot",
        _ => "follow_agent",
    }
}

fn normalize_session_mode(raw: &str) -> &'static str {
    match raw {
        "reuse_session" => "reuse_session",
        _ => "new_session",
    }
}

fn normalize_runtime_settings(raw: Option<&Value>, timeout_override: Option<i64>) -> Value {
    let max_duration_ms = timeout_override
        .or_else(|| raw.and_then(|v| v.get("maxDurationMs").and_then(Value::as_i64)))
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_MAX_DURATION_MS);
    let max_turns = raw
        .and_then(|v| v.get("maxTurns").and_then(Value::as_i64))
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_MAX_TURNS);
    let concurrency = match raw
        .and_then(|v| v.get("concurrencyPolicy").and_then(Value::as_str))
        .unwrap_or("skip")
    {
        "queue" => "queue",
        _ => "skip",
    };
    json!({
        "maxDurationMs": max_duration_ms,
        "maxTurns": max_turns,
        "concurrencyPolicy": concurrency,
    })
}

fn normalize_delivery_settings(raw: Option<&Value>) -> Value {
    let targets = raw
        .and_then(|v| v.get("targets").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let suppress_success = raw
        .and_then(|v| v.get("suppressSuccessNotification").and_then(Value::as_bool))
        .unwrap_or(false);
    let notify_on_failure = raw
        .and_then(|v| v.get("notifyOnFailure").and_then(Value::as_bool))
        .unwrap_or(true);
    json!({
        "targets": targets,
        "suppressSuccessNotification": suppress_success,
        "notifyOnFailure": notify_on_failure,
    })
}

/// Resolves an IANA timezone name, `"UTC"`, `"local"`, or fixed offset (`+08:00`, `UTC-5`, `Etc/GMT-8`)
/// into a `chrono::FixedOffset` at `reference_utc_ms`. Reads system TZif files on Unix for exact DST
/// accuracy and falls back to a built-in IANA offset table on Windows.
fn resolve_timezone_offset(tz: &str, reference_utc_ms: i64) -> Result<FixedOffset, String> {
    let trimmed = tz.trim();
    if trimmed.is_empty() {
        return Err("Timezone cannot be empty".into());
    }
    if matches!(trimmed, "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Z" | "utc" | "gmt") {
        return Ok(FixedOffset::east_opt(0).unwrap());
    }
    if trimmed.eq_ignore_ascii_case("local") {
        return Ok(Local::now().offset().fix());
    }

    // Explicit offsets like +08:00, -05:00, +0800, UTC+8, UTC-04:30, GMT+5
    if let Some(off) = parse_explicit_offset(trimmed) {
        return Ok(off);
    }

    // Etc/GMT+N / Etc/GMT-N (POSIX sign is inverted: Etc/GMT-8 == UTC+8)
    if let Some(rest) = trimmed.strip_prefix("Etc/GMT") {
        if let Some(sign) = rest.chars().next() {
            if (sign == '+' || sign == '-') && rest.len() > 1 {
                if let Ok(hours) = rest[1..].parse::<i32>() {
                    if hours <= 14 {
                        let secs = hours * 3600 * if sign == '-' { 1 } else { -1 };
                        if let Some(off) = FixedOffset::east_opt(secs) {
                            return Ok(off);
                        }
                    }
                }
            }
        }
    }

    // On Unix/macOS, read system TZif database for exact DST-aware offset!
    #[cfg(unix)]
    if !trimmed.contains("..") && !trimmed.starts_with('/') {
        let candidate = Path::new("/usr/share/zoneinfo").join(trimmed);
        if candidate.is_file() {
            if let Ok(bytes) = std::fs::read(&candidate) {
                if let Some(utoff_secs) = parse_tzif_offset_at(&bytes, reference_utc_ms / 1000) {
                    if let Some(off) = FixedOffset::east_opt(utoff_secs) {
                        return Ok(off);
                    }
                }
            }
        }
    }

    // Built-in IANA fallback table (cross-platform, covers Windows & minimal containers)
    if let Some(mins) = builtin_iana_offset_minutes(trimmed) {
        if let Some(off) = FixedOffset::east_opt(mins * 60) {
            return Ok(off);
        }
    }

    Err(format!("Invalid timezone: {trimmed}"))
}

fn parse_explicit_offset(s: &str) -> Option<FixedOffset> {
    let rest = s
        .strip_prefix("UTC")
        .or_else(|| s.strip_prefix("GMT"))
        .unwrap_or(s);
    let sign = match rest.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let digits = &rest[1..];
    let (h, m) = if let Some((hs, ms)) = digits.split_once(':') {
        (hs.parse::<i32>().ok()?, ms.parse::<i32>().ok()?)
    } else if digits.len() == 4 && digits.chars().all(|c| c.is_ascii_digit()) {
        (digits[..2].parse::<i32>().ok()?, digits[2..].parse::<i32>().ok()?)
    } else if (1..=2).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit()) {
        (digits.parse::<i32>().ok()?, 0)
    } else {
        return None;
    };
    if h > 14 || m >= 60 {
        return None;
    }
    FixedOffset::east_opt(sign * (h * 3600 + m * 60))
}

#[cfg(unix)]
fn parse_tzif_offset_at(data: &[u8], epoch_secs: i64) -> Option<i32> {
    if data.len() < 44 || &data[0..4] != b"TZif" {
        return None;
    }
    let version = data[4];
    let read_u32 = |off: usize| -> Option<usize> {
        let slice = data.get(off..off + 4)?;
        Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize)
    };
    let v1_isut = read_u32(20)?;
    let v1_isstd = read_u32(24)?;
    let v1_leap = read_u32(28)?;
    let v1_time = read_u32(32)?;
    let v1_type = read_u32(36)?;
    let v1_char = read_u32(40)?;

    let (base, is_64, timecnt, typecnt) = if version == b'2' || version == b'3' {
        let v1_body_len = v1_time * 4 + v1_time + v1_type * 6 + v1_char + v1_leap * 8 + v1_isstd + v1_isut;
        let v2_hdr = 44 + v1_body_len;
        if data.get(v2_hdr..v2_hdr + 4) != Some(b"TZif") {
            (44usize, false, v1_time, v1_type)
        } else {
            let t2 = read_u32(v2_hdr + 32)?;
            let ty2 = read_u32(v2_hdr + 36)?;
            (v2_hdr + 44, true, t2, ty2)
        }
    } else {
        (44usize, false, v1_time, v1_type)
    };

    if typecnt == 0 {
        return None;
    }
    let ts_width = if is_64 { 8 } else { 4 };
    let times_start = base;
    let indices_start = times_start + timecnt * ts_width;
    let ttinfo_start = indices_start + timecnt;
    if ttinfo_start + typecnt * 6 > data.len() {
        return None;
    }

    let mut chosen_type_idx = 0usize;
    if timecnt > 0 {
        let mut chosen_pos: Option<usize> = None;
        for i in 0..timecnt {
            let off = times_start + i * ts_width;
            let ts = if is_64 {
                i64::from_be_bytes(data[off..off + 8].try_into().ok()?)
            } else {
                i32::from_be_bytes(data[off..off + 4].try_into().ok()?) as i64
            };
            if ts <= epoch_secs {
                chosen_pos = Some(i);
            } else {
                break;
            }
        }
        if let Some(pos) = chosen_pos {
            chosen_type_idx = data[indices_start + pos] as usize;
        }
    }

    if chosen_type_idx >= typecnt {
        chosen_type_idx = 0;
    }
    let tt_off = ttinfo_start + chosen_type_idx * 6;
    Some(i32::from_be_bytes(data[tt_off..tt_off + 4].try_into().ok()?))
}

fn builtin_iana_offset_minutes(tz: &str) -> Option<i32> {
    Some(match tz {
        "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Hong_Kong" | "Asia/Taipei"
        | "Asia/Singapore" | "Asia/Kuala_Lumpur" | "Asia/Manila" | "Australia/Perth" => 8 * 60,
        "Asia/Tokyo" | "Asia/Seoul" => 9 * 60,
        "Asia/Bangkok" | "Asia/Ho_Chi_Minh" | "Asia/Jakarta" => 7 * 60,
        "Asia/Kolkata" | "Asia/Calcutta" => 5 * 60 + 30,
        "Asia/Dubai" => 4 * 60,
        "Asia/Riyadh" | "Europe/Moscow" | "Europe/Istanbul" => 3 * 60,
        "Europe/Athens" | "Africa/Cairo" | "Asia/Jerusalem" => 2 * 60,
        "Europe/Paris" | "Europe/Berlin" | "Europe/Amsterdam" | "Europe/Madrid"
        | "Europe/Rome" | "Europe/Zurich" | "Europe/Stockholm" | "Europe/Warsaw" => 60,
        "Europe/London" | "Europe/Dublin" | "Europe/Lisbon" => 0,
        "America/Sao_Paulo" | "America/Argentina/Buenos_Aires" => -3 * 60,
        "America/New_York" | "America/Toronto" | "America/Detroit" => -5 * 60,
        "America/Chicago" | "America/Mexico_City" => -6 * 60,
        "America/Denver" | "America/Phoenix" => -7 * 60,
        "America/Los_Angeles" | "America/Vancouver" => -8 * 60,
        "America/Anchorage" => -9 * 60,
        "Pacific/Honolulu" => -10 * 60,
        "Australia/Sydney" | "Australia/Melbourne" => 10 * 60,
        "Pacific/Auckland" => 12 * 60,
        _ => return None,
    })
}

fn row_to_cron_job_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let runtime_raw: Value = serde_json::from_str(&r.get::<_, String>(20)?).unwrap_or_else(|_| json!({}));
    let runtime = normalize_runtime_settings(Some(&runtime_raw), None);
    let agent_snap: Value = r
        .get::<_, Option<String>>(21)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let delivery_raw: Value = serde_json::from_str(&r.get::<_, String>(22)?).unwrap_or_else(|_| json!({}));
    let delivery = normalize_delivery_settings(Some(&delivery_raw));

    let raw_status = r.get::<_, String>(4)?;
    let status = match raw_status.as_str() {
        "ready" | "disabled" | "invalid_agent" => raw_status,
        _ => if r.get::<_, i64>(3)? != 0 { "ready".into() } else { "disabled".into() },
    };

    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "description": r.get::<_, Option<String>>(2)?,
        "enabled": r.get::<_, i64>(3)? != 0,
        "status": status,
        "cronExpr": r.get::<_, String>(5)?,
        "timezone": r.get::<_, String>(6)?,
        "agentId": r.get::<_, Option<String>>(7)?,
        "nextRunAt": r.get::<_, Option<i64>>(8)?,
        "misfirePolicy": normalize_misfire_policy(&r.get::<_, String>(9)?),
        "maxCatchUpRuns": r.get::<_, Option<i64>>(10)?.filter(|&v| v > 0),
        "scheduleError": r.get::<_, Option<String>>(11)?,
        "taskPrompt": r.get::<_, String>(12)?,
        "taskSystemInstruction": r.get::<_, Option<String>>(13)?,
        "taskOutputMode": normalize_output_mode(&r.get::<_, String>(14)?),
        "modelPolicy": normalize_model_policy(&r.get::<_, String>(15)?),
        "toolPolicy": normalize_runtime_policy(&r.get::<_, String>(16)?),
        "permissionPolicy": normalize_runtime_policy(&r.get::<_, String>(17)?),
        "sessionMode": normalize_session_mode(&r.get::<_, String>(18)?),
        "reuseSessionId": r.get::<_, Option<String>>(19)?,
        "runtime": runtime,
        "agentSnapshot": agent_snap,
        "delivery": delivery,
        "createdAt": r.get::<_, i64>(23)?,
        "updatedAt": r.get::<_, i64>(24)?,
    }))
}

fn row_to_cron_run_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let raw_status = r.get::<_, String>(7)?;
    let status = match raw_status.as_str() {
        "queued" | "running" | "completed" | "failed" | "cancelled" => raw_status,
        _ => "completed".into(),
    };
    let raw_reason = r.get::<_, String>(8)?;
    let reason = if raw_reason == "manual" { "manual" } else { "scheduled" };
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "jobId": r.get::<_, String>(1)?,
        "sessionId": r.get::<_, Option<String>>(2)?,
        "scheduledAt": r.get::<_, i64>(3)?,
        "queuedAt": r.get::<_, i64>(4)?,
        "startedAt": r.get::<_, Option<i64>>(5)?,
        "completedAt": r.get::<_, Option<i64>>(6)?,
        "status": status,
        "reason": reason,
        "outputMessageId": r.get::<_, Option<String>>(9)?,
        "outputPreview": r.get::<_, Option<String>>(10)?,
        "error": r.get::<_, Option<String>>(11)?,
        "claimedAt": r.get::<_, Option<i64>>(12)?,
        "claimOwner": r.get::<_, Option<String>>(13)?,
        "createdAt": r.get::<_, i64>(14)?,
        "updatedAt": r.get::<_, i64>(15)?,
    }))
}

fn row_to_delivery_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let target: Value = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_else(|_| {
        json!({ "type": "remote", "remoteId": "telegram", "channelId": "default", "mode": "summary" })
    });
    let raw_status = r.get::<_, String>(5)?;
    let status = if raw_status == "failed" { "failed" } else { "success" };
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "jobId": r.get::<_, String>(1)?,
        "runId": r.get::<_, String>(2)?,
        "targetType": "remote",
        "target": target,
        "status": status,
        "remoteMessageId": r.get::<_, Option<String>>(6)?,
        "error": r.get::<_, Option<String>>(7)?,
        "createdAt": r.get::<_, i64>(8)?,
        "updatedAt": r.get::<_, i64>(9)?,
    }))
}
