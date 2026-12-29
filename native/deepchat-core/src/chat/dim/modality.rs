//! Dim Modality Pipeline integration (`dim-modality`, `dim-modality-aimux`,
//! `dim-image-understanding`, `dim-ocr`).
//!
//! Wires Dim's non-conversational multimodal engine into the persistent Dim runtime
//! while DeepChat stays the owner of provider credentials, artifact storage, and routes
//! (`images.generate`, `videos.generate`, `speech.generate`, `audio.transcribe*`).

use super::*;
use capabilities::{
    file_storage::{FileStorage, plugin_files::PluginFiles},
    host::{
        HostError, HostErrorKind, HostFuture, ModalityConnection, ModalityConnectionHost,
        ModalityTarget, ResolveModalityConnection, SessionFileError, SessionFileErrorCode,
        SessionFiles, SessionFilesService, StoredSessionFile,
    },
    methods::{ManagementMethods, MethodTable},
};
use dim_modality::{AdapterOutput, InstallOptions, Job, JobFile, ModalityAdapter, ProgressSink};
use dim_modality_aimux::MediaAdapter;
use std::path::{Path, PathBuf};

/// Maps DeepChat provider IDs onto `dim-modality-aimux`'s canonical vendor catalog IDs.
pub(crate) fn canonical_modality_vendor(provider_id: &str, api_type: &str) -> String {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "gemini" | "google" => "google".into(),
        "grok" | "xai-grok" | "xai" => "xai".into(),
        "chatgpt" | "openai" => "openai".into(),
        "openai-codex" => "openai-codex".into(),
        "doubao" | "volcengine" | "ark" | "bytedance" => "bytedance".into(),
        "dashscope" | "qwen" | "alibaba" => "alibaba".into(),
        "minimax" => "minimax".into(),
        "silicon" | "siliconflow" => "siliconflow".into(),
        other => match api_type.trim().to_ascii_lowercase().as_str() {
            "gemini" | "vertex" => "google".into(),
            _ => other.to_owned(),
        },
    }
}

/// Implements Dim's `ResolveModalityConnection` backed by DeepChat's `ProviderCatalogService`
/// and `OAuthManager`, keeping all credentials inside DeepChat.
pub(crate) struct DesktopModalityConnections {
    providers: Arc<ProviderCatalogService>,
}

impl DesktopModalityConnections {
    pub(crate) fn new(providers: Arc<ProviderCatalogService>) -> Self {
        Self { providers }
    }

    pub(crate) async fn resolve_connection_for_target(
        &self,
        provider_id: &str,
        model_id: &str,
        operation: &str,
        cancel: CancellationToken,
    ) -> Result<ModalityConnection, HostError> {
        self.resolve_for_modality(
            ModalityTarget {
                target: types::ModelId {
                    provider_id: provider_id.to_owned(),
                    model_id: model_id.to_owned(),
                },
                operation: operation.to_owned(),
            },
            cancel,
        )
        .await
    }
}

impl ResolveModalityConnection for DesktopModalityConnections {
    fn resolve_for_modality(
        &self,
        target: ModalityTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModalityConnection> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("Modality connection cancelled".into()));
            }
            let record = self
                .providers
                .get_provider(&target.target.provider_id)
                .map_err(HostError::failed)?
                .ok_or_else(|| {
                    HostError::classified(
                        HostErrorKind::NoAvailableModel,
                        format!("Provider not found: {}", target.target.provider_id),
                    )
                })?;
            if !record.enable {
                return Err(HostError::classified(
                    HostErrorKind::NoAvailableModel,
                    format!("Provider '{}' is disabled", target.target.provider_id),
                ));
            }
            let resolved = provider::resolve_provider_connection(
                &self.providers,
                &record,
                &target.target.model_id,
                &cancel,
            )
            .await?;
            let protocol = match &resolved.connection {
                ModelConnection::Http(http) => http.protocol,
                ModelConnection::Bedrock(_) => ModelProtocol::Bedrock,
                ModelConnection::Local => ModelProtocol::OpenaiCompatible,
            };
            Ok(ModalityConnection {
                resolved,
                protocol,
                model: target.target.model_id,
                realtime: None,
            })
        })
    }
}

/// Filesystem-backed `SessionFilesService` owned by DeepChat under `<userDataDir>/artifacts/dim-files`.
pub(crate) struct DesktopSessionFiles {
    root: PathBuf,
    registered: Mutex<HashMap<String, HashSet<PathBuf>>>,
}

