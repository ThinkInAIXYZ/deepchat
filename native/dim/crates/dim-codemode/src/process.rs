use crate::{
    branch::CodeModeBranchPlugin, config::CodeModeConfig, memory::SharedMemoryBudget,
    session::CodeModeSessionPlugin,
};
use dim_agent_runtime::{
    CancelledFn, Names, PartRegistry, PartScope, PublicService, call_until_cancelled,
};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum CodeModeSlotsError {
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    #[serde(rename_all = "camelCase")]
    WorkFailed {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause_data: Option<serde_json::Value>,
    },
}

impl From<rutis::host::CallError> for CodeModeSlotsError {
    fn from(error: rutis::host::CallError) -> Self {
        if let Some(remote) = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
        {
            return match remote {
                rutis_bridge::session::Error::Remote { message, .. } => Self::WorkFailed {
                    message: message.clone(),
                    cause_code: remote.code().map(str::to_owned),
                    cause_data: remote.data(),
                },
                other => Self::WorkFailed {
                    message: other.to_string(),
                    cause_code: other.code().map(str::to_owned),
                    cause_data: other.data(),
                },
            };
        }
        Self::WorkFailed {
            message: error.to_string(),
            cause_code: None,
            cause_data: None,
        }
    }
}

struct PendingWait<'a> {
    session_id: Option<&'a str>,
    scope: &'static str,
    started: tokio::time::Instant,
    settled: bool,
}

impl PendingWait<'_> {
    fn settle(&mut self, outcome: &'static str) {
        self.settled = true;
        log_wait(
            self.session_id,
            self.scope,
            self.started.elapsed().as_millis(),
            outcome,
        );
    }
}

impl Drop for PendingWait<'_> {
    fn drop(&mut self) {
        if !self.settled {
            log_wait(
                self.session_id,
                self.scope,
                self.started.elapsed().as_millis(),
                "dropped",
            );
        }
    }
}

fn log_wait(session_id: Option<&str>, scope: &'static str, waited_ms: u128, outcome: &'static str) {
    let session_id = session_id.unwrap_or("unscoped");
    tracing::warn!(
        session_id,
        scope,
        waited_ms,
        outcome,
        "code mode program waited for execution slot"
    );
}

enum AcquireOutcome {
    Acquired(OwnedSemaphorePermit),
    Cancelled,
    Closed,
}

async fn acquire_permit(
    semaphore: Arc<Semaphore>,
    session_id: Option<&str>,
    scope: &'static str,
    slot_closing: &CancellationToken,
    cancel: &CancellationToken,
    caller_cancel: &CancellationToken,
) -> Result<OwnedSemaphorePermit, CodeModeSlotsError> {
    if slot_closing.is_cancelled() {
        return Err(CodeModeSlotsError::Closed {
            message: "Code Mode program slots are unloading".into(),
        });
    }
    if caller_cancel.is_cancelled() {
        return Err(CodeModeSlotsError::Cancelled {
            message: "Code Mode program cancelled before it started".into(),
        });
    }
    match semaphore.clone().try_acquire_owned() {
        Ok(permit) => return Ok(permit),
        Err(TryAcquireError::Closed) => {
            return Err(CodeModeSlotsError::Closed {
                message: "Code Mode program slots are unloading".into(),
            });
        }
        Err(TryAcquireError::NoPermits) => {}
    }
    let mut pending = PendingWait {
        session_id,
        scope,
        started: tokio::time::Instant::now(),
        settled: false,
    };
    let outcome = tokio::select! {
        biased;
        _ = slot_closing.cancelled() => AcquireOutcome::Closed,
        _ = caller_cancel.cancelled() => AcquireOutcome::Cancelled,
        permit = semaphore.acquire_owned() => match permit {
            Ok(permit) => AcquireOutcome::Acquired(permit),
            Err(_) => AcquireOutcome::Closed,
        },
    };
    match outcome {
        AcquireOutcome::Acquired(permit) => {
            if slot_closing.is_cancelled() {
                drop(permit);
                pending.settle("closed");
                return Err(CodeModeSlotsError::Closed {
                    message: "Code Mode program slots are unloading".into(),
                });
            }
            if caller_cancel.is_cancelled() {
                drop(permit);
                pending.settle(if cancel.is_cancelled() {
                    "cancelled"
                } else {
                    "dropped"
                });
                return Err(CodeModeSlotsError::Cancelled {
                    message: "Code Mode program cancelled before it started".into(),
                });
            }
            pending.settle("acquired");
            Ok(permit)
        }
        AcquireOutcome::Closed => {
            pending.settle("closed");
            Err(CodeModeSlotsError::Closed {
                message: "Code Mode program slots are unloading".into(),
            })
        }
        AcquireOutcome::Cancelled => {
            pending.settle(if cancel.is_cancelled() {
                "cancelled"
            } else {
                "dropped"
            });
            Err(CodeModeSlotsError::Cancelled {
                message: "Code Mode program cancelled before it started".into(),
            })
        }
    }
}

