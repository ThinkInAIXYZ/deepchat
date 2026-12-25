use crate::imaging;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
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
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("{OCR_TEMP_PREFIX}{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create OCR temp dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Cleans up any stale `deepchat-rust-ocr-*` directories left behind after an unclean crash.
pub fn cleanup_stale_ocr_temp_dirs() {
    let tmp = std::env::temp_dir();
    let Ok(entries) = std::fs::read_dir(&tmp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(OCR_TEMP_PREFIX) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

struct QueuedOcrJob {
    #[allow(dead_code)]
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
        if let Ok(map) = self.active_cancellations.lock() {
            if let Some(flag) = map.get(request_id) {
                flag.store(true, Ordering::SeqCst);
                return true;
            }
        }
        false
    }

    pub fn close(&self) {
        if let Ok(mut sched) = self.scheduler.lock() {
            sched.closed = true;
            while let Some(job) = sched.interactive.pop_front() {
                let _ = job.reply.send(Err("closed: OCR scheduler is closed".into()));
            }
            while let Some(job) = sched.background.pop_front() {
                let _ = job.reply.send(Err("closed: OCR scheduler is closed".into()));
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
        self.pending_bytes.fetch_add(input_bytes, Ordering::Relaxed);
        self.pump();
        let res = rx
            .await
            .map_err(|_| "cancelled: OCR job channel dropped".to_string())?;
        self.pending_bytes.fetch_sub(input_bytes, Ordering::Relaxed);
        res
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
            let outcome = if next_job.cancelled.load(Ordering::SeqCst) {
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
        if let Ok(mut cache) = self.cache.lock() {
            if let Some(hit_json) = cache.get(&cache_key) {
                if let Ok(mut parsed) = serde_json::from_str::<Value>(&hit_json) {
                    parsed["cacheHit"] = json!(true);
                    return Ok(parsed);
                }
            }
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        if let Some(ref rid) = request_id {
            if let Ok(mut map) = self.active_cancellations.lock() {
                map.insert(rid.clone(), Arc::clone(&cancelled));
            }
        }

        let input_len = bytes.len();
        let cache_arc = Arc::clone(&self.cache);
        let cancelled_work = Arc::clone(&cancelled);
        let backend_clone = backend.clone();
        let cache_key_clone = cache_key.clone();

        let res = self
            .schedule_job(
                priority,
                Arc::clone(&cancelled),
                input_len,
                Box::new(move || {
                    let pre_start = Instant::now();
                    let (png_bytes, pre) = imaging::preprocess_ocr_image(&bytes)?;
                    let pre_ms = pre_start.elapsed().as_secs_f64() * 1000.0;
                    if cancelled_work.load(Ordering::SeqCst) {
                        return Err("cancelled: OCR extraction was cancelled".into());
                    }

                    let rec_start = Instant::now();
                    let doc = run_dim_ocr_on_bytes(&png_bytes, "input.png")?;
                    let rec_ms = rec_start.elapsed().as_secs_f64() * 1000.0;
                    let text = doc.text.trim().to_string();
                    let token_count = estimate_tokens(&text);
                    let engine = Self::engine_info(&backend_clone, &pre.strategy);
                    let out = json!({
                        "text": text,
                        "tokenCount": token_count,
                        "truncated": false,
                        "mimeType": pre.mime_type,
                        "imageWidth": pre.width,
                        "imageHeight": pre.height,
                        "strategy": pre.strategy,
                        "engine": engine,
                        "cacheHit": false,
                        "timingMs": {
                            "snapshot": 0.0,
                            "preprocessing": pre_ms,
                            "recognition": rec_ms,
                            "total": started.elapsed().as_secs_f64() * 1000.0,
                        }
                    });
                    if let Ok(mut cache) = cache_arc.lock() {
                        cache.put(cache_key_clone, out.to_string());
                    }
                    Ok(out)
                }),
            )
            .await;

        if let Some(ref rid) = request_id {
            if let Ok(mut map) = self.active_cancellations.lock() {
                map.remove(rid);
            }
        }
        res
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
        if let Ok(mut cache) = self.cache.lock() {
            if let Some(hit_json) = cache.get(&cache_key) {
                if let Ok(mut parsed) = serde_json::from_str::<Value>(&hit_json) {
                    parsed["cacheHit"] = json!(true);
                    return Ok(parsed);
                }
            }
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        if let Some(ref rid) = request_id {
            if let Ok(mut map) = self.active_cancellations.lock() {
                map.insert(rid.clone(), Arc::clone(&cancelled));
            }
        }

        let input_len = bytes.len();
        let cache_arc = Arc::clone(&self.cache);
        let cancelled_work = Arc::clone(&cancelled);
        let backend_clone = backend.clone();
        let cache_key_clone = cache_key.clone();

        let res = self
            .schedule_job(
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

                    let engine = Self::engine_info(&backend_clone, "bounded-960");
                    let out = json!({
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
                            "total": started.elapsed().as_secs_f64() * 1000.0,
                        }
                    });
                    if let Ok(mut cache) = cache_arc.lock() {
                        cache.put(cache_key_clone, out.to_string());
                    }
                    Ok(out)
                }),
            )
            .await;

        if let Some(ref rid) = request_id {
            if let Ok(mut map) = self.active_cancellations.lock() {
                map.remove(rid);
            }
        }
        res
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
                let bytes = read_ocr_input_bytes(params)?;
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
                self.extract_image_bytes(bytes, backend, priority, request_id)
                    .await
            }
            "ocr.extractDocument" => {
                let bytes = read_ocr_input_bytes(params)?;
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
                self.extract_document_bytes(bytes, backend, limit, priority, request_id)
                    .await
            }
            _ => Err(format!("unsupported ocr method: {method}")),
        }
    }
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

fn run_dim_ocr_on_bytes(bytes: &[u8], file_name: &str) -> Result<dim_ocr::Document, String> {
    let work_dir = TempDirGuard::create()?;
    let input_path = work_dir.path().join(file_name);
    let artifacts_dir = work_dir.path().join("artifacts");
    std::fs::create_dir_all(&artifacts_dir)
        .map_err(|e| format!("failed to create OCR artifacts dir: {e}"))?;
    std::fs::write(&input_path, bytes)
        .map_err(|e| format!("failed to write OCR temp input: {e}"))?;

    let args = vec![
        OsString::from("--input"),
        input_path.as_os_str().to_os_string(),
        OsString::from("--artifacts"),
        artifacts_dir.as_os_str().to_os_string(),
        OsString::from("--output-mode"),
        OsString::from("layout"),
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let order: Vec<OcrPriority> = (0..6)
            .map(|_| state.pop_next().unwrap().priority)
            .collect();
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
}
