use dim_agent_runtime::{Names, SessionScope};
use dim_agent_types::{
    TOOL_LIVE_NOTICE_KIND, TOOL_LIVE_NOTICE_SOURCE, ToolLiveBatch, ToolLiveCall, ToolLivePhase,
    ToolLiveSnapshot, ToolLiveWaiting,
};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

static LIVE_REVISION: AtomicU64 = AtomicU64::new(0);

fn next_live_revision() -> u64 {
    LIVE_REVISION.fetch_add(1, Ordering::SeqCst) + 1
}

type LiveEmitter = Arc<dyn Fn(ToolLiveSnapshot) + Send + Sync>;

pub struct LiveUpdate(Option<(ToolLiveSnapshot, LiveEmitter)>);

impl LiveUpdate {
    pub fn emit(self) {
        if let Some((snapshot, emitter)) = self.0 {
            emitter(snapshot);
        }
    }
}

pub(crate) struct LiveBatchEntry {
    pub(crate) call_id: String,
    pub(crate) segment: usize,
    pub(crate) is_ask_user: bool,
}

struct LiveBatchCall {
    call_id: String,
    segment: usize,
    is_ask_user: bool,
    waiting_approval: bool,
    ended: bool,
}

struct LiveBatch {
    request_id: String,
    call_event_id: String,
    calls: Vec<LiveBatchCall>,
}

impl LiveBatch {
    fn to_snapshot(&self) -> ToolLiveBatch {
        let head_segment = self
            .calls
            .iter()
            .filter(|call| !call.ended)
            .map(|call| call.segment)
            .min()
            .unwrap_or(usize::MAX);
        ToolLiveBatch {
            request_id: self.request_id.clone(),
            call_event_id: self.call_event_id.clone(),
            calls: self
                .calls
                .iter()
                .map(|call| ToolLiveCall {
                    call_id: call.call_id.clone(),
                    phase: if call.ended {
                        ToolLivePhase::Ended
                    } else if call.is_ask_user
                        || call.segment > head_segment
                        || call.waiting_approval
                    {
                        ToolLivePhase::Pending
                    } else {
                        ToolLivePhase::Active
                    },
                })
                .collect(),
        }
    }
}

#[derive(Default)]
struct LiveBranch {
    revision: u64,
    waiting: BTreeSet<(String, String)>,
    batch: Option<LiveBatch>,
}

impl LiveBranch {
    fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.batch.is_none()
    }

    fn snapshot(&self, branch_id: &str, revision: u64) -> ToolLiveSnapshot {
        ToolLiveSnapshot {
            branch_id: branch_id.to_owned(),
            revision,
            waiting: self
                .waiting
                .iter()
                .map(|(request_id, call_id)| ToolLiveWaiting {
                    request_id: request_id.clone(),
                    call_id: call_id.clone(),
                })
                .collect(),
            batch: self.batch.as_ref().map(LiveBatch::to_snapshot),
        }
    }
}

#[derive(Default)]
struct LiveState {
    branches: BTreeMap<String, LiveBranch>,
    last_revision: Option<u64>,
    emitter: Option<LiveEmitter>,
    sealed: bool,
}

#[derive(Default)]
pub struct ToolLive {
    state: Mutex<LiveState>,
}

impl ToolLive {
    fn with_emitter(emitter: LiveEmitter) -> Self {
        Self {
            state: Mutex::new(LiveState {
                emitter: Some(emitter),
                ..LiveState::default()
            }),
        }
    }

    pub fn try_snapshot(&self, branch_id: &str) -> Option<ToolLiveSnapshot> {
        let mut live = self.state.lock().unwrap();
        if live.sealed {
            return None;
        }
        if let Some(branch) = live.branches.get(branch_id) {
            return Some(branch.snapshot(branch_id, branch.revision));
        }
        let revision = match live.last_revision {
            Some(revision) => revision,
            None => {
                let revision = next_live_revision();
                live.last_revision = Some(revision);
                revision
            }
        };
        Some(ToolLiveSnapshot {
            branch_id: branch_id.to_owned(),
            revision,
            waiting: Vec::new(),
            batch: None,
        })
    }

