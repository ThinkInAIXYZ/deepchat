use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentStart {
    Fail,
    FailOnce,
    Withhold,
}

struct Gate {
    start: Option<ContentStart>,
    attempts: watch::Sender<u64>,
    delays: Option<(Duration, Duration)>,
}

fn gates() -> &'static Mutex<BTreeMap<String, Gate>> {
    static GATES: OnceLock<Mutex<BTreeMap<String, Gate>>> = OnceLock::new();
    GATES.get_or_init(Mutex::default)
}

fn gate<'a>(gates: &'a mut BTreeMap<String, Gate>, name: &str) -> &'a mut Gate {
    gates.entry(name.to_owned()).or_insert_with(|| Gate {
        start: None,
        attempts: watch::channel(0).0,
        delays: None,
    })
}

pub fn arm_content_start(name: &str, start: ContentStart) {
    let mut gates = gates().lock().unwrap();
    let gate = gate(&mut gates, name);
    let _ = gate.attempts.send_replace(0);
    gate.start = Some(start);
}

pub fn clear_content_start(name: &str) {
    if let Some(gate) = gates().lock().unwrap().get_mut(name) {
        gate.start = None;
    }
}

pub(crate) fn content_start(name: &str) -> Option<ContentStart> {
    let mut gates = gates().lock().unwrap();
    let gate = gates.get_mut(name)?;
    let start = gate.start?;
    let attempts = gate.attempts.borrow().wrapping_add(1);
    let _ = gate.attempts.send_replace(attempts);
    if start == ContentStart::FailOnce {
        gate.start = None;
        return Some(ContentStart::Fail);
    }
    Some(start)
}

pub fn content_attempts(name: &str) -> watch::Receiver<u64> {
    let mut gates = gates().lock().unwrap();
    gate(&mut gates, name).attempts.subscribe()
}

pub fn set_retry_delays(name: &str, start: Duration, max: Duration) {
    let mut gates = gates().lock().unwrap();
    gate(&mut gates, name).delays = Some((start, max));
}

pub(super) fn retry_delays(missing: &[super::content::Missing]) -> Option<(Duration, Duration)> {
    let gates = gates().lock().unwrap();
    missing
        .iter()
        .filter_map(|missing| gates.get(&missing.name).and_then(|gate| gate.delays))
        .next()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoopWait {
    pub count: u64,
    pub retry: bool,
}

#[derive(Default)]
struct Counters {
    updates: BTreeMap<PathBuf, watch::Sender<u64>>,
    waits: BTreeMap<PathBuf, watch::Sender<LoopWait>>,
}

fn counters() -> &'static Mutex<Counters> {
    static COUNTERS: OnceLock<Mutex<Counters>> = OnceLock::new();
    COUNTERS.get_or_init(Mutex::default)
}

fn bump(counts: &mut BTreeMap<PathBuf, watch::Sender<u64>>, cwd: &Path) {
    let sender = counts
        .entry(cwd.to_owned())
        .or_insert_with(|| watch::channel(0).0);
    let next = sender.borrow().wrapping_add(1);
    let _ = sender.send_replace(next);
}

fn count(counts: &mut BTreeMap<PathBuf, watch::Sender<u64>>, cwd: &Path) -> watch::Receiver<u64> {
    counts
        .entry(cwd.to_owned())
        .or_insert_with(|| watch::channel(0).0)
        .subscribe()
}

pub(crate) fn update_started(cwd: &Path) {
    let mut counters = counters().lock().unwrap();
    bump(&mut counters.updates, cwd);
}

pub fn update_count(cwd: &Path) -> watch::Receiver<u64> {
    let mut counters = counters().lock().unwrap();
    count(&mut counters.updates, cwd)
}

pub(crate) fn loop_waiting(cwd: &Path, retry: bool) {
    let mut counters = counters().lock().unwrap();
    let sender = counters
        .waits
        .entry(cwd.to_owned())
        .or_insert_with(|| watch::channel(LoopWait::default()).0);
    let mut next = *sender.borrow();
    next.count += 1;
    next.retry = retry;
    let _ = sender.send_replace(next);
}

pub fn loop_waits(cwd: &Path) -> watch::Receiver<LoopWait> {
    let mut counters = counters().lock().unwrap();
    counters
        .waits
        .entry(cwd.to_owned())
        .or_insert_with(|| watch::channel(LoopWait::default()).0)
        .subscribe()
}

fn views() -> &'static watch::Sender<u64> {
    static VIEWS: OnceLock<watch::Sender<u64>> = OnceLock::new();
    VIEWS.get_or_init(|| watch::channel(0).0)
}

pub fn view_changes() -> watch::Receiver<u64> {
    views().subscribe()
}

pub(crate) fn view_replaced() {
    views().send_modify(|version| *version += 1);
}
