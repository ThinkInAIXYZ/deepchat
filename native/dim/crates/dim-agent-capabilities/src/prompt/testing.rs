use std::{collections::BTreeMap, sync::Mutex};
use tokio::sync::{mpsc, watch};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Captured,
    Checked,
    Rebuild,
    HostRestore,
    Preparation,
    MemberSeed,
    MemberOrder,
    Inheritance,
    InheritanceBlocked,
    TurnStart,
    TurnFence,
    TurnWritten,
    ToolAdopt,
    ToolWatch,
    ToolAdopted,
    PublishSelected,
}

type Hold = (
    String,
    String,
    Stage,
    mpsc::UnboundedSender<()>,
    mpsc::UnboundedSender<()>,
    mpsc::UnboundedSender<()>,
    watch::Receiver<bool>,
);
static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

pub struct HeldRead {
    session: String,
    branch: String,
    stage: Stage,
    arrived: mpsc::UnboundedReceiver<()>,
    waiting: mpsc::UnboundedReceiver<()>,
    publishing: mpsc::UnboundedReceiver<()>,
    release: watch::Sender<bool>,
}
impl HeldRead {
    pub async fn arrived(&mut self) {
        self.arrived
            .recv()
            .await
            .expect("hold arrived without a sender");
    }
    pub async fn waiting(&mut self) {
        self.waiting
            .recv()
            .await
            .expect("hold started waiting without a sender");
    }
    pub async fn publishing(&mut self) {
        self.publishing
            .recv()
            .await
            .expect("hold reached publishing without a sender");
    }
    pub fn release(&self) {
        self.release.send_replace(true);
    }
}
impl Drop for HeldRead {
    fn drop(&mut self) {
        self.release.send_replace(true);
        let session = std::mem::take(&mut self.session);
        let branch = std::mem::take(&mut self.branch);
        HOLDS
            .lock()
            .unwrap()
            .retain(|(held_session, held_branch, held_stage, ..)| {
                *held_session != session || *held_branch != branch || *held_stage != self.stage
            });
    }
}

pub struct HeldRebuild {
    session: String,
    branch: String,
    stage: Stage,
    arrived: mpsc::UnboundedReceiver<()>,
    release: watch::Sender<bool>,
}
impl HeldRebuild {
    pub async fn arrived(&mut self) {
        self.arrived
            .recv()
            .await
            .expect("hold arrived without a sender");
    }
    pub fn release(&self) {
        self.release.send_replace(true);
    }
}
impl Drop for HeldRebuild {
    fn drop(&mut self) {
        self.release.send_replace(true);
        let session = std::mem::take(&mut self.session);
        let branch = std::mem::take(&mut self.branch);
        HOLDS
            .lock()
            .unwrap()
            .retain(|(held_session, held_branch, held_stage, ..)| {
                *held_session != session || *held_branch != branch || *held_stage != self.stage
            });
    }
}

pub fn hold_rebuild(session_id: &str, branch_id: &str) -> HeldRebuild {
    hold_stage(session_id, branch_id, Stage::Rebuild)
}

pub fn hold_host_restore(session_id: &str, branch_id: &str) -> HeldRebuild {
    hold_stage(session_id, branch_id, Stage::HostRestore)
}

pub fn hold_first_preparation(session_id: &str, branch_id: &str) -> HeldRebuild {
    hold_stage(session_id, branch_id, Stage::Preparation)
}

const MEMBER_BRANCH: &str = dim_agent_types::ROOT_BRANCH_ID;

pub fn hold_member_seed(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::MemberSeed)
}

pub(crate) async fn host_restore(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::HostRestore).await;
}

pub(crate) async fn preparing(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::Preparation).await;
}

pub async fn member_seeded(session_id: &str) {
    stop(session_id, MEMBER_BRANCH, Stage::MemberSeed).await;
}

pub fn hold_member_order(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::MemberOrder)
}

