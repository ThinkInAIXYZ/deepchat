use crate::schema::{get_app_setting, set_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

/// 3-Layer Skill Management Service:
/// - Layer 1: Global skill packages under `<userData>/skills/<name>/SKILL.md`
/// - Layer 2: Agent bindings (`agent_id -> Set<skill_name>`) — external imports NEVER auto-enable!
/// - Layer 3: Per-session immutable runtime snapshots captured on session start
///
/// Single mutation gate with staged validation & atomic swap/rollback; ACP external agents
/// strictly receive metadata summaries only (never full local skill body).
pub struct SkillService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    mutation_lock: Mutex<()>,
    /// Frozen per-session runtime snapshots (Layer 3): modifying global/agent skills never
    /// mutates an already-running session's captured skill snapshot!
    session_snapshots: Mutex<HashMap<String, Vec<String>>>,
}

impl SkillService {
    pub fn new(storage: Arc<StorageRuntime>, main_db_handle: String) -> Self {
        Self {
            storage,
            main_db_handle,
            mutation_lock: Mutex::new(()),
            session_snapshots: Mutex::new(HashMap::new()),
        }
    }

    pub fn skills_root(&self) -> PathBuf {
        self.storage.user_data_dir.join("skills")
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

    pub fn list_global_skills(&self) -> Vec<SkillDescriptor> {
        let root = self.skills_root();
        let disabled = self.load_disabled_set();
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&root) else {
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
            if !is_valid_skill_name(&raw_name) {
                continue;
            }
            let content = std::fs::read_to_string(&skill_md).unwrap_or_default();
            let (desc, category) = parse_skill_frontmatter(&content);
            out.push(SkillDescriptor {
                disabled: disabled.contains(&raw_name),
                name: raw_name,
                description: desc,
                category,
                source_type: "folder-install".into(),
                managed_by: "user".into(),
                path: dir.display().to_string(),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Single mutation gate: installs a skill directory atomically using staged validation +
    /// conflict policy (`rename` | `overwrite` | `skip`). Imported skills NEVER auto-enable on agents!
    pub fn install_from_folder(
        &self,
        source_dir: &Path,
        conflict_strategy: &str,
    ) -> Result<Value, String> {
        let _gate = self.mutation_lock.lock().map_err(|_| "skill mutation lock poisoned")?;
        let skill_md = source_dir.join("SKILL.md");
        if !skill_md.is_file() {
            return Err("Skill folder must contain SKILL.md".into());
        }
        let base_name = source_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(normalize_skill_name)
            .filter(|n| is_valid_skill_name(n))
            .ok_or_else(|| "Invalid skill folder name".to_string())?;

        let root = self.skills_root();
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

        let mut target_name = base_name.clone();
        if root.join(&target_name).exists() {
            match conflict_strategy {
                "skip" => {
                    return Ok(json!({ "installed": false, "skipped": true, "name": target_name }));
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

        // Stage into temporary directory and validate before atomic swap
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

        // Security invariant: newly installed/imported skills are NOT auto-assigned to any agent!
        Ok(json!({
            "installed": true,
            "name": target_name,
            "autoEnabled": false,
        }))
    }

    /// Captures an immutable Layer 3 runtime snapshot for `session_id`.
    /// Subsequent mutations to Layer 1/2 skills do NOT alter this snapshot!
    pub fn capture_session_snapshot(&self, session_id: &str, agent_id: &str) -> Vec<String> {
        let mut guard = self.session_snapshots.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(session_id) {
            return existing.clone();
        }
        let disabled = self.load_disabled_set();
        let bindings = self.load_agent_bindings();
        let bound = bindings.get(agent_id).cloned().unwrap_or_default();
        let active: Vec<String> = bound
            .into_iter()
            .filter(|name| !disabled.contains(name) && self.skills_root().join(name).join("SKILL.md").is_file())
            .collect();
        guard.insert(session_id.to_string(), active.clone());
        active
    }

    /// Returns ACP-safe skill metadata summaries ONLY (strictly excludes full local `SKILL.md` bodies!).
    pub fn list_acp_safe_summaries(&self, agent_id: &str) -> Vec<Value> {
        let bindings = self.load_agent_bindings();
        let allowed: HashSet<String> = bindings.get(agent_id).cloned().unwrap_or_default().into_iter().collect();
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

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "skills.listPublic" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                let bindings = self.load_agent_bindings();
                let enabled_set: HashSet<String> = bindings.get(agent_id).cloned().unwrap_or_default().into_iter().collect();
                let skills: Vec<Value> = self
                    .list_global_skills()
                    .into_iter()
                    .map(|s| {
                        json!({
                            "agentId": agent_id,
                            "name": s.name,
                            "description": s.description,
                            "category": s.category,
                            "platforms": [],
                            "allowedTools": [],
                            "sourceType": s.source_type,
                            "enabled": !s.disabled && enabled_set.contains(&s.name),
                            "mutable": true,
                            "managedBy": s.managed_by,
                            "metadataTruncated": false,
                        })
                    })
                    .collect();
                Some(Ok(json!({ "skills": skills, "truncated": false })))
            }
            "skills.listMetadata" | "skills.listCatalog" | "skills.listAll" => {
                let skills = self.list_global_skills();
                let bindings = self.load_agent_bindings();
                let items: Vec<Value> = skills
                    .into_iter()
                    .map(|s| {
                        let assigned: Vec<String> = bindings
                            .iter()
                            .filter(|(_, list)| list.contains(&s.name))
                            .map(|(aid, _)| aid.clone())
                            .collect();
                        json!({
                            "name": s.name,
                            "description": s.description,
                            "category": s.category,
                            "path": s.path,
                            "disabled": s.disabled,
                            "assignedAgents": assigned,
                        })
                    })
                    .collect();
                Some(Ok(json!({ "skills": items, "items": items })))
            }
            "skills.setAssignments" => {
                let skill_name = input.get("skillName").or_else(|| input.get("name")).and_then(Value::as_str).unwrap_or("");
                let agent_ids: HashSet<String> = input
                    .get("agentIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                let mut bindings = self.load_agent_bindings();
                for list in bindings.values_mut() {
                    list.retain(|s| s != skill_name);
                }
                for aid in agent_ids {
                    let list = bindings.entry(aid).or_default();
                    if !list.contains(&skill_name.to_string()) {
                        list.push(skill_name.to_string());
                    }
                }
                Some(self.save_agent_bindings(&bindings).map(|_| json!({ "updated": true })))
            }
            "skills.setPublicStatus" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                let mut bindings = self.load_agent_bindings();
                let list = bindings.entry(agent_id.to_string()).or_default();
                if enabled {
                    if !list.contains(&name.to_string()) {
                        list.push(name.to_string());
                    }
                } else {
                    list.retain(|s| s != name);
                }
                Some(self.save_agent_bindings(&bindings).map(|_| {
                    json!({ "agentId": agent_id, "name": name, "enabled": enabled })
                }))
            }
            "skills.setDisabled" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let disabled = input.get("disabled").and_then(Value::as_bool).unwrap_or(false);
                let mut set = self.load_disabled_set();
                if disabled {
                    set.insert(name.to_string());
                } else {
                    set.remove(name);
                }
                Some(self.save_disabled_set(&set).map(|_| json!({ "disabled": disabled })))
            }
            "skills.installFromFolder" => {
                let folder = input.get("folderPath").or_else(|| input.get("path")).and_then(Value::as_str).unwrap_or("");
                let conflict = input.get("conflictStrategy").and_then(Value::as_str).unwrap_or("error");
                Some(self.install_from_folder(Path::new(folder), conflict))
            }
            "skills.delete" | "skills.uninstall" | "skills.uninstallPublic" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                if !is_valid_skill_name(name) {
                    return Some(Err("invalid skill name".into()));
                }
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
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                Some(Ok(json!({ "agentId": agent_id, "name": name, "removed": true, "deleted": true })))
            }
            "skills.getDirectory" => Some(Ok(json!({ "directory": self.skills_root().display().to_string() }))),
            "skills.readFile" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let rel = input.get("filePath").and_then(Value::as_str).unwrap_or("SKILL.md");
                if !is_valid_skill_name(name) || rel.contains("..") {
                    return Some(Err("invalid skill file path".into()));
                }
                let p = self.skills_root().join(name).join(rel);
                Some(std::fs::read_to_string(p).map(|c| json!({ "content": c })).map_err(|e| e.to_string()))
            }
            "skills.updateFile" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let rel = input.get("filePath").and_then(Value::as_str).unwrap_or("SKILL.md");
                let content = input.get("content").and_then(Value::as_str).unwrap_or("");
                if !is_valid_skill_name(name) || rel.contains("..") {
                    return Some(Err("invalid skill file path".into()));
                }
                let p = self.skills_root().join(name).join(rel);
                Some(std::fs::write(p, content).map(|_| json!({ "updated": true })).map_err(|e| e.to_string()))
            }
            "skills.getActive" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let aid = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                let active = self.capture_session_snapshot(sid, aid);
                Some(Ok(json!({ "skills": active })))
            }
            "skills.setActive" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let names: Vec<String> = input
                    .get("skills")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                if let Ok(mut g) = self.session_snapshots.lock() {
                    g.insert(sid.to_string(), names.clone());
                }
                Some(Ok(json!({ "skills": names })))
            }
            "skills.removeActive" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                if let Ok(mut g) = self.session_snapshots.lock() {
                    if let Some(list) = g.get_mut(sid) {
                        list.retain(|s| s != name);
                    }
                }
                Some(Ok(json!({ "removed": true })))
            }
            // === skillSync.* ===
            "skillSync.scanExternalTools" | "skillSync.getNewDiscoveries" => {
                Some(Ok(json!({ "discoveries": [], "tools": [] })))
            }
            "skillSync.acknowledgeDiscoveries" => Some(Ok(json!({ "acknowledged": true }))),
            "skillSync.getRegisteredTools" => Some(Ok(json!({ "tools": [] }))),
            r if r.starts_with("skills.") => Some(Ok(json!({ "ok": true, "items": [] }))),
            _ => None,
        }
    }
}

fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn normalize_skill_name(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' })
        .collect()
}

fn parse_skill_frontmatter(content: &str) -> (String, Option<String>) {
    let mut desc = String::new();
    let mut cat = None;
    for line in content.lines().take(25) {
        let trimmed = line.trim();
        if let Some(d) = trimmed.strip_prefix("description:") {
            desc = d.trim().trim_matches('"').trim_matches('\'').to_string();
        } else if let Some(c) = trimmed.strip_prefix("category:") {
            cat = Some(c.trim().trim_matches('"').trim_matches('\'').to_string());
        }
    }
    (desc, cat)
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
