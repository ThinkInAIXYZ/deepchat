use crate::{context::policy::check_cancel, host::*};
use dim_agent_types::{FailureChain, ModelFailureKind, ModelRequest};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

pub const MAX_ATTEMPTS: u8 = 8;
const MALFORMED_RETRIES: u8 = 1;
const BASE_DELAY: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
pub const WAIT_BUDGET: Duration = Duration::from_secs(300);
const SPENT_FAILURE_CHAIN: &str = "the failure chain's retry budget is spent";

pub trait RetryObserver {
    fn waiting(&mut self, _retry: Option<RetryWaiting<'_>>) {}
    fn retrying(&mut self) {}
    fn reduced_history_pixels(&mut self) {}
}

pub struct RetryWaiting<'a> {
    pub attempt: u8,
    pub max_attempts: u8,
    pub retry_at_ms: u64,
    pub kind: ModelFailureKind,
    pub reason: Option<&'a str>,
}

impl RetryObserver for () {}

pub type Consume<S, T> = for<'a> fn(
    ModelStream,
    &'a mut S,
    CancellationToken,
    &'a mut bool,
) -> futures_util::future::BoxFuture<'a, Result<T, HostError>>;

pub enum RecoveryContext<'a> {
    Conversation(Option<&'a FailureChain>),
    Standalone,
    SingleAttempt,
}

pub async fn invoke<S: Send + RetryObserver, T>(
    host: &ModelHost,
    request: &Arc<ModelRequest>,
    context: RecoveryContext<'_>,
    mut resolved: impl std::borrow::BorrowMut<ResolvedModelConnection> + Send,
    cancel: &CancellationToken,
    state: &mut S,
    consume: Consume<S, T>,
) -> Result<T, HostError> {
    let ResolvedModelConnection {
        connection,
        failure_policy: policy,
        recovery,
    } = resolved.borrow_mut();
    let mut recovery_state = RecoveryState::default();
    if let RecoveryContext::Conversation(Some(chain)) = context {
        recovery_state.attempts = chain.attempts;
        recovery_state.waited = Duration::from_millis(chain.waited_ms);
    }
    let mut retry_forbidden = false;
    let mut request = request.clone();
    let result = if recovery_state.attempts >= MAX_ATTEMPTS || recovery_state.waited >= WAIT_BUDGET
    {
        Err(HostError::failed(SPENT_FAILURE_CHAIN))
    } else {
        loop {
            check_cancel(cancel)?;
            recovery_state.attempts += 1;
            let attempt = cancel.child_token();
            let mut replay_safe = true;
            if let Some(authorization) = recovery
                .as_ref()
                .and_then(|owner| owner.authorize_attempt(&request, attempt.clone()))
            {
                authorization.await?;
                check_cancel(cancel)?;
            }
            let result = match host
                .0
                .invoke(request.clone(), connection.clone(), attempt.clone())
                .await
            {
                Ok(stream) => consume(stream, state, attempt.clone(), &mut replay_safe).await,
                Err(error) => Err(error),
            };
            attempt.cancel();
            let Err(error @ HostError::Failed { model, kind, .. }) = &result else {
                break result;
            };
            let forbidden = matches!(context, RecoveryContext::SingleAttempt)
                || policy
                    .as_ref()
                    .is_some_and(|policy| policy.forbids_retry(error));
            retry_forbidden = forbidden;
            let rejection = recovery
                .as_ref()
                .map_or(CredentialRejection::Unrelated, |recovery| {
                    recovery.rejection(error, recovery_state.phase)
                });
            if matches!(context, RecoveryContext::Conversation(_))
                && rejection == CredentialRejection::Unrelated
                && !forbidden
                && replay_safe
                && recovery_state.attempts < MAX_ATTEMPTS
                && may_exceed_image_limits(kind, model.as_deref())
            {
                let reduced = super::images::without_history_pixels(&request, cancel).await?;
                if !Arc::ptr_eq(&reduced, &request) {
                    request = reduced;
                    state.reduced_history_pixels();
                    state.retrying();
                    continue;
                }
            }
            let failure = model
                .as_deref()
                .map(|facts| (facts.kind, facts.reason.clone()));
            let action = recovery_state.decide(
                model.as_deref(),
                rejection,
                forbidden,
                replay_safe,
                uuid::Uuid::new_v4().as_bytes()[0],
            );
            let delay = match action {
                FailureAction::Stop => break result,
                FailureAction::SettleCredentials => {
                    check_cancel(cancel)?;
                    let settled = recovery
                        .as_ref()
                        .expect("terminal rejection has a credential owner")
                        .finish_rejected(cancel.clone())
                        .await;
                    if let Err(error) = settled {
                        break Err(error);
                    }
                    break result;
                }
                FailureAction::Retry(delay) => {
                    state.retrying();
                    delay
                }
                FailureAction::RecoverCredentials(delay) => delay,
            };
            if !delay.is_zero() {
                let (kind, reason) = failure.unwrap_or((ModelFailureKind::Unknown, None));
                state.waiting(Some(RetryWaiting {
                    attempt: recovery_state.attempts + 1,
                    max_attempts: MAX_ATTEMPTS,
                    retry_at_ms: unix_millis_now()
                        .saturating_add(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)),
                    kind,
                    reason: reason.as_deref(),
                }));
                let waiting = tokio::time::Instant::now();
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        state.waiting(None);
                        return Err(HostError::Cancelled("Model request cancelled".into()));
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
                recovery_state.waited += waiting.elapsed();
                state.waiting(None);
            }
            if let FailureAction::RecoverCredentials(_) = action {
                check_cancel(cancel)?;
                let recovered = match recovery
                    .as_ref()
                    .expect("recoverable rejection has a credential owner")
                    .recover(cancel.clone())
                    .await
                {
                    Ok(recovered) => recovered,
                    Err(error) => break Err(error),
                };
                *connection = recovered.connection;
                *recovery = Some(recovered.recovery);
                recovery_state.phase = CredentialRecoveryPhase::Recovered;
                state.retrying();
            }
        }
    };
    result.map_err(|mut error| {
        if matches!(
            &error,
            HostError::Failed {
                presentation: None,
                ..
            }
        ) {
            let display = policy
                .as_ref()
                .and_then(|policy| policy.presentation(&error));
            if let HostError::Failed { presentation, .. } = &mut error {
                *presentation = display.map(Box::new);
            }
        }
        if let HostError::Failed { message, model, .. } = &mut error {
            let facts = model
                .get_or_insert_with(|| Box::new(ModelFailureFacts::unknown(Some(message.clone()))));
            facts.attempts = recovery_state.attempts.max(1);
            facts.waited = recovery_state.waited;
            facts.retry_after_stop = recovery_state.retry_after_stop;
            facts.retry_forbidden = retry_forbidden;
        }
        error
    })
}

