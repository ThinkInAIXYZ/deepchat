use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use chrono::{DateTime, Utc};
use deepchat_storage::StorageRuntime;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime};
use tokio::process::Command;

mod drafts;
pub(crate) use drafts::purge_expired_drafts;

const PUBLIC_SKILL_LIST_MAX_ITEMS: usize = 512;
const MAX_SKILL_FILE_SIZE: u64 = 2 * 1024 * 1024;

fn electron_skill_state(conn: &Connection) -> Option<Value> {
    get_app_setting(conn, "skills.managementState").filter(|s| s["version"] == 3)
}

fn agent_bindings(conn: &Connection) -> HashMap<String, Vec<String>> {
    let mut bindings: HashMap<String, Vec<String>> = get_app_setting(conn, "skills.agentBindings")
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    // An explicitly empty NSH assignment also supersedes the Electron entry.
    if let Some(state) = electron_skill_state(conn)
        && let Some(agents) = state["agents"].as_object()
    {
        for (agent, data) in agents {
            bindings.entry(agent.clone()).or_insert_with(|| {
                data["bindings"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(name, binding)| {
                        is_valid_skill_name(name) && binding["assigned"] == true
                    })
                    .map(|(name, _)| name.clone())
                    .collect()
            });
        }
    }
    bindings
}

fn disabled_skills(conn: &Connection) -> HashSet<String> {
    get_app_setting(conn, "skills.disabled")
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

// Project packages are read-only and scoped to the session workspace. Resolve
// their names without reading instruction bodies while holding the DB handle.
fn project_packages(workspace: Option<&str>) -> BTreeMap<String, PathBuf> {
    let mut packages = BTreeMap::new();
    let Some(root) = workspace
        .map(Path::new)
        .filter(|p| p.is_absolute() && !p.is_symlink())
    else {
        return packages;
    };
    for folder in [".agents", ".deepchat", ".claude", ".codex", ".cursor"] {
        let parent = root.join(folder);
        let skills = parent.join("skills");
        if parent.is_symlink() || skills.is_symlink() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(skills) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let dir = entry.path();
            let raw = entry.file_name();
            let raw = raw.to_string_lossy();
            let name = normalize_skill_name(&raw);
            if !raw.starts_with('.')
                && is_valid_skill_name(&name)
                && std::fs::symlink_metadata(dir.join("SKILL.md"))
                    .is_ok_and(|f| f.is_file() && f.len() <= MAX_SKILL_FILE_SIZE)
            {
                packages.entry(name).or_insert(dir);
            }
        }
    }
    packages
}

pub(crate) fn retain_assigned(
    conn: &Connection,
    agent_id: &str,
    workspace: Option<&str>,
    names: &mut Vec<String>,
) {
    if names.is_empty() {
        return;
    }
    let assigned = agent_bindings(conn).remove(agent_id).unwrap_or_default();
    let disabled = disabled_skills(conn);
    let mut project = None;
    let mut seen = HashSet::new();
    names.retain(|name| {
        !disabled.contains(name)
            && seen.insert(name.clone())
            && (assigned.contains(name)
                || project
                    .get_or_insert_with(|| project_packages(workspace))
                    .contains_key(name))
    });
}

// A project package shadows the global package of the same name. A selection
// can follow a move only if it refers to the global package on both sides.
pub(crate) fn shared_global_skills(
    conn: &Connection,
    agent: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> HashSet<String> {
    let mut names = agent_bindings(conn).remove(agent).unwrap_or_default();
    let disabled = disabled_skills(conn);
    names.retain(|name| !disabled.contains(name));
    for workspace in [from, to] {
        if names.is_empty() {
            break;
        }
        let local = project_packages(workspace);
        names.retain(|name| !local.contains_key(name));
    }
    names.into_iter().collect()
}

// Re-enabling a library entry must not silently reselect it in old sessions.
// The current Dim run already owns its prepared skill content.
fn deselect_skills(
    conn: &Connection,
    agent_id: Option<&str>,
    names: &[&str],
) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    conn.execute(
        "UPDATE new_sessions SET active_skills = (
             SELECT json_group_array(value) FROM json_each(active_skills)
             WHERE value NOT IN (SELECT value FROM json_each(?1))
         )
         WHERE (?2 IS NULL OR agent_id = ?2) AND active_skills <> '[]'
           AND json_valid(active_skills)
           AND EXISTS (SELECT 1 FROM json_each(active_skills)
                       WHERE value IN (SELECT value FROM json_each(?1)))",
        params![json!(names).to_string(), agent_id],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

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
    content_hash: [u8; 32],
    project_root: Option<String>,
    mutable: bool,
}

/// One Dim run owns its selection. A steer can add a skill available at
/// admission, but cannot load a replacement installed while tools were running.
#[derive(Default)]
pub(crate) struct RunSkills {
    available: HashMap<String, (PathBuf, [u8; 32])>,
    sections: Vec<String>,
}

impl RunSkills {
    pub(crate) fn activate(&mut self, names: &[String]) {
        for name in names {
            if let Some((path, expected)) = self.available.remove(name)
                && let Ok(body) = std::fs::read_to_string(path)
                && !body.trim().is_empty()
                && <[u8; 32]>::from(Sha256::digest(&body)) == expected
            {
                self.sections.push(format!(
                    "<skill name=\"{name}\">\n{}\n</skill>",
                    body.trim()
                ));
            }
        }
    }

    pub(crate) fn prompt(&self) -> String {
        if self.sections.is_empty() {
            String::new()
        } else {
            format!(
                "<active_skills>\n{}\n</active_skills>",
                self.sections.join("\n\n")
            )
        }
    }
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
type EnabledPluginsProvider = Arc<dyn Fn() -> HashSet<String> + Send + Sync>;

pub struct SkillService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    enabled_plugins_provider: RwLock<Option<EnabledPluginsProvider>>,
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

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .map_err(|_| "Cannot initialize HTTP client".into())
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

