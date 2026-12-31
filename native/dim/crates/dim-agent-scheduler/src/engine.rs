use crate::{
    document::{Job, Mode, Schedule, Target, canonical_instant},
    methods::{Shared, read_document, window_after},
    runs,
    runs::{Delivery, DeliveryState, SchedulerError, SessionOrigin, stamp},
};
use dim_agent_capabilities::{
    CallRequest, LaunchOrigin, LaunchRequest, SessionRequest, Sessions, SessionsError,
    SessionsErrorKind,
};
use dim_agent_runtime::InputWrite;
use dim_agent_types::{
    AgentEvent, ContentBlock, DEFAULT_BRANCH_ID, InputBlock, InputMessageData, InputMode,
    PermissionPolicy, PermissionPreset, ROOT_BRANCH_ID, UserInput, markup::escaped,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc, time::Duration as StdDuration};
use tokio_util::sync::CancellationToken;

const RETRY: StdDuration = StdDuration::from_secs(60);

const MANUAL: &str = "manual";
const RETAINED_TERMINAL_RUNS: usize = 100;
pub(crate) const LOOKUP_BOUND: u32 = 5;
const LOOKUP_BUDGET_EXHAUSTED: &str = "lookup_budget_exhausted";
pub(crate) const PREVIOUS_DELIVERY_UNSETTLED: &str = "previous_delivery_unsettled";

pub(crate) const UNLOADING: &str = "service_reloading";

fn lose_input_reply(
    shared: &Shared,
    reply: Result<(String, u64), SessionsError>,
) -> Result<(String, u64), SessionsError> {
    #[cfg(feature = "testing")]
    {
        let armed = shared
            .holds
            .as_ref()
            .is_some_and(|holds| holds.take_lost_input_reply());
        if armed && reply.is_ok() {
            return Err(SessionsError::Routed {
                name: "BridgeError".into(),
                owner_code: None,
                message: "input reply lost".into(),
                data: None,
                retryable: false,
            });
        }
    }
    #[cfg(not(feature = "testing"))]
    {
        let _ = shared;
    }
    reply
}

fn target_gone_code(code: &str) -> bool {
    matches!(
        code,
        "no_session"
            | "no_line"
            | "Closed"
            | "UnknownBranch"
            | "BranchEnded"
            | "session_closed"
            | "branch_missing"
            | "branch_ended"
    )
}

fn is_launched(run: &Delivery) -> bool {
    run.session_origin == Some(SessionOrigin::Launch) && !run.released
}
const MISSED_WINDOW_GRACE: SignedDuration = SignedDuration::from_secs(60);

fn marker(job: &Job, run_id: &str) -> String {
    format!(
        "<dim-scheduler kind=\"scheduled-run\" job=\"{}\" run=\"{}\">{}</dim-scheduler>",
        escaped(&job.id),
        escaped(run_id),
        escaped(&job.name)
    )
}

