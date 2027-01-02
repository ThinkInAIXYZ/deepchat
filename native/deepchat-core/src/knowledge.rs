use crate::files::{
    detect_mime_type, extract_document, language_separators, list_supported_doc_extensions,
};
use crate::llm::NativeLlmEngine;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{main_db_path, now_ms, set_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use deepchat_storage::vector_store::{
    KnowledgeChunkRecord, KnowledgeFileRecord, SqliteKnowledgeDb, VectorMetric,
};
use regex::Regex;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use tokio_util::sync::CancellationToken;

const DEFAULT_CHUNK_SIZE: usize = 800;
const DEFAULT_CHUNK_OVERLAP: usize = 120;
const DEFAULT_SEPARATORS: [&str; 4] = ["\n\n", "\n", " ", ""];
const DEFAULT_EMBED_DIMS: usize = 128;
const DEFAULT_FRAGMENTS_NUMBER: usize = 8;
const EMBED_BATCH_SIZE: usize = 16;

#[derive(Debug, Clone)]
struct ResolvedKbConfig {
    embedding_provider_id: Option<String>,
    embedding_model_id: Option<String>,
    dimensions: usize,
    normalized: bool,
    chunk_size: usize,
    chunk_overlap: usize,
    separators: Vec<String>,
    fragments_number: usize,
}

impl Default for ResolvedKbConfig {
    fn default() -> Self {
        Self {
            embedding_provider_id: None,
            embedding_model_id: None,
            dimensions: DEFAULT_EMBED_DIMS,
            normalized: true,
            chunk_size: DEFAULT_CHUNK_SIZE,
            chunk_overlap: DEFAULT_CHUNK_OVERLAP,
            separators: DEFAULT_SEPARATORS.map(String::from).to_vec(),
            fragments_number: DEFAULT_FRAGMENTS_NUMBER,
        }
    }
}

#[derive(Default)]
struct Imports {
    paused: bool,
    active: HashMap<String, CancellationToken>,
}

struct KnowledgeBase {
    db: SqliteKnowledgeDb,
    imports: Mutex<Imports>,
}

impl KnowledgeBase {
    fn lock(&self) -> Result<MutexGuard<'_, Imports>, String> {
        self.imports
            .lock()
            .map_err(|_| "Knowledge imports lock poisoned".into())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        let mut imports = self.lock()?;
        self.db.delete_file(id)?;
        if let Some(task) = imports.active.remove(id) {
            task.cancel();
        }
        Ok(())
    }

    fn pause(&self) -> Result<Vec<KnowledgeFileRecord>, String> {
        let mut imports = self.lock()?;
        self.db.pause_all_running()?;
        imports.paused = true;
        let files = self.db.list_files()?;
        // An add still extracting its source has no row yet. It will observe the pause
        // when it publishes its first status, or proceed if the pause was already lifted.
        for file in &files {
            if let Some(task) = imports.active.remove(&file.id) {
                task.cancel();
            }
        }
        Ok(files)
    }

    fn resume(&self) -> Result<Vec<KnowledgeFileRecord>, String> {
        let mut imports = self.lock()?;
        let files = self.db.list_files()?;
        imports.paused = false;
        Ok(files)
    }
}

enum Import<'a> {
    New(&'a Path),
    Retry(&'a str),
    Resume(&'a str),
}

// Ownership ends under the same lock as the terminal write, before any event callback.
// A revoked worker must never release or update a newer attempt for the same file.
struct ActiveImport<'a> {
    service: &'a KnowledgeService,
    kb_id: &'a str,
    base: &'a KnowledgeBase,
    id: String,
    cancel: CancellationToken,
}

impl ActiveImport<'_> {
    fn release(&self, imports: &mut Imports) {
        imports.active.remove(&self.id);
        self.cancel.cancel();
    }
}

impl Drop for ActiveImport<'_> {
    fn drop(&mut self) {
        if self.cancel.is_cancelled() {
            return;
        }
        if let Ok(mut imports) = self.base.lock()
            && !self.cancel.is_cancelled()
        {
            // A dropped future has no worker to finish a processing row.
            let interrupted = self
                .base
                .db
                .get_file(&self.id)
                .ok()
                .flatten()
                .filter(|f| f.status == "processing");
            self.release(&mut imports);
            if let Some(mut file) = interrupted {
                file.status = "paused".into();
                let saved = self.base.db.update_file(&file).is_ok();
                drop(imports);
                if saved && !std::thread::panicking() {
                    self.service.emit_file_updated(self.kb_id, &file);
                }
            }
        }
    }
}

pub struct KnowledgeService {
    storage: Arc<StorageRuntime>,
    llm: Arc<NativeLlmEngine>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    stores: Mutex<HashMap<String, Arc<KnowledgeBase>>>,
}