    pub fn is_call_waiting_approval(&self, branch_id: &str, call_id: &str) -> bool {
        let live = self.state.lock().unwrap();
        live.branches
            .get(branch_id)
            .and_then(|branch| branch.batch.as_ref())
            .and_then(|batch| batch.calls.iter().find(|call| call.call_id == call_id))
            .is_some_and(|call| call.waiting_approval)
    }

    pub fn waiting_deferred(
        &self,
        branch_id: &str,
        request_id: &str,
        call_id: &str,
        waiting: bool,
    ) -> LiveUpdate {
        let key = (request_id.to_owned(), call_id.to_owned());
        self.change_deferred(branch_id, move |branch| {
            if waiting {
                branch.waiting.insert(key)
            } else {
                branch.waiting.remove(&key)
            }
        })
    }

    pub fn clear_waiting_deferred(&self, keys: &[(String, String, String)]) -> Vec<LiveUpdate> {
        let mut by_branch: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
        for (branch_id, request_id, call_id) in keys {
            by_branch
                .entry(branch_id.as_str())
                .or_default()
                .push((request_id.as_str(), call_id.as_str()));
        }
        let mut updates = Vec::with_capacity(by_branch.len());
        for (branch_id, items) in by_branch {
            let update = self.change_deferred(branch_id, |branch| {
                let mut changed = false;
                for (request_id, call_id) in items {
                    changed |= branch
                        .waiting
                        .remove(&(request_id.to_owned(), call_id.to_owned()));
                }
                changed
            });
            if update.0.is_some() {
                updates.push(update);
            }
        }
        updates
    }

    pub(crate) fn start_batch(
        &self,
        branch_id: &str,
        request_id: String,
        call_event_id: String,
        entries: Vec<LiveBatchEntry>,
    ) {
        if entries.len() < 2 {
            return;
        }
        let batch = LiveBatch {
            request_id,
            call_event_id,
            calls: entries
                .into_iter()
                .map(|entry| LiveBatchCall {
                    call_id: entry.call_id,
                    segment: entry.segment,
                    is_ask_user: entry.is_ask_user,
                    waiting_approval: false,
                    ended: false,
                })
                .collect(),
        };
        self.change_deferred(branch_id, move |branch| {
            branch.batch = Some(batch);
            true
        })
        .emit();
    }

    pub(crate) fn batch_approval(
        &self,
        branch_id: &str,
        request_id: &str,
        call_id: &str,
        waiting: bool,
    ) {
        self.change_deferred(branch_id, |branch| {
            let Some(batch) = branch.batch.as_mut() else {
                return false;
            };
            if batch.request_id != request_id {
                return false;
            }
            let before = batch.to_snapshot();
            let Some(call) = batch.calls.iter_mut().find(|call| call.call_id == call_id) else {
                return false;
            };
            if call.waiting_approval == waiting {
                return false;
            }
            call.waiting_approval = waiting;
            batch.to_snapshot() != before
        })
        .emit();
    }

    pub(crate) fn end_batch_call(&self, branch_id: &str, call_event_id: &str, index: usize) {
        self.change_deferred(branch_id, |branch| {
            let Some(batch) = branch.batch.as_mut() else {
                return false;
            };
            if batch.call_event_id != call_event_id {
                return false;
            }
            let Some(call) = batch.calls.get_mut(index) else {
                return false;
            };
            if call.ended {
                return false;
            }
            call.ended = true;
            if batch.calls.iter().all(|call| call.ended) {
                branch.batch = None;
            }
            true
        })
        .emit();
    }

    pub(crate) fn finish_batch(&self, branch_id: &str, call_event_id: &str) {
        self.change_deferred(branch_id, |branch| {
            if branch
                .batch
                .as_ref()
                .is_some_and(|batch| batch.call_event_id == call_event_id)
            {
                branch.batch = None;
                true
            } else {
                false
            }
        })
        .emit();
    }

    pub(crate) fn clear_batch(&self, branch_id: &str) {
        self.change_deferred(branch_id, |branch| branch.batch.take().is_some())
            .emit();
    }

    fn seal(&self) {
        let mut live = self.state.lock().unwrap();
        live.sealed = true;
        live.branches.clear();
        live.emitter = None;
    }

