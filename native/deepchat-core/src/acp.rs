use crate::files::sanitize_svg;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use crate::tools::ToolsAndToolchainsService;
use deepchat_infra::InfraServices;
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

const ACP_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
const ACP_REGISTRY_ICON_PREFIX: &str = "https://cdn.agentclientprotocol.com/registry/";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCapabilities {
    pub load_session: bool,
    pub fork_session: bool,
    pub resume_session: bool,
    pub terminal_auth: bool,
}

#[derive(Debug, Clone)]
struct AcpAuthRunState {
    challenge_id: String,
    run_id: String,
    agent_id: String,
    state: String,
    error: Option<String>,
    reconnect_attempts: u8,
    version: i64,
}

struct ActiveAuthProcess {
    stdin_tx: mpsc::UnboundedSender<String>,
    cancel_tx: Option<oneshot::Sender<()>>,
}

#[derive(Debug, Clone)]
struct AcpLaunchSpec {
    program: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    display_name: String,
}

/// External Agent Client Protocol (ACP) Runtime, Registry & Auth Governance.
pub struct AcpService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    #[allow(dead_code)]
    infra: Arc<InfraServices>,
    tools: Arc<ToolsAndToolchainsService>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    challenges: Mutex<HashMap<String, Value>>,
    auth_runs: Arc<Mutex<HashMap<String, AcpAuthRunState>>>,
    active_auth_procs: Arc<Mutex<HashMap<String, ActiveAuthProcess>>>,
    elicitations: Mutex<HashMap<String, Value>>,
    extension_states: Mutex<HashMap<String, Value>>,
    elicitation_version: AtomicU64,
    auth_version_clock: Arc<AtomicI64>,
}

