use crate::clock::Clock;
use jiff::{SignedDuration, Timestamp};
use rutis::host::BoxFuture;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

const BOUND: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Holds {
    disable: Mutex<Option<Arc<DisableHold>>>,
    launch: Mutex<Option<Arc<Notify>>>,
    fail_release: AtomicBool,
    lose_input_reply: AtomicBool,
    pub loop_start: Notify,
    lookup_failures: AtomicUsize,
    reloading_lookups: AtomicUsize,
}

#[derive(Default)]
pub struct DisableHold {
    pub read: Notify,
    released: tokio::sync::watch::Sender<bool>,
}

impl DisableHold {
    pub fn release(&self) {
        self.released.send_replace(true);
    }

    async fn wait(&self) {
        self.read.notify_one();
        let mut released = self.released.subscribe();
        if !*released.borrow_and_update() {
            let _ = released.changed().await;
        }
    }
}

impl Holds {
    pub fn hold_next_launch(&self) -> Arc<Notify> {
        let release = Arc::new(Notify::new());
        *self.launch.lock().unwrap() = Some(release.clone());
        release
    }

    pub(crate) async fn before_launch(&self) {
        let release = self.launch.lock().unwrap().take();
        if let Some(release) = release {
            release.notified().await;
        }
    }

    pub fn hold_next_disable(&self) -> Arc<DisableHold> {
        let hold = Arc::new(DisableHold::default());
        *self.disable.lock().unwrap() = Some(hold.clone());
        hold
    }

    pub fn fail_next_release(&self) {
        self.fail_release.store(true, Ordering::SeqCst);
    }

    pub fn lose_next_input_reply(&self) {
        self.lose_input_reply.store(true, Ordering::SeqCst);
    }

    pub fn fail_lookups(&self, count: usize) {
        self.lookup_failures.store(count, Ordering::SeqCst);
    }

    pub(crate) fn take_lookup_failure(&self) -> bool {
        self.lookup_failures
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }

    pub fn reloading_lookups(&self, count: usize) {
        self.reloading_lookups.store(count, Ordering::SeqCst);
    }

    pub(crate) fn take_reloading_lookup(&self) -> bool {
        self.reloading_lookups
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }

    pub(crate) async fn before_disable_write(&self) {
        let hold = self.disable.lock().unwrap().clone();
        if let Some(hold) = hold {
            hold.wait().await;
        }
    }

    pub(crate) fn take_release_failure(&self) -> bool {
        self.fail_release.swap(false, Ordering::SeqCst)
    }

    pub(crate) fn take_lost_input_reply(&self) -> bool {
        self.lose_input_reply.swap(false, Ordering::SeqCst)
    }

    pub fn release_failure_armed(&self) -> bool {
        self.fail_release.load(Ordering::SeqCst)
    }
}

pub struct ManualClock {
    offset: Mutex<SignedDuration>,
    moved: tokio::sync::watch::Sender<u64>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self {
            offset: Mutex::new(SignedDuration::ZERO),
            moved: tokio::sync::watch::channel(0).0,
        }
    }
}

impl ManualClock {
    pub fn now(&self) -> Timestamp {
        Clock::now(self)
    }

    pub fn advance(&self, by: SignedDuration) {
        *self.offset.lock().unwrap() += by;
        self.moved.send_modify(|generation| *generation += 1);
    }

    pub fn advance_to(&self, at: Timestamp) {
        let by = at.duration_since(self.now());
        if by > SignedDuration::ZERO {
            self.advance(by);
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        Timestamp::now() + *self.offset.lock().unwrap()
    }

    fn wait_until<'a>(
        &'a self,
        until: Timestamp,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let mut moved = self.moved.subscribe();
            loop {
                let now = self.now();
                if now >= until {
                    return true;
                }
                let sleep = Duration::try_from(until.duration_since(now)).unwrap_or_default();
                tokio::select! {
                    _ = stop.cancelled() => return false,
                    _ = tokio::time::sleep(sleep) => return true,
                    _ = moved.changed() => {}
                }
            }
        })
    }
}

pub type TimerWait = (u64, Timestamp);

#[derive(Default)]
pub struct Signals {
    stop_parks: watch::Sender<(u64, Option<Timestamp>)>,
    stopped: watch::Sender<u64>,
    retained: watch::Sender<u64>,
    ticked: watch::Sender<u64>,
    timer: watch::Sender<Option<TimerWait>>,
    startup: watch::Sender<u64>,
    loop_lookups: watch::Sender<u64>,
}

impl Signals {
    pub(crate) fn timer_wait(&self, done: u64, until: Timestamp) {
        self.timer.send_replace(Some((done, until)));
    }

    pub fn timer(&self) -> watch::Receiver<Option<TimerWait>> {
        self.timer.subscribe()
    }

    pub(crate) fn tick(&self) {
        self.ticked.send_modify(|ticks| *ticks += 1);
    }

    pub fn ticks(&self) -> u64 {
        *self.ticked.borrow()
    }