fn may_exceed_image_limits(kind: &HostErrorKind, model: Option<&ModelFailureFacts>) -> bool {
    if *kind == HostErrorKind::RequestTooLarge {
        return true;
    }
    let (HostErrorKind::Http { status, code }, Some(model)) = (kind, model) else {
        return false;
    };
    if !model.http_rejection || model.kind != ModelFailureKind::InvalidRequest {
        return false;
    }
    let codes = [code.as_deref(), model.provider_code.as_deref()];
    *status == Some(413)
        || codes.into_iter().flatten().any(|code| {
            matches!(
                code,
                "too_many_images" | "request_too_large" | "request_too_large_error"
            )
        })
        || (*status == Some(400)
            && codes
                .into_iter()
                .flatten()
                .all(|code| matches!(code, "invalid_request_error" | "invalid_argument")))
}

#[derive(Default)]
struct RecoveryState {
    pub attempts: u8,
    pub malformed: u8,
    pub backoffs: u8,
    pub waited: Duration,
    pub retry_after_stop: Option<Duration>,
    pub phase: CredentialRecoveryPhase,
}

enum FailureAction {
    Stop,
    SettleCredentials,
    Retry(Duration),
    RecoverCredentials(Duration),
}

impl RecoveryState {
    pub fn decide(
        &mut self,
        facts: Option<&ModelFailureFacts>,
        rejection: CredentialRejection,
        forbidden: bool,
        replay_safe: bool,
        jitter: u8,
    ) -> FailureAction {
        if rejection == CredentialRejection::Terminal {
            return FailureAction::SettleCredentials;
        }
        if forbidden || !replay_safe || self.attempts >= MAX_ATTEMPTS {
            return FailureAction::Stop;
        }
        let recovering = rejection == CredentialRejection::Recoverable;
        if recovering {
            if self.phase == CredentialRecoveryPhase::Recovered {
                return FailureAction::Stop;
            }
            return FailureAction::RecoverCredentials(Duration::ZERO);
        }
        let Some(facts) = facts else {
            return FailureAction::Stop;
        };
        if !facts.kind.retried() {
            return FailureAction::Stop;
        }
        if facts.kind == ModelFailureKind::MalformedResponse {
            if self.malformed >= MALFORMED_RETRIES {
                return FailureAction::Stop;
            }
            self.malformed += 1;
        }
        let retry = self.backoffs.saturating_add(1);
        let delay = facts.retry_after.unwrap_or_else(|| backoff(retry, jitter));
        if delay > WAIT_BUDGET.saturating_sub(self.waited) {
            if facts.retry_after.is_some() {
                self.retry_after_stop = facts.retry_after;
            }
            return FailureAction::Stop;
        }
        self.backoffs = retry;
        FailureAction::Retry(delay)
    }
}

fn backoff(retry: u8, jitter: u8) -> Duration {
    let exponent = u32::from(retry.saturating_sub(1)).min(6);
    let nominal = BASE_DELAY.saturating_mul(1u32 << exponent).min(MAX_BACKOFF);
    let jitter = 0.8 + 0.2 * f64::from(jitter) / 255.0;
    Duration::from_secs_f64(nominal.as_secs_f64() * jitter)
}

fn unix_millis_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}