impl KnowledgeService {
    pub fn new(storage: Arc<StorageRuntime>, llm: Arc<NativeLlmEngine>) -> Self {
        Self {
            storage,
            llm,
            ctx: OnceLock::new(),
            stores: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    fn emit(&self, name: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(name, payload);
        }
    }

    fn main_handle(&self) -> Result<String, String> {
        self.storage
            .registry
            .open(&main_db_path(&self.storage.user_data_dir), None)
            .map_err(|e| e.to_string())
    }

    fn read_configs(conn: &rusqlite::Connection) -> Result<Option<Vec<Value>>, String> {
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key='knowledgeConfigs'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        raw.map(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
            .transpose()
    }

    fn configs(&self) -> Result<Option<Vec<Value>>, String> {
        with_main_db(&self.storage, &self.main_handle()?, Self::read_configs)
    }

    fn save_configs(&self, input: &Value) -> Result<Value, String> {
        let configs = input["configs"]
            .as_array()
            .ok_or("Invalid knowledge configuration")?;
        let mut ids = std::collections::HashSet::new();
        for config in configs {
            let id = config["id"].as_str().ok_or("Missing knowledge base ID")?;
            if !valid_id(id) || !ids.insert(id.to_lowercase()) {
                return Err("Invalid or duplicate knowledge base ID".into());
            }
        }
        // Only an explicit deletion may erase index data. Bulk settings imports remain non-destructive.
        let removed_id = input["removeId"].as_str();
        let removed = removed_id
            .map(|id| self.get_or_open_store(id))
            .transpose()?;
        let mut imports = removed.as_ref().map(|base| base.lock()).transpose()?;
        with_main_db(&self.storage, &self.main_handle()?, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let current = Self::read_configs(&tx)?.unwrap_or_default();
            if let Some(expected) = input.get("expectedConfigs")
                && expected.as_array() != Some(&current)
            {
                return Err("Knowledge settings changed. Refresh and retry.".into());
            }
            set_app_setting(&tx, "knowledgeConfigs", &input["configs"], false)?;
            if let (Some(id), Some(base), Some(imports)) =
                (removed_id, removed.as_ref(), imports.as_mut())
            {
                if input.get("expectedConfigs").is_none()
                    || !current.iter().any(|item| item["id"] == id)
                    || ids.contains(&id.to_lowercase())
                {
                    return Err("Invalid knowledge base removal".into());
                }
                base.db.clear_index()?;
                imports.paused = false;
                for (_, task) in imports.active.drain() {
                    task.cancel();
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(json!({"configs":configs}))
        })
    }

    fn resolve_kb_config(&self, kb_id: &str) -> Result<ResolvedKbConfig, String> {
        // A standalone core with no saved knowledge settings supports local indexing.
        let Some(configs) = self.configs()? else {
            return Ok(ResolvedKbConfig::default());
        };
        let entry = configs
            .iter()
            .find(|entry| entry["id"] == kb_id)
            .ok_or("Knowledge base not found")?;

        let embedding_provider_id = entry
            .pointer("/embedding/providerId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let embedding_model_id = entry
            .pointer("/embedding/modelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let dimensions = entry
            .get("dimensions")
            .and_then(Value::as_u64)
            .filter(|&d| d > 0)
            .map(|d| d as usize)
            .ok_or("Invalid knowledge embedding dimensions")?;
        let chunk_size = entry
            .get("chunkSize")
            .and_then(Value::as_u64)
            .filter(|&c| c > 0)
            .map(|c| c as usize)
            .unwrap_or(DEFAULT_CHUNK_SIZE);
        let chunk_overlap = entry
            .get("chunkOverlap")
            .and_then(Value::as_u64)
            .map(|o| (o as usize).min(chunk_size.saturating_sub(1)))
            .unwrap_or(DEFAULT_CHUNK_OVERLAP.min(chunk_size.saturating_sub(1)));
        let separators = entry
            .get("separators")
            .and_then(|value| serde_json::from_value::<Vec<String>>(value.clone()).ok())
            .filter(|separators| !separators.is_empty())
            .unwrap_or_else(|| DEFAULT_SEPARATORS.map(String::from).to_vec());
        let fragments_number = entry
            .get("fragmentsNumber")
            .and_then(Value::as_u64)
            .filter(|&f| f > 0)
            .map(|f| (f as usize).clamp(1, 50))
            .unwrap_or(DEFAULT_FRAGMENTS_NUMBER);

        if embedding_provider_id.is_none() || embedding_model_id.is_none() || dimensions > 65536 {
            return Err("Invalid knowledge embedding model or dimensions".into());
        }
        Ok(ResolvedKbConfig {
            normalized: entry["normalized"].as_bool().unwrap_or(true),
            embedding_provider_id,
            embedding_model_id,
            dimensions,
            chunk_size,
            chunk_overlap,
            separators,
            fragments_number,
        })
    }

    fn kb_db_path(&self, kb_id: &str) -> Result<PathBuf, String> {
        let kb_dir = self
            .storage
            .user_data_dir
            .join("app_db")
            .join("KnowledgeBase");
        let target = kb_dir.join(format!("{kb_id}.db"));
        if !target.exists() {
            // Migrate legacy native `<userData>/knowledge/<id>.db` or Electron `.sqlite` file if present
            let legacy_candidates = [
                self.storage
                    .user_data_dir
                    .join("knowledge")
                    .join(format!("{kb_id}.db")),
                kb_dir.join(format!("{kb_id}.sqlite")),
                kb_dir.join(kb_id).join("knowledge.db"),
            ];
            for legacy in legacy_candidates {
                if legacy.is_file() {
                    std::fs::create_dir_all(&kb_dir).map_err(|e| e.to_string())?;
                    let temp = kb_dir.join(format!("{}.tmp", uuid::Uuid::new_v4()));
                    if let Err(error) =
                        std::fs::copy(&legacy, &temp).and_then(|_| std::fs::rename(&temp, &target))
                    {
                        let _ = std::fs::remove_file(temp);
                        return Err(format!("Knowledge database migration failed: {error}"));
                    }
                    break;
                }
            }
        }
        Ok(target)
    }

    fn get_or_open_store(&self, kb_id: &str) -> Result<Arc<KnowledgeBase>, String> {
        if !valid_id(kb_id) {
            return Err("Invalid knowledge base identifier".into());
        }
        let mut guard = self
            .stores
            .lock()
            .map_err(|_| "kb stores lock poisoned".to_string())?;
        if let Some(existing) = guard.get(kb_id) {
            return Ok(Arc::clone(existing));
        }
        let db_path = self.kb_db_path(kb_id)?;
        let db = SqliteKnowledgeDb::open_or_init(&db_path, None)?;
        // No worker survives a process restart. Expose interrupted rows as resumable.
        db.pause_all_running()?;
        let store = Arc::new(KnowledgeBase {
            db,
            imports: Mutex::default(),
        });
        guard.insert(kb_id.to_string(), Arc::clone(&store));
        Ok(store)
    }

    fn emit_file_updated(&self, kb_id: &str, rec: &KnowledgeFileRecord) {
        let mut payload = format_file_message(rec);
        payload["knowledgeBaseId"] = json!(kb_id);
        payload["version"] = json!(now_ms());
        self.emit("knowledge.file.updated", payload);
    }

    fn emit_file_progress(
        &self,
        kb_id: &str,
        file_id: &str,
        completed: usize,
        error: usize,
        total: usize,
    ) {
        self.emit(
            "knowledge.file.progress",
            json!({
                "knowledgeBaseId": kb_id,
                "fileId": file_id,
                "completed": completed,
                "error": error,
                "total": total,
                "version": now_ms(),
            }),
        );
    }

    pub async fn index_file(&self, kb_id: &str, file_path: &Path) -> Result<Value, String> {
        self.import(kb_id, Import::New(file_path))
            .await?
            .ok_or_else(|| "Import cancelled".into())
    }

    async fn import(&self, kb_id: &str, source: Import<'_>) -> Result<Option<Value>, String> {
        let base = self.get_or_open_store(kb_id)?;
        let resuming = matches!(source, Import::Resume(_));
        let (task, previous, path, cfg) = {
            let mut imports = base.lock()?;
            let cfg = self.resolve_kb_config(kb_id)?;
            let (id, previous, path) = match source {
                Import::New(path) => (
                    format!("kf-{}", uuid::Uuid::new_v4()),
                    None,
                    path.to_owned(),
                ),
                Import::Retry(id) | Import::Resume(id) => {
                    // A resume snapshot is advisory. Re-read and claim the live row together.
                    let current = base.db.get_file(id)?;
                    if resuming
                        && (imports.paused
                            || imports.active.contains_key(id)
                            || !current.as_ref().is_some_and(is_queued))
                    {
                        return Ok(None);
                    }
                    let file = current.ok_or("File not found in knowledge base")?;
                    if imports.active.contains_key(id) {
                        return Err("This file is already being indexed".into());
                    }
                    let path = PathBuf::from(&file.path);
                    (id.to_owned(), Some(file), path)
                }
            };
            let cancel = CancellationToken::new();
            imports.active.insert(id.clone(), cancel.clone());
            (
                ActiveImport {
                    service: self,
                    kb_id,
                    base: &base,
                    id,
                    cancel,
                },
                previous,
                path,
                cfg,
            )
        };
        let replacing = previous.as_ref().is_some_and(|f| f.status == "completed");
        let id = task.id.clone();
        let settings = cfg.clone();
        let prepared = tokio::task::spawn_blocking(move || prepare_file(&path, &id, &settings))
            .await
            .unwrap_or_else(|_| Err("Document extraction interrupted".into()));
        let (mut file, chunks) = {
            let mut imports = base.lock()?;
            if task.cancel.is_cancelled() {
                return cancelled_import(&base.db, &task.id, resuming, replacing);
            }
            let (mut file, chunks) = match prepared {
                Ok(prepared) => prepared,
                Err(reason) => {
                    let Some(mut file) = previous else {
                        return Err(reason);
                    };
                    if replacing {
                        return Err(format!("{reason}. The previous index is still available."));
                    }
                    file.status = "error".into();
                    if !file.metadata.is_object() {
                        file.metadata = json!({});
                    }
                    file.metadata["errorReason"] = json!(format!(
                        "Cannot index file. Check or restore the source file and retry. {reason}"
                    ));
                    (file, Vec::new())
                }
            };
            if replacing && file.status == "error" {
                return Err(
                    "No indexable text found. The previous index is still available.".into(),
                );
            }
            if imports.paused && file.status != "error" {
                if replacing {
                    return Err("Indexing is paused. Resume and retry. The previous index is still available.".into());
                }
                file.status = "paused".into();
            }
            if !replacing {
                if matches!(source, Import::New(_)) {
                    base.db.upsert_file(&file)?;
                } else {
                    base.db.update_file(&file)?;
                }
            }
            if file.status != "processing" {
                task.release(&mut imports);
            }
            (file, chunks)
        };
        if !replacing {
            self.emit_file_updated(kb_id, &file);
        }
        if file.status != "processing" {
            return Ok(Some(json!({"data": format_file_message(&file)})));
        }

        let index = self
            .embed_chunks(&task, &cfg, &chunks)
            .await
            .map(|vectors| {
                let records: Vec<_> = chunks
                    .into_iter()
                    .enumerate()
                    .map(|(idx, text)| KnowledgeChunkRecord {
                        id: format!("{}-c{idx}", file.id),
                        file_id: file.id.clone(),
                        metadata: json!({
                            "from": file.name, "filePath": file.path, "content": text,
                            "fileName": file.name, "chunkIndex": idx, "source": file.path,
                        }),
                        content: text,
                        status: "completed".into(),
                        error: None,
                    })
                    .collect();
                (records, vectors)
            });
        {
            let mut imports = base.lock()?;
            if task.cancel.is_cancelled() {
                return cancelled_import(&base.db, &task.id, resuming, replacing);
            }
            file.status = "completed".into();
            if let Err(reason) = index.and_then(|(records, vectors)| {
                base.db.replace_file_index(&file, &records, &vectors)
            }) {
                if replacing {
                    return Err(format!("{reason}. The previous index is still available."));
                }
                file.status = "error".into();
                file.metadata["errorReason"] = json!(reason);
                base.db.update_file(&file)?;
            }
            task.release(&mut imports);
        }
        self.emit_file_updated(kb_id, &file);
        Ok(Some(json!({"data": format_file_message(&file)})))
    }

    // Neither a provider request nor an event callback owns the imports lock.
    async fn embed_chunks(
        &self,
        task: &ActiveImport<'_>,
        cfg: &ResolvedKbConfig,
        chunks: &[String],
    ) -> Result<Vec<Vec<f32>>, String> {
        let kb_id = task.kb_id;
        let total = chunks.len();
        let mut vectors = Vec::new();
        if task.cancel.is_cancelled() {
            return Err("Import cancelled".to_owned());
        }
        self.emit_file_progress(kb_id, &task.id, 0, 0, total);
        for batch in chunks.chunks(EMBED_BATCH_SIZE) {
            let embeddings = tokio::select! {
                biased;
                _ = task.cancel.cancelled() => return Err("Import cancelled".to_string()),
                result = self.llm.knowledge_embeddings(
                    cfg.embedding_provider_id.as_deref(),
                    cfg.embedding_model_id.as_deref(),
                    batch, cfg.dimensions,
                ) => result?,
            };
            vectors.extend(embeddings);
            self.emit_file_progress(kb_id, &task.id, vectors.len(), 0, total);
        }
        Ok(vectors)
    }

    pub(crate) async fn query_tool(&self, args: &Value) -> Result<Vec<Value>, String> {
        let query = args["query"].as_str().unwrap_or_default();
        let configs = self.configs()?.unwrap_or_default();
        let enabled: Vec<_> = configs
            .iter()
            .filter(|cfg| cfg["enabled"] == true)
            .collect();
        let selected = match args["knowledgeBaseId"].as_str().filter(|id| !id.is_empty()) {
            Some(id) => enabled
                .iter()
                .find(|cfg| cfg["id"] == id)
                .copied()
                .ok_or("Knowledge base not found or disabled")?,
            None => match enabled.as_slice() {
                [only] => *only,
                [] => return Err("No knowledge base is enabled".into()),
                _ => {
                    let choices: Vec<_> = enabled
                        .iter()
                        .map(|cfg| json!({"id":cfg["id"],"description":cfg["description"]}))
                        .collect();
                    return Err(format!("Select a knowledgeBaseId: {}", json!(choices)));
                }
            },
        };
        let id = selected["id"].as_str().ok_or("Missing knowledge base ID")?;
        let limit = args["topK"]
            .as_u64()
            .or_else(|| selected["fragmentsNumber"].as_u64())
            .unwrap_or(DEFAULT_FRAGMENTS_NUMBER as u64);
        let hits = self.query(id, query, limit as usize).await?;
        if !self
            .configs()?
            .unwrap_or_default()
            .iter()
            .any(|cfg| cfg == selected)
        {
            return Err("Knowledge settings changed. Retry the query.".into());
        }
        Ok(hits)
    }

    pub async fn query(
        &self,
        kb_id: &str,
        query: &str,
        top_k: usize,
    ) -> Result<Vec<Value>, String> {
        if query.trim().is_empty() {
            return Err("A knowledge search query is required".into());
        }
        let base = self.get_or_open_store(kb_id)?;
        let cfg = self.resolve_kb_config(kb_id)?;
        let vectors = self
            .llm
            .knowledge_embeddings(
                cfg.embedding_provider_id.as_deref(),
                cfg.embedding_model_id.as_deref(),
                &[query.to_string()],
                cfg.dimensions,
            )
            .await?;
        let metric = if cfg.normalized {
            VectorMetric::Cosine
        } else {
            VectorMetric::Ip
        };
        tokio::task::spawn_blocking(move || {
            base.db
                .search_files(&vectors[0], top_k.clamp(1, 50), None, metric, true)
        })
        .await
        .map_err(|_| "Knowledge search interrupted".to_string())?
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "config.getKnowledgeConfigs" => Some(
                self.configs()
                    .map(|configs| json!({"configs":configs.unwrap_or_default()})),
            ),
            "config.setKnowledgeConfigs" => Some(self.save_configs(input).inspect(|_| {
                self.emit("knowledge.changed", json!({}));
            })),
            "knowledge.isSupported" => Some(Ok(json!({ "supported": true }))),
            "knowledge.getSupportedLanguages" => Some(Ok(json!({
                "languages": [
                    "markdown", "text", "rust", "typescript", "javascript",
                    "python", "html", "json", "go", "java", "cpp"
                ]
            }))),
            "knowledge.getSeparatorsForLanguage" => {
                let lang = input
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or("text");
                Some(Ok(json!({ "separators": language_separators(lang) })))
            }
            "knowledge.getSupportedFileExtensions" => {
                Some(Ok(json!({ "extensions": list_supported_doc_extensions() })))
            }
            "knowledge.validateFile" => {
                let p = input.get("filePath").and_then(Value::as_str).unwrap_or("");
                let path = Path::new(p);
                if !path.is_file() {
                    return Some(Ok(json!({
                        "result": {
                            "isSupported": false,
                            "error": "File does not exist",
                        }
                    })));
                }
                let mime = detect_mime_type(path);
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| format!(".{}", s.to_ascii_lowercase()))
                    .unwrap_or_default();
                let supported_exts = list_supported_doc_extensions();
                if supported_file(&ext, &mime) {
                    let adapter_type = match ext.as_str() {
                        ".pdf" => "pdf",
                        ".docx" => "docx",
                        ".xlsx" => "xlsx",
                        ".pptx" => "pptx",
                        ".odt" => "odt",
                        ".html" | ".htm" => "html",
                        ".md" | ".markdown" => "markdown",
                        _ => "text",
                    };
                    // Strictly OMIT `error` when valid so Zod `.optional()` passes!
                    Some(Ok(json!({
                        "result": {
                            "isSupported": true,
                            "mimeType": mime,
                            "adapterType": adapter_type,
                        }
                    })))
                } else {
                    Some(Ok(json!({
                        "result": {
                            "isSupported": false,
                            "mimeType": mime,
                            "error": format!("Unsupported file extension: {}", if ext.is_empty() { "(none)" } else { &ext }),
                            "suggestedExtensions": supported_exts,
                        }
                    })))
                }
            }
            "knowledge.listFiles" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                Some((|| {
                    let store = self.get_or_open_store(kb_id)?;
                    let files = store.db.list_files()?;
                    let mapped: Vec<Value> = files.iter().map(format_file_message).collect();
                    Ok(json!({ "files": mapped }))
                })())
            }
            "knowledge.addFile" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let fp = input.get("filePath").and_then(Value::as_str).unwrap_or("");
                Some(match self.index_file(kb_id, Path::new(fp)).await {
                    Ok(r) => Ok(json!({ "result": r })),
                    Err(e) => Ok(json!({ "result": { "error": e } })),
                })
            }
            "knowledge.deleteFile" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let fid = input.get("fileId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let store = self.get_or_open_store(kb_id)?;
                    store.delete(fid)?;
                    self.emit("knowledge.changed", json!({"knowledgeBaseId":kb_id}));
                    Ok(json!({ "deleted": true }))
                })())
            }
            "knowledge.reAddFile" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let fid = input.get("fileId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(match self.import(kb_id, Import::Retry(fid)).await {
                    Ok(Some(result)) => json!({"result": result}),
                    Ok(None) => json!({"result":{"error":"Import cancelled"}}),
                    Err(reason) => json!({"result":{"error":reason}}),
                }))
            }
            "knowledge.similarityQuery" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let query = input.get("query").and_then(Value::as_str).unwrap_or("");
                Some(
                    async {
                        let cfg = self.resolve_kb_config(kb_id)?;
                        self.query(kb_id, query, cfg.fragments_number)
                            .await
                            .map(|r| json!({"results": r}))
                    }
                    .await,
                )
            }
            "knowledge.pauseAllRunningTasks" => {
                let kb_id = input["knowledgeBaseId"].as_str().unwrap_or("default");
                Some((|| {
                    let store = self.get_or_open_store(kb_id)?;
                    for file in store.pause()?.iter().filter(|file| file.status == "paused") {
                        self.emit_file_updated(kb_id, file);
                    }
                    Ok(json!({"paused":true}))
                })())
            }
            "knowledge.resumeAllPausedTasks" => {
                let kb_id = input["knowledgeBaseId"].as_str().unwrap_or("default");
                Some(
                    async {
                        let store = self.get_or_open_store(kb_id)?;
                        for file in store.resume()?.iter().filter(|file| is_queued(file)) {
                            self.import(kb_id, Import::Resume(&file.id)).await?;
                        }
                        Ok(json!({"resumed": true}))
                    }
                    .await,
                )
            }
            _ => None,
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