impl DesktopSessionFiles {
    pub(crate) fn new(data_dir: &Path) -> Self {
        let root = data_dir.join("artifacts").join("dim-files");
        let _ = std::fs::create_dir_all(&root);
        Self {
            root,
            registered: Mutex::new(HashMap::new()),
        }
    }

    fn session_dir(&self, session_id: &str) -> PathBuf {
        let safe: String = session_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.root
            .join(if safe.is_empty() { "default" } else { &safe })
    }
}

fn file_error(code: SessionFileErrorCode, message: impl Into<String>) -> SessionFileError {
    SessionFileError {
        code,
        message: message.into(),
    }
}

impl SessionFilesService for DesktopSessionFiles {
    fn put(
        &self,
        session_id: String,
        name: String,
        content: Vec<u8>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<StoredSessionFile, SessionFileError>> + Send + '_>>
    {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(file_error(
                    SessionFileErrorCode::Cancelled,
                    "Session file write cancelled",
                ));
            }
            let safe_name = Path::new(&name)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty() && *s != "." && *s != "..")
                .unwrap_or("artifact.bin");
            let file_id = format!("sf_{}", uuid::Uuid::new_v4().simple());
            let dir = self.session_dir(&session_id).join(&file_id);
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| file_error(SessionFileErrorCode::Storage, e.to_string()))?;
            let path = dir.join(safe_name);
            let bytes = content.len() as u64;
            tokio::fs::write(&path, content)
                .await
                .map_err(|e| file_error(SessionFileErrorCode::Storage, e.to_string()))?;
            let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            self.registered
                .lock()
                .unwrap()
                .entry(session_id)
                .or_default()
                .insert(canon.clone());
            Ok(StoredSessionFile {
                file_id,
                path: canon,
                bytes,
            })
        })
    }

    fn read(
        &self,
        session_id: String,
        file_id: String,
        offset: u64,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SessionFileError>> + Send + '_>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(file_error(
                    SessionFileErrorCode::Cancelled,
                    "Read cancelled",
                ));
            }
            let dir = self.session_dir(&session_id).join(&file_id);
            let mut rd = tokio::fs::read_dir(&dir).await.map_err(|_| {
                file_error(SessionFileErrorCode::NotFound, "Session file not found")
            })?;
            let Some(entry) = rd
                .next_entry()
                .await
                .map_err(|e| file_error(SessionFileErrorCode::Storage, e.to_string()))?
            else {
                return Err(file_error(
                    SessionFileErrorCode::NotFound,
                    "Session file missing",
                ));
            };
            let data = tokio::fs::read(entry.path())
                .await
                .map_err(|e| file_error(SessionFileErrorCode::Storage, e.to_string()))?;
            let start = usize::try_from(offset)
                .unwrap_or(data.len())
                .min(data.len());
            let end = (start + 64 * 1024).min(data.len());
            Ok(data[start..end].to_vec())
        })
    }

    fn register(
        &self,
        session_id: String,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<(), SessionFileError>> + Send + '_>> {
        Box::pin(async move {
            let canon = std::fs::canonicalize(&path).unwrap_or(path);
            self.registered
                .lock()
                .unwrap()
                .entry(session_id)
                .or_default()
                .insert(canon);
            Ok(())
        })
    }

    fn owns(
        &self,
        session_id: String,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<bool, SessionFileError>> + Send + '_>> {
        Box::pin(async move {
            let canon = std::fs::canonicalize(&path).unwrap_or(path);
            let dir = self.session_dir(&session_id);
            if let Ok(canon_dir) = std::fs::canonicalize(&dir)
                && canon.starts_with(&canon_dir)
            {
                return Ok(true);
            }
            Ok(self
                .registered
                .lock()
                .unwrap()
                .get(&session_id)
                .is_some_and(|set| set.contains(&canon)))
        })
    }

    fn owned_paths(
        &self,
        session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<PathBuf>, SessionFileError>> + Send + '_>> {
        Box::pin(async move {
            let mut out: Vec<PathBuf> = self
                .registered
                .lock()
                .unwrap()
                .get(&session_id)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            let dir = self.session_dir(&session_id);
            if let Ok(canon_dir) = std::fs::canonicalize(&dir)
                && !out.contains(&canon_dir)
            {
                out.push(canon_dir);
            }
            Ok(out)
        })
    }
}

