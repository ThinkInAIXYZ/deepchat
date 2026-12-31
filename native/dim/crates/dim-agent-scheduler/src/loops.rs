use crate::{
    document::{MAX_PROMPT_BYTES, canonical_instant, format_instant},
    methods::Shared,
    runs::SchedulerError,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use dim_agent_capabilities::{
    CallRequest, Sessions, SessionsError,
    file_storage::plugin_files::{PluginFileError, PluginFiles, WithLock, WithLockChange},
};
use dim_agent_capabilities::{
    agent_loop::input_queue::{PendingReply, PendingRequest},
    host::session_broadcast::{SessionNotice, notify},
};
use dim_agent_types::{
    AgentEvent, ContentBlock, InputBlock, InputMessageData, InputMode, UserInput, markup::escaped,
};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const LOOPS_FILE: &str = "scheduler/loops.json";
const FORMAT_VERSION: u32 = 1;
pub const MAX_LOOPS_PER_SESSION: usize = 8;
pub const MIN_EVERY_SECONDS: u64 = 60;
pub const MAX_EVERY_SECONDS: u64 = 7 * 24 * 60 * 60;
pub const MIN_NEXT_SECONDS: i64 = 60;
pub const MAX_NEXT_SECONDS: i64 = 3600;
const DEFAULT_LIST_LIMIT: u32 = 50;
const MAX_LIST_LIMIT: u32 = 200;
const RETENTION_AFTER_TERMINAL: SignedDuration = SignedDuration::from_hours(7 * 24);
const LIFETIME: SignedDuration = SignedDuration::from_hours(7 * 24);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopState {
    Running,
    Waiting,
    Stopped,
    Expired,
}

impl LoopState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Stopped => "stopped",
            Self::Expired => "expired",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Expired)
    }

    pub fn is_live(self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cadence {
    SelfPaced,
    Every { every_seconds: u64, anchor: String },
}

impl Cadence {
    pub fn every_seconds(&self) -> Option<u64> {
        match self {
            Self::SelfPaced => None,
            Self::Every { every_seconds, .. } => Some(*every_seconds),
        }
    }

    pub fn next_window_at(&self, now: Timestamp) -> Option<Timestamp> {
        let Self::Every {
            every_seconds,
            anchor,
        } = self
        else {
            return None;
        };
        let anchor = canonical_instant(anchor)?;
        if now < anchor {
            return Some(anchor);
        }
        let step_ms = i64::try_from(*every_seconds).ok()?.checked_mul(1_000)?;
        let elapsed_ms = i64::try_from(now.duration_since(anchor).as_millis()).ok()?;
        let windows = elapsed_ms.checked_div(step_ms)?.checked_add(1)?;
        anchor
            .checked_add(SignedDuration::from_millis(step_ms.checked_mul(windows)?))
            .ok()
    }
}

pub fn fixed_seconds(seconds: u64) -> Result<u64, String> {
    let whole = seconds / 60;
    let rounded = if seconds.is_multiple_of(60) {
        whole * 60
    } else {
        (whole + 1) * 60
    };
    if !(MIN_EVERY_SECONDS..=MAX_EVERY_SECONDS).contains(&rounded) {
        return Err(format!(
            "every_seconds must be at least {MIN_EVERY_SECONDS} and at most {MAX_EVERY_SECONDS}"
        ));
    }
    Ok(rounded)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loop {
    pub loop_id: String,
    pub session_id: String,
    pub branch_id: String,
    pub prompt: String,
    pub cadence: Cadence,
    pub state: LoopState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at: Option<String>,
    pub round: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivering_round: Option<u64>,
    pub expires_at: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_input_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_round_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<String>,
}

impl Loop {
    pub fn validate(&self) -> Result<(), String> {
        let timestamp = |text: &str| canonical_instant(text).is_some();
        if self.loop_id.is_empty()
            || self.session_id.is_empty()
            || self.branch_id.is_empty()
            || self.prompt.is_empty()
            || self.prompt.len() > MAX_PROMPT_BYTES
        {
            return Err(format!(
                "loop {} has an empty field or an oversized prompt",
                self.loop_id
            ));
        }
        if !timestamp(&self.expires_at) || !timestamp(&self.created_at) {
            return Err(format!(
                "loop {} has a non-canonical timestamp",
                self.loop_id
            ));
        }
        if self.settled_at.is_some() != self.state.is_terminal() {
            return Err(format!("loop {} is inconsistent", self.loop_id));
        }
        if self.state.is_terminal() && self.next_at.is_some() {
            return Err(format!(
                "loop {} is terminal but holds a next_at",
                self.loop_id
            ));
        }
        if self.state == LoopState::Waiting && self.next_at.is_some() {
            return Err(format!(
                "loop {} is waiting but holds a next_at",
                self.loop_id
            ));
        }
        if self.state == LoopState::Running
            && self.next_at.is_none()
            && self.delivering_round.is_none()
        {
            return Err(format!("loop {} runs without a next_at", self.loop_id));
        }
        if self.round == 0 {
            return Err(format!("loop {} has a zero round", self.loop_id));
        }
        if let Cadence::Every {
            every_seconds,
            anchor,
        } = &self.cadence
        {
            if !(MIN_EVERY_SECONDS..=MAX_EVERY_SECONDS).contains(every_seconds) {
                return Err(format!(
                    "loop {} has an out-of-range every_seconds",
                    self.loop_id
                ));
            }
            if !timestamp(anchor) {
                return Err(format!("loop {} has a non-canonical anchor", self.loop_id));
            }
        }
        for (name, text) in [
            ("next_at", self.next_at.as_deref()),
            ("last_round_at", self.last_round_at.as_deref()),
            ("settled_at", self.settled_at.as_deref()),
        ] {
            if let Some(text) = text
                && !timestamp(text)
            {
                return Err(format!("loop {} has a non-canonical {name}", self.loop_id));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LoopFile {
    version: u32,
    loops: Vec<Loop>,
}

fn decode(text: Option<&str>) -> Result<Vec<Loop>, SchedulerError> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let file: LoopFile = serde_json::from_str(text)
        .map_err(|error| SchedulerError::invalid_data(format!("loops.json: {error}")))?;
    if file.version != FORMAT_VERSION {
        return Err(SchedulerError::invalid_data(format!(
            "loops.json has unknown version {}",
            file.version
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for record in &file.loops {
        if !seen.insert(record.loop_id.as_str()) {
            return Err(SchedulerError::invalid_data(format!(
                "loops.json repeats loop {}",
                record.loop_id
            )));
        }
        record.validate().map_err(SchedulerError::invalid_data)?;
    }
    Ok(file.loops)
}

fn encode(loops: Vec<Loop>) -> String {
    serde_json::to_string(&LoopFile {
        version: FORMAT_VERSION,
        loops,
    })
    .expect("loop records contain only serializable fields")
}

pub async fn read(
    files: &PluginFiles,
    cancel: &CancellationToken,
) -> Result<Vec<Loop>, SchedulerError> {
    let value = PluginFiles::with_lock_with_cancel(
        files,
        cancel,
        WithLock {
            name: LOOPS_FILE.into(),
        },
        move |current| {
            Box::pin(async move {
                match decode(current.as_deref()) {
                    Ok(loops) => Ok(Some(WithLockChange {
                        text: None,
                        value: serde_json::to_value(loops)
                            .map_err(|error| PluginFileError::Io(error.to_string()))?,
                    })),
                    Err(error) => Err(PluginFileError::Rejected {
                        reason: error.stored_reason().into(),
                        message: error.message().to_owned(),
                    }),
                }
            })
        },
    )
    .await
    .map_err(scheduler_error)?;
    serde_json::from_value(value).map_err(|error| SchedulerError::invalid_data(error.to_string()))
}

fn scheduler_error(error: PluginFileError) -> SchedulerError {
    match error {
        PluginFileError::Rejected { reason, message } => {
            SchedulerError::from_stored(&reason, message)
        }
        PluginFileError::Cancelled => SchedulerError::cancelled("the loop operation was cancelled"),
        PluginFileError::InvalidData => {
            SchedulerError::invalid_data("the loop records are not a version 1 record")
        }
        other => SchedulerError::invalid_data(other.to_string()),
    }
}

async fn update<R: Send + 'static>(
    files: &PluginFiles,
    cancel: &CancellationToken,
    change: impl FnOnce(&mut Vec<Loop>) -> Result<(bool, R), SchedulerError> + Send + 'static,
) -> Result<R, SchedulerError> {
    let result: std::sync::Arc<std::sync::Mutex<Option<R>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = result.clone();
    let change = std::sync::Arc::new(std::sync::Mutex::new(Some(change)));
    PluginFiles::with_lock_with_cancel(
        files,
        cancel,
        WithLock {
            name: LOOPS_FILE.into(),
        },
        move |current| {
            let slot = slot.clone();
            let change = change.lock().unwrap().take().expect("one loop change");
            Box::pin(async move {
                let mut loops = match decode(current.as_deref()) {
                    Ok(loops) => loops,
                    Err(error) => {
                        return Err(PluginFileError::Rejected {
                            reason: error.stored_reason().into(),
                            message: error.message().to_owned(),
                        });
                    }
                };
                let (text, value) = match change(&mut loops) {
                    Ok((true, value)) => (Some(encode(loops)), value),
                    Ok((false, value)) => (None, value),
                    Err(error) => {
                        return Err(PluginFileError::Rejected {
                            reason: error.stored_reason().into(),
                            message: error.message().to_owned(),
                        });
                    }
                };
                *slot.lock().unwrap() = Some(value);
                Ok(Some(WithLockChange {
                    text,
                    value: serde_json::Value::Null,
                }))
            })
        },
    )
    .await
    .map_err(scheduler_error)?;
    Ok(result
        .lock()
        .unwrap()
        .take()
        .expect("one loop change value"))
}

fn stamp(instant: Timestamp) -> String {
    format_instant(instant)
}

pub fn clamp_next(seconds: i64) -> i64 {
    seconds.clamp(MIN_NEXT_SECONDS, MAX_NEXT_SECONDS)
}

pub fn marker(loop_id: &str, round: u64) -> String {
    format!(
        "<dim-scheduler kind=\"loop\" loop=\"{}\" round=\"{round}\"></dim-scheduler>",
        escaped(loop_id)
    )
}

pub struct StartRequest {
    pub session_id: String,
    pub branch_id: String,
    pub prompt: String,
    pub every_seconds: Option<u64>,
    pub first_delay_seconds: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoopNotice<'a> {
    branch_id: &'a str,
    loop_id: &'a str,
    state: &'a str,
    round: u64,
    next_at: Option<&'a str>,
}

pub struct Loops {
    pub(crate) shared: Arc<Shared>,
}

impl Loops {
    fn notice(&self, record: &Loop) {
        let payload = LoopNotice {
            branch_id: &record.branch_id,
            loop_id: &record.loop_id,
            state: record.state.name(),
            round: record.round,
            next_at: record.next_at.as_deref(),
        };
        notify(
            &self.shared.ctx,
            &record.session_id,
            SessionNotice {
                source: "Scheduler".into(),
                kind: "loop".into(),
                data: serde_json::to_value(payload).expect("loop notice serializes"),
            },
        );
    }

    pub async fn start(&self, request: StartRequest) -> Result<Loop, SchedulerError> {
        dim_agent_capabilities::ProcessActivity::keep_typed(
            &self.shared.activity,
            &self.shared.ctx,
            || self.start_inner(request),
        )
        .await
        .map_err(crate::methods::admission_error)?
    }

    async fn start_inner(&self, request: StartRequest) -> Result<Loop, SchedulerError> {
        #[cfg(feature = "testing")]
        if let Some(holds) = &self.shared.holds {
            holds.loop_start.notify_one();
        }
        let _hold = self.shared.loops.lock().await;
        let now = self.shared.now();
        let first_at = match request.first_delay_seconds {
            Some(delay) => now + SignedDuration::from_secs(clamp_next(delay)),
            None => now,
        };
        let cadence = match request.every_seconds {
            Some(seconds) => Cadence::Every {
                every_seconds: fixed_seconds(seconds).map_err(SchedulerError::loop_invalid)?,
                anchor: stamp(first_at),
            },
            None => Cadence::SelfPaced,
        };
        let record = Loop {
            loop_id: uuid::Uuid::new_v4().to_string(),
            session_id: request.session_id,
            branch_id: request.branch_id,
            prompt: request.prompt,
            cadence,
            state: LoopState::Running,
            next_at: Some(stamp(first_at)),
            round: 1,
            delivering_round: None,
            expires_at: stamp(now + LIFETIME),
            created_at: stamp(now),
            last_round_at: None,
            last_input_id: None,
            stopped_reason: None,
            settled_at: None,
        };
        record.validate().map_err(SchedulerError::invalid_data)?;
        let created = record.clone();
        let cancel = CancellationToken::new();
        let stored = update(&self.shared.files, &cancel, move |loops| {
            let live = loops
                .iter()
                .filter(|item| item.session_id == created.session_id && item.state.is_live())
                .count();
            if live >= MAX_LOOPS_PER_SESSION {
                return Err(SchedulerError::loop_limit(format!(
                    "a Session holds at most {MAX_LOOPS_PER_SESSION} loops"
                )));
            }
            loops.push(created);
            Ok((true, record))
        })
        .await?;
        self.note_live(&read(&self.shared.files, &cancel).await?);
        self.notice(&stored);
        Ok(stored)
    }

    pub async fn next(
        &self,
        session_id: &str,
        loop_id: &str,
        delay_seconds: i64,
    ) -> Result<Loop, SchedulerError> {
        dim_agent_capabilities::ProcessActivity::keep_typed(
            &self.shared.activity,
            &self.shared.ctx,
            || async {
                let at = self.shared.now() + SignedDuration::from_secs(clamp_next(delay_seconds));
                let (record, _) = self
                    .change(session_id, loop_id, move |record| {
                        if !record.state.is_live() {
                            return Ok((false, false));
                        }
                        record.state = LoopState::Running;
                        record.next_at = Some(stamp(at));
                        record.delivering_round = None;
                        record.last_input_id = None;
                        Ok((true, true))
                    })
                    .await?;
                Ok(record)
            },
        )
        .await
        .map_err(crate::methods::admission_error)?
    }

    pub async fn stop(
        &self,
        session_id: &str,
        loop_id: &str,
    ) -> Result<(Loop, bool), SchedulerError> {
        dim_agent_capabilities::ProcessActivity::keep_typed(
            &self.shared.activity,
            &self.shared.ctx,
            || async {
                let clock = self.shared.clock.clone();
                let (record, settled) = self
                    .change(session_id, loop_id, move |record| {
                        if record.state.is_terminal() {
                            return Ok((false, false));
                        }
                        record.state = LoopState::Stopped;
                        record.next_at = None;
                        record.delivering_round = None;
                        record.settled_at = Some(stamp(clock.now()));
                        Ok((true, true))
                    })
                    .await?;
                Ok((record, settled))
            },
        )
        .await
        .map_err(crate::methods::admission_error)?
    }

    pub async fn list(
        &self,
        session_id: &str,
        branch_id: &str,
    ) -> Result<Vec<Loop>, SchedulerError> {
        let mut own: Vec<Loop> = read(&self.shared.files, &self.shared.stop)
            .await?
            .into_iter()
            .filter(|record| record.session_id == session_id && record.branch_id == branch_id)
            .collect();
        own.sort_by(compare_newest_first);
        Ok(own)
    }

    pub(crate) async fn list_all(
        &self,
        cursor: Option<&str>,
        limit: Option<u32>,
        live_only: bool,
        cancel: &CancellationToken,
    ) -> Result<LoopPage, SchedulerError> {
        let limit = limit.unwrap_or(DEFAULT_LIST_LIMIT);
        if !(1..=MAX_LIST_LIMIT).contains(&limit) {
            return Err(SchedulerError::loop_invalid(format!(
                "limit must be between 1 and {MAX_LIST_LIMIT}"
            )));
        }
        let cursor = cursor.map(LoopCursor::decode).transpose()?;
        let limit = limit as usize;
        let mut records: Vec<Loop> = read(&self.shared.files, cancel)
            .await?
            .into_iter()
            .filter(|record| !live_only || record.state.is_live())
            .filter(|record| cursor.as_ref().is_none_or(|after| after.allows(record)))
            .collect();
        records.sort_by(compare_newest_first);
        let has_more = records.len() > limit;
        records.truncate(limit);
        let next_cursor = has_more.then(|| {
            LoopCursor::encode(records.last().expect("non-empty page when more rows exist"))
        });
        Ok(LoopPage {
            loops: records,
            next_cursor,
        })
    }

    async fn change<R, F>(
        &self,
        session_id: &str,
        loop_id: &str,
        change: F,
    ) -> Result<(Loop, R), SchedulerError>
    where
        F: FnOnce(&mut Loop) -> Result<(bool, R), SchedulerError> + Send + 'static,
        R: Send + 'static,
    {
        let _hold = self.shared.loops.lock().await;
        let clock = self.shared.clock.clone();
        let session_id = session_id.to_owned();
        let loop_id = loop_id.to_owned();
        let cancel = CancellationToken::new();
        let (record, answer, changed) = update(&self.shared.files, &cancel, move |loops| {
            let Some(record) = loops
                .iter_mut()
                .find(|record| record.loop_id == loop_id && record.session_id == session_id)
            else {
                return Err(SchedulerError::loop_not_found(format!("no loop {loop_id}")));
            };
            let (changed, answer) = change(record)?;
            if record.state.is_terminal() && record.settled_at.is_none() {
                record.settled_at = Some(stamp(clock.now()));
            }
            record.validate().map_err(SchedulerError::invalid_data)?;
            let snapshot = record.clone();
            let changed = changed || snapshot.state.is_terminal();
            Ok((changed, (snapshot, answer, changed)))
        })
        .await?;
        if changed {
            self.note_live(&read(&self.shared.files, &cancel).await?);
            self.notice(&record);
        }
        Ok((record, answer))
    }
}

impl Loops {
    pub(crate) fn note_live(&self, records: &[Loop]) {
        let live = records.iter().any(|record| record.state.is_live());
        self.shared
            .live_loops
            .store(live, std::sync::atomic::Ordering::Release);
    }

    fn any_live(&self) -> bool {
        self.shared
            .live_loops
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

struct Change {
    loop_id: String,
    state: Option<LoopState>,
    stopped_reason: Option<Option<String>>,
    next_at: Option<Option<String>>,
    delivering_round: Option<Option<u64>>,
    last_round_at: Option<Option<String>>,
    last_input_id: Option<Option<String>>,
    round: Option<u64>,
}

impl Change {
    fn delivered(record: &Loop, round: u64, input_id: Option<String>, now: Timestamp) -> Self {
        let done = round.saturating_add(1);
        let next_at = record.cadence.next_window_at(now);
        let state = if next_at.is_some() {
            LoopState::Running
        } else {
            LoopState::Waiting
        };
        Self {
            loop_id: record.loop_id.clone(),
            state: Some(state),
            stopped_reason: None,
            next_at: Some(next_at.map(stamp)),
            delivering_round: Some(None),
            last_round_at: Some(Some(stamp(now))),
            last_input_id: Some(input_id),
            round: Some(done),
        }
    }

    fn settle(loop_id: &str, state: LoopState, reason: Option<String>) -> Self {
        Self {
            loop_id: loop_id.to_owned(),
            state: Some(state),
            stopped_reason: reason.map(Some),
            next_at: Some(None),
            delivering_round: Some(None),
            last_round_at: None,
            last_input_id: Some(None),
            round: None,
        }
    }

    fn apply(self, record: &mut Loop, now: Timestamp) {
        if let Some(state) = self.state {
            record.state = state;
        }
        if let Some(reason) = self.stopped_reason {
            record.stopped_reason = reason;
        }
        if let Some(next_at) = self.next_at {
            record.next_at = next_at;
        }
        if let Some(round) = self.delivering_round {
            record.delivering_round = round;
        }
        if let Some(round) = self.round {
            record.round = round;
        }
        if let Some(last) = self.last_round_at {
            record.last_round_at = last;
        }
        if let Some(input) = self.last_input_id {
            record.last_input_id = input;
        }
        if record.state.is_terminal() && record.settled_at.is_none() {
            record.settled_at = Some(stamp(now));
        }
    }
}

enum Pending {
    Held,
    Consumed,
    Unknown,
    Gone(String),
}

async fn pending(service: &Sessions, record: &Loop, input_id: &str) -> Pending {
    let request = PendingRequest {
        input_id: input_id.to_owned(),
        published_cutoff: None,
    };
    match service
        .call(CallRequest::line(
            &record.session_id,
            &record.branch_id,
            "inputQueue",
            "pending",
            vec![serde_json::to_value(&request).expect("pending request serializes")],
        ))
        .await
    {
        Ok(Some(value)) => match serde_json::from_value::<PendingReply>(value) {
            Ok(reply) if reply.pending => Pending::Held,
            Ok(_) => Pending::Consumed,
            Err(_) => Pending::Unknown,
        },
        Ok(None) => Pending::Unknown,
        Err(error) if error.target_gone() => Pending::Gone(error.kind().as_str().to_owned()),
        Err(_) => Pending::Unknown,
    }
}

fn submission(loop_id: &str, round: u64) -> String {
    format!("loop:{loop_id}:{round}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lookup {
    Settled,
    NextTick,
    NextMinute,
}

pub(crate) fn retry_for(answer: &Result<Option<Value>, SessionsError>) -> Lookup {
    match answer {
        Err(error) if error.uncertain() => Lookup::NextTick,
        Err(error) if error.target_gone() => Lookup::Settled,
        Err(_) => Lookup::NextMinute,
        Ok(_) => Lookup::Settled,
    }
}

fn merge(left: Lookup, right: Lookup) -> Lookup {
    match (left, right) {
        (Lookup::NextTick, _) | (_, Lookup::NextTick) => Lookup::NextTick,
        (Lookup::NextMinute, _) | (_, Lookup::NextMinute) => Lookup::NextMinute,
        _ => Lookup::Settled,
    }
}

impl Loops {
    pub(crate) async fn evaluate(&self) -> Result<(), SchedulerError> {
        if !self.any_live() {
            return Ok(());
        }
        dim_agent_capabilities::ProcessActivity::keep_typed(
            &self.shared.activity,
            &self.shared.ctx,
            || self.evaluate_inner(),
        )
        .await
        .unwrap_or(Ok(()))
    }

    async fn evaluate_inner(&self) -> Result<(), SchedulerError> {
        let _hold = self.shared.loops.lock().await;
        let now = self.shared.now();
        let snapshot = read(&self.shared.files, &self.shared.stop).await?;
        let retention_cut = now - RETENTION_AFTER_TERMINAL;

        let mut changes: Vec<Change> = Vec::new();
        let mut due: Vec<Loop> = Vec::new();
        for record in &snapshot {
            if record.state.is_terminal() {
                continue;
            }
            let expired = canonical_instant(&record.expires_at).is_some_and(|at| at <= now);
            if expired {
                changes.push(Change::settle(&record.loop_id, LoopState::Expired, None));
                continue;
            }
            if record.state != LoopState::Running {
                continue;
            }
            let Some(next_at) = record.next_at.as_deref().and_then(canonical_instant) else {
                continue;
            };
            if next_at <= now {
                due.push(record.clone());
            }
        }
        due.sort_by(|a, b| a.next_at.cmp(&b.next_at).then(a.loop_id.cmp(&b.loop_id)));

        for record in due {
            let round = record.round;
            if record.cadence.every_seconds().is_some()
                && let Some(input_id) = record.last_input_id.clone()
            {
                match pending(self.shared.sessions.as_ref(), &record, &input_id).await {
                    Pending::Held => {
                        let next = record.cadence.next_window_at(now);
                        changes.push(Change {
                            loop_id: record.loop_id.clone(),
                            state: None,
                            stopped_reason: None,
                            next_at: Some(next.map(stamp)),
                            delivering_round: None,
                            last_round_at: None,
                            last_input_id: None,
                            round: None,
                        });
                        continue;
                    }
                    Pending::Unknown => {
                        let next = record.cadence.next_window_at(now);
                        changes.push(Change {
                            loop_id: record.loop_id.clone(),
                            state: None,
                            stopped_reason: None,
                            next_at: Some(next.map(stamp)),
                            delivering_round: None,
                            last_round_at: None,
                            last_input_id: None,
                            round: None,
                        });
                        continue;
                    }
                    Pending::Gone(code) => {
                        changes.push(Change::settle(
                            &record.loop_id,
                            LoopState::Stopped,
                            Some(code),
                        ));
                        continue;
                    }
                    Pending::Consumed => {}
                }
            }
            let marked = update(&self.shared.files, &self.shared.stop, {
                let loop_id = record.loop_id.clone();
                move |loops| {
                    let Some(item) = loops.iter_mut().find(|item| item.loop_id == loop_id) else {
                        return Ok((false, ()));
                    };
                    let open = item.delivering_round.is_none()
                        && item.round == round
                        && item.state.is_live();
                    if !open {
                        return Ok((false, ()));
                    }
                    item.delivering_round = Some(round);
                    Ok((true, ()))
                }
            })
            .await;
            if marked.is_err() {
                continue;
            }
            let input = InputMessageData {
                submission_id: Some(submission(&record.loop_id, round)),
                mode: Some(InputMode::Queue),
                blocks: vec![InputBlock::Raw {
                    text: marker(&record.loop_id, round),
                    key: None,
                    retire: false,
                }],
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: record.prompt.clone(),
                    }],
                }),
                ..Default::default()
            };
            match crate::engine::write_published(
                self.shared.sessions.as_ref(),
                &record.session_id,
                &record.branch_id,
                input,
            )
            .await
            {
                Ok((input_id, _sequence)) => {
                    changes.push(Change::delivered(&record, round, Some(input_id), now));
                }
                Err(error) if error.target_gone() => changes.push(Change::settle(
                    &record.loop_id,
                    LoopState::Stopped,
                    Some(error.kind().as_str().to_owned()),
                )),
                Err(_) => {}
            }
        }

        let prune: Vec<String> = snapshot
            .iter()
            .filter(|record| record.state.is_terminal())
            .filter(|record| {
                record
                    .settled_at
                    .as_deref()
                    .and_then(canonical_instant)
                    .is_some_and(|at| at <= retention_cut)
            })
            .map(|record| record.loop_id.clone())
            .collect();
        self.settle(changes, prune).await
    }

    pub(crate) async fn settle_delivering(&self) -> Result<Lookup, SchedulerError> {
        if !self.any_live() {
            return Ok(Lookup::Settled);
        }
        dim_agent_capabilities::ProcessActivity::keep_typed(
            &self.shared.activity,
            &self.shared.ctx,
            || self.settle_delivering_inner(),
        )
        .await
        .unwrap_or(Ok(Lookup::NextTick))
    }

    async fn settle_delivering_inner(&self) -> Result<Lookup, SchedulerError> {
        let _hold = self.shared.loops.lock().await;
        let now = self.shared.now();
        let snapshot = read(&self.shared.files, &self.shared.stop).await?;
        let mut changes: Vec<Change> = Vec::new();
        let mut cadence = Lookup::Settled;
        for record in snapshot
            .iter()
            .filter(|record| record.delivering_round.is_some())
        {
            let Some(round) = record.delivering_round else {
                continue;
            };
            let submission_id = submission(&record.loop_id, round);
            #[cfg(feature = "testing")]
            let answer = if self
                .shared
                .holds
                .as_ref()
                .is_some_and(|holds| holds.take_lookup_failure())
            {
                Err(SessionsError::Routed {
                    name: "BridgeError".into(),
                    owner_code: None,
                    message: "lookup reply lost".into(),
                    data: None,
                    retryable: false,
                })
            } else {
                crate::engine::line(
                    self.shared.sessions.as_ref(),
                    &record.session_id,
                    &record.branch_id,
                    "lookup",
                    vec![Value::String(submission_id)],
                )
                .await
            };
            #[cfg(not(feature = "testing"))]
            let answer = crate::engine::line(
                self.shared.sessions.as_ref(),
                &record.session_id,
                &record.branch_id,
                "lookup",
                vec![Value::String(submission_id)],
            )
            .await;
            let retry = retry_for(&answer);
            if retry != Lookup::Settled {
                cadence = merge(cadence, retry);
            }
            match answer {
                Ok(Some(Value::Null)) => {
                    changes.push(Change {
                        loop_id: record.loop_id.clone(),
                        state: None,
                        stopped_reason: None,
                        next_at: None,
                        delivering_round: Some(None),
                        last_round_at: None,
                        last_input_id: None,
                        round: None,
                    });
                }
                Ok(Some(value)) => match serde_json::from_value::<AgentEvent>(value) {
                    Ok(event) => {
                        changes.push(Change::delivered(record, round, Some(event.id), now));
                    }
                    Err(_) => {
                        changes.push(Change {
                            loop_id: record.loop_id.clone(),
                            state: None,
                            stopped_reason: None,
                            next_at: None,
                            delivering_round: Some(None),
                            last_round_at: None,
                            last_input_id: None,
                            round: None,
                        });
                    }
                },
                Ok(None) => {}
                Err(error) if error.target_gone() => changes.push(Change::settle(
                    &record.loop_id,
                    LoopState::Stopped,
                    Some(error.kind().as_str().to_owned()),
                )),
                Err(error) => {
                    let code = error.kind().as_str();
                    if retry == Lookup::NextTick {
                        tracing::debug!(
                            loop_id = %record.loop_id,
                            round,
                            %code,
                            %error,
                            "scheduler loop lookup left the round unsettled"
                        );
                    } else {
                        tracing::warn!(
                            loop_id = %record.loop_id,
                            round,
                            %code,
                            %error,
                            "scheduler loop lookup left the round unsettled"
                        );
                    }
                }
            }
        }
        self.settle(changes, Vec::new()).await?;
        Ok(cadence)
    }

    async fn settle(&self, changes: Vec<Change>, prune: Vec<String>) -> Result<(), SchedulerError> {
        if changes.is_empty() && prune.is_empty() {
            return Ok(());
        }
        let clock = self.shared.clock.clone();
        let cancel = CancellationToken::new();
        let announced = update(&self.shared.files, &cancel, move |loops| {
            let mut touched: Vec<Loop> = Vec::new();
            for change in changes {
                let Some(record) = loops
                    .iter_mut()
                    .find(|record| record.loop_id == change.loop_id)
                else {
                    continue;
                };
                change.apply(record, clock.now());
                record.validate().map_err(SchedulerError::invalid_data)?;
                touched.push(record.clone());
            }
            loops.retain(|record| !prune.contains(&record.loop_id));
            Ok((!touched.is_empty() || !prune.is_empty(), touched))
        })
        .await?;
        let live = read(&self.shared.files, &cancel).await?;
        self.note_live(&live);
        for record in announced {
            self.notice(&record);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoopPage {
    pub(crate) loops: Vec<Loop>,
    pub(crate) next_cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LoopCursor {
    created_at: String,
    loop_id: String,
}

impl LoopCursor {
    fn encode(record: &Loop) -> String {
        let cursor = Self {
            created_at: record.created_at.clone(),
            loop_id: record.loop_id.clone(),
        };
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor).expect("loop cursor serializes"))
    }

    fn decode(token: &str) -> Result<Self, SchedulerError> {
        let invalid = || SchedulerError::loop_invalid("invalid loop cursor");
        let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| invalid())?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if canonical_instant(&cursor.created_at).is_none() || cursor.loop_id.is_empty() {
            return Err(invalid());
        }
        Ok(cursor)
    }

    fn allows(&self, record: &Loop) -> bool {
        record.created_at.as_str() < self.created_at.as_str()
            || (record.created_at == self.created_at && record.loop_id < self.loop_id)
    }
}

fn compare_newest_first(a: &Loop, b: &Loop) -> std::cmp::Ordering {
    b.created_at
        .cmp(&a.created_at)
        .then_with(|| b.loop_id.cmp(&a.loop_id))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoopView {
    loop_id: String,
    session_id: String,
    branch_id: String,
    state: LoopState,
    round: u64,
    prompt: String,
    created_at: String,
    next_at: Option<String>,
    last_round_at: Option<String>,
    expires_at: String,
    stopped_reason: Option<String>,
    settled_at: Option<String>,
}

pub(crate) fn wire_loop(record: &Loop) -> LoopView {
    LoopView {
        loop_id: record.loop_id.clone(),
        session_id: record.session_id.clone(),
        branch_id: record.branch_id.clone(),
        state: record.state,
        round: record.round,
        prompt: record.prompt.clone(),
        created_at: record.created_at.clone(),
        next_at: record.next_at.clone(),
        last_round_at: record.last_round_at.clone(),
        expires_at: record.expires_at.clone(),
        stopped_reason: record.stopped_reason.clone(),
        settled_at: record.settled_at.clone(),
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    #[test]
    fn business_codes_survive_the_store_rejection() {
        for code in ["loop_limit", "loop_not_found"] {
            let error = scheduler_error(PluginFileError::Rejected {
                reason: code.into(),
                message: "business refusal".into(),
            });
            assert_eq!(error.code(), code);
        }
    }
}
