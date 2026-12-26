use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FILE_CHANGES_DEBOUNCE_MS: u64 = 75;
/// Grace period before emitting a delete event so atomic editor saves
/// (`write tmp -> rename over target`) are coalesced into `update` instead of deleting state.
const TRANSIENT_MISSING_GRACE_MS: u64 = 150;
const MAX_BUFFERED_EVENTS: usize = 30_000;
const MAX_EVENT_CHUNK_SIZE: usize = 500;
const POLL_FALLBACK_INTERVAL_MS: u64 = 5_000;
const MAX_POLL_QUEUE: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WatcherEventType {
    Create,
    Update,
    Delete,
    Overflow,
    RootDeleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherEvent {
    pub path: String,
    #[serde(rename = "type")]
    pub event_type: WatcherEventType,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchRequest {
    pub id: String,
    pub root_path: String,
    #[serde(default = "default_purpose")]
    pub purpose: String,
    #[serde(default = "default_host_kind")]
    pub host_kind: String,
    #[serde(default = "default_true")]
    pub recursive: bool,
    #[serde(default)]
    pub includes: Vec<String>,
    #[serde(default)]
    pub excludes: Vec<String>,
    #[serde(default)]
    pub fallback_mode: Option<String>,
}

fn default_purpose() -> String {
    "workspace-content".to_string()
}

fn default_host_kind() -> String {
    "content".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherEventBatch {
    pub watch_id: String,
    pub root_path: String,
    pub purpose: String,
    pub host_kind: String,
    pub mode: String,
    pub events: Vec<WatcherEvent>,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherStatus {
    pub watch_id: String,
    pub root_path: String,
    pub purpose: String,
    pub host_kind: String,
    pub health: String,
    pub mode: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WatcherNotification {
    #[serde(rename = "file-watcher:event-batch")]
    Batch { batch: WatcherEventBatch },
    #[serde(rename = "file-watcher:status")]
    Status { status: WatcherStatus },
}

pub type WatcherEventSink = Arc<dyn Fn(WatcherNotification) + Send + Sync + 'static>;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn normalize_event_key(file_path: &str) -> String {
    let trimmed = if cfg!(target_os = "macos") {
        file_path.strip_prefix("/private").unwrap_or(file_path)
    } else {
        file_path
    };
    let mut normalized = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        normalized.push(comp);
    }
    let s = normalized.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

fn is_descendant_of(candidate: &str, parent: &str) -> bool {
    let cand = Path::new(candidate);
    let par = Path::new(parent);
    cand != par && cand.starts_with(par)
}

fn is_equal_or_descendant(target: &str, base: &str) -> bool {
    let norm_t = normalize_event_key(target);
    let norm_b = normalize_event_key(base);
    norm_t == norm_b || is_descendant_of(&norm_t, &norm_b)
}

fn merge_event(previous: WatcherEvent, next: WatcherEvent) -> Option<WatcherEvent> {
    if matches!(
        previous.event_type,
        WatcherEventType::Overflow | WatcherEventType::RootDeleted
    ) {
        return Some(previous);
    }
    match (&previous.event_type, &next.event_type) {
        (WatcherEventType::Create, WatcherEventType::Delete) => None,
        (WatcherEventType::Delete, WatcherEventType::Create) => Some(WatcherEvent {
            path: next.path,
            event_type: WatcherEventType::Update,
        }),
        (WatcherEventType::Create, WatcherEventType::Update) => Some(previous),
        _ => Some(next),
    }
}

/// Coalesces a batch of raw watcher events matching `eventCoalescer.ts` semantics:
/// - `create + delete` cancels out
/// - `delete + create` merges to `update` (atomic save)
/// - `create + update` remains `create`
/// - Deleting a parent directory absorbs descendant `delete` events.
pub fn coalesce_watcher_events(events: Vec<WatcherEvent>) -> Vec<WatcherEvent> {
    let mut order: Vec<String> = Vec::new();
    let mut by_path: HashMap<String, WatcherEvent> = HashMap::new();

    for ev in events {
        let key = normalize_event_key(&ev.path);
        match by_path.remove(&key) {
            None => {
                order.push(key.clone());
                by_path.insert(key, ev);
            }
            Some(prev) => {
                if let Some(merged) = merge_event(prev, ev) {
                    by_path.insert(key, merged);
                }
            }
        }
    }

    let merged: Vec<WatcherEvent> = order
        .into_iter()
        .filter_map(|k| by_path.remove(&k))
        .collect();

    let deleted_parents: Vec<String> = merged
        .iter()
        .filter(|e| e.event_type == WatcherEventType::Delete)
        .map(|e| normalize_event_key(&e.path))
        .collect();

    merged
        .into_iter()
        .filter(|ev| {
            if ev.event_type != WatcherEventType::Delete {
                return true;
            }
            let norm = normalize_event_key(&ev.path);
            !deleted_parents
                .iter()
                .any(|parent| parent != &norm && is_descendant_of(&norm, parent))
        })
        .collect()
}

fn should_exclude(path: &str, excludes: &[String]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    excludes.iter().any(|ex| {
        if Path::new(ex).is_absolute() {
            is_equal_or_descendant(path, ex)
        } else {
            Path::new(path)
                .components()
                .any(|c| c.as_os_str().to_string_lossy() == ex.as_str())
        }
    })
}

fn should_include(path: &str, includes: &[String]) -> bool {
    if includes.is_empty() {
        return true;
    }
    includes.iter().any(|inc| is_equal_or_descendant(path, inc))
}

struct ActiveWatchHandle {
    disposed: Arc<AtomicBool>,
    _watcher: Option<RecommendedWatcher>,
}

struct QueuedEvent {
    seq: u64,
    notification: WatcherNotification,
}

pub struct FileWatcherManager {
    watches: Arc<Mutex<HashMap<String, ActiveWatchHandle>>>,
    sink: WatcherEventSink,
    poll_queue: Arc<Mutex<VecDeque<QueuedEvent>>>,
    next_seq: Arc<AtomicU64>,
}

impl FileWatcherManager {
    pub fn new(sink: WatcherEventSink) -> Self {
        Self {
            watches: Arc::new(Mutex::new(HashMap::new())),
            sink,
            poll_queue: Arc::new(Mutex::new(VecDeque::new())),
            next_seq: Arc::new(AtomicU64::new(1)),
        }
    }

    fn emit(&self, notification: WatcherNotification) {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut q) = self.poll_queue.lock() {
            q.push_back(QueuedEvent {
                seq,
                notification: notification.clone(),
            });
            while q.len() > MAX_POLL_QUEUE {
                q.pop_front();
            }
        }
        (self.sink)(notification);
    }

    pub fn poll_since(&self, since_seq: u64) -> (u64, Vec<WatcherNotification>) {
        let mut latest = since_seq;
        let mut out = Vec::new();
        if let Ok(q) = self.poll_queue.lock() {
            for item in q.iter() {
                if item.seq > since_seq {
                    latest = item.seq;
                    out.push(item.notification.clone());
                }
            }
        }
        (latest, out)
    }

    pub fn watch(&self, request: WatchRequest) -> Result<(), String> {
        self.unwatch(&request.id);
        let root_path = PathBuf::from(&request.root_path);
        let disposed = Arc::new(AtomicBool::new(false));
        let buffer: Arc<Mutex<Vec<WatcherEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let pending_deletes: Arc<Mutex<HashMap<String, (String, Instant)>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let mode = Arc::new(Mutex::new("native".to_string()));
        let req_clone = request.clone();
        let disposed_cb = Arc::clone(&disposed);
        let buffer_cb = Arc::clone(&buffer);
        let deletes_cb = Arc::clone(&pending_deletes);

        let watcher_res: Result<RecommendedWatcher, notify::Error> =
            RecommendedWatcher::new(
                move |res: Result<Event, notify::Error>| {
                    if disposed_cb.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(event) = res else {
                        return;
                    };
                    let mut incoming = Vec::new();
                    for path in event.paths {
                        let p_str = path.to_string_lossy().into_owned();
                        if should_exclude(&p_str, &req_clone.excludes)
                            || !should_include(&p_str, &req_clone.includes)
                        {
                            continue;
                        }
                        let ev_type = match event.kind {
                            EventKind::Create(_) => WatcherEventType::Create,
                            EventKind::Modify(_) => WatcherEventType::Update,
                            EventKind::Remove(_) => WatcherEventType::Delete,
                            _ => continue,
                        };
                        if ev_type == WatcherEventType::Delete {
                            // Hold delete in transient missing-grace table so atomic saves
                            // (`unlink + rename`) become `Update` instead of false `Delete`.
                            if let Ok(mut dels) = deletes_cb.lock() {
                                dels.insert(normalize_event_key(&p_str), (p_str, Instant::now()));
                            }
                            continue;
                        }
                        // If a create/update arrives for a path currently in missing-grace,
                        // convert it into an Update and clear the pending delete!
                        let was_pending_delete = deletes_cb
                            .lock()
                            .ok()
                            .and_then(|mut dels| dels.remove(&normalize_event_key(&p_str)))
                            .is_some();
                        incoming.push(WatcherEvent {
                            path: p_str,
                            event_type: if was_pending_delete {
                                WatcherEventType::Update
                            } else {
                                ev_type
                            },
                        });
                    }
                    if incoming.is_empty() {
                        return;
                    }
                    if let Ok(mut buf) = buffer_cb.lock() {
                        if buf.len() + incoming.len() <= MAX_BUFFERED_EVENTS {
                            buf.extend(incoming);
                        } else {
                            buf.clear();
                            buf.push(WatcherEvent {
                                path: req_clone.root_path.clone(),
                                event_type: WatcherEventType::Overflow,
                            });
                        }
                    }
                },
                Config::default(),
            );

        let rec_mode = if request.recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };

        let mut active_watcher = None;
        let mut native_failed_msg = None;
        match watcher_res {
            Ok(mut w) => {
                if let Err(err) = w.watch(&root_path, rec_mode) {
                    native_failed_msg = Some(err.to_string());
                } else {
                    active_watcher = Some(w);
                }
            }
            Err(err) => {
                native_failed_msg = Some(err.to_string());
            }
        }

        if let Some(err_msg) = native_failed_msg {
            let fallback = request
                .fallback_mode
                .clone()
                .unwrap_or_else(|| "snapshot-polling".to_string());
            if let Ok(mut m) = mode.lock() {
                *m = fallback.clone();
            }
            self.emit(WatcherNotification::Status {
                status: WatcherStatus {
                    watch_id: request.id.clone(),
                    root_path: request.root_path.clone(),
                    purpose: request.purpose.clone(),
                    host_kind: request.host_kind.clone(),
                    health: "degraded".into(),
                    mode: fallback.clone(),
                    reason: "fallback-started".into(),
                    message: Some(err_msg),
                    version: now_ms(),
                },
            });
            self.spawn_polling_fallback(request.clone(), Arc::clone(&disposed), fallback);
        } else {
            self.emit(WatcherNotification::Status {
                status: WatcherStatus {
                    watch_id: request.id.clone(),
                    root_path: request.root_path.clone(),
                    purpose: request.purpose.clone(),
                    host_kind: request.host_kind.clone(),
                    health: "healthy".into(),
                    mode: "native".into(),
                    reason: "ready".into(),
                    message: None,
                    version: now_ms(),
                },
            });
        }

        // Background flush & missing-grace worker for this watch.
        let flush_disposed = Arc::clone(&disposed);
        let flush_buf = Arc::clone(&buffer);
        let flush_deletes = Arc::clone(&pending_deletes);
        let flush_req = request.clone();
        let flush_mode = Arc::clone(&mode);
        let flush_sink = Arc::clone(&self.sink);
        let flush_queue = Arc::clone(&self.poll_queue);
        let flush_seq = Arc::clone(&self.next_seq);

        thread::Builder::new()
            .name(format!("deepchat-watch-flush-{}", &request.id))
            .spawn(move || {
                let grace = Duration::from_millis(TRANSIENT_MISSING_GRACE_MS);
                let debounce = Duration::from_millis(FILE_CHANGES_DEBOUNCE_MS);
                while !flush_disposed.load(Ordering::SeqCst) {
                    thread::sleep(debounce);
                    if flush_disposed.load(Ordering::SeqCst) {
                        break;
                    }
                    // Resolve expired missing-grace deletes.
                    let mut matured = Vec::new();
                    if let Ok(mut dels) = flush_deletes.lock() {
                        let now = Instant::now();
                        let expired_keys: Vec<String> = dels
                            .iter()
                            .filter(|(_, (_, seen_at))| now.duration_since(*seen_at) >= grace)
                            .map(|(k, _)| k.clone())
                            .collect();
                        for key in expired_keys {
                            if let Some((orig_path, _)) = dels.remove(&key) {
                                if Path::new(&orig_path).exists() {
                                    // Path reappeared during atomic save -> emit Update, never Delete!
                                    matured.push(WatcherEvent {
                                        path: orig_path,
                                        event_type: WatcherEventType::Update,
                                    });
                                } else if normalize_event_key(&orig_path)
                                    == normalize_event_key(&flush_req.root_path)
                                {
                                    matured.push(WatcherEvent {
                                        path: orig_path,
                                        event_type: WatcherEventType::RootDeleted,
                                    });
                                } else {
                                    matured.push(WatcherEvent {
                                        path: orig_path,
                                        event_type: WatcherEventType::Delete,
                                    });
                                }
                            }
                        }
                    }

                    let mut raw = {
                        let Ok(mut buf) = flush_buf.lock() else {
                            continue;
                        };
                        std::mem::take(&mut *buf)
                    };
                    raw.extend(matured);
                    if raw.is_empty() {
                        continue;
                    }

                    let events = if flush_req.purpose == "workspace-git" {
                        raw
                    } else {
                        coalesce_watcher_events(raw)
                    };
                    if events.is_empty() {
                        continue;
                    }

                    let current_mode = flush_mode
                        .lock()
                        .map(|m| m.clone())
                        .unwrap_or_else(|_| "native".into());
                    for chunk in events.chunks(MAX_EVENT_CHUNK_SIZE) {
                        let notif = WatcherNotification::Batch {
                            batch: WatcherEventBatch {
                                watch_id: flush_req.id.clone(),
                                root_path: flush_req.root_path.clone(),
                                purpose: flush_req.purpose.clone(),
                                host_kind: flush_req.host_kind.clone(),
                                mode: current_mode.clone(),
                                events: chunk.to_vec(),
                                version: now_ms(),
                            },
                        };
                        let seq = flush_seq.fetch_add(1, Ordering::SeqCst);
                        if let Ok(mut q) = flush_queue.lock() {
                            q.push_back(QueuedEvent {
                                seq,
                                notification: notif.clone(),
                            });
                            while q.len() > MAX_POLL_QUEUE {
                                q.pop_front();
                            }
                        }
                        (flush_sink)(notif);
                    }
                }
            })
            .ok();

        if let Ok(mut map) = self.watches.lock() {
            map.insert(
                request.id,
                ActiveWatchHandle {
                    disposed,
                    _watcher: active_watcher,
                },
            );
        }
        Ok(())
    }

    fn spawn_polling_fallback(
        &self,
        request: WatchRequest,
        disposed: Arc<AtomicBool>,
        mode: String,
    ) {
        let sink = Arc::clone(&self.sink);
        let queue = Arc::clone(&self.poll_queue);
        let seq_gen = Arc::clone(&self.next_seq);
        thread::Builder::new()
            .name(format!("deepchat-watch-poll-{}", &request.id))
            .spawn(move || {
                let targets = if request.includes.is_empty() {
                    vec![request.root_path.clone()]
                } else {
                    request.includes.clone()
                };
                let mut prev = read_path_signatures(&targets);
                let mut root_missing = false;
                while !disposed.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(POLL_FALLBACK_INTERVAL_MS));
                    if disposed.load(Ordering::SeqCst) {
                        break;
                    }
                    if !Path::new(&request.root_path).exists() {
                        if !root_missing {
                            root_missing = true;
                            let notif = WatcherNotification::Batch {
                                batch: WatcherEventBatch {
                                    watch_id: request.id.clone(),
                                    root_path: request.root_path.clone(),
                                    purpose: request.purpose.clone(),
                                    host_kind: request.host_kind.clone(),
                                    mode: mode.clone(),
                                    events: vec![WatcherEvent {
                                        path: request.root_path.clone(),
                                        event_type: WatcherEventType::RootDeleted,
                                    }],
                                    version: now_ms(),
                                },
                            };
                            let seq = seq_gen.fetch_add(1, Ordering::SeqCst);
                            if let Ok(mut q) = queue.lock() {
                                q.push_back(QueuedEvent {
                                    seq,
                                    notification: notif.clone(),
                                });
                            }
                            (sink)(notif);
                        }
                        continue;
                    }
                    let next = read_path_signatures(&targets);
                    if root_missing {
                        root_missing = false;
                        prev = next;
                        continue;
                    }
                    let mut all_keys: HashSet<&String> = prev.keys().collect();
                    all_keys.extend(next.keys());
                    let mut events = Vec::new();
                    for k in all_keys {
                        if prev.get(k) != next.get(k) {
                            let ev_type = if !next.contains_key(k) {
                                WatcherEventType::Delete
                            } else if prev.contains_key(k) {
                                WatcherEventType::Update
                            } else {
                                WatcherEventType::Create
                            };
                            events.push(WatcherEvent {
                                path: k.clone(),
                                event_type: ev_type,
                            });
                        }
                    }
                    prev = next;
                    if !events.is_empty() {
                        let notif = WatcherNotification::Batch {
                            batch: WatcherEventBatch {
                                watch_id: request.id.clone(),
                                root_path: request.root_path.clone(),
                                purpose: request.purpose.clone(),
                                host_kind: request.host_kind.clone(),
                                mode: mode.clone(),
                                events,
                                version: now_ms(),
                            },
                        };
                        let seq = seq_gen.fetch_add(1, Ordering::SeqCst);
                        if let Ok(mut q) = queue.lock() {
                            q.push_back(QueuedEvent {
                                seq,
                                notification: notif.clone(),
                            });
                        }
                        (sink)(notif);
                    }
                }
            })
            .ok();
    }

    pub fn unwatch(&self, watch_id: &str) {
        if let Ok(mut map) = self.watches.lock() {
            if let Some(handle) = map.remove(watch_id) {
                handle.disposed.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut map) = self.watches.lock() {
            for (_, handle) in map.drain() {
                handle.disposed.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn handle_rpc(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "watcher.watch" => {
                let req: WatchRequest = serde_json::from_value(params.clone())
                    .map_err(|e| format!("invalid watcher.watch params: {e}"))?;
                self.watch(req)?;
                Ok(json!({ "ok": true }))
            }
            "watcher.unwatch" => {
                let watch_id = params
                    .get("watchId")
                    .or_else(|| params.get("id"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "watcher.unwatch requires watchId".to_string())?;
                self.unwatch(watch_id);
                Ok(json!({ "ok": true }))
            }
            "watcher.poll" => {
                let since = params
                    .get("sinceSeq")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let (latest_seq, notifications) = self.poll_since(since);
                Ok(json!({
                    "latestSeq": latest_seq,
                    "notifications": notifications,
                }))
            }
            _ => Err(format!("unsupported watcher method: {method}")),
        }
    }
}

fn read_path_signatures(targets: &[String]) -> HashMap<String, String> {
    let mut sigs = HashMap::new();
    for target in targets {
        visit_signatures(Path::new(target), &mut sigs, 0);
    }
    sigs
}

fn visit_signatures(path: &Path, out: &mut HashMap<String, String>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    out.insert(
        path.to_string_lossy().into_owned(),
        format!("{mtime}:{}", meta.len()),
    );
    if meta.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                if out.len() >= 10_000 {
                    break;
                }
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if matches!(
                    name_str.as_ref(),
                    "node_modules" | "target" | ".next" | "dist" | "build" | "__pycache__"
                ) {
                    continue;
                }
                let child = entry.path();
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    visit_signatures(&child, out, depth + 1);
                } else if let Ok(cmeta) = entry.metadata() {
                    let cmtime = cmeta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    out.insert(
                        child.to_string_lossy().into_owned(),
                        format!("{cmtime}:{}", cmeta.len()),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescer_handles_atomic_save_and_deleted_parent() {
        let events = vec![
            WatcherEvent {
                path: "/tmp/ws/a.txt".into(),
                event_type: WatcherEventType::Delete,
            },
            WatcherEvent {
                path: "/tmp/ws/a.txt".into(),
                event_type: WatcherEventType::Create,
            },
            WatcherEvent {
                path: "/tmp/ws/temp.tmp".into(),
                event_type: WatcherEventType::Create,
            },
            WatcherEvent {
                path: "/tmp/ws/temp.tmp".into(),
                event_type: WatcherEventType::Delete,
            },
            WatcherEvent {
                path: "/tmp/ws/dir".into(),
                event_type: WatcherEventType::Delete,
            },
            WatcherEvent {
                path: "/tmp/ws/dir/child.ts".into(),
                event_type: WatcherEventType::Delete,
            },
        ];
        let out = coalesce_watcher_events(events);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].path, "/tmp/ws/a.txt");
        assert_eq!(out[0].event_type, WatcherEventType::Update);
        assert_eq!(out[1].path, "/tmp/ws/dir");
        assert_eq!(out[1].event_type, WatcherEventType::Delete);
    }

    #[test]
    fn watcher_detects_atomic_rename_without_false_delete() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("doc.md");
        std::fs::write(&target, "v1").unwrap();

        let batches = Arc::new(Mutex::new(Vec::<WatcherEventBatch>::new()));
        let batches_clone = Arc::clone(&batches);
        let mgr = FileWatcherManager::new(Arc::new(move |notif| {
            if let WatcherNotification::Batch { batch } = notif {
                batches_clone.lock().unwrap().push(batch);
            }
        }));

        mgr.watch(WatchRequest {
            id: "w1".into(),
            root_path: dir.path().to_string_lossy().into_owned(),
            purpose: "workspace-content".into(),
            host_kind: "content".into(),
            recursive: true,
            includes: Vec::new(),
            excludes: Vec::new(),
            fallback_mode: None,
        })
        .unwrap();

        // Give OS watcher a brief moment to register
        thread::sleep(Duration::from_millis(120));

        // Simulate atomic save: write sibling temp file and rename over target
        let tmp = dir.path().join(".doc.md.tmp");
        std::fs::write(&tmp, "v2").unwrap();
        std::fs::rename(&tmp, &target).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_doc_event = false;
        let mut saw_doc_delete = false;
        while Instant::now() < deadline {
            {
                let guard = batches.lock().unwrap();
                for b in guard.iter() {
                    for ev in &b.events {
                        if ev.path.ends_with("doc.md") {
                            saw_doc_event = true;
                            if ev.event_type == WatcherEventType::Delete {
                                saw_doc_delete = true;
                            }
                        }
                    }
                }
            }
            if saw_doc_event {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        // Wait past the missing-grace window to confirm no delayed delete is emitted
        thread::sleep(Duration::from_millis(TRANSIENT_MISSING_GRACE_MS + 100));
        {
            let guard = batches.lock().unwrap();
            for b in guard.iter() {
                for ev in &b.events {
                    if ev.path.ends_with("doc.md") && ev.event_type == WatcherEventType::Delete {
                        saw_doc_delete = true;
                    }
                }
            }
        }
        assert!(saw_doc_event, "expected update/create event for doc.md");
        assert!(
            !saw_doc_delete,
            "atomic rename must NOT emit a false delete for doc.md"
        );
        mgr.shutdown();
    }
}
