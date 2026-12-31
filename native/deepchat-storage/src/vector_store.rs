use crate::connection::open_sqlite_connection;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VectorMetric {
    Cosine,
    L2sq,
    Ip,
}

impl VectorMetric {
    pub fn parse(s: &str) -> Self {
        match s {
            "l2sq" => Self::L2sq,
            "ip" => Self::Ip,
            _ => Self::Cosine,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorMatch {
    pub id: String,
    pub distance: f64,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeFileRecord {
    pub id: String,
    pub name: String,
    pub path: String,
    pub mime_type: String,
    pub status: String,
    pub uploaded_at: i64,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeChunkRecord {
    pub id: String,
    pub file_id: String,
    pub content: String,
    pub metadata: Value,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Encodes `f32` slices into compact little-endian byte blobs (`4 * dim` bytes).
pub fn encode_f32_blob(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Decodes little-endian `f32` byte blobs back into float slices.
pub fn decode_f32_blob(blob: &[u8]) -> Vec<f32> {
    if !blob.len().is_multiple_of(4) {
        return Vec::new();
    }
    blob.as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect()
}

/// 4-way unrolled auto-vectorizable exact cosine distance (`1.0 - cosine_similarity`),
/// matching DuckDB's `array_cosine_distance` semantics with zero approximate HNSW drift.
#[inline]
pub fn exact_distance(a: &[f32], b: &[f32], metric: VectorMetric) -> (f64, f64) {
    let n = a.len().min(b.len());
    if n == 0 {
        return (1.0, 0.0);
    }
    match metric {
        VectorMetric::Cosine => {
            let mut dot0 = 0.0f64;
            let mut dot1 = 0.0f64;
            let mut dot2 = 0.0f64;
            let mut dot3 = 0.0f64;
            let mut na0 = 0.0f64;
            let mut na1 = 0.0f64;
            let mut na2 = 0.0f64;
            let mut na3 = 0.0f64;
            let mut nb0 = 0.0f64;
            let mut nb1 = 0.0f64;
            let mut nb2 = 0.0f64;
            let mut nb3 = 0.0f64;

            let chunks = n / 4;
            let mut i = 0;
            for _ in 0..chunks {
                let a0 = a[i] as f64;
                let a1 = a[i + 1] as f64;
                let a2 = a[i + 2] as f64;
                let a3 = a[i + 3] as f64;
                let b0 = b[i] as f64;
                let b1 = b[i + 1] as f64;
                let b2 = b[i + 2] as f64;
                let b3 = b[i + 3] as f64;
                dot0 += a0 * b0;
                dot1 += a1 * b1;
                dot2 += a2 * b2;
                dot3 += a3 * b3;
                na0 += a0 * a0;
                na1 += a1 * a1;
                na2 += a2 * a2;
                na3 += a3 * a3;
                nb0 += b0 * b0;
                nb1 += b1 * b1;
                nb2 += b2 * b2;
                nb3 += b3 * b3;
                i += 4;
            }
            let mut dot = dot0 + dot1 + dot2 + dot3;
            let mut na = na0 + na1 + na2 + na3;
            let mut nb = nb0 + nb1 + nb2 + nb3;
            while i < n {
                let av = a[i] as f64;
                let bv = b[i] as f64;
                dot += av * bv;
                na += av * av;
                nb += bv * bv;
                i += 1;
            }
            let denom = (na * nb).sqrt();
            let sim = if denom > 0.0 {
                (dot / denom).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            (1.0 - sim, sim)
        }
        VectorMetric::L2sq => {
            let mut sum = 0.0f64;
            for i in 0..n {
                let d = (a[i] as f64) - (b[i] as f64);
                sum += d * d;
            }
            let score = 1.0 / (1.0 + sum.sqrt());
            (sum, score)
        }
        VectorMetric::Ip => {
            let mut dot = 0.0f64;
            for i in 0..n {
                dot += (a[i] as f64) * (b[i] as f64);
            }
            (-dot, dot)
        }
    }
}

/// Unified Rust SQLite BLOB vector store replacing `@duckdb/node-api` for both Memory and Knowledge.
pub struct SqliteVectorStore {
    conn: Mutex<Connection>,
    db_path: PathBuf,
    dimensions: usize,
    metric: VectorMetric,
}

impl SqliteVectorStore {
    pub fn open_memory_store(
        db_path: &Path,
        dimensions: usize,
        provider_id: &str,
        model_id: &str,
        metric: VectorMetric,
    ) -> Result<Self, String> {
        if dimensions == 0 {
            return Err("invalid vector dimensions: 0".into());
        }
        let quarantine_marker = PathBuf::from(format!("{}.quarantine", db_path.display()));
        if quarantine_marker.exists() {
            let _ = std::fs::remove_file(db_path);
            let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
            let _ = std::fs::remove_file(&quarantine_marker);
        }

        let conn = open_sqlite_connection(db_path, None, false).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS embedding_meta (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                dim INTEGER NOT NULL,
                format_version INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS memory_vector (
                memory_id TEXT PRIMARY KEY,
                embedding BLOB NOT NULL
             );",
        )
        .map_err(|e| format!("failed creating memory vector tables: {e}"))?;

        let existing: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT provider, model, dim FROM embedding_meta WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;

        match existing {
            Some((p, m, d)) if p == provider_id && m == model_id && d as usize == dimensions => {}
            Some(_) => {
                // Embedding identity changed -> clear stale vectors and update meta atomically.
                conn.execute_batch("DELETE FROM memory_vector; DELETE FROM embedding_meta;")
                    .map_err(|e| e.to_string())?;
                conn.execute(
                    "INSERT INTO embedding_meta (id, provider, model, dim, format_version) VALUES (1, ?1, ?2, ?3, 3)",
                    params![provider_id, model_id, dimensions as i64],
                )
                .map_err(|e| e.to_string())?;
            }
            None => {
                conn.execute(
                    "INSERT INTO embedding_meta (id, provider, model, dim, format_version) VALUES (1, ?1, ?2, ?3, 3)",
                    params![provider_id, model_id, dimensions as i64],
                )
                .map_err(|e| e.to_string())?;
            }
        }

        Ok(Self {
            conn: Mutex::new(conn),
            db_path: db_path.to_path_buf(),
            dimensions,
            metric,
        })
    }

    pub fn upsert_memory_vectors(&self, records: &[(String, Vec<f32>)]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "vector store lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO memory_vector (memory_id, embedding) VALUES (?1, ?2)",
                )
                .map_err(|e| e.to_string())?;
            for (id, vec) in records {
                if vec.len() != self.dimensions {
                    return Err(format!(
                        "vector dimension mismatch for {id}: expected {}, got {}",
                        self.dimensions,
                        vec.len()
                    ));
                }
                stmt.execute(params![id, encode_f32_blob(vec)])
                    .map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn delete_memory_vectors(&self, ids: &[String]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().map_err(|_| "vector store lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        {
            let mut stmt = tx
                .prepare("DELETE FROM memory_vector WHERE memory_id = ?1")
                .map_err(|e| e.to_string())?;
            for id in ids {
                stmt.execute(params![id]).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn query_memory_vectors(
        &self,
        query: &[f32],
        top_k: usize,
        filter_ids: Option<&HashSet<String>>,
    ) -> Result<Vec<VectorMatch>, String> {
        if query.len() != self.dimensions {
            return Err(format!(
                "query vector dimension mismatch: expected {}, got {}",
                self.dimensions,
                query.len()
            ));
        }
        let conn = self.conn.lock().map_err(|_| "vector store lock poisoned")?;
        let mut stmt = conn
            .prepare("SELECT memory_id, embedding FROM memory_vector")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        let mut scored = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id: String = row.get(0).map_err(|e| e.to_string())?;
            if let Some(allowed) = filter_ids
                && !allowed.contains(&id)
            {
                continue;
            }
            let blob: Vec<u8> = row.get(1).map_err(|e| e.to_string())?;
            let vec = decode_f32_blob(&blob);
            if vec.len() != self.dimensions {
                continue;
            }
            let (distance, score) = exact_distance(query, &vec, self.metric);
            scored.push(VectorMatch {
                id,
                distance,
                score,
            });
        }
        scored.sort_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.id.cmp(&b.id))
        });
        scored.truncate(top_k);
        Ok(scored)
    }

    pub fn count(&self) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "vector store lock poisoned")?;
        let cnt: i64 = conn
            .query_row("SELECT count(*) FROM memory_vector", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        Ok(cnt as usize)
    }

    pub fn dimensions(&self) -> usize {
        self.dimensions
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn clear(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "vector store lock poisoned")?;
        conn.execute("DELETE FROM memory_vector", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn mark_quarantined(&self) {
        let marker = PathBuf::from(format!("{}.quarantine", self.db_path.display()));
        let _ = std::fs::write(&marker, b"quarantined");
    }
}

/// Unified Rust SQLite Knowledge Base database replacing DuckDB `KnowledgeDatabase`.
pub struct SqliteKnowledgeDb {
    conn: Mutex<Connection>,
    db_path: PathBuf,
}

impl SqliteKnowledgeDb {
    pub fn open_or_init(db_path: &Path, dimensions: Option<usize>) -> Result<Self, String> {
        let conn = open_sqlite_connection(db_path, None, false).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS metadata (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS file (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                path TEXT NOT NULL,
                mime_type TEXT NOT NULL,
                status TEXT NOT NULL,
                uploaded_at INTEGER NOT NULL,
                metadata TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS chunk (
                id TEXT PRIMARY KEY,
                file_id TEXT NOT NULL,
                content TEXT NOT NULL,
                metadata TEXT NOT NULL,
                status TEXT NOT NULL,
                error TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_chunk_file_id ON chunk(file_id);
             CREATE TABLE IF NOT EXISTS vector (
                id TEXT PRIMARY KEY,
                file_id TEXT NOT NULL,
                chunk_id TEXT,
                content TEXT NOT NULL,
                metadata TEXT NOT NULL,
                embedding BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_vector_file_id ON vector(file_id);",
        )
        .map_err(|e| format!("failed initializing knowledge SQLite tables: {e}"))?;

        if let Some(dim) = dimensions {
            conn.execute(
                "INSERT OR IGNORE INTO metadata (key, value) VALUES ('dimensions', ?1)",
                params![dim.to_string()],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            db_path: db_path.to_path_buf(),
        })
    }

    pub fn insert_vectors(&self, records: &[Value]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO vector (id, file_id, chunk_id, content, metadata, embedding)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(|e| e.to_string())?;
            for rec in records {
                let id = rec
                    .get("id")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let file_id = rec.get("fileId").and_then(Value::as_str).unwrap_or("");
                let chunk_id = rec.get("chunkId").and_then(Value::as_str);
                let content = rec.get("content").and_then(Value::as_str).unwrap_or("");
                let metadata = rec
                    .get("metadata")
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "{}".into());
                let vec: Vec<f32> = rec
                    .get("vector")
                    .or_else(|| rec.get("embedding"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_f64)
                            .map(|f| f as f32)
                            .collect()
                    })
                    .unwrap_or_default();
                stmt.execute(params![
                    id,
                    file_id,
                    chunk_id,
                    content,
                    metadata,
                    encode_f32_blob(&vec)
                ])
                .map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn similarity_query(
        &self,
        query: &[f32],
        top_k: usize,
        min_score: Option<f64>,
    ) -> Result<Vec<Value>, String> {
        self.search_files(query, top_k, min_score, VectorMetric::Cosine, false)
    }

    pub fn search_files(
        &self,
        query: &[f32],
        top_k: usize,
        min_score: Option<f64>,
        metric: VectorMetric,
        completed_only: bool,
    ) -> Result<Vec<Value>, String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT v.id, v.file_id, v.content, v.metadata, v.embedding, f.name, f.path
                 FROM vector v
                 LEFT JOIN file f ON f.id = v.file_id
                 WHERE NOT ?1 OR f.status = 'completed'",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([completed_only]).map_err(|e| e.to_string())?;
        let mut results: Vec<(f64, Value)> = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id: String = row.get(0).map_err(|e| e.to_string())?;
            let file_id: String = row.get(1).map_err(|e| e.to_string())?;
            let content: String = row.get(2).map_err(|e| e.to_string())?;
            let metadata_raw: String = row.get(3).map_err(|e| e.to_string())?;
            let blob: Vec<u8> = row.get(4).map_err(|e| e.to_string())?;
            let joined_name: Option<String> = row.get(5).unwrap_or(None);
            let joined_path: Option<String> = row.get(6).unwrap_or(None);
            let vec = decode_f32_blob(&blob);
            if completed_only && (vec.len() != query.len() || vec.iter().any(|n| !n.is_finite())) {
                return Err(
                    "Invalid or incompatible knowledge embeddings. Reindex the file.".into(),
                );
            }
            if vec.len() != query.len() {
                continue;
            }
            let (distance, score) = exact_distance(query, &vec, metric);
            if let Some(min) = min_score
                && score < min
            {
                continue;
            }
            // Discard losing candidates before materializing their metadata. Keep memory
            // proportional to the result limit, even on a large exact scan.
            if top_k == 0 || (results.len() == top_k && distance >= results[top_k - 1].0) {
                continue;
            }
            let mut metadata: Value = serde_json::from_str(&metadata_raw).unwrap_or(json!({}));
            if !metadata.is_object() {
                metadata = json!({});
            }
            if let Some(obj) = metadata.as_object_mut() {
                let from_val = obj
                    .get("from")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        obj.get("fileName")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    })
                    .or(joined_name.as_deref())
                    .unwrap_or(&file_id)
                    .to_string();
                let file_path_val = obj
                    .get("filePath")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        obj.get("source")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    })
                    .or(joined_path.as_deref())
                    .unwrap_or("")
                    .to_string();
                obj.insert("from".into(), json!(from_val));
                obj.insert("filePath".into(), json!(file_path_val));
                obj.insert("content".into(), json!(content));
            }
            let position = results.partition_point(|(d, _)| *d <= distance);
            results.insert(
                position,
                (
                    distance,
                    json!({
                        "id": id,
                        "fileId": file_id,
                        "content": content,
                        "metadata": metadata,
                        "distance": distance,
                        "score": score,
                    }),
                ),
            );
            results.truncate(top_k);
        }
        Ok(results.into_iter().map(|(_, v)| v).collect())
    }

    pub fn get_dimensions(&self) -> Result<Option<usize>, String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM metadata WHERE key = 'dimensions'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(raw.and_then(|s| s.parse::<usize>().ok()))
    }

    pub fn set_dimensions(&self, dimensions: usize) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        conn.execute(
            "INSERT OR REPLACE INTO metadata (key, value) VALUES ('dimensions', ?1)",
            params![dimensions.to_string()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_file(&self, file_id: &str) -> Result<Option<KnowledgeFileRecord>, String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        conn.query_row(
            "SELECT id, name, path, mime_type, status, uploaded_at, metadata FROM file WHERE id = ?1",
            params![file_id],
            |r| {
                let meta_str: String = r.get(6)?;
                Ok(KnowledgeFileRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    path: r.get(2)?,
                    mime_type: r.get(3)?,
                    status: r.get(4)?,
                    uploaded_at: r.get(5)?,
                    metadata: serde_json::from_str(&meta_str).unwrap_or(json!({})),
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn delete_vectors_by_file(&self, file_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        conn.execute("DELETE FROM vector WHERE file_id = ?1", params![file_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn upsert_file(&self, file: &KnowledgeFileRecord) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        conn.execute(
            "INSERT OR REPLACE INTO file (id, name, path, mime_type, status, uploaded_at, metadata)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                file.id,
                file.name,
                file.path,
                file.mime_type,
                file.status,
                file.uploaded_at,
                file.metadata.to_string()
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // Import workers must never insert a missing file, even on an error path.
    pub fn update_file(&self, file: &KnowledgeFileRecord) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        Self::update_existing(&conn, file)
    }

    fn update_existing(conn: &Connection, file: &KnowledgeFileRecord) -> Result<(), String> {
        let changed = conn
            .execute(
                "UPDATE file SET name=?2,path=?3,mime_type=?4,status=?5,uploaded_at=?6,metadata=?7 WHERE id=?1",
                params![
                    file.id, file.name, file.path, file.mime_type,
                    file.status, file.uploaded_at, file.metadata.to_string()
                ],
            )
            .map_err(|e| e.to_string())?;
        if changed != 1 {
            return Err("Knowledge file was removed during indexing".into());
        }
        Ok(())
    }

    pub fn list_files(&self) -> Result<Vec<KnowledgeFileRecord>, String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let mut stmt = conn
            .prepare("SELECT id, name, path, mime_type, status, uploaded_at, metadata FROM file ORDER BY uploaded_at DESC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let meta_str: String = r.get(6)?;
                Ok(KnowledgeFileRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    path: r.get(2)?,
                    mime_type: r.get(3)?,
                    status: r.get(4)?,
                    uploaded_at: r.get(5)?,
                    metadata: serde_json::from_str(&meta_str).unwrap_or(json!({})),
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    pub fn clear_index(&self) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute_batch(
            "DELETE FROM vector; DELETE FROM chunk; DELETE FROM file; DELETE FROM metadata;",
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn delete_file(&self, file_id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM vector WHERE file_id = ?1", params![file_id])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM chunk WHERE file_id = ?1", params![file_id])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM file WHERE id = ?1", params![file_id])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Publish the file and all of its search data together, after embedding has finished.
    pub fn replace_file_index(
        &self,
        file: &KnowledgeFileRecord,
        chunks: &[KnowledgeChunkRecord],
        vectors: &[Vec<f32>],
    ) -> Result<(), String> {
        if chunks.is_empty()
            || chunks.iter().any(|c| c.file_id != file.id)
            || (file.status == "completed" && vectors.len() != chunks.len())
            || (file.status != "completed" && !vectors.is_empty())
        {
            return Err("Incomplete knowledge file index".into());
        }
        let mut conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        Self::update_existing(&tx, file)?;
        tx.execute("DELETE FROM vector WHERE file_id=?1", [&file.id])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM chunk WHERE file_id=?1", [&file.id])
            .map_err(|e| e.to_string())?;
        Self::write_chunks(&tx, chunks)?;
        if let Some(first) = vectors.first() {
            let dim = first.len();
            if dim == 0
                || vectors
                    .iter()
                    .any(|v| v.len() != dim || v.iter().any(|n| !n.is_finite()))
            {
                return Err("Invalid knowledge embeddings".into());
            }
            let incompatible: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM vector WHERE length(embedding) != ?1)",
                    [dim as i64 * 4],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if incompatible {
                return Err("Embedding size differs from the existing knowledge base".into());
            }
            tx.execute(
                "INSERT OR REPLACE INTO metadata (key, value) VALUES ('dimensions', ?1)",
                [dim.to_string()],
            )
            .map_err(|e| e.to_string())?;
            let mut insert = tx
                .prepare(
                    "INSERT INTO vector (id,file_id,chunk_id,content,metadata,embedding)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                )
                .map_err(|e| e.to_string())?;
            for (chunk, vector) in chunks.iter().zip(vectors) {
                insert
                    .execute(params![
                        format!("vec-{}", chunk.id),
                        file.id,
                        chunk.id,
                        chunk.content,
                        chunk.metadata.to_string(),
                        encode_f32_blob(vector)
                    ])
                    .map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn insert_chunks(&self, chunks: &[KnowledgeChunkRecord]) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        Self::write_chunks(&tx, chunks)?;
        tx.commit().map_err(|e| e.to_string())
    }

    fn write_chunks(tx: &Connection, chunks: &[KnowledgeChunkRecord]) -> Result<(), String> {
        let mut stmt = tx
            .prepare(
                "INSERT OR REPLACE INTO chunk (id, file_id, content, metadata, status, error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .map_err(|e| e.to_string())?;
        for c in chunks {
            stmt.execute(params![
                c.id,
                c.file_id,
                c.content,
                c.metadata.to_string(),
                c.status,
                c.error
            ])
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn update_chunk_status(
        &self,
        chunk_id: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        conn.execute(
            "UPDATE chunk SET status = ?2, error = ?3 WHERE id = ?1",
            params![chunk_id, status, error],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn query_chunks(
        &self,
        file_id: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<KnowledgeChunkRecord>, String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let mut stmt = conn
            .prepare("SELECT id, file_id, content, metadata, status, error FROM chunk")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let meta_str: String = r.get(3)?;
                Ok(KnowledgeChunkRecord {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    content: r.get(2)?,
                    metadata: serde_json::from_str(&meta_str).unwrap_or(json!({})),
                    status: r.get(4)?,
                    error: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let out: Vec<_> = rows
            .flatten()
            .filter(|c| file_id.map(|f| c.file_id == f).unwrap_or(true))
            .filter(|c| status.map(|s| c.status == s).unwrap_or(true))
            .collect();
        Ok(out)
    }

    pub fn delete_chunks_by_file(&self, file_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        conn.execute("DELETE FROM chunk WHERE file_id = ?1", params![file_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn pause_all_running(&self) -> Result<(), String> {
        self.transition_tasks("processing", "pending", "paused")
    }

    pub fn resume_all_paused(&self) -> Result<(), String> {
        self.transition_tasks("paused", "paused", "pending")
    }

    fn transition_tasks(&self, first: &str, second: &str, status: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().map_err(|_| "knowledge db lock poisoned")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for statement in [
            "UPDATE file SET status = ?3 WHERE status IN (?1, ?2)",
            "UPDATE chunk SET status = ?3 WHERE status IN (?1, ?2)",
        ] {
            tx.execute(statement, [first, second, status])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn destroy_files(&self) {
        let _ = std::fs::remove_file(&self.db_path);
        let _ = std::fs::remove_file(format!("{}-wal", self.db_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.db_path.display()));
    }
}

/// Registry holding open Rust vector stores and knowledge DBs keyed by handle ID.
#[derive(Default)]
pub struct VectorAndKnowledgeRegistry {
    memory_stores: Mutex<HashMap<String, Arc<SqliteVectorStore>>>,
    knowledge_dbs: Mutex<HashMap<String, Arc<SqliteKnowledgeDb>>>,
}

impl VectorAndKnowledgeRegistry {
    pub fn handle_rpc(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "vector.open" => {
                let db_path = params
                    .get("dbPath")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "vector.open requires dbPath".to_string())?;
                let dimensions = params
                    .get("dimensions")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "vector.open requires dimensions".to_string())?
                    as usize;
                let provider_id = params
                    .get("providerId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let model_id = params.get("modelId").and_then(Value::as_str).unwrap_or("");
                let metric = VectorMetric::parse(
                    params
                        .get("metric")
                        .and_then(Value::as_str)
                        .unwrap_or("cosine"),
                );
                let store = Arc::new(SqliteVectorStore::open_memory_store(
                    Path::new(db_path),
                    dimensions,
                    provider_id,
                    model_id,
                    metric,
                )?);
                let id = format!("vec_{}", uuid::Uuid::new_v4().simple());
                self.memory_stores
                    .lock()
                    .map_err(|_| "vector registry poisoned")?
                    .insert(id.clone(), store);
                Ok(json!({ "handleId": id }))
            }
            "vector.upsert" => {
                let store = self.get_vector_store(params)?;
                let arr = params
                    .get("records")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "vector.upsert requires records".to_string())?;
                let mut records = Vec::with_capacity(arr.len());
                for item in arr {
                    let id = item
                        .get("memoryId")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| "vector record missing memoryId".to_string())?
                        .to_string();
                    let emb: Vec<f32> = item
                        .get("embedding")
                        .or_else(|| item.get("vector"))
                        .and_then(Value::as_array)
                        .ok_or_else(|| "vector record missing embedding".to_string())?
                        .iter()
                        .filter_map(Value::as_f64)
                        .map(|f| f as f32)
                        .collect();
                    records.push((id, emb));
                }
                store.upsert_memory_vectors(&records)?;
                Ok(json!({ "ok": true }))
            }
            "vector.delete" => {
                let store = self.get_vector_store(params)?;
                let ids: Vec<String> = params
                    .get("ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                store.delete_memory_vectors(&ids)?;
                Ok(json!({ "ok": true }))
            }
            "vector.query" => {
                let store = self.get_vector_store(params)?;
                let query: Vec<f32> = params
                    .get("vector")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "vector.query requires vector".to_string())?
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(|f| f as f32)
                    .collect();
                let top_k = params.get("topK").and_then(Value::as_u64).unwrap_or(20) as usize;
                let filter_ids: Option<HashSet<String>> = params
                    .get("filterIds")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    });
                let matches = store.query_memory_vectors(&query, top_k, filter_ids.as_ref())?;
                Ok(json!({ "matches": matches }))
            }
            "vector.count" => {
                let store = self.get_vector_store(params)?;
                Ok(json!({ "count": store.count()? }))
            }
            "vector.clear" => {
                let store = self.get_vector_store(params)?;
                store.clear()?;
                Ok(json!({ "ok": true }))
            }
            "vector.close" => {
                let handle_id = params.get("handleId").and_then(Value::as_str).unwrap_or("");
                self.memory_stores
                    .lock()
                    .ok()
                    .and_then(|mut m| m.remove(handle_id));
                Ok(json!({ "ok": true }))
            }
            "knowledge.open" => {
                let db_path = params
                    .get("dbPath")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "knowledge.open requires dbPath".to_string())?;
                let dims = params
                    .get("dimensions")
                    .and_then(Value::as_u64)
                    .map(|d| d as usize);
                let db = Arc::new(SqliteKnowledgeDb::open_or_init(Path::new(db_path), dims)?);
                let id = format!("kb_{}", uuid::Uuid::new_v4().simple());
                self.knowledge_dbs
                    .lock()
                    .map_err(|_| "knowledge registry poisoned")?
                    .insert(id.clone(), db);
                Ok(json!({ "handleId": id }))
            }
            "knowledge.insertVectors" => {
                let db = self.get_knowledge_db(params)?;
                let records = params
                    .get("records")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "knowledge.insertVectors requires records".to_string())?;
                db.insert_vectors(records)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.similarityQuery" => {
                let db = self.get_knowledge_db(params)?;
                let vector: Vec<f32> = params
                    .get("vector")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "knowledge.similarityQuery requires vector".to_string())?
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(|f| f as f32)
                    .collect();
                let top_k = params.get("topK").and_then(Value::as_u64).unwrap_or(10) as usize;
                let min_score = params.get("minScore").and_then(Value::as_f64);
                let results = db.similarity_query(&vector, top_k, min_score)?;
                Ok(json!({ "results": results }))
            }
            "knowledge.deleteVectorsByFile" => {
                let db = self.get_knowledge_db(params)?;
                let file_id = params.get("fileId").and_then(Value::as_str).unwrap_or("");
                db.delete_vectors_by_file(file_id)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.upsertFile" => {
                let db = self.get_knowledge_db(params)?;
                let file: KnowledgeFileRecord = serde_json::from_value(
                    params
                        .get("file")
                        .cloned()
                        .ok_or_else(|| "knowledge.upsertFile requires file".to_string())?,
                )
                .map_err(|e| e.to_string())?;
                db.upsert_file(&file)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.listFiles" => {
                let db = self.get_knowledge_db(params)?;
                Ok(json!({ "files": db.list_files()? }))
            }
            "knowledge.deleteFile" => {
                let db = self.get_knowledge_db(params)?;
                let file_id = params.get("fileId").and_then(Value::as_str).unwrap_or("");
                db.delete_file(file_id)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.insertChunks" => {
                let db = self.get_knowledge_db(params)?;
                let chunks: Vec<KnowledgeChunkRecord> = serde_json::from_value(
                    params
                        .get("chunks")
                        .cloned()
                        .ok_or_else(|| "knowledge.insertChunks requires chunks".to_string())?,
                )
                .map_err(|e| e.to_string())?;
                db.insert_chunks(&chunks)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.updateChunkStatus" => {
                let db = self.get_knowledge_db(params)?;
                let chunk_id = params.get("chunkId").and_then(Value::as_str).unwrap_or("");
                let status = params.get("status").and_then(Value::as_str).unwrap_or("");
                let error = params.get("error").and_then(Value::as_str);
                db.update_chunk_status(chunk_id, status, error)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.queryChunks" => {
                let db = self.get_knowledge_db(params)?;
                let file_id = params.get("fileId").and_then(Value::as_str);
                let status = params.get("status").and_then(Value::as_str);
                Ok(json!({ "chunks": db.query_chunks(file_id, status)? }))
            }
            "knowledge.deleteChunksByFile" => {
                let db = self.get_knowledge_db(params)?;
                let file_id = params.get("fileId").and_then(Value::as_str).unwrap_or("");
                db.delete_chunks_by_file(file_id)?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.pauseAll" => {
                let db = self.get_knowledge_db(params)?;
                db.pause_all_running()?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.resumeAll" => {
                let db = self.get_knowledge_db(params)?;
                db.resume_all_paused()?;
                Ok(json!({ "ok": true }))
            }
            "knowledge.close" => {
                let handle_id = params.get("handleId").and_then(Value::as_str).unwrap_or("");
                self.knowledge_dbs
                    .lock()
                    .ok()
                    .and_then(|mut m| m.remove(handle_id));
                Ok(json!({ "ok": true }))
            }
            "knowledge.destroy" => {
                let handle_id = params.get("handleId").and_then(Value::as_str).unwrap_or("");
                if let Some(db) = self
                    .knowledge_dbs
                    .lock()
                    .ok()
                    .and_then(|mut m| m.remove(handle_id))
                {
                    db.destroy_files();
                }
                Ok(json!({ "ok": true }))
            }
            _ => Err(format!("unsupported vector/knowledge method: {method}")),
        }
    }

    fn get_vector_store(&self, params: &Value) -> Result<Arc<SqliteVectorStore>, String> {
        let handle_id = params
            .get("handleId")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing vector handleId".to_string())?;
        self.memory_stores
            .lock()
            .map_err(|_| "vector registry poisoned")?
            .get(handle_id)
            .cloned()
            .ok_or_else(|| format!("vector store not found: {handle_id}"))
    }

    fn get_knowledge_db(&self, params: &Value) -> Result<Arc<SqliteKnowledgeDb>, String> {
        let handle_id = params
            .get("handleId")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing knowledge handleId".to_string())?;
        self.knowledge_dbs
            .lock()
            .map_err(|_| "knowledge registry poisoned")?
            .get(handle_id)
            .cloned()
            .ok_or_else(|| format!("knowledge db not found: {handle_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn exact_cosine_scan_1000_vectors_fast_and_accurate() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("mem_vec.sqlite");
        let dim = 384;
        let store = SqliteVectorStore::open_memory_store(
            &db_path,
            dim,
            "openai",
            "text-3-small",
            VectorMetric::Cosine,
        )
        .unwrap();

        let mut records = Vec::with_capacity(1000);
        for i in 0..1000usize {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v[(i + 7) % dim] = 0.25;
            records.push((format!("mem-{i}"), v));
        }
        store.upsert_memory_vectors(&records).unwrap();
        assert_eq!(store.count().unwrap(), 1000);

        let mut query = vec![0.0f32; dim];
        query[42] = 1.0;
        query[49] = 0.25;

        let t0 = Instant::now();
        let hits = store.query_memory_vectors(&query, 5, None).unwrap();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(hits[0].id, "mem-42");
        assert!(hits[0].distance < 1e-6);
        assert!(hits[0].score > 0.999999);
        assert!(
            elapsed_ms < 250.0,
            "exact scan took too long: {elapsed_ms}ms"
        );
    }

    #[test]
    fn quarantine_marker_triggers_safe_reset_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("mem_q.sqlite");
        let store =
            SqliteVectorStore::open_memory_store(&db_path, 4, "p", "m", VectorMetric::Cosine)
                .unwrap();
        store
            .upsert_memory_vectors(&[("m1".into(), vec![1.0, 0.0, 0.0, 0.0])])
            .unwrap();
        store.mark_quarantined();
        drop(store);

        let reopened =
            SqliteVectorStore::open_memory_store(&db_path, 4, "p", "m", VectorMetric::Cosine)
                .unwrap();
        assert_eq!(reopened.count().unwrap(), 0);
    }

    #[test]
    fn knowledge_delete_file_cascades_chunks_and_vectors() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("kb.db");
        let db = SqliteKnowledgeDb::open_or_init(&db_path, Some(4)).unwrap();

        db.upsert_file(&KnowledgeFileRecord {
            id: "f1".into(),
            name: "spec.md".into(),
            path: "/tmp/spec.md".into(),
            mime_type: "text/markdown".into(),
            status: "completed".into(),
            uploaded_at: 1000,
            metadata: json!({ "size": 42, "totalChunks": 1 }),
        })
        .unwrap();
        db.insert_chunks(&[KnowledgeChunkRecord {
            id: "c1".into(),
            file_id: "f1".into(),
            content: "SQLCipher vector cascade".into(),
            metadata: json!({ "from": "spec.md", "filePath": "/tmp/spec.md" }),
            status: "completed".into(),
            error: None,
        }])
        .unwrap();
        db.insert_vectors(&[json!({
            "id": "v1",
            "fileId": "f1",
            "chunkId": "c1",
            "content": "SQLCipher vector cascade",
            "metadata": { "from": "spec.md", "filePath": "/tmp/spec.md" },
            "embedding": [1.0, 0.0, 0.0, 0.0],
        })])
        .unwrap();

        let hits_before = db.similarity_query(&[1.0, 0.0, 0.0, 0.0], 5, None).unwrap();
        assert_eq!(hits_before.len(), 1);
        assert_eq!(hits_before[0]["metadata"]["from"], "spec.md");
        assert_eq!(hits_before[0]["metadata"]["filePath"], "/tmp/spec.md");
        assert_eq!(
            hits_before[0]["metadata"]["content"],
            "SQLCipher vector cascade"
        );

        // A rejected replacement must roll back the metadata, chunks and vectors together.
        let mut replacement = db.get_file("f1").unwrap().unwrap();
        replacement.name = "replacement.md".into();
        let mut chunks = db.query_chunks(Some("f1"), None).unwrap();
        chunks[0].content = "New content".into();
        assert!(
            db.replace_file_index(&replacement, &chunks, &[vec![f32::NAN]])
                .is_err()
        );
        assert_eq!(db.get_file("f1").unwrap().unwrap().name, "spec.md");
        assert_eq!(
            db.query_chunks(Some("f1"), None).unwrap()[0].content,
            "SQLCipher vector cascade"
        );
        assert_eq!(
            db.similarity_query(&[1.0, 0.0, 0.0, 0.0], 5, None).unwrap(),
            hits_before
        );

        db.delete_file("f1").unwrap();
        assert!(db.list_files().unwrap().is_empty());
        assert!(db.query_chunks(Some("f1"), None).unwrap().is_empty());
        assert!(
            db.similarity_query(&[1.0, 0.0, 0.0, 0.0], 5, None)
                .unwrap()
                .is_empty()
        );
    }
}
