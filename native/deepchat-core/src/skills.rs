use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use chrono::{DateTime, Utc};
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime};
use tokio::process::Command;

const PUBLIC_SKILL_LIST_MAX_ITEMS: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillDescriptor {
    pub name: String,
    pub description: String,
    pub category: Option<String>,
    pub source_type: String,
    pub managed_by: String,
    pub path: String,
    pub disabled: bool,
}

#[derive(Debug, Clone)]
struct DiscoveredSkill {
    name: String,
    description: String,
    category: Option<String>,
    platforms: Vec<String>,
    allowed_tools: Vec<String>,
    source_type: String,
    managed_by: String,
    owner_plugin_id: Option<String>,
    skill_root: PathBuf,
    skill_md_path: PathBuf,
    project_root: Option<String>,
    mutable: bool,
}

#[derive(Debug, Clone)]
struct ExternalToolDef {
    id: &'static str,
    name: &'static str,
    skills_dir: &'static str,
    file_pattern: &'static str,
    format: &'static str,
    is_project_level: bool,
    has_frontmatter: bool,
    supports_tools: bool,
    supports_model: bool,
    supports_subfolders: bool,
}

const EXTERNAL_TOOLS: &[ExternalToolDef] = &[
    ExternalToolDef {
        id: "agents",
        name: "Agents",
        skills_dir: "~/.agents/skills/",
        file_pattern: "*/SKILL.md",
        format: "agents",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "claude-code",
        name: "Claude Code",
        skills_dir: "~/.claude/skills/",
        file_pattern: "*/SKILL.md",
        format: "claude-code",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "codex",
        name: "OpenAI Codex",
        skills_dir: "~/.codex/skills/",
        file_pattern: "*/SKILL.md",
        format: "codex",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "cursor",
        name: "Cursor",
        skills_dir: "~/.cursor/skills/",
        file_pattern: "*/SKILL.md",
        format: "cursor",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "cursor-project",
        name: "Cursor (Project)",
        skills_dir: ".cursor/skills/",
        file_pattern: "*/SKILL.md",
        format: "cursor",
        is_project_level: true,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "windsurf",
        name: "Windsurf",
        skills_dir: ".windsurf/rules/",
        file_pattern: "*.md",
        format: "windsurf",
        is_project_level: true,
        has_frontmatter: false,
        supports_tools: false,
        supports_model: false,
        supports_subfolders: false,
    },
    ExternalToolDef {
        id: "copilot",
        name: "GitHub Copilot",
        skills_dir: ".github/prompts/",
        file_pattern: "*.prompt.md",
        format: "copilot",
        is_project_level: true,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: false,
    },
    ExternalToolDef {
        id: "kiro",
        name: "Kiro",
        skills_dir: ".kiro/steering/",
        file_pattern: "*.md",
        format: "kiro",
        is_project_level: true,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: false,
        supports_subfolders: false,
    },
    ExternalToolDef {
        id: "antigravity",
        name: "Antigravity",
        skills_dir: ".agent/workflows/",
        file_pattern: "*.md",
        format: "antigravity",
        is_project_level: true,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: false,
    },
    ExternalToolDef {
        id: "opencode",
        name: "OpenCode",
        skills_dir: "~/.opencode/skills/",
        file_pattern: "*/SKILL.md",
        format: "opencode",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "goose",
        name: "Goose",
        skills_dir: "~/.config/goose/skills/",
        file_pattern: "*/SKILL.md",
        format: "goose",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "kilocode",
        name: "Kilo Code",
        skills_dir: "~/.kilocode/skills/",
        file_pattern: "*/SKILL.md",
        format: "kilocode",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
    ExternalToolDef {
        id: "copilot-user",
        name: "GitHub Copilot (User)",
        skills_dir: "~/.copilot/skills/",
        file_pattern: "*/SKILL.md",
        format: "copilot-user",
        is_project_level: false,
        has_frontmatter: true,
        supports_tools: true,
        supports_model: true,
        supports_subfolders: true,
    },
];

/// 4-Layer Skill Discovery & 3-Layer Isolation Service + 13-Tool SkillSync.
pub struct SkillService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    enabled_plugins_provider: RwLock<Option<Arc<dyn Fn() -> HashSet<String> + Send + Sync>>>,
    mutation_lock: Mutex<()>,
    session_snapshots: Mutex<HashMap<String, Vec<String>>>,
    last_discoveries: Mutex<Vec<Value>>,
    event_version: AtomicU64,
}