    pub(crate) fn stop_parked(&self, until: Timestamp) {
        self.stop_parks.send_modify(|(parks, wait)| {
            *parks += 1;
            *wait = Some(until);
        });
    }

    pub(crate) fn stop_done(&self) {
        self.stopped.send_modify(|ended| *ended += 1);
    }

    pub(crate) fn retention_done(&self) {
        self.retained.send_modify(|passes| *passes += 1);
    }

    pub fn retention(&self) -> u64 {
        *self.retained.borrow()
    }

    pub(crate) fn startup_waiting(&self) {
        self.startup.send_modify(|waits| *waits += 1);
    }

    pub fn startup_waits(&self) -> u64 {
        *self.startup.borrow()
    }

    pub(crate) fn loop_lookup_done(&self) {
        self.loop_lookups.send_modify(|passes| *passes += 1);
    }

    pub fn loop_lookups(&self) -> u64 {
        *self.loop_lookups.borrow()
    }
}

pub fn clock(home: &Path) -> Arc<ManualClock> {
    registry_entry(&CLOCKS, home)
}

pub fn signals(home: &Path) -> Arc<Signals> {
    registry_entry(&SIGNALS, home)
}

static CLOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<ManualClock>>>> =
    LazyLock::new(Default::default);
static SIGNALS: LazyLock<Mutex<HashMap<PathBuf, Arc<Signals>>>> = LazyLock::new(Default::default);

fn registry_entry<T: Default>(registry: &Mutex<HashMap<PathBuf, Arc<T>>>, home: &Path) -> Arc<T> {
    registry
        .lock()
        .unwrap()
        .entry(home.to_owned())
        .or_insert_with(|| Arc::new(T::default()))
        .clone()
}

#[derive(Clone, Default)]
pub struct TestingOptions {
    pub holds: Arc<Holds>,
    pub clock: Arc<ManualClock>,
    pub signals: Arc<Signals>,
}

async fn parked(timer: &mut watch::Receiver<Option<TimerWait>>, clock: &ManualClock) -> TimerWait {
    tokio::time::timeout(BOUND, async {
        loop {
            if let Some((done, until)) = *timer.borrow_and_update()
                && until > clock.now()
            {
                return (done, until);
            }
            timer
                .changed()
                .await
                .expect("the timer keeps publishing its waits");
        }
    })
    .await
    .expect("the timer publishes the instant it parks on")
}

pub async fn step(home: &Path, ticks: u64) {
    let clock = clock(home);
    let signals = signals(home);
    let mut timer = signals.timer();
    let mut ticked = signals.ticked.subscribe();
    let mut done = signals.ticks();
    for _ in 0..ticks {
        let (parked_at, until) = parked(&mut timer, &clock).await;
        done = done.max(parked_at);
        clock.advance_to(until);
        tokio::time::timeout(BOUND, ticked.wait_for(|ticks| *ticks > done))
            .await
            .expect("the timer finishes the tick a test crossed")
            .expect("the timer keeps ticking while a test crosses its ticks");
        done = signals.ticks();
    }
}

pub async fn stop_time(home: &Path, parks: u64) {
    let clock = clock(home);
    let mut waits = signals(home).stop_parks.subscribe();
    let until = tokio::time::timeout(BOUND, async {
        let seen = waits.wait_for(|(seen, _)| *seen > parks).await?;
        Ok::<_, tokio::sync::watch::error::RecvError>(seen.1)
    })
    .await
    .expect("the stop timer parks at its stop time")
    .expect("the stop timer keeps publishing its waits")
    .expect("a published stop park carries its instant");
    clock.advance_to(until);
}

pub fn stop_parks(home: &Path) -> u64 {
    signals(home).stop_parks.borrow().0
}

pub fn stop_timers(home: &Path) -> u64 {
    *signals(home).stopped.borrow()
}

pub async fn stop_ended(home: &Path, ended: u64) {
    let mut stopped = signals(home).stopped.subscribe();
    tokio::time::timeout(BOUND, async {
        let _ = stopped.wait_for(|count| *count > ended).await;
    })
    .await
    .expect("the stop timer ends");
}

pub async fn retention(home: &Path, before: u64) {
    let mut passes = signals(home).retained.subscribe();
    tokio::time::timeout(BOUND, async {
        let _ = passes.wait_for(|passes| *passes > before).await;
    })
    .await
    .expect("the retention pass ends");
}

pub async fn loop_lookup(home: &Path, before: u64) {
    let mut passes = signals(home).loop_lookups.subscribe();
    tokio::time::timeout(BOUND, async {
        let _ = passes.wait_for(|passes| *passes > before).await;
    })
    .await
    .expect("the loop lookup pass ends");
}

pub fn startup_waits(home: &Path) -> u64 {
    signals(home).startup_waits()
}

pub async fn startup_waiting(home: &Path, before: u64) {
    let mut waits = signals(home).startup.subscribe();
    tokio::time::timeout(BOUND, async {
        let _ = waits.wait_for(|waits| *waits > before).await;
    })
    .await
    .expect("the Scheduler reaches its publication wait");
}
