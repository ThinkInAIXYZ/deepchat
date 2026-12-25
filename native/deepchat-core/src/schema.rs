use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use deepchat_storage::StorageRuntime;
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAIN_DB_REL_PATH: &str = "app_db/agent.db";
const ENC_PREFIX: &str = "dcn1:";

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn main_db_path(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join(MAIN_DB_REL_PATH)
}

/// Encrypts a sensitive secret using the host master key (`dcn1:<base64(nonce||ciphertext)>`).
pub fn encrypt_secret(master_key: Option<&[u8; 32]>, plaintext: &str) -> String {
    let Some(key) = master_key else {
        return plaintext.to_string();
    };
    if plaintext.is_empty() || plaintext.starts_with(ENC_PREFIX) {
        return plaintext.to_string();
    }
    let Ok(cipher) = Aes256Gcm::new_from_slice(key) else {
        return plaintext.to_string();
    };
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    match cipher.encrypt(nonce, plaintext.as_bytes()) {
        Ok(mut ct) => {
            let mut combined = Vec::with_capacity(12 + ct.len());
            combined.extend_from_slice(&nonce_bytes);
            combined.append(&mut ct);
            format!("{ENC_PREFIX}{}", BASE64.encode(combined))
        }
        Err(_) => plaintext.to_string(),
    }
}

/// Decrypts a `dcn1:` secret using the host master key; returns plaintext inputs unchanged.
pub fn decrypt_secret(master_key: Option<&[u8; 32]>, stored: &str) -> String {
    let Some(encoded) = stored.strip_prefix(ENC_PREFIX) else {
        return stored.to_string();
    };
    let Some(key) = master_key else {
        return String::new();
    };
    let Ok(bytes) = BASE64.decode(encoded) else {
        return String::new();
    };
    if bytes.len() <= 12 {
        return String::new();
    }
    let Ok(cipher) = Aes256Gcm::new_from_slice(key) else {
        return String::new();
    };
    let nonce = Nonce::from_slice(&bytes[..12]);
    match cipher.decrypt(nonce, &bytes[12..]) {
        Ok(pt) => String::from_utf8(pt).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// Opens or reuses the Single-Writer main SQLite connection in `StorageRuntime`
/// and ensures all DeepChat schema tables exist idempotently.
pub fn open_main_db_handle(storage: &Arc<StorageRuntime>, password: Option<&str>) -> Result<String, String> {
    let db_path = main_db_path(&storage.user_data_dir);
    let handle_id = storage
        .registry
        .open(&db_path, password)
        .map_err(|e| format!("failed to open main db: {e}"))?;
    let managed = storage.registry.get(&handle_id)?;
    let conn = managed.conn.lock().map_err(|_| "main db lock poisoned")?;
    ensure_core_schema(&conn)?;
    Ok(handle_id)
}

/// Executes a closure with exclusive access to the main SQLite connection.
pub fn with_main_db<T, F>(storage: &Arc<StorageRuntime>, handle_id: &str, f: F) -> Result<T, String>
where
    F: FnOnce(&Connection) -> Result<T, String>,
{
    let managed = storage.registry.get(handle_id)?;
    let conn = managed.conn.lock().map_err(|_| "main db lock poisoned")?;
    f(&conn)
}

pub fn get_app_setting(conn: &Connection, key: &str) -> Option<Value> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    raw.and_then(|s| serde_json::from_str(&s).ok())
}

pub fn set_app_setting(conn: &Connection, key: &str, value: &Value, sensitive: bool) -> Result<(), String> {
    let encoded = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    conn.execute(
        "INSERT INTO app_settings (key, value_json, sensitive, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET
           value_json = excluded.value_json,
           sensitive = excluded.sensitive,
           updated_at = excluded.updated_at",
        params![key, encoded, if sensitive { 1 } else { 0 }, now_ms()],
    )
    .map_err(|e| format!("failed setting app_settings[{key}]: {e}"))?;
    Ok(())
}

pub fn delete_app_setting(conn: &Connection, key: &str) -> Result<(), String> {
    conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])
        .map_err(|e| format!("failed deleting app_settings[{key}]: {e}"))?;
    Ok(())
}

pub fn get_or_create_device_id(conn: &Connection) -> String {
    if let Some(existing) = get_app_setting(conn, "sync.deviceId").and_then(|v| v.as_str().map(String::from)) {
        if !existing.trim().is_empty() {
            return existing;
        }
    }
    let id = format!("dc-{}", uuid::Uuid::new_v4());
    let _ = set_app_setting(conn, "sync.deviceId", &json!(id), false);
    id
}