async fn record(
    shared: &Arc<Shared>,
    job: &Job,
    window: String,
    missed: bool,
) -> Result<Option<Delivery>, SchedulerError> {
    if shared.stop.is_cancelled() {
        return Err(SchedulerError::service_reloading("Scheduler is closing"));
    }
    let pending = shared
        .deliveries
        .begin(&shared.ctx, &shared.activity)
        .await
        .ok_or_else(|| SchedulerError::service_reloading("Process admission is paused"))?;
    let shared = shared.clone();
    let job = job.clone();
    tokio::spawn(async move {
        let _settling = shared.settling.lock().await;
        if shared.stop.is_cancelled() {
            pending.release().await;
            return Err(SchedulerError::service_reloading("Scheduler is closing"));
        }
        let accepted = job.clone();
        let target = match job.effective_target() {
            Some(target) => target,
            None => {
                pending.release().await;
                return Err(SchedulerError::invalid_data("job has no target"));
            }
        };
        let spawn_target = target.clone();
        let clock = shared.clock.clone();
        let run = match runs::update(&shared.files, &shared.stop, move |history| {
            if window != MANUAL
                && history
                    .iter()
                    .any(|run| run.job_id == job.id && run.window == window)
            {
                return Ok((false, None));
            }
            let now = clock.now();
            let (state, detail) = if missed {
                (DeliveryState::Missed, "missed")
            } else if history
                .iter()
                .any(|run| run.job_id == job.id && run.state == DeliveryState::Delivering)
            {
                (DeliveryState::Missed, PREVIOUS_DELIVERY_UNSETTLED)
            } else {
                (DeliveryState::Delivering, "")
            };
            let run_id = uuid::Uuid::new_v4().to_string();
            let (session_id, branch_id) = match (&state, &target) {
                (
                    DeliveryState::Delivering,
                    Target::Session {
                        session_id,
                        branch_id,
                        ..
                    },
                ) => (Some(session_id.clone()), Some(branch_id.clone())),
                _ => (None, None),
            };
            let deadline_at = match (&state, &target) {
                (
                    DeliveryState::Delivering,
                    Target::Launch {
                        max_run_minutes, ..
                    },
                ) => Some(stamp(launch_deadline(now, *max_run_minutes)?)),
                _ => None,
            };
            let run = Delivery {
                run_id: run_id.clone(),
                job_id: job.id.clone(),
                window,
                state,
                deadline_at,
                session_id,
                branch_id,
                session_origin: None,
                policy: None,
                input_event_id: None,
                submission_id: format!("scheduler:{run_id}"),
                report_to: None,
                created_at: stamp(now),
                ended_at: state.is_terminal().then(|| stamp(now)),
                detail: detail.into(),
                attempts: None,
                released: false,
                job_revision: Some(job.revision),
            };
            run.validate().map_err(SchedulerError::invalid_data)?;
            history.push(run.clone());
            Ok((true, Some(run)))
        })
        .await
        {
            Ok(run) => run,
            Err(error) => {
                pending.release().await;
                if shared.stop.is_cancelled() {
                    return Err(SchedulerError::service_reloading("Scheduler is closing"));
                }
                return Err(error);
            }
        };
        if let Some(run) = &run {
            shared.notify_run(run);
            if run.state == DeliveryState::Delivering {
                let entry = shared.deliveries.attach(run.run_id.clone(), pending).await;
                let owner = shared.clone();
                let run = run.clone();
                shared.spawn(async move {
                    match spawn_target {
                        Target::Session { .. } => deliver(owner, accepted, run).await,
                        Target::Launch { .. } => execute(owner, accepted, run).await,
                    }
                    crate::methods::release_delivery_entry(entry).await;
                });
            } else {
                pending.release().await;
            }
            shared.spawn(prune(shared.clone()));
        } else {
            pending.release().await;
        }
        Ok(run)
    })
    .await
    .map_err(|error| {
        SchedulerError::service_unavailable(format!("delivery record task ended: {error}"))
    })?
}

pub async fn accept(shared: Arc<Shared>, job_id: &str) -> Result<Delivery, SchedulerError> {
    let cancel = CancellationToken::new();
    let document = read_document(&shared, &cancel).await?.document;
    let job = document
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .cloned()
        .ok_or_else(|| SchedulerError::schedule_not_found(format!("no job {job_id}")))?;
    record(&shared, &job, MANUAL.into(), false)
        .await?
        .ok_or_else(|| SchedulerError::invalid_data("a manual run is always recorded"))
}

pub async fn tick(shared: &Arc<Shared>) -> Result<(), SchedulerError> {
    dim_agent_capabilities::ProcessActivity::keep_typed(&shared.activity, &shared.ctx, || {
        tick_inner(shared)
    })
    .await
    .unwrap_or(Ok(()))
}

async fn tick_inner(shared: &Arc<Shared>) -> Result<(), SchedulerError> {
    let cancel = CancellationToken::new();
    let document = read_document(shared, &cancel).await?.document;
    if !document.jobs.iter().any(|job| job.enabled) {
        return Ok(());
    }
    let history = runs::read(&shared.files, &shared.stop).await?;
    let now = shared.now();
    for job in document.jobs.iter().filter(|job| job.enabled) {
        if let Some(run) = latest_terminal(&history, &job.id)
            && run.state == DeliveryState::Failed
            && target_gone_code(&run.detail)
            && claim_current(job, run)
        {
            let at = run
                .ended_at
                .clone()
                .unwrap_or_else(|| run.created_at.clone());
            disable_gone(shared, run, &run.detail, at).await;
            continue;
        }
        let Ok(next) = job.next_window(window_after(shared, job, &history)) else {
            continue;
        };
        if let Some(due) = next
            && due <= now
        {
            let latest = job
                .latest_window(now)
                .ok()
                .flatten()
                .unwrap_or(due)
                .max(due);
            let missed = now.duration_since(latest) >= MISSED_WINDOW_GRACE;
            record(shared, job, stamp(latest), missed).await?;
            continue;
        }
        if matches!(job.schedule, Schedule::At(_))
            && next.is_none()
            && !history
                .iter()
                .any(|run| run.job_id == job.id && !run.state.is_terminal())
        {
            disable(shared, &job.id).await?;
        }
    }
    Ok(())
}