fn is_queued(file: &KnowledgeFileRecord) -> bool {
    matches!(file.status.as_str(), "paused" | "pending")
}

fn cancelled_import(
    db: &SqliteKnowledgeDb,
    id: &str,
    resuming: bool,
    replacing: bool,
) -> Result<Option<Value>, String> {
    if resuming {
        return Ok(None);
    }
    match db.get_file(id)? {
        Some(file) if !replacing => Ok(Some(json!({"data": format_file_message(&file)}))),
        Some(_) => Err("Import interrupted. Check the current file status and retry.".into()),
        None => Err("Knowledge file was removed during indexing".into()),
    }
}

fn supported_file(extension: &str, mime: &str) -> bool {
    list_supported_doc_extensions().contains(&extension)
        || mime.starts_with("text/")
        || matches!(
            mime,
            "application/json" | "application/xml" | "application/yaml" | "application/toml"
        )
}

fn prepare_file(
    path: &Path,
    id: &str,
    cfg: &ResolvedKbConfig,
) -> Result<(KnowledgeFileRecord, Vec<String>), String> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !supported_file(&format!(".{extension}"), &detect_mime_type(path)) {
        return Err("Unsupported knowledge document format".into());
    }
    let doc = extract_document(path)?;
    if doc.truncated {
        return Err(
            "Document exceeds the extraction limit. Split it into smaller files and retry".into(),
        );
    }
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let text = doc.text.replace("\r\n", "\n");
    const TOO_MANY: &str = "Too many chunks. Increase chunk size or reduce overlap and retry";
    let chunks = split_text_chunks(&text, cfg.chunk_size, cfg.chunk_overlap, &cfg.separators)
        .ok_or(TOO_MANY)?;
    // Bound both duplicated text and vectors before copying overlapping chunks.
    let longest = text.chars().count().min(cfg.chunk_size);
    if chunks.len() > 32_768
        || chunks.len().saturating_mul(longest + cfg.dimensions) > 32 * 1024 * 1024
    {
        return Err(TOO_MANY.into());
    }
    let chunks: Vec<String> = chunks.into_iter().map(String::from).collect();
    let mut file = KnowledgeFileRecord {
        id: id.to_owned(),
        name: path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("document")
            .to_owned(),
        path: path.display().to_string(),
        mime_type: doc.mime_type,
        status: "processing".into(),
        uploaded_at: now_ms(),
        metadata: json!({"size": meta.len(), "totalChunks": chunks.len()}),
    };
    if chunks.is_empty() {
        file.status = "error".into();
        file.metadata["errorReason"] = json!(
            "No indexable text found. Check the file format or run OCR on scans, then retry."
        );
    }
    Ok((file, chunks))
}

