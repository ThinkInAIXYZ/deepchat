---
name: deepchat-data-import
description: Help developers build third-party tools that import, inspect, migrate, or analyze DeepChat data. Use when Codex needs to work with DeepChat provider configuration, model configuration, MCP/app settings, sessions, messages, legacy chat data, `agent.db`, `chat.db`, SQLCipher encrypted SQLite, NSH `dcn1` native secret store, legacy Electron safeStorage wrapped passwords, Tauri importers, or native macOS/Windows/Linux data access.
---

# DeepChat Data Import

## Overview

Use this skill to design or implement importers for DeepChat local data. DeepChat NSH (Rust core)
and historical Electron builds share the same profile directory (`DeepChat`) and store product
configuration, session metadata, history, and projections in `app_db/agent.db`. Legacy Electron
profiles bound to Dim may also have native history under `dim/rust`. Use DeepChat's session export
for a transcript and its full backup for restorable native history.

## Workflow

1. Identify the source: session export, live or copied profile, sync backup, standalone
   `agent.db`, or legacy `chat.db`. Check for a Dim session binding before treating SQLite
   message rows as complete.
2. Read [references/data-locations.md](references/data-locations.md) to locate `agent.db`,
   sidecar files, encryption metadata, and backup paths.
3. Read [references/sqlite-access.md](references/sqlite-access.md) before opening SQLite. Decide
   whether the database is unencrypted, wrapped via NSH `dcn1` OS secret storage or legacy Electron
   safeStorage, or must ask the user for the SQLite password.
4. Read [references/schema-reference.md](references/schema-reference.md) for schema discovery,
   compatibility caveats and the authority of live schema over prose snapshots.
5. Read [references/import-recipes.md](references/import-recipes.md) when writing extractor code,
   mapping DeepChat data to another app, or creating a compatibility import.

## Safety Rules

- Get explicit user consent before reading local DeepChat data. Provider keys, OAuth tokens, MCP
  env vars, prompt text, message traces, and chat content may be sensitive.
- Never open the active `agent.db` read-write from a third-party tool. Use DeepChat's backup,
  a read-only SQLite backup connection, or a copy of the closed database and its sidecars.
- Prefer parameterized key APIs for SQLCipher passwords. Do not interpolate passwords into SQL.
- Redact secrets by default in logs, telemetry, previews, and generated sample output.
- Inspect `schema_versions` and `sqlite_master` before assuming column availability.
- Keep the Dim profile with its backup. Restore it through DeepChat with a compatible runtime.

## Source Files

Use the live schema, migrations and types as the source of truth when updating the skill or
answering version-sensitive questions. The most relevant owners are:

- SQLite storage & schema: `native/deepchat-storage/`, `native/deepchat-core/src/schema.rs`.
- Native OS secret store (`dcn1` & legacy `safeStorage` migration):
  `apps/desktop-nsh/ext/deepchat-native/src/secret_store.rs`.
- Settings, providers, and sessions: `native/deepchat-core/src/config.rs`,
  `native/deepchat-core/src/providers.rs`, `native/deepchat-core/src/sessions.rs`.
- Backup, sync, and restore: `native/deepchat-core/src/sync.rs`.
