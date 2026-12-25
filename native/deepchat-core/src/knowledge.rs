use crate::files::{extract_document, language_separators, list_supported_doc_extensions};
use crate::llm::NativeLlmEngine;
use crate::schema::now_ms;
use deepchat_storage::StorageRuntime;
use deepchat_storage::vector_store::{
    KnowledgeChunkRecord, KnowledgeFileRecord, SqliteKnowledgeDb,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

const DEFAULT_CHUNK_SIZE: usize = 800;
const DEFAULT_CHUNK_OVERLAP: usize = 120;
const DEFAULT_EMBED_DIMS: usize = 128;

pub struct KnowledgeService {
    storage: Arc<StorageRuntime>,
    llm: Arc<NativeLlmEngine>,
    stores: Mutex<HashMap<String, Arc<SqliteKnowledgeDb>>>,
    paused_kbs: Mutex<HashSet<String>>,
}

impl KnowledgeService {
    pub fn new(storage: Arc<StorageRuntime>, llm: Arc<NativeLlmEngine>) -> Self {
        Self {
            storage,
            llm,
            stores: Mutex::new(HashMap::new()),
            paused_kbs: Mutex::new(HashSet::new()),
        }
    }

    fn get_or_open_store(&self, kb_id: &str) -> Result<Arc<SqliteKnowledgeDb>, String> {
        let mut guard = self.stores.lock().map_err(|_| "kb stores lock poisoned")?;
        if let Some(existing) = guard.get(kb_id) {
            return Ok(Arc::clone(existing));
        }
        let safe_id: String = kb_id
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let db_path = self
            .storage
            .user_data_dir
            .join("knowledge")
            .join(format!("{safe_id}.db"));
        let store = Arc::new(SqliteKnowledgeDb::open_or_init(&db_path, Some(DEFAULT_EMBED_DIMS))?);
        guard.insert(kb_id.to_string(), Arc::clone(&store));
        Ok(store)
    }

    pub async fn index_file(&self, kb_id: &str, file_path: &Path) -> Result<Value, String> {
        let store = self.get_or_open_store(kb_id)?;
        let doc = extract_document(file_path)?;
        let meta = std::fs::metadata(file_path).map_err(|e| e.to_string())?;
        let name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("document")
            .to_string();
        let file_id = format!("kf-{}", uuid::Uuid::new_v4());
        let chunks = split_text_chunks(&doc.text, DEFAULT_CHUNK_SIZE, DEFAULT_CHUNK_OVERLAP);
        let embeddings = self
            .llm
            .embed_texts(None, None, &chunks, DEFAULT_EMBED_DIMS)
            .await;

        let file_record = KnowledgeFileRecord {
            id: file_id.clone(),
            name: name.clone(),
            path: file_path.display().to_string(),
            mime_type: doc.mime_type.clone(),
            status: "completed".into(),
            uploaded_at: now_ms(),
            metadata: json!({
                "size": meta.len(),
                "totalChunks": chunks.len(),
            }),
        };
        store.upsert_file(&file_record)?;
        let mut chunk_records = Vec::with_capacity(chunks.len());
        let mut vector_records = Vec::with_capacity(chunks.len());
        for (idx, (chunk_text, emb)) in chunks.iter().zip(embeddings.iter()).enumerate() {
            let chunk_id = format!("{file_id}-c{idx}");
            let meta_json = json!({
                "fileName": name,
                "chunkIndex": idx,
                "source": file_path.display().to_string(),
            });
            chunk_records.push(KnowledgeChunkRecord {
                id: chunk_id.clone(),
                file_id: file_id.clone(),
                content: chunk_text.clone(),
                metadata: meta_json.clone(),
                status: "completed".into(),
                error: None,
            });
            vector_records.push(json!({
                "id": format!("vec-{chunk_id}"),
                "fileId": file_id,
                "chunkId": chunk_id,
                "content": chunk_text,
                "metadata": meta_json,
                "embedding": emb,
            }));
        }
        store.insert_chunks(&chunk_records)?;
        store.insert_vectors(&vector_records)?;

        Ok(json!({
            "data": {
                "id": file_record.id,
                "name": file_record.name,
                "path": file_record.path,
                "mimeType": file_record.mime_type,
                "status": file_record.status,
                "uploadedAt": file_record.uploaded_at,
                "metadata": file_record.metadata,
            }
        }))
    }

    pub async fn query(&self, kb_id: &str, query: &str, top_k: usize) -> Result<Vec<Value>, String> {
        let store = self.get_or_open_store(kb_id)?;
        let q_vecs = self
            .llm
            .embed_texts(None, None, &[query.to_string()], DEFAULT_EMBED_DIMS)
            .await;
        let q_vec = q_vecs.into_iter().next().unwrap_or_default();
        store.similarity_query(&q_vec, top_k, None)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "knowledge.isSupported" => Some(Ok(json!({ "supported": true }))),
            "knowledge.getSupportedLanguages" => Some(Ok(json!({
                "languages": ["markdown", "text", "rust", "typescript", "javascript", "python", "html", "json"]
            }))),
            "knowledge.getSeparatorsForLanguage" => {
                let lang = input.get("language").and_then(Value::as_str).unwrap_or("text");
                Some(Ok(json!({ "separators": language_separators(lang) })))
            }
            "knowledge.getSupportedFileExtensions" => {
                Some(Ok(json!({ "extensions": list_supported_doc_extensions() })))
            }
            "knowledge.validateFile" => {
                let p = input.get("filePath").and_then(Value::as_str).unwrap_or("");
                let path = Path::new(p);
                let ok = path.is_file();
                Some(Ok(json!({
                    "result": {
                        "isSupported": ok,
                        "error": if ok { Value::Null } else { json!("File does not exist") },
                    }
                })))
            }
            "knowledge.listFiles" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                Some((|| {
                    let store = self.get_or_open_store(kb_id)?;
                    let files = store.list_files()?;
                    let mapped: Vec<Value> = files
                        .into_iter()
                        .map(|f| {
                            json!({
                                "id": f.id,
                                "name": f.name,
                                "path": f.path,
                                "mimeType": f.mime_type,
                                "status": f.status,
                                "uploadedAt": f.uploaded_at,
                                "metadata": f.metadata,
                            })
                        })
                        .collect();
                    Ok(json!({ "files": mapped }))
                })())
            }
            "knowledge.addFile" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                let fp = input.get("filePath").and_then(Value::as_str).unwrap_or("");
                Some(self.index_file(kb_id, Path::new(fp)).await.map(|r| json!({ "result": r })))
            }
            "knowledge.deleteFile" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                let fid = input.get("fileId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let store = self.get_or_open_store(kb_id)?;
                    store.delete_file(fid)?;
                    Ok(json!({ "deleted": true }))
                })())
            }
            "knowledge.reAddFile" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                let fid = input.get("fileId").and_then(Value::as_str).unwrap_or("");
                let maybe_path = self.get_or_open_store(kb_id).ok().and_then(|s| {
                    s.list_files()
                        .ok()
                        .and_then(|fs| fs.into_iter().find(|f| f.id == fid).map(|f| f.path))
                });
                Some(match maybe_path {
                    Some(p) => {
                        if let Ok(s) = self.get_or_open_store(kb_id) {
                            let _ = s.delete_file(fid);
                        }
                        self.index_file(kb_id, Path::new(&p))
                            .await
                            .map(|r| json!({ "result": r }))
                    }
                    None => Ok(json!({ "result": { "error": "File not found in knowledge base" } })),
                })
            }
            "knowledge.similarityQuery" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                let query = input.get("query").and_then(Value::as_str).unwrap_or("");
                Some(self.query(kb_id, query, 8).await.map(|r| json!({ "results": r })))
            }
            "knowledge.pauseAllRunningTasks" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                if let Ok(mut g) = self.paused_kbs.lock() {
                    g.insert(kb_id.to_string());
                }
                Some(Ok(json!({ "paused": true })))
            }
            "knowledge.resumeAllPausedTasks" => {
                let kb_id = input.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                if let Ok(mut g) = self.paused_kbs.lock() {
                    g.remove(kb_id);
                }
                Some(Ok(json!({ "resumed": true })))
            }
            _ => None,
        }
    }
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
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
        if end >= chars.len() {
            break;
        }
        start += step;
    }
    out
}