pub(crate) fn member_order_held(session_id: &str) {
    if stopped(session_id, MEMBER_BRANCH, Stage::MemberOrder).is_none() {
        return;
    }
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(stop(
            session_id,
            MEMBER_BRANCH,
            Stage::MemberOrder,
        ));
    });
}

pub(crate) fn member_order_blocked(session_id: &str, stage: Stage) {
    let _ = stopped(session_id, MEMBER_BRANCH, stage).map(|(arrived, _)| arrived.send(()));
}

pub fn hold_inheritance_read(session_id: &str, point: &str) -> HeldRebuild {
    hold_stage(session_id, point, Stage::Inheritance)
}

pub fn hold_inheritance_blocked(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::InheritanceBlocked)
}

pub(crate) fn sync_inherited_read(session_id: &str, point: &str) {
    let branch = point;
    if stopped(session_id, branch, Stage::Inheritance).is_none() {
        return;
    }
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(stop(session_id, branch, Stage::Inheritance));
    });
}

pub fn hold_turn_start(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::TurnStart)
}

pub fn hold_turn_fence(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::TurnFence)
}

pub fn hold_publish_selected(session_id: &str, branch_id: &str) -> HeldRebuild {
    hold_stage(session_id, branch_id, Stage::PublishSelected)
}

pub(crate) async fn publish_selected(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::PublishSelected).await;
}

pub fn hold_turn_written(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::TurnWritten)
}

static TOOL_APPLY: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

pub(crate) fn tool_apply(session_id: &str, apply: bool) {
    TOOL_APPLY
        .lock()
        .unwrap()
        .insert(session_id.to_owned(), apply);
}

pub fn tool_applied(session_id: &str) -> Option<bool> {
    TOOL_APPLY.lock().unwrap().get(session_id).copied()
}

pub fn hold_tool_adopt(session_id: &str, branch_id: &str) -> HeldRebuild {
    hold_stage(session_id, branch_id, Stage::ToolAdopt)
}

pub fn hold_tool_watch(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::ToolWatch)
}

pub fn hold_tool_adopted(session_id: &str) -> HeldRebuild {
    hold_stage(session_id, MEMBER_BRANCH, Stage::ToolAdopted)
}

pub(crate) async fn tool_adopt(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::ToolAdopt).await;
}

pub(crate) async fn tool_watch(session_id: &str) {
    stop(session_id, MEMBER_BRANCH, Stage::ToolWatch).await;
}

pub(crate) fn tool_adopted(session_id: &str) {
    member_order_blocked(session_id, Stage::ToolAdopted);
}

pub(crate) fn turn_start_captured(session_id: &str) {
    if stopped(session_id, MEMBER_BRANCH, Stage::TurnStart).is_none() {
        return;
    }
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(stop(
            session_id,
            MEMBER_BRANCH,
            Stage::TurnStart,
        ));
    });
}

fn hold_stage(session_id: &str, branch_id: &str, stage: Stage) -> HeldRebuild {
    let (arrived, waiting, publishing, release) = hold(session_id, branch_id, stage);
    drop(waiting);
    drop(publishing);
    HeldRebuild {
        session: session_id.to_owned(),
        branch: branch_id.to_owned(),
        stage,
        arrived,
        release,
    }
}

pub fn hold_read(session_id: &str, branch_id: &str) -> HeldRead {
    let (arrived, waiting, publishing, release) = hold(session_id, branch_id, Stage::Captured);
    HeldRead {
        session: session_id.to_owned(),
        branch: branch_id.to_owned(),
        stage: Stage::Captured,
        arrived,
        waiting,
        publishing,
        release,
    }
}

pub fn hold_read_after_check(session_id: &str, branch_id: &str) -> HeldRead {
    let (arrived, waiting, publishing, release) = hold(session_id, branch_id, Stage::Checked);
    HeldRead {
        session: session_id.to_owned(),
        branch: branch_id.to_owned(),
        stage: Stage::Checked,
        arrived,
        waiting,
        publishing,
        release,
    }
}