fn format_file_message(f: &KnowledgeFileRecord) -> Value {
    let status = match f.status.as_str() {
        "processing" | "completed" | "error" | "paused" => f.status.as_str(),
        "pending" => "processing",
        _ => "error",
    };
    let size = f.metadata.get("size").and_then(Value::as_u64).unwrap_or(0);
    let total_chunks = f
        .metadata
        .get("totalChunks")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut meta = json!({
        "size": size,
        "totalChunks": total_chunks,
    });
    if let Some(reason) = f
        .metadata
        .get("errorReason")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        meta["errorReason"] = json!(reason);
    }
    json!({
        "id": f.id,
        "name": f.name,
        "path": f.path,
        "mimeType": f.mime_type,
        "status": status,
        "uploadedAt": f.uploaded_at,
        "metadata": meta,
    })
}

/// Upper bound on characters examined while trimming and filtering windows. Near-full overlap over
/// whitespace-heavy text otherwise rescans the same long run in every window.
const SPLIT_WORK_BUDGET: usize = 1 << 28;

/// Splits before the first listed separator the text contains, trying the later ones only on pieces
/// longer than `chunk_size`, and joins neighbouring pieces up to that size. Without a separator the
/// text is cut between characters, keeping marks with their letter and emoji sequences whole.
/// Returns `None` once the trimming work exceeds `SPLIT_WORK_BUDGET`.
pub fn split_text_chunks<'a>(
    text: &'a str,
    chunk_size: usize,
    overlap: usize,
    separators: &[String],
) -> Option<Vec<&'a str>> {
    let mut budget = SPLIT_WORK_BUDGET;
    split_within_budget(text, chunk_size, overlap, separators, &mut budget)
}

/// Keeps a window when it has a meaningful character; returns false once the work budget is spent.
/// The filter drops only windows made solely of whitespace, `#`, `\` and U+FEFF.
fn push_window<'a>(chunks: &mut Vec<&'a str>, budget: &mut usize, window: &'a str) -> bool {
    let chunk = window.trim();
    // Ignore markup-only chunks without stripping meaningful characters from paths and code.
    let first_meaningful = chunk
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace() && !matches!(ch, '#' | '\\' | '\u{feff}'));
    // Trimming touched the boundary whitespace; the scan covered the prefix up to the first
    // meaningful character, or the whole chunk when there is none. Long `#` runs are charged here.
    let scanned = match first_meaningful {
        Some((at, ch)) => at + ch.len_utf8(),
        None => chunk.len(),
    };
    let cost = window.len() - chunk.len() + scanned;
    if first_meaningful.is_some() {
        chunks.push(chunk);
    }
    match budget.checked_sub(cost + 1) {
        Some(left) => {
            *budget = left;
            true
        }
        None => false,
    }
}

/// True for characters the markup filter of `push_window` ignores.
fn is_filtered_symbol(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '#' | '\\' | '\u{feff}')
}

/// Flushes one window of a character-level split. A final window made only of filterable symbols
/// (the `#` of `C#`, the `\` of `C:\foo\`) belongs to the word before it when nothing but
/// non-whitespace separates them, so the window is re-cut to start at that word's nearest
/// meaningful character while the size allows. The previous window then ends `overlap` characters
/// after the new start, which keeps the overlap contract (`abc`, `c##` for `abc##` at size 4 and
/// overlap 1). Whitespace is never crossed: a symbol after whitespace stays standalone markup and
/// is filtered as before. `prev` is the previous window's range and whether it was kept.
#[allow(clippy::too_many_arguments)]
fn push_char_window<'a>(
    chunks: &mut Vec<&'a str>,
    budget: &mut usize,
    text: &'a str,
    starts: &[usize],
    prev: &mut Option<(usize, usize, bool)>,
    first: usize,
    end: usize,
    chunk_size: usize,
    overlap: usize,
) -> bool {
    let mut first = first;
    let window = &text[first..end];
    if window.chars().all(is_filtered_symbol)
        && window.chars().next().is_some_and(|ch| !ch.is_whitespace())
        && let Some((prev_start, prev_end, true)) = *prev
        && prev_end >= first
        // A symbol at/after `prev_end` must continue the token without whitespace in between;
        // a window whose only symbols are already covered by the overlap leaves the chunk whole.
        && text[first..prev_end].chars().all(|ch| !ch.is_whitespace())
        && text[prev_end..end].chars().next().is_some_and(|ch| !ch.is_whitespace())
        && let Ok(mut at) = starts.binary_search(&first)
        && let Ok(floor) = starts.binary_search(&prev_start)
    {
        // Trailing whitespace is trimmed from the chunk, so it does not count against the size.
        let mut length = window.trim_end().chars().count();
        let mut found = None;
        while at > floor {
            let piece = &text[starts[at - 1]..starts[at]];
            let piece_length = piece.chars().count();
            if piece.chars().any(char::is_whitespace) || length + piece_length > chunk_size {
                break;
            }
            length += piece_length;
            at -= 1;
            if !piece.chars().all(is_filtered_symbol) {
                found = Some(at);
                break;
            }
        }
        if let Some(at) = found {
            let moved = starts[at];
            // The previous window keeps at most `overlap` characters past the new start.
            let keep = starts[at + 1..]
                .iter()
                .copied()
                .chain([text.len()])
                .nth(overlap.saturating_sub(1))
                .filter(|_| overlap > 0)
                .unwrap_or(moved)
                .min(prev_end);
            let rest = text[prev_start..keep].trim();
            if rest.is_empty() {
                // Only whitespace precedes the new start: the re-cut window replaces the previous one.
                chunks.pop();
                first = moved;
            } else if !rest.is_empty() && !rest.chars().all(is_filtered_symbol) {
                chunks.pop();
                chunks.push(rest);
                first = moved;
            }
        }
    }
    let before = chunks.len();
    *prev = Some((first, end, false));
    let ok = push_window(chunks, budget, &text[first..end]);
    if let Some(entry) = prev {
        entry.2 = chunks.len() > before;
    }
    ok
}

