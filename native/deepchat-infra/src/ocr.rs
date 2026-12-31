use crate::imaging;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
#[cfg(target_os = "macos")]
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use uuid::Uuid;

pub const OCR_MAX_PENDING_TASKS: usize = 8;
pub const OCR_MAX_CONSECUTIVE_INTERACTIVE: usize = 4;
pub const OCR_DEFAULT_MAX_CACHE_BYTES: usize = 256 * 1024 * 1024;
pub const OCR_CACHE_TTL_MS: u64 = 90 * 24 * 60 * 60 * 1_000;
pub const OCR_MAX_INPUT_BYTES: usize = 50 * 1024 * 1024;
const RUST_OCR_CORE_VERSION: &str = "dim-ocr-native-1.0.0";
const RUST_OCR_BUNDLE_ID: &str = "deepchat-native-ocr-v1";
const OCR_TEMP_PREFIX: &str = "deepchat-rust-ocr-";
const OCR_DEFAULT_PATH_DOCUMENT_TOKEN_LIMIT: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OcrPriority {
    Interactive,
    Background,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrStageStatus {
    pub provider_chain: Vec<String>,
    pub precision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrEngineInfo {
    pub core_version: String,
    pub model_bundle_id: String,
    pub requested_backend: String,
    pub strategy: String,
    pub detection: OcrStageStatus,
    pub recognition: OcrStageStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrCacheStats {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistence_unavailable_reason: Option<String>,
    pub entry_count: usize,
    pub logical_bytes: usize,
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrImageResult {
    pub text: String,
    pub token_count: usize,
    pub truncated: bool,
    pub mime_type: String,
    pub image_width: u32,
    pub image_height: u32,
    pub strategy: String,
    pub engine: OcrEngineInfo,
    pub cache_hit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrDocumentPageSpan {
    pub page_number: u32,
    pub start: usize,
    pub end: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrDocumentResult {
    pub text: String,
    pub token_count: usize,
    pub truncated: bool,
    pub mime_type: String,
    pub page_spans: Vec<OcrDocumentPageSpan>,
    pub artifact_termination: String,
    pub generation_output_limit_reached: bool,
    pub generation_token_limit: usize,
    pub emitted_pages: usize,
    pub engine: OcrEngineInfo,
    pub cache_hit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEntry {
    payload_json: String,
    logical_bytes: usize,
    last_accessed_ms: u64,
    expires_at_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheEnvelope {
    entries: HashMap<String, CachedEntry>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn estimate_tokens(text: &str) -> usize {
    // Fast conservative token estimate (~4 chars/token, higher for CJK)
    let mut units = 0usize;
    for ch in text.chars() {
        units += if ch.is_ascii() { 1 } else { 3 };
    }
    units.div_ceil(4)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Encrypted OCR cache persisted as AES-256-GCM ciphertext in `<userData>/ocr/ocr-cache.enc`.
struct EncryptedOcrCache {
    cache_file: PathBuf,
    key: Option<[u8; 32]>,
    max_bytes: usize,
    entries: HashMap<String, CachedEntry>,
    logical_bytes: usize,
}

impl EncryptedOcrCache {
    fn open(user_data_dir: &Path, master_key: Option<[u8; 32]>) -> Self {
        let ocr_dir = user_data_dir.join("ocr");
        let _ = std::fs::create_dir_all(&ocr_dir);
        let cache_file = ocr_dir.join("ocr-cache.enc");

        // Derive dedicated subkey from master key if available
        let key = master_key.map(|mk| {
            let mut h = Sha256::new();
            h.update(b"deepchat-ocr-cache-key-v1:");
            h.update(mk);
            let digest = h.finalize();
            let mut out = [0u8; 32];
            out.copy_from_slice(&digest);
            out
        });

        let mut cache = Self {
            cache_file,
            key,
            max_bytes: OCR_DEFAULT_MAX_CACHE_BYTES,
            entries: HashMap::new(),
            logical_bytes: 0,
        };
        cache.load_from_disk();
        cache
    }

    fn load_from_disk(&mut self) {
        let Some(key) = self.key else {
            return;
        };
        let Ok(raw) = std::fs::read(&self.cache_file) else {
            return;
        };
        if raw.len() <= 12 {
            return;
        }
        let cipher = Aes256Gcm::new_from_slice(&key).ok();
        let Some(cipher) = cipher else {
            return;
        };
        let nonce = Nonce::from_slice(&raw[..12]);
        let Ok(plain) = cipher.decrypt(nonce, &raw[12..]) else {
            return;
        };
        if let Ok(env) = serde_json::from_slice::<CacheEnvelope>(&plain) {
            let now = now_ms();
            for (k, entry) in env.entries {
                if entry.expires_at_ms > now {
                    self.logical_bytes += entry.logical_bytes;
                    self.entries.insert(k, entry);
                }
            }
        }
    }

    fn persist(&self) {
        let Some(key) = self.key else {
            return;
        };
        let Ok(cipher) = Aes256Gcm::new_from_slice(&key) else {
            return;
        };
        let env = CacheEnvelope {
            entries: self.entries.clone(),
        };
        let Ok(plain) = serde_json::to_vec(&env) else {
            return;
        };
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let Ok(ciphertext) = cipher.encrypt(nonce, plain.as_slice()) else {
            return;
        };
        let mut out = Vec::with_capacity(12 + ciphertext.len());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        let tmp = self.cache_file.with_extension("enc.tmp");
        if std::fs::write(&tmp, &out).is_ok() {
            let _ = std::fs::rename(&tmp, &self.cache_file);
        }
    }

    fn get(&mut self, key: &str) -> Option<String> {
        let now = now_ms();
        let expired = self
            .entries
            .get(key)
            .map(|e| e.expires_at_ms <= now)
            .unwrap_or(false);
        if expired {
            if let Some(old) = self.entries.remove(key) {
                self.logical_bytes = self.logical_bytes.saturating_sub(old.logical_bytes);
            }
            return None;
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_accessed_ms = now;
            return Some(entry.payload_json.clone());
        }
        None
    }

    fn put(&mut self, key: String, payload_json: String) {
        let logical_bytes = key.len() + payload_json.len();
        if logical_bytes > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.logical_bytes = self.logical_bytes.saturating_sub(old.logical_bytes);
        }
        let now = now_ms();
        self.entries.insert(
            key,
            CachedEntry {
                payload_json,
                logical_bytes,
                last_accessed_ms: now,
                expires_at_ms: now.saturating_add(OCR_CACHE_TTL_MS),
            },
        );
        self.logical_bytes += logical_bytes;

        // LRU eviction while over budget
        while self.logical_bytes > self.max_bytes && !self.entries.is_empty() {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_accessed_ms)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                if let Some(removed) = self.entries.remove(&k) {
                    self.logical_bytes = self.logical_bytes.saturating_sub(removed.logical_bytes);
                }
            } else {
                break;
            }
        }
        self.persist();
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.logical_bytes = 0;
        let _ = std::fs::remove_file(&self.cache_file);
    }

    fn stats(&self) -> OcrCacheStats {
        OcrCacheStats {
            mode: if self.key.is_some() {
                "persistent".into()
            } else {
                "memory".into()
            },
            persistence_unavailable_reason: if self.key.is_some() {
                None
            } else {
                Some("safe_storage_unavailable".into())
            },
            entry_count: self.entries.len(),
            logical_bytes: self.logical_bytes,
            max_bytes: self.max_bytes,
        }
    }
}

/// RAII temp directory guard guaranteeing cleanup even on panic/cancellation.
#[cfg(any(target_os = "macos", test))]
struct TempDirGuard {
    path: PathBuf,
    _lease: std::fs::File,
}

#[cfg(any(target_os = "macos", test))]
impl TempDirGuard {
    fn create_in(root: &Path) -> std::io::Result<Self> {
        let path = root.join(format!("{OCR_TEMP_PREFIX}{}", Uuid::new_v4().simple()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        let acquire = || -> std::io::Result<std::fs::File> {
            let lease = std::fs::File::create_new(path.join(".lease"))?;
            lease.lock()?;
            // Publish the marker only after locking, so a concurrent startup cannot win the race.
            lease.set_len(1)?;
            Ok(lease)
        };
        let lease = acquire().inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&path);
        })?;
        Ok(Self {
            path,
            _lease: lease,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(any(target_os = "macos", test))]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Cleans up any stale `deepchat-rust-ocr-*` directories left behind after an unclean crash.
pub fn cleanup_stale_ocr_temp_dirs() {
    cleanup_ocr_dirs_in(&std::env::temp_dir());
}

fn cleanup_ocr_dirs_in(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str
            .strip_prefix(OCR_TEMP_PREFIX)
            .is_some_and(|id| Uuid::parse_str(id).is_ok())
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Ok(lease) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(entry.path().join(".lease"))
            && lease.metadata().is_ok_and(|meta| meta.len() == 1)
            && lease.try_lock().is_ok()
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

struct PendingBytesGuard {
    pending_bytes: Arc<AtomicUsize>,
    bytes: usize,
}

impl PendingBytesGuard {
    fn new(pending_bytes: Arc<AtomicUsize>, bytes: usize) -> Self {
        pending_bytes.fetch_add(bytes, Ordering::Relaxed);
        Self {
            pending_bytes,
            bytes,
        }
    }
}

impl Drop for PendingBytesGuard {
    fn drop(&mut self) {
        self.pending_bytes.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct CancellationGuard {
    active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    request_id: Option<String>,
}

impl CancellationGuard {
    fn register(
        active: &Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
        request_id: Option<String>,
        flag: &Arc<AtomicBool>,
    ) -> Self {
        if let Some(ref rid) = request_id
            && let Ok(mut map) = active.lock()
        {
            map.insert(rid.clone(), Arc::clone(flag));
        }
        Self {
            active: Arc::clone(active),
            request_id,
        }
    }
}

impl Drop for CancellationGuard {
    fn drop(&mut self) {
        if let Some(ref rid) = self.request_id
            && let Ok(mut map) = self.active.lock()
        {
            map.remove(rid);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathExtractKind {
    Auto,
    ImageOnly,
    DocumentOnly,
}

enum InspectedPathMode {
    Document,
    DirectImage {
        mime_type: String,
        width: u32,
        height: u32,
        strategy: String,
    },
    DirectHeif {
        mime_type: String,
    },
    PreprocessImage,
}

struct InspectedPathInput {
    bytes: Vec<u8>,
    sha256: String,
    mode: InspectedPathMode,
}

struct QueuedOcrJob {
    #[allow(dead_code, reason = "inspected by scheduler priority unit tests")]
    priority: OcrPriority,
    cancelled: Arc<AtomicBool>,
    work: Box<dyn FnOnce() -> Result<Value, String> + Send + 'static>,
    reply: oneshot::Sender<Result<Value, String>>,
}

struct SchedulerState {
    interactive: VecDeque<QueuedOcrJob>,
    background: VecDeque<QueuedOcrJob>,
    active: bool,
    closed: bool,
    consecutive_interactive: usize,
}

impl SchedulerState {
    fn total_pending(&self) -> usize {
        self.interactive.len() + self.background.len() + usize::from(self.active)
    }

    fn pop_next(&mut self) -> Option<QueuedOcrJob> {
        let pick_bg = !self.background.is_empty()
            && (self.interactive.is_empty()
                || self.consecutive_interactive >= OCR_MAX_CONSECUTIVE_INTERACTIVE);
        if pick_bg {
            self.consecutive_interactive = 0;
            return self.background.pop_front();
        }
        if let Some(job) = self.interactive.pop_front() {
            self.consecutive_interactive += 1;
            return Some(job);
        }
        self.consecutive_interactive = 0;
        self.background.pop_front()
    }
}

pub struct OcrPipeline {
    scheduler: Arc<Mutex<SchedulerState>>,
    cache: Arc<Mutex<EncryptedOcrCache>>,
    pending_bytes: Arc<AtomicUsize>,
    active_cancellations: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl OcrPipeline {
    pub fn new(user_data_dir: PathBuf, master_key: Option<[u8; 32]>) -> Self {
        cleanup_stale_ocr_temp_dirs();
        Self {
            scheduler: Arc::new(Mutex::new(SchedulerState {
                interactive: VecDeque::new(),
                background: VecDeque::new(),
                active: false,
                closed: false,
                consecutive_interactive: 0,
            })),
            cache: Arc::new(Mutex::new(EncryptedOcrCache::open(
                &user_data_dir,
                master_key,
            ))),
            pending_bytes: Arc::new(AtomicUsize::new(0)),
            active_cancellations: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn is_native_ocr_available() -> bool {
        #[cfg(target_os = "macos")]
        {
            dim_ocr::apple_vision_available()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn engine_info(requested_backend: &str, strategy: &str) -> OcrEngineInfo {
        let provider = if cfg!(target_os = "macos") {
            "apple-vision"
        } else {
            "cpu"
        };
        OcrEngineInfo {
            core_version: RUST_OCR_CORE_VERSION.to_string(),
            model_bundle_id: RUST_OCR_BUNDLE_ID.to_string(),
            requested_backend: requested_backend.to_string(),
            strategy: strategy.to_string(),
            detection: OcrStageStatus {
                provider_chain: vec![provider.to_string()],
                precision: "auto".to_string(),
            },
            recognition: OcrStageStatus {
                provider_chain: vec![provider.to_string()],
                precision: "auto".to_string(),
            },
        }
    }

    pub fn get_runtime_status(&self) -> Value {
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            other => other,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        };

        let (state, queued) = self
            .scheduler
            .lock()
            .map(|s| {
                let st = if s.closed {
                    "closed"
                } else if s.active {
                    "busy"
                } else {
                    "ready"
                };
                (st, s.interactive.len() + s.background.len())
            })
            .unwrap_or(("closed", 0));

        let available = Self::is_native_ocr_available() && state != "closed";
        let availability = if available {
            json!({
                "status": "available",
                "lightOcrVersion": RUST_OCR_CORE_VERSION,
                "bundleId": RUST_OCR_BUNDLE_ID,
            })
        } else {
            json!({
                "status": "unavailable",
                "reason": if state == "closed" { "service_closed" } else { "unsupported_platform" },
                "lightOcrVersion": RUST_OCR_CORE_VERSION,
                "bundleId": RUST_OCR_BUNDLE_ID,
            })
        };

        let cache = self.cache.lock().ok().map(|c| c.stats());
        let engine = if available {
            Some(Self::engine_info("auto", "bounded-960"))
        } else {
            None
        };

        json!({
            "platform": platform,
            "arch": arch,
            "availability": availability,
            "process": {
                "state": state,
                "nodeVersion": Value::Null,
                "queuedRequests": queued,
                "pendingInputBytes": self.pending_bytes.load(Ordering::Relaxed),
                "engine": engine,
            },
            "cache": cache,
        })
    }

    pub fn clear_cache(&self) -> Result<OcrCacheStats, String> {
        let busy = self
            .scheduler
            .lock()
            .map(|s| s.active || !s.interactive.is_empty() || !s.background.is_empty())
            .unwrap_or(false);
        if busy {
            return Err("OCR cache cannot be cleared while extraction is active".into());
        }
        let mut cache = self.cache.lock().map_err(|_| "ocr cache lock poisoned")?;
        cache.clear();
        Ok(cache.stats())
    }

    pub fn cancel_request(&self, request_id: &str) -> bool {
        if let Ok(map) = self.active_cancellations.lock()
            && let Some(flag) = map.get(request_id)
        {
            flag.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    pub fn close(&self) {
        if let Ok(mut sched) = self.scheduler.lock() {
            sched.closed = true;
            while let Some(job) = sched.interactive.pop_front() {
                let _ = job
                    .reply
                    .send(Err("closed: OCR scheduler is closed".into()));
            }
            while let Some(job) = sched.background.pop_front() {
                let _ = job
                    .reply
                    .send(Err("closed: OCR scheduler is closed".into()));
            }
        }
        if let Ok(map) = self.active_cancellations.lock() {
            for flag in map.values() {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    async fn schedule_job(
        &self,
        priority: OcrPriority,
        cancelled: Arc<AtomicBool>,
        input_bytes: usize,
        work: Box<dyn FnOnce() -> Result<Value, String> + Send + 'static>,
    ) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        {
            let mut sched = self
                .scheduler
                .lock()
                .map_err(|_| "ocr scheduler lock poisoned")?;
            if sched.closed {
                return Err("closed: OCR scheduler is closed".into());
            }
            if cancelled.load(Ordering::SeqCst) {
                return Err("cancelled: OCR extraction was cancelled".into());
            }
            if sched.total_pending() >= OCR_MAX_PENDING_TASKS {
                return Err("queue_full: OCR extraction queue is full".into());
            }
            let job = QueuedOcrJob {
                priority,
                cancelled,
                work,
                reply: tx,
            };
            match priority {
                OcrPriority::Interactive => sched.interactive.push_back(job),
                OcrPriority::Background => sched.background.push_back(job),
            }
        }
        let _pending_guard = PendingBytesGuard::new(Arc::clone(&self.pending_bytes), input_bytes);
        self.pump();
        rx.await
            .map_err(|_| "cancelled: OCR job channel dropped".to_string())?
    }

    fn pump(&self) {
        let next_job = {
            let Ok(mut sched) = self.scheduler.lock() else {
                return;
            };
            if sched.active || sched.closed {
                return;
            }
            let Some(job) = sched.pop_next() else {
                return;
            };
            sched.active = true;
            job
        };

        let sched_arc = Arc::clone(&self.scheduler);
        let cache_arc = Arc::clone(&self.cache);
        let pending_arc = Arc::clone(&self.pending_bytes);
        let active_arc = Arc::clone(&self.active_cancellations);

        tokio::task::spawn_blocking(move || {
            let outcome = if next_job.reply.is_closed() || next_job.cancelled.load(Ordering::SeqCst)
            {
                Err("cancelled: OCR extraction was cancelled".into())
            } else {
                (next_job.work)()
            };
            let _ = next_job.reply.send(outcome);
            if let Ok(mut sched) = sched_arc.lock() {
                sched.active = false;
            }
            let pipeline = OcrPipeline {
                scheduler: sched_arc,
                cache: cache_arc,
                pending_bytes: pending_arc,
                active_cancellations: active_arc,
            };
            pipeline.pump();
        });
    }

    pub async fn extract_image_bytes(
        &self,
        bytes: Vec<u8>,
        backend: String,
        priority: OcrPriority,
        request_id: Option<String>,
    ) -> Result<Value, String> {
        if bytes.is_empty() {
            return Err("empty_input: OCR input is empty".into());
        }
        if bytes.len() > OCR_MAX_INPUT_BYTES {
            return Err("input_too_large: OCR input exceeds 50 MB limit".into());
        }
        let started = Instant::now();
        let sha = sha256_hex(&bytes);
        let cache_key = format!("img:{sha}:{RUST_OCR_CORE_VERSION}:{RUST_OCR_BUNDLE_ID}:{backend}");
        if let Ok(mut cache) = self.cache.lock()
            && let Some(hit_json) = cache.get(&cache_key)
            && let Ok(mut parsed) = serde_json::from_str::<Value>(&hit_json)
        {
            parsed["cacheHit"] = json!(true);
            return Ok(parsed);
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let _cancel_guard =
            CancellationGuard::register(&self.active_cancellations, request_id, &cancelled);

        let input_len = bytes.len();
        let cache_arc = Arc::clone(&self.cache);
        let cancelled_work = Arc::clone(&cancelled);
        let backend_clone = backend.clone();
        let cache_key_clone = cache_key.clone();

        self.schedule_job(
            priority,
            Arc::clone(&cancelled),
            input_len,
            Box::new(move || {
                let pre_start = Instant::now();
                let (png_bytes, pre) = imaging::preprocess_ocr_image_raw(&bytes)?;
                let pre_ms = pre_start.elapsed().as_secs_f64() * 1000.0;
                if cancelled_work.load(Ordering::SeqCst) {
                    return Err("cancelled: OCR extraction was cancelled".into());
                }

                let rec_start = Instant::now();
                let doc = run_dim_ocr_on_bytes(&png_bytes, "input.png")?;
                let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                let out = build_image_ocr_payload(
                    doc.text.trim(),
                    &pre.mime_type,
                    pre.width,
                    pre.height,
                    &pre.strategy,
                    &backend_clone,
                    pre_ms,
                    rec_ms,
                    started.elapsed().as_secs_f64() * 1000.0,
                );
                if let Ok(mut cache) = cache_arc.lock() {
                    cache.put(cache_key_clone, out.to_string());
                }
                Ok(out)
            }),
        )
        .await
    }

    /// Typed async direct path for in-memory image OCR using the bounded `spawn_blocking`
    /// scheduler and encrypted cache without creating nested Tokio runtimes.
    pub async fn extract_image_bytes_async(
        &self,
        bytes: Vec<u8>,
        priority: OcrPriority,
    ) -> Result<OcrImageResult, String> {
        let out = self
            .extract_image_bytes(bytes, "auto".to_string(), priority, None)
            .await?;
        serde_json::from_value(out).map_err(|e| format!("invalid OCR image result: {e}"))
    }

    pub async fn extract_document_bytes(
        &self,
        bytes: Vec<u8>,
        backend: String,
        generation_token_limit: usize,
        priority: OcrPriority,
        request_id: Option<String>,
    ) -> Result<Value, String> {
        if bytes.is_empty() {
            return Err("empty_input: OCR PDF input is empty".into());
        }
        if bytes.len() > OCR_MAX_INPUT_BYTES {
            return Err("input_too_large: OCR PDF input exceeds 50 MB limit".into());
        }
        let started = Instant::now();
        let sha = sha256_hex(&bytes);
        let cache_key = format!(
            "doc:{sha}:{RUST_OCR_CORE_VERSION}:{RUST_OCR_BUNDLE_ID}:{backend}:{generation_token_limit}"
        );
        if let Ok(mut cache) = self.cache.lock()
            && let Some(hit_json) = cache.get(&cache_key)
            && let Ok(mut parsed) = serde_json::from_str::<Value>(&hit_json)
        {
            parsed["cacheHit"] = json!(true);
            return Ok(parsed);
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let _cancel_guard =
            CancellationGuard::register(&self.active_cancellations, request_id, &cancelled);

        let input_len = bytes.len();
        let cache_arc = Arc::clone(&self.cache);
        let cancelled_work = Arc::clone(&cancelled);
        let backend_clone = backend.clone();
        let cache_key_clone = cache_key.clone();

        self.schedule_job(
            priority,
            Arc::clone(&cancelled),
            input_len,
            Box::new(move || {
                if cancelled_work.load(Ordering::SeqCst) {
                    return Err("cancelled: OCR document extraction was cancelled".into());
                }
                let rec_start = Instant::now();
                let doc = run_dim_ocr_on_bytes(&bytes, "document.pdf")?;
                let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                let out = build_document_ocr_payload(
                    &doc,
                    &backend_clone,
                    generation_token_limit,
                    rec_ms,
                    started.elapsed().as_secs_f64() * 1000.0,
                );
                if let Ok(mut cache) = cache_arc.lock() {
                    cache.put(cache_key_clone, out.to_string());
                }
                Ok(out)
            }),
        )
        .await
    }

    /// Typed async direct path for in-memory PDF OCR using the bounded `spawn_blocking`
    /// scheduler and encrypted cache without creating nested Tokio runtimes.
    pub async fn extract_document_bytes_async(
        &self,
        bytes: Vec<u8>,
        generation_token_limit: usize,
        priority: OcrPriority,
    ) -> Result<OcrDocumentResult, String> {
        let out = self
            .extract_document_bytes(
                bytes,
                "auto".to_string(),
                generation_token_limit,
                priority,
                None,
            )
            .await?;
        serde_json::from_value(out).map_err(|e| format!("invalid OCR document result: {e}"))
    }

    /// Clean async direct path for OCR on an existing image or PDF file on disk.
    ///
    /// Runs file inspection, hashing, and in-process `dim_ocr` execution on Tokio's blocking pool
    /// via the bounded priority scheduler, sharing the encrypted OCR cache and passing supported
    /// files directly to `dim_ocr` without spawning nested Tokio runtimes or copying input bytes
    /// into temporary files.
    pub async fn extract_path_async(&self, path: &Path) -> Result<String, String> {
        let out = self
            .extract_path_value_async(
                path,
                "auto".to_string(),
                OCR_DEFAULT_PATH_DOCUMENT_TOKEN_LIMIT,
                OcrPriority::Interactive,
                None,
            )
            .await?;
        Ok(out
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }

    /// Full-payload async direct path for OCR on an existing image or PDF file on disk.
    pub async fn extract_path_value_async(
        &self,
        path: &Path,
        backend: String,
        generation_token_limit: usize,
        priority: OcrPriority,
        request_id: Option<String>,
    ) -> Result<Value, String> {
        self.extract_path_internal(
            path,
            PathExtractKind::Auto,
            backend,
            generation_token_limit,
            priority,
            request_id,
        )
        .await
    }

    async fn extract_path_internal(
        &self,
        path: &Path,
        kind: PathExtractKind,
        backend: String,
        generation_token_limit: usize,
        priority: OcrPriority,
        request_id: Option<String>,
    ) -> Result<Value, String> {
        if self.scheduler.lock().map(|s| s.closed).unwrap_or(true) {
            return Err("closed: OCR scheduler is closed".into());
        }

        let started = Instant::now();
        let cancelled = Arc::new(AtomicBool::new(false));
        let _cancel_guard =
            CancellationGuard::register(&self.active_cancellations, request_id, &cancelled);

        let path_owned = path.to_path_buf();
        let inspected =
            tokio::task::spawn_blocking(move || inspect_path_for_ocr(&path_owned, kind))
                .await
                .map_err(|e| format!("OCR path inspection task failed: {e}"))??;

        if cancelled.load(Ordering::SeqCst) {
            return Err("cancelled: OCR extraction was cancelled".into());
        }

        let is_document = matches!(inspected.mode, InspectedPathMode::Document);
        let cache_key = if is_document {
            format!(
                "doc:{}:{RUST_OCR_CORE_VERSION}:{RUST_OCR_BUNDLE_ID}:{backend}:{generation_token_limit}",
                inspected.sha256
            )
        } else {
            format!(
                "img:{}:{RUST_OCR_CORE_VERSION}:{RUST_OCR_BUNDLE_ID}:{backend}",
                inspected.sha256
            )
        };

        if let Ok(mut cache) = self.cache.lock()
            && let Some(hit_json) = cache.get(&cache_key)
            && let Ok(mut parsed) = serde_json::from_str::<Value>(&hit_json)
        {
            parsed["cacheHit"] = json!(true);
            return Ok(parsed);
        }

        let input_len = inspected.bytes.len();
        let cache_arc = Arc::clone(&self.cache);
        let cancelled_work = Arc::clone(&cancelled);
        let backend_clone = backend.clone();
        let cache_key_clone = cache_key.clone();

        self.schedule_job(
            priority,
            Arc::clone(&cancelled),
            input_len,
            Box::new(move || {
                if cancelled_work.load(Ordering::SeqCst) {
                    return Err("cancelled: OCR extraction was cancelled".into());
                }

                let out = match inspected.mode {
                    InspectedPathMode::Document => {
                        let rec_start = Instant::now();
                        let doc = run_dim_ocr_on_bytes(&inspected.bytes, "document.pdf")?;
                        let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                        build_document_ocr_payload(
                            &doc,
                            &backend_clone,
                            generation_token_limit,
                            rec_ms,
                            started.elapsed().as_secs_f64() * 1000.0,
                        )
                    }
                    InspectedPathMode::DirectImage {
                        mime_type,
                        width,
                        height,
                        strategy,
                    } => {
                        let rec_start = Instant::now();
                        let doc = run_dim_ocr_on_bytes(&inspected.bytes, "image")?;
                        let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                        build_image_ocr_payload(
                            doc.text.trim(),
                            &mime_type,
                            width,
                            height,
                            &strategy,
                            &backend_clone,
                            0.0,
                            rec_ms,
                            started.elapsed().as_secs_f64() * 1000.0,
                        )
                    }
                    InspectedPathMode::DirectHeif { mime_type } => {
                        let rec_start = Instant::now();
                        let doc = run_dim_ocr_on_bytes(&inspected.bytes, "image")?;
                        let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                        let (width, height) = doc
                            .pages
                            .first()
                            .map(|p| (p.width, p.height))
                            .unwrap_or((0, 0));
                        let strategy =
                            if width.max(height) <= imaging::OCR_BOUNDED_STRATEGY_THRESHOLD {
                                "bounded-960"
                            } else {
                                "tiled-v1"
                            };
                        build_image_ocr_payload(
                            doc.text.trim(),
                            &mime_type,
                            width,
                            height,
                            strategy,
                            &backend_clone,
                            0.0,
                            rec_ms,
                            started.elapsed().as_secs_f64() * 1000.0,
                        )
                    }
                    InspectedPathMode::PreprocessImage => {
                        let pre_start = Instant::now();
                        let (png_bytes, pre) = imaging::preprocess_ocr_image_raw(&inspected.bytes)?;
                        let pre_ms = pre_start.elapsed().as_secs_f64() * 1000.0;
                        if cancelled_work.load(Ordering::SeqCst) {
                            return Err("cancelled: OCR extraction was cancelled".into());
                        }
                        let rec_start = Instant::now();
                        let doc = run_dim_ocr_on_bytes(&png_bytes, "input.png")?;
                        let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                        build_image_ocr_payload(
                            doc.text.trim(),
                            &pre.mime_type,
                            pre.width,
                            pre.height,
                            &pre.strategy,
                            &backend_clone,
                            pre_ms,
                            rec_ms,
                            started.elapsed().as_secs_f64() * 1000.0,
                        )
                    }
                };

                if let Ok(mut cache) = cache_arc.lock() {
                    cache.put(cache_key_clone, out.to_string());
                }
                Ok(out)
            }),
        )
        .await
    }

    pub async fn handle_rpc(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "ocr.getRuntimeStatus" => Ok(self.get_runtime_status()),
            "ocr.clearCache" => {
                let cache = self.clear_cache()?;
                Ok(json!({ "cache": cache }))
            }
            "ocr.cancel" => {
                let id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Ok(json!({ "cancelled": self.cancel_request(id) }))
            }
            "ocr.extractImage" => {
                let backend = params
                    .get("backend")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_string();
                let priority = parse_priority(params);
                let request_id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .map(String::from);
                if params.get("base64").and_then(Value::as_str).is_none()
                    && let Some(file_path) = params.get("filePath").and_then(Value::as_str)
                {
                    return self
                        .extract_path_internal(
                            Path::new(file_path),
                            PathExtractKind::ImageOnly,
                            backend,
                            OCR_DEFAULT_PATH_DOCUMENT_TOKEN_LIMIT,
                            priority,
                            request_id,
                        )
                        .await;
                }
                let bytes = read_ocr_input_bytes(params)?;
                self.extract_image_bytes(bytes, backend, priority, request_id)
                    .await
            }
            "ocr.extractDocument" => {
                let backend = params
                    .get("backend")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_string();
                let limit = params
                    .get("generationTokenLimit")
                    .and_then(Value::as_u64)
                    .unwrap_or(32_000) as usize;
                let priority = parse_priority(params);
                let request_id = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .map(String::from);
                if params.get("base64").and_then(Value::as_str).is_none()
                    && let Some(file_path) = params.get("filePath").and_then(Value::as_str)
                {
                    return self
                        .extract_path_internal(
                            Path::new(file_path),
                            PathExtractKind::DocumentOnly,
                            backend,
                            limit,
                            priority,
                            request_id,
                        )
                        .await;
                }
                let bytes = read_ocr_input_bytes(params)?;
                self.extract_document_bytes(bytes, backend, limit, priority, request_id)
                    .await
            }
            _ => Err(format!("unsupported ocr method: {method}")),
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal payload builder mirroring the JSON OCR response schema"
)]
fn build_image_ocr_payload(
    text: &str,
    mime_type: &str,
    width: u32,
    height: u32,
    strategy: &str,
    backend: &str,
    pre_ms: f64,
    rec_ms: f64,
    total_ms: f64,
) -> Value {
    let token_count = estimate_tokens(text);
    let engine = OcrPipeline::engine_info(backend, strategy);
    json!({
        "text": text,
        "tokenCount": token_count,
        "truncated": false,
        "mimeType": mime_type,
        "imageWidth": width,
        "imageHeight": height,
        "strategy": strategy,
        "engine": engine,
        "cacheHit": false,
        "timingMs": {
            "snapshot": 0.0,
            "preprocessing": pre_ms,
            "recognition": rec_ms,
            "total": total_ms,
        }
    })
}

fn build_document_ocr_payload(
    doc: &dim_ocr::Document,
    backend: &str,
    generation_token_limit: usize,
    rec_ms: f64,
    total_ms: f64,
) -> Value {
    let mut assembled = String::new();
    let mut spans = Vec::new();
    let mut total_tokens = 0usize;
    let mut truncated = false;
    for page in &doc.pages {
        if !assembled.is_empty() {
            assembled.push_str("\n\n");
        }
        let start = assembled.len();
        let page_text = page.text.trim();
        let page_tokens = estimate_tokens(page_text);
        if total_tokens + page_tokens > generation_token_limit {
            truncated = true;
            break;
        }
        assembled.push_str(page_text);
        let end = assembled.len();
        total_tokens += page_tokens;
        spans.push(OcrDocumentPageSpan {
            page_number: page.page,
            start,
            end,
            complete: true,
        });
    }

    let engine = OcrPipeline::engine_info(backend, "bounded-960");
    json!({
        "text": assembled,
        "tokenCount": total_tokens,
        "truncated": truncated,
        "mimeType": "application/pdf",
        "pageSpans": spans,
        "artifactTermination": if truncated { "stopped_by_output_limit" } else { "request_complete" },
        "generationOutputLimitReached": truncated,
        "generationTokenLimit": generation_token_limit,
        "emittedPages": spans.len(),
        "engine": engine,
        "cacheHit": false,
        "timingMs": {
            "snapshot": 0.0,
            "recognition": rec_ms,
            "total": total_ms,
        }
    })
}

fn sniff_heif_mime(prefix: &[u8]) -> Option<&'static str> {
    if prefix.len() < 12 || &prefix[4..8] != b"ftyp" {
        return None;
    }
    match &prefix[8..12] {
        b"heic" | b"heix" | b"hevc" | b"hevx" => Some("image/heic"),
        b"mif1" | b"msf1" | b"heif" => Some("image/heif"),
        _ => None,
    }
}

fn inspect_path_for_ocr(path: &Path, kind: PathExtractKind) -> Result<InspectedPathInput, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("failed to stat OCR file {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "invalid_input: OCR path is not a regular file: {}",
            path.display()
        ));
    }
    let too_large = match kind {
        PathExtractKind::DocumentOnly => "input_too_large: OCR PDF input exceeds 50 MB limit",
        _ => "input_too_large: OCR input exceeds 50 MB limit",
    };
    if meta.len() > OCR_MAX_INPUT_BYTES as u64 {
        return Err(too_large.into());
    }
    // Hash, probe and recognize the same bytes, even if the path changes in the queue.
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(OCR_MAX_INPUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| format!("failed to read OCR file {}: {e}", path.display()))?;
    if bytes.len() > OCR_MAX_INPUT_BYTES {
        return Err(too_large.into());
    }
    if bytes.is_empty() {
        return Err(match kind {
            PathExtractKind::DocumentOnly => "empty_input: OCR PDF input is empty".into(),
            _ => "empty_input: OCR input is empty".into(),
        });
    }
    let prefix = &bytes[..bytes.len().min(1024)];
    let is_pdf = prefix.windows(5).any(|w| w == b"%PDF-");

    let mode = match kind {
        PathExtractKind::DocumentOnly => InspectedPathMode::Document,
        PathExtractKind::Auto if is_pdf => InspectedPathMode::Document,
        PathExtractKind::Auto | PathExtractKind::ImageOnly => {
            if let Some(heif_mime) = sniff_heif_mime(prefix) {
                InspectedPathMode::DirectHeif {
                    mime_type: heif_mime.to_string(),
                }
            } else {
                let mime = imaging::sniff_ocr_mime(prefix)?;
                let reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
                    .with_guessed_format()
                    .map_err(|e| format!("failed to probe image format: {e}"))?;
                let (width, height) = reader
                    .into_dimensions()
                    .map_err(|e| format!("failed to read image dimensions: {e}"))?;
                if width == 0 || height == 0 {
                    return Err("invalid_image_dimensions: OCR image dimensions are invalid".into());
                }
                if width > imaging::OCR_MAX_IMAGE_SIDE
                    || height > imaging::OCR_MAX_IMAGE_SIDE
                    || (width as u64) * (height as u64) > imaging::OCR_MAX_DECODED_PIXELS
                {
                    return Err(
                        "image_dimensions_exceeded: OCR image exceeds the decoded dimension limit"
                            .into(),
                    );
                }

                let vision_direct_format = matches!(
                    mime,
                    "image/png" | "image/jpeg" | "image/webp" | "image/tiff"
                );
                let fits_direct_bounds = width <= imaging::OCR_MAX_NORMALIZED_SIDE
                    && height <= imaging::OCR_MAX_NORMALIZED_SIDE
                    && (width as u64) * (height as u64) <= dim_ocr::MAX_PAGE_PIXELS;

                if cfg!(target_os = "macos") && vision_direct_format && fits_direct_bounds {
                    let strategy = if width.max(height) <= imaging::OCR_BOUNDED_STRATEGY_THRESHOLD {
                        "bounded-960"
                    } else {
                        "tiled-v1"
                    };
                    InspectedPathMode::DirectImage {
                        mime_type: mime.to_string(),
                        width,
                        height,
                        strategy: strategy.to_string(),
                    }
                } else {
                    InspectedPathMode::PreprocessImage
                }
            }
        }
    };

    Ok(InspectedPathInput {
        sha256: sha256_hex(&bytes),
        bytes,
        mode,
    })
}

fn parse_priority(params: &Value) -> OcrPriority {
    match params.get("priority").and_then(Value::as_str) {
        Some("background") => OcrPriority::Background,
        _ => OcrPriority::Interactive,
    }
}

fn read_ocr_input_bytes(params: &Value) -> Result<Vec<u8>, String> {
    if let Some(b64) = params.get("base64").and_then(Value::as_str) {
        return BASE64
            .decode(b64)
            .map_err(|e| format!("invalid base64 OCR payload: {e}"));
    }
    if let Some(file_path) = params.get("filePath").and_then(Value::as_str) {
        let meta = std::fs::metadata(file_path)
            .map_err(|e| format!("failed to stat OCR file {file_path}: {e}"))?;
        if meta.len() as usize > OCR_MAX_INPUT_BYTES {
            return Err("input_too_large: OCR file exceeds 50 MB limit".into());
        }
        return std::fs::read(file_path)
            .map_err(|e| format!("failed to read OCR file {file_path}: {e}"));
    }
    Err("OCR request requires base64 or filePath".into())
}

#[cfg(target_os = "macos")]
fn run_dim_ocr_helper(
    input_path: &Path,
    work_dir: &TempDirGuard,
) -> Result<dim_ocr::Document, String> {
    // Dim requires an empty artifact directory, separate from the workspace lease and input.
    let artifacts_dir = work_dir.path().join("artifacts");
    std::fs::create_dir(&artifacts_dir)
        .map_err(|e| format!("failed to create OCR artifacts dir: {e}"))?;
    let args = vec![
        OsString::from("--input"),
        input_path.as_os_str().to_os_string(),
        OsString::from("--artifacts"),
        artifacts_dir.as_os_str().to_os_string(),
        OsString::from("--output-mode"),
        OsString::from("text"),
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = dim_ocr::helper_main(args, &mut stdout, &mut stderr);
    if code != 0 {
        let out_str = String::from_utf8_lossy(&stdout);
        let err_str = String::from_utf8_lossy(&stderr);
        return Err(format!(
            "native OCR failed (exit {code}): {} {}",
            out_str.trim(),
            err_str.trim()
        ));
    }
    let result_path = artifacts_dir.join(dim_ocr::RESULT_FILE);
    let raw = std::fs::read_to_string(&result_path)
        .map_err(|e| format!("failed reading OCR result.json: {e}"))?;
    serde_json::from_str::<dim_ocr::Document>(&raw)
        .map_err(|e| format!("invalid OCR result.json: {e}"))
}

fn run_dim_ocr_on_bytes(bytes: &[u8], file_name: &str) -> Result<dim_ocr::Document, String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bytes, file_name);
        Err("unavailable: Apple Vision text recognition requires macOS".into())
    }

    #[cfg(target_os = "macos")]
    {
        let work_dir = TempDirGuard::create_in(&std::env::temp_dir())
            .map_err(|e| format!("failed to create OCR temp dir: {e}"))?;
        let input_path = work_dir.path().join(file_name);
        std::fs::write(&input_path, bytes)
            .map_err(|e| format!("failed to write OCR temp input: {e}"))?;
        run_dim_ocr_helper(&input_path, &work_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_only_reclaims_abandoned_ocr_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let live = TempDirGuard::create_in(tmp.path()).unwrap();
        let stale = TempDirGuard::create_in(tmp.path()).unwrap();
        stale._lease.unlock().unwrap();
        let creating = tmp
            .path()
            .join(format!("{OCR_TEMP_PREFIX}{}", Uuid::new_v4().simple()));
        std::fs::create_dir(&creating).unwrap();
        std::fs::File::create_new(creating.join(".lease")).unwrap();
        cleanup_ocr_dirs_in(tmp.path());
        assert!(live.path().is_dir());
        assert!(creating.is_dir());
        assert!(!stale.path().exists());
        let path = live.path().to_owned();
        drop(live);
        assert!(!path.exists());
    }

    #[test]
    fn encrypted_ocr_cache_roundtrip_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let key = [7u8; 32];
        {
            let mut cache = EncryptedOcrCache::open(dir.path(), Some(key));
            cache.put("k1".into(), r#"{"text":"hello"}"#.into());
            assert_eq!(cache.get("k1").as_deref(), Some(r#"{"text":"hello"}"#));
        }
        // Reopen from encrypted file on disk
        let mut reopened = EncryptedOcrCache::open(dir.path(), Some(key));
        assert_eq!(reopened.get("k1").as_deref(), Some(r#"{"text":"hello"}"#));
        // Wrong key cannot read plaintext
        let mut wrong = EncryptedOcrCache::open(dir.path(), Some([9u8; 32]));
        assert!(wrong.get("k1").is_none());

        reopened.clear();
        assert_eq!(reopened.stats().entry_count, 0);
    }

    #[tokio::test]
    async fn ocr_pipeline_scheduler_prevents_background_starvation_and_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let pipeline = OcrPipeline::new(dir.path().to_path_buf(), Some([3u8; 32]));
        let status = pipeline.get_runtime_status();
        assert!(status.get("availability").is_some());

        // Pre-cancelled task is immediately rejected
        let cancel_flag = Arc::new(AtomicBool::new(true));
        let err = pipeline
            .schedule_job(
                OcrPriority::Interactive,
                cancel_flag,
                16,
                Box::new(|| Ok(json!({}))),
            )
            .await
            .unwrap_err();
        assert!(err.starts_with("cancelled:"));

        // Dropping the chat waiter must skip the queued work even without a request ID.
        pipeline.scheduler.lock().unwrap().active = true;
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        let mut pending = Box::pin(pipeline.schedule_job(
            OcrPriority::Interactive,
            Arc::new(AtomicBool::new(false)),
            16,
            Box::new(move || {
                flag.store(true, Ordering::SeqCst);
                Ok(Value::Null)
            }),
        ));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("job must wait for the busy worker"),
            _ = tokio::task::yield_now() => {}
        }
        drop(pending);
        pipeline.scheduler.lock().unwrap().active = false;
        pipeline
            .schedule_job(
                OcrPriority::Interactive,
                Arc::new(AtomicBool::new(false)),
                1,
                Box::new(|| Ok(Value::Null)),
            )
            .await
            .unwrap();
        assert!(!ran.load(Ordering::SeqCst));

        // Anti-starvation check: after 4 consecutive interactive pops, 1 background pops
        let mut state = SchedulerState {
            interactive: VecDeque::new(),
            background: VecDeque::new(),
            active: false,
            closed: false,
            consecutive_interactive: 0,
        };
        for i in 0..5 {
            let (tx, _rx) = oneshot::channel();
            state.interactive.push_back(QueuedOcrJob {
                priority: OcrPriority::Interactive,
                cancelled: Arc::new(AtomicBool::new(false)),
                work: Box::new(move || Ok(json!(i))),
                reply: tx,
            });
        }
        let (tx, _rx) = oneshot::channel();
        state.background.push_back(QueuedOcrJob {
            priority: OcrPriority::Background,
            cancelled: Arc::new(AtomicBool::new(false)),
            work: Box::new(|| Ok(json!("bg"))),
            reply: tx,
        });
        let order: Vec<OcrPriority> = (0..6).map(|_| state.pop_next().unwrap().priority).collect();
        assert_eq!(
            order,
            vec![
                OcrPriority::Interactive,
                OcrPriority::Interactive,
                OcrPriority::Interactive,
                OcrPriority::Interactive,
                OcrPriority::Background,
                OcrPriority::Interactive,
            ]
        );
        pipeline.close();
    }

    fn minimal_text_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 18 Tf 40 120 Td ({text}) Tj ET");
        let obj1 = "1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_string();
        let obj2 = "2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n".to_string();
        let obj3 = "3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >> endobj\n".to_string();
        let obj4 = format!(
            "4 0 obj << /Length {} >> stream\n{stream}\nendstream endobj\n",
            stream.len()
        );
        let obj5 =
            "5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n".to_string();

        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for obj in [&obj1, &obj2, &obj3, &obj4, &obj5] {
            offsets.push(pdf.len());
            pdf.push_str(obj);
        }
        let xref_pos = pdf.len();
        pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
        for off in offsets {
            pdf.push_str(&format!("{off:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer << /Size 6 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
        ));
        pdf.into_bytes()
    }

    fn minimal_png(width: u32, height: u32) -> Vec<u8> {
        use image::ImageEncoder;
        let img = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(img.as_raw(), width, height, image::ColorType::Rgb8.into())
            .unwrap();
        out
    }

    #[tokio::test(flavor = "current_thread")]
    async fn async_ocr_path_and_bytes_helpers_validate_cache_and_run_without_nested_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let pipeline = OcrPipeline::new(dir.path().to_path_buf(), Some([11u8; 32]));

        // 1. Input validation errors without panicking or leaking pending_bytes.
        let missing = dir.path().join("does-not-exist.png");
        assert!(pipeline.extract_path_async(&missing).await.is_err());

        let empty_path = dir.path().join("empty.png");
        std::fs::write(&empty_path, b"").unwrap();
        let err = pipeline.extract_path_async(&empty_path).await.unwrap_err();
        assert!(err.starts_with("empty_input:"), "unexpected err: {err}");

        let txt_path = dir.path().join("note.txt");
        std::fs::write(&txt_path, b"not an image or pdf").unwrap();
        let err = pipeline.extract_path_async(&txt_path).await.unwrap_err();
        assert!(
            err.starts_with("unsupported_format:"),
            "unexpected err: {err}"
        );

        let err = pipeline
            .extract_image_bytes_async(Vec::new(), OcrPriority::Interactive)
            .await
            .unwrap_err();
        assert!(err.starts_with("empty_input:"), "unexpected err: {err}");

        // 2. Inspect path classification for direct vs preprocessed OCR routing.
        let png_bytes = minimal_png(64, 32);
        let png_path = dir.path().join("sample.png");
        std::fs::write(&png_path, &png_bytes).unwrap();
        let inspected_png = inspect_path_for_ocr(&png_path, PathExtractKind::Auto).unwrap();
        assert_eq!(inspected_png.sha256, sha256_hex(&png_bytes));
        if cfg!(target_os = "macos") {
            assert!(matches!(
                inspected_png.mode,
                InspectedPathMode::DirectImage {
                    width: 64,
                    height: 32,
                    ..
                }
            ));
        }

        let pdf_bytes = minimal_text_pdf("Hello DeepChat OCR");
        let pdf_path = dir.path().join("doc.pdf");
        std::fs::write(&pdf_path, &pdf_bytes).unwrap();
        let inspected_pdf = inspect_path_for_ocr(&pdf_path, PathExtractKind::Auto).unwrap();
        assert!(matches!(inspected_pdf.mode, InspectedPathMode::Document));

        // 3. Shared encrypted cache works across extract_path_async, extract_image_bytes_async,
        //    and handle_rpc("ocr.extractImage", { filePath }) on every platform with zero temp churn.
        let png_sha = sha256_hex(&png_bytes);
        let img_cache_key =
            format!("img:{png_sha}:{RUST_OCR_CORE_VERSION}:{RUST_OCR_BUNDLE_ID}:auto");
        let seeded = build_image_ocr_payload(
            "Cached OCR text",
            "image/png",
            64,
            32,
            "bounded-960",
            "auto",
            0.0,
            1.0,
            1.0,
        );
        pipeline
            .cache
            .lock()
            .unwrap()
            .put(img_cache_key, seeded.to_string());

        let text = pipeline.extract_path_async(&png_path).await.unwrap();
        assert_eq!(text, "Cached OCR text");

        let typed = pipeline
            .extract_image_bytes_async(png_bytes, OcrPriority::Interactive)
            .await
            .unwrap();
        assert!(typed.cache_hit);
        assert_eq!(typed.text, "Cached OCR text");
        assert_eq!(typed.mime_type, "image/png");
        assert_eq!((typed.image_width, typed.image_height), (64, 32));

        let rpc_hit = pipeline
            .handle_rpc(
                "ocr.extractImage",
                &json!({ "filePath": png_path.to_string_lossy() }),
            )
            .await
            .unwrap();
        assert_eq!(rpc_hit["cacheHit"], json!(true));
        assert_eq!(rpc_hit["text"], json!("Cached OCR text"));

        // Hold the worker until the inspected PDF has been replaced on disk.
        if OcrPipeline::is_native_ocr_available() {
            pipeline.scheduler.lock().unwrap().active = true;
            let replace = async {
                while pipeline.scheduler.lock().unwrap().total_pending() == 1 {
                    tokio::task::yield_now().await;
                }
                std::fs::write(&pdf_path, minimal_text_pdf("Another document")).unwrap();
                pipeline.scheduler.lock().unwrap().active = false;
                pipeline.pump();
            };
            let (text, ()) = tokio::join!(pipeline.extract_path_async(&pdf_path), async {
                tokio::time::timeout(std::time::Duration::from_secs(5), replace)
                    .await
                    .unwrap()
            });
            let extracted_text = text.unwrap();
            assert!(
                extracted_text.contains("Hello DeepChat OCR"),
                "expected PDF text, got: {extracted_text:?}"
            );

            let typed_doc = pipeline
                .extract_document_bytes_async(pdf_bytes, 16_384, OcrPriority::Background)
                .await
                .unwrap();
            assert!(typed_doc.cache_hit);
            assert!(typed_doc.text.contains("Hello DeepChat OCR"));
            assert_eq!(typed_doc.emitted_pages, 1);
        }

        // Verify pending_bytes counter and cancellation registry never leaked.
        assert_eq!(pipeline.pending_bytes.load(Ordering::Relaxed), 0);
        assert!(pipeline.active_cancellations.lock().unwrap().is_empty());

        // Closed pipeline rejects new path requests cleanly.
        pipeline.close();
        let closed_err = pipeline.extract_path_async(&png_path).await.unwrap_err();
        assert!(
            closed_err.starts_with("closed:"),
            "unexpected err: {closed_err}"
        );
    }

    #[tokio::test]
    #[ignore = "manual check: invokes Apple Vision VNRecognizeTextRequest"]
    async fn apple_vision_direct_image_path_and_bytes_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let pipeline = OcrPipeline::new(dir.path().to_path_buf(), Some([13u8; 32]));
        let png_bytes = minimal_png(64, 32);
        let png_path = dir.path().join("vision.png");
        std::fs::write(&png_path, &png_bytes).unwrap();

        let first = pipeline
            .extract_path_value_async(
                &png_path,
                "auto".into(),
                16_384,
                OcrPriority::Interactive,
                None,
            )
            .await
            .unwrap();
        assert_eq!(first["cacheHit"], json!(false));

        let typed = pipeline
            .extract_image_bytes_async(png_bytes, OcrPriority::Interactive)
            .await
            .unwrap();
        assert!(typed.cache_hit);
        pipeline.close();
    }
}
