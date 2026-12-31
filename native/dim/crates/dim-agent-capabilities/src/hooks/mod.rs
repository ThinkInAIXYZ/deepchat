pub mod document;
mod runner;
mod sources;

pub(crate) use runner::HooksRuntime;
pub use runner::{HooksBranchPlugin, HooksSessionPlugin};

pub use document::{
    CallbackHookEvent, HookCallbackCancelled, HookCallbackDecision, HookCallbackEvent,
    HookCallbackFn, HookCallbackRegistration, HookCallbackReply, HookCallbackToolResponse,
    HookEntry, HookEvent, HookExecution, HookGroup, HookHandler, HookKind, HookState,
    HooksDocument, OnFailure, RegisterHookCallback, callback_entries, entries, handlers,
    validate_matcher,
};
pub use sources::{
    HookSourceId, HookSourceSnapshot, HookSourceState, HookSources, HookSourcesError,
    HookSourcesSnapshot, HookTruncationEvent, HookTruncationSummary, NoHookSources,
    ReadHookSources, ReadHookSourcesRequest,
};
pub(crate) use sources::{
    hook_source_callbacks, hook_sources_home, read_hook_sources, record_hook_truncation,
};

#[cfg(feature = "testing")]
pub mod testing {
    use super::runner::HookResult;
    use super::sources::HookSourceId;
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };
    use tokio::sync::oneshot;
    type Watch = (PathBuf, String, oneshot::Sender<String>);
    static WATCHES: Mutex<Vec<Watch>> = Mutex::new(Vec::new());
    type Pause = (PathBuf, oneshot::Sender<()>, oneshot::Receiver<()>);
    static OPERATOR_PAUSES: Mutex<Vec<Pause>> = Mutex::new(Vec::new());

    pub struct OperatorConsumedPause {
        entered: oneshot::Receiver<()>,
        release: Option<oneshot::Sender<()>>,
    }

    impl OperatorConsumedPause {
        pub async fn entered(&mut self) {
            let _ = (&mut self.entered).await;
        }

        pub fn release(mut self) {
            if let Some(release) = self.release.take() {
                let _ = release.send(());
            }
        }
    }

    pub fn pause_operator_consumed(cwd: &Path) -> OperatorConsumedPause {
        let (enter_tx, enter_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        OPERATOR_PAUSES.lock().unwrap().push((
            cwd.canonicalize().expect("an existing working directory"),
            enter_tx,
            release_rx,
        ));
        OperatorConsumedPause {
            entered: enter_rx,
            release: Some(release_tx),
        }
    }

    pub(super) async fn wait_operator_consumed(cwd: &Path) {
        let Ok(cwd) = cwd.canonicalize() else {
            return;
        };
        let pause = {
            let mut pauses = OPERATOR_PAUSES.lock().unwrap();
            let index = pauses.iter().position(|(path, _, _)| *path == cwd);
            index.map(|index| pauses.remove(index))
        };
        if let Some((_, entered, release)) = pause {
            let _ = entered.send(());
            let _ = release.await;
        }
    }

    pub struct SettledRun {
        settled: oneshot::Receiver<String>,
    }
    impl SettledRun {
        pub async fn settled(&mut self) -> String {
            (&mut self.settled)
                .await
                .unwrap_or_else(|_| "the watch was dropped".into())
        }
    }

    pub fn watch_settled(cwd: &Path, source: &str) -> SettledRun {
        let (settle, settled) = oneshot::channel();
        WATCHES.lock().unwrap().push((
            cwd.canonicalize().expect("an existing working directory"),
            source.to_owned(),
            settle,
        ));
        SettledRun { settled }
    }

    pub(super) fn settle(cwd: &Path, source: &HookSourceId, result: &HookResult) {
        let Ok(cwd) = cwd.canonicalize() else {
            return;
        };
        let source = source.to_string();
        let watch = {
            let mut watches = WATCHES.lock().unwrap();
            let index = watches
                .iter()
                .position(|(watched, held, _)| watched == &cwd && held == &source);
            index.map(|index| watches.swap_remove(index))
        };
        if let Some((_, _, settle)) = watch {
            let status = match result {
                HookResult::Success { .. } | HookResult::Callback(_) => "success".into(),
                HookResult::Retired => "retired".into(),
                HookResult::Blocked { reason } => format!("blocked: {reason}"),
                HookResult::Failed { reason, .. } => reason.clone(),
            };
            let _ = settle.send(status);
        }
    }
}

pub fn install(builder: &mut dim_agent_runtime::AgentBuilder) {
    crate::register_names(builder);
    builder.require_feature(
        dim_agent_runtime::Feature::new("Hooks")
            .session("HooksSession", |names| {
                Ok(Box::new(runner::HooksSessionPlugin::new(names)?))
            })
            .branch("HooksBranch", |names| {
                Ok(Box::new(runner::HooksBranchPlugin::new(names)?))
            }),
    );
}
