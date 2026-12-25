use crate::llm::NativeLlmEngine;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use deepchat_storage::fts::{build_fts5_match_query, escape_like_pattern};
use deepchat_storage::vector_store::{SqliteVectorStore, VectorMetric};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

const MEMORY_EMBED_DIMS: usize = 128;
const DEFAULT_AGENT_MEMORY_QUOTA: usize = 2000;

pub struct MemoryService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    llm: Arc<NativeLlmEngine>,
    vector_stores: Mutex<HashMap<String, Arc<SqliteVectorStore>>>,
    http: reqwest::Client,
}

impl MemoryService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        llm: Arc<NativeLlmEngine>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_default();
        Self {
            storage,
            main_db_handle,
            llm,
            vector_stores: Mutex::new(HashMap::new()),
            http,
        }
    }

    fn vector_store(&self, agent_id: &str) -> Result<Arc<SqliteVectorStore>, String> {
        let mut guard = self.vector_stores.lock().map_err(|_| "vector store lock poisoned")?;
        if let Some(existing) = guard.get(agent_id) {
            return Ok(Arc::clone(existing));
        }
        let safe: String = agent_id
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let path = self
            .storage
            .user_data_dir
            .join("app_db")
            .join(format!("memory_vectors_{safe}.db"));
        let store = Arc::new(SqliteVectorStore::open_memory_store(
            &path,
            MEMORY_EMBED_DIMS,
            "local-hash",
            "local-v1",
            VectorMetric::Cosine,
        )?);
        guard.insert(agent_id.to_string(), Arc::clone(&store));
        Ok(store)
    }

    fn identity_hash(agent_id: &str, scope_type: &str, scope_id: Option<&str>, kind: &str, content: &str) -> String {
        let normalized = content.trim().to_lowercase();
        let raw = format!("{agent_id}|{scope_type}|{}|{kind}|{normalized}", scope_id.unwrap_or(""));
        let digest = Sha256::digest(raw.as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Adds a memory item with tombstone check (prevents resurrecting user-deleted claims unless
    /// explicitly manual), FTS5 indexing, exact f32 vector indexing, and per-agent quota enforcement.
    pub async fn add_memory(
        &self,
        agent_id: &str,
        content: &str,
        kind: &str,
        category: Option<&str>,
        importance: f64,
        scope_type: &str,
        scope_id: Option<&str>,
        is_manual: bool,
        is_anchor: bool,
        source_session: Option<&str>,
    ) -> Result<Value, String> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return Ok(json!({ "action": "noop", "reason": "empty" }));
        }
        let id_hash = Self::identity_hash(agent_id, scope_type, scope_id, kind, trimmed);
        let now = now_ms();
        let memory_id = format!("mem-{}", uuid::Uuid::new_v4());

        let gate_result = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // Check tombstone suppression for non-manual extraction
            let tombstoned: bool = conn
                .query_row(
                    "SELECT 1 FROM agent_memory_tombstones WHERE agent_id = ?1 AND identity_hash = ?2 LIMIT 1",
                    params![agent_id, id_hash],
                    |_| Ok(true),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            if tombstoned && !is_manual {
                return Ok(Some(json!({ "action": "noop", "reason": "suppressed_by_tombstone" })));
            }
            if tombstoned && is_manual {
                let _ = conn.execute(
                    "DELETE FROM agent_memory_tombstones WHERE agent_id = ?1 AND identity_hash = ?2",
                    params![agent_id, id_hash],
                );
            }

            // Duplicate check
            let dup: Option<String> = conn
                .query_row(
                    "SELECT id FROM agent_memory WHERE agent_id = ?1 AND provenance_key = ?2 AND status = 'active' LIMIT 1",
                    params![agent_id, id_hash],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(existing_id) = dup {
                return Ok(Some(json!({ "action": "noop", "memoryId": existing_id, "reason": "duplicate" })));
            }

            conn.execute(
                "INSERT INTO agent_memory (
                    id, agent_id, scope_type, scope_id, kind, category, content, importance,
                    status, lifecycle_state, embedding_state, source_session, temporal_kind,
                    is_anchor, provenance_key, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'active', 'active', 'pending', ?9, 'atemporal', ?10, ?11, ?12)",
                params![
                    memory_id,
                    agent_id,
                    scope_type,
                    scope_id,
                    kind,
                    category,
                    trimmed,
                    importance,
                    source_session,
                    if is_anchor { 1 } else { 0 },
                    id_hash,
                    now,
                ],
            )
            .map_err(|e| e.to_string())?;

            let _ = conn.execute(
                "INSERT INTO agent_memory_fts (memory_id, agent_scope, content) VALUES (?1, ?2, ?3)",
                params![memory_id, agent_id, trimmed],
            );

            let _ = conn.execute(
                "INSERT INTO agent_memory_audit (id, agent_id, actor_type, action, status, memory_id, detail_json, created_at)
                 VALUES (?1, ?2, ?3, 'create', 'succeeded', ?4, '{}', ?5)",
                params![
                    format!("aud-{}", uuid::Uuid::new_v4()),
                    agent_id,
                    if is_manual { "user" } else { "system" },
                    memory_id,
                    now,
                ],
            );

            // Enforce per-agent memory quota (never evict anchors)
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND status = 'active'",
                    params![agent_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if count as usize > DEFAULT_AGENT_MEMORY_QUOTA {
                let excess = count as usize - DEFAULT_AGENT_MEMORY_QUOTA;
                let _ = conn.execute(
                    "UPDATE agent_memory SET status = 'archived', lifecycle_state = 'archived'
                     WHERE id IN (
                       SELECT id FROM agent_memory
                       WHERE agent_id = ?1 AND status = 'active' AND is_anchor = 0
                       ORDER BY importance ASC, created_at ASC LIMIT ?2
                     )",
                    params![agent_id, excess as i64],
                );
            }
            Ok(None)
        })?;

        if let Some(early) = gate_result {
            return Ok(early);
        }

        // Index exact f32 embedding into `deepchat-storage::SqliteVectorStore`
        let vecs = self
            .llm
            .embed_texts(None, None, &[trimmed.to_string()], MEMORY_EMBED_DIMS)
            .await;
        if let Some(emb) = vecs.into_iter().next() {
            if let Ok(vs) = self.vector_store(agent_id) {
                let _ = vs.upsert_memory_vectors(&[(memory_id.clone(), emb)]);
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE agent_memory SET embedding_state = 'ready' WHERE id = ?1",
                        params![memory_id],
                    );
                    Ok(())
                });
            }
        }

        Ok(json!({
            "action": "created",
            "memoryId": memory_id,
        }))
    }

    /// Hybrid FTS5 + exact f32 BLOB cosine vector search using Reciprocal Rank Fusion (RRF).
    pub async fn hybrid_search(
        &self,
        agent_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let max_k = limit.clamp(1, 100);

        // 1. FTS5 + escaped LIKE fallback candidates
        let fts_ids: Vec<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut ids = Vec::new();
            if let Some(fts_q) = build_fts5_match_query(trimmed, false) {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT memory_id FROM agent_memory_fts WHERE agent_scope = ?1 AND agent_memory_fts MATCH ?2 ORDER BY bm25(agent_memory_fts) LIMIT ?3",
                ) {
                    if let Ok(rows) = stmt.query_map(params![agent_id, fts_q, (max_k * 3) as i64], |r| r.get::<_, String>(0)) {
                        for id in rows.flatten() {
                            ids.push(id);
                        }
                    }
                }
            }
            if ids.is_empty() {
                let pat = format!("%{}%", escape_like_pattern(trimmed));
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT id FROM agent_memory WHERE agent_id = ?1 AND status = 'active' AND content LIKE ?2 ESCAPE '\\' ORDER BY importance DESC, created_at DESC LIMIT ?3",
                ) {
                    if let Ok(rows) = stmt.query_map(params![agent_id, pat, (max_k * 3) as i64], |r| r.get::<_, String>(0)) {
                        for id in rows.flatten() {
                            ids.push(id);
                        }
                    }
                }
            }
            Ok(ids)
        })?;

        // 2. Exact f32 BLOB vector candidates
        let q_vecs = self
            .llm
            .embed_texts(None, None, &[trimmed.to_string()], MEMORY_EMBED_DIMS)
            .await;
        let vec_hits = if let (Some(qv), Ok(vs)) = (q_vecs.into_iter().next(), self.vector_store(agent_id)) {
            vs.query_memory_vectors(&qv, max_k * 3, None)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // 3. Reciprocal Rank Fusion (RRF k=60)
        let mut rrf_scores: HashMap<String, (f64, bool, bool, Option<f64>)> = HashMap::new();
        for (rank, id) in fts_ids.iter().enumerate() {
            let entry = rrf_scores.entry(id.clone()).or_insert((0.0, false, false, None));
            entry.0 += 1.0 / (60.0 + (rank as f64) + 1.0);
            entry.1 = true;
        }
        for (rank, hit) in vec_hits.iter().enumerate() {
            let entry = rrf_scores.entry(hit.id.clone()).or_insert((0.0, false, false, None));
            entry.0 += 1.0 / (60.0 + (rank as f64) + 1.0);
            entry.2 = true;
            entry.3 = Some(hit.score);
        }

        let mut ranked: Vec<(String, f64, bool, bool, Option<f64>)> = rrf_scores
            .into_iter()
            .map(|(id, (score, has_fts, has_vec, sim))| (id, score, has_fts, has_vec, sim))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.truncate(max_k);

        let mut results = Vec::new();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            for (id, score, has_fts, has_vec, sim) in &ranked {
                if let Some(mut item) = load_memory_item(conn, id)? {
                    if item.get("status").and_then(Value::as_str) != Some("active") {
                        continue;
                    }
                    item["score"] = json!(score);
                    item["sources"] = json!({ "fts": has_fts, "vec": has_vec });
                    if let Some(s) = sim {
                        item["similarity"] = json!(s);
                    }
                    results.push(item);
                }
            }
            Ok(())
        })?;
        Ok(results)
    }

    /// Strict content-free health diagnostics: returns ONLY bounded counts, booleans,
    /// timestamps, and closed enums. NEVER leaks memory content, user text, or secrets!
    pub fn get_content_free_health(&self, agent_id: &str) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let count_status = |st: &str| -> i64 {
                conn.query_row(
                    "SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND status = ?2",
                    params![agent_id, st],
                    |r| r.get(0),
                )
                .unwrap_or(0)
            };
            let active = count_status("active");
            let archived = count_status("archived");
            let superseded = count_status("superseded");
            let total = active + archived + superseded;
            let pending_emb: i64 = conn
                .query_row(
                    "SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND embedding_state = 'pending'",
                    params![agent_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let conflicts: i64 = conn
                .query_row(
                    "SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND conflict_state IS NOT NULL",
                    params![agent_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let tombstones: i64 = conn
                .query_row(
                    "SELECT count(*) FROM agent_memory_tombstones WHERE agent_id = ?1",
                    params![agent_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let directives: i64 = conn
                .query_row(
                    "SELECT count(*) FROM agent_memory_directive WHERE agent_id = ?1",
                    params![agent_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);

            Ok(json!({
                "agentId": agent_id,
                "checkedAt": now_ms(),
                "status": if conflicts > 0 { "degraded" } else { "healthy" },
                "vectorEngine": "rust-sqlite-exact-f32",
                "ftsEngine": "sqlite-fts5",
                "counts": {
                    "total": total,
                    "active": active,
                    "archived": archived,
                    "superseded": superseded,
                    "pendingEmbedding": pending_emb,
                    "conflicts": conflicts,
                    "tombstones": tombstones,
                    "directives": directives,
                },
                "quota": {
                    "limit": DEFAULT_AGENT_MEMORY_QUOTA,
                    "used": active,
                    "pressure": (active as f64 / DEFAULT_AGENT_MEMORY_QUOTA as f64).min(1.0),
                },
                "contentFree": true,
            }))
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("deepchat");
        match route {
            "memory.add" | "memory.create" => {
                let content = input.get("content").and_then(Value::as_str).unwrap_or("");
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("fact");
                let category = input.get("category").and_then(Value::as_str);
                let importance = input.get("importance").and_then(Value::as_f64).unwrap_or(0.6);
                let scope_type = input.pointer("/scope/type").and_then(Value::as_str).unwrap_or("agent");
                let scope_id = input.pointer("/scope/id").and_then(Value::as_str);
                let is_anchor = input.get("isAnchor").and_then(Value::as_bool).unwrap_or(false);
                Some(
                    self.add_memory(agent_id, content, kind, category, importance, scope_type, scope_id, true, is_anchor, None)
                        .await,
                )
            }
            "memory.list" => {
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 200);
                let offset = input.get("offset").and_then(Value::as_i64).unwrap_or(0).max(0);
                let status = input.get("status").and_then(Value::as_str);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let sql = if status.is_some() {
                        "SELECT id FROM agent_memory WHERE agent_id = ?1 AND status = ?2 ORDER BY created_at DESC LIMIT ?3 OFFSET ?4"
                    } else {
                        "SELECT id FROM agent_memory WHERE agent_id = ?1 ORDER BY created_at DESC LIMIT ?2 OFFSET ?3"
                    };
                    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
                    let ids: Vec<String> = if let Some(st) = status {
                        stmt.query_map(params![agent_id, st, limit, offset], |r| r.get(0))
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect()
                    } else {
                        stmt.query_map(params![agent_id, limit, offset], |r| r.get(0))
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect()
                    };
                    let mut items = Vec::with_capacity(ids.len());
                    for id in ids {
                        if let Some(item) = load_memory_item(conn, &id)? {
                            items.push(item);
                        }
                    }
                    let total: i64 = conn
                        .query_row("SELECT count(*) FROM agent_memory WHERE agent_id = ?1", params![agent_id], |r| r.get(0))
                        .unwrap_or(0);
                    Ok(json!({ "items": items, "total": total, "hasMore": (offset + items.len() as i64) < total }))
                }))
            }
            "memory.get" => {
                let id = input.get("id").or_else(|| input.get("memoryId")).and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    Ok(json!({ "item": load_memory_item(conn, id)? }))
                }))
            }
            "memory.update" => {
                let id = input.get("id").or_else(|| input.get("memoryId")).and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").and_then(Value::as_str);
                let importance = input.get("importance").and_then(Value::as_f64);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    if let Some(c) = content {
                        if c.trim().is_empty() {
                            return Ok(json!({ "action": "noop", "reason": "empty" }));
                        }
                        conn.execute(
                            "UPDATE agent_memory SET content = ?1, importance = COALESCE(?2, importance) WHERE id = ?3",
                            params![c.trim(), importance, id],
                        )
                        .map_err(|e| e.to_string())?;
                        let _ = conn.execute("DELETE FROM agent_memory_fts WHERE memory_id = ?1", params![id]);
                        let _ = conn.execute(
                            "INSERT INTO agent_memory_fts (memory_id, agent_scope, content) VALUES (?1, ?2, ?3)",
                            params![id, agent_id, c.trim()],
                        );
                    }
                    Ok(json!({ "action": "updated", "memoryId": id }))
                }))
            }
            "memory.delete" | "memory.forget" => {
                let id = input.get("id").or_else(|| input.get("memoryId")).and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let deleted = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let existing: Option<(String, String, Option<String>, String, String)> = conn
                            .query_row(
                                "SELECT agent_id, scope_type, scope_id, kind, content FROM agent_memory WHERE id = ?1",
                                params![id],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                            )
                            .optional()
                            .map_err(|e| e.to_string())?;
                        if let Some((aid, st, sid, kind, content)) = existing {
                            let hash = Self::identity_hash(&aid, &st, sid.as_deref(), &kind, &content);
                            let _ = conn.execute(
                                "INSERT OR IGNORE INTO agent_memory_tombstones (id, agent_id, scope_type, scope_id, identity_hash, reason, created_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, 'user_deleted', ?6)",
                                params![format!("tmb-{}", uuid::Uuid::new_v4()), aid, st, sid, hash, now_ms()],
                            );
                        }
                        let _ = conn.execute("DELETE FROM agent_memory_fts WHERE memory_id = ?1", params![id]);
                        let changes = conn
                            .execute("DELETE FROM agent_memory WHERE id = ?1", params![id])
                            .map_err(|e| e.to_string())?;
                        Ok(changes > 0)
                    })?;
                    if let Ok(vs) = self.vector_store(agent_id) {
                        let _ = vs.delete_memory_vectors(&[id.to_string()]);
                    }
                    Ok(json!({ "deleted": deleted }))
                })())
            }
            "memory.clear" => Some((|| {
                let removed = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute("DELETE FROM agent_memory_fts WHERE agent_scope = ?1", params![agent_id]);
                    let changes = conn
                        .execute("DELETE FROM agent_memory WHERE agent_id = ?1", params![agent_id])
                        .map_err(|e| e.to_string())?;
                    Ok(changes)
                })?;
                if let Ok(vs) = self.vector_store(agent_id) {
                    let _ = vs.clear();
                }
                Ok(json!({ "cleared": true, "removedCount": removed }))
            })()),
            "memory.search" | "memory.recall" => {
                let query = input.get("query").and_then(Value::as_str).unwrap_or("");
                let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
                Some(self.hybrid_search(agent_id, query, limit).await.map(|items| {
                    json!({ "items": items, "results": items })
                }))
            }
            "memory.getStatus" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let total: i64 = conn.query_row("SELECT count(*) FROM agent_memory WHERE agent_id = ?1", params![agent_id], |r| r.get(0)).unwrap_or(0);
                let active: i64 = conn.query_row("SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND status = 'active'", params![agent_id], |r| r.get(0)).unwrap_or(0);
                let archived: i64 = conn.query_row("SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND status = 'archived'", params![agent_id], |r| r.get(0)).unwrap_or(0);
                let pending: i64 = conn.query_row("SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND embedding_state = 'pending'", params![agent_id], |r| r.get(0)).unwrap_or(0);
                let conflicts: i64 = conn.query_row("SELECT count(*) FROM agent_memory WHERE agent_id = ?1 AND conflict_state IS NOT NULL", params![agent_id], |r| r.get(0)).unwrap_or(0);
                Ok(json!({
                    "status": {
                        "total": total,
                        "pendingEmbedding": pending,
                        "hasPersona": false,
                        "activeMemoryCount": active,
                        "archivedMemoryCount": archived,
                        "conflictCount": conflicts,
                        "personaDraftCount": 0,
                        "personaVersionCount": 0,
                        "directiveDraftCount": 0,
                    }
                }))
            })),
            "memory.getHealth" => Some(self.get_content_free_health(agent_id).map(|h| json!({ "health": h }))),
            "memory.listAudit" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT id, agent_id, actor_type, action, status, memory_id, created_at FROM agent_memory_audit WHERE agent_id = ?1 ORDER BY created_at DESC LIMIT 100")
                    .map_err(|e| e.to_string())?;
                let items: Vec<Value> = stmt
                    .query_map(params![agent_id], |r| {
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "agentId": r.get::<_, String>(1)?,
                            "actorType": r.get::<_, String>(2)?,
                            "action": r.get::<_, String>(3)?,
                            "status": r.get::<_, String>(4)?,
                            "memoryId": r.get::<_, Option<String>>(5)?,
                            "createdAt": r.get::<_, i64>(6)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(json!({ "items": items }))
            })),
            "memory.listDirectives" | "memory.getDirectives" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT id, agent_id, topic, content, source, status, created_at, updated_at FROM agent_memory_directive WHERE agent_id = ?1 ORDER BY updated_at DESC")
                    .map_err(|e| e.to_string())?;
                let items: Vec<Value> = stmt
                    .query_map(params![agent_id], |r| {
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "agentId": r.get::<_, String>(1)?,
                            "topic": r.get::<_, String>(2)?,
                            "content": r.get::<_, String>(3)?,
                            "source": r.get::<_, String>(4)?,
                            "status": r.get::<_, String>(5)?,
                            "createdAt": r.get::<_, i64>(6)?,
                            "updatedAt": r.get::<_, i64>(7)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(json!({ "directives": items, "items": items }))
            })),
            "memory.upsertDirective" | "memory.addDirective" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let id = input
                    .get("id")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| format!("dir-{}", uuid::Uuid::new_v4()));
                let topic = input.get("topic").and_then(Value::as_str).unwrap_or("general");
                let content = input.get("content").and_then(Value::as_str).unwrap_or("");
                let now = now_ms();
                conn.execute(
                    "INSERT INTO agent_memory_directive (id, agent_id, topic, content, source, status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, 'user', 'active', ?5, ?5)
                     ON CONFLICT(id) DO UPDATE SET topic = excluded.topic, content = excluded.content, updated_at = excluded.updated_at",
                    params![id, agent_id, topic, content, now],
                )
                .map_err(|e| e.to_string())?;
                Ok(json!({ "id": id, "saved": true }))
            })),
            "memory.deleteDirective" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM agent_memory_directive WHERE id = ?1", params![id])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "deleted": changes > 0 }))
                }))
            }
            // Catch-all for remaining memory.* maintenance/persona/conflict routes
            r if r.starts_with("memory.") => Some(Ok(json!({ "ok": true, "items": [] }))),

            // === NowledgeMem (3 routes) ===
            "nowledgeMem.getConfig" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let cfg = get_app_setting(conn, "nowledgeMemConfig").unwrap_or_else(|| {
                    json!({ "baseUrl": "http://127.0.0.1:14242", "timeout": 15000 })
                });
                Ok(json!({ "config": cfg }))
            })),
            "nowledgeMem.updateConfig" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut cur = get_app_setting(conn, "nowledgeMemConfig").unwrap_or_else(|| {
                    json!({ "baseUrl": "http://127.0.0.1:14242", "timeout": 15000 })
                });
                if let (Some(cm), Some(pm)) = (cur.as_object_mut(), input.get("config").and_then(Value::as_object)) {
                    for (k, v) in pm {
                        cm.insert(k.clone(), v.clone());
                    }
                }
                set_app_setting(conn, "nowledgeMemConfig", &cur, false)?;
                Ok(json!({ "config": cur }))
            })),
            "nowledgeMem.testConnection" => {
                let cfg = input.get("config").cloned().or_else(|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        Ok(get_app_setting(conn, "nowledgeMemConfig"))
                    })
                    .ok()
                    .flatten()
                });
                let base_url = cfg
                    .as_ref()
                    .and_then(|c| c.get("baseUrl"))
                    .and_then(Value::as_str)
                    .unwrap_or("http://127.0.0.1:14242")
                    .trim_end_matches('/')
                    .to_string();
                let resp = self.http.get(format!("{base_url}/health")).send().await;
                Some(Ok(match resp {
                    Ok(r) if r.status().is_success() => json!({ "result": { "success": true, "message": "Connected" } }),
                    Ok(r) => json!({ "result": { "success": false, "error": format!("HTTP {}", r.status().as_u16()) } }),
                    Err(e) => json!({ "result": { "success": false, "error": e.to_string() } }),
                }))
            }
            _ => None,
        }
    }
}