    fn emit_catalog_changed(
        &self,
        reason: &str,
        name: Option<&str>,
        agent_ids: Option<Vec<String>>,
    ) {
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

    // Electron can keep user packages outside the profile. Only expose previously
    // registered children of its library, without redirecting NSH writes there.
    fn electron_library(&self) -> Option<(PathBuf, HashMap<String, String>)> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let Some(state) = electron_skill_state(conn) else {
                return Ok(None);
            };
            let root = get_app_setting(conn, "skillsPath")
                .and_then(|v| v.as_str().map(PathBuf::from))
                .or_else(|| std::env::home_dir().map(|home| home.join(".deepchat/skills")));
            let Some(root) = root.filter(|p| p.is_absolute() && *p != self.skills_root()) else {
                return Ok(None);
            };
            let mut packages = HashMap::new();
            for (name, item) in state["skills"].as_object().into_iter().flatten() {
                if is_valid_skill_name(name)
                    && item["ownerPluginId"].is_null()
                    && item["canonicalPath"].as_str().map(Path::new)
                        == Some(root.join(name).as_path())
                {
                    let kind = item["source"]["type"].as_str().unwrap_or("folder-install");
                    packages.insert(name.clone(), kind.to_string());
                }
            }
            Ok((!packages.is_empty()).then_some((root, packages)))
        })
        .ok()
        .flatten()
    }

    fn resolve_bundled_skills_dir(&self) -> Option<PathBuf> {
        if let Some(ctx) = self.ctx.get()
            && let Some(p) = ctx.resolve_resource("skills")
            && p.is_dir()
        {
            return Some(p);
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
            Ok(agent_bindings(conn))
        })
        .unwrap_or_default()
    }

    fn save_agent_bindings(&self, bindings: &HashMap<String, Vec<String>>) -> Result<(), String> {
        let val = serde_json::to_value(bindings).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            for (agent, old) in agent_bindings(&tx) {
                let removed: Vec<_> = old
                    .iter()
                    .filter(|name| !bindings.get(&agent).is_some_and(|list| list.contains(name)))
                    .map(String::as_str)
                    .collect();
                deselect_skills(&tx, Some(&agent), &removed)?;
            }
            set_app_setting(&tx, "skills.agentBindings", &val, false)?;
            tx.commit().map_err(|e| e.to_string())
        })
    }

    fn load_disabled_set(&self) -> HashSet<String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(disabled_skills(conn))
        })
        .unwrap_or_default()
    }

    fn save_disabled_set(&self, set: &HashSet<String>) -> Result<(), String> {
        let vec: Vec<&String> = set.iter().collect();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let old = disabled_skills(&tx);
            let removed: Vec<_> = set.difference(&old).map(String::as_str).collect();
            deselect_skills(&tx, None, &removed)?;
            set_app_setting(&tx, "skills.disabled", &json!(vec), false)?;
            tx.commit().map_err(|e| e.to_string())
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
            for sk in scan_skills_directory(&bundled_dir, "builtin", "deepchat", None, None, false)
            {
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
                    let (plugin_id, platforms) =
                        read_plugin_manifest_info(&pdir).unwrap_or_else(|| {
                            (entry.file_name().to_string_lossy().into_owned(), Vec::new())
                        });
                    if !platforms.is_empty() && !platforms.iter().any(|p| p == current_os) {
                        continue;
                    }
                    if let Some(ref enabled_set) = enabled_plugins
                        && !enabled_set.contains(&plugin_id)
                    {
                        continue;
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

        // Do not substitute a bundled package for a missing registered user copy.
        if let Some((root, packages)) = self.electron_library() {
            for (name, kind) in packages {
                by_name.remove(&name);
                let dir = root.join(&name);
                if !dir.is_symlink()
                    && !dir.join("SKILL.md").is_symlink()
                    && let Some(sk) = discover_skill(dir, &kind, "user", None, None, false)
                {
                    by_name.insert(name, sk);
                }
            }
        }

        // Layer 3: User skills (<userData>/skills) — overrides bundled if same name
        let user_root = self.skills_root();
        for mut sk in scan_skills_directory(&user_root, "folder-install", "user", None, None, true)
        {
            // A previously installed draft may have a literal name such as "release--notes".
            // Keep its recorded identity for assignment lookup and deletion.
            if let Some(raw) = sk.skill_root.file_name().and_then(|n| n.to_str())
                && raw != sk.name
                && is_valid_skill_name(raw)
                && source_types.get(raw).is_some_and(|s| s == "created")
            {
                sk.name = raw.to_owned();
            }
            if let Some(st) = source_types.get(&sk.name) {
                sk.source_type = st.clone();
            }
            by_name.insert(sk.name.clone(), sk);
        }

        for (name, dir) in project_packages(workspace_path) {
            if let Some(sk) = discover_skill(
                dir,
                "project",
                "user",
                None,
                workspace_path.map(str::to_owned),
                false,
            ) {
                by_name.insert(name, sk);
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
        self.install_locked(base_name, conflict_strategy, source_type, |stage| {
            copy_dir_recursive(source_dir, stage)
        })
    }

    // All callers hold mutation_lock through validation, staging and installation.
    fn install_locked(
        &self,
        base_name: String,
        conflict_strategy: &str,
        source_type: &str,
        populate: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(String, bool, PathBuf), String> {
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
        if let Err(error) = populate(&stage) {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(error);
        }
        if !stage.join("SKILL.md").is_file() {
            let _ = std::fs::remove_dir_all(&stage);
            return Err("Staged skill validation failed: missing SKILL.md".into());
        }

        let target = root.join(&target_name);
        let backup = root.join(format!(".bak-{}", uuid::Uuid::new_v4()));
        let had_existing = target.is_symlink() || target.exists();
        if had_existing {
            if conflict_strategy != "overwrite" {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(format!("Skill `{target_name}` already exists"));
            }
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
                for entry in std::fs::read_dir(&tmp_dir)
                    .map_err(|e| e.to_string())?
                    .flatten()
                {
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
            for entry in std::fs::read_dir(&tmp_dir)
                .map_err(|e| e.to_string())?
                .flatten()
            {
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
            .http_client(30)?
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
        let res =
            self.install_folder_inner(&tmp_dir, conflict_strategy, Some(&dir_name), "url-install");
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
            let row: Option<(String, String, Option<String>)> = conn
                .query_row(
                    "SELECT agent_id, active_skills, project_dir FROM new_sessions WHERE id = ?1",
                    params![conversation_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(row.map(|(agent, raw, workspace)| {
                let mut names = serde_json::from_str(&raw).unwrap_or_default();
                retain_assigned(conn, &agent, workspace.as_deref(), &mut names);
                names
            }))
        })
        .ok()
        .flatten()
    }

    fn update_session_active_skills(
        &self,
        conversation_id: &str,
        project_dir: Option<&Value>,
        update: impl FnOnce(&mut Vec<String>),
    ) -> Result<(Vec<String>, bool), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let (agent, raw, workspace): (String, String, Option<String>) = conn
                .query_row(
                    "SELECT agent_id, active_skills, project_dir FROM new_sessions WHERE id = ?1",
                    [conversation_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .map_err(|e| e.to_string())?;
            let mut names: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
            // A picker can finish after a move. Ignore that edit without
            // clearing a more recent selection in the destination.
            let current = project_dir.is_none_or(|dir| dir.as_str() == workspace.as_deref());
            if current {
                update(&mut names);
            }
            retain_assigned(conn, &agent, workspace.as_deref(), &mut names);
            if current {
                conn.execute(
                    "UPDATE new_sessions SET active_skills = ?1, updated_at = ?2 WHERE id = ?3",
                    params![json!(names).to_string(), now_ms(), conversation_id],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok((names, current))
        })
    }

    pub(crate) fn run_skills(&self, session_id: &str, project_dir: Option<&Value>) -> RunSkills {
        let access = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            if get_app_setting(conn, "enableSkills") == Some(Value::Bool(false)) {
                return Ok(None);
            }
            let (agent, raw, workspace): (String, String, Option<String>) = conn
                .query_row(
                    "SELECT agent_id, active_skills, project_dir FROM new_sessions WHERE id = ?1",
                    [session_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or_default();
            // The session can move between admission and snapshot creation.
            if project_dir.is_some_and(|dir| dir.as_str() != workspace.as_deref()) {
                return Ok(None);
            }
            let names: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
            let allowed = agent_bindings(conn).remove(&agent).unwrap_or_default();
            Ok(Some((names, allowed, disabled_skills(conn), workspace)))
        });
        let Ok(Some((mut selected, assigned, disabled, workspace))) = access else {
            return RunSkills::default();
        };
        let mut snapshot = RunSkills::default();
        for sk in self.discover_all_skills(workspace.as_deref()) {
            if disabled.contains(&sk.name) {
                continue;
            }
            if sk.managed_by == "plugin" && sk.name == "computer-use" {
                selected.push(sk.name.clone());
            } else if sk.project_root.is_none() && !assigned.contains(&sk.name) {
                continue;
            }
            snapshot
                .available
                .insert(sk.name, (sk.skill_md_path, sk.content_hash));
        }
        snapshot.activate(&selected);
        snapshot
    }

    pub fn get_active_skills_prompt(&self, conversation_id: &str) -> String {
        self.run_skills(conversation_id, None).prompt()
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
        let assigned = sk.project_root.is_some() || assigned_agents.iter().any(|a| a == agent_id);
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
        Self::scan_external_tool_in_dir(tool, &resolved_dir)
    }

    fn scan_external_tool_in_dir(tool: &ExternalToolDef, resolved_dir: &Path) -> Value {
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
        let mut seen_names = HashSet::new();
        if tool.file_pattern.contains('/') {
            let target_file = tool
                .file_pattern
                .split('/')
                .next_back()
                .unwrap_or("SKILL.md");
            if let Ok(entries) = std::fs::read_dir(resolved_dir) {
                for entry in entries.flatten() {
                    let raw_name = entry.file_name().to_string_lossy().into_owned();
                    if raw_name.starts_with('.') {
                        continue;
                    }
                    let sub = entry.path();
                    let Ok(sub_meta) = std::fs::symlink_metadata(&sub) else {
                        continue;
                    };
                    if sub_meta.file_type().is_symlink() || !sub_meta.is_dir() {
                        continue;
                    }
                    let sf = sub.join(target_file);
                    let Ok(sf_meta) = std::fs::symlink_metadata(&sf) else {
                        continue;
                    };
                    if sf_meta.file_type().is_symlink()
                        || !sf_meta.is_file()
                        || sf_meta.len() > MAX_SKILL_FILE_SIZE
                    {
                        continue;
                    }
                    let norm_name = normalize_skill_name(&raw_name);
                    if !is_valid_skill_name(&norm_name) || !seen_names.insert(norm_name.clone()) {
                        continue;
                    }
                    let content = std::fs::read_to_string(&sf).unwrap_or_default();
                    let fm = parse_skill_frontmatter(&content);
                    let mtime_iso = file_mtime_iso(&sf);
                    skills.push(json!({
                        "name": norm_name,
                        "description": fm.description,
                        "path": sf.display().to_string(),
                        "format": tool.format,
                        "lastModified": mtime_iso,
                    }));
                }
            }
        } else {
            let suffix = tool.file_pattern.trim_start_matches('*');
            if let Ok(entries) = std::fs::read_dir(resolved_dir) {
                for entry in entries.flatten() {
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    if fname.starts_with('.') || !fname.ends_with(suffix) {
                        continue;
                    }
                    let p = entry.path();
                    let Ok(meta) = std::fs::symlink_metadata(&p) else {
                        continue;
                    };
                    if meta.file_type().is_symlink()
                        || !meta.is_file()
                        || meta.len() > MAX_SKILL_FILE_SIZE
                    {
                        continue;
                    }
                    let raw_name = fname.strip_suffix(suffix).unwrap_or(&fname);
                    let norm_name = normalize_skill_name(raw_name);
                    if !is_valid_skill_name(&norm_name) || !seen_names.insert(norm_name.clone()) {
                        continue;
                    }
                    let content = std::fs::read_to_string(&p).unwrap_or_default();
                    let fm = parse_skill_frontmatter(&content);
                    let mtime_iso = file_mtime_iso(&p);
                    skills.push(json!({
                        "name": norm_name,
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

    fn scan_all_external_tools_raw() -> Vec<Value> {
        let mut results = Vec::new();
        for tool in EXTERNAL_TOOLS {
            if tool.is_project_level {
                continue;
            }
            results.push(Self::scan_external_tool(tool, None));
        }
        results
    }

    fn compute_external_discoveries(&self, results: &[Value]) -> Vec<Value> {
        let seen: HashMap<String, HashSet<String>> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                Ok(get_app_setting(conn, "skillSync.seenSkills")
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default())
            })
            .unwrap_or_default();

        let mut discoveries = Vec::new();
        for res in results {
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
        discoveries
    }

    fn build_agent_import_preview_from_scan(
        &self,
        tool_id: &str,
        scan: &Value,
        filter_names: Option<&HashSet<String>>,
    ) -> Value {
        let existing_list = self.discover_all_skills(None);
        let existing_names: HashSet<String> =
            existing_list.iter().map(|s| s.name.clone()).collect();
        let existing_map: HashMap<String, DiscoveredSkill> = existing_list
            .into_iter()
            .map(|s| (s.name.clone(), s))
            .collect();
        let bindings = self.load_agent_bindings();
        let skills_root = self.skills_root();
        let mut items = Vec::new();
        if let Some(arr) = scan.get("skills").and_then(Value::as_array) {
            for sk in arr {
                let name = sk.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(flt) = filter_names
                    && !flt.contains(name)
                {
                    continue;
                }
                let desc = sk.get("description").and_then(Value::as_str).unwrap_or("");
                let path_str = sk.get("path").and_then(Value::as_str).unwrap_or("");
                let src_hash = hash_skill_source(Path::new(path_str));
                let (status, suggested, affected) = if src_hash.is_none() {
                    ("unavailable", None, Vec::new())
                } else if let Some(ex) = existing_map.get(name) {
                    let aff: Vec<String> = bindings
                        .iter()
                        .filter(|(_, list)| list.iter().any(|n| n == name))
                        .map(|(aid, _)| aid.clone())
                        .collect();
                    let ex_hash = hash_skill_dir(&ex.skill_root);
                    if src_hash.is_some() && src_hash == ex_hash {
                        ("same", None, aff)
                    } else {
                        (
                            "conflict",
                            Some(next_copy_skill_name(name, &existing_names, &skills_root)),
                            aff,
                        )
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
        json!({
            "source": { "kind": "external", "toolId": tool_id },
            "items": items,
        })
    }

    fn execute_agent_import_from_scan(&self, scan: &Value, selections: &[Value]) -> Value {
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

        let existing_list = self.discover_all_skills(None);
        let mut existing_names: HashSet<String> =
            existing_list.iter().map(|s| s.name.clone()).collect();
        let existing_map: HashMap<String, DiscoveredSkill> = existing_list
            .into_iter()
            .map(|s| (s.name.clone(), s))
            .collect();
        let bindings = self.load_agent_bindings();
        let skills_root = self.skills_root();

        let mut imported = Vec::new();
        let mut reused = Vec::new();
        let mut skipped = Vec::new();
        let mut failed = Vec::new();

        for sel in selections {
            let sname = sel.get("skillName").and_then(Value::as_str).unwrap_or("");
            let strategy = sel
                .get("strategy")
                .and_then(Value::as_str)
                .unwrap_or("skip");
            let ack_agents: HashSet<String> = sel
                .get("acknowledgedAgentIds")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let Some(src_file) = skill_paths.get(sname) else {
                failed.push(json!({ "skillName": sname, "reason": "Source skill file not found" }));
                continue;
            };
            let Some(src_hash) = hash_skill_source(src_file) else {
                failed.push(json!({ "skillName": sname, "reason": "Source skill is unavailable or exceeds size limit" }));
                continue;
            };

            let mut target_name = sname.to_string();
            let mut install_strategy = "error";
            if let Some(ex) = existing_map.get(sname) {
                let ex_hash = hash_skill_dir(&ex.skill_root);
                if ex_hash.as_deref() == Some(src_hash.as_str()) {
                    reused.push(sname.to_string());
                    continue;
                }
                match strategy {
                    "skip" => {
                        skipped.push(sname.to_string());
                        continue;
                    }
                    "rename" => {
                        target_name = next_copy_skill_name(sname, &existing_names, &skills_root);
                        install_strategy = "error";
                    }
                    "overwrite" => {
                        let affected: Vec<String> = bindings
                            .iter()
                            .filter(|(_, list)| list.iter().any(|n| n == sname))
                            .map(|(aid, _)| aid.clone())
                            .collect();
                        if affected.iter().any(|aid| !ack_agents.contains(aid)) {
                            failed.push(json!({
                                "skillName": sname,
                                "reason": "Overwrite requires acknowledging all enabled agents for this skill",
                            }));
                            continue;
                        }
                        install_strategy = "overwrite";
                    }
                    other => {
                        failed.push(json!({
                            "skillName": sname,
                            "reason": format!("Unsupported conflict strategy: {other}"),
                        }));
                        continue;
                    }
                }
            }

            let install_res = if src_file
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
            {
                if let Some(parent) = src_file.parent() {
                    self.install_folder_inner(
                        parent,
                        install_strategy,
                        Some(&target_name),
                        "imported",
                    )
                } else {
                    Err("Invalid skill parent folder".into())
                }
            } else {
                let tmp = self
                    .storage
                    .user_data_dir
                    .join("temp")
                    .join(format!("ext-import-{}", uuid::Uuid::new_v4()))
                    .join(&target_name);
                let _ = std::fs::create_dir_all(&tmp);
                let copy_res = std::fs::copy(src_file, tmp.join("SKILL.md"))
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        self.install_folder_inner(
                            &tmp,
                            install_strategy,
                            Some(&target_name),
                            "imported",
                        )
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
                        existing_names.insert(final_name.clone());
                        imported.push(final_name);
                    }
                }
                Err(e) => failed.push(json!({ "skillName": sname, "reason": e })),
            }
        }
        if !imported.is_empty() {
            self.emit_catalog_changed("installed", None, None);
        }
        json!({
            "success": failed.is_empty(),
            "imported": imported,
            "reused": reused,
            "skipped": skipped,
            "failed": failed,
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "skills.reviewDraft" => Some(self.review_draft(input)),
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
                        self.emit_catalog_changed(
                            "installed",
                            Some(&name),
                            Some(vec![agent_id.into()]),
                        );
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
                        self.emit_catalog_changed(
                            "installed",
                            Some(&name),
                            Some(vec![agent_id.into()]),
                        );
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
                self.emit_catalog_changed("uninstalled", Some(name), Some(vec![agent_id.into()]));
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
                let target_override = input.pointer("/options/targetName").and_then(Value::as_str);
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
                        self.emit_catalog_changed(
                            "installed",
                            Some(&name),
                            Some(vec![agent_id.into()]),
                        );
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
                let target_override = input.pointer("/options/targetName").and_then(Value::as_str);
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
                        self.emit_catalog_changed(
                            "installed",
                            Some(&name),
                            Some(vec![agent_id.into()]),
                        );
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
                let target_override = input.pointer("/options/targetName").and_then(Value::as_str);
                let strategy = if overwrite { "overwrite" } else { "error" };
                match self
                    .install_from_url_inner(url, strategy, target_override)
                    .await
                {
                    Ok((name, _, target_path)) => {
                        if assign {
                            self.assign_skill_to_agent(agent_id, &name);
                        }
                        self.emit_catalog_changed(
                            "installed",
                            Some(&name),
                            Some(vec![agent_id.into()]),
                        );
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
                        } else if files_content_equal(
                            &src.join("SKILL.md"),
                            &target.join("SKILL.md"),
                        ) {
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
                self.emit_catalog_changed("uninstalled", Some(name), Some(vec![agent_id.into()]));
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
                let res = self
                    .save_extension_config_sync(agent_id, name, &config)
                    .map(|_| {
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
            "skills.setActive" | "skills.removeActive" => {
                let cid = input
                    .get("conversationId")
                    .or_else(|| input.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let remove = route == "skills.removeActive";
                let result =
                    self.update_session_active_skills(cid, input.get("skillProjectDir"), |names| {
                        if remove {
                            let name = input
                                .get("skill")
                                .or_else(|| input.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            names.retain(|s| s != name);
                        } else {
                            *names = input["skills"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect();
                        }
                    });
                let names = match result {
                    Ok((names, true)) => names,
                    Ok((names, false)) => return Some(Ok(json!({ "skills": names }))),
                    Err(e) => return Some(Err(e)),
                };
                if let Ok(mut g) = self.session_snapshots.lock() {
                    g.insert(cid.to_string(), names.clone());
                }
                self.emit(
                    "skills.session.changed",
                    json!({
                        "conversationId": cid,
                        "skills": names,
                        "change": if remove { "deactivated" } else { "activated" },
                        "version": self.next_version(),
                    }),
                );
                Some(Ok(json!({ "skills": names })))
            }

            // === External Agent Skill Import (3 routes) ===
            "skills.listAgentImportSources" => {
                let scan_res = tokio::task::spawn_blocking(|| {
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
                    sources
                })
                .await
                .map_err(|e| format!("External skill scan failed: {e}"));
                Some(scan_res.map(|sources| json!({ "sources": sources })))
            }
            "skills.previewAgentImport" => {
                let tool_id = input
                    .pointer("/source/toolId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let filter_names: Option<HashSet<String>> =
                    input.get("skillNames").and_then(Value::as_array).map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    });
                let Some(tool) = EXTERNAL_TOOLS.iter().find(|t| t.id == tool_id) else {
                    return Some(Err(format!("Unknown external skill tool: {tool_id}")));
                };
                let scan =
                    match tokio::task::spawn_blocking(move || Self::scan_external_tool(tool, None))
                        .await
                    {
                        Ok(s) => s,
                        Err(e) => {
                            return Some(Err(format!("External skill preview scan failed: {e}")));
                        }
                    };
                let preview = self.build_agent_import_preview_from_scan(
                    &tool_id,
                    &scan,
                    filter_names.as_ref(),
                );
                Some(Ok(json!({ "preview": preview })))
            }
            "skills.executeAgentImport" => {
                let tool_id = input
                    .pointer("/source/toolId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let Some(tool) = EXTERNAL_TOOLS.iter().find(|t| t.id == tool_id) else {
                    return Some(Err(format!("Unknown external skill tool: {tool_id}")));
                };
                let scan =
                    match tokio::task::spawn_blocking(move || Self::scan_external_tool(tool, None))
                        .await
                    {
                        Ok(s) => s,
                        Err(e) => {
                            return Some(Err(format!("External skill import scan failed: {e}")));
                        }
                    };
                let selections = input
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let result = self.execute_agent_import_from_scan(&scan, &selections);
                Some(Ok(json!({ "result": result })))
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
                let results =
                    match tokio::task::spawn_blocking(Self::scan_all_external_tools_raw).await {
                        Ok(r) => r,
                        Err(e) => return Some(Err(format!("External tool scan failed: {e}"))),
                    };
                let discoveries = self.compute_external_discoveries(&results);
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
                let results =
                    match tokio::task::spawn_blocking(Self::scan_all_external_tools_raw).await {
                        Ok(r) => r,
                        Err(e) => return Some(Err(format!("External tool scan failed: {e}"))),
                    };
                let _ = self.compute_external_discoveries(&results);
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
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            discover_skill(
                entry.path(),
                source_type,
                managed_by,
                owner_plugin_id.clone(),
                project_root.clone(),
                mutable,
            )
        })
        .collect()
}

fn discover_skill(
    dir: PathBuf,
    source_type: &str,
    managed_by: &str,
    owner_plugin_id: Option<String>,
    project_root: Option<String>,
    mutable: bool,
) -> Option<DiscoveredSkill> {
    let raw_name = dir.file_name()?.to_string_lossy();
    let name = normalize_skill_name(&raw_name);
    if raw_name.starts_with('.') || !is_valid_skill_name(&name) {
        return None;
    }
    let skill_md = dir.join("SKILL.md");
    let meta = skill_md.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_SKILL_FILE_SIZE {
        return None;
    }
    let content = std::fs::read_to_string(&skill_md).ok()?;
    let fm = parse_skill_frontmatter(&content);
    Some(DiscoveredSkill {
        name,
        description: fm.description,
        category: fm.category,
        platforms: fm.platforms,
        allowed_tools: fm.allowed_tools,
        source_type: source_type.to_string(),
        managed_by: managed_by.to_string(),
        owner_plugin_id,
        skill_root: dir,
        skill_md_path: skill_md,
        content_hash: Sha256::digest(&content).into(),
        project_root,
        mutable,
    })
}

fn read_plugin_manifest_info(dir: &Path) -> Option<(String, Vec<String>)> {
    for rel in ["plugin.json", ".codex-plugin/plugin.json"] {
        let p = dir.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&p)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(id) = v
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
    let trimmed = raw.trim();
    let mut cleaned: String = trimmed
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
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "-");
    }
    while cleaned.contains("--") {
        cleaned = cleaned.replace("--", "-");
    }
    let candidate = cleaned.trim_matches(['.', '_', '-']);
    if !candidate.is_empty() && is_valid_skill_name(candidate) {
        return candidate.chars().take(255).collect();
    }
    let digest = Sha256::digest(trimmed.as_bytes());
    let short_hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("skill-{short_hex}")
}

fn next_copy_skill_name(
    base_name: &str,
    existing_names: &HashSet<String>,
    skills_root: &Path,
) -> String {
    let first = format!("{base_name}-copy");
    if !existing_names.contains(&first) && !skills_root.join(&first).exists() {
        return first;
    }
    for n in 2..1000 {
        let candidate = format!("{base_name}-copy-{n}");
        if !existing_names.contains(&candidate) && !skills_root.join(&candidate).exists() {
            return candidate;
        }
    }
    format!(
        "{base_name}-copy-{}",
        &uuid::Uuid::new_v4().to_string()[..8]
    )
}

fn hash_skill_dir(root: &Path) -> Option<String> {
    if !root.is_dir() {
        return None;
    }
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with('.') {
                continue;
            }
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                if meta.len() > MAX_SKILL_FILE_SIZE {
                    return None;
                }
                let bytes = std::fs::read(&p).ok()?;
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let hex: String = Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                files.insert(rel, hex);
            }
        }
    }
    if files.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    for (rel, hex) in &files {
        hasher.update(rel.as_bytes());
        hasher.update(b":");
        hasher.update(hex.as_bytes());
        hasher.update(b"\n");
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn hash_skill_source(path: &Path) -> Option<String> {
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
    {
        return path.parent().and_then(hash_skill_dir);
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SKILL_FILE_SIZE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let file_hex: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut hasher = Sha256::new();
    hasher.update(b"SKILL.md:");
    hasher.update(file_hex.as_bytes());
    hasher.update(b"\n");
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn parse_skill_frontmatter(content: &str) -> ParsedFrontmatter {
    let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let mut name = None;
    let mut desc = String::new();
    let mut cat = None;
    let mut platforms = Vec::new();
    let mut allowed_tools = Vec::new();

    let mut lines = content.lines().peekable();
    let delimited = lines.peek().is_some_and(|first| first.trim() == "---");
    if delimited {
        lines.next();
    }

    for line in lines.take(40) {
        let trimmed = line.trim();
        if delimited && trimmed == "---" {
            break;
        }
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
        let fname = entry.file_name().to_string_lossy().into_owned();
        if fname.starts_with('.') {
            continue;
        }
        let s_path = entry.path();
        let meta = std::fs::symlink_metadata(&s_path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let d_path = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive(&s_path, &d_path)?;
        } else if meta.is_file() {
            if meta.len() > MAX_SKILL_FILE_SIZE {
                return Err(format!("Skill file `{fname}` exceeds maximum size (2 MB)"));
            }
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
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest);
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
    for (count, (idx, _)) in s.char_indices().enumerate() {
        if count == max_chars {
            return (s[..idx].to_string(), true);
        }
    }
    (s.to_string(), false)
}

async fn clone_git_repo_shallow(repo_url: &str, target: &Path) -> Result<(), String> {
    if !(repo_url.starts_with("https://")
        || repo_url.starts_with("http://")
        || repo_url.starts_with("git@"))
    {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::open_main_db_handle;

    fn make_skill_service(dir: &Path) -> SkillService {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, None).unwrap();
        SkillService::new(storage, handle)
    }

    #[test]
    fn deleting_a_registered_draft_package_preserves_a_distinct_assignment() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_skill_service(tmp.path());
        let dir = svc.skills_root().join("release--notes");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "Group changes").unwrap();
        svc.save_source_type("release--notes", "created");
        svc.assign_skill_to_agent("deepchat", "release-notes");

        let skill = svc.find_skill("release--notes", None).unwrap();
        assert_eq!(skill.source_type, "created");
        assert!(svc.find_skill("release-notes", None).is_none());
        svc.remove_user_skill_files_and_bindings(&skill.name);
        assert!(!dir.exists());
        assert_eq!(svc.load_agent_bindings()["deepchat"], ["release-notes"]);
    }

    #[tokio::test]
    async fn project_skill_selection_is_read_only_and_stays_in_its_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());
        let root = tmp.path().join("project");
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        for (folder, body) in [(".agents", "Primary"), (".cursor", "Secondary")] {
            let dir = root.join(folder).join("skills/notes");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), body).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join(".agents"), other.join(".agents")).unwrap();

        for (project, in_scope) in [(&root, true), (&other, false)] {
            let catalog = core
                .handle_route(
                    "skills.listCatalog",
                    &json!({"agentId":"deepchat","workspacePath":project}),
                    1,
                )
                .await
                .unwrap();
            let found = catalog["skills"].as_array().unwrap().iter().any(|item| {
                item["name"] == "notes"
                    && item["sourceType"] == "project"
                    && item["assigned"] == true
                    && item["mutable"] == false
            });
            assert_eq!(found, in_scope);
            let record = core
                .sessions
                .create_session(
                    "deepchat",
                    "Project",
                    project.to_str(),
                    "local",
                    "test",
                    false,
                )
                .unwrap();
            let sid = record["id"].as_str().unwrap();
            assert!(
                !core
                    .skills
                    .run_skills(sid, None)
                    .prompt()
                    .contains("Primary")
            );
            let result = core
                .handle_route(
                    "skills.setActive",
                    &json!({"conversationId":sid,"skills":["notes"]}),
                    1,
                )
                .await
                .unwrap();
            assert_eq!(result["skills"] == json!(["notes"]), in_scope);
            let prompt = core.skills.run_skills(sid, None).prompt();
            assert_eq!(prompt.contains("Primary"), in_scope);
            assert!(!prompt.contains("Secondary"));
        }
        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn moving_a_session_keeps_only_the_same_global_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        let library = core.skills.skills_root();
        for (root, name, body) in [
            (&library, "shared", "Global"),
            (&library, "notes", "Global notes"),
            (&library, "guide", "Global guide"),
            (&a.join(".agents/skills"), "notes", "A instructions"),
            (&b.join(".agents/skills"), "notes", "B instructions"),
            (&b.join(".agents/skills"), "guide", "B guide"),
        ] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), body).unwrap();
        }
        let names = json!(["shared", "notes", "guide"]);
        core.handle_route(
            "skills.setAssignments",
            &json!({"agentId":"deepchat","skillNames":names}),
            1,
        )
        .await
        .unwrap();
        let row = core
            .sessions
            .create_session("deepchat", "Move", a.to_str(), "local", "test", false)
            .unwrap();
        let sid = row["id"].as_str().unwrap();
        let selection = json!({"conversationId":sid,"skills":names});
        core.handle_route("skills.setActive", &selection, 1)
            .await
            .unwrap();
        let running = core.skills.run_skills(sid, None);
        core.handle_route(
            "sessions.setProjectDir",
            &json!({"sessionId":sid,"projectDir":b}),
            1,
        )
        .await
        .unwrap();
        for (route, input) in [
            (
                "skills.setActive",
                json!({"conversationId":sid,"skills":names,"skillProjectDir":a}),
            ),
            (
                "skills.removeActive",
                json!({"conversationId":sid,"skill":"shared","skillProjectDir":a}),
            ),
        ] {
            let stale = core.handle_route(route, &input, 1).await.unwrap();
            assert_eq!(stale["skills"], json!(["shared"]));
        }
        // A late steer from A must not reselect B's notes.
        core.sessions
            .activate_skills(sid, a.to_str(), &["notes".into()])
            .unwrap();
        let active = core
            .handle_route("skills.getActive", &json!({"conversationId":sid}), 1)
            .await
            .unwrap();
        assert_eq!(active["skills"], json!(["shared"]));
        assert!(running.prompt().contains("A instructions"));
        let next = core.skills.run_skills(sid, None).prompt();
        assert!(
            next.contains("Global")
                && !next.contains("B instructions")
                && !next.contains("B guide")
        );
        core.handle_route("skills.setActive", &selection, 1)
            .await
            .unwrap();
        assert!(
            core.skills
                .run_skills(sid, None)
                .prompt()
                .contains("B instructions")
        );
        core.shutdown_async().await;
    }

    #[test]
    fn normalize_skill_name_handles_non_ascii_deterministically() {
        let slug1 = normalize_skill_name("中文技能");
        let slug2 = normalize_skill_name("中文技能");
        let slug3 = normalize_skill_name("另一个技能");
        assert_eq!(slug1, slug2);
        assert_ne!(slug1, slug3);
        assert!(slug1.starts_with("skill-"));
        assert!(is_valid_skill_name(&slug1));
        assert_eq!(normalize_skill_name("Code Review v1.2"), "code-review-v1.2");
    }

    #[test]
    fn external_scan_skips_symlinks_hidden_dirs_oversized_and_normalizes_non_ascii() {
        let tmp = tempfile::tempdir().unwrap();
        let ext_root = tmp.path().join("ext-skills");
        std::fs::create_dir_all(&ext_root).unwrap();

        // 1. Valid ASCII skill with references & scripts
        let alpha = ext_root.join("alpha-skill");
        std::fs::create_dir_all(alpha.join("scripts")).unwrap();
        std::fs::write(
            alpha.join("SKILL.md"),
            "---\nname: alpha-skill\ndescription: Alpha helper\n---\nBody",
        )
        .unwrap();
        std::fs::write(alpha.join("scripts/run.sh"), "echo alpha\n").unwrap();

        // 2. Pure non-ASCII folder name
        let non_ascii = ext_root.join("代码审查");
        std::fs::create_dir_all(&non_ascii).unwrap();
        std::fs::write(
            non_ascii.join("SKILL.md"),
            "---\ndescription: Chinese skill\n---\nHello",
        )
        .unwrap();

        // 3. Hidden dot-prefixed directory -> must be skipped
        let hidden = ext_root.join(".hidden-skill");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(hidden.join("SKILL.md"), "---\ndescription: Hidden\n---").unwrap();

        // 4. Oversized SKILL.md (> 2 MB) -> must be skipped
        let huge = ext_root.join("huge-skill");
        std::fs::create_dir_all(&huge).unwrap();
        std::fs::write(
            huge.join("SKILL.md"),
            vec![b'a'; (MAX_SKILL_FILE_SIZE + 10) as usize],
        )
        .unwrap();

        // 5. Symlink loop directory -> must be skipped without looping!
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&ext_root, ext_root.join("loop-link"));
        }

        let tool = EXTERNAL_TOOLS
            .iter()
            .find(|t| t.id == "claude-code")
            .unwrap();
        let scan = SkillService::scan_external_tool_in_dir(tool, &ext_root);
        assert_eq!(scan["available"], true);
        let skills = scan["skills"].as_array().unwrap();
        let names: Vec<&str> = skills.iter().filter_map(|s| s["name"].as_str()).collect();
        assert!(names.contains(&"alpha-skill"));
        let expected_slug = normalize_skill_name("代码审查");
        assert!(names.contains(&expected_slug.as_str()));
        assert!(!names.iter().any(|n| n.contains("hidden")));
        assert!(!names.contains(&"huge-skill"));
        assert!(!names.contains(&"loop-link"));
    }

    #[test]
    fn preview_and_execute_agent_import_full_dir_hash_copy_suffix_reused_and_ack() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_skill_service(tmp.path());
        let ext_root = tmp.path().join("external");
        let sk_dir = ext_root.join("my-skill");
        std::fs::create_dir_all(sk_dir.join("references")).unwrap();
        std::fs::write(
            sk_dir.join("SKILL.md"),
            "---\ndescription: v1\n---\ncontent",
        )
        .unwrap();
        std::fs::write(sk_dir.join("references/ref.md"), "ref-v1").unwrap();

        let tool = EXTERNAL_TOOLS
            .iter()
            .find(|t| t.id == "claude-code")
            .unwrap();
        let scan = SkillService::scan_external_tool_in_dir(tool, &ext_root);

        // First preview: ready
        let p1 = svc.build_agent_import_preview_from_scan("claude-code", &scan, None);
        assert_eq!(p1["items"][0]["status"], "ready");

        // Execute initial import
        let r1 = svc.execute_agent_import_from_scan(
            &scan,
            &[json!({ "skillName": "my-skill", "strategy": "skip" })],
        );
        assert_eq!(r1["success"], true);
        assert_eq!(r1["imported"], json!(["my-skill"]));
        assert!(
            svc.skills_root()
                .join("my-skill/references/ref.md")
                .is_file()
        );

        // Second preview with identical files -> same
        let p2 = svc.build_agent_import_preview_from_scan("claude-code", &scan, None);
        assert_eq!(p2["items"][0]["status"], "same");

        // Execute on identical skill -> tracked in `reused`, not skipped!
        let r2 = svc.execute_agent_import_from_scan(
            &scan,
            &[json!({ "skillName": "my-skill", "strategy": "skip" })],
        );
        assert_eq!(r2["reused"], json!(["my-skill"]));
        assert_eq!(r2["imported"], json!([]));
        assert_eq!(r2["skipped"], json!([]));

        // Modify only references/ref.md (same SKILL.md!) -> full-dir hash detects conflict!
        std::fs::write(sk_dir.join("references/ref.md"), "ref-v2").unwrap();
        svc.assign_skill_to_agent("deepchat", "my-skill");

        let p3 = svc.build_agent_import_preview_from_scan("claude-code", &scan, None);
        assert_eq!(p3["items"][0]["status"], "conflict");
        assert_eq!(p3["items"][0]["suggestedTargetName"], "my-skill-copy");
        assert_eq!(p3["items"][0]["affectedAgentIds"], json!(["deepchat"]));

        // Execute rename -> creates `my-skill-copy` matching preview's suggestedTargetName!
        let r3 = svc.execute_agent_import_from_scan(
            &scan,
            &[json!({ "skillName": "my-skill", "strategy": "rename" })],
        );
        assert_eq!(r3["imported"], json!(["my-skill-copy"]));

        // Next preview rename suggestion increments to `my-skill-copy-2`
        let p4 = svc.build_agent_import_preview_from_scan("claude-code", &scan, None);
        assert_eq!(p4["items"][0]["suggestedTargetName"], "my-skill-copy-2");

        // Overwrite without acknowledging affected agent fails safely
        let r_unack = svc.execute_agent_import_from_scan(
            &scan,
            &[json!({ "skillName": "my-skill", "strategy": "overwrite" })],
        );
        assert_eq!(r_unack["success"], false);
        assert_eq!(r_unack["failed"].as_array().unwrap().len(), 1);

        // Overwrite with acknowledgedAgentIds succeeds
        let r_ack = svc.execute_agent_import_from_scan(
            &scan,
            &[json!({
                "skillName": "my-skill",
                "strategy": "overwrite",
                "acknowledgedAgentIds": ["deepchat"]
            })],
        );
        assert_eq!(r_ack["success"], true);
        assert_eq!(r_ack["imported"], json!(["my-skill"]));
        assert_eq!(
            std::fs::read_to_string(svc.skills_root().join("my-skill/references/ref.md")).unwrap(),
            "ref-v2"
        );
    }

    #[test]
    fn parse_skill_frontmatter_and_external_scan_handle_utf8_bom_and_crlf() {
        let bom_crlf = "\u{FEFF}---\r\nname: bom-skill\r\ndescription: Frontmatter with BOM and CRLF\r\ncategory: docs\r\n---\r\n\r\ndescription: Body line should not overwrite\r\n";
        let fm = parse_skill_frontmatter(bom_crlf);
        assert_eq!(fm.name.as_deref(), Some("bom-skill"));
        assert_eq!(fm.description, "Frontmatter with BOM and CRLF");
        assert_eq!(fm.category.as_deref(), Some("docs"));

        // Verify external scan extracts description from BOM + CRLF SKILL.md
        let tmp = tempfile::tempdir().unwrap();
        let ext_root = tmp.path().join("ext-bom");
        let sk_dir = ext_root.join("bom-skill");
        std::fs::create_dir_all(&sk_dir).unwrap();
        std::fs::write(sk_dir.join("SKILL.md"), bom_crlf).unwrap();

        let tool = EXTERNAL_TOOLS
            .iter()
            .find(|t| t.id == "claude-code")
            .unwrap();
        let scan = SkillService::scan_external_tool_in_dir(tool, &ext_root);
        let skills = scan["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0]["name"], "bom-skill");
        assert_eq!(skills[0]["description"], "Frontmatter with BOM and CRLF");
    }
}