type Receivers = (
    mpsc::UnboundedReceiver<()>,
    mpsc::UnboundedReceiver<()>,
    mpsc::UnboundedReceiver<()>,
    watch::Sender<bool>,
);

fn hold(session_id: &str, branch_id: &str, stage: Stage) -> Receivers {
    let (arrived, arrivals) = mpsc::unbounded_channel();
    let (waiting, waits) = mpsc::unbounded_channel();
    let (publishing, publishes) = mpsc::unbounded_channel();
    let (release, released) = watch::channel(false);
    let mut holds = HOLDS.lock().unwrap();
    holds.retain(|(session, branch, held, ..)| {
        session != session_id || branch != branch_id || *held != stage
    });
    holds.push((
        session_id.to_owned(),
        branch_id.to_owned(),
        stage,
        arrived,
        waiting,
        publishing,
        released,
    ));
    (arrivals, waits, publishes, release)
}

type Signal = mpsc::UnboundedSender<()>;
type Armed = (Signal, Signal, Signal, watch::Receiver<bool>);

fn armed(session_id: &str, branch_id: &str) -> Option<Armed> {
    let holds = HOLDS.lock().unwrap();
    let (_, _, _, arrived, waiting, publishing, release) = holds
        .iter()
        .find(|(session, branch, ..)| session == session_id && branch == branch_id)?;
    Some((
        arrived.clone(),
        waiting.clone(),
        publishing.clone(),
        release.clone(),
    ))
}

fn stopped(
    session_id: &str,
    branch_id: &str,
    stage: Stage,
) -> Option<(Signal, watch::Receiver<bool>)> {
    let holds = HOLDS.lock().unwrap();
    let (_, _, _, arrived, _, _, release) = holds.iter().find(|(session, branch, held, ..)| {
        session == session_id && branch == branch_id && *held == stage
    })?;
    Some((arrived.clone(), release.clone()))
}

async fn stop(session_id: &str, branch_id: &str, stage: Stage) {
    let Some((arrived, mut release)) = stopped(session_id, branch_id, stage) else {
        return;
    };
    let _ = arrived.send(());
    while !*release.borrow_and_update() {
        if release.changed().await.is_err() {
            return;
        }
    }
}

pub(super) async fn read_captured(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::Captured).await;
}

pub(crate) async fn read_checked(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::Checked).await;
}

pub(crate) fn read_stage(key: &str, stage: &str) {
    tokio::runtime::Handle::current().block_on(stop(key, stage, Stage::Checked))
}

pub(super) async fn rebuild_stopped(session_id: &str, branch_id: &str) {
    stop(session_id, branch_id, Stage::Rebuild).await;
}

pub(super) fn read_waiting(session_id: &str, branch_id: &str) {
    if let Some((_, waiting, _, _)) = armed(session_id, branch_id) {
        let _ = waiting.send(());
    }
}

pub(crate) fn host_order_blocked(session_id: &str) {
    read_waiting(session_id, "host-order");
}

pub(super) fn read_publishing(session_id: &str, branch_id: &str) {
    if let Some((_, _, publishing, _)) = armed(session_id, branch_id) {
        let _ = publishing.send(());
    }
}

static INSTRUCTION_READS: Mutex<std::collections::BTreeMap<std::path::PathBuf, usize>> =
    Mutex::new(std::collections::BTreeMap::new());

pub fn instruction_reads(path: &std::path::Path) -> usize {
    INSTRUCTION_READS
        .lock()
        .unwrap()
        .get(path)
        .copied()
        .unwrap_or_default()
}

pub(crate) fn instruction_read(path: &std::path::Path) {
    *INSTRUCTION_READS
        .lock()
        .unwrap()
        .entry(path.to_owned())
        .or_default() += 1;
}