impl AcpService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        infra: Arc<InfraServices>,
        tools: Arc<ToolsAndToolchainsService>,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            infra,
            tools,
            ctx: OnceLock::new(),
            challenges: Mutex::new(HashMap::new()),
            auth_runs: Arc::new(Mutex::new(HashMap::new())),
            active_auth_procs: Arc::new(Mutex::new(HashMap::new())),
            elicitations: Mutex::new(HashMap::new()),
            extension_states: Mutex::new(HashMap::new()),
            elicitation_version: AtomicU64::new(1),
            auth_version_clock: Arc::new(AtomicI64::new(now_ms())),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    fn http_client(&self, timeout_secs: u64) -> reqwest::Client {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .unwrap_or_default()
        }
    }

    fn emit(&self, name: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(name, payload);
        }
    }

    fn next_auth_version(&self) -> i64 {
        next_monotonic_ms(&self.auth_version_clock)
    }

    fn resolve_resource(&self, rel: &str) -> Option<PathBuf> {
        if let Some(ctx) = self.ctx.get() {
            if let Some(p) = ctx.resolve_resource(rel) {
                return Some(p);
            }
        }
        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("resources").join(rel));
            candidates.push(cwd.join(rel));
            if let Some(parent) = cwd.parent() {
                candidates.push(parent.join("resources").join(rel));
                if let Some(grand) = parent.parent() {
                    candidates.push(grand.join("resources").join(rel));
                }
            }
        }
        candidates.into_iter().find(|p| p.exists())
    }

    pub fn session_fingerprint(
        agent_id: &str,
        workdir: Option<&str>,
        remote_session_id: &str,
    ) -> String {
        let raw = format!("{agent_id}|{}|{remote_session_id}", workdir.unwrap_or(""));
        Sha256::digest(raw.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Imports or deduplicates a remote ACP session into local SQLite source-of-truth.
    pub fn import_remote_session(
        &self,
        agent_id: &str,
        workdir: Option<&str>,
        remote_session_id: &str,
    ) -> Result<(String, bool), String> {
        let fp = Self::session_fingerprint(agent_id, workdir, remote_session_id);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let existing: Option<String> = conn
                .query_row(
                    "SELECT id FROM acp_sessions WHERE fingerprint = ?1 LIMIT 1",
                    params![fp],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(id) = existing {
                return Ok((id, false));
            }
            let id = format!("acp-{}", uuid::Uuid::new_v4());
            let now = now_ms();
            conn.execute(
                "INSERT INTO acp_sessions (id, agent_id, workdir, remote_session_id, fingerprint, status, config_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'idle', '{}', ?6, ?6)",
                params![id, agent_id, workdir, remote_session_id, fp, now],
            )
            .map_err(|e| e.to_string())?;
            Ok((id, true))
        })
    }

    /// Records a prompt turn outcome; rejected turns are strictly persisted as `rejected`
    /// so reconnect logic can NEVER replay them.
    pub fn record_turn(
        &self,
        session_id: &str,
        prompt: &str,
        status: &str,
        response: &Value,
    ) -> Result<String, String> {
        let id = format!("acpt-{}", uuid::Uuid::new_v4());
        // Electron 1.2.x `acp_turns.status` has CHECK(status IN ('active','completed','cancelled','error')).
        // Map extended statuses (`rejected`, `interrupted`) into valid status + `stop_reason`.
        let (db_status, stop_reason): (&str, Option<&str>) = match status {
            "active" | "completed" | "cancelled" | "error" => (status, None),
            "rejected" => ("error", Some("rejected")),
            "interrupted" => ("cancelled", Some("interrupted")),
            other => ("error", Some(other)),
        };
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO acp_turns (id, acp_session_id, conversation_id, status, stop_reason, started_at, completed_at, prompt, response_json)
                 VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    session_id,
                    db_status,
                    stop_reason,
                    now,
                    if db_status == "active" { None } else { Some(now) },
                    prompt,
                    response.to_string(),
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(id)
        })
    }

    /// Checks whether a turn can be retried after reconnect: rejected prompts are NEVER replayed,
    /// and reconnect attempts are bounded to at-most-once (`<= 1`).
    pub fn can_retry_turn(&self, turn_id: &str, reconnect_attempts: u8) -> bool {
        if reconnect_attempts >= 1 {
            return false;
        }
        let row: Option<(String, Option<String>)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT status, stop_reason FROM acp_turns WHERE id = ?1",
                    params![turn_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();
        match row {
            Some((st, stop_reason)) => {
                !matches!(st.as_str(), "rejected" | "completed")
                    && stop_reason.as_deref() != Some("rejected")
            }
            None => true,
        }
    }

    fn registry_cache_path(&self) -> PathBuf {
        self.storage
            .user_data_dir
            .join("acp-registry")
            .join("registry.json")
    }

    fn load_raw_registry_agents(&self) -> Vec<Value> {
        // Prefer fresh cached registry if present, else bundled `resources/acp-registry/registry.json`
        let candidates = [
            Some(self.registry_cache_path()),
            self.resolve_resource("acp-registry/registry.json"),
        ];
        for path in candidates.into_iter().flatten() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    if let Some(arr) = parsed.get("agents").and_then(Value::as_array) {
                        if !arr.is_empty() {
                            return arr.clone();
                        }
                    }
                }
            }
        }
        Vec::new()
    }

    fn load_registry_states(&self) -> HashMap<String, Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.registryStates")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_registry_states(&self, states: &HashMap<String, Value>) -> Result<(), String> {
        let val = serde_json::to_value(states).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "acp.registryStates", &val, false)
        })
    }

    fn load_install_states(&self) -> HashMap<String, Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.installStates")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_install_states(&self, states: &HashMap<String, Value>) -> Result<(), String> {
        let val = serde_json::to_value(states).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "acp.installStates", &val, false)
        })
    }

    fn load_manual_agents(&self) -> Vec<Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw = get_app_setting(conn, "acp.manualAgents")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            Ok(raw
                .into_iter()
                .filter_map(|mut a| {
                    let obj = a.as_object_mut()?;
                    let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
                    let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
                    if id.is_empty() || name.is_empty() {
                        return None;
                    }
                    obj.entry("command").or_insert_with(|| json!(""));
                    obj.entry("enabled").or_insert_with(|| json!(true));
                    obj.insert("source".into(), json!("manual"));
                    Some(a)
                })
                .collect())
        })
        .unwrap_or_default()
    }

    fn save_manual_agents(&self, agents: &[Value]) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "acp.manualAgents", &json!(agents), false)
        })
    }

    fn list_hydrated_registry_agents(&self) -> Vec<Value> {
        let raw_agents = self.load_raw_registry_agents();
        let reg_states = self.load_registry_states();
        let inst_states = self.load_install_states();
        let mut out = Vec::with_capacity(raw_agents.len());
        for mut agent in raw_agents {
            let Some(obj) = agent.as_object_mut() else {
                continue;
            };
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let st = reg_states.get(&id);
            let enabled = st
                .and_then(|s| s.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false);
            let env_override = st.and_then(|s| s.get("envOverride")).cloned();
            let install_state = inst_states.get(&id).cloned().unwrap_or(Value::Null);

            obj.insert("source".into(), json!("registry"));
            obj.insert("enabled".into(), json!(enabled));
            if let Some(ev) = env_override.filter(|v| v.is_object()) {
                obj.insert("envOverride".into(), ev);
            }
            obj.insert("installState".into(), install_state);
            out.push(agent);
        }
        out
    }

    fn current_platform_target_keys() -> Vec<&'static str> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => vec!["darwin-aarch64", "darwin-x86_64"],
            ("macos", "x86_64") => vec!["darwin-x86_64"],
            ("linux", "aarch64") => vec!["linux-aarch64", "linux-aarch64-musl"],
            ("linux", "x86_64") => vec!["linux-x86_64", "linux-x86_64-musl"],
            ("windows", "aarch64") => vec!["windows-aarch64", "windows-x86_64"],
            ("windows", _) => vec!["windows-x86_64"],
            _ => vec![],
        }
    }

    fn resolve_launch_spec(&self, agent_id: &str) -> Result<AcpLaunchSpec, String> {
        // 1. Check manual agents first
        for m in self.load_manual_agents() {
            if m.get("id").and_then(Value::as_str) == Some(agent_id) {
                let cmd = m
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("Manual ACP agent `{agent_id}` missing command"))?;
                let args: Vec<String> = m
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut env = HashMap::new();
                if let Some(emap) = m.get("env").and_then(Value::as_object) {
                    for (k, v) in emap {
                        if let Some(s) = v.as_str() {
                            env.insert(k.clone(), s.to_string());
                        }
                    }
                }
                let display_name = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(agent_id)
                    .to_string();
                return Ok(AcpLaunchSpec {
                    program: self.tools.rewrite_command(cmd),
                    args,
                    env,
                    display_name,
                });
            }
        }

        // 2. Check registry agents
        let reg_agents = self.list_hydrated_registry_agents();
        if let Some(agent) = reg_agents
            .into_iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(agent_id))
        {
            let display_name = agent
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(agent_id)
                .to_string();
            let mut env = HashMap::new();
            if let Some(ov) = agent.get("envOverride").and_then(Value::as_object) {
                for (k, v) in ov {
                    if let Some(s) = v.as_str() {
                        env.insert(k.clone(), s.to_string());
                    }
                }
            }
            let dist = agent.get("distribution").cloned().unwrap_or_else(|| json!({}));

            // Check binary distribution first
            if let Some(bin_map) = dist.get("binary").and_then(Value::as_object) {
                for key in Self::current_platform_target_keys() {
                    if let Some(target) = bin_map.get(key) {
                        let cmd_rel = target
                            .get("cmd")
                            .and_then(Value::as_str)
                            .unwrap_or(agent_id);
                        let install_dir = self
                            .storage
                            .user_data_dir
                            .join("acp-agents")
                            .join(agent_id);
                        let installed_bin = install_dir.join(cmd_rel.trim_start_matches("./"));
                        let program = if installed_bin.is_file() {
                            installed_bin.display().to_string()
                        } else {
                            self.tools
                                .rewrite_command(cmd_rel.trim_start_matches("./"))
                        };
                        let args: Vec<String> = target
                            .get("args")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(String::from)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(te) = target.get("env").and_then(Value::as_object) {
                            for (k, v) in te {
                                if let Some(s) = v.as_str() {
                                    env.entry(k.clone()).or_insert_with(|| s.to_string());
                                }
                            }
                        }
                        return Ok(AcpLaunchSpec {
                            program,
                            args,
                            env,
                            display_name,
                        });
                    }
                }
            }
            // Check npx distribution
            if let Some(npx) = dist.get("npx").and_then(Value::as_object) {
                if let Some(pkg) = npx.get("package").and_then(Value::as_str) {
                    let mut args = vec!["-y".to_string(), pkg.to_string()];
                    if let Some(extra) = npx.get("args").and_then(Value::as_array) {
                        for a in extra.iter().filter_map(Value::as_str) {
                            args.push(a.to_string());
                        }
                    }
                    if let Some(ne) = npx.get("env").and_then(Value::as_object) {
                        for (k, v) in ne {
                            if let Some(s) = v.as_str() {
                                env.entry(k.clone()).or_insert_with(|| s.to_string());
                            }
                        }
                    }
                    return Ok(AcpLaunchSpec {
                        program: self.tools.rewrite_command("npx"),
                        args,
                        env,
                        display_name,
                    });
                }
            }
            // Check uvx distribution
            if let Some(uvx) = dist.get("uvx").and_then(Value::as_object) {
                if let Some(pkg) = uvx.get("package").and_then(Value::as_str) {
                    let mut args = vec![pkg.to_string()];
                    if let Some(extra) = uvx.get("args").and_then(Value::as_array) {
                        for a in extra.iter().filter_map(Value::as_str) {
                            args.push(a.to_string());
                        }
                    }
                    if let Some(ue) = uvx.get("env").and_then(Value::as_object) {
                        for (k, v) in ue {
                            if let Some(s) = v.as_str() {
                                env.entry(k.clone()).or_insert_with(|| s.to_string());
                            }
                        }
                    }
                    return Ok(AcpLaunchSpec {
                        program: self.tools.rewrite_command("uvx"),
                        args,
                        env,
                        display_name,
                    });
                }
            }
        }

        Err(format!("ACP agent `{agent_id}` not found in registry or manual agents"))
    }

    async fn ensure_agent_installed_inner(
        &self,
        agent_id: &str,
        force_reinstall: bool,
    ) -> Result<Value, String> {
        let reg_agents = self.list_hydrated_registry_agents();
        let agent = reg_agents
            .into_iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(agent_id))
            .ok_or_else(|| format!("ACP registry agent not found: {agent_id}"))?;

        let version = agent
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0")
            .to_string();
        let dist = agent.get("distribution").cloned().unwrap_or_else(|| json!({}));
        let install_dir = self
            .storage
            .user_data_dir
            .join("acp-agents")
            .join(agent_id);
        let now = now_ms();

        // 1. Binary distribution: verify existing or download + verify SHA-256 + extract
        if let Some(bin_map) = dist.get("binary").and_then(Value::as_object) {
            for key in Self::current_platform_target_keys() {
                if let Some(target) = bin_map.get(key) {
                    let archive_url = target.get("archive").and_then(Value::as_str).unwrap_or("");
                    let cmd_rel = target
                        .get("cmd")
                        .and_then(Value::as_str)
                        .unwrap_or(agent_id)
                        .trim_start_matches("./");
                    let expected_sha = target.get("sha256").and_then(Value::as_str);
                    let bin_path = install_dir.join(cmd_rel);

                    if !force_reinstall && bin_path.is_file() {
                        let st = json!({
                            "status": "installed",
                            "distributionType": "binary",
                            "version": version,
                            "installedAt": now,
                            "lastCheckedAt": now,
                            "installDir": install_dir.display().to_string(),
                            "error": Value::Null,
                        });
                        let mut states = self.load_install_states();
                        states.insert(agent_id.to_string(), st.clone());
                        let _ = self.save_install_states(&states);
                        return Ok(st);
                    }

                    if archive_url.starts_with("https://") {
                        let download_res = self
                            .download_and_extract_binary(
                                archive_url,
                                expected_sha,
                                &install_dir,
                                cmd_rel,
                            )
                            .await;
                        let st = match download_res {
                            Ok(()) => json!({
                                "status": "installed",
                                "distributionType": "binary",
                                "version": version,
                                "installedAt": now,
                                "lastCheckedAt": now,
                                "installDir": install_dir.display().to_string(),
                                "error": Value::Null,
                            }),
                            Err(err) => json!({
                                "status": "error",
                                "distributionType": "binary",
                                "version": version,
                                "lastCheckedAt": now,
                                "installDir": install_dir.display().to_string(),
                                "error": err,
                            }),
                        };
                        let mut states = self.load_install_states();
                        states.insert(agent_id.to_string(), st.clone());
                        let _ = self.save_install_states(&states);
                        return Ok(st);
                    }
                }
            }
        }

        // 2. NPX distribution
        if dist.get("npx").is_some() {
            let available = self.tools.resolve_command_binary("npx").is_some();
            let st = json!({
                "status": if available { "installed" } else { "error" },
                "distributionType": "npx",
                "version": version,
                "installedAt": if available { json!(now) } else { Value::Null },
                "lastCheckedAt": now,
                "installDir": Value::Null,
                "error": if available { Value::Null } else { json!("npx runtime not found in PATH") },
            });
            let mut states = self.load_install_states();
            states.insert(agent_id.to_string(), st.clone());
            let _ = self.save_install_states(&states);
            return Ok(st);
        }

        // 3. UVX distribution
        if dist.get("uvx").is_some() {
            let available = self.tools.resolve_command_binary("uvx").is_some();
            let st = json!({
                "status": if available { "installed" } else { "error" },
                "distributionType": "uvx",
                "version": version,
                "installedAt": if available { json!(now) } else { Value::Null },
                "lastCheckedAt": now,
                "installDir": Value::Null,
                "error": if available { Value::Null } else { json!("uvx runtime not found in PATH") },
            });
            let mut states = self.load_install_states();
            states.insert(agent_id.to_string(), st.clone());
            let _ = self.save_install_states(&states);
            return Ok(st);
        }

        Ok(json!({
            "status": "error",
            "distributionType": Value::Null,
            "version": version,
            "lastCheckedAt": now,
            "error": "No supported distribution for current platform",
        }))
    }

    async fn download_and_extract_binary(
        &self,
        archive_url: &str,
        expected_sha256: Option<&str>,
        install_dir: &Path,
        cmd_rel: &str,
    ) -> Result<(), String> {
        let resp = self
            .http_client(120)
            .get(archive_url)
            .send()
            .await
            .map_err(|e| format!("Failed downloading ACP agent archive: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "ACP agent download failed with HTTP {}",
                resp.status().as_u16()
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed reading ACP agent archive: {e}"))?;
        if let Some(expected) = expected_sha256 {
            let actual: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "SHA-256 mismatch for ACP archive: expected {expected}, got {actual}"
                ));
            }
        }
        std::fs::create_dir_all(install_dir).map_err(|e| e.to_string())?;
        if archive_url.ends_with(".zip") {
            let cursor = std::io::Cursor::new(bytes.as_ref());
            let mut archive = zip::ZipArchive::new(cursor)
                .map_err(|e| format!("Invalid ZIP archive: {e}"))?;
            for i in 0..archive.len() {
                let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(enclosed) = file.enclosed_name() else {
                    continue;
                };
                let out_path = install_dir.join(enclosed);
                if file.is_dir() {
                    std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                } else {
                    if let Some(parent) = out_path.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut out_f = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut file, &mut out_f).map_err(|e| e.to_string())?;
                }
            }
        } else if archive_url.ends_with(".tar.gz") || archive_url.ends_with(".tgz") {
            let tmp_tar = install_dir.join(".download.tar.gz");
            std::fs::write(&tmp_tar, &bytes).map_err(|e| e.to_string())?;
            let status = Command::new("tar")
                .args([
                    "-xzf",
                    &tmp_tar.display().to_string(),
                    "-C",
                    &install_dir.display().to_string(),
                ])
                .status()
                .await
                .map_err(|e| format!("Failed extracting tar.gz: {e}"))?;
            let _ = std::fs::remove_file(&tmp_tar);
            if !status.success() {
                return Err("tar extraction failed".into());
            }
        } else {
            let target = install_dir.join(cmd_rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&target, &bytes).map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin_path = install_dir.join(cmd_rel);
            if bin_path.is_file() {
                if let Ok(meta) = std::fs::metadata(&bin_path) {
                    let mut perm = meta.permissions();
                    perm.set_mode(perm.mode() | 0o755);
                    let _ = std::fs::set_permissions(&bin_path, perm);
                }
            }
        }
        Ok(())
    }

    /// Executes a real ACP JSON-RPC 2.0 prompt turn (`initialize` -> `session/new` -> `session/prompt`)
    /// over stdio against an installed ACP agent binary!
    pub async fn run_acp_prompt(
        &self,
        agent_id: &str,
        workdir: &str,
        prompt: &str,
    ) -> Result<String, String> {
        let spec = self.resolve_launch_spec(agent_id)?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if !workdir.trim().is_empty() && Path::new(workdir).is_dir() {
            cmd.current_dir(workdir);
        }
        let augmented_path = self.tools.augmented_path_env(
            spec.env
                .get("PATH")
                .or_else(|| spec.env.get("Path"))
                .map(String::as_str),
        );
        if !augmented_path.is_empty() {
            cmd.env("PATH", &augmented_path);
            #[cfg(windows)]
            cmd.env("Path", &augmented_path);
        }
        for (k, v) in &spec.env {
            if k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("path")) {
                continue;
            }
            cmd.env(k, v);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed spawning ACP agent `{agent_id}` (`{}`): {e}", spec.program))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ACP agent stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ACP agent stdout unavailable".to_string())?;
        let mut reader = BufReader::new(stdout);

        let result = run_acp_jsonrpc_session(&mut stdin, &mut reader, workdir, prompt).await;

        // Cleanly shut down subprocess
        drop(stdin);
        if tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
        }

        match result {
            Ok((remote_sid, reply)) => {
                if let Ok((local_sid, _)) =
                    self.import_remote_session(agent_id, Some(workdir), &remote_sid)
                {
                    let _ = self.record_turn(
                        &local_sid,
                        prompt,
                        "completed",
                        &json!({ "text": reply }),
                    );
                }
                Ok(reply)
            }
            Err(err) => Err(err),
        }
    }

    fn ensure_extension_state(&self, session_id: &str, agent_id: &str) -> Value {
        let mut g = self
            .extension_states
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.entry(session_id.to_string())
            .or_insert_with(|| {
                json!({
                    "version": 1,
                    "revision": 1,
                    "connectionId": format!("conn-{agent_id}"),
                    "remoteSessionId": session_id,
                    "connected": false,
                    "capabilities": {},
                    "tasks": {},
                    "remoteTasks": [],
                    "runs": {},
                    "steers": {},
                })
            })
            .clone()
    }

    fn bump_extension_revision(&self, session_id: &str, agent_id: &str, f: impl FnOnce(&mut Value)) {
        let rev = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = g.entry(session_id.to_string()).or_insert_with(|| {
                json!({
                    "version": 1,
                    "revision": 0,
                    "connectionId": format!("conn-{agent_id}"),
                    "remoteSessionId": session_id,
                    "connected": false,
                    "capabilities": {},
                    "tasks": {},
                    "remoteTasks": [],
                    "runs": {},
                    "steers": {},
                })
            });
            f(entry);
            let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
            entry["revision"] = json!(next_rev);
            next_rev
        };
        self.emit(
            "acp.extensions.changed",
            json!({
                "conversationId": session_id,
                "agentId": agent_id,
                "revision": rev,
            }),
        );
    }

    fn build_acp_state(&self) -> (bool, Vec<Value>) {
        let enabled = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.enabled")
                .as_ref()
                .and_then(Value::as_bool)
                .unwrap_or(false))
        })
        .unwrap_or(false);
        let mut agents = Vec::new();
        for a in self.list_hydrated_registry_agents() {
            if a.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                agents.push(json!({
                    "id": a["id"],
                    "name": a["name"],
                    "description": a.get("description").and_then(Value::as_str).unwrap_or(""),
                    "icon": a.get("icon").and_then(Value::as_str).unwrap_or(""),
                }));
            }
        }
        for m in self.load_manual_agents() {
            if m.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                agents.push(json!({
                    "id": m["id"],
                    "name": m["name"],
                    "description": m.get("description").and_then(Value::as_str).unwrap_or(""),
                    "icon": m.get("icon").and_then(Value::as_str).unwrap_or(""),
                    "command": m.get("command").and_then(Value::as_str).unwrap_or(""),
                    "args": m.get("args").cloned().unwrap_or_else(|| json!([])),
                }));
            }
        }
        (enabled, agents)
    }

    fn emit_agents_changed(&self) {
        let (enabled, agents) = self.build_acp_state();
        let agent_ids: Vec<String> = agents
            .iter()
            .filter_map(|a| a.get("id").and_then(Value::as_str).map(String::from))
            .collect();
        self.emit(
            "config.agents.changed",
            json!({
                "enabled": enabled,
                "agents": agents,
                "agentIds": agent_ids,
                "version": now_ms().max(0),
            }),
        );
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === acpAuth.* (5 routes) ===
            "acpAuth.inspect" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp-agent");
                let workdir = input
                    .get("workdir")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| self.storage.user_data_dir.display().to_string());
                let agent_name = self
                    .resolve_launch_spec(agent_id)
                    .map(|s| s.display_name)
                    .unwrap_or_else(|_| agent_id.to_string());

                let cid = format!("acp-chal-{}", uuid::Uuid::new_v4());
                let challenge = json!({
                    "id": cid,
                    "agentId": agent_id,
                    "agentName": agent_name,
                    "workdir": workdir,
                    "methods": [
                        {
                            "id": "terminal-login",
                            "name": format!("Sign in with {agent_name} CLI"),
                            "description": "Authenticate interactively using the agent CLI process",
                            "type": "terminal",
                        }
                    ],
                    "origin": "settings_probe",
                });
                if let Ok(mut g) = self.challenges.lock() {
                    g.insert(cid, challenge.clone());
                }
                Some(Ok(json!({ "challenge": challenge })))
            }
            "acpAuth.start" => {
                let cid = input
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let method_id = input
                    .get("methodId")
                    .and_then(Value::as_str)
                    .unwrap_or("terminal-login");
                let challenge = self
                    .challenges
                    .lock()
                    .ok()
                    .and_then(|g| g.get(cid).cloned());
                let Some(ch) = challenge else {
                    return Some(Err(format!("ACP auth challenge not found: {cid}")));
                };
                let agent_id = ch["agentId"].as_str().unwrap_or("acp").to_string();
                let workdir = ch["workdir"].as_str().unwrap_or("").to_string();
                let run_id = format!("acp-run-{}", uuid::Uuid::new_v4());

                let spec = match self.resolve_launch_spec(&agent_id) {
                    Ok(s) => s,
                    Err(err) => {
                        let ver = self.next_auth_version();
                        let fail_status = json!({
                            "challengeId": cid,
                            "runId": run_id,
                            "state": "failed",
                            "error": err,
                            "version": ver,
                        });
                        self.emit("acpAuth.stateChanged", fail_status.clone());
                        return Some(Ok(fail_status));
                    }
                };

                // Build auth command: prefer login subcommand for known agent CLIs when terminal-login
                let (program, args) = build_auth_command(&agent_id, method_id, &spec, &self.tools);
                let mut cmd = Command::new(&program);
                cmd.args(&args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if !workdir.is_empty() && Path::new(&workdir).is_dir() {
                    cmd.current_dir(&workdir);
                }
                let augmented_path = self.tools.augmented_path_env(
                    spec.env
                        .get("PATH")
                        .or_else(|| spec.env.get("Path"))
                        .map(String::as_str),
                );
                if !augmented_path.is_empty() {
                    cmd.env("PATH", &augmented_path);
                    #[cfg(windows)]
                    cmd.env("Path", &augmented_path);
                }
                for (k, v) in &spec.env {
                    if k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("path")) {
                        continue;
                    }
                    cmd.env(k, v);
                }
                #[cfg(unix)]
                {
                    cmd.process_group(0);
                }

                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        let err_msg = format!(
                            "Failed starting ACP auth command `{program}`: {e}"
                        );
                        let ver = self.next_auth_version();
                        let fail_status = json!({
                            "challengeId": cid,
                            "runId": run_id,
                            "state": "failed",
                            "error": err_msg,
                            "version": ver,
                        });
                        if let Ok(mut g) = self.auth_runs.lock() {
                            g.insert(
                                run_id.clone(),
                                AcpAuthRunState {
                                    challenge_id: cid.to_string(),
                                    run_id: run_id.clone(),
                                    agent_id: agent_id.clone(),
                                    state: "failed".into(),
                                    error: Some(err_msg),
                                    reconnect_attempts: 0,
                                    version: ver,
                                },
                            );
                        }
                        self.emit("acpAuth.stateChanged", fail_status.clone());
                        return Some(Ok(fail_status));
                    }
                };

                let child_stdin = child.stdin.take();
                let child_stdout = child.stdout.take();
                let child_stderr = child.stderr.take();
                let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
                let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

                let ver = self.next_auth_version();
                if let Ok(mut g) = self.auth_runs.lock() {
                    g.insert(
                        run_id.clone(),
                        AcpAuthRunState {
                            challenge_id: cid.to_string(),
                            run_id: run_id.clone(),
                            agent_id: agent_id.clone(),
                            state: "running".into(),
                            error: None,
                            reconnect_attempts: 0,
                            version: ver,
                        },
                    );
                }
                if let Ok(mut g) = self.active_auth_procs.lock() {
                    g.insert(
                        run_id.clone(),
                        ActiveAuthProcess {
                            stdin_tx,
                            cancel_tx: Some(cancel_tx),
                        },
                    );
                }

                let ctx_opt = self.ctx.get().cloned();
                let runs_arc = Arc::clone(&self.auth_runs);
                let procs_arc = Arc::clone(&self.active_auth_procs);
                let clock_arc = Arc::clone(&self.auth_version_clock);
                let cid_owned = cid.to_string();
                let run_id_owned = run_id.clone();

                // Background writer task for interactive stdin
                if let Some(mut sin) = child_stdin {
                    tokio::spawn(async move {
                        while let Some(chunk) = stdin_rx.recv().await {
                            if sin.write_all(chunk.as_bytes()).await.is_err() {
                                break;
                            }
                            let _ = sin.flush().await;
                        }
                    });
                }

                // Stream stdout chunks via `acpAuth.output`
                if let Some(mut sout) = child_stdout {
                    let ctx_c = ctx_opt.clone();
                    let cid_c = cid_owned.clone();
                    let rid_c = run_id_owned.clone();
                    let clk_c = Arc::clone(&clock_arc);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n) = sout.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                            if let Some(ref ctx) = ctx_c {
                                ctx.emit(
                                    "acpAuth.output",
                                    json!({
                                        "challengeId": cid_c,
                                        "runId": rid_c,
                                        "data": text,
                                        "version": next_monotonic_ms(&clk_c),
                                    }),
                                );
                            }
                        }
                    });
                }

                // Stream stderr chunks via `acpAuth.output`
                if let Some(mut serr) = child_stderr {
                    let ctx_c = ctx_opt.clone();
                    let cid_c = cid_owned.clone();
                    let rid_c = run_id_owned.clone();
                    let clk_c = Arc::clone(&clock_arc);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n) = serr.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                            if let Some(ref ctx) = ctx_c {
                                ctx.emit(
                                    "acpAuth.output",
                                    json!({
                                        "challengeId": cid_c,
                                        "runId": rid_c,
                                        "data": text,
                                        "version": next_monotonic_ms(&clk_c),
                                    }),
                                );
                            }
                        }
                    });
                }

                // Monitor exit or cancellation
                tokio::spawn(async move {
                    let (final_state, final_err) = tokio::select! {
                        _ = &mut cancel_rx => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            ("cancelled".to_string(), None)
                        }
                        status = child.wait() => {
                            match status {
                                Ok(s) if s.success() => ("succeeded".to_string(), None),
                                Ok(s) => (
                                    "failed".to_string(),
                                    Some(format!("Authentication process exited with code {}", s.code().unwrap_or(-1))),
                                ),
                                Err(e) => ("failed".to_string(), Some(format!("Authentication process error: {e}"))),
                            }
                        }
                    };
                    if let Ok(mut g) = procs_arc.lock() {
                        g.remove(&run_id_owned);
                    }
                    let next_ver = next_monotonic_ms(&clock_arc);
                    if let Ok(mut g) = runs_arc.lock() {
                        if let Some(r) = g.get_mut(&run_id_owned) {
                            r.state = final_state.clone();
                            r.error = final_err.clone();
                            r.version = next_ver;
                        }
                    }
                    if let Some(ref ctx) = ctx_opt {
                        let mut ev = json!({
                            "challengeId": cid_owned,
                            "runId": run_id_owned,
                            "state": final_state,
                            "version": next_ver,
                        });
                        if let Some(err) = final_err {
                            ev["error"] = json!(err);
                        }
                        ctx.emit("acpAuth.stateChanged", ev);
                    }
                });

                let start_status = json!({
                    "challengeId": cid,
                    "runId": run_id,
                    "state": "running",
                    "version": ver,
                });
                self.emit("acpAuth.stateChanged", start_status.clone());
                Some(Ok(start_status))
            }
            "acpAuth.input" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let data = input.get("data").and_then(Value::as_str).unwrap_or("");
                if let Ok(g) = self.active_auth_procs.lock() {
                    if let Some(proc) = g.get(run_id) {
                        let _ = proc.stdin_tx.send(data.to_string());
                    }
                }
                Some(Ok(json!({ "sent": true })))
            }
            "acpAuth.cancel" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let mut cancelled = false;
                if let Ok(mut g) = self.active_auth_procs.lock() {
                    if let Some(mut proc) = g.remove(run_id) {
                        if let Some(tx) = proc.cancel_tx.take() {
                            let _ = tx.send(());
                        }
                        cancelled = true;
                    }
                }
                if let Ok(mut g) = self.auth_runs.lock() {
                    if let Some(run) = g.get_mut(run_id) {
                        let ver = self.next_auth_version();
                        run.state = "cancelled".into();
                        run.version = ver;
                        cancelled = true;
                        self.emit(
                            "acpAuth.stateChanged",
                            json!({
                                "challengeId": run.challenge_id,
                                "runId": run.run_id,
                                "state": "cancelled",
                                "version": ver,
                            }),
                        );
                    }
                }
                Some(Ok(json!({ "cancelled": cancelled })))
            }
            "acpAuth.status" => {
                let cid = input
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let found = self.auth_runs.lock().ok().and_then(|g| {
                    g.values().find(|r| r.challenge_id == cid).map(|r| {
                        let _ = (&r.agent_id, r.reconnect_attempts);
                        let mut out = json!({
                            "challengeId": r.challenge_id,
                            "runId": r.run_id,
                            "state": r.state,
                            "version": r.version,
                        });
                        if let Some(ref e) = r.error {
                            out["error"] = json!(e);
                        }
                        out
                    })
                });
                Some(Ok(found.unwrap_or_else(|| {
                    json!({
                        "challengeId": cid,
                        "state": "required",
                        "version": self.next_auth_version(),
                    })
                })))
            }

            // === acp.* extension routes (9 routes — exact Zod contracts) ===
            "acp.elicitation.list" => {
                let requests: Vec<Value> = self
                    .elicitations
                    .lock()
                    .ok()
                    .map(|g| g.values().cloned().collect())
                    .unwrap_or_default();
                let ver = self.elicitation_version.load(Ordering::SeqCst);
                Some(Ok(json!({ "requests": requests, "version": ver })))
            }
            "acp.elicitation.respond" => {
                let req_id = input
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let resolved = self
                    .elicitations
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(req_id))
                    .is_some();
                let ver = self.elicitation_version.fetch_add(1, Ordering::SeqCst) + 1;
                self.emit("acp.elicitation.changed", json!({ "version": ver }));
                Some(Ok(json!({ "resolved": resolved })))
            }
            "acp.extensions.inspect" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let aid = input.get("agentId").and_then(Value::as_str).unwrap_or("acp");
                let state = self.ensure_extension_state(sid, aid);
                Some(Ok(json!({ "state": state })))
            }
            "acp.rateLimits.refresh" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                self.bump_extension_revision(sid, "acp", |st| {
                    st["rateLimits"] = json!({
                        "updatedAt": now_ms(),
                        "buckets": [],
                    });
                });
                Some(Ok(json!({ "refreshed": true })))
            }
            "acp.tasks.list" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                self.bump_extension_revision(sid, "acp", |st| {
                    st["tasksStale"] = json!(false);
                });
                Some(Ok(json!({ "refreshed": true })))
            }
            "acp.tasks.control" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let task_id = input.get("taskId").and_then(Value::as_str).unwrap_or("");
                let action = input
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("output");
                if action == "cancel" {
                    self.bump_extension_revision(sid, "acp", |st| {
                        if let Some(tasks) = st.get_mut("tasks").and_then(Value::as_object_mut) {
                            if let Some(t) = tasks.get_mut(task_id) {
                                t["status"] = json!("cancelled");
                            }
                        }
                    });
                }
                Some(Ok(json!({ "output": "" })))
            }
            "acp.history.read" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let entries: Vec<Value> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT id, COALESCE(prompt, ''), COALESCE(response_json, '{}') FROM acp_turns WHERE acp_session_id = ?1 OR conversation_id = ?1 ORDER BY started_at ASC")
                        .map_err(|e| e.to_string())?;
                    let mut list = Vec::new();
                    for row in stmt
                        .query_map(params![sid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                    {
                        list.push(json!({
                            "id": format!("{}-u", row.0),
                            "role": "user",
                            "text": row.1,
                            "blocks": [],
                        }));
                        let resp_val: Value =
                            serde_json::from_str(&row.2).unwrap_or_else(|_| json!({}));
                        let resp_text = resp_val
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if !resp_text.is_empty() {
                            list.push(json!({
                                "id": format!("{}-a", row.0),
                                "role": "assistant",
                                "text": resp_text,
                                "blocks": [],
                            }));
                        }
                    }
                    Ok(list)
                })
                .unwrap_or_default();
                let digest: String = Sha256::digest(json!(entries).to_string().as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                self.bump_extension_revision(sid, "acp", |st| {
                    st["history"] = json!({
                        "digest": digest,
                        "verifiedComplete": true,
                        "readAt": now_ms(),
                        "entries": entries,
                    });
                });
                Some(Ok(json!({ "read": true })))
            }
            "acp.history.import" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("acp");
                let workdir = input.get("workdir").and_then(Value::as_str);
                let remote_id = input
                    .get("remoteSessionId")
                    .and_then(Value::as_str)
                    .unwrap_or(sid);
                let _ = self.import_remote_session(agent_id, workdir, remote_id);
                self.bump_extension_revision(sid, agent_id, |_| {});
                Some(Ok(json!({ "imported": true })))
            }
            "acp.goal.control" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let action = input.get("action").and_then(Value::as_str).unwrap_or("set");
                let objective = input.get("objective").and_then(Value::as_str);
                self.bump_extension_revision(sid, "acp", |st| match action {
                    "clear" => {
                        st["goal"] = Value::Null;
                    }
                    "pause" => {
                        if let Some(g) = st.get_mut("goal").and_then(Value::as_object_mut) {
                            g.insert("status".into(), json!("paused"));
                        }
                    }
                    "resume" => {
                        if let Some(g) = st.get_mut("goal").and_then(Value::as_object_mut) {
                            g.insert("status".into(), json!("active"));
                        }
                    }
                    _ => {
                        st["goal"] = json!({
                            "objective": objective.unwrap_or(""),
                            "status": "active",
                            "updatedAt": now_ms(),
                        });
                    }
                });
                Some(Ok(json!({ "started": true })))
            }

            // === ACP config.* routes (16 routes — exact Zod contracts) ===
            "config.getAcpState" => {
                let (enabled, agents) = self.build_acp_state();
                Some(Ok(json!({ "enabled": enabled, "agents": agents })))
            }
            "config.setAcpEnabled" => {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "acp.enabled", &json!(enabled), false)
                });
                match res {
                    Ok(()) => {
                        self.emit_agents_changed();
                        Some(Ok(json!({ "enabled": enabled })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "config.listAcpRegistryAgents" => {
                Some(Ok(json!({ "agents": self.list_hydrated_registry_agents() })))
            }
            "config.refreshAcpRegistry" => {
                let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
                let cache_path = self.registry_cache_path();
                let should_fetch = force || !cache_path.is_file();
                if should_fetch {
                    if let Ok(resp) = self.http_client(15).get(ACP_REGISTRY_URL).send().await {
                        if resp.status().is_success() {
                            if let Ok(text) = resp.text().await {
                                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                    if v.get("agents").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
                                        if let Some(parent) = cache_path.parent() {
                                            let _ = std::fs::create_dir_all(parent);
                                        }
                                        let _ = std::fs::write(&cache_path, text);
                                    }
                                }
                            }
                        }
                    }
                }
                Some(Ok(json!({ "agents": self.list_hydrated_registry_agents() })))
            }
            "config.setAcpAgentEnabled" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut manual = self.load_manual_agents();
                let mut found_manual = false;
                for m in &mut manual {
                    if m.get("id").and_then(Value::as_str) == Some(agent_id) {
                        m["enabled"] = json!(enabled);
                        found_manual = true;
                    }
                }
                let res = if found_manual {
                    self.save_manual_agents(&manual)
                } else {
                    let mut states = self.load_registry_states();
                    let entry = states
                        .entry(agent_id.to_string())
                        .or_insert_with(|| json!({}));
                    entry["enabled"] = json!(enabled);
                    self.save_registry_states(&states)
                };
                if res.is_ok() {
                    self.emit_agents_changed();
                }
                Some(res.map(|_| json!({ "ok": true })))
            }
            "config.setAcpAgentEnvOverride" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let env_val = input.get("env").cloned().unwrap_or_else(|| json!({}));
                let mut manual = self.load_manual_agents();
                let mut found_manual = false;
                for m in &mut manual {
                    if m.get("id").and_then(Value::as_str) == Some(agent_id) {
                        m["env"] = env_val.clone();
                        found_manual = true;
                    }
                }
                let res = if found_manual {
                    self.save_manual_agents(&manual)
                } else {
                    let mut states = self.load_registry_states();
                    let entry = states
                        .entry(agent_id.to_string())
                        .or_insert_with(|| json!({}));
                    entry["envOverride"] = env_val;
                    self.save_registry_states(&states)
                };
                Some(res.map(|_| json!({ "ok": true })))
            }
            "config.ensureAcpAgentInstalled" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.ensure_agent_installed_inner(agent_id, false)
                        .await
                        .map(|install_state| json!({ "installState": install_state })),
                )
            }
            "config.repairAcpAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.ensure_agent_installed_inner(agent_id, true)
                        .await
                        .map(|install_state| json!({ "installState": install_state })),
                )
            }
            "config.uninstallAcpRegistryAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let install_dir = self
                    .storage
                    .user_data_dir
                    .join("acp-agents")
                    .join(agent_id);
                if install_dir.exists() {
                    let _ = std::fs::remove_dir_all(&install_dir);
                }
                let mut states = self.load_install_states();
                states.remove(agent_id);
                let _ = self.save_install_states(&states);
                Some(Ok(json!({ "ok": true })))
            }
            "config.listManualAcpAgents" => Some(Ok(json!({ "agents": self.load_manual_agents() }))),
            "config.addManualAcpAgent" => {
                let mut agent = input.get("agent").cloned().unwrap_or_else(|| input.clone());
                let Some(obj) = agent.as_object_mut() else {
                    return Some(Err("Invalid manual ACP agent payload".into()));
                };
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("acp-manual-{}", uuid::Uuid::new_v4()));
                obj.insert("id".into(), json!(id));
                obj.entry("enabled").or_insert_with(|| json!(true));
                obj.insert("source".into(), json!("manual"));

                let mut agents = self.load_manual_agents();
                agents.retain(|a| a.get("id").and_then(Value::as_str) != Some(id.as_str()));
                agents.push(agent.clone());
                let res = self.save_manual_agents(&agents).map(|_| {
                    self.emit_agents_changed();
                    json!({ "agent": agent })
                });
                Some(res)
            }
            "config.updateManualAcpAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                let mut agents = self.load_manual_agents();
                let mut updated_agent: Option<Value> = None;
                for a in &mut agents {
                    if a.get("id").and_then(Value::as_str) == Some(agent_id) {
                        if let (Some(am), Some(um)) = (a.as_object_mut(), updates.as_object()) {
                            for (k, v) in um {
                                if k != "id" && k != "source" {
                                    am.insert(k.clone(), v.clone());
                                }
                            }
                            am.insert("source".into(), json!("manual"));
                        }
                        updated_agent = Some(a.clone());
                        break;
                    }
                }
                if updated_agent.is_some() {
                    if let Err(e) = self.save_manual_agents(&agents) {
                        return Some(Err(e));
                    }
                    self.emit_agents_changed();
                }
                Some(Ok(json!({ "agent": updated_agent })))
            }
            "config.removeManualAcpAgent" => {
                let id = input
                    .get("agentId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut agents = self.load_manual_agents();
                let before = agents.len();
                agents.retain(|a| a.get("id").and_then(Value::as_str) != Some(id));
                let removed = agents.len() < before;
                let res = self.save_manual_agents(&agents).map(|_| {
                    if removed {
                        self.emit_agents_changed();
                    }
                    json!({ "removed": removed })
                });
                Some(res)
            }
            "config.getAcpSharedMcpSelections" => {
                let selections: Vec<String> =
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        Ok(get_app_setting(conn, "acp.sharedMcpSelections")
                            .and_then(|v| serde_json::from_value(v).ok())
                            .unwrap_or_default())
                    })
                    .unwrap_or_default();
                Some(Ok(json!({ "selections": selections })))
            }
            "config.setAcpSharedMcpSelections" => {
                let selections: Vec<String> = input
                    .get("selections")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "acp.sharedMcpSelections", &json!(selections), false)
                })
                .map(|_| json!({ "selections": selections }));
                Some(res)
            }
            "config.getAcpRegistryIconMarkup" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let icon_url = input.get("iconUrl").and_then(Value::as_str).unwrap_or("");
                if agent_id.is_empty()
                    || agent_id.contains("..")
                    || agent_id.contains('/')
                    || agent_id.contains('\\')
                {
                    return Some(Ok(json!({ "markup": "" })));
                }
                let icon_file = format!("{agent_id}.svg");
                // 1. Check bundled `resources/acp-registry/icons/<agentId>.svg`
                if let Some(p) = self.resolve_resource(&format!("acp-registry/icons/{icon_file}")) {
                    if let Ok(raw) = std::fs::read_to_string(&p) {
                        let clean = sanitize_svg(&raw).unwrap_or_default();
                        return Some(Ok(json!({ "markup": clean })));
                    }
                }
                // 2. Check user cache
                let cache_path = self
                    .storage
                    .user_data_dir
                    .join("acp-registry")
                    .join("icons")
                    .join(&icon_file);
                if let Ok(raw) = std::fs::read_to_string(&cache_path) {
                    let clean = sanitize_svg(&raw).unwrap_or_default();
                    return Some(Ok(json!({ "markup": clean })));
                }
                // 3. Fetch allowlisted registry icon SVG if online
                if icon_url.starts_with(ACP_REGISTRY_ICON_PREFIX) && icon_url.ends_with(".svg") {
                    if let Ok(resp) = self.http_client(10).get(icon_url).send().await {
                        if resp.status().is_success() {
                            if let Ok(raw) = resp.text().await {
                                if let Some(clean) = sanitize_svg(&raw) {
                                    if let Some(parent) = cache_path.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    let _ = std::fs::write(&cache_path, &clean);
                                    return Some(Ok(json!({ "markup": clean })));
                                }
                            }
                        }
                    }
                }
                Some(Ok(json!({ "markup": "" })))
            }
            _ => None,
        }
    }
}

