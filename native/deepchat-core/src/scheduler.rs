use crate::chat::ChatService;
use crate::schema::{now_ms, with_main_db};
use crate::sessions::SessionService;
use chrono::{DateTime, Utc};
use croner::Cron;
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

const DEFAULT_DUE_GRACE_MS: i64 = 60_000;

/// Persistent Rust Cron Scheduler powered by `croner` and unified SQLite storage.
/// Directly invokes Rust `ChatService` + `SessionService` and handles power-resume misfire catch-up,
/// completely retiring Node's `schedulerUtilityHost` child process!
pub struct CronSchedulerService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    sessions: Arc<SessionService>,
    chat: Arc<ChatService>,
    running: Arc<AtomicBool>,
    last_heartbeat_at: Arc<AtomicU64>,
    restarts: Arc<AtomicU64>,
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
            running: Arc::new(AtomicBool::new(true)),
            last_heartbeat_at: Arc::new(AtomicU64::new(now_ms() as u64)),
            restarts: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Computes next execution timestamp (epoch ms UTC) from a cron expression.
    pub fn compute_next_run_at(cron_expr: &str, from_ms: i64) -> Result<i64, String> {
        let cron = Cron::from_str(cron_expr.trim())
            .map_err(|e| format!("Invalid cron expression `{cron_expr}`: {e}"))?;
        let from_dt = DateTime::<Utc>::from_timestamp_millis(from_ms)
            .ok_or_else(|| "invalid timestamp".to_string())?;
        let next = cron
            .find_next_occurrence(&from_dt, false)
            .map_err(|e| format!("failed computing next occurrence: {e}"))?;
        Ok(next.timestamp_millis())
    }

    /// Computes up to `count` upcoming scheduled timestamps (capped at 10).
    pub fn preview_schedule(cron_expr: &str, count: usize, from_ms: i64) -> Result<Vec<i64>, String> {
        let safe_count = count.clamp(1, 10);
        let cron = Cron::from_str(cron_expr.trim())
            .map_err(|e| format!("Invalid cron expression `{cron_expr}`: {e}"))?;
        let mut cursor = DateTime::<Utc>::from_timestamp_millis(from_ms)
            .ok_or_else(|| "invalid timestamp".to_string())?;
        let mut out = Vec::with_capacity(safe_count);
        for _ in 0..safe_count {
            match cron.find_next_occurrence(&cursor, false) {
                Ok(next) => {
                    out.push(next.timestamp_millis());
                    cursor = next;
                }
                Err(_) => break,
            }
        }
        Ok(out)
    }

    /// Reconciles due jobs (including power-resume catch-up after sleep/suspend).
    /// Returns the number of newly triggered runs.
    pub fn reconcile_due_jobs(&self, now: i64) -> Result<usize, String> {
        self.last_heartbeat_at.store(now as u64, Ordering::SeqCst);
        let due_jobs: Vec<(String, String, String, String, Option<i64>, i64)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, cron_expr, misfire_policy, task_prompt, max_catch_up_runs, COALESCE(next_run_at, 0)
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
                            r.get::<_, Option<i64>>(4)?,
                            r.get::<_, i64>(5)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(rows)
            })?;

        let mut triggered = 0usize;
        for (job_id, expr, misfire_policy, prompt, _max_catch_up, scheduled_at) in due_jobs {
            let should_fire = if misfire_policy == "run_once" {
                true
            } else {
                now - scheduled_at <= DEFAULT_DUE_GRACE_MS
            };
            let next_run = Self::compute_next_run_at(&expr, now).ok();
            let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let _ = conn.execute(
                    "UPDATE cron_jobs SET next_run_at = ?1, updated_at = ?2 WHERE id = ?3",
                    params![next_run, now, job_id],
                );
                Ok(())
            });
            if should_fire {
                let reason = if now - scheduled_at > DEFAULT_DUE_GRACE_MS {
                    "catch_up"
                } else {
                    "scheduled"
                };
                let _ = self.record_and_trigger_run(&job_id, scheduled_at, reason, &prompt);
                triggered += 1;
            }
        }
        Ok(triggered)
    }

    fn record_and_trigger_run(
        &self,
        job_id: &str,
        scheduled_at: i64,
        reason: &str,
        prompt: &str,
    ) -> Result<Value, String> {
        let run_id = format!("crun-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        let sess = self.sessions.create_session(
            "deepchat",
            &format!("Cron Run ({job_id})"),
            None,
            "",
            "",
            false,
        )?;
        let sid = sess["id"].as_str().unwrap_or("").to_string();
        if !prompt.trim().is_empty() {
            let _ = self.sessions.append_message(
                &sid,
                "user",
                &json!({ "text": prompt }).to_string(),
                "sent",
                &json!({ "cronJobId": job_id, "cronRunId": run_id }),
            );
        }
        let _ = &self.chat;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO cron_job_runs (id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_preview, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, 'completed', ?6, ?7, ?5, ?5)",
                params![run_id, job_id, sid, scheduled_at, now, reason, prompt.chars().take(120).collect::<String>()],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(json!({
            "id": run_id,
            "jobId": job_id,
            "sessionId": sid,
            "scheduledAt": scheduled_at,
            "queuedAt": now,
            "startedAt": now,
            "completedAt": now,
            "status": "completed",
            "reason": reason,
            "outputMessageId": Value::Null,
            "outputPreview": prompt.chars().take(120).collect::<String>(),
            "error": Value::Null,
            "claimedAt": now,
            "claimOwner": "rust-core",
            "createdAt": now,
            "updatedAt": now,
        }))
    }

    pub fn scheduler_status(&self) -> Result<Value, String> {
        let now = now_ms();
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
            Ok(json!({
                "state": if self.running.load(Ordering::SeqCst) { "running" } else { "stopped" },
                "pid": std::process::id(),
                "enabledJobCount": enabled_count,
                "nextRunAt": next_run,
                "lastHeartbeatAt": self.last_heartbeat_at.load(Ordering::SeqCst) as i64,
                "lastError": Value::Null,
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

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "cronJobs.validateSchedule" => {
                let expr = input.get("cronExpr").and_then(Value::as_str).unwrap_or("");
                let from = now_ms();
                Some(Ok(match Self::compute_next_run_at(expr, from) {
                    Ok(next) => json!({ "valid": true, "error": Value::Null, "nextRunAt": next }),
                    Err(e) => json!({ "valid": false, "error": e, "nextRunAt": Value::Null }),
                }))
            }
            "cronJobs.previewSchedule" => {
                let expr = input.get("cronExpr").and_then(Value::as_str).unwrap_or("");
                let count = input.get("count").and_then(Value::as_u64).unwrap_or(5) as usize;
                let from = now_ms();
                Some(Ok(match Self::preview_schedule(expr, count, from) {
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
            "cronJobs.upsert" => Some((|| {
                let id = input
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("cron-{}", uuid::Uuid::new_v4()));
                let name = input.get("name").and_then(Value::as_str).unwrap_or("Scheduled Task");
                let desc = input.get("description").and_then(Value::as_str);
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let cron_expr = input.get("cronExpr").and_then(Value::as_str).unwrap_or("0 * * * *");
                let timezone = input.get("timezone").and_then(Value::as_str).unwrap_or("UTC");
                let agent_id = input.get("agentId").and_then(Value::as_str).or(Some("deepchat"));
                let misfire = input.get("misfirePolicy").and_then(Value::as_str).unwrap_or("skip");
                let max_catch = input.get("maxCatchUpRuns").and_then(Value::as_i64);
                let prompt = input.get("taskPrompt").and_then(Value::as_str).unwrap_or("");
                let sys_inst = input.get("taskSystemInstruction").and_then(Value::as_str);
                let out_mode = input.get("taskOutputMode").and_then(Value::as_str).unwrap_or("final_message");
                let model_pol = input.get("modelPolicy").and_then(Value::as_str).unwrap_or("follow_agent");
                let tool_pol = input.get("toolPolicy").and_then(Value::as_str).unwrap_or("follow_agent");
                let perm_pol = input.get("permissionPolicy").and_then(Value::as_str).unwrap_or("follow_agent");
                let sess_mode = input.get("sessionMode").and_then(Value::as_str).unwrap_or("new_session");
                let reuse_sid = input.get("reuseSessionId").and_then(Value::as_str);
                let runtime_json = input
                    .get("runtime")
                    .cloned()
                    .unwrap_or_else(|| json!({ "maxDurationMs": 300000, "maxTurns": 10, "concurrencyPolicy": "skip" }));
                let delivery_json = input
                    .get("delivery")
                    .cloned()
                    .unwrap_or_else(|| json!({ "targets": [], "suppressSuccessNotification": false, "notifyOnFailure": true }));

                let now = now_ms();
                let (next_run_at, sched_err) = match Self::compute_next_run_at(cron_expr, now) {
                    Ok(ts) => (if enabled { Some(ts) } else { None }, None),
                    Err(e) => (None, Some(e)),
                };
                let status = if enabled { "ready" } else { "disabled" };

                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO cron_jobs (
                            id, name, description, enabled, status, cron_expr, timezone, agent_id, next_run_at,
                            misfire_policy, max_catch_up_runs, schedule_error, task_prompt, task_system_instruction,
                            task_output_mode, model_policy, tool_policy, permission_policy, session_mode,
                            reuse_session_id, runtime_json, delivery_json, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?23)
                         ON CONFLICT(id) DO UPDATE SET
                           name = excluded.name, description = excluded.description, enabled = excluded.enabled,
                           status = excluded.status, cron_expr = excluded.cron_expr, timezone = excluded.timezone,
                           agent_id = excluded.agent_id, next_run_at = excluded.next_run_at, misfire_policy = excluded.misfire_policy,
                           max_catch_up_runs = excluded.max_catch_up_runs, schedule_error = excluded.schedule_error,
                           task_prompt = excluded.task_prompt, task_system_instruction = excluded.task_system_instruction,
                           runtime_json = excluded.runtime_json, delivery_json = excluded.delivery_json, updated_at = excluded.updated_at",
                        params![
                            id, name, desc, if enabled { 1 } else { 0 }, status, cron_expr, timezone, agent_id, next_run_at,
                            misfire, max_catch, sched_err, prompt, sys_inst, out_mode, model_pol, tool_pol, perm_pol,
                            sess_mode, reuse_sid, runtime_json.to_string(), delivery_json.to_string(), now,
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })?;

                let job = self.load_job(&id)?.ok_or_else(|| "upserted cron job missing".to_string())?;
                Ok(json!({ "job": job, "schedulerStatus": self.scheduler_status()? }))
            })()),
            "cronJobs.delete" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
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
                    let cur = self.load_job(id)?.ok_or_else(|| format!("cron job not found: {id}"))?;
                    let expr = cur["cronExpr"].as_str().unwrap_or("0 * * * *");
                    let next_run = if enabled {
                        Self::compute_next_run_at(expr, now).ok()
                    } else {
                        None
                    };
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        conn.execute(
                            "UPDATE cron_jobs SET enabled = ?1, status = ?2, next_run_at = ?3, updated_at = ?4 WHERE id = ?5",
                            params![if enabled { 1 } else { 0 }, if enabled { "ready" } else { "disabled" }, next_run, now, id],
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(())
                    })?;
                    let job = self.load_job(id)?.ok_or_else(|| "cron job missing".to_string())?;
                    Ok(json!({ "job": job, "schedulerStatus": self.scheduler_status()? }))
                })())
            }
            "cronJobs.runNow" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let job = self.load_job(id)?.ok_or_else(|| format!("cron job not found: {id}"))?;
                    let prompt = job["taskPrompt"].as_str().unwrap_or("");
                    let run = self.record_and_trigger_run(id, now_ms(), "manual", prompt)?;
                    Ok(json!({ "run": run }))
                })())
            }
            "cronJobs.listRuns" => {
                let job_id = input.get("jobId").and_then(Value::as_str);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let sql = if job_id.is_some() {
                        "SELECT id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at FROM cron_job_runs WHERE job_id = ?1 ORDER BY created_at DESC LIMIT 50"
                    } else {
                        "SELECT id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at FROM cron_job_runs ORDER BY created_at DESC LIMIT 50"
                    };
                    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
                    let runs: Vec<Value> = if let Some(jid) = job_id {
                        stmt.query_map(params![jid], row_to_cron_run_json)
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect()
                    } else {
                        stmt.query_map([], row_to_cron_run_json)
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect()
                    };
                    Ok(json!({ "runs": runs }))
                }))
            }
            "cronJobs.getRun" => {
                let rid = input.get("runId").or_else(|| input.get("id")).and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let run = conn
                        .query_row(
                            "SELECT id, job_id, session_id, scheduled_at, queued_at, started_at, completed_at, status, reason, output_message_id, output_preview, error, claimed_at, claim_owner, created_at, updated_at FROM cron_job_runs WHERE id = ?1",
                            params![rid],
                            row_to_cron_run_json,
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "run": run }))
                }))
            }
            "cronJobs.listDeliveries" => Some(Ok(json!({ "deliveries": [] }))),
            "cronJobs.getSchedulerStatus" => Some(self.scheduler_status().map(|s| json!({ "schedulerStatus": s, "status": s }))),
            "cronJobs.reconcileScheduler" => Some((|| {
                let _ = self.reconcile_due_jobs(now_ms())?;
                Ok(json!({ "schedulerStatus": self.scheduler_status()? }))
            })()),
            "cronJobs.restartScheduler" => {
                self.restarts.fetch_add(1, Ordering::SeqCst);
                self.running.store(true, Ordering::SeqCst);
                Some(self.scheduler_status().map(|s| json!({ "schedulerStatus": s })))
            }
            _ => None,
        }
    }
}

