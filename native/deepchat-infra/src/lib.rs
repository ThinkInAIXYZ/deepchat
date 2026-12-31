//! DeepChat Wave 1 native infrastructure and media crate (zero storage write coupling).
//!
//! Provides native Rust implementations for:
//! - Interactive session PTYs and raw ACP PTY pool (`portable-pty`)
//! - Workspace file watching with coalescing and transient-missing grace (`notify`)
//! - Fast gitignore-aware file search and content grep (`ignore`, `globset`, `regex`)
//! - Cloud backup storage (`opendal` S3 & WebDAV)
//! - Image decoding, thumbnailing, OCR preprocessing, watermarking, and stitching (`image`, `resvg`)
//! - Offline OCR pipeline with bounded priority scheduling, cancellation, and encrypted cache (`dim-ocr`)

pub mod cloud_storage;
pub mod imaging;
pub mod ocr;
pub mod pty;
pub mod search;
pub mod watcher;

use crate::ocr::OcrPipeline;
use crate::pty::{RawPtyPool, SessionTerminalManager, TerminalEventSink};
use crate::watcher::{FileWatcherManager, WatcherEventSink};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

/// Unified facade holding Wave 1 native services shared by `ext/deepchat-native`
/// and later embedded directly into `deepchat-core`.
pub struct InfraServices {
    pub terminals: Arc<SessionTerminalManager>,
    pub raw_ptys: Arc<RawPtyPool>,
    pub watcher: Arc<FileWatcherManager>,
    pub ocr: Arc<OcrPipeline>,
}

impl InfraServices {
    pub fn new(
        user_data_dir: PathBuf,
        master_key: Option<[u8; 32]>,
        terminal_sink: TerminalEventSink,
        watcher_sink: WatcherEventSink,
    ) -> Self {
        Self {
            terminals: Arc::new(SessionTerminalManager::new(terminal_sink)),
            raw_ptys: Arc::new(RawPtyPool::new()),
            watcher: Arc::new(FileWatcherManager::new(watcher_sink)),
            ocr: Arc::new(OcrPipeline::new(user_data_dir, master_key)),
        }
    }

    pub fn shutdown(&self) {
        self.terminals.shutdown();
        self.raw_ptys.shutdown();
        self.watcher.shutdown();
        self.ocr.close();
    }

    /// Dispatches Wave 1 reverse `host_req` calls originating from Node modules that
    /// have not yet migrated to Rust (e.g. Sync cloud storage, ACP PTY, image helpers, OCR).
    pub async fn handle_host_request(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<Result<Value, String>> {
        if method.starts_with("pty.") {
            return Some(self.raw_ptys.handle_rpc(method, params));
        }
        if method.starts_with("watcher.") {
            return Some(self.watcher.handle_rpc(method, params));
        }
        if method.starts_with("search.") {
            return Some(search::handle_rpc(method, params));
        }
        if method.starts_with("cloudStorage.") {
            return Some(cloud_storage::handle_rpc(method, params).await);
        }
        if method.starts_with("image.") {
            let method_owned = method.to_string();
            let params_owned = params.clone();
            return Some(
                tokio::task::spawn_blocking(move || {
                    imaging::handle_rpc(&method_owned, &params_owned)
                })
                .await
                .unwrap_or_else(|e| Err(format!("image task join error: {e}"))),
            );
        }
        if method.starts_with("ocr.") {
            return Some(self.ocr.handle_rpc(method, params).await);
        }
        None
    }
}