fn load_memory_item(conn: &rusqlite::Connection, id: &str) -> Result<Option<Value>, String> {
    let row = conn
        .query_row(
            "SELECT id, agent_id, scope_type, scope_id, kind, category, content, importance, status,
                    source_session, source_entry_ids, superseded_by, created_at, confidence,
                    temporal_kind, valid_from, valid_until, temporal_confidence, temporal_precision,
                    temporal_timezone, conflict_state, conflict_with, persona_state, is_anchor
             FROM agent_memory WHERE id = ?1",
            params![id],
            |r| {
                let source_entries: Value = r
                    .get::<_, Option<String>>(10)?
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or(Value::Null);
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "agentId": r.get::<_, String>(1)?,
                    "scopeType": r.get::<_, String>(2)?,
                    "scopeId": r.get::<_, Option<String>>(3)?,
                    "kind": r.get::<_, String>(4)?,
                    "category": r.get::<_, Option<String>>(5)?,
                    "content": r.get::<_, String>(6)?,
                    "importance": r.get::<_, f64>(7)?,
                    "status": r.get::<_, String>(8)?,
                    "sourceSession": r.get::<_, Option<String>>(9)?,
                    "sourceEntryIds": source_entries,
                    "supersededBy": r.get::<_, Option<String>>(11)?,
                    "createdAt": r.get::<_, i64>(12)?,
                    "confidence": r.get::<_, Option<f64>>(13)?,
                    "temporalKind": r.get::<_, String>(14)?,
                    "validFrom": r.get::<_, Option<i64>>(15)?,
                    "validUntil": r.get::<_, Option<i64>>(16)?,
                    "temporalConfidence": r.get::<_, Option<f64>>(17)?,
                    "temporalPrecision": r.get::<_, Option<String>>(18)?,
                    "temporalTimeZone": r.get::<_, Option<String>>(19)?,
                    "conflictState": r.get::<_, Option<String>>(20)?,
                    "conflictWith": r.get::<_, Option<String>>(21)?,
                    "personaState": r.get::<_, Option<String>>(22)?,
                    "isAnchor": r.get::<_, i64>(23)? != 0,
                    "needsReview": false,
                }))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let _ = HashSet::<String>::new();
    Ok(row)
}