pub struct CodeModeSlots {
    per_session_limit: usize,
    programs: Arc<Semaphore>,
    sessions: Mutex<HashMap<String, Weak<Semaphore>>>,
    memory: Arc<SharedMemoryBudget>,
    closing: CancellationToken,
    gate: Mutex<bool>,
    tasks: TaskTracker,
}

impl PublicService for CodeModeSlots {}

impl CodeModeSlots {
    fn new(config: &CodeModeConfig) -> Self {
        debug_assert!(config.validate().is_ok());
        Self {
            per_session_limit: config.max_programs_per_session,
            programs: Arc::new(Semaphore::new(config.max_programs)),
            sessions: Mutex::new(HashMap::new()),
            memory: Arc::new(SharedMemoryBudget::new(config.max_total_memory_bytes)),
            closing: CancellationToken::new(),
            gate: Mutex::new(false),
            tasks: TaskTracker::new(),
        }
    }

    pub(crate) fn memory_budget(slots: &Self) -> Arc<SharedMemoryBudget> {
        slots.memory.clone()
    }

    fn session_semaphore(&self, session_id: &str) -> Arc<Semaphore> {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(semaphore) = sessions.get(session_id).and_then(Weak::upgrade) {
            return semaphore;
        }
        sessions.retain(|_, weak| weak.strong_count() > 0);
        let semaphore = Arc::new(Semaphore::new(self.per_session_limit));
        sessions.insert(session_id.to_owned(), Arc::downgrade(&semaphore));
        semaphore
    }

    pub async fn run_typed<T, F, Fut>(
        slots: &Self,
        cancel: CancellationToken,
        work: F,
    ) -> Result<T, CodeModeSlotsError>
    where
        T: Send + 'static,
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        Self::run_scoped(slots, None, cancel, work).await
    }

    pub async fn run_for_session<T, F, Fut>(
        slots: &Self,
        session_id: &str,
        cancel: CancellationToken,
        work: F,
    ) -> Result<T, CodeModeSlotsError>
    where
        T: Send + 'static,
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        Self::run_scoped(slots, Some(session_id.to_owned()), cancel, work).await
    }

    async fn run_scoped<T, F, Fut>(
        slots: &Self,
        session_id: Option<String>,
        cancel: CancellationToken,
        work: F,
    ) -> Result<T, CodeModeSlotsError>
    where
        T: Send + 'static,
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
    {
        let caller_cancel = cancel.child_token();
        let _dropped = caller_cancel.clone().drop_guard();
        let (sender, receiver) = oneshot::channel();
        {
            let closed = slots.gate.lock().unwrap();
            if *closed {
                return Err(CodeModeSlotsError::Closed {
                    message: "Code Mode program slots are unloading".into(),
                });
            }
            if caller_cancel.is_cancelled() {
                return Err(CodeModeSlotsError::Cancelled {
                    message: "Code Mode program cancelled before it started".into(),
                });
            }
            let session_semaphore = session_id.as_deref().map(|id| slots.session_semaphore(id));
            let run_cancel = slots.closing.child_token();
            let watcher_cancel = run_cancel.clone();
            let watched_caller = caller_cancel.clone();
            let watcher = AbortOnDrop(tokio::spawn(async move {
                tokio::select! {
                    _ = watched_caller.cancelled() => watcher_cancel.cancel(),
                    _ = watcher_cancel.cancelled() => {}
                }
            }));
            let programs = slots.programs.clone();
            let slot_closing = slots.closing.clone();
            slots.tasks.spawn(async move {
                let _watcher = watcher;
                let result = async {
                    let session_permit = match session_semaphore {
                        Some(semaphore) => Some(
                            acquire_permit(
                                semaphore,
                                session_id.as_deref(),
                                "session",
                                &slot_closing,
                                &cancel,
                                &caller_cancel,
                            )
                            .await?,
                        ),
                        None => None,
                    };
                    let process_permit = acquire_permit(
                        programs,
                        session_id.as_deref(),
                        "process",
                        &slot_closing,
                        &cancel,
                        &caller_cancel,
                    )
                    .await?;
                    let output = work(run_cancel.clone()).await;
                    drop(process_permit);
                    drop(session_permit);
                    Ok(output)
                }
                .await;
                run_cancel.cancel();
                let _ = sender.send(result);
            });
        }
        receiver.await.unwrap_or_else(|_| {
            if slots.closing.is_cancelled() {
                Err(CodeModeSlotsError::Closed {
                    message: "Code Mode program slots are unloading".into(),
                })
            } else {
                Err(CodeModeSlotsError::WorkFailed {
                    message: "Code Mode slot task ended unexpectedly".into(),
                    cause_code: None,
                    cause_data: None,
                })
            }
        })
    }

    async fn close(&self) {
        {
            let mut closed = self.gate.lock().unwrap();
            *closed = true;
            self.closing.cancel();
            self.programs.close();
            let mut sessions = self.sessions.lock().unwrap();
            for semaphore in sessions.values().filter_map(Weak::upgrade) {
                semaphore.close();
            }
            sessions.clear();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }
}