fn split_within_budget<'a>(
    text: &'a str,
    chunk_size: usize,
    overlap: usize,
    separators: &[String],
    budget: &mut usize,
) -> Option<Vec<&'a str>> {
    static CHARACTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)\p{RI}{2}|.(?:[\p{gcb=Extend}\p{gcb=SpacingMark}]|\x{200D}\p{ExtPict}?)*")
            .expect("valid character pattern")
    });
    let (separator, rest) = separators
        .iter()
        .position(|separator| text.contains(separator.as_str()))
        .map_or(("", &[][..]), |index| {
            (separators[index].as_str(), &separators[index + 1..])
        });
    let starts: Vec<usize> = if separator.is_empty() {
        CHARACTER.find_iter(text).map(|m| m.start()).collect()
    } else {
        let found = text.match_indices(separator).map(|(start, _)| start);
        std::iter::once(0)
            .chain(found.filter(|&start| start > 0))
            .collect()
    };
    let ends = starts.iter().skip(1).copied().chain([text.len()]);

    let mut chunks = Vec::new();
    let mut pending = VecDeque::new();
    let mut total = 0;
    let mut prev = None;
    let by_character = separator.is_empty();
    let flush = |chunks: &mut Vec<&'a str>,
                 budget: &mut usize,
                 prev: &mut Option<(usize, usize, bool)>,
                 first: usize,
                 end: usize| {
        if by_character {
            push_char_window(
                chunks, budget, text, &starts, prev, first, end, chunk_size, overlap,
            )
        } else {
            push_window(chunks, budget, &text[first..end])
        }
    };
    for (start, end) in starts.iter().copied().zip(ends) {
        let piece = &text[start..end];
        let length = piece.chars().count();
        if total + length > chunk_size {
            if let Some(&(first, _)) = pending.front()
                && !flush(&mut chunks, budget, &mut prev, first, start)
            {
                return None;
            }
            while total > overlap || total + length > chunk_size {
                let Some((_, dropped)) = pending.pop_front() else {
                    break;
                };
                total -= dropped;
            }
        }
        if length > chunk_size && !separator.is_empty() {
            // The leading separator whitespace is trimmed from the chunk anyway, so a piece that
            // fits without it stays whole instead of losing a trailing `#` to the markup filter.
            let trimmed = piece.trim();
            if trimmed.chars().count() <= chunk_size {
                if !push_window(&mut chunks, budget, trimmed) {
                    return None;
                }
            } else {
                for chunk in split_within_budget(trimmed, chunk_size, overlap, rest, budget)? {
                    if !push_window(&mut chunks, budget, chunk) {
                        return None;
                    }
                }
            }
        } else {
            pending.push_back((start, length));
            total += length;
        }
    }
    if let Some(&(first, _)) = pending.front()
        && !flush(&mut chunks, budget, &mut prev, first, text.len())
    {
        return None;
    }
    Some(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_keep_words_and_characters_whole() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let split =
            |text, size, overlap| split_text_chunks(text, size, overlap, &separators).unwrap();

        assert_eq!(
            split("one two three four five", 10, 5),
            ["one two", "two three", "four five"]
        );
        assert_eq!(
            split("ذهب الولد إلى المدرسة\n\nعاد مساء", 14, 0),
            ["ذهب الولد إلى", "المدرسة", "عاد مساء"]
        );
        // Text without separators still respects the limit.
        assert_eq!(
            split("知识库文件切分", 3, 1),
            ["知识库", "库文件", "件切分"]
        );
        assert_eq!(split("بِسْمِ👨‍👩‍👧🇮🇶🇮🇶", 5, 0), ["بِسْ", "مِ", "👨‍👩‍👧", "🇮🇶🇮🇶"]);
    }

    // Review of #2937: a word that fits once its leading space is trimmed must not be cut.
    #[test]
    fn exact_fit_word_keeps_its_trailing_hash_and_letters() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let split = |text, size| split_text_chunks(text, size, 0, &separators).unwrap();

        assert_eq!(split("x C#", 2), ["x", "C#"]);
        assert_eq!(split("abc rust", 4), ["abc", "rust"]);
        // A word longer than the size is cut by character without its leading space, losing no text.
        assert_eq!(split("abc rusty", 4), ["abc", "rust", "y"]);
        // Meaningful separators stay attached to the piece they lead.
        let pipe = ["|".to_string()];
        assert_eq!(
            split_text_chunks("a b|c d|e f", 4, 0, &pipe).unwrap(),
            ["a b", "|c d", "|e f"]
        );
    }

    // Review of #2937: near-full overlap over a whitespace run rescanned it in every window.
    #[test]
    fn whitespace_run_with_near_full_overlap_stops_on_the_work_budget() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let text = format!("{}a", " ".repeat(511_999));
        let started = std::time::Instant::now();
        assert!(split_text_chunks(&text, 256_000, 255_999, &separators).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }

    // Review of #2937: `.any()` scanned a long `#` run per window while only one character was charged.
    #[test]
    fn hash_runs_around_one_letter_are_charged_for_the_scanned_prefix() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let text = format!("{}a{}", "#".repeat(1023), "#".repeat(1023));
        let mut budget = SPLIT_WORK_BUDGET;
        let chunks = split_within_budget(&text, 1024, 1023, &separators, &mut budget).unwrap();
        assert_eq!(chunks.len(), 1024);
        // Each kept window scans its hash prefix (1,024 windows, about 524,800 checks in total).
        assert!(SPLIT_WORK_BUDGET - budget >= 500_000);
    }

    // Review of #2937: a small explicit budget keeps the check independent of runner speed.
    #[test]
    fn long_hash_runs_with_near_full_overlap_stop_on_the_work_budget() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let text = format!("{}a{}", "#".repeat(255), "#".repeat(255));
        // The same text fits the default budget, so `None` below comes from the small budget.
        let mut full = SPLIT_WORK_BUDGET;
        assert!(split_within_budget(&text, 256, 255, &separators, &mut full).is_some());
        let mut budget = 2_000;
        assert!(split_within_budget(&text, 256, 255, &separators, &mut budget).is_none());
    }

    // Review of #2937: `x abcde#` at size 3 lost the final `#` to a window of its own.
    #[test]
    fn oversized_piece_is_split_without_its_leading_space() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let chunks = split_text_chunks("x abcde#", 3, 0, &separators).unwrap();
        assert_eq!(chunks, ["x", "abc", "de#"]);
    }

    // Review of #2937 (round 3): a symbol that belongs to a word must stay attached to it when the
    // word is cut; `x .NET/C#` lost `#` and `x C:\foo\` lost the trailing backslash.
    #[test]
    fn trailing_symbol_of_a_cut_word_moves_into_the_last_window() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let split = |text, size| split_text_chunks(text, size, 0, &separators).unwrap();

        assert_eq!(split("x .NET/C#", 6), ["x", ".NET/", "C#"]);
        assert_eq!(split("x C:\\foo\\", 6), ["x", "C:\\fo", "o\\"]);
        // Standalone markup is still dropped.
        assert_eq!(split("abc ###", 4), ["abc"]);
    }

    // Letters and symbols must survive in order in the actual chunks (zero overlap); the guards
    // inside the loop exclude only sources where a symbol-only window cannot be avoided.
    #[test]
    fn short_strings_keep_every_non_whitespace_character() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let alphabet = ['a', 'b', ' ', '#', '\\'];
        for length in 1..=6usize {
            for code in 0..alphabet.len().pow(length as u32) {
                let text: String = (0..length)
                    .map(|i| alphabet[code / alphabet.len().pow(i as u32) % alphabet.len()])
                    .collect();
                if !text.contains(['a', 'b']) {
                    continue;
                }
                // Symbols that trail a word (`C#`, `foo\\`): every token is letters then symbols.
                // Exact preservation is asserted only for these; a symbol with letters on both sides
                // (`aa#a#` at size 2 cuts as `aa`, `#a`, `#`) needs earlier windows re-cut, which the
                // last-two-windows rebalance does not do, so those sources get the letters-only check.
                let trailing_only = text.split_whitespace().all(|token| {
                    let word = token.trim_end_matches(['#', '\\']);
                    !word.is_empty() && !word.contains(['#', '\\'])
                });
                for size in 1..=5 {
                    let chunks = split_text_chunks(&text, size, 0, &separators).unwrap();
                    let kept: String = chunks.concat().split_whitespace().collect();
                    let source: String = text.split_whitespace().collect();
                    let letters =
                        |s: &str| s.chars().filter(|c| c.is_alphabetic()).collect::<String>();
                    assert_eq!(letters(&kept), letters(&source), "{text:?} size {size}");
                    // A symbol run of `size` or more cannot share a window with a letter (`a##` at
                    // size 2 has no split without a symbol-only window), so that window is filtered.
                    let run = text
                        .split(|c: char| c != '#' && c != '\\')
                        .map(str::len)
                        .max()
                        .unwrap_or(0);
                    if trailing_only && run < size {
                        assert_eq!(kept, source, "{text:?} size {size}: {chunks:?}");
                    }
                }
            }
        }
    }

    // Review of #2937 (round 4): `rust\t` and `abc\t#` were cut across the tab and a standalone
    // `#` after whitespace was retained; dev returns `["rust"]` and `["abc"]`.
    #[test]
    fn whitespace_is_never_crossed_when_attaching_trailing_symbols() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let split =
            |text, size, overlap| split_text_chunks(text, size, overlap, &separators).unwrap();

        assert_eq!(split("rust\t", 4, 0), ["rust"]);
        assert_eq!(split("abc\t#", 4, 0), ["abc"]);
        // A word longer than the size still takes its trailing symbol along.
        assert_eq!(split("abcd#", 4, 0), ["abc", "d#"]);
    }

    // Review of #2937 (round 4): with overlap, `x abc##` lost the final `#`; dev retains both.
    #[test]
    fn final_hash_survives_with_overlap() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let chunks = split_text_chunks("x abc##", 4, 1, &separators).unwrap();
        assert_eq!(chunks, ["x", "abc", "c##"]);
    }

    // The pre-PR splitter (fixed character windows, see `upstream/dev`): every non-whitespace
    // character it retained must still be in a chunk of the separator-aware splitter. Scope: every
    // whitespace-separated token is letters followed by symbols (`C#`, `foo\\`) and no symbol run
    // reaches `size`. Outside it the fixed windows keep a symbol only by packing it next to an
    // unrelated word, which the separator-aware split cannot reproduce: a standalone `#` or a
    // symbol led token (`# aa` at size 3, ` ##a` at size 2) is markup, and a symbol between letters
    // (`aa#a#` at size 2) needs earlier windows re-cut. Those inputs keep their letters only.
    #[test]
    fn no_character_retained_by_the_fixed_window_splitter_is_lost() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let alphabet = ['a', 'b', ' ', '\t', '#', '\\'];
        for length in 1..=6usize {
            for code in 0..alphabet.len().pow(length as u32) {
                let text: String = (0..length)
                    .map(|i| alphabet[code / alphabet.len().pow(i as u32) % alphabet.len()])
                    .collect();
                let trailing_only = text.split_whitespace().all(|token| {
                    let word = token.trim_end_matches(['#', '\\']);
                    !word.is_empty() && !word.contains(['#', '\\'])
                });
                if !trailing_only {
                    continue;
                }
                let run = text
                    .split(|c: char| c != '#' && c != '\\')
                    .map(str::len)
                    .max()
                    .unwrap_or(0);
                let chars: Vec<(usize, char)> = text.char_indices().collect();
                for size in (run + 1)..=5usize {
                    for overlap in 0..=1usize.min(size - 1) {
                        let mut retained = vec![false; text.len()];
                        let step = size - overlap;
                        let mut start = 0;
                        while start < chars.len() {
                            let end = (start + size).min(chars.len());
                            let window = &chars[start..end];
                            if window.iter().any(|&(_, c)| !is_filtered_symbol(c)) {
                                for &(at, _) in window {
                                    retained[at] = true;
                                }
                            }
                            if end >= chars.len() {
                                break;
                            }
                            start += step;
                        }
                        let chunks = split_text_chunks(&text, size, overlap, &separators).unwrap();
                        let mut ours = vec![false; text.len()];
                        for chunk in &chunks {
                            let at = chunk.as_ptr() as usize - text.as_ptr() as usize;
                            ours[at..at + chunk.len()].fill(true);
                        }
                        for &(at, c) in &chars {
                            assert!(
                                c.is_whitespace() || !retained[at] || ours[at],
                                "{text:?} size {size} overlap {overlap}: lost {c:?} at {at}: {chunks:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    // Review of #2937 (round 5): when the only symbol at the start of the next window is already
    // covered by the overlap, the complete token stays in its chunk. Dev and the previous head
    // return `["abc#"]` for the first two inputs; the round-4 head returned `["abc", "c#"]` and
    // `["abc", "c#\t#"]`. `C:\foo\<tab>#` is the same shape with a path.
    #[test]
    fn symbol_covered_by_overlap_does_not_recut_the_previous_chunk() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let split =
            |text, size, overlap| split_text_chunks(text, size, overlap, &separators).unwrap();

        assert_eq!(split("abc#\t", 4, 1), ["abc#"]);
        assert_eq!(split("abc#\t#", 4, 1), ["abc#"]);
        assert_eq!(split("C:\\foo\\\t#", 7, 1), ["C:\\foo\\"]);
    }

    // Fixed-window splitter of `upstream/dev`: windows of `size` characters advanced by
    // `size - overlap`, trimmed, dropped when made only of whitespace, `#`, `\` and U+FEFF.
    // Scope of the comparison: inputs of up to 6 characters over `a b space tab # \`, sizes 1..=5,
    // overlap 0 and 1, except inputs with a symbol-led word (excluded below). Only inputs where dev returns exactly one chunk that is the complete only word-bearing
    // token are compared (dev drops trailing symbols it cut off, e.g. `aa#` at size 2, which this PR
    // keeps on purpose; with several dev chunks the word-aware split cuts at other boundaries).
    #[test]
    fn single_chunk_of_the_fixed_window_splitter_is_unchanged() {
        let separators = DEFAULT_SEPARATORS.map(String::from);
        let alphabet = ['a', 'b', ' ', '\t', '#', '\\'];
        let mut compared = 0;
        for length in 1..=6usize {
            for code in 0..alphabet.len().pow(length as u32) {
                let text: String = (0..length)
                    .map(|i| alphabet[code / alphabet.len().pow(i as u32) % alphabet.len()])
                    .collect();
                // Excluded class: a token that starts with a symbol and carries a letter (` #a`).
                // Dev cuts it into `#` and `a` and keeps only `a`; the word-aware split keeps `#a`.
                let symbol_led = text
                    .split_whitespace()
                    .any(|token| token.starts_with(['#', '\\']) && token.contains(['a', 'b']));
                // Excluded class: a standalone symbol before the word (` #\taa` at size 3: the
                // piece `#\taa` is cut by characters and splits `aa`, dev returns `aa`). Not caused
                // by the overlap handling; known limit of the separator-aware split.
                let leading_symbol = text.trim_start().starts_with(['#', '\\']);
                if symbol_led || leading_symbol {
                    continue;
                }
                let chars: Vec<(usize, char)> = text.char_indices().collect();
                for size in 1..=5usize {
                    for overlap in 0..=1usize.min(size - 1) {
                        let step = size - overlap;
                        let mut dev = Vec::new();
                        let mut start = 0;
                        while start < chars.len() {
                            let end = (start + size).min(chars.len());
                            let from = chars[start].0;
                            let to = chars.get(end).map_or(text.len(), |&(at, _)| at);
                            let window = text[from..to].trim();
                            if window.chars().any(|c| !is_filtered_symbol(c)) {
                                dev.push(window);
                            }
                            if end >= chars.len() {
                                break;
                            }
                            start += step;
                        }
                        // Whole-token result: dev kept the one word-bearing token intact and dropped
                        // only whitespace and standalone symbol tokens (`abc#\t#`).
                        let words: Vec<&str> = text
                            .split_whitespace()
                            .filter(|token| token.contains(['a', 'b']))
                            .collect();
                        if dev.len() != 1 || words != dev {
                            continue;
                        }
                        compared += 1;
                        let ours = split_text_chunks(&text, size, overlap, &separators).unwrap();
                        if !text.contains('\t') {
                            assert_eq!(ours, dev, "{text:?} size {size} overlap {overlap}");
                        } else {
                            // Excluded from exact equality: inputs with a tab (not a separator, so
                            // ` a\t#` is one piece that fits and keeps its `#`, where dev's windows
                            // cut it off). The token must still be retained whole in one chunk.
                            assert!(
                                ours.iter().any(|chunk| chunk.contains(dev[0])),
                                "{text:?} size {size} overlap {overlap}: {ours:?}"
                            );
                        }
                    }
                }
            }
        }
        assert!(compared > 1000, "only {compared} cases compared");
    }

    #[test]
    fn files_are_split_at_the_saved_separators() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let config = json!({"embedding":{"providerId":"p","modelId":"m"},"dimensions":2,
            "chunkSize":21,"chunkOverlap":0});
        let mut saved = config.clone();
        saved["id"] = json!("saved");
        saved["chunkSize"] = json!(4);
        saved["separators"] = json!(["|"]);
        let mut unset = config.clone();
        unset["id"] = json!("unset");
        let mut dense = config;
        dense["id"] = json!("dense");
        dense["chunkSize"] = json!(1000);
        dense["chunkOverlap"] = json!(999);
        core.knowledge
            .save_configs(&json!({"configs":[saved, unset, dense]}))
            .unwrap();
        let path = dir.path().join("test.txt");
        let chunks = |id: &str, text: &str| {
            std::fs::write(&path, text).unwrap();
            let config = core.knowledge.resolve_kb_config(id).unwrap();
            prepare_file(&path, "file", &config).map(|(_, chunks)| chunks)
        };

        assert_eq!(
            chunks("saved", "a b|c d|e f").unwrap(),
            ["a b", "|c d", "|e f"]
        );
        assert_eq!(
            chunks("unset", "alpha beta\r\n\r\ngamma delta\r\nepsilon").unwrap(),
            ["alpha beta", "gamma delta\nepsilon"]
        );
        assert!(
            chunks("dense", &"a".repeat(40_000))
                .unwrap_err()
                .contains("Too many chunks")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn resume_claims_live_rows_and_releases_ownership_before_notifications() {
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let (notify, events) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let block = Arc::new(Mutex::new(Some("paused")));
        let gate = block.clone();
        let core = crate::tests::make_test_core_with_sink(
            dir.path(),
            Arc::new(move |name, payload| {
                if name != "knowledge.file.updated" {
                    return;
                }
                let mut expected = gate.lock().unwrap();
                if expected.is_some() && payload["status"].as_str() == *expected {
                    *expected = None;
                    drop(expected);
                    notify.send(payload).unwrap();
                    wait.lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                }
            }),
        );
        let kb = json!({"knowledgeBaseId":"race"});
        let add = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, name).unwrap();
            let core = core.clone();
            tokio::spawn(async move { core.knowledge.index_file("race", &path).await })
        };
        let resume = || {
            let core = core.clone();
            let kb = kb.clone();
            tokio::spawn(async move {
                core.handle_route("knowledge.resumeAllPausedTasks", &kb, 1)
                    .await
                    .unwrap()
            })
        };
        let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();

        core.handle_route("knowledge.pauseAllRunningTasks", &kb, 1)
            .await
            .unwrap();
        let first = add("first.txt");
        let paused = next();
        assert_eq!(resume().await.unwrap()["resumed"], true);
        release.send(()).unwrap();
        first.await.unwrap().unwrap();
        let files = core
            .handle_route("knowledge.listFiles", &kb, 1)
            .await
            .unwrap();
        assert_eq!(files["files"][0]["id"], paused["id"]);
        assert_eq!(files["files"][0]["status"], "completed");

        core.handle_route("knowledge.pauseAllRunningTasks", &kb, 1)
            .await
            .unwrap();
        let a = add("a.txt").await.unwrap().unwrap();
        let b = add("b.txt").await.unwrap().unwrap();
        *block.lock().unwrap() = Some("processing");
        let worker = resume();
        let busy = next();
        let deleted = if busy["id"] == a["data"]["id"] {
            &b
        } else {
            &a
        };
        let target = json!({"knowledgeBaseId":"race","fileId":deleted["data"]["id"]});
        assert_eq!(
            core.handle_route("knowledge.deleteFile", &target, 1)
                .await
                .unwrap()["deleted"],
            true
        );
        let duplicate = json!({"knowledgeBaseId":"race","fileId":busy["id"]});
        assert!(
            core.handle_route("knowledge.reAddFile", &duplicate, 1)
                .await
                .unwrap()["result"]["error"]
                .is_string()
        );
        assert_eq!(resume().await.unwrap()["resumed"], true);
        release.send(()).unwrap();
        worker.await.unwrap();
        let files = core
            .handle_route("knowledge.listFiles", &kb, 1)
            .await
            .unwrap();
        let files = files["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(
            files
                .iter()
                .all(|f| f["status"] == "completed" && f["id"] != target["fileId"])
        );
        let hits = core.knowledge.query("race", "txt", 10).await.unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| hit["fileId"] != target["fileId"]));
        assert!(
            core.handle_route("knowledge.reAddFile", &target, 1)
                .await
                .unwrap()["result"]["error"]
                .is_string()
        );
    }

    #[tokio::test]
    async fn knowledge_provider_failures_cancellation_and_configuration_changes() {
        use axum::{Json, Router, routing::post};
        use tokio::sync::Notify;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let started = Arc::new(Notify::new());
        let signal = started.clone();
        let app = Router::new().route("/v1/embeddings", post(move |Json(req): Json<Value>| {
            let signal = signal.clone();
            async move {
                let text = req["input"][0].as_str().unwrap();
                let body = match text {
                    "WAIT" => {
                        signal.notify_one();
                        std::future::pending().await
                    }
                    "FAIL" => return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE),
                    "SIZE" => json!({"data":[{"embedding":[1]}]}),
                    "BAD!" => json!({"data":[{"embedding":[1,null,0]}]}),
                    "MISS" => json!({"data":[]}),
                    "DUPE" => json!({"data":[{"index":0,"embedding":[1,0]},{"index":0,"embedding":[0,1]}]}),
                    "AAAA" => json!({"data":[{"index":1,"embedding":[0,1]},{"index":0,"embedding":[1,0]}]}),
                    _ => json!({"data":[{"index":0,"embedding":[1,0]}]}),
                };
                Ok(Json(body))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        core.providers
            .upsert_provider(
                &json!({
                    "id":"openai","name":"OpenAI","apiType":"openai","apiKey":"test-key",
                    "baseUrl":format!("http://{address}/v1"),"enable":true,"custom":false,
                }),
                None,
            )
            .unwrap();
        let embedding = json!({"providerId":"openai","modelId":"test-embedding"});
        let probe = core
            .handle_route("providers.getEmbeddingDimensions", &embedding, 1)
            .await
            .unwrap();
        assert_eq!(probe["result"]["data"]["dimensions"], 2);
        let configs = json!([{"id":"remote","description":"Remote","enabled":true,"embedding":embedding,
            "dimensions":2,"normalized":true,"chunkSize":4,"chunkOverlap":0,"fragmentsNumber":2}]);
        core.handle_route(
            "config.setKnowledgeConfigs",
            &json!({"configs": configs}),
            1,
        )
        .await
        .unwrap();
        let path = dir.path().join("test.txt");
        std::fs::write(&path, "AAAABBBB").unwrap();
        let file = core.knowledge.index_file("remote", &path).await.unwrap();
        assert_eq!(file["data"]["status"], "completed", "{file}");
        let query = json!({"query":"match"});
        assert_eq!(
            core.knowledge.query_tool(&query).await.unwrap()[0]["content"],
            "AAAA"
        );
        let mut disabled = configs.clone();
        disabled[0]["enabled"] = json!(false);
        core.handle_route(
            "config.setKnowledgeConfigs",
            &json!({"configs":disabled}),
            1,
        )
        .await
        .unwrap();
        assert!(core.knowledge.query_tool(&query).await.is_err());
        core.handle_route("config.setKnowledgeConfigs", &json!({"configs":configs}), 1)
            .await
            .unwrap();
        let retry = json!({"knowledgeBaseId":"remote","fileId":file["data"]["id"]});
        let kb = json!({"knowledgeBaseId":"remote"});
        for content in ["FAIL", "SIZE", "BAD!", "MISS", "DUPEDUPE"] {
            std::fs::write(&path, content).unwrap();
            let result = core
                .handle_route("knowledge.reAddFile", &retry, 1)
                .await
                .unwrap();
            assert!(result["result"]["error"].is_string(), "{result}");
            let hits = core.knowledge.query("remote", "match", 2).await.unwrap();
            assert_eq!(hits.len(), 2);
            assert_eq!(hits[0]["content"], "AAAA");
        }
        assert!(
            core.knowledge
                .query("remote", "FAIL", 2)
                .await
                .unwrap_err()
                .contains("503")
        );
        let start_slow = || {
            std::fs::write(&path, "WAIT").unwrap();
            let core = core.clone();
            let path = path.clone();
            tokio::spawn(async move { core.knowledge.index_file("remote", &path).await })
        };
        let wait = || tokio::time::timeout(std::time::Duration::from_secs(5), started.notified());
        // A slow replacement leaves the original visible, but cannot republish after deletion.
        std::fs::write(&path, "KEEP").unwrap();
        let keep = core.knowledge.index_file("remote", &path).await.unwrap();
        let target = json!({"knowledgeBaseId":"remote","fileId":keep["data"]["id"]});
        std::fs::write(&path, "WAIT").unwrap();
        let replacing = {
            let core = core.clone();
            let target = target.clone();
            tokio::spawn(async move {
                core.handle_route("knowledge.reAddFile", &target, 1)
                    .await
                    .unwrap()
            })
        };
        wait().await.unwrap();
        assert!(
            core.knowledge
                .query("remote", "match", 10)
                .await
                .unwrap()
                .iter()
                .any(|hit| hit["content"] == "KEEP")
        );
        core.handle_route("knowledge.deleteFile", &target, 1)
            .await
            .unwrap();
        assert!(replacing.await.unwrap()["result"]["error"].is_string());
        assert_eq!(
            core.knowledge
                .query("remote", "match", 10)
                .await
                .unwrap()
                .len(),
            2
        );
        let first = start_slow();
        wait().await.unwrap();
        core.handle_route("knowledge.pauseAllRunningTasks", &kb, 1)
            .await
            .unwrap();
        std::fs::write(&path, "GOOD").unwrap();
        core.handle_route("knowledge.resumeAllPausedTasks", &kb, 1)
            .await
            .unwrap();
        first.await.unwrap().unwrap();
        let second = start_slow();
        wait().await.unwrap();
        second.abort();
        assert!(second.await.unwrap_err().is_cancelled());
        let listed = core
            .handle_route("knowledge.listFiles", &kb, 1)
            .await
            .unwrap();
        assert_eq!(
            listed["files"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["status"] == "paused")
                .count(),
            1
        );
        std::fs::write(&path, "FAIL").unwrap();
        core.handle_route("knowledge.resumeAllPausedTasks", &kb, 1)
            .await
            .unwrap();
        let listed = core
            .handle_route("knowledge.listFiles", &kb, 1)
            .await
            .unwrap();
        assert!(listed["files"].as_array().unwrap().iter().any(|f| {
            f["status"] == "error"
                && f["metadata"]["errorReason"]
                    .as_str()
                    .unwrap()
                    .contains("503")
        }));
        let third = start_slow();
        wait().await.unwrap();
        assert!(
            core.handle_route(
                "config.setKnowledgeConfigs",
                &json!({"configs":[],"expectedConfigs":[],"removeId":"remote"}),
                1
            )
            .await
            .is_err()
        );
        assert_eq!(
            core.knowledge
                .query("remote", "match", 10)
                .await
                .unwrap()
                .len(),
            3
        );
        core.handle_route(
            "config.setKnowledgeConfigs",
            &json!({"configs":[],"expectedConfigs":configs,"removeId":"remote"}),
            1,
        )
        .await
        .unwrap();
        assert!(third.await.unwrap().is_err());
        assert!(path.is_file());
        assert!(core.knowledge.query("remote", "match", 10).await.is_err());
        core.handle_route("config.setKnowledgeConfigs", &json!({"configs":configs}), 1)
            .await
            .unwrap();
        assert_eq!(
            core.handle_route("knowledge.listFiles", &kb, 1)
                .await
                .unwrap()["files"],
            json!([])
        );
        assert!(
            core.knowledge
                .query("remote", "match", 10)
                .await
                .unwrap()
                .is_empty()
        );
        server.abort();
    }

    #[tokio::test]
    async fn interrupted_imports_reopen_paused_and_resume_without_affecting_other_bases() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "restart").unwrap();
        let kb = json!({"knowledgeBaseId":"restart"});
        let db_path = core.knowledge.kb_db_path("restart").unwrap();
        let db = SqliteKnowledgeDb::open_or_init(&db_path, None).unwrap();
        for status in ["processing", "pending"] {
            db.upsert_file(&KnowledgeFileRecord {
                id: status.into(),
                name: "notes.txt".into(),
                path: path.display().to_string(),
                mime_type: "text/plain".into(),
                status: status.into(),
                uploaded_at: 1,
                metadata: json!({}),
            })
            .unwrap();
        }
        drop(db);
        let rows = core
            .handle_route("knowledge.listFiles", &kb, 1)
            .await
            .unwrap();
        assert_eq!(rows["files"].as_array().unwrap().len(), 2);
        assert!(
            rows["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["status"] == "paused")
        );
        core.handle_route(
            "knowledge.pauseAllRunningTasks",
            &json!({"knowledgeBaseId":"other"}),
            1,
        )
        .await
        .unwrap();
        core.handle_route("knowledge.resumeAllPausedTasks", &kb, 1)
            .await
            .unwrap();
        assert_eq!(
            core.knowledge
                .query("restart", "restart", 4)
                .await
                .unwrap()
                .len(),
            2
        );
        let paused = core.knowledge.index_file("other", &path).await.unwrap();
        assert_eq!(paused["data"]["status"], "paused");
        assert!(
            core.knowledge
                .query("other", "restart", 4)
                .await
                .unwrap()
                .is_empty()
        );
    }

    fn two_page_pdf(text: &str) -> String {
        let stream = format!("BT /F1 12 Tf 50 100 Td ({text}) Tj ET\n");
        let mut pdf = String::from("%PDF-1.4\n");
        let mut xref = String::from("xref\n0 7\n0000000000 65535 f \n");
        for (i, obj) in [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 300 300] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << >> >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            &format!("<< /Length {} >>\nstream\n{stream}endstream",stream.len()),
        ].iter().enumerate() {
            xref.push_str(&format!("{:010} 00000 n \n", pdf.len()));
            pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n",i+1));
        }
        format!(
            "{pdf}{xref}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            pdf.len()
        )
    }

    #[tokio::test]
    async fn moved_sources_preserve_search_results_and_resume_with_a_recoverable_error() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = crate::tests::make_test_core(dir.path());
        let kb = json!({"knowledgeBaseId":"moved"});
        let search = json!({"knowledgeBaseId":"moved","query":"Original"});
        for paused in [false, true] {
            let path = dir
                .path()
                .join(if paused { "paused.txt" } else { "indexed.txt" });
            std::fs::write(&path, "Original").unwrap();
            if paused {
                core.handle_route("knowledge.pauseAllRunningTasks", &kb, 1)
                    .await
                    .unwrap();
            }
            let add = core
                .handle_route(
                    "knowledge.addFile",
                    &json!({"knowledgeBaseId":"moved","filePath":path}),
                    1,
                )
                .await
                .unwrap();
            let original = &add["result"]["data"];
            assert_eq!(
                original["status"],
                if paused { "paused" } else { "completed" }
            );
            let retry = json!({"knowledgeBaseId":"moved","fileId":original["id"]});
            let moved = path.with_extension("moved");
            std::fs::rename(&path, &moved).unwrap();
            if paused {
                core.handle_route("knowledge.resumeAllPausedTasks", &kb, 1)
                    .await
                    .unwrap();
                let listed = core
                    .handle_route("knowledge.listFiles", &kb, 1)
                    .await
                    .unwrap();
                let failed = listed["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["id"] == original["id"])
                    .unwrap();
                assert_eq!(failed["status"], "error");
                assert!(
                    failed["metadata"]["errorReason"]
                        .as_str()
                        .unwrap()
                        .contains("restore")
                );
                assert!(
                    events
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(name, v)| name == "knowledge.file.updated"
                            && v["id"] == original["id"]
                            && v["status"] == "error")
                );
            } else {
                for missing in [true, false] {
                    if !missing {
                        std::fs::write(&path, "  ").unwrap();
                    }
                    let failed = core
                        .handle_route("knowledge.reAddFile", &retry, 1)
                        .await
                        .unwrap();
                    assert!(failed["result"]["error"].is_string());
                    let listed = core
                        .handle_route("knowledge.listFiles", &kb, 1)
                        .await
                        .unwrap();
                    assert_eq!(listed["files"], json!([original]));
                    let hits = core
                        .handle_route("knowledge.similarityQuery", &search, 1)
                        .await
                        .unwrap();
                    assert_eq!(hits["results"][0]["content"], "Original");
                }
            }
            std::fs::write(&path, "Restored").unwrap();
            let replaced = core
                .handle_route("knowledge.reAddFile", &retry, 1)
                .await
                .unwrap();
            assert_eq!(replaced["result"]["data"]["id"], original["id"]);
            assert_eq!(replaced["result"]["data"]["status"], "completed");
            let hits = core
                .handle_route("knowledge.similarityQuery", &search, 1)
                .await
                .unwrap();
            let results = hits["results"].as_array().unwrap();
            assert_eq!(results.len(), if paused { 2 } else { 1 });
            assert!(results.iter().all(|hit| hit["content"] == "Restored"));
            assert!(
                core.knowledge
                    .get_or_open_store(kb["knowledgeBaseId"].as_str().unwrap())
                    .unwrap()
                    .lock()
                    .unwrap()
                    .active
                    .is_empty()
            );
        }
    }

    #[tokio::test]
    async fn empty_imports_report_errors_before_queueing_and_can_be_reindexed() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = crate::tests::make_test_core(dir.path());
        let kb = json!({"knowledgeBaseId":"kb"});
        let pdf = dir.path().join("blank.pdf");
        let mut pdf_id = Value::Null;
        for (name, content) in [
            ("blank.pdf", two_page_pdf("")),
            ("space.txt", "  \n\t ".into()),
            ("markup.md", "#\n\\".into()),
            ("empty.txt", String::new()),
            ("paused.pdf", two_page_pdf("  ")),
        ] {
            if name == "paused.pdf" {
                core.handle_route("knowledge.pauseAllRunningTasks", &kb, 1)
                    .await
                    .unwrap();
            }
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            let input = json!({"knowledgeBaseId":"kb","filePath":path});
            let add = core
                .handle_route("knowledge.addFile", &input, 1)
                .await
                .unwrap();
            let file = &add["result"]["data"];
            assert_eq!(file["status"], "error", "{add}");
            assert_eq!(file["metadata"]["totalChunks"], 0);
            assert!(
                file["metadata"]["errorReason"]
                    .as_str()
                    .unwrap()
                    .contains("OCR")
            );
            if path == pdf {
                pdf_id = file["id"].clone();
            }
            let listed = core
                .handle_route("knowledge.listFiles", &kb, 1)
                .await
                .unwrap();
            assert!(listed["files"].as_array().unwrap().contains(file));
            let log = events.lock().unwrap();
            let updates: Vec<_> = log
                .iter()
                .filter(|(event, v)| event == "knowledge.file.updated" && v["id"] == file["id"])
                .collect();
            assert_eq!(updates.len(), 1);
            assert_eq!(updates[0].1["status"], "error");
            assert_eq!(updates[0].1["metadata"], file["metadata"]);
            assert!(
                !log.iter()
                    .any(|(event, _)| event == "knowledge.file.progress")
            );
            assert!(
                core.knowledge
                    .get_or_open_store(kb["knowledgeBaseId"].as_str().unwrap())
                    .unwrap()
                    .lock()
                    .unwrap()
                    .active
                    .is_empty()
            );
        }
        core.handle_route("knowledge.resumeAllPausedTasks", &kb, 1)
            .await
            .unwrap();
        std::fs::write(&pdf, two_page_pdf("Searchable DeepChat")).unwrap();
        let retry = core
            .handle_route(
                "knowledge.reAddFile",
                &json!({"knowledgeBaseId":"kb","fileId":pdf_id}),
                1,
            )
            .await
            .unwrap();
        let file = &retry["result"]["data"];
        assert_eq!(file["status"], "completed");
        assert_eq!(file["id"], pdf_id);
        assert_eq!(file["metadata"]["totalChunks"], 1);
        assert!(file["metadata"]["errorReason"].is_null());
        let listed = core
            .handle_route("knowledge.listFiles", &kb, 1)
            .await
            .unwrap();
        assert!(listed["files"].as_array().unwrap().contains(file));
        let result = core
            .handle_route(
                "knowledge.similarityQuery",
                &json!({"knowledgeBaseId":"kb","query":"Searchable DeepChat"}),
                1,
            )
            .await
            .unwrap();
        assert_eq!(result["results"][0]["content"], "Searchable DeepChat");
    }
}
