use rutis::host::PluginId;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::{mpsc, oneshot, watch};

pub(super) type DefaultHold = (oneshot::Sender<u64>, oneshot::Receiver<()>);

pub fn hold_next_default(
    tree: &super::TimelineTree,
) -> (oneshot::Receiver<u64>, oneshot::Sender<()>) {
    let (published, wait) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let mut hold = tree.default_hold.lock().unwrap();
    assert!(hold.replace((published, resume)).is_none());
    (wait, release)
}

pub(super) async fn default_published(tree: &super::TimelineTree, sequence: u64) {
    let hold = tree.default_hold.lock().unwrap().take();
    if let Some((published, resume)) = hold {
        let _ = published.send(sequence);
        let _ = resume.await;
    }
}

type Hold = (String, mpsc::UnboundedSender<String>, watch::Receiver<bool>);
static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

pub struct HeldWriters {
    session: String,
    arrived: mpsc::UnboundedReceiver<String>,
    release: watch::Sender<bool>,
}
impl HeldWriters {
    pub async fn arrived(&mut self) -> String {
        self.arrived.recv().await.unwrap_or_default()
    }
    pub fn release(&self) {
        self.release.send_replace(true);
    }
}
impl Drop for HeldWriters {
    fn drop(&mut self) {
        self.release.send_replace(true);
        let session = std::mem::take(&mut self.session);
        HOLDS
            .lock()
            .unwrap()
            .retain(|(held, _, _)| *held != session);
    }
}

pub fn hold_writers(session_id: &str) -> HeldWriters {
    let (arrived, wait) = mpsc::unbounded_channel();
    let (release, released) = watch::channel(false);
    HOLDS
        .lock()
        .unwrap()
        .push((session_id.to_owned(), arrived, released));
    HeldWriters {
        session: session_id.to_owned(),
        arrived: wait,
        release,
    }
}

pub(crate) async fn writers(session_id: &str, branch: &str) {
    let found = {
        let holds = HOLDS.lock().unwrap();
        holds
            .iter()
            .find(|(held, _, _)| held == session_id)
            .map(|(_, arrived, released)| (arrived.clone(), released.clone()))
    };
    let Some((arrived, mut released)) = found else {
        return;
    };
    let _ = arrived.send(branch.to_owned());
    loop {
        if *released.borrow_and_update() {
            return;
        }
        if released.changed().await.is_err() {
            return;
        }
    }
}

type EndHold = (
    String,
    String,
    mpsc::UnboundedSender<()>,
    watch::Receiver<bool>,
);
static ENDS: Mutex<Vec<EndHold>> = Mutex::new(Vec::new());

pub struct HeldEnd {
    session: String,
    line: String,
    arrived: mpsc::UnboundedReceiver<()>,
    release: watch::Sender<bool>,
}
impl HeldEnd {
    pub async fn arrived(&mut self) {
        let _ = self.arrived.recv().await;
    }
    pub fn release(&self) {
        self.release.send_replace(true);
    }
}
impl Drop for HeldEnd {
    fn drop(&mut self) {
        self.release.send_replace(true);
        let session = std::mem::take(&mut self.session);
        let line = std::mem::take(&mut self.line);
        ENDS.lock()
            .unwrap()
            .retain(|(held_session, held_line, ..)| *held_session != session || *held_line != line);
    }
}

pub fn hold_end_record(session_id: &str, line: &str) -> HeldEnd {
    let (arrived, arrivals) = mpsc::unbounded_channel();
    let (release, released) = watch::channel(false);
    ENDS.lock()
        .unwrap()
        .push((session_id.to_owned(), line.to_owned(), arrived, released));
    HeldEnd {
        session: session_id.to_owned(),
        line: line.to_owned(),
        arrived: arrivals,
        release,
    }
}

pub(crate) async fn end_record(session_id: &str, line: &str) {
    let found = {
        let ends = ENDS.lock().unwrap();
        ends.iter()
            .find(|(held_session, held_line, ..)| held_session == session_id && held_line == line)
            .map(|(_, _, arrived, released)| (arrived.clone(), released.clone()))
    };
    let Some((arrived, mut released)) = found else {
        return;
    };
    let _ = arrived.send(());
    loop {
        if *released.borrow_and_update() {
            return;
        }
        if released.changed().await.is_err() {
            return;
        }
    }
}

static RESTORE_DELAYS: Mutex<Vec<(String, std::time::Duration)>> = Mutex::new(Vec::new());

pub struct SlowRestore {
    session: String,
}
impl Drop for SlowRestore {
    fn drop(&mut self) {
        let session = std::mem::take(&mut self.session);
        RESTORE_DELAYS
            .lock()
            .unwrap()
            .retain(|(held, _)| *held != session);
    }
}

pub fn slow_restore_steps(session_id: &str, delay: std::time::Duration) -> SlowRestore {
    RESTORE_DELAYS
        .lock()
        .unwrap()
        .push((session_id.to_owned(), delay));
    SlowRestore {
        session: session_id.to_owned(),
    }
}

pub(crate) async fn restore_step(session_id: &str) {
    let delay = {
        let delays = RESTORE_DELAYS.lock().unwrap();
        delays
            .iter()
            .find(|(held, _)| held == session_id)
            .map(|(_, delay)| *delay)
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
}

type Resolutions = Arc<Mutex<Vec<PluginId>>>;
static IDENTITY_RESOLUTIONS: Mutex<Vec<(String, Resolutions)>> = Mutex::new(Vec::new());

pub struct IdentityResolutions {
    session: String,
    ids: Resolutions,
}
impl IdentityResolutions {
    pub fn ids(&self) -> Vec<PluginId> {
        self.ids.lock().unwrap().clone()
    }
    pub fn count(&self) -> usize {
        self.ids.lock().unwrap().len()
    }
}
impl Drop for IdentityResolutions {
    fn drop(&mut self) {
        let session = std::mem::take(&mut self.session);
        IDENTITY_RESOLUTIONS
            .lock()
            .unwrap()
            .retain(|(held, _)| *held != session);
    }
}

pub fn count_identity_resolutions(session_id: &str) -> IdentityResolutions {
    let ids = Arc::new(Mutex::new(Vec::new()));
    IDENTITY_RESOLUTIONS
        .lock()
        .unwrap()
        .push((session_id.to_owned(), ids.clone()));
    IdentityResolutions {
        session: session_id.to_owned(),
        ids,
    }
}

pub(crate) fn identity_resolved(session_id: &str, id: PluginId) {
    let ids = {
        let resolutions = IDENTITY_RESOLUTIONS.lock().unwrap();
        resolutions
            .iter()
            .find(|(held, _)| held == session_id)
            .map(|(_, ids)| ids.clone())
    };
    if let Some(ids) = ids {
        ids.lock().unwrap().push(id);
    }
}