/// Installs `dim-modality`, `dim-modality-aimux`, `dim-image-understanding`, and supporting
/// process services (`ManagementMethods`, `PluginFiles`, `SessionFiles`, `ModalityConnectionHost`)
/// into the persistent Dim `AgentBuilder` and root `Ctx`.
pub(super) fn install(
    builder: &mut AgentBuilder,
    root: &Ctx,
    data_dir: &Path,
    providers: Arc<ProviderCatalogService>,
    catalog: Arc<provider::Catalog>,
    stopping: CancellationToken,
) -> Result<(), String> {
    let storage = root
        .get::<FileStorage>()
        .ok_or("Dim file service did not start before modality install")?;
    let plugin_files = PluginFiles::new(storage, 0);
    let methods = ManagementMethods::new(
        Arc::new(MethodTable::new(Arc::new(|_, _| Ok(())))),
        stopping,
        None,
    );
    let connections = Arc::new(DesktopModalityConnections::new(providers));
    let session_files: Arc<dyn SessionFilesService> = Arc::new(DesktopSessionFiles::new(data_dir));

    root.provide(plugin_files).map_err(|e| e.to_string())?;
    root.provide(methods).map_err(|e| e.to_string())?;
    root.provide(capabilities::model_provider::service::ProviderService::new(
        catalog,
    ))
    .map_err(|e| e.to_string())?;
    root.provide(SessionFiles::new(session_files))
        .map_err(|e| e.to_string())?;

    builder
        .process_value(Arc::new(ModalityConnectionHost(connections)))
        .catalog_mut()
        .register_shared("managementMethods");

    dim_modality_aimux::install(builder);
    dim_modality::install_with(
        builder,
        InstallOptions {
            ocr_helper: None,
            ..Default::default()
        },
    );
    dim_image_understanding::install(builder);
    Ok(())
}

/// High-level facade allowing DeepChat routes (`images.generate`, `videos.generate`,
/// `speech.generate`, `audio.transcribe*`) and tools (`image_generate`, `video_generate`)
/// to execute through `dim-modality-aimux::MediaAdapter` + `dim-ocr`.
pub(crate) struct ModalityFacade {
    providers: Arc<ProviderCatalogService>,
    connections: Arc<DesktopModalityConnections>,
    adapter: Arc<MediaAdapter>,
    work_root: PathBuf,
}

impl ModalityFacade {
    pub(crate) fn new(providers: Arc<ProviderCatalogService>, data_dir: &Path) -> Self {
        let work_root = data_dir.join("artifacts").join("dim-modality-jobs");
        let _ = std::fs::create_dir_all(&work_root);
        Self {
            connections: Arc::new(DesktopModalityConnections::new(providers.clone())),
            providers,
            adapter: Arc::new(MediaAdapter::new()),
            work_root,
        }
    }

    /// Executes a `dim-modality-aimux` job (image/video/speech/transcription) when the
    /// provider has a supported Aimux vendor binding. Returns `Ok(None)` when the provider
    /// is not served by a native `dim-modality-aimux` route (allowing custom fallback).
    pub(crate) async fn try_run_aimux_job(
        &self,
        provider_id: &str,
        model_id: &str,
        category: &str,
        operation: &str,
        params: Value,
        files: Vec<JobFile>,
        cancel: CancellationToken,
    ) -> Result<Option<AdapterOutput>, String> {
        let record = self
            .providers
            .get_provider(provider_id)?
            .ok_or_else(|| format!("Provider not found: {provider_id}"))?;
        let vendor_id = canonical_modality_vendor(&record.id, &record.api_type);
        let op_kind = match (category, operation) {
            ("image", _) => dim_modality_aimux::vendor::Operation::Image,
            ("video", _) => dim_modality_aimux::vendor::Operation::Video,
            ("speech", "synthesize") => dim_modality_aimux::vendor::Operation::Speech,
            ("speech", "transcribe") => dim_modality_aimux::vendor::Operation::Transcription,
            _ => return Ok(None),
        };
        let protocol = provider::protocol_for_provider(&record, model_id);
        if dim_modality_aimux::vendor::binding(&vendor_id, model_id, Some(protocol), op_kind)
            .is_err()
        {
            return Ok(None);
        }

        let connection = self
            .connections
            .resolve_connection_for_target(
                provider_id,
                model_id,
                &format!("{category}.{operation}"),
                cancel.clone(),
            )
            .await
            .map_err(|e| e.to_string())?;

        let task_id = format!("mt_{}", uuid::Uuid::new_v4().simple());
        let job_dir = self.work_root.join(&task_id);
        tokio::fs::create_dir_all(&job_dir)
            .await
            .map_err(|e| e.to_string())?;

        let job = Job {
            task_id: task_id.clone(),
            category: category.to_owned(),
            operation: operation.to_owned(),
            model: types::ModelId {
                provider_id: vendor_id,
                model_id: model_id.to_owned(),
            },
            params,
            files,
            work_dir: job_dir.clone(),
        };

        let submitted = self
            .adapter
            .submit(job, connection, cancel.clone())
            .await
            .map_err(|e| e.to_string())?;

        let wait_conn = self
            .connections
            .resolve_connection_for_target(
                provider_id,
                model_id,
                &format!("{category}.{operation}"),
                cancel.clone(),
            )
            .await
            .map_err(|e| e.to_string())?;

        let output = self
            .adapter
            .wait(
                &task_id,
                submitted.remote_handle.as_deref(),
                wait_conn,
                ProgressSink::none(),
                cancel,
            )
            .await
            .map_err(|e| e.to_string())?;

        Ok(Some(output))
    }