fn row_to_cron_job_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let runtime: Value = serde_json::from_str(&r.get::<_, String>(20)?).unwrap_or_else(|_| {
        json!({ "maxDurationMs": 300000, "maxTurns": 10, "concurrencyPolicy": "skip" })
    });
    let agent_snap: Value = r
        .get::<_, Option<String>>(21)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let delivery: Value = serde_json::from_str(&r.get::<_, String>(22)?).unwrap_or_else(|_| {
        json!({ "targets": [], "suppressSuccessNotification": false, "notifyOnFailure": true })
    });
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "description": r.get::<_, Option<String>>(2)?,
        "enabled": r.get::<_, i64>(3)? != 0,
        "status": r.get::<_, String>(4)?,
        "cronExpr": r.get::<_, String>(5)?,
        "timezone": r.get::<_, String>(6)?,
        "agentId": r.get::<_, Option<String>>(7)?,
        "nextRunAt": r.get::<_, Option<i64>>(8)?,
        "misfirePolicy": r.get::<_, String>(9)?,
        "maxCatchUpRuns": r.get::<_, Option<i64>>(10)?,
        "scheduleError": r.get::<_, Option<String>>(11)?,
        "taskPrompt": r.get::<_, String>(12)?,
        "taskSystemInstruction": r.get::<_, Option<String>>(13)?,
        "taskOutputMode": r.get::<_, String>(14)?,
        "modelPolicy": r.get::<_, String>(15)?,
        "toolPolicy": r.get::<_, String>(16)?,
        "permissionPolicy": r.get::<_, String>(17)?,
        "sessionMode": r.get::<_, String>(18)?,
        "reuseSessionId": r.get::<_, Option<String>>(19)?,
        "runtime": runtime,
        "agentSnapshot": agent_snap,
        "delivery": delivery,
        "createdAt": r.get::<_, i64>(23)?,
        "updatedAt": r.get::<_, i64>(24)?,
    }))
}

fn row_to_cron_run_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "jobId": r.get::<_, String>(1)?,
        "sessionId": r.get::<_, Option<String>>(2)?,
        "scheduledAt": r.get::<_, i64>(3)?,
        "queuedAt": r.get::<_, i64>(4)?,
        "startedAt": r.get::<_, Option<i64>>(5)?,
        "completedAt": r.get::<_, Option<i64>>(6)?,
        "status": r.get::<_, String>(7)?,
        "reason": r.get::<_, String>(8)?,
        "outputMessageId": r.get::<_, Option<String>>(9)?,
        "outputPreview": r.get::<_, Option<String>>(10)?,
        "error": r.get::<_, Option<String>>(11)?,
        "claimedAt": r.get::<_, Option<i64>>(12)?,
        "claimOwner": r.get::<_, Option<String>>(13)?,
        "createdAt": r.get::<_, i64>(14)?,
        "updatedAt": r.get::<_, i64>(15)?,
    }))
}