#[rutis::service(name = "codeModeSlots")]
impl CodeModeSlots {
    pub async fn run<F>(
        &self,
        work: F,
        cancelled: CancelledFn,
    ) -> Result<serde_json::Value, CodeModeSlotsError>
    where
        F: FnOnce() -> BoxFuture<'static, Result<serde_json::Value, CodeModeSlotsError>>
            + Send
            + 'static,
    {
        let cancel = CancellationToken::new();
        let closing = self.closing.clone();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            Self::run_typed(self, cancel, move |run_cancel| async move {
                let mut task = work();
                tokio::select! {
                    biased;
                    result = &mut task => result,
                    _ = closing.cancelled() => Err(CodeModeSlotsError::Closed {
                        message: "Code Mode program slots are unloading".into(),
                    }),
                    _ = run_cancel.cancelled() => Err(CodeModeSlotsError::Cancelled {
                        message: "Code Mode slot work was cancelled".into(),
                    }),
                }
            }),
        )
        .await?
    }
}

pub struct CodeModeProcessPlugin {
    registry: Key<PartRegistry>,
    slots: Key<CodeModeSlots>,
    config: Arc<CodeModeConfig>,
}

impl CodeModeProcessPlugin {
    pub fn with_config(names: &Names<'_>, config: Arc<CodeModeConfig>) -> Result<Self, Error> {
        config
            .validate()
            .map_err(|error| Error::from(rutis::host::ErrorKind::PluginFailed(error.into())))?;
        Ok(Self {
            registry: names.key()?,
            slots: names.key()?,
            config,
        })
    }
}

impl DynPlugin for CodeModeProcessPlugin {
    fn name(&self) -> &str {
        "CodeMode"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            let slots = Arc::new(CodeModeSlots::new(&self.config));
            ctx.provide_at(self.slots.clone(), slots.clone())?;
            let closing = slots.clone();
            ctx.effect(move || async move {
                closing.close().await;
                Ok(())
            })?;

            registry.register(ctx, PartScope::Session, "CodeModeSession", move |mount| {
                Ok(Some(Box::new(CodeModeSessionPlugin::new(mount.names)?)))
            })?;

            let branch_config = self.config.clone();
            registry.register(ctx, PartScope::Branch, "CodeModeBranch", move |mount| {
                Ok(Some(Box::new(CodeModeBranchPlugin::with_config(
                    mount.names,
                    branch_config.clone(),
                )?)))
            })?;
            Ok(Effect::Done)
        })
    }
}