async fn disable(shared: &Arc<Shared>, job_id: &str) -> Result<(), SchedulerError> {
    let cancel = CancellationToken::new();
    let snapshot = read_document(shared, &cancel).await?;
    let mut document = snapshot.document;
    let Some(job) = document
        .jobs
        .iter_mut()
        .find(|job| job.id == job_id && job.enabled)
    else {
        return Ok(());
    };
    job.enabled = false;
    job.enabled_at = None;
    job.revision += 1;
    match crate::methods::replace_document(shared, &snapshot.revision, document, &cancel).await {
        Ok(_) | Err(dim_agent_capabilities::settings::SettingsFaceError::Conflict) => Ok(()),
        Err(error) => Err(SchedulerError::service_unavailable(error.to_string())),
    }
}

fn same_target(job: &Job, run: &Delivery) -> bool {
    match job.effective_target() {
        Some(Target::Session {
            session_id,
            branch_id,
            ..
        }) => {
            run.session_id.as_deref() == Some(session_id.as_str())
                && run.branch_id.as_deref() == Some(branch_id.as_str())
        }
        _ => false,
    }
}

fn latest_terminal<'a>(history: &'a [Delivery], job_id: &str) -> Option<&'a Delivery> {
    history
        .iter()
        .filter(|run| run.job_id == job_id && run.state.is_terminal())
        .max_by(|a, b| a.ended_at.cmp(&b.ended_at).then(a.run_id.cmp(&b.run_id)))
}

fn claim_current(job: &Job, run: &Delivery) -> bool {
    job.enabled && same_target(job, run) && run.job_revision == Some(job.revision)
}

async fn disable_gone(shared: &Arc<Shared>, run: &Delivery, code: &str, at: String) {
    for attempt in 0..3 {
        let cancel = CancellationToken::new();
        let Ok(snapshot) = read_document(shared, &cancel).await else {
            return;
        };
        #[cfg(feature = "testing")]
        if let Some(holds) = &shared.holds {
            holds.before_disable_write().await;
        }
        let mut document = snapshot.document;
        let Some(job) = document.jobs.iter_mut().find(|job| job.id == run.job_id) else {
            return;
        };
        if !claim_current(job, run) {
            return;
        }
        job.enabled = false;
        job.enabled_at = None;
        job.disabled_reason = Some(crate::document::DisabledReason {
            code: code.into(),
            at: at.clone(),
        });
        job.revision += 1;
        match crate::methods::replace_document(shared, &snapshot.revision, document, &cancel).await
        {
            Ok(_) => return,
            Err(dim_agent_capabilities::settings::SettingsFaceError::Conflict) if attempt < 2 => {
                continue;
            }
            Err(_) => return,
        }
    }
}

pub(crate) fn requested_policy(policy: Option<PermissionPreset>) -> PermissionPolicy {
    match policy {
        Some(preset) => PermissionPolicy {
            preset,
            ..PermissionPolicy::default()
        },
        None => PermissionPolicy {
            preset: PermissionPreset::ReadOnly,
            ..PermissionPolicy::default()
        },
    }
}

async fn update_run(
    shared: &Shared,
    run_id: &str,
    change: impl FnOnce(&mut Delivery) + Send + 'static,
) -> Result<(), SchedulerError> {
    let run_id = run_id.to_owned();
    runs::update(&shared.files, &CancellationToken::new(), move |history| {
        let run = history
            .iter_mut()
            .find(|run| run.run_id == run_id)
            .ok_or_else(|| SchedulerError::invalid_data(format!("run {run_id} is missing")))?;
        change(run);
        run.validate().map_err(SchedulerError::invalid_data)?;
        Ok((true, ()))
    })
    .await?;
    Ok(())
}

async fn record_session(
    shared: &Shared,
    run_id: &str,
    session_id: String,
    policy: PermissionPolicy,
) -> Result<(), SchedulerError> {
    update_run(shared, run_id, move |run| {
        run.session_id = Some(session_id);
        run.branch_id = Some(ROOT_BRANCH_ID.into());
        run.session_origin = Some(SessionOrigin::Launch);
        run.policy = Some(policy);
    })
    .await
}