impl SkillService {
    pub fn new(storage: Arc<StorageRuntime>, main_db_handle: String) -> Self {
        Self {
            storage,
            main_db_handle,
            ctx: OnceLock::new(),
            enabled_plugins_provider: RwLock::new(None),
            mutation_lock: Mutex::new(()),
            session_snapshots: Mutex::new(HashMap::new()),
            last_discoveries: Mutex::new(Vec::new()),
            event_version: AtomicU64::new(1),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_enabled_plugins_provider(
        &self,
        provider: Arc<dyn Fn() -> HashSet<String> + Send + Sync>,
    ) {
        if let Ok(mut g) = self.enabled_plugins_provider.write() {
            *g = Some(provider);
        }
    }

    pub fn notify_catalog_changed(&self) {
        self.emit_catalog_changed("updated", None, None);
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

    fn next_version(&self) -> u64 {
        self.event_version.fetch_add(1, Ordering::SeqCst)
    }

    fn emit(&self, name: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(name, payload);
        }
    }

    fn emit_catalog_changed(&self, reason: &str, name: Option<&str>, agent_ids: Option<Vec<String>>) {
        let mut payload = json!({
            "reason": reason,
            "version": self.next_version(),
        });
        if let Some(n) = name {
            payload["name"] = json!(n);
        }
        if let Some(aids) = agent_ids {
            payload["agentIds"] = json!(aids);
        }
        self.emit("skills.catalog.changed", payload);
    }

    pub fn skills_root(&self) -> PathBuf {
        self.storage.user_data_dir.join("skills")
    }

    fn resolve_bundled_skills_dir(&self) -> Option<PathBuf> {
        if let Some(ctx) = self.ctx.get() {
            if let Some(p) = ctx.resolve_resource("skills") {
                if p.is_dir() {
                    return Some(p);
                }
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            for candidate in [
                cwd.join("resources").join("skills"),
                cwd.join("..").join("resources").join("skills"),
                cwd.join("..").join("..").join("resources").join("skills"),
            ] {
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn resolve_plugin_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(ctx) = self.ctx.get() {
            for cand in [
                ctx.app_path.join("core").join("plugins"),
                ctx.resources_path.join("core").join("plugins"),
                ctx.resources_path.join("..").join("plugins"),
                ctx.resources_path.join("plugins"),
                ctx.app_path.join("plugins"),
                ctx.app_path.join("..").join("plugins"),
                ctx.app_path.join("..").join("..").join("plugins"),
            ] {
                if cand.is_dir() {
                    let canon = std::fs::canonicalize(&cand).unwrap_or(cand);
                    if !roots.contains(&canon) {
                        roots.push(canon);
                    }
                }
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            for cand in [
                cwd.join("plugins"),
                cwd.join("..").join("plugins"),
                cwd.join("..").join("..").join("plugins"),
            ] {
                if cand.is_dir() {
                    let canon = std::fs::canonicalize(&cand).unwrap_or(cand);
                    if !roots.contains(&canon) {
                        roots.push(canon);
                    }
                }
            }
        }
        let user_plugins = self.storage.user_data_dir.join("plugins");
        if user_plugins.is_dir() {
            let canon = std::fs::canonicalize(&user_plugins).unwrap_or(user_plugins);
            if !roots.contains(&canon) {
                roots.push(canon);
            }
        }
        roots
    }

    fn load_agent_bindings(&self) -> HashMap<String, Vec<String>> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "skills.agentBindings")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_agent_bindings(&self, bindings: &HashMap<String, Vec<String>>) -> Result<(), String> {
        let val = serde_json::to_value(bindings).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "skills.agentBindings", &val, false)
        })
    }

    fn load_disabled_set(&self) -> HashSet<String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "skills.disabled")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .unwrap_or_default()
                .into_iter()
                .collect())
        })
        .unwrap_or_default()
    }

    fn save_disabled_set(&self, set: &HashSet<String>) -> Result<(), String> {
        let vec: Vec<&String> = set.iter().collect();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "skills.disabled", &json!(vec), false)
        })
    }

    fn load_source_types(&self) -> HashMap<String, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "skills.sourceTypes")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_source_type(&self, name: &str, source_type: &str) {
        let mut map = self.load_source_types();
        map.insert(name.to_string(), source_type.to_string());
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "skills.sourceTypes", &json!(map), false)
        });
    }

    /// Discovers skills across ALL 4 layers:
    /// 1. Bundled (`resources/skills`)
    /// 2. Plugin skills (`plugins/*/skills` and `<userData>/plugins/*/skills`)
    /// 3. User skills (`<userData>/skills`)
    /// 4. Workspace skills (`<workspace>/.deepchat/skills`, `.claude/skills`, `.agents/skills`)
    fn discover_all_skills(&self, workspace_path: Option<&str>) -> Vec<DiscoveredSkill> {
        let mut by_name: BTreeMap<String, DiscoveredSkill> = BTreeMap::new();
        let source_types = self.load_source_types();

        // Layer 1: Bundled skills
        if let Some(bundled_dir) = self.resolve_bundled_skills_dir() {
            for sk in scan_skills_directory(&bundled_dir, "builtin", "deepchat", None, None, false) {
                by_name.insert(sk.name.clone(), sk);
            }
        }

        // Layer 2: Plugin skills (filtered strictly by platform support and enabled status!)
        let current_os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            other => other,
        };
        let enabled_plugins: Option<HashSet<String>> = self
            .enabled_plugins_provider
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|f| f()));
        for plugins_root in self.resolve_plugin_roots() {
            if let Ok(entries) = std::fs::read_dir(&plugins_root) {
                for entry in entries.flatten() {
                    let pdir = entry.path();
                    if !pdir.is_dir() {
                        continue;
                    }
                    let skills_dir = pdir.join("skills");
                    if !skills_dir.is_dir() {
                        continue;
                    }
                    let (plugin_id, platforms) = read_plugin_manifest_info(&pdir)
                        .unwrap_or_else(|| {
                            (
                                entry.file_name().to_string_lossy().into_owned(),
                                Vec::new(),
                            )
                        });
                    if !platforms.is_empty() && !platforms.iter().any(|p| p == current_os) {
                        continue;
                    }
                    if let Some(ref enabled_set) = enabled_plugins {
                        if !enabled_set.contains(&plugin_id) {
                            continue;
                        }
                    }
                    for sk in scan_skills_directory(
                        &skills_dir,
                        "builtin",
                        "plugin",
                        Some(plugin_id),
                        None,
                        false,
                    ) {
                        by_name.entry(sk.name.clone()).or_insert(sk);
                    }
                }
            }
        }

        // Layer 3: User skills (<userData>/skills) — overrides bundled if same name
        let user_root = self.skills_root();
        for mut sk in scan_skills_directory(&user_root, "folder-install", "user", None, None, true) {
            if let Some(st) = source_types.get(&sk.name) {
                sk.source_type = st.clone();
            }
            by_name.insert(sk.name.clone(), sk);
        }

        // Layer 4: Workspace skills
        if let Some(ws) = workspace_path.filter(|s| !s.trim().is_empty()) {
            let ws_path = Path::new(ws);
            for rel in [".deepchat/skills", ".claude/skills", ".agents/skills"] {
                let dir = ws_path.join(rel);
                if dir.is_dir() {
                    for sk in scan_skills_directory(
                        &dir,
                        "project",
                        "user",
                        None,
                        Some(ws.to_string()),
                        true,
                    ) {
                        by_name.insert(sk.name.clone(), sk);
                    }
                }
            }
        }

        by_name.into_values().collect()
    }

    pub fn list_global_skills(&self) -> Vec<SkillDescriptor> {
        let disabled = self.load_disabled_set();
        self.discover_all_skills(None)
            .into_iter()
            .map(|s| SkillDescriptor {
                disabled: disabled.contains(&s.name),
                name: s.name,
                description: s.description,
                category: s.category,
                source_type: s.source_type,
                managed_by: s.managed_by,
                path: s.skill_root.display().to_string(),
            })
            .collect()
    }

    fn find_skill(&self, name: &str, workspace_path: Option<&str>) -> Option<DiscoveredSkill> {
        self.discover_all_skills(workspace_path)
            .into_iter()
            .find(|s| s.name == name)
    }

    /// Single mutation gate: installs a skill directory atomically using staged validation +
    /// conflict policy (`rename` | `overwrite` | `skip`). Imported skills NEVER auto-enable on agents!
    pub fn install_from_folder(
        &self,
        source_dir: &Path,
        conflict_strategy: &str,
    ) -> Result<Value, String> {
        let (target_name, skipped, target_path) =
            self.install_folder_inner(source_dir, conflict_strategy, None, "folder-install")?;
        if skipped {
            return Ok(json!({ "installed": false, "skipped": true, "name": target_name }));
        }
        Ok(json!({
            "installed": true,
            "name": target_name,
            "path": target_path.display().to_string(),
            "autoEnabled": false,
        }))
    }

    fn install_folder_inner(
        &self,
        source_dir: &Path,
        conflict_strategy: &str,
        target_name_override: Option<&str>,
        source_type: &str,
    ) -> Result<(String, bool, PathBuf), String> {
        let _gate = self
            .mutation_lock
            .lock()
            .map_err(|_| "skill mutation lock poisoned")?;
        let skill_md = source_dir.join("SKILL.md");
        if !skill_md.is_file() {
            return Err("Skill folder must contain SKILL.md".into());
        }
        let base_name = target_name_override
            .map(normalize_skill_name)
            .or_else(|| {
                source_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(normalize_skill_name)
            })
            .filter(|n| is_valid_skill_name(n))
            .ok_or_else(|| "Invalid skill folder name".to_string())?;

        let root = self.skills_root();
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

        let mut target_name = base_name.clone();
        if root.join(&target_name).exists() {
            match conflict_strategy {
                "skip" => {
                    return Ok((target_name.clone(), true, root.join(&target_name)));
                }
                "rename" => {
                    for i in 2..1000 {
                        let candidate = format!("{base_name}-{i}");
                        if !root.join(&candidate).exists() {
                            target_name = candidate;
                            break;
                        }
                    }
                }
                "overwrite" => {}
                _ => return Err(format!("Skill `{target_name}` already exists")),
            }
        }

        let stage = root.join(format!(".stage-{}", uuid::Uuid::new_v4()));
        copy_dir_recursive(source_dir, &stage)?;
        if !stage.join("SKILL.md").is_file() {
            let _ = std::fs::remove_dir_all(&stage);
            return Err("Staged skill validation failed: missing SKILL.md".into());
        }

        let target = root.join(&target_name);
        let backup = root.join(format!(".bak-{}", uuid::Uuid::new_v4()));
        let had_existing = target.exists();
        if had_existing {
            if let Err(e) = std::fs::rename(&target, &backup) {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(format!("failed backing up existing skill: {e}"));
            }
        }
        if let Err(e) = std::fs::rename(&stage, &target) {
            if had_existing {
                let _ = std::fs::rename(&backup, &target);
            }
            let _ = std::fs::remove_dir_all(&stage);
            return Err(format!("failed committing staged skill: {e}"));
        }
        if had_existing {
            let _ = std::fs::remove_dir_all(&backup);
        }

        self.save_source_type(&target_name, source_type);
        Ok((target_name, false, target))
    }

    fn assign_skill_to_agent(&self, agent_id: &str, skill_name: &str) {
        let mut bindings = self.load_agent_bindings();
        let list = bindings.entry(agent_id.to_string()).or_default();
        if !list.iter().any(|s| s == skill_name) {
            list.push(skill_name.to_string());
            let _ = self.save_agent_bindings(&bindings);
        }
    }

    fn install_from_zip_bytes(
        &self,
        bytes: &[u8],
        fallback_name: &str,
        conflict_strategy: &str,
        target_name_override: Option<&str>,
        source_type: &str,
    ) -> Result<(String, bool, PathBuf), String> {
        let tmp_dir = self
            .storage
            .user_data_dir
            .join("temp")
            .join(format!("skill-zip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;

        let extract_res = (|| -> Result<PathBuf, String> {
            let cursor = std::io::Cursor::new(bytes);
            let mut archive =
                zip::ZipArchive::new(cursor).map_err(|e| format!("Invalid skill ZIP: {e}"))?;
            for i in 0..archive.len() {
                let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(enclosed) = f.enclosed_name() else {
                    continue;
                };
                let out_path = tmp_dir.join(enclosed);
                if f.is_dir() {
                    std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                } else {
                    if let Some(p) = out_path.parent() {
                        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                    }
                    let mut out_f = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut f, &mut out_f).map_err(|e| e.to_string())?;
                }
            }

            if tmp_dir.join("SKILL.md").is_file() {
                let named_dir = tmp_dir.join(normalize_skill_name(fallback_name));
                // Wrap root SKILL.md into a named directory
                std::fs::create_dir_all(&named_dir).map_err(|e| e.to_string())?;
                for entry in std::fs::read_dir(&tmp_dir).map_err(|e| e.to_string())?.flatten() {
                    let p = entry.path();
                    if p == named_dir {
                        continue;
                    }
                    let dst = named_dir.join(entry.file_name());
                    if p.is_dir() {
                        copy_dir_recursive(&p, &dst)?;
                    } else if p.is_file() {
                        std::fs::copy(&p, &dst).map_err(|e| e.to_string())?;
                    }
                }
                return Ok(named_dir);
            }
            // Look for first subdirectory containing SKILL.md
            for entry in std::fs::read_dir(&tmp_dir).map_err(|e| e.to_string())?.flatten() {
                let p = entry.path();
                if p.is_dir() && p.join("SKILL.md").is_file() {
                    return Ok(p);
                }
            }
            Err("ZIP archive does not contain SKILL.md".into())
        })();

        let res = match extract_res {
            Ok(skill_dir) => self.install_folder_inner(
                &skill_dir,
                conflict_strategy,
                target_name_override,
                source_type,
            ),
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_dir_all(&tmp_dir);
        res
    }

    async fn install_from_url_inner(
        &self,
        url_str: &str,
        conflict_strategy: &str,
        target_name_override: Option<&str>,
    ) -> Result<(String, bool, PathBuf), String> {
        let resp = self
            .http_client(30)
            .get(url_str)
            .send()
            .await
            .map_err(|e| format!("Failed downloading skill from URL: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Failed downloading skill: HTTP {}",
                resp.status().as_u16()
            ));
        }
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed reading skill download: {e}"))?;

        let fallback_name = url::Url::parse(url_str)
            .ok()
            .and_then(|u| {
                u.path_segments()
                    .and_then(|mut s| s.rfind(|seg| !seg.is_empty()).map(String::from))
            })
            .map(|seg| {
                seg.trim_end_matches(".zip")
                    .trim_end_matches(".md")
                    .to_string()
            })
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("skill"))
            .unwrap_or_else(|| "imported-skill".into());

        // Check ZIP magic bytes PK\x03\x04 or .zip content type
        if bytes.starts_with(&[0x50, 0x4b, 0x03, 0x04])
            || content_type.contains("zip")
            || url_str.ends_with(".zip")
        {
            return self.install_from_zip_bytes(
                &bytes,
                &fallback_name,
                conflict_strategy,
                target_name_override,
                "url-install",
            );
        }

        // Treat as raw SKILL.md markdown document
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let fm = parse_skill_frontmatter(&text);
        let dir_name = target_name_override
            .map(normalize_skill_name)
            .or_else(|| fm.name.as_deref().map(normalize_skill_name))
            .unwrap_or_else(|| normalize_skill_name(&fallback_name));
        let tmp_dir = self
            .storage
            .user_data_dir
            .join("temp")
            .join(format!("skill-url-{}", uuid::Uuid::new_v4()))
            .join(&dir_name);
        std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
        std::fs::write(tmp_dir.join("SKILL.md"), &text).map_err(|e| e.to_string())?;
        let res = self.install_folder_inner(
            &tmp_dir,
            conflict_strategy,
            Some(&dir_name),
            "url-install",
        );
        if let Some(parent) = tmp_dir.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
        res
    }

    /// Captures an immutable Layer 3 runtime snapshot for `session_id`.
    /// Subsequent mutations to Layer 1/2 skills do NOT alter this snapshot!
    pub fn capture_session_snapshot(&self, session_id: &str, agent_id: &str) -> Vec<String> {
        let mut guard = self
            .session_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(session_id) {
            return existing.clone();
        }
        // Check persisted active_skills in SQLite new_sessions first
        if let Some(persisted) = self.load_session_active_skills_from_db(session_id) {
            guard.insert(session_id.to_string(), persisted.clone());
            return persisted;
        }
        let disabled = self.load_disabled_set();
        let bindings = self.load_agent_bindings();
        let bound = bindings.get(agent_id).cloned().unwrap_or_default();
        let available_names: HashSet<String> = self
            .discover_all_skills(None)
            .into_iter()
            .map(|s| s.name)
            .collect();
        let active: Vec<String> = bound
            .into_iter()
            .filter(|name| !disabled.contains(name) && available_names.contains(name))
            .collect();
        guard.insert(session_id.to_string(), active.clone());
        active
    }

    fn load_session_active_skills_from_db(&self, conversation_id: &str) -> Option<Vec<String>> {
        if conversation_id.is_empty() {
            return None;
        }
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT active_skills FROM new_sessions WHERE id = ?1",
                    params![conversation_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(raw.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()))
        })
        .ok()
        .flatten()
    }

    fn save_session_active_skills_to_db(&self, conversation_id: &str, skills: &[String]) {
        if conversation_id.is_empty() {
            return;
        }
        let encoded = json!(skills).to_string();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "UPDATE new_sessions SET active_skills = ?1, updated_at = ?2 WHERE id = ?3",
                params![encoded, now_ms(), conversation_id],
            );
            Ok(())
        });
    }

    /// Formats the active skills for `conversation_id` into a system-prompt injection block
    /// for `ChatService`. Returns an empty string if no skills are active.
    pub fn get_active_skills_prompt(&self, conversation_id: &str) -> String {
        let mut active_names = self
            .load_session_active_skills_from_db(conversation_id)
            .or_else(|| {
                self.session_snapshots
                    .lock()
                    .ok()
                    .and_then(|g| g.get(conversation_id).cloned())
            })
            .unwrap_or_default();
        let all = self.discover_all_skills(None);
        let disabled = self.load_disabled_set();

        // Automatically attach enabled plugin agent-scoped skills (e.g. `computer-use` from
        // Freefall/CUA) when the plugin is enabled and the user has not explicitly disabled the skill.
        for sk in &all {
            if sk.managed_by == "plugin"
                && sk.name == "computer-use"
                && !disabled.contains(&sk.name)
                && !active_names.contains(&sk.name)
            {
                active_names.push(sk.name.clone());
            }
        }

        if active_names.is_empty() {
            return String::new();
        }
        let mut sections = Vec::new();
        for name in active_names {
            if let Some(sk) = all.iter().find(|s| s.name == name) {
                if let Ok(body) = std::fs::read_to_string(&sk.skill_md_path) {
                    let trimmed = body.trim();
                    if !trimmed.is_empty() {
                        sections.push(format!(
                            "<skill name=\"{}\">\n{}\n</skill>",
                            sk.name, trimmed
                        ));
                    }
                }
            }
        }
        if sections.is_empty() {
            String::new()
        } else {
            format!("<active_skills>\n{}\n</active_skills>", sections.join("\n\n"))
        }
    }

    /// Returns ACP-safe skill metadata summaries ONLY (strictly excludes full local `SKILL.md` bodies!).
    pub fn list_acp_safe_summaries(&self, agent_id: &str) -> Vec<Value> {
        let bindings = self.load_agent_bindings();
        let allowed: HashSet<String> = bindings
            .get(agent_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        self.list_global_skills()
            .into_iter()
            .filter(|s| !s.disabled && allowed.contains(&s.name))
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "category": s.category,
                })
            })
            .collect()
    }

    fn build_unified_item(
        &self,
        sk: &DiscoveredSkill,
        agent_id: &str,
        disabled_set: &HashSet<String>,
        bindings: &HashMap<String, Vec<String>>,
    ) -> Value {
        let assigned_agents: Vec<String> = bindings
            .iter()
            .filter(|(_, list)| list.iter().any(|n| n == &sk.name))
            .map(|(aid, _)| aid.clone())
            .collect();
        let assigned = assigned_agents.iter().any(|a| a == agent_id);
        let is_disabled = disabled_set.contains(&sk.name);
        let mut item = json!({
            "agentId": agent_id,
            "name": sk.name,
            "description": sk.description,
            "path": sk.skill_md_path.display().to_string(),
            "skillRoot": sk.skill_root.display().to_string(),
            "category": sk.category,
            "platforms": sk.platforms,
            "allowedTools": sk.allowed_tools,
            "canonicalPath": sk.skill_root.display().to_string(),
            "sourceType": sk.source_type,
            "assigned": assigned,
            "assignedAgentIds": assigned_agents,
            "disabled": is_disabled,
            "deepchatDisabled": is_disabled,
            "agentLinks": {},
            "mutable": sk.mutable,
        });
        if let Some(ref pid) = sk.owner_plugin_id {
            item["ownerPluginId"] = json!(pid);
        }
        item
    }

    fn get_extension_config_sync(&self, agent_id: &str, name: &str) -> Value {
        let key = format!("skills.ext.{agent_id}.{name}");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, &key).unwrap_or_else(|| {
                json!({
                    "version": 1,
                    "env": {},
                    "runtimePolicy": { "python": "auto", "node": "auto" },
                    "scriptOverrides": {},
                })
            }))
        })
        .unwrap_or_else(|_| {
            json!({
                "version": 1,
                "env": {},
                "runtimePolicy": { "python": "auto", "node": "auto" },
                "scriptOverrides": {},
            })
        })
    }

    fn save_extension_config_sync(
        &self,
        agent_id: &str,
        name: &str,
        config: &Value,
    ) -> Result<(), String> {
        let key = format!("skills.ext.{agent_id}.{name}");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, &key, config, false)
        })
    }

    fn get_sync_dir_config_sync(&self) -> Option<Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "skills.syncConfig"))
        })
        .ok()
        .flatten()
        .filter(|v| v.is_object())
    }

    fn save_sync_dir_config_sync(&self, config: &Value) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "skills.syncConfig", config, false)
        })
    }

    fn scan_external_tool(tool: &ExternalToolDef, project_root: Option<&str>) -> Value {
        let resolved_dir = if tool.is_project_level {
            match project_root {
                Some(root) => Path::new(root).join(tool.skills_dir),
                None => {
                    return json!({
                        "toolId": tool.id,
                        "toolName": tool.name,
                        "available": false,
                        "skillsDir": tool.skills_dir,
                        "skills": [],
                    });
                }
            }
        } else {
            expand_tilde_path(tool.skills_dir)
        };

        if !resolved_dir.is_dir() {
            return json!({
                "toolId": tool.id,
                "toolName": tool.name,
                "available": false,
                "skillsDir": resolved_dir.display().to_string(),
                "skills": [],
            });
        }

        let mut skills = Vec::new();
        if tool.file_pattern.contains('/') {
            let target_file = tool.file_pattern.split('/').next_back().unwrap_or("SKILL.md");
            if let Ok(entries) = std::fs::read_dir(&resolved_dir) {
                for entry in entries.flatten() {
                    let sub = entry.path();
                    if !sub.is_dir() {
                        continue;
                    }
                    let sf = sub.join(target_file);
                    if !sf.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let content = std::fs::read_to_string(&sf).unwrap_or_default();
                    let fm = parse_skill_frontmatter(&content);
                    let mtime_iso = file_mtime_iso(&sf);
                    skills.push(json!({
                        "name": normalize_skill_name(&name),
                        "description": fm.description,
                        "path": sf.display().to_string(),
                        "format": tool.format,
                        "lastModified": mtime_iso,
                    }));
                }
            }
        } else {
            let suffix = tool.file_pattern.trim_start_matches('*');
            if let Ok(entries) = std::fs::read_dir(&resolved_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    if !fname.ends_with(suffix) {
                        continue;
                    }
                    let raw_name = fname.strip_suffix(suffix).unwrap_or(&fname);
                    let content = std::fs::read_to_string(&p).unwrap_or_default();
                    let fm = parse_skill_frontmatter(&content);
                    let mtime_iso = file_mtime_iso(&p);
                    skills.push(json!({
                        "name": normalize_skill_name(raw_name),
                        "description": fm.description,
                        "path": p.display().to_string(),
                        "format": tool.format,
                        "lastModified": mtime_iso,
                    }));
                }
            }
        }
        skills.sort_by(|a, b| {
            a.get("name")
                .and_then(Value::as_str)
                .cmp(&b.get("name").and_then(Value::as_str))
        });

        json!({
            "toolId": tool.id,
            "toolName": tool.name,
            "available": true,
            "skillsDir": resolved_dir.display().to_string(),
            "skills": skills,
        })
    }

    fn scan_all_external_tools_sync(&self) -> (Vec<Value>, Vec<Value>) {
        let mut results = Vec::new();
        for tool in EXTERNAL_TOOLS {
            if tool.is_project_level {
                continue;
            }
            results.push(Self::scan_external_tool(tool, None));
        }
        let seen: HashMap<String, HashSet<String>> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                Ok(get_app_setting(conn, "skillSync.seenSkills")
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default())
            })
            .unwrap_or_default();

        let mut discoveries = Vec::new();
        for res in &results {
            let tid = res.get("toolId").and_then(Value::as_str).unwrap_or("");
            let tname = res.get("toolName").and_then(Value::as_str).unwrap_or(tid);
            let known = seen.get(tid);
            let new_skills: Vec<Value> = res
                .get("skills")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter(|sk| {
                            let n = sk.get("name").and_then(Value::as_str).unwrap_or("");
                            !known.is_some_and(|set| set.contains(n))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if !new_skills.is_empty() {
                discoveries.push(json!({
                    "toolId": tid,
                    "toolName": tname,
                    "newSkills": new_skills,
                }));
            }
        }
        if let Ok(mut g) = self.last_discoveries.lock() {
            *g = discoveries.clone();
        }
        (results, discoveries)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === Public Strict Skill Routes (5 routes) ===
            "skills.listPublic" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let disabled = self.load_disabled_set();
                let bindings = self.load_agent_bindings();
                let enabled_set: HashSet<String> = bindings
                    .get(agent_id)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let all = self.discover_all_skills(None);
                let truncated = all.len() > PUBLIC_SKILL_LIST_MAX_ITEMS;
                let skills: Vec<Value> = all
                    .into_iter()
                    .take(PUBLIC_SKILL_LIST_MAX_ITEMS)
                    .map(|s| {
                        let (desc, desc_trunc) = truncate_str(&s.description, 1024);
                        json!({
                            "agentId": agent_id,
                            "name": s.name,
                            "description": desc,
                            "category": s.category,
                            "platforms": s.platforms,
                            "allowedTools": s.allowed_tools,
                            "sourceType": s.source_type,
                            "enabled": !disabled.contains(&s.name) && enabled_set.contains(&s.name),
                            "mutable": s.mutable,
                            "managedBy": s.managed_by,
                            "metadataTruncated": desc_trunc,
                        })
                    })
                    .collect();
                Some(Ok(json!({ "skills": skills, "truncated": truncated })))
            }
            "skills.installPublicUrl" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
                let overwrite = input
                    .get("overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let strategy = if overwrite { "overwrite" } else { "error" };
                match self.install_from_url_inner(url, strategy, None).await {
                    Ok((name, _, _)) => {
                        self.emit_catalog_changed("installed", Some(&name), Some(vec![agent_id.into()]));
                        Some(Ok(json!({
                            "agentId": agent_id,
                            "name": name,
                            "installed": true,
                        })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "skills.installUpload" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let filename = input.get("filename").and_then(Value::as_str).unwrap_or("");
                let overwrite = input
                    .get("overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let strategy = if overwrite { "overwrite" } else { "error" };
                let candidate_paths = [
                    self.storage.user_data_dir.join("uploads").join(filename),
                    self.storage.user_data_dir.join("temp").join(filename),
                ];
                let Some(found) = candidate_paths.into_iter().find(|p| p.is_file()) else {
                    return Some(Err(format!("Uploaded archive not found: {filename}")));
                };
                let bytes = match std::fs::read(&found) {
                    Ok(b) => b,
                    Err(e) => return Some(Err(e.to_string())),
                };
                let fallback = filename.trim_end_matches(".zip");
                match self.install_from_zip_bytes(&bytes, fallback, strategy, None, "zip-install") {
                    Ok((name, _, _)) => {
                        self.emit_catalog_changed("installed", Some(&name), Some(vec![agent_id.into()]));
                        Some(Ok(json!({
                            "agentId": agent_id,
                            "name": name,
                            "installed": true,
                        })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "skills.setPublicStatus" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut bindings = self.load_agent_bindings();
                let list = bindings.entry(agent_id.to_string()).or_default();
                if enabled {
                    if !list.iter().any(|s| s == name) {
                        list.push(name.to_string());
                    }
                } else {
                    list.retain(|s| s != name);
                }
                let res = self.save_agent_bindings(&bindings).map(|_| {
                    self.emit_catalog_changed(
                        "assignments-updated",
                        Some(name),
                        Some(vec![agent_id.into()]),
                    );
                    json!({ "agentId": agent_id, "name": name, "enabled": enabled })
                });
                Some(res)
            }
            "skills.uninstallPublic" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                if !is_valid_skill_name(name) {
                    return Some(Err("invalid skill name".into()));
                }
                self.remove_user_skill_files_and_bindings(name);
                self.emit_catalog_changed(
                    "uninstalled",
                    Some(name),
                    Some(vec![agent_id.into()]),
                );
                Some(Ok(json!({
                    "agentId": agent_id,
                    "name": name,
                    "removed": true,
                })))
            }

            // === Metadata, Catalog, Listing ===
            "skills.listMetadata" => {
                let skills: Vec<Value> = self
                    .discover_all_skills(None)
                    .into_iter()
                    .map(|s| {
                        let mut m = json!({
                            "name": s.name,
                            "description": s.description,
                            "path": s.skill_md_path.display().to_string(),
                            "skillRoot": s.skill_root.display().to_string(),
                            "category": s.category,
                            "platforms": s.platforms,
                            "allowedTools": s.allowed_tools,
                            "readOnly": !s.mutable,
                        });
                        if let Some(pid) = s.owner_plugin_id {
                            m["ownerPluginId"] = json!(pid);
                        }
                        if let Some(pr) = s.project_root {
                            m["projectRoot"] = json!(pr);
                        }
                        m
                    })
                    .collect();
                Some(Ok(json!({ "skills": skills })))
            }
            "skills.listCatalog" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let workspace_path = input.get("workspacePath").and_then(Value::as_str);
                let disabled = self.load_disabled_set();
                let bindings = self.load_agent_bindings();
                let skills: Vec<Value> = self
                    .discover_all_skills(workspace_path)
                    .iter()
                    .map(|s| self.build_unified_item(s, agent_id, &disabled, &bindings))
                    .collect();
                Some(Ok(json!({ "skills": skills })))
            }
            "skills.listAll" => {
                let disabled = self.load_disabled_set();
                let bindings = self.load_agent_bindings();
                let skills: Vec<Value> = self
                    .discover_all_skills(None)
                    .iter()
                    .map(|s| self.build_unified_item(s, "deepchat", &disabled, &bindings))
                    .collect();
                Some(Ok(json!({ "skills": skills })))
            }

            // === Assignments, Disable, Delete, Directory ===
            "skills.setAssignments" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let skill_names: Vec<String> = input
                    .get("skillNames")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut bindings = self.load_agent_bindings();
                bindings.insert(agent_id.to_string(), skill_names.clone());
                let res = self.save_agent_bindings(&bindings).map(|_| {
                    self.emit_catalog_changed(
                        "assignments-updated",
                        None,
                        Some(vec![agent_id.into()]),
                    );
                    json!({ "skillNames": skill_names })
                });
                Some(res)
            }
            "skills.delete" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                if !is_valid_skill_name(name) {
                    return Some(Ok(json!({
                        "result": {
                            "success": false,
                            "skillName": name,
                            "error": "Invalid skill name",
                            "errorCode": "invalid_skill",
                        }
                    })));
                }
                let bindings = self.load_agent_bindings();
                let affected: Vec<String> = bindings
                    .iter()
                    .filter(|(_, list)| list.iter().any(|s| s == name))
                    .map(|(aid, _)| aid.clone())
                    .collect();
                self.remove_user_skill_files_and_bindings(name);
                self.emit_catalog_changed("uninstalled", Some(name), Some(affected.clone()));
                Some(Ok(json!({
                    "result": {
                        "success": true,
                        "skillName": name,
                        "affectedAgentIds": affected,
                    }
                })))
            }
            "skills.setDisabled" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let disabled = input
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut set = self.load_disabled_set();
                if disabled {
                    set.insert(name.to_string());
                } else {
                    set.remove(name);
                }
                let res = self.save_disabled_set(&set).map(|_| {
                    self.emit_catalog_changed(
                        "metadata-updated",
                        Some(name),
                        Some(vec![agent_id.into()]),
                    );
                    json!({ "saved": true })
                });
                Some(res)
            }
            "skills.getDirectory" => {
                let dir = self.skills_root();
                let _ = std::fs::create_dir_all(&dir);
                Some(Ok(json!({ "path": dir.display().to_string() })))
            }

            // === Installers (Folder, Zip, URL, Git) ===
            "skills.installFromFolder" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let folder = input
                    .get("folderPath")
                    .or_else(|| input.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let assign = input
                    .get("assignToAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let overwrite = input
                    .pointer("/options/overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target_override = input
                    .pointer("/options/targetName")
                    .and_then(Value::as_str);
                let strategy = if overwrite { "overwrite" } else { "error" };
                match self.install_folder_inner(
                    Path::new(folder),
                    strategy,
                    target_override,
                    "folder-install",
                ) {
                    Ok((name, _, target_path)) => {
                        if assign {
                            self.assign_skill_to_agent(agent_id, &name);
                        }
                        self.emit_catalog_changed("installed", Some(&name), Some(vec![agent_id.into()]));
                        Some(Ok(json!({
                            "result": {
                                "success": true,
                                "skillName": name,
                                "targetPath": target_path.display().to_string(),
                            }
                        })))
                    }
                    Err(e) => Some(Ok(json!({
                        "result": {
                            "success": false,
                            "error": e,
                            "errorCode": if e.contains("already exists") { "conflict" } else { "invalid_skill" },
                        }
                    }))),
                }
            }
            "skills.installFromZip" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let zip_path = input.get("zipPath").and_then(Value::as_str).unwrap_or("");
                let assign = input
                    .get("assignToAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let overwrite = input
                    .pointer("/options/overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target_override = input
                    .pointer("/options/targetName")
                    .and_then(Value::as_str);
                let strategy = if overwrite { "overwrite" } else { "error" };
                let bytes = match std::fs::read(zip_path) {
                    Ok(b) => b,
                    Err(e) => {
                        return Some(Ok(json!({
                            "result": {
                                "success": false,
                                "error": format!("Failed reading zip: {e}"),
                                "errorCode": "not_found",
                            }
                        })));
                    }
                };
                let fallback = Path::new(zip_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("zip-skill");
                match self.install_from_zip_bytes(
                    &bytes,
                    fallback,
                    strategy,
                    target_override,
                    "zip-install",
                ) {
                    Ok((name, _, target_path)) => {
                        if assign {
                            self.assign_skill_to_agent(agent_id, &name);
                        }
                        self.emit_catalog_changed("installed", Some(&name), Some(vec![agent_id.into()]));
                        Some(Ok(json!({
                            "result": {
                                "success": true,
                                "skillName": name,
                                "targetPath": target_path.display().to_string(),
                            }
                        })))
                    }
                    Err(e) => Some(Ok(json!({
                        "result": {
                            "success": false,
                            "error": e,
                            "errorCode": if e.contains("already exists") { "conflict" } else { "invalid_skill" },
                        }
                    }))),
                }
            }
            "skills.installFromUrl" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
                let assign = input
                    .get("assignToAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let overwrite = input
                    .pointer("/options/overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let target_override = input
                    .pointer("/options/targetName")
                    .and_then(Value::as_str);
                let strategy = if overwrite { "overwrite" } else { "error" };
                match self
                    .install_from_url_inner(url, strategy, target_override)
                    .await
                {
                    Ok((name, _, target_path)) => {
                        if assign {
                            self.assign_skill_to_agent(agent_id, &name);
                        }
                        self.emit_catalog_changed("installed", Some(&name), Some(vec![agent_id.into()]));
                        Some(Ok(json!({
                            "result": {
                                "success": true,
                                "skillName": name,
                                "targetPath": target_path.display().to_string(),
                            }
                        })))
                    }
                    Err(e) => Some(Ok(json!({
                        "result": {
                            "success": false,
                            "error": e,
                            "errorCode": if e.contains("already exists") { "conflict" } else { "io_error" },
                        }
                    }))),
                }
            }
            "skills.scanGitRepo" => {
                let repo_url = input.get("repoUrl").and_then(Value::as_str).unwrap_or("");
                let tmp_clone = self
                    .storage
                    .user_data_dir
                    .join("temp")
                    .join(format!("git-scan-{}", uuid::Uuid::new_v4()));
                let clone_res = clone_git_repo_shallow(repo_url, &tmp_clone).await;
                if let Err(e) = clone_res {
                    let _ = std::fs::remove_dir_all(&tmp_clone);
                    return Some(Err(e));
                }
                let existing: HashSet<String> = self
                    .discover_all_skills(None)
                    .into_iter()
                    .map(|s| s.name)
                    .collect();
                let (repo_format, items) = scan_git_repo_dir(&tmp_clone, &existing);
                let _ = std::fs::remove_dir_all(&tmp_clone);
                Some(Ok(json!({
                    "result": {
                        "repoUrl": repo_url,
                        "repoFormat": repo_format,
                        "skills": items,
                    }
                })))
            }
            "skills.installFromGit" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let repo_url = input.get("repoUrl").and_then(Value::as_str).unwrap_or("");
                let wanted: HashSet<String> = input
                    .get("skillNames")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let strategy = input
                    .get("strategy")
                    .and_then(Value::as_str)
                    .unwrap_or("rename");
                let assign = input
                    .get("assignToAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let tmp_clone = self
                    .storage
                    .user_data_dir
                    .join("temp")
                    .join(format!("git-inst-{}", uuid::Uuid::new_v4()));
                if let Err(e) = clone_git_repo_shallow(repo_url, &tmp_clone).await {
                    let _ = std::fs::remove_dir_all(&tmp_clone);
                    return Some(Err(e));
                }
                let mut results = Vec::new();
                for (name, path) in find_git_repo_skill_dirs(&tmp_clone) {
                    if !wanted.is_empty() && !wanted.contains(&name) {
                        continue;
                    }
                    match self.install_folder_inner(&path, strategy, Some(&name), "git-install") {
                        Ok((installed_name, skipped, target_path)) => {
                            if !skipped && assign {
                                self.assign_skill_to_agent(agent_id, &installed_name);
                            }
                            results.push(json!({
                                "success": !skipped,
                                "sourceSkillName": name,
                                "skillName": installed_name,
                                "targetPath": target_path.display().to_string(),
                            }));
                        }
                        Err(e) => {
                            results.push(json!({
                                "success": false,
                                "sourceSkillName": name,
                                "error": e,
                                "errorCode": "io_error",
                            }));
                        }
                    }
                }
                let _ = std::fs::remove_dir_all(&tmp_clone);
                self.emit_catalog_changed("git-installed", None, Some(vec![agent_id.into()]));
                Some(Ok(json!({ "results": results })))
            }

            // === Sync Directory Config & Export/Import (6 routes) ===
            "skills.getSyncConfig" => {
                Some(Ok(json!({ "config": self.get_sync_dir_config_sync() })))
            }
            "skills.setSyncDirectory" => {
                let dir = input
                    .get("skillsDirectory")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let prev = self.get_sync_dir_config_sync();
                let cfg = json!({
                    "skillsDirectory": dir,
                    "layout": "multi-skill-repo",
                    "lastExportAt": prev.as_ref().and_then(|p| p.get("lastExportAt").cloned()).unwrap_or(Value::Null),
                    "lastImportAt": prev.as_ref().and_then(|p| p.get("lastImportAt").cloned()).unwrap_or(Value::Null),
                });
                let res = self.save_sync_dir_config_sync(&cfg).map(|_| {
                    self.emit_catalog_changed("sync-directory-updated", None, None);
                    json!({ "config": cfg })
                });
                Some(res)
            }
            "skills.previewSyncDirectoryExport" => {
                let Some(cfg) = self.get_sync_dir_config_sync() else {
                    return Some(Err("Skills sync directory not configured".into()));
                };
                let sync_dir = cfg
                    .get("skillsDirectory")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let wanted: Vec<String> = input
                    .get("skillNames")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let all = self.discover_all_skills(None);
                let mut items = Vec::new();
                for name in wanted {
                    if let Some(sk) = all.iter().find(|s| s.name == name) {
                        let target = Path::new(sync_dir).join(&name);
                        let state = if !target.exists() {
                            "new"
                        } else if files_content_equal(&sk.skill_md_path, &target.join("SKILL.md")) {
                            "same"
                        } else {
                            "modified"
                        };
                        items.push(json!({
                            "name": name,
                            "state": state,
                            "sourcePath": sk.skill_root.display().to_string(),
                            "targetPath": target.display().to_string(),
                        }));
                    }
                }
                Some(Ok(json!({
                    "preview": {
                        "skillsDirectory": sync_dir,
                        "items": items,
                    }
                })))
            }
            "skills.executeSyncDirectoryExport" => {
                let Some(mut cfg) = self.get_sync_dir_config_sync() else {
                    return Some(Err("Skills sync directory not configured".into()));
                };
                let sync_dir = cfg
                    .get("skillsDirectory")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let wanted: Vec<String> = input
                    .get("skillNames")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let all = self.discover_all_skills(None);
                let mut exported = 0u64;
                let mut skipped = 0u64;
                let mut failed = Vec::new();
                for name in wanted {
                    if let Some(sk) = all.iter().find(|s| s.name == name) {
                        let target = Path::new(&sync_dir).join(&name);
                        match copy_dir_recursive(&sk.skill_root, &target) {
                            Ok(()) => exported += 1,
                            Err(e) => failed.push(json!({ "skillName": name, "reason": e })),
                        }
                    } else {
                        skipped += 1;
                    }
                }
                cfg["lastExportAt"] = json!(Utc::now().to_rfc3339());
                let _ = self.save_sync_dir_config_sync(&cfg);
                Some(Ok(json!({
                    "result": {
                        "success": failed.is_empty(),
                        "exported": exported,
                        "skipped": skipped,
                        "failed": failed,
                    }
                })))
            }
            "skills.previewSyncDirectoryImport" => {
                let Some(cfg) = self.get_sync_dir_config_sync() else {
                    return Some(Err("Skills sync directory not configured".into()));
                };
                let sync_dir = cfg
                    .get("skillsDirectory")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut items = Vec::new();
                if let Ok(entries) = std::fs::read_dir(sync_dir) {
                    for entry in entries.flatten() {
                        let src = entry.path();
                        if !src.is_dir() || !src.join("SKILL.md").is_file() {
                            continue;
                        }
                        let raw_name = entry.file_name().to_string_lossy().into_owned();
                        let name = normalize_skill_name(&raw_name);
                        let target = self.skills_root().join(&name);
                        let state = if !target.exists() {
                            "new"
                        } else if files_content_equal(&src.join("SKILL.md"), &target.join("SKILL.md"))
                        {
                            "same"
                        } else {
                            "conflict"
                        };
                        items.push(json!({
                            "name": name,
                            "state": state,
                            "sourcePath": src.display().to_string(),
                            "targetPath": target.display().to_string(),
                        }));
                    }
                }
                Some(Ok(json!({
                    "preview": {
                        "skillsDirectory": sync_dir,
                        "items": items,
                    }
                })))
            }
            "skills.executeSyncDirectoryImport" => {
                let Some(mut cfg) = self.get_sync_dir_config_sync() else {
                    return Some(Err("Skills sync directory not configured".into()));
                };
                let sync_dir = cfg
                    .get("skillsDirectory")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let wanted: Vec<String> = input
                    .get("skillNames")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let strategy = input
                    .get("strategy")
                    .and_then(Value::as_str)
                    .unwrap_or("rename");
                let mut imported = 0u64;
                let mut skipped = 0u64;
                let mut failed = Vec::new();
                for name in wanted {
                    let src = Path::new(&sync_dir).join(&name);
                    match self.install_folder_inner(&src, strategy, Some(&name), "imported") {
                        Ok((_, was_skipped, _)) => {
                            if was_skipped {
                                skipped += 1;
                            } else {
                                imported += 1;
                            }
                        }
                        Err(e) => failed.push(json!({ "skillName": name, "reason": e })),
                    }
                }
                cfg["lastImportAt"] = json!(Utc::now().to_rfc3339());
                let _ = self.save_sync_dir_config_sync(&cfg);
                self.emit_catalog_changed("sync-imported", None, None);
                Some(Ok(json!({
                    "result": {
                        "success": failed.is_empty(),
                        "imported": imported,
                        "skipped": skipped,
                        "failed": failed,
                    }
                })))
            }

            // === File Operations, Folder Tree, Extensions, Scripts ===
            "skills.uninstall" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                if !is_valid_skill_name(name) {
                    return Some(Ok(json!({
                        "result": {
                            "success": false,
                            "skillName": name,
                            "error": "Invalid skill name",
                            "errorCode": "invalid_skill",
                        }
                    })));
                }
                self.remove_user_skill_files_and_bindings(name);
                self.emit_catalog_changed(
                    "uninstalled",
                    Some(name),
                    Some(vec![agent_id.into()]),
                );
                Some(Ok(json!({
                    "result": {
                        "success": true,
                        "skillName": name,
                    }
                })))
            }
            "skills.readFile" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let rel = input
                    .get("filePath")
                    .and_then(Value::as_str)
                    .unwrap_or("SKILL.md");
                if !is_valid_skill_name(name) || rel.contains("..") {
                    return Some(Err("invalid skill file path".into()));
                }
                let Some(sk) = self.find_skill(name, None) else {
                    return Some(Err(format!("Skill not found: {name}")));
                };
                let p = sk.skill_root.join(rel);
                Some(
                    std::fs::read_to_string(p)
                        .map(|c| json!({ "content": c }))
                        .map_err(|e| e.to_string()),
                )
            }
            "skills.updateFile" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let rel = input
                    .get("filePath")
                    .and_then(Value::as_str)
                    .unwrap_or("SKILL.md");
                let content = input.get("content").and_then(Value::as_str).unwrap_or("");
                if !is_valid_skill_name(name) || rel.contains("..") {
                    return Some(Ok(json!({
                        "result": {
                            "success": false,
                            "skillName": name,
                            "error": "Invalid skill file path",
                            "errorCode": "invalid_skill",
                        }
                    })));
                }
                let target_dir = self.skills_root().join(name);
                if let Err(e) = std::fs::create_dir_all(&target_dir) {
                    return Some(Ok(json!({
                        "result": { "success": false, "skillName": name, "error": e.to_string(), "errorCode": "io_error" }
                    })));
                }
                let p = target_dir.join(rel);
                match std::fs::write(&p, content) {
                    Ok(()) => {
                        self.emit_catalog_changed(
                            "metadata-updated",
                            Some(name),
                            Some(vec![agent_id.into()]),
                        );
                        Some(Ok(json!({
                            "result": {
                                "success": true,
                                "skillName": name,
                                "targetPath": p.display().to_string(),
                            }
                        })))
                    }
                    Err(e) => Some(Ok(json!({
                        "result": { "success": false, "skillName": name, "error": e.to_string(), "errorCode": "io_error" }
                    }))),
                }
            }
            "skills.saveWithExtension" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").and_then(Value::as_str).unwrap_or("");
                let config = input.get("config").cloned().unwrap_or_else(|| json!({}));
                if !is_valid_skill_name(name) {
                    return Some(Ok(json!({
                        "result": { "success": false, "skillName": name, "error": "Invalid skill name", "errorCode": "invalid_skill" }
                    })));
                }
                let target_dir = self.skills_root().join(name);
                let _ = std::fs::create_dir_all(&target_dir);
                let p = target_dir.join("SKILL.md");
                if let Err(e) = std::fs::write(&p, content) {
                    return Some(Ok(json!({
                        "result": { "success": false, "skillName": name, "error": e.to_string(), "errorCode": "io_error" }
                    })));
                }
                let _ = self.save_extension_config_sync(agent_id, name, &config);
                self.emit_catalog_changed(
                    "metadata-updated",
                    Some(name),
                    Some(vec![agent_id.into()]),
                );
                Some(Ok(json!({
                    "result": {
                        "success": true,
                        "skillName": name,
                        "targetPath": p.display().to_string(),
                    }
                })))
            }
            "skills.getFolderTree" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let nodes = self
                    .find_skill(name, None)
                    .map(|sk| build_folder_tree(&sk.skill_root, 0))
                    .unwrap_or_default();
                Some(Ok(json!({ "nodes": nodes })))
            }
            "skills.openFolder" => {
                let dir = self.skills_root();
                let _ = std::fs::create_dir_all(&dir);
                if let Some(ctx) = self.ctx.get() {
                    let _ = ctx.host.open_path(&dir.display().to_string());
                }
                Some(Ok(json!({ "opened": true })))
            }
            "skills.getExtension" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({
                    "config": self.get_extension_config_sync(agent_id, name)
                })))
            }
            "skills.saveExtension" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let config = input.get("config").cloned().unwrap_or_else(|| json!({}));
                let res = self.save_extension_config_sync(agent_id, name, &config).map(|_| {
                    self.emit_catalog_changed(
                        "metadata-updated",
                        Some(name),
                        Some(vec![agent_id.into()]),
                    );
                    json!({ "saved": true })
                });
                Some(res)
            }
            "skills.listScripts" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let ext = self.get_extension_config_sync(agent_id, name);
                let overrides = ext.get("scriptOverrides").and_then(Value::as_object);
                let scripts = self
                    .find_skill(name, None)
                    .map(|sk| list_skill_scripts_in_dir(&sk.skill_root, overrides))
                    .unwrap_or_default();
                Some(Ok(json!({ "scripts": scripts })))
            }

            // === Session Active Skills (3 routes) ===
            "skills.getActive" => {
                let cid = input
                    .get("conversationId")
                    .or_else(|| input.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let active = self
                    .load_session_active_skills_from_db(cid)
                    .or_else(|| {
                        self.session_snapshots
                            .lock()
                            .ok()
                            .and_then(|g| g.get(cid).cloned())
                    })
                    .unwrap_or_default();
                Some(Ok(json!({ "skills": active })))
            }
            "skills.setActive" => {
                let cid = input
                    .get("conversationId")
                    .or_else(|| input.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let names: Vec<String> = input
                    .get("skills")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Ok(mut g) = self.session_snapshots.lock() {
                    g.insert(cid.to_string(), names.clone());
                }
                self.save_session_active_skills_to_db(cid, &names);
                self.emit(
                    "skills.session.changed",
                    json!({
                        "conversationId": cid,
                        "skills": names,
                        "change": "activated",
                        "version": self.next_version(),
                    }),
                );
                Some(Ok(json!({ "skills": names })))
            }
            "skills.removeActive" => {
                let cid = input
                    .get("conversationId")
                    .or_else(|| input.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let name = input
                    .get("skill")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut current = self
                    .load_session_active_skills_from_db(cid)
                    .or_else(|| {
                        self.session_snapshots
                            .lock()
                            .ok()
                            .and_then(|g| g.get(cid).cloned())
                    })
                    .unwrap_or_default();
                current.retain(|s| s != name);
                if let Ok(mut g) = self.session_snapshots.lock() {
                    g.insert(cid.to_string(), current.clone());
                }
                self.save_session_active_skills_to_db(cid, &current);
                self.emit(
                    "skills.session.changed",
                    json!({
                        "conversationId": cid,
                        "skills": current,
                        "change": "deactivated",
                        "version": self.next_version(),
                    }),
                );
                Some(Ok(json!({ "skills": current })))
            }

            // === External Agent Skill Import (3 routes) ===
            "skills.listAgentImportSources" => {
                let mut sources = Vec::new();
                for tool in EXTERNAL_TOOLS {
                    if tool.is_project_level {
                        continue;
                    }
                    let scan = Self::scan_external_tool(tool, None);
                    let available = scan
                        .get("available")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let count = scan
                        .get("skills")
                        .and_then(Value::as_array)
                        .map(|a| a.len())
                        .unwrap_or(0);
                    sources.push(json!({
                        "id": format!("external:{}", tool.id),
                        "source": { "kind": "external", "toolId": tool.id },
                        "name": tool.name,
                        "available": available,
                        "skillCount": count,
                    }));
                }
                Some(Ok(json!({ "sources": sources })))
            }
            "skills.previewAgentImport" => {
                let tool_id = input
                    .pointer("/source/toolId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let filter_names: Option<HashSet<String>> = input
                    .get("skillNames")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    });
                let Some(tool) = EXTERNAL_TOOLS.iter().find(|t| t.id == tool_id) else {
                    return Some(Err(format!("Unknown external skill tool: {tool_id}")));
                };
                let scan = Self::scan_external_tool(tool, None);
                let existing_map: HashMap<String, DiscoveredSkill> = self
                    .discover_all_skills(None)
                    .into_iter()
                    .map(|s| (s.name.clone(), s))
                    .collect();
                let bindings = self.load_agent_bindings();
                let mut items = Vec::new();
                if let Some(arr) = scan.get("skills").and_then(Value::as_array) {
                    for sk in arr {
                        let name = sk.get("name").and_then(Value::as_str).unwrap_or("");
                        if let Some(ref flt) = filter_names {
                            if !flt.contains(name) {
                                continue;
                            }
                        }
                        let desc = sk.get("description").and_then(Value::as_str).unwrap_or("");
                        let path_str = sk.get("path").and_then(Value::as_str).unwrap_or("");
                        let (status, suggested, affected) = if let Some(ex) = existing_map.get(name)
                        {
                            let aff: Vec<String> = bindings
                                .iter()
                                .filter(|(_, list)| list.iter().any(|n| n == name))
                                .map(|(aid, _)| aid.clone())
                                .collect();
                            if files_content_equal(Path::new(path_str), &ex.skill_md_path) {
                                ("same", None, aff)
                            } else {
                                ("conflict", Some(format!("{name}-imported")), aff)
                            }
                        } else {
                            ("ready", None, Vec::new())
                        };
                        let mut item = json!({
                            "name": name,
                            "description": desc,
                            "status": status,
                            "affectedAgentIds": affected,
                        });
                        if let Some(s) = suggested {
                            item["suggestedTargetName"] = json!(s);
                        }
                        items.push(item);
                    }
                }
                Some(Ok(json!({
                    "preview": {
                        "source": { "kind": "external", "toolId": tool_id },
                        "items": items,
                    }
                })))
            }
            "skills.executeAgentImport" => {
                let tool_id = input
                    .pointer("/source/toolId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Some(tool) = EXTERNAL_TOOLS.iter().find(|t| t.id == tool_id) else {
                    return Some(Err(format!("Unknown external skill tool: {tool_id}")));
                };
                let scan = Self::scan_external_tool(tool, None);
                let skill_paths: HashMap<String, PathBuf> = scan
                    .get("skills")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|sk| {
                                let n = sk.get("name").and_then(Value::as_str)?;
                                let p = sk.get("path").and_then(Value::as_str)?;
                                Some((n.to_string(), PathBuf::from(p)))
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let selections = input
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut imported = Vec::new();
                let reused: Vec<String> = Vec::new();
                let mut skipped = Vec::new();
                let mut failed = Vec::new();

                for sel in selections {
                    let sname = sel
                        .get("skillName")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let strategy = sel
                        .get("strategy")
                        .and_then(Value::as_str)
                        .unwrap_or("skip");
                    let Some(src_file) = skill_paths.get(sname) else {
                        failed.push(json!({ "skillName": sname, "reason": "Source skill file not found" }));
                        continue;
                    };
                    let install_res = if src_file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
                    {
                        if let Some(parent) = src_file.parent() {
                            self.install_folder_inner(parent, strategy, Some(sname), "imported")
                        } else {
                            Err("Invalid skill parent folder".into())
                        }
                    } else {
                        // Single markdown file: wrap in a temp folder with SKILL.md
                        let tmp = self
                            .storage
                            .user_data_dir
                            .join("temp")
                            .join(format!("ext-import-{}", uuid::Uuid::new_v4()))
                            .join(sname);
                        let _ = std::fs::create_dir_all(&tmp);
                        let copy_res = std::fs::copy(src_file, tmp.join("SKILL.md"))
                            .map_err(|e| e.to_string())
                            .and_then(|_| {
                                self.install_folder_inner(&tmp, strategy, Some(sname), "imported")
                            });
                        if let Some(p) = tmp.parent() {
                            let _ = std::fs::remove_dir_all(p);
                        }
                        copy_res
                    };

                    match install_res {
                        Ok((final_name, was_skipped, _)) => {
                            if was_skipped {
                                skipped.push(sname.to_string());
                            } else {
                                imported.push(final_name);
                            }
                        }
                        Err(e) => failed.push(json!({ "skillName": sname, "reason": e })),
                    }
                }
                if !imported.is_empty() {
                    self.emit_catalog_changed("installed", None, None);
                }
                Some(Ok(json!({
                    "result": {
                        "success": failed.is_empty(),
                        "imported": imported,
                        "reused": reused,
                        "skipped": skipped,
                        "failed": failed,
                    }
                })))
            }

            // === skillSync.* (4 routes — exact Zod contracts) ===
            "skillSync.getRegisteredTools" => {
                let tools: Vec<Value> = EXTERNAL_TOOLS
                    .iter()
                    .map(|t| {
                        let mut obj = json!({
                            "id": t.id,
                            "name": t.name,
                            "skillsDir": t.skills_dir,
                            "filePattern": t.file_pattern,
                            "format": t.format,
                            "capabilities": {
                                "hasFrontmatter": t.has_frontmatter,
                                "supportsName": true,
                                "supportsDescription": true,
                                "supportsTools": t.supports_tools,
                                "supportsModel": t.supports_model,
                                "supportsSubfolders": t.supports_subfolders,
                                "supportsReferences": t.supports_subfolders,
                                "supportsScripts": t.supports_subfolders,
                            },
                        });
                        if t.is_project_level {
                            obj["isProjectLevel"] = json!(true);
                        }
                        obj
                    })
                    .collect();
                Some(Ok(json!({ "tools": tools })))
            }
            "skillSync.scanExternalTools" => {
                self.emit("skillSync.scan.started", json!({ "version": now_ms() }));
                let (results, discoveries) = self.scan_all_external_tools_sync();
                let ts = now_ms();
                self.emit(
                    "skillSync.scan.completed",
                    json!({ "results": results, "version": ts }),
                );
                self.emit(
                    "skillSync.discoveries.changed",
                    json!({ "discoveries": discoveries, "version": ts }),
                );
                Some(Ok(json!({ "results": results })))
            }
            "skillSync.getNewDiscoveries" => {
                let discoveries = self
                    .last_discoveries
                    .lock()
                    .ok()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                Some(Ok(json!({ "discoveries": discoveries })))
            }
            "skillSync.acknowledgeDiscoveries" => {
                let (results, _) = self.scan_all_external_tools_sync();
                let mut seen: HashMap<String, Vec<String>> = HashMap::new();
                for res in &results {
                    let tid = res.get("toolId").and_then(Value::as_str).unwrap_or("");
                    let names: Vec<String> = res
                        .get("skills")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|sk| sk.get("name").and_then(Value::as_str))
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default();
                    if !tid.is_empty() {
                        seen.insert(tid.to_string(), names);
                    }
                }
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "skillSync.seenSkills", &json!(seen), false)
                });
                if let Ok(mut g) = self.last_discoveries.lock() {
                    g.clear();
                }
                self.emit(
                    "skillSync.discoveries.changed",
                    json!({ "discoveries": [], "version": now_ms() }),
                );
                Some(Ok(json!({ "acknowledged": true })))
            }
            _ => None,
        }
    }

    fn remove_user_skill_files_and_bindings(&self, name: &str) {
        let _gate = self.mutation_lock.lock().ok();
        let target = self.skills_root().join(name);
        if target.exists() {
            let _ = std::fs::remove_dir_all(&target);
        }
        let mut bindings = self.load_agent_bindings();
        for list in bindings.values_mut() {
            list.retain(|s| s != name);
        }
        let _ = self.save_agent_bindings(&bindings);
    }
}