    /// Runs `dim-ocr` directly in-process via `spawn_blocking` (macOS Apple Vision + PDFKit)
    /// without creating a nested Tokio runtime.
    pub(crate) async fn recognize_ocr_path(
        path: &Path,
        cancel: CancellationToken,
    ) -> Result<String, String> {
        if !dim_ocr::apple_vision_available() {
            return Ok(String::new());
        }
        let target = path.to_path_buf();
        let handle = tokio::task::spawn_blocking(move || {
            struct TempDirGuard(PathBuf);
            impl Drop for TempDirGuard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let tmp_dir = std::env::temp_dir().join(format!(
                "deepchat-dim-ocr-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
            let _guard = TempDirGuard(tmp_dir.clone());
            let args = vec![
                std::ffi::OsString::from("--input"),
                target.into_os_string(),
                std::ffi::OsString::from("--artifacts"),
                tmp_dir.as_os_str().to_os_string(),
            ];
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = dim_ocr::helper_main(args, &mut stdout, &mut stderr);
            if code != 0 {
                let err = String::from_utf8_lossy(&stderr).trim().to_string();
                return Err(if err.is_empty() {
                    format!("dim-ocr exited with code {code}")
                } else {
                    err
                });
            }
            let result_path = tmp_dir.join(dim_ocr::RESULT_FILE);
            let raw = std::fs::read_to_string(&result_path).map_err(|e| e.to_string())?;
            let doc: dim_ocr::Document = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            Ok::<String, String>(
                doc.pages
                    .into_iter()
                    .map(|p| p.text)
                    .filter(|t| !t.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            )
        });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err("OCR cancelled".into()),
            res = handle => res.map_err(|e| e.to_string())?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_modality_vendor_maps_deepchat_ids_to_dim_aimux_vendors() {
        assert_eq!(canonical_modality_vendor("gemini", "gemini"), "google");
        assert_eq!(canonical_modality_vendor("grok", "openai"), "xai");
        assert_eq!(canonical_modality_vendor("xai-grok", "openai"), "xai");
        assert_eq!(canonical_modality_vendor("chatgpt", "chatgpt"), "openai");
        assert_eq!(canonical_modality_vendor("openai", "openai"), "openai");
        assert_eq!(canonical_modality_vendor("fal", "openai"), "fal");
        assert_eq!(
            canonical_modality_vendor("custom-vertex", "vertex"),
            "google"
        );
    }

    #[tokio::test]
    async fn desktop_session_files_put_read_and_ownership_work() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DesktopSessionFiles::new(tmp.path());
        let stored = store
            .put(
                "sess-1".into(),
                "sample.png".into(),
                b"hello-image".to_vec(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(stored.bytes, 11);
        assert!(
            store
                .owns("sess-1".into(), stored.path.clone())
                .await
                .unwrap()
        );
        assert!(
            !store
                .owns("sess-2".into(), stored.path.clone())
                .await
                .unwrap()
        );
        let bytes = store
            .read("sess-1".into(), stored.file_id, 0, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(bytes, b"hello-image");
    }
}