async fn finish(
    shared: &Arc<Shared>,
    run_id: &str,
    state: DeliveryState,
    detail: String,
) -> Result<(), SchedulerError> {
    let run_id = run_id.to_owned();
    let clock = shared.clock.clone();
    let settled = runs::update(&shared.files, &CancellationToken::new(), move |history| {
        let run = history
            .iter_mut()
            .find(|run| run.run_id == run_id)
            .ok_or_else(|| SchedulerError::invalid_data(format!("run {run_id} is missing")))?;
        if run.state.is_terminal() {
            return Ok((false, None));
        }
        run.state = state;
        run.ended_at = Some(stamp(clock.now()));
        run.detail = detail;
        run.validate().map_err(SchedulerError::invalid_data)?;
        Ok((true, Some(run.clone())))
    })
    .await?;
    if let Some(run) = settled {
        shared.notify_run(&run);
        shared.deliveries.settle(&run.run_id).await;
        shared.spawn(prune(shared.clone()));
    }
    Ok(())
}

fn launch_deadline(now: Timestamp, max_run_minutes: u32) -> Result<Timestamp, SchedulerError> {
    let seconds = i64::from(max_run_minutes).checked_mul(60).ok_or_else(|| {
        SchedulerError::invalid_data("max_run_minutes is outside the supported range")
    })?;
    now.checked_add(SignedDuration::from_secs(seconds))
        .map_err(|_| SchedulerError::invalid_data("max_run_minutes is outside the supported range"))
}

fn stop_time_passed(run: &Delivery, now: Timestamp) -> bool {
    match run.deadline_at.as_deref().and_then(canonical_instant) {
        Some(deadline) => now >= deadline,
        None => true,
    }
}

pub async fn prune(shared: Arc<Shared>) {
    let admitted = dim_agent_capabilities::ProcessActivity::keep_typed(
        &shared.activity,
        &shared.ctx,
        || async {
            let _pass = shared.pruning.lock().await;
            let pending = match prune_once(&shared).await {
                Ok(pending) => pending,
                Err(error) => {
                    tracing::warn!(%error, "scheduler retention failed");
                    true
                }
            };
            shared
                .retention
                .store(pending, std::sync::atomic::Ordering::Relaxed);
        },
    )
    .await;
    if admitted.is_err() {
        shared
            .retention
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(feature = "testing")]
    if admitted.is_ok()
        && let Some(signals) = &shared.signals
    {
        signals.retention_done();
    }
}