struct ParsedFrontmatter {
    name: Option<String>,
    description: String,
    category: Option<String>,
    platforms: Vec<String>,
    allowed_tools: Vec<String>,
}

fn scan_skills_directory(
    root: &Path,
    source_type: &str,
    managed_by: &str,
    owner_plugin_id: Option<String>,
    project_root: Option<String>,
    mutable: bool,
) -> Vec<DiscoveredSkill> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let skill_md = dir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        if raw_name.starts_with('.') {
            continue;
        }
        let norm = normalize_skill_name(&raw_name);
        if !is_valid_skill_name(&norm) {
            continue;
        }
        let content = std::fs::read_to_string(&skill_md).unwrap_or_default();
        let fm = parse_skill_frontmatter(&content);
        out.push(DiscoveredSkill {
            name: norm,
            description: fm.description,
            category: fm.category,
            platforms: fm.platforms,
            allowed_tools: fm.allowed_tools,
            source_type: source_type.to_string(),
            managed_by: managed_by.to_string(),
            owner_plugin_id: owner_plugin_id.clone(),
            skill_root: dir,
            skill_md_path: skill_md,
            project_root: project_root.clone(),
            mutable,
        });
    }
    out
}

fn read_plugin_manifest_info(dir: &Path) -> Option<(String, Vec<String>)> {
    for rel in ["plugin.json", ".codex-plugin/plugin.json"] {
        let p = dir.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(id) = v
                    .get("id")
                    .or_else(|| v.get("name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let platforms = v
                        .pointer("/engines/platforms")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default();
                    return Some((id.to_string(), platforms));
                }
            }
        }
    }
    None
}

fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn normalize_skill_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    cleaned.trim_start_matches(['.', '_', '-']).to_string()
}

fn parse_skill_frontmatter(content: &str) -> ParsedFrontmatter {
    let mut name = None;
    let mut desc = String::new();
    let mut cat = None;
    let mut platforms = Vec::new();
    let mut allowed_tools = Vec::new();

    for line in content.lines().take(40) {
        let trimmed = line.trim();
        if let Some(n) = trimmed.strip_prefix("name:") {
            let val = n.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                name = Some(val.to_string());
            }
        } else if let Some(d) = trimmed.strip_prefix("description:") {
            desc = d.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(c) = trimmed.strip_prefix("category:") {
            let val = c.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                cat = Some(val.to_string());
            }
        } else if let Some(p) = trimmed.strip_prefix("platforms:") {
            platforms = parse_inline_yaml_list(p);
        } else if let Some(t) = trimmed
            .strip_prefix("allowed-tools:")
            .or_else(|| trimmed.strip_prefix("allowedTools:"))
        {
            allowed_tools = parse_inline_yaml_list(t);
        }
    }
    ParsedFrontmatter {
        name,
        description: desc,
        category: cat,
        platforms,
        allowed_tools,
    }
}

fn parse_inline_yaml_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split([',', ' '])
        .map(|s| s.trim().trim_matches('"').trim_matches('\''))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let s_path = entry.path();
        let d_path = dst.join(entry.file_name());
        if s_path.is_dir() {
            copy_dir_recursive(&s_path, &d_path)?;
        } else if s_path.is_file() {
            std::fs::copy(&s_path, &d_path).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn build_folder_tree(dir: &Path, depth: usize) -> Vec<Value> {
    if depth > 8 {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    let mut sorted: Vec<_> = entries.flatten().collect();
    sorted.sort_by_key(|e| e.file_name());
    for entry in sorted {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let children = build_folder_tree(&path, depth + 1);
            nodes.push(json!({
                "name": name,
                "type": "directory",
                "path": path.display().to_string(),
                "children": children,
            }));
        } else if path.is_file() {
            nodes.push(json!({
                "name": name,
                "type": "file",
                "path": path.display().to_string(),
            }));
        }
    }
    nodes
}

fn list_skill_scripts_in_dir(
    root: &Path,
    overrides: Option<&serde_json::Map<String, Value>>,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let runtime = match ext.as_str() {
                "py" => "python",
                "js" | "mjs" | "cjs" | "ts" => "node",
                "sh" | "bash" | "zsh" => "shell",
                _ => continue,
            };
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            let ov = overrides.and_then(|m| m.get(&rel));
            let enabled = ov
                .and_then(|o| o.get("enabled").and_then(Value::as_bool))
                .unwrap_or(true);
            let desc = ov.and_then(|o| o.get("description").and_then(Value::as_str));
            let mut item = json!({
                "name": fname,
                "relativePath": rel,
                "absolutePath": p.display().to_string(),
                "runtime": runtime,
                "enabled": enabled,
            });
            if let Some(d) = desc {
                item["description"] = json!(d);
            }
            out.push(item);
        }
    }
    out.sort_by(|a, b| {
        a.get("relativePath")
            .and_then(Value::as_str)
            .cmp(&b.get("relativePath").and_then(Value::as_str))
    });
    out
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

