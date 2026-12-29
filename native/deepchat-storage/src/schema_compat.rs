use crate::connection::open_sqlite_connection;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSchemaIssue {
    pub kind: String,
    pub table: String,
    pub name: String,
    pub repairable: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSchemaDiagnosis {
    pub checked_at: u64,
    pub is_healthy: bool,
    pub issues: Vec<DatabaseSchemaIssue>,
    pub repairable_issues: Vec<DatabaseSchemaIssue>,
    pub manual_issues: Vec<DatabaseSchemaIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaRepairReport {
    pub started_at: u64,
    pub finished_at: u64,
    pub status: String,
    pub backup_path: Option<String>,
    pub diagnosis_before_repair: DatabaseSchemaDiagnosis,
    pub diagnosis_after_repair: DatabaseSchemaDiagnosis,
    pub repaired_issues: Vec<DatabaseSchemaIssue>,
    pub remaining_issues: Vec<DatabaseSchemaIssue>,
}

struct ColumnSpec {
    name: &'static str,
    declared_type: &'static str,
    add_column_sql: Option<&'static str>,
    check_type: bool,
}

struct IndexSpec {
    name: &'static str,
    create_sql: &'static str,
}

struct TableSpec {
    name: &'static str,
    create_sql: &'static str,
    columns: &'static [ColumnSpec],
    indexes: &'static [IndexSpec],
}

const fn col(name: &'static str, declared_type: &'static str) -> ColumnSpec {
    ColumnSpec {
        name,
        declared_type,
        add_column_sql: None,
        check_type: false,
    }
}

const fn col_add(
    name: &'static str,
    declared_type: &'static str,
    add_column_sql: &'static str,
    check_type: bool,
) -> ColumnSpec {
    ColumnSpec {
        name,
        declared_type,
        add_column_sql: Some(add_column_sql),
        check_type,
    }
}

const fn col_typed(name: &'static str, declared_type: &'static str) -> ColumnSpec {
    ColumnSpec {
        name,
        declared_type,
        add_column_sql: None,
        check_type: true,
    }
}

const SCHEMA_CATALOG: &[TableSpec] = &[
    TableSpec {
        name: "app_settings",
        create_sql: "CREATE TABLE IF NOT EXISTS app_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            sensitive INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("key", "TEXT"),
            col("value_json", "TEXT"),
            col_add("sensitive", "INTEGER", "ALTER TABLE app_settings ADD COLUMN sensitive INTEGER NOT NULL DEFAULT 0;", false),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "config_migrations",
        create_sql: "CREATE TABLE IF NOT EXISTS config_migrations (
            id TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
        columns: &[col("id", "TEXT"), col("applied_at", "INTEGER")],
        indexes: &[],
    },
    TableSpec {
        name: "settings_activity",
        create_sql: "CREATE TABLE IF NOT EXISTS settings_activity (
            id TEXT PRIMARY KEY,
            category TEXT NOT NULL,
            action TEXT NOT NULL,
            target_type TEXT NOT NULL,
            target_id TEXT,
            target_label TEXT NOT NULL DEFAULT '',
            route_name TEXT,
            route_params_json TEXT NOT NULL DEFAULT '{}',
            summary_key TEXT NOT NULL,
            summary_params_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("category", "TEXT"),
            col("action", "TEXT"),
            col("target_type", "TEXT"),
            col("target_id", "TEXT"),
            col_add("target_label", "TEXT", "ALTER TABLE settings_activity ADD COLUMN target_label TEXT NOT NULL DEFAULT '';", false),
            col_add("route_name", "TEXT", "ALTER TABLE settings_activity ADD COLUMN route_name TEXT;", false),
            col_add("route_params_json", "TEXT", "ALTER TABLE settings_activity ADD COLUMN route_params_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("summary_key", "TEXT", "ALTER TABLE settings_activity ADD COLUMN summary_key TEXT NOT NULL DEFAULT '';", false),
            col_add("summary_params_json", "TEXT", "ALTER TABLE settings_activity ADD COLUMN summary_params_json TEXT NOT NULL DEFAULT '{}';", false),
            col("created_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "legacy_import_status",
        create_sql: "CREATE TABLE IF NOT EXISTS legacy_import_status (
            import_key TEXT PRIMARY KEY,
            status TEXT NOT NULL CHECK(status IN ('idle', 'running', 'completed', 'failed', 'skipped')),
            source_db_path TEXT NOT NULL,
            started_at INTEGER DEFAULT NULL,
            finished_at INTEGER DEFAULT NULL,
            imported_sessions INTEGER NOT NULL DEFAULT 0,
            imported_messages INTEGER NOT NULL DEFAULT 0,
            imported_search_results INTEGER NOT NULL DEFAULT 0,
            error TEXT DEFAULT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("import_key", "TEXT"),
            col("status", "TEXT"),
            col("source_db_path", "TEXT"),
            col_add("started_at", "INTEGER", "ALTER TABLE legacy_import_status ADD COLUMN started_at INTEGER DEFAULT NULL;", false),
            col_add("finished_at", "INTEGER", "ALTER TABLE legacy_import_status ADD COLUMN finished_at INTEGER DEFAULT NULL;", false),
            col("imported_sessions", "INTEGER"),
            col("imported_messages", "INTEGER"),
            col("imported_search_results", "INTEGER"),
            col_add("error", "TEXT", "ALTER TABLE legacy_import_status ADD COLUMN error TEXT DEFAULT NULL;", false),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "providers",
        create_sql: "CREATE TABLE IF NOT EXISTS providers (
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
        );",
        columns: &[
            col("id", "TEXT"),
            col("name", "TEXT"),
            col("api_type", "TEXT"),
            col("api_key", "TEXT"),
            col("base_url", "TEXT"),
            col("enabled", "INTEGER"),
            col("custom", "INTEGER"),
            col_add("capability_provider_id", "TEXT", "ALTER TABLE providers ADD COLUMN capability_provider_id TEXT;", false),
            col_add("sort_order", "INTEGER", "ALTER TABLE providers ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;", false),
            col_add("last_used_at", "INTEGER", "ALTER TABLE providers ADD COLUMN last_used_at INTEGER;", false),
            col_add("provider_json", "TEXT", "ALTER TABLE providers ADD COLUMN provider_json TEXT NOT NULL DEFAULT '{}';", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_providers_sort_order",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_providers_sort_order ON providers(sort_order);",
        }],
    },
    TableSpec {
        name: "provider_models",
        create_sql: "CREATE TABLE IF NOT EXISTS provider_models (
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
        );",
        columns: &[
            col("provider_id", "TEXT"),
            col("model_id", "TEXT"),
            col("source", "TEXT"),
            col("name", "TEXT"),
            col("group_name", "TEXT"),
            col("sort_order", "INTEGER"),
            col("model_json", "TEXT"),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_provider_models_provider",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_provider_models_provider ON provider_models(provider_id, sort_order);",
        }],
    },
    TableSpec {
        name: "model_configs",
        create_sql: "CREATE TABLE IF NOT EXISTS model_configs (
            cache_key TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            source TEXT,
            config_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("cache_key", "TEXT"),
            col("provider_id", "TEXT"),
            col("model_id", "TEXT"),
            col_add("source", "TEXT", "ALTER TABLE model_configs ADD COLUMN source TEXT;", false),
            col("config_json", "TEXT"),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "model_status",
        create_sql: "CREATE TABLE IF NOT EXISTS model_status (
            status_key TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("status_key", "TEXT"),
            col("provider_id", "TEXT"),
            col("model_id", "TEXT"),
            col("enabled", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "provider_catalog_state",
        create_sql: "CREATE TABLE IF NOT EXISTS provider_catalog_state (
            provider_id TEXT PRIMARY KEY,
            revision INTEGER NOT NULL DEFAULT 0,
            fetched_at INTEGER,
            source TEXT,
            last_refresh_reason TEXT,
            last_error_code TEXT,
            last_error_at INTEGER,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("provider_id", "TEXT"),
            col_add("revision", "INTEGER", "ALTER TABLE provider_catalog_state ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;", true),
            col_add("fetched_at", "INTEGER", "ALTER TABLE provider_catalog_state ADD COLUMN fetched_at INTEGER;", false),
            col_add("source", "TEXT", "ALTER TABLE provider_catalog_state ADD COLUMN source TEXT;", false),
            col_add("last_refresh_reason", "TEXT", "ALTER TABLE provider_catalog_state ADD COLUMN last_refresh_reason TEXT;", false),
            col_add("last_error_code", "TEXT", "ALTER TABLE provider_catalog_state ADD COLUMN last_error_code TEXT;", false),
            col_add("last_error_at", "INTEGER", "ALTER TABLE provider_catalog_state ADD COLUMN last_error_at INTEGER;", false),
            col_typed("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "agents",
        create_sql: "CREATE TABLE IF NOT EXISTS agents (
            id TEXT PRIMARY KEY,
            agent_type TEXT NOT NULL DEFAULT 'deepchat',
            source TEXT NOT NULL DEFAULT 'builtin',
            name TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            protected INTEGER NOT NULL DEFAULT 0,
            description TEXT,
            icon TEXT,
            avatar_json TEXT,
            config_json TEXT,
            state_json TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("agent_type", "TEXT"),
            col_add("source", "TEXT", "ALTER TABLE agents ADD COLUMN source TEXT NOT NULL DEFAULT 'builtin';", false),
            col("name", "TEXT"),
            col("enabled", "INTEGER"),
            col("protected", "INTEGER"),
            col_add("description", "TEXT", "ALTER TABLE agents ADD COLUMN description TEXT;", false),
            col_add("icon", "TEXT", "ALTER TABLE agents ADD COLUMN icon TEXT;", false),
            col_add("avatar_json", "TEXT", "ALTER TABLE agents ADD COLUMN avatar_json TEXT;", false),
            col_add("config_json", "TEXT", "ALTER TABLE agents ADD COLUMN config_json TEXT;", false),
            col_add("state_json", "TEXT", "ALTER TABLE agents ADD COLUMN state_json TEXT;", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "agent_catalog_settings",
        create_sql: "CREATE TABLE IF NOT EXISTS agent_catalog_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("key", "TEXT"),
            col("value_json", "TEXT"),
            col_typed("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "new_projects",
        create_sql: "CREATE TABLE IF NOT EXISTS new_projects (
            path TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            icon TEXT,
            last_accessed_at INTEGER NOT NULL
        );",
        columns: &[
            col("path", "TEXT"),
            col("name", "TEXT"),
            col_add("icon", "TEXT", "ALTER TABLE new_projects ADD COLUMN icon TEXT;", false),
            col("last_accessed_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "new_environments",
        create_sql: "CREATE TABLE IF NOT EXISTS new_environments (
            path TEXT PRIMARY KEY,
            session_count INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER NOT NULL
        );",
        columns: &[
            col("path", "TEXT"),
            col("session_count", "INTEGER"),
            col("last_used_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "new_environment_preferences",
        create_sql: "CREATE TABLE IF NOT EXISTS new_environment_preferences (
            path TEXT PRIMARY KEY,
            status TEXT NOT NULL DEFAULT 'active'
              CHECK (status IN ('active', 'archived', 'removed')),
            sort_order INTEGER NOT NULL DEFAULT 2147483647,
            archived_at INTEGER,
            removed_at INTEGER,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("path", "TEXT"),
            col("status", "TEXT"),
            col("sort_order", "INTEGER"),
            col_add("archived_at", "INTEGER", "ALTER TABLE new_environment_preferences ADD COLUMN archived_at INTEGER;", false),
            col_add("removed_at", "INTEGER", "ALTER TABLE new_environment_preferences ADD COLUMN removed_at INTEGER;", false),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "new_sessions",
        create_sql: "CREATE TABLE IF NOT EXISTS new_sessions (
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
        );",
        columns: &[
            col("id", "TEXT"),
            col("agent_id", "TEXT"),
            col("title", "TEXT"),
            col("project_dir", "TEXT"),
            col("is_pinned", "INTEGER"),
            col_add("is_draft", "INTEGER", "ALTER TABLE new_sessions ADD COLUMN is_draft INTEGER NOT NULL DEFAULT 0;", false),
            col_add("active_skills", "TEXT", "ALTER TABLE new_sessions ADD COLUMN active_skills TEXT NOT NULL DEFAULT '[]';", false),
            col_add("disabled_agent_tools", "TEXT", "ALTER TABLE new_sessions ADD COLUMN disabled_agent_tools TEXT NOT NULL DEFAULT '[]';", false),
            col_add("subagent_enabled", "INTEGER", "ALTER TABLE new_sessions ADD COLUMN subagent_enabled INTEGER NOT NULL DEFAULT 0;", true),
            col_add("session_kind", "TEXT", "ALTER TABLE new_sessions ADD COLUMN session_kind TEXT NOT NULL DEFAULT 'regular';", true),
            col_add("parent_session_id", "TEXT", "ALTER TABLE new_sessions ADD COLUMN parent_session_id TEXT;", false),
            col_add("subagent_meta_json", "TEXT", "ALTER TABLE new_sessions ADD COLUMN subagent_meta_json TEXT;", false),
            col_add("orchestration_policy", "TEXT", "ALTER TABLE new_sessions ADD COLUMN orchestration_policy TEXT NOT NULL DEFAULT 'explicit';", true),
            col_add("tool_mode_override", "TEXT", "ALTER TABLE new_sessions ADD COLUMN tool_mode_override TEXT;", true),
            col_add("revision", "INTEGER", "ALTER TABLE new_sessions ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;", true),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[
            IndexSpec {
                name: "idx_new_sessions_agent",
                create_sql: "CREATE INDEX IF NOT EXISTS idx_new_sessions_agent ON new_sessions(agent_id);",
            },
            IndexSpec {
                name: "idx_new_sessions_updated",
                create_sql: "CREATE INDEX IF NOT EXISTS idx_new_sessions_updated ON new_sessions(updated_at DESC);",
            },
        ],
    },
    TableSpec {
        name: "session_reference_epochs",
        create_sql: "CREATE TABLE IF NOT EXISTS session_reference_epochs (
            session_id TEXT PRIMARY KEY,
            epoch TEXT NOT NULL
        );",
        columns: &[col("session_id", "TEXT"), col("epoch", "TEXT")],
        indexes: &[],
    },
    TableSpec {
        name: "deepchat_sessions",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_sessions (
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
            summary_cursor_order_seq INTEGER NOT NULL DEFAULT 1,
            summary_updated_at INTEGER,
            summary_verified INTEGER NOT NULL DEFAULT 0,
            timeout_ms INTEGER,
            force_interleaved_thinking_compat INTEGER,
            image_generation_options_json TEXT,
            video_generation_options_json TEXT,
            memory_cursor_order_seq INTEGER
        );",
        columns: &[
            col("id", "TEXT"),
            col("provider_id", "TEXT"),
            col("model_id", "TEXT"),
            col("permission_mode", "TEXT"),
            col_add("system_prompt", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN system_prompt TEXT;", false),
            col_add("temperature", "REAL", "ALTER TABLE deepchat_sessions ADD COLUMN temperature REAL;", false),
            col_add("top_p", "REAL", "ALTER TABLE deepchat_sessions ADD COLUMN top_p REAL;", false),
            col_add("context_length", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN context_length INTEGER;", false),
            col_add("max_tokens", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN max_tokens INTEGER;", false),
            col_add("thinking_budget", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN thinking_budget INTEGER;", false),
            col_add("reasoning_effort", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN reasoning_effort TEXT;", false),
            col_add("reasoning_visibility", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN reasoning_visibility TEXT;", true),
            col_add("verbosity", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN verbosity TEXT;", false),
            col_add("summary_text", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN summary_text TEXT;", false),
            col_add("summary_cursor_order_seq", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN summary_cursor_order_seq INTEGER NOT NULL DEFAULT 1;", true),
            col_add("summary_updated_at", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN summary_updated_at INTEGER;", false),
            col_add("summary_verified", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN summary_verified INTEGER NOT NULL DEFAULT 0;", true),
            col_add("timeout_ms", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN timeout_ms INTEGER;", false),
            col_add("force_interleaved_thinking_compat", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN force_interleaved_thinking_compat INTEGER;", true),
            col_add("image_generation_options_json", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN image_generation_options_json TEXT;", false),
            col_add("video_generation_options_json", "TEXT", "ALTER TABLE deepchat_sessions ADD COLUMN video_generation_options_json TEXT;", false),
            col_add("memory_cursor_order_seq", "INTEGER", "ALTER TABLE deepchat_sessions ADD COLUMN memory_cursor_order_seq INTEGER;", false),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "deepchat_messages",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_messages (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            order_seq INTEGER NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            status TEXT DEFAULT 'pending',
            is_context_edge INTEGER DEFAULT 0,
            metadata TEXT DEFAULT '{}',
            dim_context TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("session_id", "TEXT"),
            col("order_seq", "INTEGER"),
            col("role", "TEXT"),
            col("content", "TEXT"),
            col("status", "TEXT"),
            col("is_context_edge", "INTEGER"),
            col("metadata", "TEXT"),
            col_add("dim_context", "TEXT", "ALTER TABLE deepchat_messages ADD COLUMN dim_context TEXT;", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_deepchat_messages_session",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_deepchat_messages_session ON deepchat_messages(session_id, order_seq);",
        }],
    },
    TableSpec {
        name: "deepchat_skill_drafts",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_skill_drafts (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            files TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("message_id", "TEXT"),
            col_typed("revision", "INTEGER"),
            col("files", "TEXT"),
            col_typed("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_skill_draft_message",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_skill_draft_message ON deepchat_skill_drafts(message_id);",
        }],
    },
    TableSpec {
        name: "deepchat_dim_sessions",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_dim_sessions (
            session_id TEXT PRIMARY KEY,
            dim_id TEXT NOT NULL UNIQUE,
            config TEXT NOT NULL,
            through_order INTEGER NOT NULL DEFAULT 0,
            head INTEGER NOT NULL DEFAULT 0,
            invalidated INTEGER NOT NULL DEFAULT 0,
            open_run TEXT
        );",
        columns: &[
            col("session_id", "TEXT"),
            col("dim_id", "TEXT"),
            col("config", "TEXT"),
            col_add("through_order", "INTEGER", "ALTER TABLE deepchat_dim_sessions ADD COLUMN through_order INTEGER NOT NULL DEFAULT 0;", true),
            col_add("head", "INTEGER", "ALTER TABLE deepchat_dim_sessions ADD COLUMN head INTEGER NOT NULL DEFAULT 0;", true),
            col_add("invalidated", "INTEGER", "ALTER TABLE deepchat_dim_sessions ADD COLUMN invalidated INTEGER NOT NULL DEFAULT 0;", true),
            col_add("open_run", "TEXT", "ALTER TABLE deepchat_dim_sessions ADD COLUMN open_run TEXT;", false),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "deepchat_dim_events",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_dim_events (
            dim_id TEXT NOT NULL,
            branch TEXT NOT NULL,
            sequence INTEGER NOT NULL,
            event_id TEXT NOT NULL,
            run_id TEXT,
            input_order INTEGER,
            request_base TEXT,
            record BLOB NOT NULL,
            PRIMARY KEY(dim_id, branch, sequence),
            UNIQUE(dim_id, branch, event_id)
        ) WITHOUT ROWID;",
        columns: &[
            col("dim_id", "TEXT"),
            col("branch", "TEXT"),
            col_typed("sequence", "INTEGER"),
            col("event_id", "TEXT"),
            col_add("run_id", "TEXT", "ALTER TABLE deepchat_dim_events ADD COLUMN run_id TEXT;", false),
            col_add("input_order", "INTEGER", "ALTER TABLE deepchat_dim_events ADD COLUMN input_order INTEGER;", false),
            col_add("request_base", "TEXT", "ALTER TABLE deepchat_dim_events ADD COLUMN request_base TEXT;", false),
            col_typed("record", "BLOB"),
        ],
        indexes: &[IndexSpec {
            name: "idx_dim_run",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_dim_run ON deepchat_dim_events(dim_id, run_id);",
        }],
    },
    TableSpec {
        name: "deepchat_assistant_blocks",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_assistant_blocks (
            message_id TEXT NOT NULL,
            block_index INTEGER NOT NULL,
            block_type TEXT NOT NULL,
            status TEXT NOT NULL,
            text_content TEXT,
            tool_call_id TEXT,
            tool_name TEXT,
            tool_params TEXT,
            tool_response TEXT,
            action_type TEXT,
            image_mime_type TEXT,
            reasoning_start_at INTEGER,
            reasoning_end_at INTEGER,
            extra_json TEXT,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (message_id, block_index)
        );",
        columns: &[
            col("message_id", "TEXT"),
            col("block_index", "INTEGER"),
            col("block_type", "TEXT"),
            col("status", "TEXT"),
            col_add("text_content", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN text_content TEXT;", false),
            col_add("tool_call_id", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN tool_call_id TEXT;", false),
            col_add("tool_name", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN tool_name TEXT;", false),
            col_add("tool_params", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN tool_params TEXT;", false),
            col_add("tool_response", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN tool_response TEXT;", false),
            col_add("action_type", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN action_type TEXT;", false),
            col_add("image_mime_type", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN image_mime_type TEXT;", false),
            col_add("reasoning_start_at", "INTEGER", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN reasoning_start_at INTEGER;", false),
            col_add("reasoning_end_at", "INTEGER", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN reasoning_end_at INTEGER;", false),
            col_add("extra_json", "TEXT", "ALTER TABLE deepchat_assistant_blocks ADD COLUMN extra_json TEXT;", false),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "deepchat_message_traces",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_message_traces (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            request_seq INTEGER NOT NULL DEFAULT 1,
            endpoint TEXT NOT NULL DEFAULT '',
            headers_json TEXT NOT NULL DEFAULT '{}',
            body_json TEXT NOT NULL DEFAULT '{}',
            truncated INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            logical_round INTEGER,
            physical_attempt INTEGER
        );",
        columns: &[
            col("id", "TEXT"),
            col("message_id", "TEXT"),
            col("session_id", "TEXT"),
            col_add("provider_id", "TEXT", "ALTER TABLE deepchat_message_traces ADD COLUMN provider_id TEXT NOT NULL DEFAULT '';", false),
            col_add("model_id", "TEXT", "ALTER TABLE deepchat_message_traces ADD COLUMN model_id TEXT NOT NULL DEFAULT '';", false),
            col_add("request_seq", "INTEGER", "ALTER TABLE deepchat_message_traces ADD COLUMN request_seq INTEGER NOT NULL DEFAULT 1;", false),
            col_add("endpoint", "TEXT", "ALTER TABLE deepchat_message_traces ADD COLUMN endpoint TEXT NOT NULL DEFAULT '';", false),
            col_add("headers_json", "TEXT", "ALTER TABLE deepchat_message_traces ADD COLUMN headers_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("body_json", "TEXT", "ALTER TABLE deepchat_message_traces ADD COLUMN body_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("truncated", "INTEGER", "ALTER TABLE deepchat_message_traces ADD COLUMN truncated INTEGER NOT NULL DEFAULT 0;", false),
            col_add("logical_round", "INTEGER", "ALTER TABLE deepchat_message_traces ADD COLUMN logical_round INTEGER;", false),
            col_add("physical_attempt", "INTEGER", "ALTER TABLE deepchat_message_traces ADD COLUMN physical_attempt INTEGER;", false),
            col("created_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_message_traces_msg",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_message_traces_msg ON deepchat_message_traces(message_id);",
        }],
    },
    TableSpec {
        name: "deepchat_message_search_results",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_message_search_results (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            results_json TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("message_id", "TEXT"),
            col("session_id", "TEXT"),
            col_add("results_json", "TEXT", "ALTER TABLE deepchat_message_search_results ADD COLUMN results_json TEXT NOT NULL DEFAULT '[]';", false),
            col("created_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "deepchat_pending_inputs",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_pending_inputs (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            mode TEXT NOT NULL DEFAULT 'queue',
            state TEXT NOT NULL DEFAULT 'pending',
            payload_json TEXT NOT NULL,
            queue_order INTEGER,
            claimed_at INTEGER,
            consumed_at INTEGER,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            blocking_json TEXT,
            message_ids_json TEXT NOT NULL DEFAULT '[]',
            assistant_message_id TEXT,
            retry_required_at INTEGER
        );",
        columns: &[
            col("id", "TEXT"),
            col("session_id", "TEXT"),
            col("mode", "TEXT"),
            col("state", "TEXT"),
            col("payload_json", "TEXT"),
            col_add("queue_order", "INTEGER", "ALTER TABLE deepchat_pending_inputs ADD COLUMN queue_order INTEGER;", false),
            col_add("claimed_at", "INTEGER", "ALTER TABLE deepchat_pending_inputs ADD COLUMN claimed_at INTEGER;", false),
            col_add("consumed_at", "INTEGER", "ALTER TABLE deepchat_pending_inputs ADD COLUMN consumed_at INTEGER;", false),
            col_add("blocking_json", "TEXT", "ALTER TABLE deepchat_pending_inputs ADD COLUMN blocking_json TEXT;", true),
            col_add("message_ids_json", "TEXT", "ALTER TABLE deepchat_pending_inputs ADD COLUMN message_ids_json TEXT NOT NULL DEFAULT '[]';", true),
            col_add("assistant_message_id", "TEXT", "ALTER TABLE deepchat_pending_inputs ADD COLUMN assistant_message_id TEXT;", true),
            col_add("retry_required_at", "INTEGER", "ALTER TABLE deepchat_pending_inputs ADD COLUMN retry_required_at INTEGER;", true),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_pending_inputs_session",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_pending_inputs_session ON deepchat_pending_inputs(session_id, queue_order);",
        }],
    },
    TableSpec {
        name: "deepchat_usage_stats",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_usage_stats (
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
            input_tokens INTEGER,
            output_tokens INTEGER,
            total_tokens INTEGER,
            cached_input_tokens INTEGER,
            cache_write_input_tokens INTEGER,
            source TEXT NOT NULL DEFAULT 'live',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("usage_id", "TEXT"),
            col_add("message_id", "TEXT", "ALTER TABLE deepchat_usage_stats ADD COLUMN message_id TEXT;", false),
            col_add("usage_category", "TEXT", "ALTER TABLE deepchat_usage_stats ADD COLUMN usage_category TEXT NOT NULL DEFAULT 'chat';", true),
            col_add("compaction_attempt_id", "TEXT", "ALTER TABLE deepchat_usage_stats ADD COLUMN compaction_attempt_id TEXT;", false),
            col_add("provider_call_id", "TEXT", "ALTER TABLE deepchat_usage_stats ADD COLUMN provider_call_id TEXT;", false),
            col_add("provider_call_seq", "INTEGER", "ALTER TABLE deepchat_usage_stats ADD COLUMN provider_call_seq INTEGER;", true),
            col("session_id", "TEXT"),
            col("usage_date", "TEXT"),
            col("provider_id", "TEXT"),
            col("model_id", "TEXT"),
            col_add("input_tokens", "INTEGER", "ALTER TABLE deepchat_usage_stats ADD COLUMN input_tokens INTEGER;", false),
            col_add("output_tokens", "INTEGER", "ALTER TABLE deepchat_usage_stats ADD COLUMN output_tokens INTEGER;", false),
            col_add("total_tokens", "INTEGER", "ALTER TABLE deepchat_usage_stats ADD COLUMN total_tokens INTEGER;", false),
            col_add("cached_input_tokens", "INTEGER", "ALTER TABLE deepchat_usage_stats ADD COLUMN cached_input_tokens INTEGER;", false),
            col_add("cache_write_input_tokens", "INTEGER", "ALTER TABLE deepchat_usage_stats ADD COLUMN cache_write_input_tokens INTEGER;", true),
            col_add("source", "TEXT", "ALTER TABLE deepchat_usage_stats ADD COLUMN source TEXT NOT NULL DEFAULT 'live';", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_usage_stats_date",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_usage_stats_date ON deepchat_usage_stats(usage_date);",
        }],
    },
    TableSpec {
        name: "deepchat_tape_entries",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_tape_entries (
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
        );",
        columns: &[
            col("session_id", "TEXT"),
            col("entry_id", "INTEGER"),
            col("kind", "TEXT"),
            col_add("name", "TEXT", "ALTER TABLE deepchat_tape_entries ADD COLUMN name TEXT;", false),
            col_add("source_type", "TEXT", "ALTER TABLE deepchat_tape_entries ADD COLUMN source_type TEXT;", false),
            col_add("source_id", "TEXT", "ALTER TABLE deepchat_tape_entries ADD COLUMN source_id TEXT;", false),
            col_add("source_seq", "INTEGER", "ALTER TABLE deepchat_tape_entries ADD COLUMN source_seq INTEGER;", false),
            col_add("provenance_key", "TEXT", "ALTER TABLE deepchat_tape_entries ADD COLUMN provenance_key TEXT;", false),
            col("payload_json", "TEXT"),
            col_add("meta_json", "TEXT", "ALTER TABLE deepchat_tape_entries ADD COLUMN meta_json TEXT NOT NULL DEFAULT '{}';", false),
            col("created_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_tape_entries_session",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_tape_entries_session ON deepchat_tape_entries(session_id, entry_id);",
        }],
    },
    TableSpec {
        name: "deepchat_session_metadata",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_session_metadata (
            session_id TEXT PRIMARY KEY,
            source TEXT NOT NULL DEFAULT 'manual',
            metadata_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );",
        columns: &[
            col("session_id", "TEXT"),
            col("source", "TEXT"),
            col("metadata_json", "TEXT"),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "deepchat_html_render_panels",
        create_sql: "CREATE TABLE IF NOT EXISTS deepchat_html_render_panels (
            panel_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            message_id TEXT,
            block_id TEXT,
            title TEXT NOT NULL,
            html TEXT NOT NULL,
            height INTEGER,
            sections_json TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("panel_id", "TEXT"),
            col("session_id", "TEXT"),
            col_add("message_id", "TEXT", "ALTER TABLE deepchat_html_render_panels ADD COLUMN message_id TEXT;", false),
            col_add("block_id", "TEXT", "ALTER TABLE deepchat_html_render_panels ADD COLUMN block_id TEXT;", false),
            col("title", "TEXT"),
            col("html", "TEXT"),
            col_add("height", "INTEGER", "ALTER TABLE deepchat_html_render_panels ADD COLUMN height INTEGER;", false),
            col_add("sections_json", "TEXT", "ALTER TABLE deepchat_html_render_panels ADD COLUMN sections_json TEXT NOT NULL DEFAULT '[]';", false),
            col_typed("created_at", "INTEGER"),
            col_typed("updated_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_html_render_panels_session",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_html_render_panels_session ON deepchat_html_render_panels(session_id, updated_at DESC);",
        }],
    },
    TableSpec {
        name: "scheduled_triggers",
        create_sql: "CREATE TABLE IF NOT EXISTS scheduled_triggers (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            session_id TEXT NOT NULL,
            workspace TEXT,
            timezone TEXT NOT NULL DEFAULT 'UTC',
            trigger_at INTEGER NOT NULL,
            prompt TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending',
            dedup_key TEXT,
            dispatched_at INTEGER,
            completed_at INTEGER,
            run_id TEXT,
            error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("kind", "TEXT"),
            col("session_id", "TEXT"),
            col_add("workspace", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN workspace TEXT;", false),
            col_add("timezone", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN timezone TEXT NOT NULL DEFAULT 'UTC';", false),
            col_typed("trigger_at", "INTEGER"),
            col_add("prompt", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN prompt TEXT NOT NULL DEFAULT '';", false),
            col_add("status", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN status TEXT NOT NULL DEFAULT 'pending';", false),
            col_add("dedup_key", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN dedup_key TEXT;", false),
            col_add("dispatched_at", "INTEGER", "ALTER TABLE scheduled_triggers ADD COLUMN dispatched_at INTEGER;", false),
            col_add("completed_at", "INTEGER", "ALTER TABLE scheduled_triggers ADD COLUMN completed_at INTEGER;", false),
            col_add("run_id", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN run_id TEXT;", false),
            col_add("error", "TEXT", "ALTER TABLE scheduled_triggers ADD COLUMN error TEXT;", false),
            col_typed("created_at", "INTEGER"),
            col_typed("updated_at", "INTEGER"),
        ],
        indexes: &[
            IndexSpec {
                name: "idx_scheduled_triggers_due",
                create_sql: "CREATE INDEX IF NOT EXISTS idx_scheduled_triggers_due ON scheduled_triggers(status, trigger_at ASC);",
            },
            IndexSpec {
                name: "idx_scheduled_triggers_session",
                create_sql: "CREATE INDEX IF NOT EXISTS idx_scheduled_triggers_session ON scheduled_triggers(session_id, kind, status);",
            },
        ],
    },
    TableSpec {
        name: "live_delegations",
        create_sql: "CREATE TABLE IF NOT EXISTS live_delegations (
            delegation_id TEXT PRIMARY KEY,
            parent_session_id TEXT NOT NULL,
            child_session_id TEXT UNIQUE,
            slot_id TEXT NOT NULL DEFAULT 'default',
            target_agent_id TEXT NOT NULL DEFAULT 'deepchat',
            title TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'running',
            last_turn_seq INTEGER NOT NULL DEFAULT 0,
            last_summary TEXT,
            last_error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            revision INTEGER NOT NULL DEFAULT 0
        );",
        columns: &[
            col("delegation_id", "TEXT"),
            col("parent_session_id", "TEXT"),
            col("child_session_id", "TEXT"),
            col("slot_id", "TEXT"),
            col("target_agent_id", "TEXT"),
            col("title", "TEXT"),
            col("status", "TEXT"),
            col_typed("last_turn_seq", "INTEGER"),
            col_add("last_summary", "TEXT", "ALTER TABLE live_delegations ADD COLUMN last_summary TEXT;", false),
            col_add("last_error", "TEXT", "ALTER TABLE live_delegations ADD COLUMN last_error TEXT;", false),
            col_typed("created_at", "INTEGER"),
            col_typed("updated_at", "INTEGER"),
            col_typed("revision", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_live_delegations_parent",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_live_delegations_parent ON live_delegations(parent_session_id, updated_at DESC);",
        }],
    },
    TableSpec {
        name: "live_delegation_turns",
        create_sql: "CREATE TABLE IF NOT EXISTS live_delegation_turns (
            turn_id TEXT PRIMARY KEY,
            delegation_id TEXT NOT NULL REFERENCES live_delegations(delegation_id) ON DELETE CASCADE,
            seq INTEGER NOT NULL,
            kind TEXT NOT NULL,
            prompt TEXT NOT NULL,
            status TEXT NOT NULL,
            result_summary TEXT,
            error TEXT,
            tape_receipt_json TEXT,
            created_at INTEGER NOT NULL,
            started_at INTEGER,
            updated_at INTEGER NOT NULL,
            completed_at INTEGER,
            effect_state TEXT NOT NULL DEFAULT 'none',
            effect_evidence_json TEXT,
            result_ref_json TEXT,
            evaluation_json TEXT,
            evaluation_ref_json TEXT,
            dim_request_id TEXT,
            parent_message_id TEXT,
            UNIQUE (delegation_id, seq)
        );",
        columns: &[
            col("delegation_id", "TEXT"),
            col_typed("seq", "INTEGER"),
            col("status", "TEXT"),
            col_add("error", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN error TEXT;", false),
            col_add("tape_receipt_json", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN tape_receipt_json TEXT;", false),
            col_typed("created_at", "INTEGER"),
            col_typed("updated_at", "INTEGER"),
            col_add("effect_state", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN effect_state TEXT NOT NULL DEFAULT 'none';", false),
            col_add("effect_evidence_json", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN effect_evidence_json TEXT;", false),
            col_add("result_ref_json", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN result_ref_json TEXT;", false),
            col_add("evaluation_json", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN evaluation_json TEXT;", false),
            col_add("evaluation_ref_json", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN evaluation_ref_json TEXT;", false),
            col_add("dim_request_id", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN dim_request_id TEXT;", false),
            col_add("parent_message_id", "TEXT", "ALTER TABLE live_delegation_turns ADD COLUMN parent_message_id TEXT;", false),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "live_delegation_events",
        create_sql: "CREATE TABLE IF NOT EXISTS live_delegation_events (
            event_id INTEGER PRIMARY KEY AUTOINCREMENT,
            delegation_id TEXT NOT NULL,
            parent_session_id TEXT NOT NULL DEFAULT '',
            direction TEXT NOT NULL DEFAULT 'outbound',
            kind TEXT NOT NULL DEFAULT 'event',
            content TEXT NOT NULL DEFAULT '',
            related_turn_id TEXT REFERENCES live_delegation_turns(turn_id) ON DELETE SET NULL,
            consumed_by_turn_id TEXT REFERENCES live_delegation_turns(turn_id) ON DELETE SET NULL,
            consumed_by_dim_run TEXT,
            created_at INTEGER NOT NULL,
            evaluation_json TEXT,
            evaluation_ref_json TEXT
        );",
        columns: &[
            col_typed("event_id", "INTEGER"),
            col("delegation_id", "TEXT"),
            col_add(
                "parent_session_id",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN parent_session_id TEXT NOT NULL DEFAULT '';",
                false,
            ),
            col_add(
                "direction",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN direction TEXT NOT NULL DEFAULT 'outbound';",
                false,
            ),
            col_add(
                "kind",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN kind TEXT NOT NULL DEFAULT 'event';",
                false,
            ),
            col_add(
                "content",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN content TEXT NOT NULL DEFAULT '';",
                false,
            ),
            col_add(
                "related_turn_id",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN related_turn_id TEXT;",
                false,
            ),
            col_add(
                "consumed_by_turn_id",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN consumed_by_turn_id TEXT;",
                false,
            ),
            col_add(
                "consumed_by_dim_run",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN consumed_by_dim_run TEXT;",
                false,
            ),
            col_typed("created_at", "INTEGER"),
            col_add(
                "evaluation_json",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN evaluation_json TEXT;",
                false,
            ),
            col_add(
                "evaluation_ref_json",
                "TEXT",
                "ALTER TABLE live_delegation_events ADD COLUMN evaluation_ref_json TEXT;",
                false,
            ),
        ],
        indexes: &[IndexSpec {
            name: "idx_pending_child_reports",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_pending_child_reports ON live_delegation_events(parent_session_id, event_id) WHERE direction='child_to_parent';",
        }],
    },
    TableSpec {
        name: "agent_memory",
        create_sql: "CREATE TABLE IF NOT EXISTS agent_memory (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            user_scope TEXT,
            scope_type TEXT NOT NULL DEFAULT 'agent',
            scope_id TEXT,
            kind TEXT NOT NULL DEFAULT 'semantic',
            category TEXT,
            content TEXT NOT NULL,
            importance REAL NOT NULL DEFAULT 0.5,
            status TEXT NOT NULL DEFAULT 'embedded',
            lifecycle_state TEXT NOT NULL DEFAULT 'active',
            embedding_state TEXT NOT NULL DEFAULT 'ready',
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
            access_count INTEGER NOT NULL DEFAULT 0,
            decision_revision INTEGER NOT NULL DEFAULT 1,
            decay_score REAL,
            embedding_id TEXT,
            embedding_dim INTEGER,
            embedding_model TEXT,
            last_consolidated_at INTEGER
        );",
        columns: &[
            col("id", "TEXT"),
            col("agent_id", "TEXT"),
            col_add("user_scope", "TEXT", "ALTER TABLE agent_memory ADD COLUMN user_scope TEXT;", false),
            col_add("scope_type", "TEXT", "ALTER TABLE agent_memory ADD COLUMN scope_type TEXT NOT NULL DEFAULT 'agent';", true),
            col_add("scope_id", "TEXT", "ALTER TABLE agent_memory ADD COLUMN scope_id TEXT;", false),
            col("kind", "TEXT"),
            col_add("category", "TEXT", "ALTER TABLE agent_memory ADD COLUMN category TEXT;", false),
            col("content", "TEXT"),
            col("importance", "REAL"),
            col("status", "TEXT"),
            col_add("lifecycle_state", "TEXT", "ALTER TABLE agent_memory ADD COLUMN lifecycle_state TEXT NOT NULL DEFAULT 'active';", false),
            col_add("embedding_state", "TEXT", "ALTER TABLE agent_memory ADD COLUMN embedding_state TEXT NOT NULL DEFAULT 'pending';", false),
            col_add("source_session", "TEXT", "ALTER TABLE agent_memory ADD COLUMN source_session TEXT;", false),
            col_add("source_entry_ids", "TEXT", "ALTER TABLE agent_memory ADD COLUMN source_entry_ids TEXT;", false),
            col_add("superseded_by", "TEXT", "ALTER TABLE agent_memory ADD COLUMN superseded_by TEXT;", false),
            col_add("confidence", "REAL", "ALTER TABLE agent_memory ADD COLUMN confidence REAL;", false),
            col_add("temporal_kind", "TEXT", "ALTER TABLE agent_memory ADD COLUMN temporal_kind TEXT NOT NULL DEFAULT 'atemporal';", false),
            col_add("valid_from", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN valid_from INTEGER;", false),
            col_add("valid_until", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN valid_until INTEGER;", false),
            col_add("temporal_confidence", "REAL", "ALTER TABLE agent_memory ADD COLUMN temporal_confidence REAL;", false),
            col_add("temporal_precision", "TEXT", "ALTER TABLE agent_memory ADD COLUMN temporal_precision TEXT;", false),
            col_add("temporal_timezone", "TEXT", "ALTER TABLE agent_memory ADD COLUMN temporal_timezone TEXT;", false),
            col_add("conflict_state", "TEXT", "ALTER TABLE agent_memory ADD COLUMN conflict_state TEXT;", false),
            col_add("conflict_with", "TEXT", "ALTER TABLE agent_memory ADD COLUMN conflict_with TEXT;", false),
            col_add("persona_state", "TEXT", "ALTER TABLE agent_memory ADD COLUMN persona_state TEXT;", false),
            col_add("is_anchor", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN is_anchor INTEGER NOT NULL DEFAULT 0;", false),
            col_add("provenance_key", "TEXT", "ALTER TABLE agent_memory ADD COLUMN provenance_key TEXT;", false),
            col("created_at", "INTEGER"),
            col_add("last_accessed", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN last_accessed INTEGER;", false),
            col_add("access_count", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN access_count INTEGER NOT NULL DEFAULT 0;", false),
            col_add("decision_revision", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN decision_revision INTEGER NOT NULL DEFAULT 1;", false),
            col_add("decay_score", "REAL", "ALTER TABLE agent_memory ADD COLUMN decay_score REAL;", false),
            col_add("embedding_id", "TEXT", "ALTER TABLE agent_memory ADD COLUMN embedding_id TEXT;", false),
            col_add("embedding_dim", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN embedding_dim INTEGER;", false),
            col_add("embedding_model", "TEXT", "ALTER TABLE agent_memory ADD COLUMN embedding_model TEXT;", false),
            col_add("last_consolidated_at", "INTEGER", "ALTER TABLE agent_memory ADD COLUMN last_consolidated_at INTEGER;", false),
        ],
        indexes: &[IndexSpec {
            name: "idx_agent_memory_agent_created",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_agent_memory_agent_created ON agent_memory(agent_id, status, created_at DESC);",
        }],
    },
    TableSpec {
        name: "agent_memory_fts",
        create_sql: "CREATE VIRTUAL TABLE IF NOT EXISTS agent_memory_fts USING fts5(
            memory_id UNINDEXED,
            agent_scope,
            content,
            tokenize='unicode61'
        );",
        columns: &[
            col("memory_id", ""),
            col("agent_scope", ""),
            col("content", ""),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "agent_memory_tombstone",
        create_sql: "CREATE TABLE IF NOT EXISTS agent_memory_tombstone (
            agent_id TEXT NOT NULL,
            identity_kind TEXT NOT NULL CHECK (identity_kind IN ('provenance', 'content')),
            identity_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            reason TEXT NOT NULL CHECK (reason IN ('selective_delete', 'agent_clear')),
            PRIMARY KEY (agent_id, identity_kind, identity_hash)
        ) WITHOUT ROWID;",
        columns: &[
            col("agent_id", "TEXT"),
            col("identity_kind", "TEXT"),
            col("identity_hash", "TEXT"),
            col("created_at", "INTEGER"),
            col("reason", "TEXT"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "agent_memory_audit",
        create_sql: "CREATE TABLE IF NOT EXISTS agent_memory_audit (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            event_type TEXT NOT NULL,
            actor_type TEXT NOT NULL DEFAULT 'runtime',
            session_id TEXT,
            input_refs_json TEXT NOT NULL DEFAULT '{}',
            output_refs_json TEXT NOT NULL DEFAULT '{}',
            model_provider_id TEXT,
            model_id TEXT,
            status TEXT NOT NULL DEFAULT 'completed',
            reason TEXT,
            created_at INTEGER NOT NULL,
            memory_ref_id TEXT
        );",
        columns: &[
            col("id", "TEXT"),
            col("agent_id", "TEXT"),
            col("event_type", "TEXT"),
            col("actor_type", "TEXT"),
            col_add("session_id", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN session_id TEXT;", false),
            col_add("input_refs_json", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN input_refs_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("output_refs_json", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN output_refs_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("model_provider_id", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN model_provider_id TEXT;", false),
            col_add("model_id", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN model_id TEXT;", false),
            col("status", "TEXT"),
            col_add("reason", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN reason TEXT;", false),
            col("created_at", "INTEGER"),
            col_add("memory_ref_id", "TEXT", "ALTER TABLE agent_memory_audit ADD COLUMN memory_ref_id TEXT;", false),
        ],
        indexes: &[IndexSpec {
            name: "idx_memory_audit_agent",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_memory_audit_agent ON agent_memory_audit(agent_id, created_at DESC);",
        }],
    },
    TableSpec {
        name: "agent_memory_directive",
        create_sql: "CREATE TABLE IF NOT EXISTS agent_memory_directive (
            agent_id TEXT NOT NULL,
            id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('instruction', 'suppress_topic')),
            status TEXT NOT NULL CHECK (status IN ('draft', 'active', 'rejected')),
            source TEXT NOT NULL CHECK (source IN ('explicit_user', 'manual', 'derived_suggestion')),
            content TEXT NOT NULL,
            normalized_topic TEXT,
            identity_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (agent_id, id),
            UNIQUE (agent_id, kind, identity_hash)
        ) WITHOUT ROWID;",
        columns: &[
            col("agent_id", "TEXT"),
            col("id", "TEXT"),
            col_typed("kind", "TEXT"),
            col_typed("status", "TEXT"),
            col_typed("source", "TEXT"),
            col("content", "TEXT"),
            col("normalized_topic", "TEXT"),
            col("identity_hash", "TEXT"),
            col_typed("created_at", "INTEGER"),
            col_typed("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "agent_memory_derivation",
        create_sql: "CREATE TABLE IF NOT EXISTS agent_memory_derivation (
            agent_id TEXT NOT NULL,
            parent_memory_id TEXT NOT NULL,
            child_memory_id TEXT NOT NULL,
            derivation_kind TEXT NOT NULL
              CHECK (derivation_kind IN ('merge', 'reflection', 'supersede', 'manual_edit')),
            created_at INTEGER NOT NULL,
            PRIMARY KEY (agent_id, parent_memory_id, child_memory_id, derivation_kind)
        ) WITHOUT ROWID;",
        columns: &[
            col("agent_id", "TEXT"),
            col("parent_memory_id", "TEXT"),
            col("child_memory_id", "TEXT"),
            col("derivation_kind", "TEXT"),
            col("created_at", "INTEGER"),
        ],
        indexes: &[IndexSpec {
            name: "idx_agent_memory_derivation_child_v1",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_agent_memory_derivation_child_v1 ON agent_memory_derivation(agent_id, child_memory_id, created_at, parent_memory_id);",
        }],
    },
    TableSpec {
        name: "mcp_servers",
        create_sql: "CREATE TABLE IF NOT EXISTS mcp_servers (
            name TEXT PRIMARY KEY,
            config_json TEXT NOT NULL,
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("name", "TEXT"),
            col("config_json", "TEXT"),
            col_add("sort_order", "INTEGER", "ALTER TABLE mcp_servers ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "mcp_settings",
        create_sql: "CREATE TABLE IF NOT EXISTS mcp_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[col("key", "TEXT"), col("value_json", "TEXT"), col("updated_at", "INTEGER")],
        indexes: &[],
    },
    TableSpec {
        name: "cron_jobs",
        create_sql: "CREATE TABLE IF NOT EXISTS cron_jobs (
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
        );",
        columns: &[
            col("id", "TEXT"),
            col("name", "TEXT"),
            col_add("description", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN description TEXT;", false),
            col("enabled", "INTEGER"),
            col("status", "TEXT"),
            col_add("cron_expr", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN cron_expr TEXT NOT NULL DEFAULT '';", false),
            col_add("timezone", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN timezone TEXT NOT NULL DEFAULT 'UTC';", false),
            col_add("agent_id", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN agent_id TEXT;", false),
            col_add("next_run_at", "INTEGER", "ALTER TABLE cron_jobs ADD COLUMN next_run_at INTEGER;", false),
            col_add("misfire_policy", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN misfire_policy TEXT NOT NULL DEFAULT 'skip';", false),
            col_add("max_catch_up_runs", "INTEGER", "ALTER TABLE cron_jobs ADD COLUMN max_catch_up_runs INTEGER;", false),
            col_add("schedule_error", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN schedule_error TEXT;", false),
            col_add("task_prompt", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN task_prompt TEXT NOT NULL DEFAULT '';", false),
            col_add("task_system_instruction", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN task_system_instruction TEXT;", false),
            col_add("task_output_mode", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN task_output_mode TEXT NOT NULL DEFAULT 'final_message';", false),
            col_add("model_policy", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN model_policy TEXT NOT NULL DEFAULT 'follow_agent';", false),
            col_add("tool_policy", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN tool_policy TEXT NOT NULL DEFAULT 'follow_agent';", false),
            col_add("permission_policy", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN permission_policy TEXT NOT NULL DEFAULT 'follow_agent';", false),
            col_add("session_mode", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN session_mode TEXT NOT NULL DEFAULT 'new_session';", true),
            col_add("reuse_session_id", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN reuse_session_id TEXT;", false),
            col_add("runtime_json", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN runtime_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("agent_snapshot_json", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN agent_snapshot_json TEXT;", false),
            col_add("delivery_json", "TEXT", "ALTER TABLE cron_jobs ADD COLUMN delivery_json TEXT NOT NULL DEFAULT '{}';", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "cron_job_runs",
        create_sql: "CREATE TABLE IF NOT EXISTS cron_job_runs (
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
        );",
        columns: &[
            col("id", "TEXT"),
            col("job_id", "TEXT"),
            col_add("session_id", "TEXT", "ALTER TABLE cron_job_runs ADD COLUMN session_id TEXT;", false),
            col_add("scheduled_at", "INTEGER", "ALTER TABLE cron_job_runs ADD COLUMN scheduled_at INTEGER NOT NULL DEFAULT 0;", false),
            col_add("queued_at", "INTEGER", "ALTER TABLE cron_job_runs ADD COLUMN queued_at INTEGER NOT NULL DEFAULT 0;", false),
            col_add("started_at", "INTEGER", "ALTER TABLE cron_job_runs ADD COLUMN started_at INTEGER;", false),
            col_add("completed_at", "INTEGER", "ALTER TABLE cron_job_runs ADD COLUMN completed_at INTEGER;", false),
            col("status", "TEXT"),
            col_add("reason", "TEXT", "ALTER TABLE cron_job_runs ADD COLUMN reason TEXT NOT NULL DEFAULT 'scheduled';", false),
            col_add("output_message_id", "TEXT", "ALTER TABLE cron_job_runs ADD COLUMN output_message_id TEXT;", false),
            col_add("output_preview", "TEXT", "ALTER TABLE cron_job_runs ADD COLUMN output_preview TEXT;", false),
            col_add("error", "TEXT", "ALTER TABLE cron_job_runs ADD COLUMN error TEXT;", false),
            col_add("claimed_at", "INTEGER", "ALTER TABLE cron_job_runs ADD COLUMN claimed_at INTEGER;", false),
            col_add("claim_owner", "TEXT", "ALTER TABLE cron_job_runs ADD COLUMN claim_owner TEXT;", false),
            col("created_at", "INTEGER"),
            col_add("updated_at", "INTEGER", "ALTER TABLE cron_job_runs ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;", false),
        ],
        indexes: &[IndexSpec {
            name: "idx_cron_runs_job_started",
            create_sql: "CREATE INDEX IF NOT EXISTS idx_cron_runs_job_started ON cron_job_runs(job_id, created_at DESC);",
        }],
    },
    TableSpec {
        name: "cron_job_deliveries",
        create_sql: "CREATE TABLE IF NOT EXISTS cron_job_deliveries (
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
        );",
        columns: &[
            col("id", "TEXT"),
            col("job_id", "TEXT"),
            col("run_id", "TEXT"),
            col_add("target_type", "TEXT", "ALTER TABLE cron_job_deliveries ADD COLUMN target_type TEXT NOT NULL DEFAULT 'remote';", false),
            col_add("target_json", "TEXT", "ALTER TABLE cron_job_deliveries ADD COLUMN target_json TEXT NOT NULL DEFAULT '{}';", false),
            col("status", "TEXT"),
            col_add("remote_message_id", "TEXT", "ALTER TABLE cron_job_deliveries ADD COLUMN remote_message_id TEXT;", false),
            col_add("error", "TEXT", "ALTER TABLE cron_job_deliveries ADD COLUMN error TEXT;", false),
            col_add("created_at", "INTEGER", "ALTER TABLE cron_job_deliveries ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;", false),
            col_add("updated_at", "INTEGER", "ALTER TABLE cron_job_deliveries ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;", false),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "acp_sessions",
        create_sql: "CREATE TABLE IF NOT EXISTS acp_sessions (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            workdir TEXT,
            remote_session_id TEXT,
            fingerprint TEXT,
            status TEXT NOT NULL DEFAULT 'idle',
            config_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col("agent_id", "TEXT"),
            col_add("workdir", "TEXT", "ALTER TABLE acp_sessions ADD COLUMN workdir TEXT;", false),
            col_add("remote_session_id", "TEXT", "ALTER TABLE acp_sessions ADD COLUMN remote_session_id TEXT;", false),
            col_add("fingerprint", "TEXT", "ALTER TABLE acp_sessions ADD COLUMN fingerprint TEXT;", false),
            col_add("status", "TEXT", "ALTER TABLE acp_sessions ADD COLUMN status TEXT NOT NULL DEFAULT 'idle';", false),
            col_add("config_json", "TEXT", "ALTER TABLE acp_sessions ADD COLUMN config_json TEXT NOT NULL DEFAULT '{}';", false),
            col("created_at", "INTEGER"),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "acp_turns",
        create_sql: "CREATE TABLE IF NOT EXISTS acp_turns (
            id TEXT PRIMARY KEY,
            acp_session_id TEXT NOT NULL DEFAULT '',
            conversation_id TEXT NOT NULL DEFAULT '',
            user_message_id TEXT,
            status TEXT NOT NULL DEFAULT 'active',
            stop_reason TEXT,
            started_at INTEGER NOT NULL DEFAULT 0,
            completed_at INTEGER,
            prompt TEXT NOT NULL DEFAULT '',
            response_json TEXT NOT NULL DEFAULT '{}'
        );",
        columns: &[
            col("id", "TEXT"),
            col_add(
                "acp_session_id",
                "TEXT",
                "ALTER TABLE acp_turns ADD COLUMN acp_session_id TEXT NOT NULL DEFAULT '';",
                false,
            ),
            col_add(
                "conversation_id",
                "TEXT",
                "ALTER TABLE acp_turns ADD COLUMN conversation_id TEXT NOT NULL DEFAULT '';",
                false,
            ),
            col_add(
                "user_message_id",
                "TEXT",
                "ALTER TABLE acp_turns ADD COLUMN user_message_id TEXT;",
                false,
            ),
            col("status", "TEXT"),
            col_add(
                "stop_reason",
                "TEXT",
                "ALTER TABLE acp_turns ADD COLUMN stop_reason TEXT;",
                false,
            ),
            col_add(
                "started_at",
                "INTEGER",
                "ALTER TABLE acp_turns ADD COLUMN started_at INTEGER NOT NULL DEFAULT 0;",
                false,
            ),
            col_add(
                "completed_at",
                "INTEGER",
                "ALTER TABLE acp_turns ADD COLUMN completed_at INTEGER;",
                false,
            ),
            col_add(
                "prompt",
                "TEXT",
                "ALTER TABLE acp_turns ADD COLUMN prompt TEXT NOT NULL DEFAULT '';",
                false,
            ),
            col_add(
                "response_json",
                "TEXT",
                "ALTER TABLE acp_turns ADD COLUMN response_json TEXT NOT NULL DEFAULT '{}';",
                false,
            ),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "sync_tombstones",
        create_sql: "CREATE TABLE IF NOT EXISTS sync_tombstones (
            entity_type TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            device_id TEXT NOT NULL,
            deleted_at INTEGER NOT NULL,
            PRIMARY KEY (entity_type, entity_id)
        );",
        columns: &[
            col("entity_type", "TEXT"),
            col("entity_id", "TEXT"),
            col("device_id", "TEXT"),
            col("deleted_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "sync_host_devices",
        create_sql: "CREATE TABLE IF NOT EXISTS sync_host_devices (
            device_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            token_hash TEXT NOT NULL,
            writable INTEGER NOT NULL DEFAULT 0,
            revoked INTEGER NOT NULL DEFAULT 0,
            expires_at INTEGER,
            requested_write INTEGER NOT NULL DEFAULT 0,
            last_seen_at INTEGER,
            created_at INTEGER NOT NULL
        );",
        columns: &[
            col("device_id", "TEXT"),
            col("name", "TEXT"),
            col("token_hash", "TEXT"),
            col("writable", "INTEGER"),
            col("revoked", "INTEGER"),
            col_add("expires_at", "INTEGER", "ALTER TABLE sync_host_devices ADD COLUMN expires_at INTEGER;", false),
            col_add("requested_write", "INTEGER", "ALTER TABLE sync_host_devices ADD COLUMN requested_write INTEGER NOT NULL DEFAULT 0;", false),
            col("last_seen_at", "INTEGER"),
            col("created_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "sync_host_audit",
        create_sql: "CREATE TABLE IF NOT EXISTS sync_host_audit (
            id TEXT PRIMARY KEY,
            device_id TEXT,
            action TEXT NOT NULL,
            status TEXT NOT NULL,
            detail TEXT,
            created_at INTEGER NOT NULL
        );",
        columns: &[
            col("id", "TEXT"),
            col_add("device_id", "TEXT", "ALTER TABLE sync_host_audit ADD COLUMN device_id TEXT;", false),
            col("action", "TEXT"),
            col("status", "TEXT"),
            col_add("detail", "TEXT", "ALTER TABLE sync_host_audit ADD COLUMN detail TEXT;", false),
            col("created_at", "INTEGER"),
        ],
        indexes: &[],
    },
    TableSpec {
        name: "oauth_sessions",
        create_sql: "CREATE TABLE IF NOT EXISTS oauth_sessions (
            provider_id TEXT PRIMARY KEY,
            state TEXT NOT NULL,
            encrypted_tokens TEXT NOT NULL DEFAULT '',
            metadata_json TEXT NOT NULL DEFAULT '{}',
            expires_at INTEGER,
            updated_at INTEGER NOT NULL
        );",
        columns: &[
            col("provider_id", "TEXT"),
            col("state", "TEXT"),
            col_add("encrypted_tokens", "TEXT", "ALTER TABLE oauth_sessions ADD COLUMN encrypted_tokens TEXT NOT NULL DEFAULT '';", false),
            col_add("metadata_json", "TEXT", "ALTER TABLE oauth_sessions ADD COLUMN metadata_json TEXT NOT NULL DEFAULT '{}';", false),
            col_add("expires_at", "INTEGER", "ALTER TABLE oauth_sessions ADD COLUMN expires_at INTEGER;", false),
            col("updated_at", "INTEGER"),
        ],
        indexes: &[],
    },
];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn issue_key(issue: &DatabaseSchemaIssue) -> String {
    format!("{}:{}:{}", issue.kind, issue.table, issue.name)
}

pub fn list_tables(conn: &Connection) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut out = HashSet::new();
    for r in rows.flatten() {
        out.insert(r);
    }
    Ok(out)
}

pub fn list_columns(conn: &Connection, table: &str) -> Result<HashMap<String, String>, String> {
    let quoted = format!("\"{}\"", table.replace('"', "\"\""));
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({quoted})"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)
                    .unwrap_or_default()
                    .trim()
                    .to_uppercase(),
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut cols = HashMap::new();
    for (name, ty) in rows.flatten() {
        cols.insert(name, ty);
    }
    Ok(cols)
}

pub fn list_indexes(conn: &Connection, table: &str) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type='index' AND tbl_name = ?1 AND name NOT LIKE 'sqlite_%'",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([table], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut out = HashSet::new();
    for r in rows.flatten() {
        out.insert(r);
    }
    Ok(out)
}

/// Verifies SQLite `PRAGMA integrity_check(1)` plus all required DeepChat + Dim tables,
/// columns, declared column types, and indexes.
pub fn diagnose_database_schema(conn: &Connection) -> Result<DatabaseSchemaDiagnosis, String> {
    let checked_at = now_ms();
    let mut issues = Vec::new();

    // 1. Structural B-tree / page integrity check
    let integrity: String = conn
        .query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))
        .unwrap_or_else(|e| e.to_string());
    if !integrity.eq_ignore_ascii_case("ok") {
        issues.push(DatabaseSchemaIssue {
            kind: "missing_table".into(),
            table: "sqlite_master".into(),
            name: "integrity".into(),
            repairable: false,
            message: format!("SQLite integrity_check failed: {integrity}"),
            expected_type: None,
            actual_type: None,
        });
    }

    // 2. Inspect required DeepChat + Dim tables, columns, and indexes
    let existing_tables = list_tables(conn)?;
    for table in SCHEMA_CATALOG {
        if !existing_tables.contains(table.name) {
            issues.push(DatabaseSchemaIssue {
                kind: "missing_table".into(),
                table: table.name.into(),
                name: table.name.into(),
                repairable: true,
                message: format!("Missing table \"{}\".", table.name),
                expected_type: None,
                actual_type: None,
            });
            continue;
        }

        let actual_cols = list_columns(conn, table.name)?;
        for col_spec in table.columns {
            match actual_cols.get(col_spec.name) {
                None => {
                    issues.push(DatabaseSchemaIssue {
                        kind: "missing_column".into(),
                        table: table.name.into(),
                        name: col_spec.name.into(),
                        repairable: col_spec.add_column_sql.is_some(),
                        message: format!("Missing column \"{}.{}\".", table.name, col_spec.name),
                        expected_type: Some(col_spec.declared_type.into()),
                        actual_type: None,
                    });
                }
                Some(actual_ty) => {
                    if col_spec.check_type
                        && !col_spec.declared_type.is_empty()
                        && actual_ty != col_spec.declared_type
                    {
                        issues.push(DatabaseSchemaIssue {
                            kind: "column_type_mismatch".into(),
                            table: table.name.into(),
                            name: col_spec.name.into(),
                            repairable: false,
                            message: format!(
                                "Column \"{}.{}\" has type \"{}\", expected \"{}\".",
                                table.name, col_spec.name, actual_ty, col_spec.declared_type
                            ),
                            expected_type: Some(col_spec.declared_type.into()),
                            actual_type: if actual_ty.is_empty() {
                                None
                            } else {
                                Some(actual_ty.clone())
                            },
                        });
                    }
                }
            }
        }

        let actual_indexes = list_indexes(conn, table.name)?;
        for idx_spec in table.indexes {
            if !actual_indexes.contains(idx_spec.name) {
                issues.push(DatabaseSchemaIssue {
                    kind: "missing_index".into(),
                    table: table.name.into(),
                    name: idx_spec.name.into(),
                    repairable: true,
                    message: format!(
                        "Missing index \"{}\" on table \"{}\".",
                        idx_spec.name, table.name
                    ),
                    expected_type: None,
                    actual_type: None,
                });
            }
        }
    }

    let repairable_issues: Vec<_> = issues.iter().filter(|i| i.repairable).cloned().collect();
    let manual_issues: Vec<_> = issues.iter().filter(|i| !i.repairable).cloned().collect();
    Ok(DatabaseSchemaDiagnosis {
        checked_at,
        is_healthy: issues.is_empty(),
        issues,
        repairable_issues,
        manual_issues,
    })
}

/// Repairs missing DeepChat + Dim tables, columns, and indexes safely with a pre-repair backup
/// snapshot (after WAL checkpoint) and returns the exact `DatabaseRepairReport` contract shape.
pub fn repair_database_schema(
    conn: &Connection,
    db_path: Option<&Path>,
) -> Result<SchemaRepairReport, String> {
    let started_at = now_ms();
    let before = diagnose_database_schema(conn)?;

    if before.is_healthy {
        return Ok(SchemaRepairReport {
            started_at,
            finished_at: now_ms(),
            status: "healthy".into(),
            backup_path: None,
            diagnosis_before_repair: before.clone(),
            diagnosis_after_repair: before,
            repaired_issues: Vec::new(),
            remaining_issues: Vec::new(),
        });
    }

    if before.repairable_issues.is_empty() {
        let remaining = before.issues.clone();
        return Ok(SchemaRepairReport {
            started_at,
            finished_at: now_ms(),
            status: "manual-action-required".into(),
            backup_path: None,
            diagnosis_before_repair: before.clone(),
            diagnosis_after_repair: before,
            repaired_issues: Vec::new(),
            remaining_issues: remaining,
        });
    }

    let mut backup_path = None;
    if let Some(p) = db_path.filter(|p| p.exists()) {
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        let bak = format!("{}.schema-repair.{started_at}.bak", p.display());
        if std::fs::copy(p, &bak).is_ok() {
            backup_path = Some(bak);
        }
    }

    let mut attempted_keys: HashSet<String> = HashSet::new();
    for table in SCHEMA_CATALOG {
        let table_issues: Vec<&DatabaseSchemaIssue> = before
            .issues
            .iter()
            .filter(|i| i.table == table.name && i.repairable)
            .collect();
        if table_issues.is_empty() {
            continue;
        }

        if let Some(missing_table) = table_issues.iter().find(|i| i.kind == "missing_table") {
            if conn.execute_batch(table.create_sql).is_ok() {
                for idx in table.indexes {
                    let _ = conn.execute_batch(idx.create_sql);
                }
                attempted_keys.insert(issue_key(missing_table));
            }
            continue;
        }

        for issue in &table_issues {
            if issue.kind == "missing_column"
                && let Some(col_spec) = table.columns.iter().find(|c| c.name == issue.name)
                && let Some(add_sql) = col_spec.add_column_sql
                && conn.execute_batch(add_sql).is_ok()
            {
                attempted_keys.insert(issue_key(issue));
            } else if issue.kind == "missing_index"
                && let Some(idx_spec) = table.indexes.iter().find(|ix| ix.name == issue.name)
                && conn.execute_batch(idx_spec.create_sql).is_ok()
            {
                attempted_keys.insert(issue_key(issue));
            }
        }
    }

    let after = diagnose_database_schema(conn)?;
    let remaining_keys: HashSet<String> = after.issues.iter().map(issue_key).collect();
    let repaired_issues: Vec<DatabaseSchemaIssue> = before
        .issues
        .iter()
        .filter(|issue| {
            let k = issue_key(issue);
            attempted_keys.contains(&k) && !remaining_keys.contains(&k)
        })
        .cloned()
        .collect();
    let remaining_issues = after.issues.clone();

    let status = if after.is_healthy {
        if repaired_issues.is_empty() {
            "healthy"
        } else {
            "repaired"
        }
    } else {
        "manual-action-required"
    };

    Ok(SchemaRepairReport {
        started_at,
        finished_at: now_ms(),
        status: status.into(),
        backup_path,
        diagnosis_before_repair: before,
        diagnosis_after_repair: after,
        repaired_issues,
        remaining_issues,
    })
}

/// Standalone helper that opens `agent.db` (applying `PRAGMA key` & SQLCipher 4 compatibility
/// when `password` is provided) and runs full schema verification + repair.
pub fn repair_main_schema(
    db_path: &Path,
    password: Option<&str>,
) -> Result<SchemaRepairReport, String> {
    let conn = open_sqlite_connection(db_path, password, false).map_err(|e| e.to_string())?;
    repair_database_schema(&conn, Some(db_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnoses_and_repairs_missing_electron_tables_and_columns() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("agent.db");
        {
            let conn = open_sqlite_connection(&db_path, Some("test-pass-123"), false).unwrap();
            // Create a partial older schema missing columns & tables
            conn.execute_batch(
                "CREATE TABLE new_sessions (
                    id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    project_dir TEXT,
                    is_pinned INTEGER DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );",
            )
            .unwrap();
        }

        let report = repair_main_schema(&db_path, Some("test-pass-123")).unwrap();
        assert_eq!(report.status, "repaired");
        assert!(report.backup_path.is_some());
        assert!(!report.repaired_issues.is_empty());
        assert!(report.diagnosis_after_repair.is_healthy);
        assert!(report.remaining_issues.is_empty());

        // Second run must report healthy with zero remaining issues
        let second = repair_main_schema(&db_path, Some("test-pass-123")).unwrap();
        assert_eq!(second.status, "healthy");
        assert!(second.diagnosis_before_repair.is_healthy);
        assert!(second.backup_path.is_none());
    }

    #[test]
    fn diagnoses_and_repairs_dim_draft_catalog_and_delegation_schema_drift() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("agent.db");
        let conn = open_sqlite_connection(&db_path, None, false).unwrap();

        // Seed pre-Dim tables missing the newer Dim, summary verification, and delegation columns.
        conn.execute_batch(
            "CREATE TABLE deepchat_sessions (
                id TEXT PRIMARY KEY,
                provider_id TEXT NOT NULL DEFAULT '',
                model_id TEXT NOT NULL DEFAULT '',
                permission_mode TEXT NOT NULL DEFAULT 'full_access'
            );
            CREATE TABLE deepchat_messages (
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
            CREATE TABLE live_delegation_turns (
                turn_id TEXT PRIMARY KEY,
                delegation_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                kind TEXT NOT NULL,
                prompt TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE live_delegation_events (
                event_id INTEGER PRIMARY KEY AUTOINCREMENT,
                delegation_id TEXT NOT NULL,
                parent_session_id TEXT NOT NULL DEFAULT '',
                direction TEXT NOT NULL DEFAULT 'outbound',
                kind TEXT NOT NULL DEFAULT 'event',
                content TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL
            );",
        )
        .unwrap();

        let diag = diagnose_database_schema(&conn).unwrap();
        assert!(!diag.is_healthy);
        assert!(
            diag.manual_issues.is_empty(),
            "unexpected manual issues: {:?}",
            diag.manual_issues
        );

        let has_issue = |kind: &str, table: &str, name: &str| {
            diag.issues
                .iter()
                .any(|i| i.kind == kind && i.table == table && i.name == name && i.repairable)
        };

        for table in [
            "deepchat_dim_sessions",
            "deepchat_dim_events",
            "deepchat_skill_drafts",
            "session_reference_epochs",
            "provider_catalog_state",
            "agent_catalog_settings",
            "deepchat_html_render_panels",
            "scheduled_triggers",
            "agent_memory_fts",
        ] {
            assert!(
                has_issue("missing_table", table, table),
                "expected repairable missing_table for {table}"
            );
        }
        assert!(has_issue(
            "missing_column",
            "deepchat_messages",
            "dim_context"
        ));
        assert!(has_issue(
            "missing_column",
            "deepchat_sessions",
            "summary_verified"
        ));
        assert!(has_issue(
            "missing_column",
            "live_delegation_events",
            "consumed_by_dim_run"
        ));
        assert!(has_issue(
            "missing_index",
            "live_delegation_events",
            "idx_pending_child_reports"
        ));
        assert!(has_issue(
            "missing_column",
            "live_delegation_turns",
            "dim_request_id"
        ));
        assert!(has_issue(
            "missing_column",
            "live_delegation_turns",
            "parent_message_id"
        ));

        let report = repair_database_schema(&conn, Some(&db_path)).unwrap();
        assert_eq!(report.status, "repaired");
        assert!(report.diagnosis_after_repair.is_healthy);
        assert!(report.remaining_issues.is_empty());

        // Verify recreated tables, columns, and indexes work end-to-end.
        assert!(
            list_indexes(&conn, "deepchat_dim_events")
                .unwrap()
                .contains("idx_dim_run")
        );
        assert!(
            list_indexes(&conn, "deepchat_skill_drafts")
                .unwrap()
                .contains("idx_skill_draft_message")
        );
        assert!(
            list_indexes(&conn, "live_delegation_events")
                .unwrap()
                .contains("idx_pending_child_reports")
        );
        assert!(
            list_indexes(&conn, "deepchat_html_render_panels")
                .unwrap()
                .contains("idx_html_render_panels_session")
        );
        assert!(
            list_indexes(&conn, "scheduled_triggers")
                .unwrap()
                .contains("idx_scheduled_triggers_due")
        );
        assert!(
            list_indexes(&conn, "scheduled_triggers")
                .unwrap()
                .contains("idx_scheduled_triggers_session")
        );

        conn.execute_batch(
            "INSERT INTO deepchat_dim_sessions (session_id, dim_id, config)
             VALUES ('s1', 'd1', '{}');
             INSERT INTO deepchat_dim_events (dim_id, branch, sequence, event_id, run_id, input_order, request_base, record)
             VALUES ('d1', 'main', 1, 'ev1', 'run1', 1, 'base', X'0102');
             INSERT INTO deepchat_skill_drafts (id, message_id, revision, files, updated_at)
             VALUES ('dr1', 'm1', 1, '{}', 100);
             INSERT INTO session_reference_epochs (session_id, epoch)
             VALUES ('s1', 'ep1');
             INSERT INTO provider_catalog_state (provider_id, revision, updated_at)
             VALUES ('openai', 1, 100);
             INSERT INTO agent_catalog_settings (key, value_json, updated_at)
             VALUES ('default', '{}', 100);
             INSERT INTO deepchat_messages (id, session_id, order_seq, role, content, dim_context, created_at, updated_at)
             VALUES ('m1', 's1', 1, 'user', 'hi', '{}', 100, 100);
             INSERT INTO deepchat_sessions (id, summary_verified)
             VALUES ('s1', 1);
             INSERT INTO live_delegation_events (delegation_id, parent_session_id, direction, consumed_by_dim_run, created_at)
             VALUES ('del1', 's1', 'child_to_parent', 'run1', 100);
             INSERT INTO agent_memory_fts (memory_id, agent_scope, content)
             VALUES ('mem1', 'deepchat', 'remember rust schema');",
        )
        .unwrap();

        let fts_hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM agent_memory_fts WHERE agent_memory_fts MATCH 'schema'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_hits, 1);
    }

    #[test]
    fn diagnoses_and_repairs_dim_events_request_base_column_and_index_and_flags_blob_type_mismatch()
    {
        let conn = Connection::open_in_memory().unwrap();
        let initial = repair_database_schema(&conn, None).unwrap();
        assert_eq!(initial.status, "repaired");
        assert!(initial.diagnosis_after_repair.is_healthy);

        // Drop and recreate deepchat_dim_events without request_base and without idx_dim_run.
        conn.execute_batch(
            "DROP TABLE deepchat_dim_events;
             CREATE TABLE deepchat_dim_events (
                 dim_id TEXT NOT NULL,
                 branch TEXT NOT NULL,
                 sequence INTEGER NOT NULL,
                 event_id TEXT NOT NULL,
                 run_id TEXT,
                 input_order INTEGER,
                 record BLOB NOT NULL,
                 PRIMARY KEY(dim_id, branch, sequence),
                 UNIQUE(dim_id, branch, event_id)
             ) WITHOUT ROWID;",
        )
        .unwrap();

        let diag = diagnose_database_schema(&conn).unwrap();
        assert!(!diag.is_healthy);
        assert!(diag.issues.iter().any(|i| {
            i.kind == "missing_column"
                && i.table == "deepchat_dim_events"
                && i.name == "request_base"
                && i.repairable
        }));
        assert!(diag.issues.iter().any(|i| {
            i.kind == "missing_index"
                && i.table == "deepchat_dim_events"
                && i.name == "idx_dim_run"
                && i.repairable
        }));

        let repaired = repair_database_schema(&conn, None).unwrap();
        assert_eq!(repaired.status, "repaired");
        assert!(repaired.diagnosis_after_repair.is_healthy);
        assert!(
            list_columns(&conn, "deepchat_dim_events")
                .unwrap()
                .contains_key("request_base")
        );
        assert!(
            list_indexes(&conn, "deepchat_dim_events")
                .unwrap()
                .contains("idx_dim_run")
        );

        // Corrupt declared type of deepchat_dim_events.record (TEXT instead of BLOB) -> manual issue.
        conn.execute_batch(
            "DROP TABLE deepchat_dim_events;
             CREATE TABLE deepchat_dim_events (
                 dim_id TEXT NOT NULL,
                 branch TEXT NOT NULL,
                 sequence INTEGER NOT NULL,
                 event_id TEXT NOT NULL,
                 run_id TEXT,
                 input_order INTEGER,
                 request_base TEXT,
                 record TEXT NOT NULL,
                 PRIMARY KEY(dim_id, branch, sequence),
                 UNIQUE(dim_id, branch, event_id)
             ) WITHOUT ROWID;
             CREATE INDEX idx_dim_run ON deepchat_dim_events(dim_id, run_id);",
        )
        .unwrap();

        let mismatch_report = repair_database_schema(&conn, None).unwrap();
        assert_eq!(mismatch_report.status, "manual-action-required");
        assert!(mismatch_report.remaining_issues.iter().any(|i| {
            i.kind == "column_type_mismatch"
                && i.table == "deepchat_dim_events"
                && i.name == "record"
                && !i.repairable
                && i.expected_type.as_deref() == Some("BLOB")
                && i.actual_type.as_deref() == Some("TEXT")
        }));
    }
}
