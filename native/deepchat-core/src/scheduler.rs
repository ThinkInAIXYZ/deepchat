use crate::chat::{ChatService, TaskInput};
use crate::config::resolved_agent_config;
use crate::remote::RemoteControlService;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{now_ms, with_main_db};
use crate::sessions::{DeliveryAnswer, SessionService, model_pair};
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
use tokio_util::sync::CancellationToken;

const DEFAULT_DUE_GRACE_MS: i64 = 60_000;
const TICK_INTERVAL_SECS: u64 = 15;
const DEFAULT_MAX_DURATION_MS: i64 = 60 * 60 * 1000;
const DEFAULT_MAX_TURNS: i64 = 20;

enum JobSession<'a> {
    Reuse(Value),
    Create((&'a str, &'a str)),
}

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
    remote: OnceLock<std::sync::Weak<RemoteControlService>>,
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
            remote: OnceLock::new(),
            running: Arc::new(AtomicBool::new(true)),
            loop_started: Arc::new(AtomicBool::new(false)),
            last_heartbeat_at: Arc::new(AtomicU64::new(now_ms() as u64)),
            last_error: Mutex::new(None),
            restarts: Arc::new(AtomicU64::new(0)),
            active_runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(crate) fn set_remote(&self, remote: &Arc<RemoteControlService>) {
        let _ = self.remote.set(Arc::downgrade(remote));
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
        // Do not replay ambiguous requests left by an interrupted process.
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
            "UPDATE cron_job_deliveries SET status='failed',error='Delivery interrupted before confirmation',updated_at=?1 WHERE status='sending'",
            params![now_ms()]
        ).map_err(|e|e.to_string())
        });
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
    pub fn preview_schedule(
        cron_expr: &str,
        count: usize,
        from_ms: i64,
    ) -> Result<Vec<i64>, String> {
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
    /// Counts recorded runs, including failures that occurred before session creation.
    pub fn reconcile_due_jobs(&self, now: i64) -> Result<usize, String> {
        self.last_heartbeat_at.store(now as u64, Ordering::SeqCst);
        let due_jobs: Vec<(String, String, String, String, i64)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, cron_expr, timezone, misfire_policy, next_run_at
                         FROM cron_jobs WHERE enabled=1 AND status='ready' AND next_run_at <= ?1",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![now], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
                Ok(rows)
            })?;

        let mut triggered = 0usize;
        for (job_id, expr, timezone, misfire_policy, scheduled_at) in due_jobs {
            let should_fire = if misfire_policy == "run_once" {
                true
            } else {
                now - scheduled_at <= DEFAULT_DUE_GRACE_MS
            };
            let next_run = Self::compute_next_run_at_in_tz(&expr, &timezone, now).ok();
            let claimed = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let changed = conn
                    .execute(
                        "UPDATE cron_jobs SET next_run_at = ?1, updated_at = ?2 WHERE id = ?3 AND next_run_at = ?4 AND enabled=1 AND status='ready'",
                        params![next_run, now, job_id, scheduled_at],
                    )
                    .map_err(|e| e.to_string())?;
                if changed == 0 {
                    return Ok(false);
                }
                let already_ran: bool = conn
                    .query_row(
                        "SELECT 1 FROM cron_job_runs WHERE job_id = ?1 AND scheduled_at = ?2 LIMIT 1",
                        params![job_id, scheduled_at],
                        |_| Ok(true),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .unwrap_or(false);
                Ok(!already_ran)
            })?;
            if should_fire && claimed {
                self.record_and_trigger_run(&job_id, scheduled_at, "scheduled")?;
                triggered += 1;
            }
        }
        triggered += self.reconcile_due_triggers(now)?;
        Ok(triggered)
    }

    pub fn reconcile_due_triggers(&self, now: i64) -> Result<usize, String> {
        let due_ids: Vec<(String, String, String, String)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                ensure_scheduled_triggers_table(conn)?;
                let mut stmt = conn
                    .prepare(
                        "SELECT id, kind, session_id, prompt
                         FROM scheduled_triggers
                         WHERE status = 'pending' AND trigger_at <= ?1
                         ORDER BY trigger_at ASC",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(params![now], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(rows)
            })?;

        let mut dispatched = 0usize;
        let mut woken = std::collections::HashSet::new();
        for (trigger_id, kind, session_id, prompt) in due_ids {
            if kind == "wakeup" && !woken.insert(session_id.clone()) {
                continue;
            }
            if self.claim_and_dispatch_trigger(&trigger_id, &kind, &session_id, &prompt, now)? {
                dispatched += 1;
            }
        }
        Ok(dispatched)
    }

    fn claim_and_dispatch_trigger(
        &self,
        trigger_id: &str,
        kind: &str,
        session_id: &str,
        prompt: &str,
        now: i64,
    ) -> Result<bool, String> {
        if kind == "wakeup" && self.sessions.has_active_run(session_id) {
            return Ok(false);
        }
        let claimed = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_scheduled_triggers_table(conn)?;
            let changed = conn
                .execute(
                    "UPDATE scheduled_triggers
                     SET status = 'dispatched', dispatched_at = ?1, updated_at = ?1
                     WHERE id = ?2 AND kind = ?3 AND session_id = ?4 AND status = 'pending'",
                    params![now, trigger_id, kind, session_id],
                )
                .map_err(|e| e.to_string())?;
            Ok(changed == 1)
        })?;
        if !claimed {
            return Ok(false);
        }

        let mut run_id: Option<String> = None;
        let mut final_status = "completed";
        let mut err_msg: Option<String> = None;

        if kind == "wakeup" {
            let text = if prompt.trim().is_empty() {
                format!("[Scheduled wakeup {trigger_id}]")
            } else {
                prompt.trim().to_string()
            };
            let source = TaskInput::Wakeup {
                id: trigger_id.into(),
            };
            let delivery = match self.sessions.get_session(session_id) {
                Ok(Some(s))
                    if !s["providerId"].as_str().unwrap_or("").is_empty()
                        && !s["modelId"].as_str().unwrap_or("").is_empty()
                        && tokio::runtime::Handle::try_current().is_ok() =>
                {
                    self.chat.send_task(session_id, &text, source, None)
                }
                Ok(Some(_)) => self
                    .sessions
                    .append_message(
                        session_id,
                        "user",
                        &json!({ "text": text }).to_string(),
                        "sent",
                        &source.metadata(),
                    )
                    .map(Some),
                Ok(None) => Err("Wakeup session no longer exists".into()),
                Err(e) => Err(e),
            };
            match delivery {
                Ok(Some(sent)) => run_id = sent["requestId"].as_str().map(String::from),
                Ok(None) => {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE scheduled_triggers SET status = 'pending', dispatched_at = NULL
                             WHERE id = ?1 AND session_id = ?2 AND status = 'dispatched'",
                            params![trigger_id, session_id],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    return Ok(false);
                }
                Err(e) => {
                    final_status = "failed";
                    err_msg = Some(e);
                }
            }
        }

        let done_at = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "UPDATE scheduled_triggers
                 SET status = ?1, completed_at = ?2, run_id = ?3, error = ?4, updated_at = ?2
                 WHERE id = ?5 AND session_id = ?6 AND status = 'dispatched'",
                params![
                    final_status,
                    done_at,
                    run_id,
                    err_msg,
                    trigger_id,
                    session_id
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;

        if let Some(ctx) = self.ctx.get() {
            let ev_name = if kind == "wakeup" {
                "scheduler.wakeup.triggered"
            } else {
                "scheduler.wait.completed"
            };
            ctx.emit(
                ev_name,
                json!({
                    "id": trigger_id,
                    "kind": kind,
                    "sessionId": session_id,
                    "status": final_status,
                    "runId": run_id,
                    "completedAt": done_at,
                }),
            );
        }
        Ok(final_status == "completed")
    }

    // === T06: Built-in `schedule`, `wait`, `wakeup` tools ===
    pub async fn execute_schedule_tool(
        &self,
        session_id: &str,
        project_dir: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("create");
        let job_id_opt = args
            .get("jobId")
            .or_else(|| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match action {
            "list" => {
                let res = self
                    .handle_route("cronJobs.list", &json!({}))
                    .await
                    .ok_or_else(|| "cronJobs.list unavailable".to_string())??;
                Ok(res)
            }
            "get" => {
                let id = job_id_opt.ok_or_else(|| "schedule get requires jobId".to_string())?;
                self.handle_route("cronJobs.get", &json!({ "id": id }))
                    .await
                    .ok_or_else(|| "cronJobs.get unavailable".to_string())?
            }
            "preview" => {
                let expr = args
                    .get("cronExpr")
                    .or_else(|| args.get("schedule"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "schedule preview requires cronExpr".to_string())?;
                let tz = args
                    .get("timezone")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("UTC");
                let count = args.get("count").and_then(Value::as_u64).unwrap_or(5) as usize;
                let runs = Self::preview_schedule_in_tz(expr, tz, count, now_ms())?;
                Ok(json!({
                    "ok": true,
                    "cronExpr": expr,
                    "timezone": tz,
                    "workspace": project_dir,
                    "runs": runs,
                }))
            }
            "cancel" => {
                let id = job_id_opt.ok_or_else(|| "schedule cancel requires jobId".to_string())?;
                let res = self
                    .handle_route("cronJobs.toggle", &json!({ "id": id, "enabled": false }))
                    .await
                    .ok_or_else(|| "cronJobs.toggle unavailable".to_string())??;
                Ok(json!({
                    "ok": true,
                    "jobId": id,
                    "cancelled": true,
                    "job": res["job"],
                }))
            }
            "delete" => {
                let id = job_id_opt.ok_or_else(|| "schedule delete requires jobId".to_string())?;
                let _ = self
                    .handle_route("cronJobs.delete", &json!({ "id": id }))
                    .await
                    .ok_or_else(|| "cronJobs.delete unavailable".to_string())??;
                Ok(json!({
                    "ok": true,
                    "jobId": id,
                    "deleted": true,
                }))
            }
            "toggle" => {
                let id = job_id_opt.ok_or_else(|| "schedule toggle requires jobId".to_string())?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "schedule toggle requires boolean enabled".to_string())?;
                self.handle_route("cronJobs.toggle", &json!({ "id": id, "enabled": enabled }))
                    .await
                    .ok_or_else(|| "cronJobs.toggle unavailable".to_string())?
            }
            "run_now" => {
                let id = job_id_opt.ok_or_else(|| "schedule run_now requires jobId".to_string())?;
                self.handle_route("cronJobs.runNow", &json!({ "id": id }))
                    .await
                    .ok_or_else(|| "cronJobs.runNow unavailable".to_string())?
            }
            "create" => {
                let expr = args
                    .get("cronExpr")
                    .or_else(|| args.get("schedule"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "schedule create requires cronExpr".to_string())?;
                let tz = args
                    .get("timezone")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("UTC");
                let prompt = args
                    .get("prompt")
                    .or_else(|| args.get("taskPrompt"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "schedule create requires non-empty prompt".to_string())?;
                // Validate cron expression & timezone strictly up front
                let upcoming = Self::preview_schedule_in_tz(expr, tz, 3, now_ms())?;
                let dedup_key = args
                    .get("dedupKey")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                // Duplicate-dispatch / duplicate-creation protection by dedupKey
                if let Some(dk) = dedup_key {
                    let existing = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id, agent_snapshot_json FROM cron_jobs WHERE enabled = 1",
                            )
                            .map_err(|e| e.to_string())?;
                        let rows = stmt
                            .query_map([], |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                            })
                            .map_err(|e| e.to_string())?;
                        for (jid, snap) in rows.flatten() {
                            if let Some(s) = snap
                                && let Ok(v) = serde_json::from_str::<Value>(&s)
                                && v.get("dedupKey").and_then(Value::as_str) == Some(dk)
                                && v.get("sessionId").and_then(Value::as_str) == Some(session_id)
                            {
                                return Ok(Some(jid));
                            }
                        }
                        Ok(None)
                    })?;
                    if let Some(existing_id) = existing
                        && let Some(job) = self.load_job(&existing_id)?
                    {
                        return Ok(json!({
                            "ok": true,
                            "jobId": existing_id,
                            "deduplicated": true,
                            "timezone": tz,
                            "cronExpr": expr,
                            "workspace": project_dir,
                            "nextRunAt": job["nextRunAt"],
                            "upcomingRuns": upcoming,
                            "job": job,
                        }));
                    }
                }

                let name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Scheduled Task");
                let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let session_mode = args
                    .get("sessionMode")
                    .and_then(Value::as_str)
                    .unwrap_or("new_session");
                let misfire_policy = args
                    .get("misfirePolicy")
                    .and_then(Value::as_str)
                    .unwrap_or("skip");
                let workspace = args
                    .get("workspace")
                    .or_else(|| args.get("projectDir"))
                    .and_then(Value::as_str)
                    .or(project_dir);
                let owner = self
                    .sessions
                    .get_session(session_id)?
                    .ok_or("Schedule owner is missing")?;
                let mut snap = json!({
                    "sessionId": session_id,
                    "workspace": workspace,
                });
                if let Some(dk) = dedup_key {
                    snap["dedupKey"] = json!(dk);
                }

                let mut upsert_payload = json!({
                    "name": name,
                    "agentId": owner["agentId"],
                    "enabled": enabled,
                    "cronExpr": expr,
                    "timezone": tz,
                    "taskPrompt": prompt,
                    "sessionMode": session_mode,
                    "misfirePolicy": misfire_policy,
                    "agentSnapshot": snap,
                });
                if let Some(id) = job_id_opt {
                    upsert_payload["id"] = json!(id);
                }
                if session_mode == "reuse_session" && !session_id.is_empty() {
                    upsert_payload["reuseSessionId"] = json!(session_id);
                }
                let res = self
                    .handle_route("cronJobs.upsert", &upsert_payload)
                    .await
                    .ok_or_else(|| "cronJobs.upsert unavailable".to_string())??;
                let job = res["job"].clone();
                Ok(json!({
                    "ok": true,
                    "jobId": job["id"],
                    "deduplicated": false,
                    "timezone": tz,
                    "cronExpr": expr,
                    "workspace": workspace,
                    "nextRunAt": job["nextRunAt"],
                    "upcomingRuns": upcoming,
                    "job": job,
                }))
            }
            other => Err(format!("Unsupported schedule action: {other}")),
        }
    }

    pub async fn execute_wait_tool(
        &self,
        session_id: &str,
        project_dir: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("create");
        let wait_id_opt = args
            .get("waitId")
            .or_else(|| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match action {
            "list" => self.list_scheduled_triggers("wait", session_id),
            "get" => {
                let id = wait_id_opt.ok_or_else(|| "wait get requires waitId".to_string())?;
                self.get_scheduled_trigger("wait", id, session_id)
            }
            "cancel" => {
                let id = wait_id_opt.ok_or_else(|| "wait cancel requires waitId".to_string())?;
                self.cancel_scheduled_trigger("wait", id, session_id)
            }
            "create" => {
                let now = now_ms();
                let tz = args
                    .get("timezone")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("UTC");
                let _ = resolve_timezone_offset(tz, now)?;
                let trigger_at = resolve_trigger_timestamp_ms(args, now)?;
                let reason = args
                    .get("reason")
                    .or_else(|| args.get("prompt"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let dedup_key = args
                    .get("dedupKey")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let workspace = args
                    .get("workspace")
                    .or_else(|| args.get("projectDir"))
                    .and_then(Value::as_str)
                    .or(project_dir);

                let (record, deduplicated) = self.create_scheduled_trigger(
                    "wait", session_id, workspace, tz, trigger_at, reason, dedup_key, now,
                )?;
                let id = record["id"].as_str().unwrap_or("").to_string();

                let should_block = args.get("block").and_then(Value::as_bool).unwrap_or(false);
                if should_block && !deduplicated {
                    let remaining = (trigger_at - now_ms()).max(0) as u64;
                    if remaining <= 30_000 {
                        if remaining > 0 {
                            tokio::time::sleep(Duration::from_millis(remaining)).await;
                        }
                        let _ = self.claim_and_dispatch_trigger(
                            &id,
                            "wait",
                            session_id,
                            reason,
                            now_ms(),
                        )?;
                        let updated = self.get_scheduled_trigger("wait", &id, session_id)?;
                        return Ok(json!({
                            "ok": true,
                            "waitId": id,
                            "deduplicated": false,
                            "waitedInline": true,
                            "wait": updated["trigger"],
                        }));
                    }
                }

                Ok(json!({
                    "ok": true,
                    "waitId": id,
                    "deduplicated": deduplicated,
                    "timezone": tz,
                    "triggerAt": trigger_at,
                    "workspace": workspace,
                    "wait": record,
                }))
            }
            other => Err(format!("Unsupported wait action: {other}")),
        }
    }

    pub async fn execute_wakeup_tool(
        &self,
        session_id: &str,
        project_dir: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("create");
        let wakeup_id_opt = args
            .get("wakeupId")
            .or_else(|| args.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match action {
            "list" => self.list_scheduled_triggers("wakeup", session_id),
            "get" => {
                let id = wakeup_id_opt.ok_or_else(|| "wakeup get requires wakeupId".to_string())?;
                self.get_scheduled_trigger("wakeup", id, session_id)
            }
            "cancel" => {
                let id =
                    wakeup_id_opt.ok_or_else(|| "wakeup cancel requires wakeupId".to_string())?;
                self.cancel_scheduled_trigger("wakeup", id, session_id)
            }
            "trigger" => {
                let id =
                    wakeup_id_opt.ok_or_else(|| "wakeup trigger requires wakeupId".to_string())?;
                let existing = self.get_scheduled_trigger("wakeup", id, session_id)?;
                let trig = &existing["trigger"];
                let prompt = trig["prompt"].as_str().unwrap_or("");
                let fired =
                    self.claim_and_dispatch_trigger(id, "wakeup", session_id, prompt, now_ms())?;
                let updated = self.get_scheduled_trigger("wakeup", id, session_id)?;
                Ok(json!({
                    "ok": true,
                    "wakeupId": id,
                    "dispatched": fired,
                    "wakeup": updated["trigger"],
                }))
            }
            "create" => {
                let now = now_ms();
                let tz = args
                    .get("timezone")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("UTC");
                let _ = resolve_timezone_offset(tz, now)?;
                let trigger_at = resolve_trigger_timestamp_ms(args, now)?;
                let prompt = args
                    .get("prompt")
                    .or_else(|| args.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "wakeup create requires non-empty prompt".to_string())?;
                let dedup_key = args
                    .get("dedupKey")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let workspace = args
                    .get("workspace")
                    .or_else(|| args.get("projectDir"))
                    .and_then(Value::as_str)
                    .or(project_dir);

                let (record, deduplicated) = self.create_scheduled_trigger(
                    "wakeup", session_id, workspace, tz, trigger_at, prompt, dedup_key, now,
                )?;
                Ok(json!({
                    "ok": true,
                    "wakeupId": record["id"],
                    "deduplicated": deduplicated,
                    "timezone": tz,
                    "triggerAt": trigger_at,
                    "workspace": workspace,
                    "wakeup": record,
                }))
            }
            other => Err(format!("Unsupported wakeup action: {other}")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_scheduled_trigger(
        &self,
        kind: &str,
        session_id: &str,
        workspace: Option<&str>,
        timezone: &str,
        trigger_at: i64,
        prompt: &str,
        dedup_key: Option<&str>,
        now: i64,
    ) -> Result<(Value, bool), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_scheduled_triggers_table(conn)?;
            if let Some(dk) = dedup_key {
                let existing: Option<Value> = conn
                    .query_row(
                        "SELECT id, kind, session_id, workspace, timezone, trigger_at, prompt, status,
                                dedup_key, dispatched_at, completed_at, run_id, error, created_at, updated_at
                         FROM scheduled_triggers
                         WHERE kind = ?1 AND session_id = ?2 AND dedup_key = ?3 AND status = 'pending'
                         LIMIT 1",
                        params![kind, session_id, dk],
                        row_to_scheduled_trigger_json,
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if let Some(found) = existing {
                    return Ok((found, true));
                }
            }
            let prefix = if kind == "wakeup" { "wake" } else { "wait" };
            let id = format!("{prefix}-{}", uuid::Uuid::new_v4());
            conn.execute(
                "INSERT INTO scheduled_triggers
                 (id, kind, session_id, workspace, timezone, trigger_at, prompt, status, dedup_key, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9, ?9)",
                params![id, kind, session_id, workspace, timezone, trigger_at, prompt, dedup_key, now],
            )
            .map_err(|e| e.to_string())?;
            let rec = conn
                .query_row(
                    "SELECT id, kind, session_id, workspace, timezone, trigger_at, prompt, status,
                            dedup_key, dispatched_at, completed_at, run_id, error, created_at, updated_at
                     FROM scheduled_triggers WHERE id = ?1",
                    params![id],
                    row_to_scheduled_trigger_json,
                )
                .map_err(|e| e.to_string())?;
            Ok((rec, false))
        })
    }

    fn list_scheduled_triggers(&self, kind: &str, session_id: &str) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_scheduled_triggers_table(conn)?;
            let mut stmt = conn.prepare(
                "SELECT id, kind, session_id, workspace, timezone, trigger_at, prompt, status,
                        dedup_key, dispatched_at, completed_at, run_id, error, created_at, updated_at
                 FROM scheduled_triggers WHERE kind = ?1 AND session_id = ?2 ORDER BY trigger_at ASC LIMIT 100",
            ).map_err(|e| e.to_string())?;
            let items: Vec<Value> = stmt
                .query_map(params![kind, session_id], row_to_scheduled_trigger_json)
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "triggers": items }))
        })
    }

    fn get_scheduled_trigger(
        &self,
        kind: &str,
        id: &str,
        session_id: &str,
    ) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_scheduled_triggers_table(conn)?;
            let item = conn
                .query_row(
                    "SELECT id, kind, session_id, workspace, timezone, trigger_at, prompt, status,
                            dedup_key, dispatched_at, completed_at, run_id, error, created_at, updated_at
                     FROM scheduled_triggers WHERE id = ?1 AND kind = ?2 AND session_id = ?3",
                    params![id, kind, session_id],
                    row_to_scheduled_trigger_json,
                )
                .optional()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("{kind} not found: {id}"))?;
            Ok(json!({ "ok": true, "trigger": item }))
        })
    }

    fn cancel_scheduled_trigger(
        &self,
        kind: &str,
        id: &str,
        session_id: &str,
    ) -> Result<Value, String> {
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            ensure_scheduled_triggers_table(conn)?;
            let changed = conn
                .execute(
                    "UPDATE scheduled_triggers SET status = 'cancelled', updated_at = ?1
                     WHERE id = ?2 AND kind = ?3 AND session_id = ?4 AND status = 'pending'",
                    params![now, id, kind, session_id],
                )
                .map_err(|e| e.to_string())?;
            let item = conn
                .query_row(
                    "SELECT id, kind, session_id, workspace, timezone, trigger_at, prompt, status,
                            dedup_key, dispatched_at, completed_at, run_id, error, created_at, updated_at
                     FROM scheduled_triggers WHERE id = ?1 AND kind = ?2 AND session_id = ?3",
                    params![id, kind, session_id],
                    row_to_scheduled_trigger_json,
                )
                .optional()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("{kind} not found: {id}"))?;
            Ok(json!({
                "ok": true,
                "id": id,
                "cancelled": changed > 0,
                "trigger": item,
            }))
        })
    }

    fn job_snapshot(&self, job: &Value, previous: &Value, source: &Value) -> Result<Value, String> {
        let capture = job["modelPolicy"] == "pin_current"
            || job["toolPolicy"] == "snapshot"
            || job["permissionPolicy"] == "snapshot";
        let stored = &previous["agentSnapshot"];
        // The schedule tool supplies ownership metadata. Only the database supplies saved limits.
        let metadata = if source["sessionId"].is_string() {
            source
        } else {
            stored
        };
        if !capture && metadata["sessionId"].is_null() {
            return Ok(Value::Null);
        }
        let with_metadata = |mut snapshot: Value| {
            for key in ["workspace", "sessionId", "dedupKey"] {
                if let Some(value) = metadata.get(key).and_then(Value::as_str) {
                    snapshot[key] = json!(value);
                }
            }
            snapshot
        };
        let same_agent = previous["agentId"] == job["agentId"];
        let unchanged = same_agent
            && ["modelPolicy", "toolPolicy", "permissionPolicy"]
                .iter()
                .all(|&key| previous[key] == job[key]);
        if unchanged && stored.is_object() {
            return Ok(with_metadata(stored.clone()));
        }

        let agent_id = job["agentId"].as_str().unwrap_or("");
        self.sessions.database(|db| {
            let agent = db
                .query_row(
                    "SELECT name, agent_type FROM agents WHERE id=?1",
                    params![agent_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((name, kind)) = agent else {
                return Ok(Value::Null);
            };
            let mut config = Value::Null;
            if capture && kind == "deepchat" {
                let current = resolved_agent_config(db, agent_id)?;
                let model = [&current["defaultModelPreset"], &current["defaultModel"]]
                    .into_iter()
                    .find(|v| model_pair(v).is_some());
                config = json!({
                    "defaultModelPreset": model,
                    "permissionMode": current["permissionMode"].as_str().unwrap_or("full_access"),
                    "disabledAgentTools": current["disabledAgentTools"],
                    "defaultToolMode": current["defaultToolMode"],
                    "systemPrompt": current["systemPrompt"]
                });
                // Pinning one policy must not refresh another policy's saved values.
                let saved = &stored["config"];
                let keep = |key: &str| {
                    same_agent && previous[key] == job[key] && job[key] != "follow_agent"
                };
                if keep("modelPolicy") {
                    config["defaultModelPreset"] = saved
                        .get("defaultModelPreset")
                        .unwrap_or(&saved["defaultModel"])
                        .clone();
                }
                if keep("permissionPolicy") {
                    config["permissionMode"] = saved["permissionMode"].clone();
                }
                if keep("toolPolicy") {
                    config["defaultToolMode"] = saved["defaultToolMode"].clone();
                    config["disabledAgentTools"] = saved["disabledAgentTools"].clone();
                }
                if same_agent && saved.is_object() {
                    config["systemPrompt"] = saved["systemPrompt"].clone();
                }
            }
            Ok(with_metadata(json!({
                "version": 1, "capturedAt": now_ms(),
                "agent":{"id":agent_id, "name":name,"type":kind}, "config":config
            })))
        })
    }

    fn validate_enabled_job<'a>(&self, job: &'a Value) -> Result<JobSession<'a>, String> {
        if job["taskPrompt"].as_str().unwrap_or("").trim().is_empty() {
            return Err("Cron job task prompt is required".into());
        }
        let agent = job["agentId"]
            .as_str()
            .ok_or("Cron job requires an enabled agent")?;
        let kind = self.sessions.database(|db| {
            db.query_row(
                "SELECT agent_type FROM agents WHERE id=?1 AND enabled=1",
                params![agent],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Cron job requires an enabled agent".to_string())
        })?;
        let snap = &job["agentSnapshot"];
        if !snap.is_null() && (snap["agent"]["id"] != agent || snap["agent"]["type"] != kind) {
            return Err("Scheduled agent snapshot belongs to another agent".into());
        }
        // Snapshots initialize new sessions. An assigned session owns its current settings.
        if job["sessionMode"] == "reuse_session"
            && let Some(id) = job["reuseSessionId"].as_str()
        {
            let session = self.sessions.reusable_session(id, agent)?;
            if kind == "deepchat"
                && job["modelPolicy"] == "pin_current"
                && model_pair(&session).is_none()
            {
                return Err("No model configured for scheduled session".into());
            }
            return Ok(JobSession::Reuse(session));
        }
        let cfg = &snap["config"];
        if kind == "deepchat" {
            if job["permissionPolicy"] == "snapshot" && !cfg["permissionMode"].is_string() {
                return Err("Scheduled permission snapshot is unavailable".into());
            }
            if job["toolPolicy"] == "snapshot" && !cfg["disabledAgentTools"].is_array() {
                return Err("Scheduled tool snapshot is unavailable".into());
            }
            if job["modelPolicy"] == "pin_current" {
                return model_pair(&cfg["defaultModelPreset"])
                    .or_else(|| model_pair(&cfg["defaultModel"]))
                    .map(JobSession::Create)
                    .ok_or_else(|| "Scheduled model snapshot is unavailable".to_string());
            }
        }
        Ok(JobSession::Create(("", "")))
    }

    fn record_and_trigger_run(
        &self,
        job_id: &str,
        scheduled_at: i64,
        reason: &str,
    ) -> Result<Value, String> {
        let job = self.load_job(job_id)?.ok_or("Cron job no longer exists")?;
        if job["enabled"] != true || job["status"] != "ready" || !job["scheduleError"].is_null() {
            return Err("Cron job is not runnable".into());
        }
        let prompt = job["taskPrompt"].as_str().unwrap_or("");
        let run_id = format!("crun-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        let job_name = job["name"].as_str().unwrap_or("Scheduled Task").to_owned();
        let delivery = job["delivery"].clone();
        let remote = self.remote.get().and_then(std::sync::Weak::upgrade);
        let prepared = self
            .validate_enabled_job(&job)
            .and_then(|target| match target {
                JobSession::Reuse(session) => Ok(session),
                JobSession::Create(model) => self.sessions.create_scheduled_session(&job, model),
            })
            .and_then(|session| {
                let sid = session["id"]
                    .as_str()
                    .ok_or("Missing scheduled session")?
                    .to_owned();
                Ok((session, sid))
            });
        let (session, sid) = match prepared {
            Ok(pair) => pair,
            Err(err) if reason == "manual" => return Err(err),
            Err(err) => {
                // The due time was claimed. Keep the failure visible without inventing a session.
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO cron_job_runs (id, job_id, scheduled_at, queued_at, completed_at,
                         status, reason, error, claimed_at, claim_owner, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?4, 'failed', 'scheduled', ?5, ?4, 'rust-core', ?4, ?4)",
                        params![run_id, job_id, scheduled_at, now, err],
                    ).map_err(|e| e.to_string())?;
                    Ok(())
                })?;
                dispatch_deliveries(
                    &self.storage,
                    &self.main_db_handle,
                    remote,
                    job_id,
                    &run_id,
                    &job_name,
                    "",
                    scheduled_at,
                    &delivery,
                    CronNotice::Failed,
                );
                return self
                    .load_run(&run_id)?
                    .ok_or("Failed cron run missing".into());
            }
        };
        let sys_instruction = job["taskSystemInstruction"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let max_duration_ms = job["runtime"]["maxDurationMs"]
            .as_i64()
            .unwrap_or(DEFAULT_MAX_DURATION_MS)
            .clamp(5_000, DEFAULT_MAX_DURATION_MS) as u64;
        let source = TaskInput::Job {
            job: job_id.into(),
            run: run_id.clone(),
            name: job_name.clone(),
            instruction: sys_instruction,
        };
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO cron_job_runs (id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, NULL, 'running', ?6, NULL, NULL, NULL, ?5, 'rust-core', ?5, ?5)",
                params![run_id, job_id, sid, scheduled_at, now, reason],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;

        let max_turns = job["runtime"]["maxTurns"]
            .as_u64()
            .filter(|&limit| limit > 0)
            .unwrap_or(DEFAULT_MAX_TURNS as u64);
        let start = if model_pair(&session).is_none() {
            Err("No model configured for scheduled session".into())
        } else if tokio::runtime::Handle::try_current().is_err() {
            Err("Scheduled runtime is unavailable".into())
        } else {
            self.chat
                .send_task(&sid, prompt, source, Some(max_turns))
                .and_then(|sent| sent.ok_or_else(|| "Scheduled session is busy".to_owned()))
        };
        match start {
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

                tokio::spawn(async move {
                    let deadline =
                        std::time::Instant::now() + Duration::from_millis(max_duration_ms);
                    let mut final_status = "failed";
                    let mut output_preview: Option<String> = None;
                    let mut output = String::new();
                    let mut terminal_id = None;
                    let mut error_msg: Option<String> = Some("Cron run timed out".into());
                    let mut announced = HashMap::new();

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

                        match sessions.delivery_answer(&sid_bg, &assistant_msg_id) {
                            Ok((message, DeliveryAnswer::Pending { actions, .. })) => {
                                let mut pending = HashMap::new();
                                for action in actions {
                                    // Tool IDs may repeat on a later message or step.
                                    let key = json!([message, action["id"], action["timestamp"]]);
                                    if let Some(guard) = announced.remove(&key) {
                                        pending.insert(key, guard);
                                        continue;
                                    }
                                    let Some(request) = waiting_request(&action) else {
                                        continue;
                                    };
                                    let cancel = CancellationToken::new();
                                    pending.insert(key.clone(), cancel.clone().drop_guard());
                                    dispatch_deliveries(
                                        &storage,
                                        &db_handle,
                                        remote.clone(),
                                        &jid_bg,
                                        &rid_bg,
                                        &job_name,
                                        &sid_bg,
                                        scheduled_at,
                                        &delivery,
                                        CronNotice::Waiting {
                                            key,
                                            request,
                                            cancel,
                                        },
                                    );
                                }
                                // Stop queued or rate-limited deliveries when the action settles.
                                announced = pending;
                            }
                            Ok((id, answer)) => {
                                terminal_id = Some(id);
                                match answer {
                                    DeliveryAnswer::Completed(text) if !text.trim().is_empty() => {
                                        final_status = "completed";
                                        output_preview = Some(text.chars().take(500).collect());
                                        output = text;
                                        error_msg = None;
                                    }
                                    DeliveryAnswer::Cancelled => {
                                        final_status = "cancelled";
                                        error_msg = None;
                                    }
                                    DeliveryAnswer::Completed(_) => {
                                        error_msg = Some("No answer text was generated".into())
                                    }
                                    _ => error_msg = Some("LLM generation error".into()),
                                }
                                break;
                            }
                            Err(_) => {
                                error_msg = Some("Scheduled response unavailable".into());
                                break;
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }

                    drop(announced);
                    let done_at = now_ms();
                    let updated = with_main_db(&storage, &db_handle, |conn| {
                        conn.execute(
                            "UPDATE cron_job_runs
                             SET status = ?1, completed_at = ?2, output_message_id = ?3, output_preview = ?4, error = ?5, updated_at = ?2
                             WHERE id = ?6 AND status = 'running'",
                            params![
                                final_status,
                                done_at,
                                terminal_id,
                                output_preview,
                                error_msg,
                                rid_bg,
                            ],
                        ).map_err(|e|e.to_string())
                    });
                    if let Ok(mut g) = active_runs.lock() {
                        g.remove(&rid_bg);
                    }
                    if matches!(updated, Ok(1)) && final_status != "cancelled" {
                        dispatch_deliveries(
                            &storage,
                            &db_handle,
                            remote,
                            &jid_bg,
                            &rid_bg,
                            &job_name,
                            &sid_bg,
                            scheduled_at,
                            &delivery,
                            if final_status == "completed" {
                                CronNotice::Completed(&output)
                            } else {
                                CronNotice::Failed
                            },
                        );
                    }
                });

                self.load_run(&run_id)?
                    .ok_or("Created cron run missing".into())
            }
            Err(err) => {
                let done_at = now_ms();
                let updated = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute("UPDATE cron_job_runs SET status='failed',completed_at=?1,error=?2,updated_at=?1 WHERE id=?3 AND status='running'",
                        params![done_at,err,run_id]).map_err(|e|e.to_string())
                })?;
                if updated == 1 {
                    dispatch_deliveries(
                        &self.storage,
                        &self.main_db_handle,
                        remote,
                        job_id,
                        &run_id,
                        &job_name,
                        &sid,
                        scheduled_at,
                        &delivery,
                        CronNotice::Failed,
                    );
                }
                self.load_run(&run_id)?
                    .ok_or("Failed cron run missing".into())
            }
        }
    }

    pub fn scheduler_status(&self) -> Result<Value, String> {
        let now = now_ms();
        let last_err = self.last_error.lock().ok().and_then(|g| g.clone());
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let enabled_count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM cron_jobs WHERE enabled = 1",
                    [],
                    |r| r.get(0),
                )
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
                let timezone = input
                    .get("timezone")
                    .and_then(Value::as_str)
                    .unwrap_or("UTC");
                let from = input
                    .get("from")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(now_ms);
                Some(Ok(
                    match Self::compute_next_run_at_in_tz(expr, timezone, from) {
                        Ok(next) => {
                            json!({ "valid": true, "error": Value::Null, "nextRunAt": next })
                        }
                        Err(e) => json!({ "valid": false, "error": e, "nextRunAt": Value::Null }),
                    },
                ))
            }
            "cronJobs.previewSchedule" => {
                let expr = input.get("cronExpr").and_then(Value::as_str).unwrap_or("");
                let timezone = input
                    .get("timezone")
                    .and_then(Value::as_str)
                    .unwrap_or("UTC");
                let count = input.get("count").and_then(Value::as_u64).unwrap_or(5) as usize;
                let from = input
                    .get("from")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(now_ms);
                Some(Ok(
                    match Self::preview_schedule_in_tz(expr, timezone, count, from) {
                        Ok(runs) => json!({ "runs": runs, "error": Value::Null }),
                        Err(e) => json!({ "runs": [], "error": e }),
                    },
                ))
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
                    .or_else(|| {
                        existing
                            .as_ref()
                            .and_then(|j| j.get("name").and_then(Value::as_str))
                    })
                    .unwrap_or("Scheduled Task");
                let desc = if input.get("description").is_some() {
                    input.get("description").and_then(Value::as_str)
                } else {
                    existing
                        .as_ref()
                        .and_then(|j| j.get("description").and_then(Value::as_str))
                };
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .or_else(|| {
                        existing
                            .as_ref()
                            .and_then(|j| j.get("enabled").and_then(Value::as_bool))
                    })
                    .unwrap_or(true);
                let cron_expr = input
                    .get("cronExpr")
                    .or_else(|| input.get("schedule"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        existing
                            .as_ref()
                            .and_then(|j| j.get("cronExpr").and_then(Value::as_str))
                    })
                    .unwrap_or("0 * * * *");
                let timezone = input
                    .get("timezone")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        existing
                            .as_ref()
                            .and_then(|j| j.get("timezone").and_then(Value::as_str))
                    })
                    .unwrap_or("UTC");
                let agent_id = if input.get("agentId").is_some() {
                    input.get("agentId").and_then(Value::as_str)
                } else {
                    existing
                        .as_ref()
                        .map_or(Some("deepchat"), |j| j["agentId"].as_str())
                };
                let misfire = normalize_misfire_policy(
                    input
                        .get("misfirePolicy")
                        .and_then(Value::as_str)
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| j.get("misfirePolicy").and_then(Value::as_str))
                        })
                        .unwrap_or("skip"),
                );
                let max_catch = if input.get("maxCatchUpRuns").is_some() {
                    input
                        .get("maxCatchUpRuns")
                        .and_then(Value::as_i64)
                        .filter(|&v| v > 0)
                } else {
                    existing
                        .as_ref()
                        .and_then(|j| j.get("maxCatchUpRuns").and_then(Value::as_i64))
                };
                let prompt = input
                    .get("taskPrompt")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        existing
                            .as_ref()
                            .and_then(|j| j.get("taskPrompt").and_then(Value::as_str))
                    })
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
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| j.get("taskOutputMode").and_then(Value::as_str))
                        })
                        .unwrap_or("final_message"),
                );
                let model_pol = normalize_model_policy(
                    input
                        .get("modelPolicy")
                        .and_then(Value::as_str)
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| j.get("modelPolicy").and_then(Value::as_str))
                        })
                        .unwrap_or("follow_agent"),
                );
                let tool_pol = normalize_runtime_policy(
                    input
                        .get("toolPolicy")
                        .and_then(Value::as_str)
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| j.get("toolPolicy").and_then(Value::as_str))
                        })
                        .unwrap_or("follow_agent"),
                );
                let perm_pol = normalize_runtime_policy(
                    input
                        .get("permissionPolicy")
                        .and_then(Value::as_str)
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| j.get("permissionPolicy").and_then(Value::as_str))
                        })
                        .unwrap_or("follow_agent"),
                );
                let sess_mode = normalize_session_mode(
                    input
                        .get("sessionMode")
                        .and_then(Value::as_str)
                        .or_else(|| {
                            existing
                                .as_ref()
                                .and_then(|j| j.get("sessionMode").and_then(Value::as_str))
                        })
                        .unwrap_or("new_session"),
                );
                // The conflict update also preserves a binding created after load_job.
                let reuse_sid = if sess_mode != "reuse_session" {
                    None
                } else if input.get("reuseSessionId").is_some() {
                    input["reuseSessionId"].as_str()
                } else {
                    existing
                        .as_ref()
                        .filter(|j| j["agentId"].as_str() == agent_id)
                        .and_then(|j| j["reuseSessionId"].as_str())
                };
                if !enabled && let Some(id) = reuse_sid {
                    self.sessions
                        .reusable_session(id, agent_id.ok_or("Select a scheduled agent")?)?;
                }
                let runtime_json = normalize_runtime_settings(
                    input
                        .get("runtime")
                        .or_else(|| existing.as_ref().and_then(|j| j.get("runtime"))),
                    input.get("timeoutMs").and_then(Value::as_i64),
                );
                let mut assignment = json!({
                    "agentId":agent_id, "taskPrompt":prompt, "modelPolicy":model_pol,
                    "toolPolicy":tool_pol, "permissionPolicy":perm_pol,
                    "sessionMode":sess_mode, "reuseSessionId":reuse_sid
                });
                let snapshot = self.job_snapshot(
                    &assignment,
                    existing.as_ref().unwrap_or(&Value::Null),
                    &input["agentSnapshot"],
                )?;
                let agent_snap_str = (!snapshot.is_null()).then(|| snapshot.to_string());
                assignment["agentSnapshot"] = snapshot;
                let delivery_json = normalize_delivery_settings(
                    input
                        .get("delivery")
                        .or_else(|| existing.as_ref().and_then(|j| j.get("delivery"))),
                );

                let now = now_ms();
                if enabled {
                    self.validate_enabled_job(&assignment)?;
                }
                let (next_run_at, sched_err) =
                    match Self::compute_next_run_at_in_tz(cron_expr, timezone, now) {
                        Err(e) if enabled => return Err(e),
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
                           reuse_session_id = CASE
                             WHEN ?25 AND excluded.session_mode = 'reuse_session'
                               AND cron_jobs.agent_id IS excluded.agent_id THEN cron_jobs.reuse_session_id
                             ELSE excluded.reuse_session_id END,
                           runtime_json = excluded.runtime_json,
                           agent_snapshot_json = excluded.agent_snapshot_json,
                           delivery_json = excluded.delivery_json,
                           updated_at = excluded.updated_at",
                        params![
                            id, name, desc, if enabled { 1 } else { 0 }, status, cron_expr, timezone, agent_id, next_run_at,
                            misfire, max_catch, sched_err, prompt, sys_inst, out_mode, model_pol, tool_pol, perm_pol,
                            sess_mode, reuse_sid, runtime_json.to_string(), agent_snap_str, delivery_json.to_string(), now,
                            input.get("reuseSessionId").is_none(),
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
                        let _ = conn.execute(
                            "DELETE FROM cron_job_deliveries WHERE job_id = ?1",
                            params![id],
                        );
                        let _ = conn
                            .execute("DELETE FROM cron_job_runs WHERE job_id = ?1", params![id]);
                        let _ = conn.execute("DELETE FROM cron_jobs WHERE id = ?1", params![id]);
                        Ok(())
                    })?;
                    Ok(json!({ "schedulerStatus": self.scheduler_status()? }))
                })())
            }
            "cronJobs.toggle" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some((|| {
                    let now = now_ms();
                    let cur = self
                        .load_job(id)?
                        .ok_or_else(|| format!("cron job not found: {id}"))?;
                    let expr = cur["cronExpr"].as_str().unwrap_or("0 * * * *");
                    let tz = cur["timezone"].as_str().unwrap_or("UTC");
                    let next_run = if enabled {
                        self.validate_enabled_job(&cur)?;
                        Some(Self::compute_next_run_at_in_tz(expr, tz, now)?)
                    } else {
                        None
                    };
                    let status = if enabled { "ready" } else { "disabled" };
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE cron_jobs SET enabled = ?1, status = ?2, next_run_at = ?3, schedule_error = NULL, updated_at = ?4 WHERE id = ?5",
                            params![if enabled { 1 } else { 0 }, status, next_run, now, id],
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
                    let run = self.record_and_trigger_run(id, now_ms(), "manual")?;
                    let updated_job = self.load_job(id)?.ok_or("Cron job no longer exists")?;
                    Ok(json!({
                        "job": updated_job,
                        "run": run,
                        "schedulerStatus": self.scheduler_status()?,
                    }))
                })())
            }
            "cronJobs.listRuns" => {
                let job_id = input.get("jobId").and_then(Value::as_str);
                let limit = input
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(20)
                    .clamp(1, 50);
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
                             FROM cron_job_deliveries WHERE run_id = ?1 AND status!='sending' ORDER BY created_at DESC",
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
            "cronJobs.getSchedulerStatus" => Some(
                self.scheduler_status()
                    .map(|s| json!({ "schedulerStatus": s })),
            ),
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

pub(crate) fn ensure_scheduled_triggers_table(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS scheduled_triggers (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            session_id TEXT NOT NULL,
            workspace TEXT,
            timezone TEXT NOT NULL DEFAULT 'UTC',
            trigger_at INTEGER NOT NULL,
            prompt TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending',
            dedup_key TEXT,
            dispatched_at INTEGER,
            completed_at INTEGER,
            run_id TEXT,
            error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_scheduled_triggers_due
            ON scheduled_triggers(status, trigger_at ASC);
        CREATE INDEX IF NOT EXISTS idx_scheduled_triggers_session
            ON scheduled_triggers(session_id, kind, status);",
    )
    .map_err(|e| format!("failed ensuring scheduled_triggers table: {e}"))
}

fn resolve_trigger_timestamp_ms(args: &Value, now: i64) -> Result<i64, String> {
    if let Some(delay_ms) = args.get("delayMs").and_then(Value::as_i64) {
        if delay_ms < 0 {
            return Err("delayMs must be non-negative".into());
        }
        return Ok(now.saturating_add(delay_ms));
    }
    if let Some(delay_secs) = args.get("delaySeconds").and_then(Value::as_f64) {
        if !delay_secs.is_finite() || delay_secs < 0.0 {
            return Err("delaySeconds must be a non-negative finite number".into());
        }
        return Ok(now.saturating_add((delay_secs * 1000.0).round() as i64));
    }
    if let Some(ts_val) = args
        .get("at")
        .or_else(|| args.get("until"))
        .or_else(|| args.get("triggerAt"))
    {
        if let Some(ms) = ts_val.as_i64() {
            return Ok(ms);
        }
        if let Some(s) = ts_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            let dt = DateTime::parse_from_rfc3339(s)
                .map_err(|e| format!("Invalid RFC3339 timestamp `{s}`: {e}"))?;
            return Ok(dt.timestamp_millis());
        }
    }
    Err("Must specify delaySeconds, delayMs, or an ISO-8601 / epoch-ms target time".into())
}

