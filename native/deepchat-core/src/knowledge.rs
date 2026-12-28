use crate::files::{
    detect_mime_type, extract_document, language_separators, list_supported_doc_extensions,
};
use crate::llm::NativeLlmEngine;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, main_db_path, now_ms, with_main_db};
use deepchat_storage::StorageRuntime;
use deepchat_storage::vector_store::{
    KnowledgeChunkRecord, KnowledgeFileRecord, SqliteKnowledgeDb,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const DEFAULT_CHUNK_SIZE: usize = 800;
const DEFAULT_CHUNK_OVERLAP: usize = 120;
const DEFAULT_EMBED_DIMS: usize = 128;
const DEFAULT_FRAGMENTS_NUMBER: usize = 8;
const EMBED_BATCH_SIZE: usize = 16;

#[derive(Debug, Clone)]
struct ResolvedKbConfig {
    embedding_provider_id: Option<String>,
    embedding_model_id: Option<String>,
    dimensions: usize,
    chunk_size: usize,
    chunk_overlap: usize,
    fragments_number: usize,
}

impl Default for ResolvedKbConfig {
    fn default() -> Self {
        Self {
            embedding_provider_id: None,
            embedding_model_id: None,
            dimensions: DEFAULT_EMBED_DIMS,
            chunk_size: DEFAULT_CHUNK_SIZE,
            chunk_overlap: DEFAULT_CHUNK_OVERLAP,
            fragments_number: DEFAULT_FRAGMENTS_NUMBER,
        }
    }
}

struct ActiveImport<'a> {
    tasks: &'a Mutex<HashSet<(String, String)>>,
    key: (String, String),
}

impl Drop for ActiveImport<'_> {
    fn drop(&mut self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.remove(&self.key);
        }
    }
}

pub struct KnowledgeService {
    storage: Arc<StorageRuntime>,
    llm: Arc<NativeLlmEngine>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    stores: Mutex<HashMap<String, Arc<SqliteKnowledgeDb>>>,
    paused_kbs: Mutex<HashSet<String>>,
    active_tasks: Mutex<HashSet<(String, String)>>,
}