async fn prune_once(shared: &Arc<Shared>) -> Result<bool, SchedulerError> {
    let cancel = CancellationToken::new();
    let runs = runs::read(&shared.files, &shared.stop).await?;
    let document = read_document(shared, &cancel).await?.document;
    let releases: HashSet<(String, String)> = document
        .jobs
        .iter()
        .filter(|job| job.replaced_reuse_binding())
        .filter_map(|job| {
            job.session_id
                .clone()
                .map(|session| (job.id.clone(), session))
        })
        .collect();
    let retire: HashSet<String> = runs
        .iter()
        .filter(|run| {
            run.session_origin == Some(SessionOrigin::Launch)
                && run.session_id.as_ref().is_some_and(|session| {
                    releases.contains(&(run.job_id.clone(), session.clone()))
                })
        })
        .map(|run| run.run_id.clone())
        .collect();
    let mut keep: HashSet<String> = runs
        .iter()
        .filter(|run| !run.state.is_terminal() || !stop_time_passed(run, shared.now()))
        .map(|run| run.run_id.clone())
        .collect();
    for job in &document.jobs {
        let mut own: Vec<&Delivery> = runs
            .iter()
            .filter(|run| run.job_id == job.id && run.state.is_terminal())
            .collect();
        own.sort_by(|a, b| b.ended_at.cmp(&a.ended_at).then(b.run_id.cmp(&a.run_id)));
        keep.extend(
            own.iter()
                .take(RETAINED_TERMINAL_RUNS)
                .map(|run| run.run_id.clone()),
        );
    }
    let mut references: HashSet<String> = document
        .jobs
        .iter()
        .filter(|job| job.target.is_none() && job.mode == Some(Mode::Reuse))
        .filter_map(|job| job.session_id.clone())
        .collect();
    references.extend(
        document
            .jobs
            .iter()
            .filter_map(|job| job.effective_target())
            .filter_map(|target| match target {
                Target::Session { session_id, .. } => Some(session_id),
                Target::Launch { .. } => None,
            }),
    );
    references.extend(
        runs.iter()
            .filter(|run| keep.contains(&run.run_id))
            .filter_map(|run| run.session_id.clone()),
    );
    for session_id in &references {
        let owner = runs
            .iter()
            .filter(|run| run.session_id.as_deref() == Some(session_id) && is_launched(run))
            .max_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then(a.run_id.cmp(&b.run_id))
            });
        if let Some(owner) = owner {
            keep.insert(owner.run_id.clone());
        }
    }
    let expired: Vec<&Delivery> = runs
        .iter()
        .filter(|run| !keep.contains(&run.run_id))
        .collect();
    let deletions: HashSet<String> = expired
        .iter()
        .filter(|run| is_launched(run) && !retire.contains(&run.run_id))
        .filter_map(|run| run.session_id.clone())
        .filter(|session_id| !references.contains(session_id))
        .collect();
    let mut pending = false;
    for session_id in deletions {
        match shared
            .sessions
            .delete(SessionRequest {
                session_id: session_id.clone(),
            })
            .await
        {
            Ok(_) => {}
            Err(_) => {
                pending = true;
                keep.extend(
                    expired
                        .iter()
                        .filter(|run| {
                            is_launched(run)
                                && !retire.contains(&run.run_id)
                                && run.session_id.as_deref() == Some(session_id.as_str())
                        })
                        .map(|run| run.run_id.clone()),
                );
            }
        }
    }
    let remove: HashSet<String> = runs
        .iter()
        .filter(|run| !keep.contains(&run.run_id))
        .map(|run| run.run_id.clone())
        .collect();
    if !remove.is_empty() || !retire.is_empty() {
        runs::update(&shared.files, &shared.stop, move |history| {
            let before = history.len();
            let released = runs::retire_launch_ownership(history, &retire);
            history.retain(|run| !remove.contains(&run.run_id));
            Ok((released || history.len() != before, ()))
        })
        .await?;
    }
    Ok(pending)
}

pub fn recover(shared: &Arc<Shared>, launches: Vec<Delivery>) {
    for run in launches {
        let Some(deadline) = run.deadline_at.as_deref().and_then(canonical_instant) else {
            continue;
        };
        let Some(session_id) = run.session_id.clone() else {
            continue;
        };
        let owner = shared.clone();
        shared.spawn(async move {
            stop_at(owner, run.run_id, session_id, deadline).await;
        });
    }
}

async fn stop_at(shared: Arc<Shared>, run_id: String, session_id: String, deadline: Timestamp) {
    #[cfg(feature = "testing")]
    if let Some(signals) = &shared.signals {
        signals.startup_waiting();
    }
    if !shared.activated().await {
        return;
    }
    #[cfg(feature = "testing")]
    if let Some(signals) = &shared.signals {
        signals.stop_parked(deadline);
    }
    if !shared.pause_until(deadline).await {
        return;
    }
    loop {
        let done = dim_agent_capabilities::ProcessActivity::keep_typed(
            &shared.activity,
            &shared.ctx,
            || async {
                if !record_exists(&shared, &run_id).await {
                    ended(&shared);
                    return true;
                }
                match line(
                    shared.sessions.as_ref(),
                    &session_id,
                    DEFAULT_BRANCH_ID,
                    "stop",
                    vec![Value::String("scheduled run reached its stop time".into())],
                )
                .await
                {
                    Ok(_) => {
                        ended(&shared);
                        true
                    }
                    Err(error) if error.target_gone() => {
                        ended(&shared);
                        true
                    }
                    Err(_) => false,
                }
            },
        )
        .await
        .ok();
        match done {
            None => {
                if !shared.pause(std::time::Duration::from_secs(1)).await {
                    return;
                }
            }
            Some(true) => return,
            Some(false) => {
                if !shared.pause(RETRY).await {
                    return;
                }
            }
        }
    }
}

fn ended(shared: &Shared) {
    #[cfg(feature = "testing")]
    if let Some(signals) = &shared.signals {
        signals.stop_done();
    }
    #[cfg(not(feature = "testing"))]
    let _ = shared;
}