fn row_to_scheduled_trigger_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "kind": r.get::<_, String>(1)?,
        "sessionId": r.get::<_, String>(2)?,
        "workspace": r.get::<_, Option<String>>(3)?,
        "timezone": r.get::<_, String>(4)?,
        "triggerAt": r.get::<_, i64>(5)?,
        "prompt": r.get::<_, String>(6)?,
        "status": r.get::<_, String>(7)?,
        "dedupKey": r.get::<_, Option<String>>(8)?,
        "dispatchedAt": r.get::<_, Option<i64>>(9)?,
        "completedAt": r.get::<_, Option<i64>>(10)?,
        "runId": r.get::<_, Option<String>>(11)?,
        "error": r.get::<_, Option<String>>(12)?,
        "createdAt": r.get::<_, i64>(13)?,
        "updatedAt": r.get::<_, i64>(14)?,
    }))
}

pub(crate) enum CronNotice<'a> {
    Completed(&'a str),
    Failed,
    Waiting {
        key: Value,
        request: String,
        cancel: CancellationToken,
    },
}

fn waiting_request(action: &Value) -> Option<String> {
    let request = match action["action_type"].as_str()? {
        "question_request" => action["content"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("The agent has a question.")
            .to_owned(),
        "tool_call_permission" => {
            // Never forward the command, arguments or local paths.
            let name = action["tool_call"]["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("a tool");
            format!("The agent needs your approval to use {name}.")
        }
        _ => return None,
    };
    Some(request)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_deliveries(
    storage: &Arc<StorageRuntime>,
    db: &str,
    remote: Option<Arc<RemoteControlService>>,
    job_id: &str,
    run_id: &str,
    name: &str,
    session: &str,
    scheduled_at: i64,
    delivery: &Value,
    notice: CronNotice<'_>,
) {
    let succeeded = matches!(notice, CronNotice::Completed(_));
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
        let channel = target["remoteId"].as_str().unwrap_or("").to_owned();
        let endpoint = target["channelId"].as_str().unwrap_or("").to_owned();
        if target["type"] != "remote" || channel.is_empty() || endpoint.is_empty() {
            continue;
        }
        // Reserve once before I/O. An interrupted attempt has an unknown outcome
        // and must not be sent a second time after a restart.
        use sha2::{Digest, Sha256};
        // Waiting is nonterminal. Its receipt never takes the slot for
        // the final answer, whose stable identity must survive upgrades.
        let key = match &notice {
            CronNotice::Waiting { key, .. } => json!([run_id, channel, endpoint, "waiting", key]),
            _ => json!([run_id, channel, endpoint]),
        }
        .to_string();
        let id = format!("cdel-{:x}", Sha256::digest(key.as_bytes()));
        let (status, initial) = if remote.is_some() && tokio::runtime::Handle::try_current().is_ok()
        {
            ("sending", None)
        } else {
            ("failed", Some("Remote delivery unavailable"))
        };
        let reserved = with_main_db(storage, db, |conn| {
            conn.execute(
                "INSERT INTO cron_job_deliveries
                 (id, job_id, run_id, target_type, target_json, status, remote_message_id, error, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'remote', ?4, ?5, NULL, ?6, ?7, ?7)
                 ON CONFLICT(id) DO NOTHING",
                params![id, job_id, run_id, target.to_string(), status, initial, now_ms()],
            ).map_err(|e| e.to_string())
        });
        if !matches!(reserved, Ok(1)) {
            continue;
        }
        let Some(remote) = remote.clone() else {
            continue;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            continue;
        };
        let full = target["mode"] == "full";
        let mut message = format!("Scheduled task \"{name}\" ");
        let mut stop = None;
        match &notice {
            CronNotice::Waiting {
                request, cancel, ..
            } => {
                stop = Some(cancel.clone());
                message.push_str("is waiting for you.\n\n");
                message.push_str(request);
                message.push_str("\n\nOpen its session in DeepChat to respond.");
            }
            CronNotice::Failed => {
                message.push_str("failed.\n\nCheck the run history in DeepChat for details.");
            }
            CronNotice::Completed(output) => {
                message.push_str("completed.");
                if !output.trim().is_empty() {
                    message.push_str("\n\n");
                    message.push_str(output.trim());
                }
            }
        }
        if full {
            let at = DateTime::from_timestamp_millis(scheduled_at)
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| scheduled_at.to_string());
            message.push_str(&format!("\n\nRun ID: {run_id}\nScheduled at: {at}"));
            if !session.is_empty() {
                message.push_str(&format!("\nSession ID: {session}"));
            }
        }
        let storage = storage.clone();
        let db = db.to_owned();
        handle.spawn(async move {
            let send = remote.deliver_cron(&channel, &endpoint, &message);
            // Allow three platform-directed waits of at most a minute each.
            let budget = if matches!(channel.as_str(), "discord" | "telegram") {
                270
            } else {
                90
            };
            let result = tokio::time::timeout(Duration::from_secs(budget), async {
                match stop {
                    Some(token) => tokio::select! {
                        biased;
                        _ = token.cancelled() => Err("Interaction no longer pending".into()),
                        result = send => result,
                    },
                    None => send.await,
                }
            })
            .await
            .unwrap_or_else(|_| Err("Remote delivery timeout".into()));
            let (status, message_id, error) = match result {
                Ok(mid) => ("success", mid, None),
                Err(error) => ("failed", None, Some(error)),
            };
            let _ = with_main_db(&storage, &db, |conn| {
                conn.execute(
                    "UPDATE cron_job_deliveries
                     SET status=?1, remote_message_id=?2, error=?3, updated_at=?4 WHERE id=?5",
                    params![status, message_id, error, now_ms(), id],
                )
                .map_err(|e| e.to_string())
            });
        });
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
        .and_then(|v| {
            v.get("suppressSuccessNotification")
                .and_then(Value::as_bool)
        })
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
    if matches!(
        trimmed,
        "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Z" | "utc" | "gmt"
    ) {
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
    if let Some(rest) = trimmed.strip_prefix("Etc/GMT")
        && let Some(sign) = rest.chars().next()
        && (sign == '+' || sign == '-')
        && rest.len() > 1
        && let Ok(hours) = rest[1..].parse::<i32>()
        && hours <= 14
    {
        let secs = hours * 3600 * if sign == '-' { 1 } else { -1 };
        if let Some(off) = FixedOffset::east_opt(secs) {
            return Ok(off);
        }
    }

    // On Unix/macOS, read system TZif database for exact DST-aware offset!
    #[cfg(unix)]
    if !trimmed.contains("..") && !trimmed.starts_with('/') {
        let candidate = Path::new("/usr/share/zoneinfo").join(trimmed);
        if candidate.is_file()
            && let Ok(bytes) = std::fs::read(&candidate)
            && let Some(utoff_secs) = parse_tzif_offset_at(&bytes, reference_utc_ms / 1000)
            && let Some(off) = FixedOffset::east_opt(utoff_secs)
        {
            return Ok(off);
        }
    }

    // Built-in IANA fallback table (cross-platform, covers Windows & minimal containers)
    if let Some(mins) = builtin_iana_offset_minutes(trimmed)
        && let Some(off) = FixedOffset::east_opt(mins * 60)
    {
        return Ok(off);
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
        (
            digits[..2].parse::<i32>().ok()?,
            digits[2..].parse::<i32>().ok()?,
        )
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
        let v1_body_len =
            v1_time * 4 + v1_time + v1_type * 6 + v1_char + v1_leap * 8 + v1_isstd + v1_isut;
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
    Some(i32::from_be_bytes(
        data[tt_off..tt_off + 4].try_into().ok()?,
    ))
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
        "Europe/Paris" | "Europe/Berlin" | "Europe/Amsterdam" | "Europe/Madrid" | "Europe/Rome"
        | "Europe/Zurich" | "Europe/Stockholm" | "Europe/Warsaw" => 60,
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
    let runtime_raw: Value =
        serde_json::from_str(&r.get::<_, String>(20)?).unwrap_or_else(|_| json!({}));
    let runtime = normalize_runtime_settings(Some(&runtime_raw), None);
    let agent_snap: Value = r
        .get::<_, Option<String>>(21)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let delivery_raw: Value =
        serde_json::from_str(&r.get::<_, String>(22)?).unwrap_or_else(|_| json!({}));
    let delivery = normalize_delivery_settings(Some(&delivery_raw));

    let raw_status = r.get::<_, String>(4)?;
    let status = match raw_status.as_str() {
        "ready" | "disabled" | "invalid_agent" => raw_status,
        _ => {
            if r.get::<_, i64>(3)? != 0 {
                "ready".into()
            } else {
                "disabled".into()
            }
        }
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
    let reason = if raw_reason == "manual" {
        "manual"
    } else {
        "scheduled"
    };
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
    let status = if raw_status == "failed" {
        "failed"
    } else {
        "success"
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::NativeLlmEngine;
    use crate::providers::ProviderCatalogService;
    use crate::sessions::CoreEventSink;
    use std::path::{Path, PathBuf};

    fn make_temp_scheduler(
        dir: &Path,
    ) -> (
        Arc<CronSchedulerService>,
        Arc<SessionService>,
        Arc<StorageRuntime>,
        String,
    ) {
        let storage = Arc::new(StorageRuntime::start_in_process(dir.to_path_buf()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let sessions = Arc::new(SessionService::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&events),
        ));
        let ctx = Arc::new(CoreRuntimeContext::new(
            PathBuf::from(dir),
            PathBuf::from(dir),
            PathBuf::from(dir),
            "1.2.1-test".into(),
            None,
            Arc::clone(&events),
            Arc::new(crate::runtime_ctx::StandaloneHostBridge),
        ));
        let oauth = Arc::new(crate::oauth::OAuthManager::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
        ));
        let providers = Arc::new(ProviderCatalogService::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
            oauth,
        ));
        let llm = Arc::new(NativeLlmEngine::new(Arc::clone(&providers)));
        let chat = Arc::new(ChatService::new(
            Arc::clone(&sessions),
            providers,
            llm,
            Arc::new(crate::skills::SkillService::new(
                storage.clone(),
                handle.clone(),
            )),
            events,
        ));
        let sched = Arc::new(CronSchedulerService::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&sessions),
            chat,
        ));
        (sched, sessions, storage, handle)
    }

    #[tokio::test]
    async fn cron_reuses_only_the_assigned_session_and_honors_saved_limits() {
        let dir = tempfile::tempdir().unwrap();
        let (scheduler, sessions, _, _) = make_temp_scheduler(dir.path());
        let save = |config: Value| {
            sessions
                .database(|db| {
                    db.execute(
                        "UPDATE agents SET config_json=?1 WHERE id='deepchat'",
                        params![config.to_string()],
                    )
                    .unwrap();
                    Ok(())
                })
                .unwrap();
        };
        save(
            json!({"disabledAgentTools":["exec_stop"], "defaultToolMode":"code", "permissionMode":"default"}),
        );
        let mut input = json!({
            "agentId":"deepchat", "name":"Review", "enabled":true,
            "cronExpr":"0 0 1 1 *", "timezone":"UTC", "taskPrompt":"Check",
            "toolPolicy":"snapshot","permissionPolicy":"snapshot","sessionMode":"reuse_session"
        });
        let draft = sessions
            .create_session("deepchat", "Draft", None, "", "", true)
            .unwrap();
        input["reuseSessionId"] = draft["id"].clone();
        assert!(
            scheduler
                .handle_route("cronJobs.upsert", &input)
                .await
                .unwrap()
                .is_err()
        );
        input["reuseSessionId"] = Value::Null;
        input["sessionMode"] = json!("new_session");
        let created = scheduler
            .handle_route("cronJobs.upsert", &input)
            .await
            .unwrap()
            .unwrap();
        let job = &created["job"];
        assert_eq!(job["agentSnapshot"]["agent"]["id"], "deepchat");
        save(json!({"disabledAgentTools":[], "defaultToolMode":"minimal",
                "permissionMode":"full_access", "systemPrompt":"Changed after capture"}));
        let key = json!({"id":job["id"]});
        let mut edit = json!({
            "id":job["id"], "name":"Renamed", "agentId":"deepchat",
            "agentSnapshot":{"config":{"permissionMode":"full_access"}}
        });
        let renamed = scheduler
            .handle_route("cronJobs.upsert", &edit)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(renamed["job"]["agentSnapshot"], job["agentSnapshot"]);
        let run = scheduler
            .handle_route("cronJobs.runNow", &key)
            .await
            .unwrap()
            .unwrap();
        let sid = run["run"]["sessionId"].as_str().unwrap();
        let first = sessions.get_session(sid).unwrap().unwrap();
        assert_eq!(first["permissionMode"], "default");
        assert_eq!(first["toolModeOverride"], "code");
        assert_eq!(first["disabledAgentTools"], json!(["process"]));
        assert_eq!(first["generationSettings"]["systemPrompt"], "");
        edit["sessionMode"] = json!("reuse_session");
        let mut last = Value::Null;
        for name in ["Auto", "After assignment"] {
            edit["name"] = json!(name);
            let updated = scheduler
                .handle_route("cronJobs.upsert", &edit)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(updated["job"]["reuseSessionId"], last);
            let result = scheduler
                .handle_route("cronJobs.runNow", &key)
                .await
                .unwrap()
                .unwrap();
            let sid = &result["run"]["sessionId"];
            assert_eq!(result["job"]["reuseSessionId"], *sid);
            if !last.is_null() {
                assert_eq!(*sid, last);
            }
            last = sid.clone();
            let session = sessions
                .get_session(sid.as_str().unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(session["disabledAgentTools"], json!(["process"]));
            assert_eq!(session["toolModeOverride"], "code");
            assert_eq!(session["permissionMode"], "default");
            assert_eq!(result["run"]["status"], "failed");
            assert!(result["run"]["outputPreview"].is_null());
        }
        sessions
            .handle_route("sessions.delete", &json!({"sessionId":last}), 1)
            .await
            .unwrap()
            .unwrap();
        assert!(
            scheduler
                .handle_route("cronJobs.runNow", &key)
                .await
                .unwrap()
                .is_err()
        );
        edit["reuseSessionId"] = Value::Null;
        edit["toolPolicy"] = json!("follow_agent");
        let reset = scheduler
            .handle_route("cronJobs.upsert", &edit)
            .await
            .unwrap()
            .unwrap();
        assert!(reset["job"]["reuseSessionId"].is_null());
        edit["toolPolicy"] = json!("snapshot");
        let updated = scheduler
            .handle_route("cronJobs.upsert", &edit)
            .await
            .unwrap()
            .unwrap();
        let saved = &updated["job"]["agentSnapshot"]["config"];
        assert_eq!(saved["defaultToolMode"], "minimal");
        assert_eq!(saved["disabledAgentTools"], json!([]));
        assert_eq!(saved["permissionMode"], "default");
    }

    #[tokio::test]
    async fn pinned_job_reuses_a_session_without_an_agent_default_model() {
        let dir = tempfile::tempdir().unwrap();
        let (scheduler, sessions, _, _) = make_temp_scheduler(dir.path());
        let session = sessions
            .create_session("deepchat", "Assigned", None, "offline", "local", false)
            .unwrap();
        let mut input = json!({
            "name":"Annual", "agentId":"deepchat", "enabled":true, "taskPrompt":"Check",
            "cronExpr":"0 0 1 1 *", "timezone":"UTC", "modelPolicy":"pin_current",
            "permissionPolicy":"snapshot", "toolPolicy":"snapshot", "sessionMode":"reuse_session",
            "reuseSessionId":session["id"]
        });
        let call =
            async |route: &str, data: &Value| scheduler.handle_route(route, data).await.unwrap();
        let saved = call("cronJobs.upsert", &input).await.unwrap();
        let job = &saved["job"];
        assert!(job["agentSnapshot"]["config"]["defaultModelPreset"].is_null());
        let id = &job["id"];
        input["id"] = id.clone();
        input["name"] = json!("Renamed");
        input.as_object_mut().unwrap().remove("reuseSessionId");
        let renamed = call("cronJobs.upsert", &input).await.unwrap();
        assert_eq!(renamed["job"]["reuseSessionId"], session["id"]);
        for enabled in [false, true] {
            call("cronJobs.toggle", &json!({"id":id,"enabled":enabled}))
                .await
                .unwrap();
        }
        input["reuseSessionId"] = Value::Null;
        let reset = call("cronJobs.upsert", &input).await;
        assert_eq!(
            reset.unwrap_err(),
            "Scheduled model snapshot is unavailable"
        );
        let manual = call("cronJobs.runNow", &json!({"id":id})).await.unwrap();
        assert_eq!(manual["run"]["sessionId"], session["id"]);
        scheduler.chat.shutdown().await;
    }

    #[tokio::test]
    async fn cron_rejects_missing_model_pins_and_records_legacy_failures_once() {
        let dir = tempfile::tempdir().unwrap();
        let (scheduler, sessions, _, _) = make_temp_scheduler(dir.path());
        let mut input = json!({
            "name":"Annual", "agentId":"deepchat", "enabled":true, "taskPrompt":"Check",
            "cronExpr":"0 0 1 1 *", "timezone":"UTC", "modelPolicy":"pin_current"
        });
        let error = "Scheduled model snapshot is unavailable";
        let save = scheduler
            .handle_route("cronJobs.upsert", &input)
            .await
            .unwrap();
        assert_eq!(save.unwrap_err(), error);

        input["enabled"] = json!(false);
        let draft = scheduler
            .handle_route("cronJobs.upsert", &input)
            .await
            .unwrap()
            .unwrap();
        let id = draft["job"]["id"].as_str().unwrap();
        let toggle = scheduler
            .handle_route("cronJobs.toggle", &json!({"id":id,"enabled":true}))
            .await
            .unwrap();
        assert_eq!(toggle.unwrap_err(), error);
        assert_eq!(
            scheduler.load_job(id).unwrap().unwrap()["status"],
            "disabled"
        );

        // Older profiles can already have an enabled job with an empty model pin.
        let due = now_ms();
        sessions
            .database(|db| {
                db.execute(
                    "UPDATE cron_jobs SET enabled=1, status='ready', next_run_at=?1 WHERE id=?2",
                    params![due, id],
                )
                .map_err(|e| e.to_string())?;
                Ok(())
            })
            .unwrap();
        assert_eq!(scheduler.reconcile_due_jobs(due).unwrap(), 1);
        assert_eq!(scheduler.reconcile_due_jobs(due).unwrap(), 0);
        let history = scheduler
            .handle_route("cronJobs.listRuns", &json!({"jobId":id}))
            .await
            .unwrap()
            .unwrap();
        let runs = history["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["status"], "failed");
        assert_eq!(runs[0]["reason"], "scheduled");
        assert_eq!(runs[0]["scheduledAt"], due);
        assert!(runs[0]["sessionId"].is_null());
        assert!(runs[0]["startedAt"].is_null());
        assert!(runs[0]["completedAt"].is_number());
        assert_eq!(runs[0]["error"], error);
    }

    #[test]
    fn scheduled_approval_omits_command_and_arguments() {
        let request = waiting_request(&json!({
            "action_type":"tool_call_permission", "content":"private description",
            "tool_call":{"name":"write_file","params":"private parameters"}
        }))
        .unwrap();
        assert_eq!(request, "The agent needs your approval to use write_file.");
    }

    #[test]
    fn completed_run_does_not_imply_remote_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let (_, _, storage, handle) = make_temp_scheduler(dir.path());
        let delivery = json!({"targets":[{"type":"remote","remoteId":"telegram","channelId":"7","mode":"full"}]});
        dispatch_deliveries(
            &storage,
            &handle,
            None,
            "job",
            "run",
            "name",
            "session",
            now_ms(),
            &delivery,
            CronNotice::Completed(""),
        );
        with_main_db(&storage, &handle, |conn| {
            let status: String = conn.query_row(
                "SELECT status FROM cron_job_deliveries WHERE run_id='run' AND remote_message_id IS NULL",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(status, "failed");
            Ok(())
        }).unwrap();
    }

    #[tokio::test]
    async fn schedule_wait_wakeup_create_preview_cancel_dedup_and_restart_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let (sched, sessions, _storage, _handle) = make_temp_scheduler(dir.path());
        let sess = sessions
            .create_session("deepchat", "Sched QA", Some("/tmp/ws"), "", "", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();

        // 1. schedule preview + create + dedup + cancel
        let preview = sched
            .execute_schedule_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "preview", "cronExpr": "0 9 * * *", "timezone": "Asia/Shanghai", "count": 3 }),
            )
            .await
            .unwrap();
        assert_eq!(preview["runs"].as_array().unwrap().len(), 3);
        assert_eq!(preview["timezone"], "Asia/Shanghai");

        let created = sched
            .execute_schedule_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({
                    "action": "create",
                    "name": "Morning Digest",
                    "cronExpr": "*/5 * * * *",
                    "timezone": "UTC",
                    "prompt": "Check alerts",
                    "dedupKey": "digest-1"
                }),
            )
            .await
            .unwrap();
        let job_id = created["jobId"].as_str().unwrap().to_string();
        assert_eq!(created["deduplicated"], false);

        // Duplicate create with same dedupKey returns existing job
        let dup = sched
            .execute_schedule_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({
                    "action": "create",
                    "name": "Morning Digest",
                    "cronExpr": "*/5 * * * *",
                    "timezone": "UTC",
                    "prompt": "Check alerts",
                    "dedupKey": "digest-1"
                }),
            )
            .await
            .unwrap();
        assert_eq!(dup["deduplicated"], true);
        assert_eq!(dup["jobId"], job_id);

        // Due cron job reconciles ONCE (duplicate-dispatch protection)
        let due_ts = created["nextRunAt"].as_i64().unwrap();
        let first_fire = sched.reconcile_due_jobs(due_ts + 1_000).unwrap();
        assert_eq!(first_fire, 1);
        let second_fire = sched.reconcile_due_jobs(due_ts + 1_000).unwrap();
        assert_eq!(second_fire, 0);
        let workspace = with_main_db(&sched.storage, &sched.main_db_handle, |conn| {
            conn.query_row(
                "SELECT s.project_dir FROM cron_job_runs r JOIN new_sessions s ON r.session_id = s.id
                 WHERE r.job_id = ?1",
                params![job_id], |r| r.get::<_, String>(0),
            ).map_err(|e| e.to_string())
        }).unwrap();
        assert_eq!(workspace, "/tmp/ws");

        // Cancel disables the job cleanly
        let cancelled = sched
            .execute_schedule_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "cancel", "jobId": job_id }),
            )
            .await
            .unwrap();
        assert_eq!(cancelled["cancelled"], true);
        assert_eq!(cancelled["job"]["enabled"], false);

        // 2. wait create + dedup + cancel
        let w1 = sched
            .execute_wait_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "create", "delaySeconds": 60, "timezone": "UTC", "reason": "Hold on", "dedupKey": "w-1" }),
            )
            .await
            .unwrap();
        let wait_id = w1["waitId"].as_str().unwrap().to_string();
        for action in ["get", "cancel"] {
            assert!(
                sched
                    .execute_wait_tool(
                        "other-session",
                        None,
                        &json!({"action":action,"waitId":wait_id}),
                    )
                    .await
                    .is_err()
            );
        }
        let w1_dup = sched
            .execute_wait_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "create", "delaySeconds": 60, "timezone": "UTC", "reason": "Hold on", "dedupKey": "w-1" }),
            )
            .await
            .unwrap();
        assert_eq!(w1_dup["deduplicated"], true);
        assert_eq!(w1_dup["waitId"], wait_id);

        let w_cancel = sched
            .execute_wait_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "cancel", "waitId": wait_id }),
            )
            .await
            .unwrap();
        assert_eq!(w_cancel["cancelled"], true);
        assert_eq!(w_cancel["trigger"]["status"], "cancelled");

        // 3. wakeup create + restart recovery + single-dispatch protection
        let wk = sched
            .execute_wakeup_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "create", "delaySeconds": 30, "timezone": "UTC", "prompt": "Resume task", "dedupKey": "wk-1" }),
            )
            .await
            .unwrap();
        let wakeup_id = wk["wakeupId"].as_str().unwrap().to_string();
        let trigger_at = wk["triggerAt"].as_i64().unwrap();

        // Simulate restart: build a brand-new CronSchedulerService against the same SQLite dir
        drop(sched);
        let (sched_restarted, sessions_restarted, _, _) = make_temp_scheduler(dir.path());
        let fetched = sched_restarted
            .execute_wakeup_tool(
                &sid,
                Some("/tmp/ws"),
                &json!({ "action": "get", "wakeupId": wakeup_id }),
            )
            .await
            .unwrap();
        assert_eq!(fetched["trigger"]["status"], "pending");

        for action in ["get", "cancel", "trigger"] {
            assert!(
                sched_restarted
                    .execute_wakeup_tool(
                        "other-session",
                        None,
                        &json!({"action":action,"wakeupId":wakeup_id}),
                    )
                    .await
                    .is_err()
            );
        }
        sessions_restarted.register_active_run("busy", &sid);
        assert_eq!(
            sched_restarted
                .reconcile_due_triggers(trigger_at + 100)
                .unwrap(),
            0
        );
        sessions_restarted.finish_active_run("busy");
        sched_restarted
            .execute_wakeup_tool(
                &sid,
                None,
                &json!({"action":"create","delaySeconds":31,"prompt":"Second wakeup"}),
            )
            .await
            .unwrap();

        // Reconciling due wakeup fires exactly once and delivers the wakeup message
        assert_eq!(
            sched_restarted
                .reconcile_due_triggers(trigger_at + 5000)
                .unwrap(),
            1
        );
        assert_eq!(
            sched_restarted
                .reconcile_due_jobs(trigger_at + 200)
                .unwrap(),
            0
        );
        let msgs = sessions_restarted.list_messages(&sid, 20).unwrap();
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0]["content"].as_str().unwrap().contains("Resume task"));
        assert_eq!(
            sched_restarted
                .reconcile_due_triggers(trigger_at + 5000)
                .unwrap(),
            1
        );
        assert_eq!(sessions_restarted.list_messages(&sid, 20).unwrap().len(), 2);
        sessions_restarted
            .save_html_render_panel(&sid, Some("qa-panel"), "QA", "<p>OK</p>", None)
            .unwrap();
        sched_restarted
            .execute_wakeup_tool(
                &sid,
                None,
                &json!({"action":"create","delaySeconds":32,"prompt":"Do not deliver"}),
            )
            .await
            .unwrap();
        sessions_restarted
            .handle_route("sessions.delete", &json!({"sessionId":sid}), 1)
            .await
            .unwrap()
            .unwrap();
        assert!(
            sessions_restarted
                .get_html_render_panel(&sid, "qa-panel")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            sched_restarted
                .reconcile_due_triggers(trigger_at + 10000)
                .unwrap(),
            0
        );
        assert!(
            sched_restarted
                .list_scheduled_triggers("wakeup", &sid)
                .unwrap()["triggers"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