fn next_monotonic_ms(clock: &AtomicI64) -> i64 {
    let now = now_ms();
    loop {
        let prev = clock.load(Ordering::SeqCst);
        let next = if now > prev { now } else { prev + 1 };
        if clock
            .compare_exchange(prev, next, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return next;
        }
    }
}

fn build_auth_command(
    agent_id: &str,
    _method_id: &str,
    spec: &AcpLaunchSpec,
    tools: &ToolsAndToolchainsService,
) -> (String, Vec<String>) {
    match agent_id {
        "claude-acp" => {
            if let Some(bin) = tools.resolve_command_binary("claude") {
                return (bin.display().to_string(), vec!["login".into()]);
            }
        }
        "codex-acp" => {
            if let Some(bin) = tools.resolve_command_binary("codex") {
                return (bin.display().to_string(), vec!["login".into()]);
            }
        }
        "gemini" => {
            if let Some(bin) = tools.resolve_command_binary("gemini") {
                return (bin.display().to_string(), vec!["auth".into(), "login".into()]);
            }
        }
        _ => {}
    }
    (spec.program.clone(), spec.args.clone())
}

async fn run_acp_jsonrpc_session(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    workdir: &str,
    prompt: &str,
) -> Result<(String, String), String> {
    // 1. initialize
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
            "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
        }
    });
    send_acp_line(stdin, &init_req).await?;
    let _init_res = read_acp_response(reader, 1, Duration::from_secs(20), |_| {}).await?;

    // 2. session/new
    let new_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/new",
        "params": {
            "cwd": workdir,
            "mcpServers": [],
        }
    });
    send_acp_line(stdin, &new_req).await?;
    let new_res = read_acp_response(reader, 2, Duration::from_secs(20), |_| {}).await?;
    let remote_sid = new_res
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("acp-session")
        .to_string();

    // 3. session/prompt
    let prompt_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "session/prompt",
        "params": {
            "sessionId": remote_sid,
            "prompt": [{ "type": "text", "text": prompt }],
        }
    });
    send_acp_line(stdin, &prompt_req).await?;

    let mut accumulated = String::new();
    let prompt_res = read_acp_response(reader, 3, Duration::from_secs(180), |notif| {
        if notif.get("method").and_then(Value::as_str) == Some("session/update") {
            let update = notif.pointer("/params/update").unwrap_or(&Value::Null);
            let kind = update
                .get("sessionUpdate")
                .and_then(Value::as_str)
                .unwrap_or("");
            if kind == "agent_message_chunk" {
                if let Some(txt) = update
                    .pointer("/content/text")
                    .or_else(|| update.get("text"))
                    .and_then(Value::as_str)
                {
                    accumulated.push_str(txt);
                }
            }
        }
    })
    .await;

    match prompt_res {
        Ok(res) => {
            if accumulated.is_empty() {
                if let Some(txt) = res.get("text").and_then(Value::as_str) {
                    accumulated.push_str(txt);
                }
            }
            Ok((remote_sid, accumulated))
        }
        Err(err) => {
            let cancel = json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": remote_sid }
            });
            let _ = send_acp_line(stdin, &cancel).await;
            Err(err)
        }
    }
}

async fn send_acp_line(stdin: &mut tokio::process::ChildStdin, msg: &Value) -> Result<(), String> {
    let encoded = format!("{msg}\n");
    stdin
        .write_all(encoded.as_bytes())
        .await
        .map_err(|e| format!("ACP stdio write failed: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("ACP stdio flush failed: {e}"))
}

async fn read_acp_response(
    reader: &mut BufReader<tokio::process::ChildStdout>,
    expected_id: u64,
    timeout: Duration,
    mut on_notification: impl FnMut(&Value),
) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let mut line = String::new();
        let read_res = tokio::time::timeout_at(deadline, reader.read_line(&mut line)).await;
        let n = match read_res {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(format!("ACP stdio read failed: {e}")),
            Err(_) => return Err(format!("ACP JSON-RPC request {expected_id} timed out")),
        };
        if n == 0 {
            return Err("ACP agent closed stdout unexpectedly".into());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
            if let Some(err) = msg.get("error") {
                let emsg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ACP JSON-RPC error");
                return Err(emsg.to_string());
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
        if msg.get("method").is_some() {
            on_notification(&msg);
        }
    }
}