async fn record_exists(shared: &Shared, run_id: &str) -> bool {
    runs::read(&shared.files, &shared.stop)
        .await
        .map(|history| history.iter().any(|run| run.run_id == run_id))
        .unwrap_or(true)
}

pub(crate) async fn line(
    service: &Sessions,
    session_id: &str,
    line_id: &str,
    method: &str,
    args: Vec<Value>,
) -> Result<Option<Value>, SessionsError> {
    service
        .call(CallRequest::line(
            session_id,
            line_id,
            "timelineContext",
            method,
            args,
        ))
        .await
}

pub(crate) async fn write_published(
    service: &Sessions,
    session_id: &str,
    line_id: &str,
    input: InputMessageData,
) -> Result<(String, u64), SessionsError> {
    let value = line(
        service,
        session_id,
        line_id,
        "input",
        vec![serde_json::to_value(&input).expect("input message serializes")],
    )
    .await?
    .ok_or_else(|| SessionsError::Failed {
        message: "input answered no write".into(),
    })?;
    let written: InputWrite =
        serde_json::from_value(value).map_err(|error| SessionsError::Failed {
            message: format!("input reply has no committed event: {error}"),
        })?;
    let input_id = written.event.id.clone();
    let sequence = written.event.sequence;
    line(
        service,
        session_id,
        line_id,
        "waitPublished",
        vec![Value::from(sequence)],
    )
    .await
    .map_err(|error| SessionsError::PublicationUnknown {
        message: format!("the input's publication was not confirmed: {error}"),
    })?;
    Ok((input_id, sequence))
}

async fn deliver(shared: Arc<Shared>, job: Job, run: Delivery) {
    let Some(Target::Session { session_id, .. }) = job.effective_target() else {
        let _ = finish(
            &shared,
            &run.run_id,
            DeliveryState::Lost,
            "a session delivery names a non-session target".into(),
        )
        .await;
        return;
    };
    if let Err(error) = write_input(&shared, &job, &run, &session_id).await
        && error.code() != UNLOADING
    {
        let _ = finish(
            &shared,
            &run.run_id,
            DeliveryState::Lost,
            error.message().to_owned(),
        )
        .await;
    }
}

async fn failed(shared: &Arc<Shared>, run: &Delivery, code: &str) -> Result<(), SchedulerError> {
    if target_gone_code(code) {
        return settle_target_gone(shared, run, code).await;
    }
    finish(shared, &run.run_id, DeliveryState::Failed, code.into()).await
}

async fn settle_target_gone(
    shared: &Arc<Shared>,
    run: &Delivery,
    code: &str,
) -> Result<(), SchedulerError> {
    finish(shared, &run.run_id, DeliveryState::Failed, code.into()).await?;
    disable_gone(shared, run, code, stamp(shared.now())).await;
    Ok(())
}

pub async fn settle_delivering(shared: &Arc<Shared>) {
    let _ = dim_agent_capabilities::ProcessActivity::keep_typed(
        &shared.activity,
        &shared.ctx,
        || async {
            let _pass = shared.settling.lock().await;
            let deliveries = match runs::read(&shared.files, &shared.stop).await {
                Ok(deliveries) => deliveries,
                Err(error) => {
                    tracing::warn!(%error, "scheduler lookup pass failed");
                    return;
                }
            };
            for run in deliveries
                .iter()
                .filter(|run| run.state == DeliveryState::Delivering)
            {
                lookup_now(shared, &run.run_id).await;
            }
        },
    )
    .await;
}

enum LookupStep {
    Exhausted(Box<Delivery>),
    Attempt { run: Box<Delivery>, attempt: u32 },
    Settled,
}