fn file_mtime_iso(path: &Path) -> String {
    let mtime = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let dt: DateTime<Utc> = mtime.into();
    dt.to_rfc3339()
}

fn files_content_equal(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(ba), Ok(bb)) => ba == bb,
        _ => false,
    }
}

fn truncate_str(s: &str, max_chars: usize) -> (String, bool) {
    let mut count = 0usize;
    for (idx, _) in s.char_indices() {
        if count == max_chars {
            return (s[..idx].to_string(), true);
        }
        count += 1;
    }
    (s.to_string(), false)
}

async fn clone_git_repo_shallow(repo_url: &str, target: &Path) -> Result<(), String> {
    if !(repo_url.starts_with("https://") || repo_url.starts_with("http://") || repo_url.starts_with("git@")) {
        return Err("Invalid git repository URL".into());
    }
    if let Some(p) = target.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let out = Command::new("git")
        .args([
            "clone",
            "--depth",
            "1",
            "--",
            repo_url,
            &target.display().to_string(),
        ])
        .output()
        .await
        .map_err(|e| format!("Failed invoking git clone: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git clone failed: {}", stderr.trim()));
    }
    Ok(())
}

fn find_git_repo_skill_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    if root.join("SKILL.md").is_file() {
        let content = std::fs::read_to_string(root.join("SKILL.md")).unwrap_or_default();
        let fm = parse_skill_frontmatter(&content);
        let name = fm
            .name
            .as_deref()
            .map(normalize_skill_name)
            .filter(|n| is_valid_skill_name(n))
            .unwrap_or_else(|| "git-skill".into());
        found.push((name, root.to_path_buf()));
        return found;
    }
    let search_dirs = [root.to_path_buf(), root.join("skills")];
    let mut seen = HashSet::new();
    for base in search_dirs {
        let Ok(entries) = std::fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p.join("SKILL.md").is_file() {
                let raw = entry.file_name().to_string_lossy().into_owned();
                let norm = normalize_skill_name(&raw);
                if is_valid_skill_name(&norm) && seen.insert(norm.clone()) {
                    found.push((norm, p));
                }
            }
        }
    }
    found
}

fn scan_git_repo_dir(root: &Path, existing: &HashSet<String>) -> (&'static str, Vec<Value>) {
    let dirs = find_git_repo_skill_dirs(root);
    let format = if dirs.len() == 1 && dirs[0].1 == root {
        "single-skill"
    } else {
        "multi-skill"
    };
    let items: Vec<Value> = dirs
        .into_iter()
        .map(|(name, p)| {
            let content = std::fs::read_to_string(p.join("SKILL.md")).unwrap_or_default();
            let fm = parse_skill_frontmatter(&content);
            let rel = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            json!({
                "name": name,
                "description": fm.description,
                "relativePath": if rel.is_empty() { "." } else { rel.as_str() },
                "conflict": existing.contains(&name),
                "valid": true,
            })
        })
        .collect();
    (format, items)
}