/// Idempotent full DeepChat schema DDL matching Electron 1.2.x & Headless Core (`schemaCatalog.ts`).
pub fn ensure_core_schema(conn: &Connection) -> Result<(), String> {
    let ddl = r#"
        CREATE TABLE IF NOT EXISTS app_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            sensitive INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS config_migrations (
            id TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS settings_activity (
            id TEXT PRIMARY KEY,
            category TEXT NOT NULL,
            action TEXT NOT NULL,
            summary TEXT NOT NULL,
            details_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS legacy_import_status (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS providers (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            api_type TEXT NOT NULL,
            api_key TEXT NOT NULL DEFAULT '',
            base_url TEXT NOT NULL DEFAULT '',
            enabled INTEGER NOT NULL DEFAULT 0,
            custom INTEGER NOT NULL DEFAULT 0,
            capability_provider_id TEXT,
            sort_order INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER,
            provider_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_providers_sort_order ON providers(sort_order);

        CREATE TABLE IF NOT EXISTS provider_models (
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            source TEXT NOT NULL DEFAULT 'provider',
            name TEXT NOT NULL,
            group_name TEXT NOT NULL DEFAULT 'default',
            sort_order INTEGER NOT NULL DEFAULT 0,
            model_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (provider_id, model_id, source)
        );
        CREATE INDEX IF NOT EXISTS idx_provider_models_provider ON provider_models(provider_id, sort_order);

        CREATE TABLE IF NOT EXISTS model_configs (
            cache_key TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            source TEXT,
            config_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS model_status (
            status_key TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS provider_catalog_state (
            provider_id TEXT PRIMARY KEY,
            revision INTEGER NOT NULL DEFAULT 0,
            fetched_at INTEGER,
            source TEXT,
            last_refresh_reason TEXT,
            last_error_code TEXT,
            last_error_at INTEGER,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agents (
            id TEXT PRIMARY KEY,
            agent_type TEXT NOT NULL DEFAULT 'deepchat',
            source TEXT NOT NULL DEFAULT 'builtin',
            name TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            protected INTEGER NOT NULL DEFAULT 0,
            description TEXT,
            icon TEXT,
            avatar_json TEXT,
            config_json TEXT NOT NULL DEFAULT '{}',
            state_json TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agent_catalog_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_projects (
            path TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            icon TEXT,
            last_accessed_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_environments (
            path TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'active',
            sort_order INTEGER NOT NULL DEFAULT 0,
            session_count INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_environment_preferences (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_sessions (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            title TEXT NOT NULL,
            project_dir TEXT,
            is_pinned INTEGER DEFAULT 0,
            is_draft INTEGER NOT NULL DEFAULT 0,
            active_skills TEXT NOT NULL DEFAULT '[]',
            disabled_agent_tools TEXT NOT NULL DEFAULT '[]',
            subagent_enabled INTEGER NOT NULL DEFAULT 0,
            session_kind TEXT NOT NULL DEFAULT 'regular',
            parent_session_id TEXT,
            subagent_meta_json TEXT,
            orchestration_policy TEXT NOT NULL DEFAULT 'explicit',
            tool_mode_override TEXT,
            revision INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_new_sessions_agent ON new_sessions(agent_id);
        CREATE INDEX IF NOT EXISTS idx_new_sessions_updated ON new_sessions(updated_at DESC);

        CREATE TABLE IF NOT EXISTS deepchat_sessions (
            id TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            permission_mode TEXT NOT NULL DEFAULT 'full_access',
            system_prompt TEXT,
            temperature REAL,
            top_p REAL,
            context_length INTEGER,
            max_tokens INTEGER,
            thinking_budget INTEGER,
            reasoning_effort TEXT,
            reasoning_visibility TEXT,
            verbosity TEXT,
            summary_text TEXT,
            summary_cursor_order_seq INTEGER DEFAULT 1,
            summary_updated_at INTEGER,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS deepchat_messages (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            order_seq INTEGER NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            status TEXT DEFAULT 'pending',
            is_context_edge INTEGER DEFAULT 0,
            metadata TEXT DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_deepchat_messages_session ON deepchat_messages(session_id, order_seq);

        CREATE TABLE IF NOT EXISTS deepchat_assistant_blocks (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            order_index INTEGER NOT NULL,
            block_type TEXT NOT NULL,
            content TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'success',
            extra_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_assistant_blocks_msg ON deepchat_assistant_blocks(message_id, order_index);

        CREATE TABLE IF NOT EXISTS deepchat_message_traces (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            endpoint TEXT NOT NULL DEFAULT '',
            headers_json TEXT NOT NULL DEFAULT '{}',
            body_json TEXT NOT NULL DEFAULT '{}',
            truncated INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_message_traces_msg ON deepchat_message_traces(message_id);

        CREATE TABLE IF NOT EXISTS deepchat_message_search_results (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            results_json TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS deepchat_pending_inputs (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            mode TEXT NOT NULL DEFAULT 'queue',
            state TEXT NOT NULL DEFAULT 'pending',
            payload_json TEXT NOT NULL,
            queue_order INTEGER NOT NULL DEFAULT 0,
            claimed_at INTEGER,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_pending_inputs_session ON deepchat_pending_inputs(session_id, queue_order);

        CREATE TABLE IF NOT EXISTS deepchat_usage_stats (
            usage_id TEXT PRIMARY KEY,
            message_id TEXT,
            usage_category TEXT NOT NULL DEFAULT 'chat',
            compaction_attempt_id TEXT,
            provider_call_id TEXT,
            provider_call_seq INTEGER,
            session_id TEXT NOT NULL,
            usage_date TEXT NOT NULL,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            total_tokens INTEGER NOT NULL DEFAULT 0,
            cached_input_tokens INTEGER NOT NULL DEFAULT 0,
            cache_write_input_tokens INTEGER NOT NULL DEFAULT 0,
            source TEXT NOT NULL DEFAULT 'live',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_usage_stats_date ON deepchat_usage_stats(usage_date);

        CREATE TABLE IF NOT EXISTS deepchat_tape_entries (
            session_id TEXT NOT NULL,
            entry_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            name TEXT,
            source_type TEXT,
            source_id TEXT,
            source_seq INTEGER,
            provenance_key TEXT,
            payload_json TEXT NOT NULL DEFAULT '{}',
            meta_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            PRIMARY KEY (session_id, entry_id)
        );
        CREATE INDEX IF NOT EXISTS idx_tape_entries_session ON deepchat_tape_entries(session_id, entry_id);

        CREATE TABLE IF NOT EXISTS deepchat_session_metadata (
            session_id TEXT PRIMARY KEY,
            metadata_json TEXT NOT NULL DEFAULT '{}',
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS live_delegations (
            id TEXT PRIMARY KEY,
            parent_session_id TEXT NOT NULL,
            child_session_id TEXT,
            target_agent_id TEXT,
            title TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'running',
            contract_json TEXT NOT NULL DEFAULT '{}',
            result_json TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_live_delegations_parent ON live_delegations(parent_session_id, updated_at DESC);

        CREATE TABLE IF NOT EXISTS live_delegation_turns (
            id TEXT PRIMARY KEY,
            delegation_id TEXT NOT NULL,
            turn_index INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'running',
            payload_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS live_delegation_events (
            id TEXT PRIMARY KEY,
            delegation_id TEXT NOT NULL,
            event_type TEXT NOT NULL,
            payload_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agent_memory (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            user_scope TEXT,
            scope_type TEXT NOT NULL DEFAULT 'agent',
            scope_id TEXT,
            kind TEXT NOT NULL DEFAULT 'fact',
            category TEXT,
            content TEXT NOT NULL,
            importance REAL NOT NULL DEFAULT 0.5,
            status TEXT NOT NULL DEFAULT 'active',
            lifecycle_state TEXT NOT NULL DEFAULT 'active',
            embedding_state TEXT NOT NULL DEFAULT 'pending',
            source_session TEXT,
            source_entry_ids TEXT,
            superseded_by TEXT,
            confidence REAL,
            temporal_kind TEXT NOT NULL DEFAULT 'atemporal',
            valid_from INTEGER,
            valid_until INTEGER,
            temporal_confidence REAL,
            temporal_precision TEXT,
            temporal_timezone TEXT,
            conflict_state TEXT,
            conflict_with TEXT,
            persona_state TEXT,
            is_anchor INTEGER NOT NULL DEFAULT 0,
            provenance_key TEXT,
            created_at INTEGER NOT NULL,
            last_accessed INTEGER,
            access_count INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_agent_memory_agent_created ON agent_memory(agent_id, status, created_at DESC);

        CREATE VIRTUAL TABLE IF NOT EXISTS agent_memory_fts USING fts5(
            memory_id UNINDEXED,
            agent_scope,
            content,
            tokenize='unicode61'
        );

        CREATE TABLE IF NOT EXISTS agent_memory_tombstones (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            scope_type TEXT NOT NULL DEFAULT 'agent',
            scope_id TEXT,
            identity_hash TEXT NOT NULL,
            reason TEXT NOT NULL DEFAULT 'deleted',
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_memory_tombstones_hash ON agent_memory_tombstones(agent_id, identity_hash);

        CREATE TABLE IF NOT EXISTS agent_memory_audit (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            actor_type TEXT NOT NULL DEFAULT 'system',
            action TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'succeeded',
            memory_id TEXT,
            detail_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_memory_audit_agent ON agent_memory_audit(agent_id, created_at DESC);

        CREATE TABLE IF NOT EXISTS agent_memory_directive (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            topic TEXT NOT NULL,
            content TEXT NOT NULL,
            source TEXT NOT NULL DEFAULT 'user',
            status TEXT NOT NULL DEFAULT 'active',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mcp_servers (
            name TEXT PRIMARY KEY,
            config_json TEXT NOT NULL,
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mcp_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS cron_jobs (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT,
            enabled INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'disabled',
            cron_expr TEXT NOT NULL DEFAULT '',
            timezone TEXT NOT NULL DEFAULT 'UTC',
            agent_id TEXT,
            next_run_at INTEGER,
            misfire_policy TEXT NOT NULL DEFAULT 'skip',
            max_catch_up_runs INTEGER,
            schedule_error TEXT,
            task_prompt TEXT NOT NULL DEFAULT '',
            task_system_instruction TEXT,
            task_output_mode TEXT NOT NULL DEFAULT 'final_message',
            model_policy TEXT NOT NULL DEFAULT 'follow_agent',
            tool_policy TEXT NOT NULL DEFAULT 'follow_agent',
            permission_policy TEXT NOT NULL DEFAULT 'follow_agent',
            session_mode TEXT NOT NULL DEFAULT 'new_session',
            reuse_session_id TEXT,
            runtime_json TEXT NOT NULL DEFAULT '{}',
            agent_snapshot_json TEXT,
            delivery_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS cron_job_runs (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            session_id TEXT,
            scheduled_at INTEGER NOT NULL DEFAULT 0,
            queued_at INTEGER NOT NULL DEFAULT 0,
            started_at INTEGER,
            completed_at INTEGER,
            status TEXT NOT NULL DEFAULT 'queued',
            reason TEXT NOT NULL DEFAULT 'scheduled',
            output_message_id TEXT,
            output_preview TEXT,
            error TEXT,
            claimed_at INTEGER,
            claim_owner TEXT,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_cron_runs_job_started ON cron_job_runs(job_id, created_at DESC);

        CREATE TABLE IF NOT EXISTS cron_job_deliveries (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            run_id TEXT NOT NULL,
            target_type TEXT NOT NULL DEFAULT 'remote',
            target_json TEXT NOT NULL DEFAULT '{}',
            status TEXT NOT NULL DEFAULT 'sent',
            remote_message_id TEXT,
            error TEXT,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS acp_sessions (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            workdir TEXT,
            remote_session_id TEXT,
            fingerprint TEXT,
            status TEXT NOT NULL DEFAULT 'idle',
            config_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS acp_turns (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            prompt TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'completed',
            response_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_tombstones (
            entity_type TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            device_id TEXT NOT NULL,
            deleted_at INTEGER NOT NULL,
            PRIMARY KEY (entity_type, entity_id)
        );

        CREATE TABLE IF NOT EXISTS sync_host_devices (
            device_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            token_hash TEXT NOT NULL,
            writable INTEGER NOT NULL DEFAULT 0,
            revoked INTEGER NOT NULL DEFAULT 0,
            last_seen_at INTEGER,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_host_audit (
            id TEXT PRIMARY KEY,
            device_id TEXT,
            action TEXT NOT NULL,
            status TEXT NOT NULL,
            detail TEXT,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS oauth_sessions (
            provider_id TEXT PRIMARY KEY,
            state TEXT NOT NULL,
            encrypted_tokens TEXT NOT NULL DEFAULT '',
            metadata_json TEXT NOT NULL DEFAULT '{}',
            expires_at INTEGER,
            updated_at INTEGER NOT NULL
        );
        "#;

    for raw_stmt in ddl.split(';') {
        let stmt = raw_stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        let upper = stmt.to_ascii_uppercase();
        if upper.starts_with("CREATE INDEX") {
            // Optional performance indexes must not fail when opening a legacy Electron 1.2.x DB
            // whose table uses slightly different column names.
            let _ = conn.execute_batch(&format!("{stmt};"));
        } else {
            conn.execute_batch(&format!("{stmt};"))
                .map_err(|e| format!("failed ensuring core schema ({e}): {stmt}"))?;
        }
    }

    // Seed built-in default DeepChat agent if none exists.
    let now = now_ms();
    let _ = conn.execute(
        "INSERT OR IGNORE INTO agents (id, agent_type, source, name, enabled, protected, description, icon, config_json, created_at, updated_at)
         VALUES ('deepchat', 'deepchat', 'builtin', 'DeepChat', 1, 1, 'Default DeepChat assistant', 'bot', '{}', ?1, ?1)",
        params![now],
    );
    Ok(())
}