async fn lookup_once(shared: &Arc<Shared>, run_id: &str) -> Result<(), SchedulerError> {
    let found = run_id.to_owned();
    let clock = shared.clock.clone();
    let step = runs::update(&shared.files, &CancellationToken::new(), move |history| {
        let Some(run) = history.iter_mut().find(|run| run.run_id == found) else {
            return Ok((false, LookupStep::Settled));
        };
        if run.state != DeliveryState::Delivering {
            return Ok((false, LookupStep::Settled));
        }
        let attempts = run.attempts.unwrap_or(0);
        if attempts >= LOOKUP_BOUND {
            run.state = DeliveryState::Lost;
            run.ended_at = Some(stamp(clock.now()));
            run.detail = LOOKUP_BUDGET_EXHAUSTED.into();
            run.validate().map_err(SchedulerError::invalid_data)?;
            return Ok((true, LookupStep::Exhausted(Box::new(run.clone()))));
        }
        run.attempts = Some(attempts + 1);
        run.validate().map_err(SchedulerError::invalid_data)?;
        Ok((
            true,
            LookupStep::Attempt {
                run: Box::new(run.clone()),
                attempt: attempts + 1,
            },
        ))
    })
    .await?;
    match step {
        LookupStep::Settled => {
            shared.deliveries.settle(run_id).await;
            Ok(())
        }
        LookupStep::Exhausted(settled) => {
            shared.notify_run(&settled);
            shared.deliveries.settle(run_id).await;
            shared.spawn(prune(shared.clone()));
            Ok(())
        }
        LookupStep::Attempt { run, attempt } => {
            let (Some(session_id), Some(branch_id)) =
                (run.session_id.clone(), run.branch_id.clone())
            else {
                return settle_lost(shared, &run.run_id, "launch_reply_unknown".into()).await;
            };
            #[cfg(feature = "testing")]
            let lookup = if shared
                .holds
                .as_ref()
                .is_some_and(|holds| holds.take_reloading_lookup())
            {
                Err(SessionsError::Reloading {
                    message: "Session reloading".into(),
                })
            } else {
                line(
                    shared.sessions.as_ref(),
                    &session_id,
                    &branch_id,
                    "lookup",
                    vec![Value::String(run.submission_id.clone())],
                )
                .await
            };
            #[cfg(not(feature = "testing"))]
            let lookup = line(
                shared.sessions.as_ref(),
                &session_id,
                &branch_id,
                "lookup",
                vec![Value::String(run.submission_id.clone())],
            )
            .await;
            let answer = match lookup {
                Ok(Some(Value::Null)) | Ok(None) => "unknown".to_owned(),
                Ok(Some(value)) => {
                    let event: AgentEvent = serde_json::from_value(value).map_err(|error| {
                        SchedulerError::invalid_data(format!(
                            "lookup reply has no inputId: {error}"
                        ))
                    })?;
                    return settle_delivered(shared, &run.run_id, &event.id).await;
                }
                Err(error) if error.target_gone() => {
                    return settle_target_gone(shared, &run, error.kind().as_str()).await;
                }
                Err(error) => error.kind().as_str().to_owned(),
            };
            if attempt >= LOOKUP_BOUND {
                return settle_lost(shared, &run.run_id, answer).await;
            }
            Ok(())
        }
    }
}

async fn settle_delivered(
    shared: &Arc<Shared>,
    run_id: &str,
    input_id: &str,
) -> Result<(), SchedulerError> {
    let target = run_id.to_owned();
    let input_id = input_id.to_owned();
    let clock = shared.clock.clone();
    let settled = runs::update(&shared.files, &CancellationToken::new(), move |history| {
        let run = history
            .iter_mut()
            .find(|run| run.run_id == target)
            .ok_or_else(|| SchedulerError::invalid_data(format!("run {target} is missing")))?;
        if run.state != DeliveryState::Delivering {
            return Ok((false, None));
        }
        run.state = DeliveryState::Delivered;
        run.input_event_id = Some(input_id);
        run.ended_at = Some(stamp(clock.now()));
        run.validate().map_err(SchedulerError::invalid_data)?;
        Ok((true, Some(run.clone())))
    })
    .await?;
    if let Some(run) = settled {
        shared.notify_run(&run);
        shared.deliveries.settle(run_id).await;
        shared.spawn(prune(shared.clone()));
    }
    Ok(())
}

async fn settle_lost(
    shared: &Arc<Shared>,
    run_id: &str,
    answer: String,
) -> Result<(), SchedulerError> {
    let target = run_id.to_owned();
    let clock = shared.clock.clone();
    let settled = runs::update(&shared.files, &CancellationToken::new(), move |history| {
        let run = history
            .iter_mut()
            .find(|run| run.run_id == target)
            .ok_or_else(|| SchedulerError::invalid_data(format!("run {target} is missing")))?;
        if run.state != DeliveryState::Delivering {
            return Ok((false, None));
        }
        run.state = DeliveryState::Lost;
        run.ended_at = Some(stamp(clock.now()));
        run.detail = answer;
        run.validate().map_err(SchedulerError::invalid_data)?;
        Ok((true, Some(run.clone())))
    })
    .await?;
    if let Some(run) = settled {
        shared.notify_run(&run);
        shared.deliveries.settle(run_id).await;
        shared.spawn(prune(shared.clone()));
    }
    Ok(())
}