impl KnowledgeService {
    pub fn new(storage: Arc<StorageRuntime>, llm: Arc<NativeLlmEngine>) -> Self {
        Self {
            storage,
            llm,
            ctx: OnceLock::new(),
            stores: Mutex::new(HashMap::new()),
            paused_kbs: Mutex::new(HashSet::new()),
            active_tasks: Mutex::new(HashSet::new()),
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

    fn is_paused(&self, kb_id: &str) -> bool {
        self.paused_kbs
            .lock()
            .map(|g| g.contains(kb_id))
            .unwrap_or(false)
    }

    fn resolve_kb_config(&self, kb_id: &str) -> ResolvedKbConfig {
        let db_path = main_db_path(&self.storage.user_data_dir);
        let Ok(handle) = self.storage.registry.open(&db_path, None) else {
            return ResolvedKbConfig::default();
        };
        let configs = with_main_db(&self.storage, &handle, |conn| {
            Ok(get_app_setting(conn, "knowledgeConfigs"))
        })
        .ok()
        .flatten();
        let Some(arr) = configs.as_ref().and_then(Value::as_array) else {
            return ResolvedKbConfig::default();
        };
        let Some(entry) = arr
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(kb_id))
        else {
            return ResolvedKbConfig::default();
        };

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
            .unwrap_or(DEFAULT_EMBED_DIMS);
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
        let fragments_number = entry
            .get("fragmentsNumber")
            .and_then(Value::as_u64)
            .filter(|&f| f > 0)
            .map(|f| (f as usize).clamp(1, 50))
            .unwrap_or(DEFAULT_FRAGMENTS_NUMBER);

        ResolvedKbConfig {
            embedding_provider_id,
            embedding_model_id,
            dimensions,
            chunk_size,
            chunk_overlap,
            fragments_number,
        }
    }

    fn kb_db_path(&self, kb_id: &str) -> PathBuf {
        let safe_id: String = kb_id
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let kb_dir = self
            .storage
            .user_data_dir
            .join("app_db")
            .join("KnowledgeBase");
        let target = kb_dir.join(format!("{safe_id}.db"));
        if !target.exists() {
            // Migrate legacy native `<userData>/knowledge/<id>.db` or Electron `.sqlite` file if present
            let legacy_candidates = [
                self.storage
                    .user_data_dir
                    .join("knowledge")
                    .join(format!("{safe_id}.db")),
                kb_dir.join(format!("{safe_id}.sqlite")),
                kb_dir.join(&safe_id).join("knowledge.db"),
            ];
            for legacy in legacy_candidates {
                if legacy.is_file() {
                    let _ = std::fs::create_dir_all(&kb_dir);
                    if std::fs::copy(&legacy, &target).is_ok() {
                        break;
                    }
                }
            }
        }
        target
    }

    fn get_or_open_store(&self, kb_id: &str) -> Result<Arc<SqliteKnowledgeDb>, String> {
        let mut guard = self
            .stores
            .lock()
            .map_err(|_| "kb stores lock poisoned".to_string())?;
        if let Some(existing) = guard.get(kb_id) {
            return Ok(Arc::clone(existing));
        }
        let db_path = self.kb_db_path(kb_id);
        let cfg = self.resolve_kb_config(kb_id);
        let store = Arc::new(SqliteKnowledgeDb::open_or_init(&db_path, Some(cfg.dimensions))?);
        guard.insert(kb_id.to_string(), Arc::clone(&store));
        Ok(store)
    }

    fn emit_file_updated(&self, rec: &KnowledgeFileRecord) {
        let mut payload = format_file_message(rec);
        payload["version"] = json!(now_ms());
        self.emit("knowledge.file.updated", payload);
    }

    fn emit_file_progress(&self, file_id: &str, completed: usize, error: usize, total: usize) {
        self.emit(
            "knowledge.file.progress",
            json!({
                "fileId": file_id,
                "completed": completed,
                "error": error,
                "total": total,
                "version": now_ms(),
            }),
        );
    }

    pub async fn index_file(&self, kb_id: &str, file_path: &Path) -> Result<Value, String> {
        let file_id = format!("kf-{}", uuid::Uuid::new_v4());
        self.index_file_with_id(kb_id, file_path, &file_id).await
    }

    async fn index_file_with_id(
        &self,
        kb_id: &str,
        file_path: &Path,
        file_id: &str,
    ) -> Result<Value, String> {
        let store = self.get_or_open_store(kb_id)?;
        let cfg = self.resolve_kb_config(kb_id);
        let previous = store.get_file(file_id)?;
        let replacing = previous.as_ref().is_some_and(|f| f.status == "completed");
        let doc = extract_document(file_path)?;
        let meta = std::fs::metadata(file_path).map_err(|e| e.to_string())?;
        let name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("document")
            .to_string();
        let file_path_str = file_path.display().to_string();
        let chunks = split_text_chunks(&doc.text, cfg.chunk_size, cfg.chunk_overlap);
        let total_chunks = chunks.len();
        let uploaded_at = now_ms();

        let mut file_record = KnowledgeFileRecord {
            id: file_id.to_string(),
            name: name.clone(),
            path: file_path_str.clone(),
            mime_type: doc.mime_type.clone(),
            status: "processing".into(),
            uploaded_at,
            metadata: json!({
                "size": meta.len(),
                "totalChunks": total_chunks,
            }),
        };
        // Empty documents have no embedding task that could transition them out of the queue.
        if chunks.is_empty() {
            if replacing {
                return Err(
                    "No indexable text found. The previous index is still available.".into(),
                );
            }
            file_record.status = "error".into();
            file_record.metadata["errorReason"] = json!(
                "No indexable text found. Check the file format or run OCR on scans, then retry."
            );
            store.upsert_file(&file_record)?;
            self.emit_file_updated(&file_record);
            return Ok(json!({ "data": format_file_message(&file_record) }));
        }
        let key = (kb_id.to_owned(), file_id.to_owned());
        if !self
            .active_tasks
            .lock()
            .map_err(|_| "Knowledge tasks lock poisoned")?
            .insert(key.clone())
        {
            return Err("This file is already being indexed".into());
        }
        let _task = ActiveImport {
            tasks: &self.active_tasks,
            key,
        };
        if !replacing {
            store.upsert_file(&file_record)?;
            self.emit_file_updated(&file_record);
        }
        self.emit_file_progress(file_id, 0, 0, total_chunks);

        // Keep the published index readable while the replacement is being prepared.
        // No database locks or transactions span the provider request.
        let mut vectors = Vec::new();
        for batch in chunks.chunks(EMBED_BATCH_SIZE) {
            if self.is_paused(kb_id) {
                break;
            }
            let embeddings = self
                .llm
                .embed_texts(
                    cfg.embedding_provider_id.as_deref(),
                    cfg.embedding_model_id.as_deref(),
                    batch,
                    cfg.dimensions,
                )
                .await;
            vectors.extend(embeddings);
            self.emit_file_progress(file_id, vectors.len(), 0, total_chunks);
        }

        let paused = self.is_paused(kb_id);
        if paused && replacing {
            return Err("Indexing is paused. Resume the knowledge base and retry. The previous index is still available.".into());
        }
        if paused {
            vectors.clear();
        }
        file_record.status = if paused { "paused" } else { "completed" }.into();
        let records: Vec<_> = chunks
            .into_iter()
            .enumerate()
            .map(|(idx, text)| KnowledgeChunkRecord {
                id: format!("{file_id}-c{idx}"),
                file_id: file_id.to_owned(),
                metadata: json!({
                    "from": name, "filePath": file_path_str, "content":text,
                    "fileName":name, "chunkIndex":idx, "source":file_path_str,
                }),
                content: text,
                status: file_record.status.clone(),
                error: None,
            })
            .collect();
        if let Err(reason) = store.replace_file_index(&file_record, &records, &vectors) {
            if !replacing && store.get_file(file_id)?.is_some() {
                file_record.status = "error".into();
                file_record.metadata["errorReason"] = json!(reason);
                store.upsert_file(&file_record)?;
                self.emit_file_updated(&file_record);
            }
            return Err(reason);
        }
        self.emit_file_updated(&file_record);
        Ok(json!({"data": format_file_message(&file_record)}))
    }

    pub async fn query(&self, kb_id: &str, query: &str, top_k: usize) -> Result<Vec<Value>, String> {
        let store = self.get_or_open_store(kb_id)?;
        let cfg = self.resolve_kb_config(kb_id);
        let stored_dims = store
            .get_dimensions()
            .ok()
            .flatten()
            .filter(|&d| d > 0)
            .unwrap_or(cfg.dimensions);
        let q_vecs = self
            .llm
            .embed_texts(
                cfg.embedding_provider_id.as_deref(),
                cfg.embedding_model_id.as_deref(),
                &[query.to_string()],
                stored_dims,
            )
            .await;
        let q_vec = q_vecs.into_iter().next().unwrap_or_default();
        store.similarity_query(&q_vec, top_k.max(1), None)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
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
                let is_supported = supported_exts.iter().any(|e| *e == ext)
                    || mime.starts_with("text/")
                    || mime == "application/json"
                    || mime == "application/xml"
                    || mime == "application/yaml"
                    || mime == "application/toml";
                if is_supported {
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
                    let files = store.list_files()?;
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
                    store.delete_file(fid)?;
                    Ok(json!({ "deleted": true }))
                })())
            }
            "knowledge.reAddFile" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let fid = input.get("fileId").and_then(Value::as_str).unwrap_or("");
                let maybe_path = self
                    .get_or_open_store(kb_id)
                    .ok()
                    .and_then(|s| s.get_file(fid).ok().flatten().map(|f| f.path));
                Some(match maybe_path {
                    Some(p) => {
                        match self.index_file_with_id(kb_id, Path::new(&p), fid).await {
                            Ok(r) => Ok(json!({ "result": r })),
                            Err(e) => Ok(json!({ "result": { "error": e } })),
                        }
                    }
                    None => Ok(json!({ "result": { "error": "File not found in knowledge base" } })),
                })
            }
            "knowledge.similarityQuery" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let query = input.get("query").and_then(Value::as_str).unwrap_or("");
                let cfg = self.resolve_kb_config(kb_id);
                Some(
                    self.query(kb_id, query, cfg.fragments_number)
                        .await
                        .map(|r| json!({ "results": r })),
                )
            }
            "knowledge.pauseAllRunningTasks" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                if let Ok(mut g) = self.paused_kbs.lock() {
                    g.insert(kb_id.to_string());
                }
                if let Ok(store) = self.get_or_open_store(kb_id) {
                    let _ = store.pause_all_running();
                    if let Ok(files) = store.list_files() {
                        for f in files.iter().filter(|f| f.status == "paused") {
                            self.emit_file_updated(f);
                        }
                    }
                }
                Some(Ok(json!({ "paused": true })))
            }
            "knowledge.resumeAllPausedTasks" => {
                let kb_id = input
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                if let Ok(mut g) = self.paused_kbs.lock() {
                    g.remove(kb_id);
                }
                let store = match self.get_or_open_store(kb_id) {
                    Ok(s) => s,
                    Err(e) => return Some(Err(e)),
                };
                let files = match store.list_files() {
                    Ok(files) => files,
                    Err(e) => return Some(Err(e)),
                };
                for mut file in files
                    .into_iter()
                    .filter(|f| matches!(f.status.as_str(), "pending" | "paused"))
                {
                    if self.is_paused(kb_id) {
                        break;
                    }
                    if self
                        .active_tasks
                        .lock()
                        .unwrap()
                        .contains(&(kb_id.to_owned(), file.id.clone()))
                    {
                        continue;
                    }
                    if let Err(reason) = self
                        .index_file_with_id(kb_id, Path::new(&file.path), &file.id)
                        .await
                        && store
                            .get_file(&file.id)
                            .ok()
                            .flatten()
                            .is_some_and(|f| matches!(f.status.as_str(), "pending" | "paused"))
                    {
                        file.status = "error".into();
                        file.metadata["errorReason"] = json!(format!(
                            "Cannot resume indexing. Check or restore the source file and retry. {reason}"
                        ));
                        if let Err(e) = store.upsert_file(&file) {
                            return Some(Err(e));
                        }
                        self.emit_file_updated(&file);
                    }
                }
                Some(Ok(json!({ "resumed": true })))
            }
            _ => None,
        }
    }
}

fn format_file_message(f: &KnowledgeFileRecord) -> Value {
    let status = match f.status.as_str() {
        "processing" | "completed" | "error" | "paused" => f.status.as_str(),
        "pending" => "processing",
        _ => "error",
    };
    let size = f
        .metadata
        .get("size")
        .and_then(Value::as_u64)
        .unwrap_or(0);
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

pub fn split_text_chunks(text: &str, chunk_size: usize, overlap: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let step = chunk_size.saturating_sub(overlap).max(1);
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let end = (start + chunk_size).min(chars.len());
        let slice: String = chars[start..end].iter().collect();
        let trimmed = slice.trim();
        // Ignore markup-only chunks without stripping meaningful characters from paths and code.
        if trimmed
            .chars()
            .any(|ch| !ch.is_whitespace() && !matches!(ch, '#' | '\\' | '\u{feff}'))
        {
            out.push(trimmed.to_string());
        }
        if end >= chars.len() {
            break;
        }
        start += step;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(core.knowledge.active_tasks.lock().unwrap().is_empty());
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
            assert!(core.knowledge.active_tasks.lock().unwrap().is_empty());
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