    fn change_deferred(
        &self,
        branch_id: &str,
        change: impl FnOnce(&mut LiveBranch) -> bool,
    ) -> LiveUpdate {
        let mut live = self.state.lock().unwrap();
        if live.sealed {
            return LiveUpdate(None);
        }
        let mut branch = live.branches.remove(branch_id).unwrap_or_default();
        if !change(&mut branch) {
            if !branch.is_empty() {
                live.branches.insert(branch_id.to_owned(), branch);
            }
            return LiveUpdate(None);
        }
        let revision = next_live_revision();
        live.last_revision = Some(revision);
        let snapshot = branch.snapshot(branch_id, revision);
        if !branch.is_empty() {
            branch.revision = revision;
            live.branches.insert(branch_id.to_owned(), branch);
        }
        LiveUpdate(live.emitter.clone().map(|emitter| (snapshot, emitter)))
    }
}

pub struct ToolLivePlugin {
    identity: Key<SessionScope>,
    live: Key<ToolLive>,
}

impl ToolLivePlugin {
    pub fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            identity: names.key()?,
            live: names.key()?,
        })
    }
}

impl DynPlugin for ToolLivePlugin {
    fn name(&self) -> &str {
        "ToolLive"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.identity.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let session_id = ctx.require_at(&self.identity)?.session_id();
            let emit_ctx = ctx.clone();
            let live = Arc::new(ToolLive::with_emitter(Arc::new(move |snapshot| {
                let data = serde_json::to_value(&snapshot).expect("tool live snapshot is JSON");
                crate::host::session_broadcast::notify(
                    &emit_ctx,
                    &session_id,
                    crate::host::session_broadcast::SessionNotice {
                        source: TOOL_LIVE_NOTICE_SOURCE.into(),
                        kind: TOOL_LIVE_NOTICE_KIND.into(),
                        data,
                    },
                );
            })));
            let closing = live.clone();
            ctx.effect(move || async move {
                closing.seal();
                Ok(())
            })?;
            ctx.provide_at(self.live.clone(), live)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_revisions_advance_on_change_and_empty_reads_do_not_insert_entries() {
        let emitted = Arc::new(Mutex::new(Vec::<ToolLiveSnapshot>::new()));
        let sink = emitted.clone();
        let live = ToolLive::with_emitter(Arc::new(move |snapshot| {
            sink.lock().unwrap().push(snapshot);
        }));

        let initial = live.try_snapshot("main").unwrap();
        assert!(initial.revision > 0);
        assert!(initial.waiting.is_empty());
        assert!(initial.batch.is_none());
        assert!(live.state.lock().unwrap().branches.is_empty());
        assert_eq!(live.try_snapshot("main").unwrap(), initial);
        assert_eq!(
            live.try_snapshot("other").unwrap().revision,
            initial.revision
        );
        assert!(live.state.lock().unwrap().branches.is_empty());

        live.waiting_deferred("main", "r1", "c1", true).emit();
        live.waiting_deferred("main", "r1", "c1", true).emit();
        live.waiting_deferred("main", "r1", "c2", true).emit();
        let events = emitted.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert!(events[0].revision > initial.revision);
        assert!(events[1].revision > events[0].revision);
        assert_eq!(
            events[1].waiting,
            vec![
                ToolLiveWaiting {
                    request_id: "r1".into(),
                    call_id: "c1".into(),
                },
                ToolLiveWaiting {
                    request_id: "r1".into(),
                    call_id: "c2".into(),
                },
            ]
        );
        assert_eq!(live.try_snapshot("main").unwrap(), events[1]);

        live.waiting_deferred("main", "r1", "c1", false).emit();
        live.waiting_deferred("main", "r1", "c2", false).emit();
        let events = emitted.lock().unwrap().clone();
        assert_eq!(events.len(), 4);
        assert!(events[2].revision > events[1].revision);
        assert!(events[3].revision > events[2].revision);
        assert!(events[3].waiting.is_empty());
        assert!(live.state.lock().unwrap().branches.is_empty());
        assert_eq!(live.try_snapshot("main").unwrap(), events[3]);
        assert!(live.state.lock().unwrap().branches.is_empty());

        let before_seal = events[3].revision;
        live.seal();
        assert!(live.try_snapshot("main").is_none());
        live.waiting_deferred("main", "r2", "c3", true).emit();
        assert_eq!(emitted.lock().unwrap().len(), 4);

        let replacement = ToolLive::default();
        let fresh = replacement.try_snapshot("main").unwrap();
        assert!(fresh.revision > before_seal);
        assert!(fresh.waiting.is_empty());
        assert!(fresh.batch.is_none());
        assert!(replacement.state.lock().unwrap().branches.is_empty());
    }

    #[test]
    fn live_batch_merges_segments_approvals_and_ask_user_into_three_phases() {
        let emitted = Arc::new(Mutex::new(Vec::<ToolLiveSnapshot>::new()));
        let sink = emitted.clone();
        let live = ToolLive::with_emitter(Arc::new(move |snapshot| {
            sink.lock().unwrap().push(snapshot);
        }));

        live.start_batch(
            "main",
            "r1".into(),
            "e1".into(),
            vec![
                LiveBatchEntry {
                    call_id: "x0".into(),
                    segment: 0,
                    is_ask_user: false,
                },
                LiveBatchEntry {
                    call_id: "x1".into(),
                    segment: 1,
                    is_ask_user: false,
                },
                LiveBatchEntry {
                    call_id: "c2".into(),
                    segment: 2,
                    is_ask_user: false,
                },
                LiveBatchEntry {
                    call_id: "q3".into(),
                    segment: 2,
                    is_ask_user: true,
                },
            ],
        );
        let phases = |snap: &ToolLiveSnapshot| -> Vec<ToolLivePhase> {
            snap.batch
                .as_ref()
                .unwrap()
                .calls
                .iter()
                .map(|c| c.phase)
                .collect()
        };
        assert_eq!(
            phases(&emitted.lock().unwrap()[0]),
            vec![
                ToolLivePhase::Active,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
            ]
        );

        live.batch_approval("main", "r1", "x0", true);
        assert!(live.is_call_waiting_approval("main", "x0"));
        assert_eq!(emitted.lock().unwrap().len(), 2);
        assert_eq!(
            phases(&emitted.lock().unwrap()[1]),
            vec![
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
            ]
        );

        live.batch_approval("main", "r1", "c2", true);
        assert!(live.is_call_waiting_approval("main", "c2"));
        live.batch_approval("main", "r1", "c2", false);
        assert!(!live.is_call_waiting_approval("main", "c2"));
        assert_eq!(
            emitted.lock().unwrap().len(),
            2,
            "approval changes behind the head segment emit no snapshot"
        );

        live.batch_approval("main", "r1", "x0", false);
        assert!(!live.is_call_waiting_approval("main", "x0"));
        assert_eq!(emitted.lock().unwrap().len(), 3);
        assert_eq!(
            phases(&emitted.lock().unwrap()[2]),
            vec![
                ToolLivePhase::Active,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
            ]
        );

        live.end_batch_call("main", "e1", 1);
        assert_eq!(emitted.lock().unwrap().len(), 4);
        assert_eq!(
            phases(&emitted.lock().unwrap()[3]),
            vec![
                ToolLivePhase::Active,
                ToolLivePhase::Ended,
                ToolLivePhase::Pending,
                ToolLivePhase::Pending,
            ]
        );

        live.end_batch_call("main", "e1", 0);
        assert_eq!(emitted.lock().unwrap().len(), 5);
        assert_eq!(
            phases(&emitted.lock().unwrap()[4]),
            vec![
                ToolLivePhase::Ended,
                ToolLivePhase::Ended,
                ToolLivePhase::Active,
                ToolLivePhase::Pending,
            ]
        );

        live.end_batch_call("main", "e1", 2);
        assert_eq!(emitted.lock().unwrap().len(), 6);
        assert_eq!(
            phases(&emitted.lock().unwrap()[5]),
            vec![
                ToolLivePhase::Ended,
                ToolLivePhase::Ended,
                ToolLivePhase::Ended,
                ToolLivePhase::Pending,
            ]
        );

        live.end_batch_call("main", "e1", 3);
        let events = emitted.lock().unwrap().clone();
        assert_eq!(events.len(), 7);
        assert!(events[6].batch.is_none());
        assert!(live.state.lock().unwrap().branches.is_empty());
        assert_eq!(live.try_snapshot("main").unwrap(), events[6]);
        for pair in events.windows(2) {
            assert!(pair[1].revision > pair[0].revision);
        }

        live.seal();
        assert!(live.try_snapshot("main").is_none());
        live.end_batch_call("main", "e1", 0);
        assert_eq!(emitted.lock().unwrap().len(), 7);
    }
}