async fn execute(shared: Arc<Shared>, job: Job, run: Delivery) {
    #[cfg(feature = "testing")]
    if let Some(holds) = &shared.holds {
        holds.before_launch().await;
    }
    if let Err(error) = launch_target(&shared, &job, &run).await
        && error.code() != UNLOADING
    {
        let _ = finish(
            &shared,
            &run.run_id,
            DeliveryState::Lost,
            error.message().to_owned(),
        )
        .await;
    }
}

async fn launch_target(
    shared: &Arc<Shared>,
    job: &Job,
    run: &Delivery,
) -> Result<(), SchedulerError> {
    let Some(Target::Launch {
        cwd,
        agent_id,
        model,
        reasoning_effort,
        policy,
        ..
    }) = job.effective_target()
    else {
        return Err(SchedulerError::invalid_data(
            "a launch delivery names a non-launch target",
        ));
    };
    let request = LaunchRequest {
        launch_id: None,
        agent: agent_id,
        cwd,
        model,
        reasoning_effort,
        policy: Some(requested_policy(policy)),
        starter: None,
        origin: Some(LaunchOrigin::Automation),
        title: Some(job.name.clone()),
        tools: None,
        skills: None,
        worktree: None,
    };
    let launched = match shared.sessions.launch(request).await {
        Ok(reply) => reply,
        Err(error) if error.kind() == SessionsErrorKind::Transport => {
            return finish(
                shared,
                &run.run_id,
                DeliveryState::Lost,
                "launch_reply_unknown".into(),
            )
            .await;
        }
        Err(error) => {
            return finish(
                shared,
                &run.run_id,
                DeliveryState::Failed,
                error.kind().as_str().to_owned(),
            )
            .await;
        }
    };
    let session_id = launched.session_id;
    let received = launched.policy;
    record_session(shared, &run.run_id, session_id.clone(), received).await?;
    let deadline = run
        .deadline_at
        .as_deref()
        .and_then(canonical_instant)
        .ok_or_else(|| SchedulerError::invalid_data("a launch delivery has no stop time"))?;
    let owner = shared.clone();
    let stopped = session_id.clone();
    let run_id = run.run_id.clone();
    shared.spawn(async move {
        stop_at(owner, run_id, stopped, deadline).await;
    });
    write_input(shared, job, run, &session_id).await
}

async fn write_input(
    shared: &Arc<Shared>,
    job: &Job,
    run: &Delivery,
    session_id: &str,
) -> Result<(), SchedulerError> {
    let (branch_id, mode) = match job.effective_target() {
        Some(Target::Session {
            branch_id,
            input_mode,
            ..
        }) => (branch_id, input_mode),
        Some(Target::Launch { .. }) => (ROOT_BRANCH_ID.to_owned(), InputMode::Queue),
        None => return Err(SchedulerError::invalid_data("job has no target")),
    };
    let input = InputMessageData {
        submission_id: Some(run.submission_id.clone()),
        mode: Some(mode),
        blocks: vec![InputBlock::Raw {
            text: marker(job, &run.run_id),
            key: None,
            retire: false,
        }],
        user: Some(UserInput {
            content: vec![ContentBlock::Text {
                text: job.prompt.clone(),
            }],
        }),
        ..Default::default()
    };
    let reply = lose_input_reply(
        shared,
        write_published(shared.sessions.as_ref(), session_id, &branch_id, input).await,
    );
    match reply {
        Ok((input_id, _sequence)) => settle_delivered(shared, &run.run_id, &input_id).await,
        Err(error) if error.uncertain() => {
            lookup_now(shared, &run.run_id).await;
            Ok(())
        }
        Err(error) => failed(shared, run, error.kind().as_str()).await,
    }
}

async fn lookup_now(shared: &Arc<Shared>, run_id: &str) {
    if let Err(error) = lookup_once(shared, run_id).await {
        tracing::warn!(%error, "scheduler lookup failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_deadline_beyond_the_timestamp_range_is_an_error() {
        assert!(launch_deadline(Timestamp::MAX, 1).is_err());
        let now: Timestamp = "2026-11-17T00:00:00Z".parse().unwrap();
        assert!(launch_deadline(now, u32::MAX).is_err());
    }
}
