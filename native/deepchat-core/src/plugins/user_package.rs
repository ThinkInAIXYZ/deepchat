//! Generic Codex (`.codex-plugin/plugin.json`), Claude (`.claude-plugin/plugin.json`),
//! and standard (`plugin.json`) user plugin package parsing, SHA-256 tree integrity
//! verification, safe archive/directory staging, and hook/MCP/skill extraction.

use super::PluginRecord;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_HOOKS_PER_PACKAGE: usize = 64;
const MAX_MCP_SERVERS_PER_PACKAGE: usize = 32;

/// Manifest format detected inside a user plugin package directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserPluginManifestFormat {
    Codex,
    Claude,
    Generic,
    Implicit,
}

impl UserPluginManifestFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Generic => "generic",
            Self::Implicit => "implicit",
        }
    }
}

pub fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && !id.ends_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn sanitize_plugin_id(raw: &str) -> String {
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
    if cleaned.is_empty() {
        format!("plugin-{}", &uuid::Uuid::new_v4().to_string()[..8])
    } else {
        cleaned
    }
}

pub fn resolve_subdir(root: &Path, sub: Option<&str>) -> Result<PathBuf, String> {
    let Some(rel) = sub else {
        return Ok(root.to_path_buf());
    };
    if rel.contains("..") || Path::new(rel).is_absolute() {
        return Err(format!("Unsafe plugin subdirectory: {rel}"));
    }
    let mut joined = root.to_path_buf();
    for part in Path::new(rel).components() {
        if !matches!(
            part,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        ) {
            return Err("Unsafe plugin subdirectory".into());
        }
        joined.push(part);
        if joined.is_symlink() {
            return Err("Symbolic links are not supported in plugin packages".into());
        }
    }
    if !joined.is_dir() {
        return Err(format!("Plugin subdirectory not found: {rel}"));
    }
    Ok(joined)
}

fn resolve_safe_relative_path(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw
        .trim()
        .strip_prefix("./")
        .unwrap_or(raw.trim())
        .trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.contains(['\\', ':', '\0'])
        || trimmed.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(format!("Invalid plugin relative path: {raw}"));
    }
    let candidate = root.join(trimmed);
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let canon_target = candidate.canonicalize().map_err(|e| e.to_string())?;
    if !canon_target.starts_with(&canon_root) {
        return Err(format!("Plugin path escapes package root: {raw}"));
    }
    Ok(canon_target)
}

pub fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    if src.is_symlink() {
        return Err("Symbolic links are not supported in plugin packages".into());
    }
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let s_path = entry.path();
        let d_path = dst.join(name);
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            copy_dir_recursive(&s_path, &d_path)?;
        } else if kind.is_file() {
            std::fs::copy(&s_path, &d_path).map_err(|e| e.to_string())?;
        } else {
            return Err("Only regular plugin files and directories are supported".into());
        }
    }
    Ok(())
}

pub fn extract_zip_safely(bytes: &[u8], dst: &Path) -> Result<(), String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("Invalid plugin ZIP archive: {e}"))?;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        if f.is_symlink() {
            return Err("Symbolic links are not supported in plugin packages".into());
        }
        let Some(enclosed) = f.enclosed_name() else {
            continue;
        };
        let out_path = dst.join(enclosed);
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
    Ok(())
}

/// Computes per-file SHA-256 hex digests and a deterministic Merkle-like tree digest
/// for every regular file under `root` (skipping `.git`, rejecting symlinks/special files).
pub fn compute_dir_digests(root: &Path) -> Result<(HashMap<String, String>, String), String> {
    if root.is_symlink() {
        return Err("Symbolic links are not supported in plugin packages".into());
    }
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            // Git metadata is excluded by the installer as well.
            if entry.file_name() == ".git" {
                continue;
            }
            let p = entry.path();
            if p.is_symlink() {
                return Err("Symbolic links are not supported in plugin packages".into());
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
                let hex: String = Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if files.insert(rel, hex).is_some() {
                    return Err("Duplicate plugin file path".into());
                }
            } else {
                return Err("Only regular plugin files and directories are supported".into());
            }
        }
    }
    let mut tree_hasher = Sha256::new();
    for (rel, hex) in &files {
        tree_hasher.update(rel.as_bytes());
        tree_hasher.update(b":");
        tree_hasher.update(hex.as_bytes());
        tree_hasher.update(b"\n");
    }
    let tree_digest: String = tree_hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((files.into_iter().collect(), tree_digest))
}

/// Verifies SHA-256 digests of every manifested file on disk before plugin activation.
pub fn verify_plugin_integrity(record: &PluginRecord) -> Result<(), String> {
    if record.integrity_digests.is_empty() {
        return Ok(());
    }
    let Some(root_str) = &record.root_dir else {
        return Err("Plugin has integrity manifest but missing rootDir".into());
    };
    let root = Path::new(root_str);
    for (rel, expected_hex) in &record.integrity_digests {
        if rel.contains("..") || Path::new(rel).is_absolute() {
            return Err(format!("Unsafe manifest path: {rel}"));
        }
        let file_path = root.join(rel);
        let bytes = std::fs::read(&file_path)
            .map_err(|e| format!("Missing manifested plugin file `{rel}`: {e}"))?;
        let actual_hex: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !actual_hex.eq_ignore_ascii_case(expected_hex) {
            return Err(format!(
                "Integrity digest mismatch for `{rel}`: expected {expected_hex}, got {actual_hex}"
            ));
        }
    }
    Ok(())
}

/// Reads the first present plugin manifest in priority order:
/// 1. `.codex-plugin/plugin.json` (Codex plugin format)
/// 2. `.claude-plugin/plugin.json` (Claude plugin format)
/// 3. `plugin.json` (generic manifest)
pub fn read_plugin_manifest(root: &Path) -> (UserPluginManifestFormat, Value) {
    let candidates = [
        (".codex-plugin/plugin.json", UserPluginManifestFormat::Codex),
        (
            ".claude-plugin/plugin.json",
            UserPluginManifestFormat::Claude,
        ),
        ("plugin.json", UserPluginManifestFormat::Generic),
    ];
    for (rel, format) in candidates {
        let p = root.join(rel);
        if p.is_file()
            && let Ok(raw) = std::fs::read_to_string(&p)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            return (format, val);
        }
    }
    (UserPluginManifestFormat::Implicit, json!({}))
}

pub fn plugin_manifest(root: &Path) -> Value {
    read_plugin_manifest(root).1
}

/// Parses and validates command hooks from inline manifest declarations or `hooks/hooks.json`.
/// Matches the shared `UserPluginPackage` contract so the UI displays the exact commands
/// eligible for execution after install and explicit activation.
pub fn parse_plugin_hooks(
    root: &Path,
    declared: Option<&Value>,
    findings: &mut Vec<String>,
) -> Result<Vec<Value>, String> {
    let config = match declared {
        Some(v) if v.is_object() => v.clone(),
        None if !root.join("hooks/hooks.json").is_file() => return Ok(vec![]),
        _ => {
            let path = match declared {
                Some(v) => v.as_str().ok_or("Invalid plugin hooks configuration")?,
                None => "hooks/hooks.json",
            };
            let real = resolve_safe_relative_path(root, path)
                .map_err(|_| "Invalid plugin hooks path".to_string())?;
            if !real.is_file()
                || real.metadata().map_err(|e| e.to_string())?.len() > MAX_MANIFEST_BYTES
            {
                return Err("Invalid plugin hooks file".into());
            }
            serde_json::from_slice(&std::fs::read(real).map_err(|e| e.to_string())?)
                .map_err(|_| "Invalid plugin hooks JSON")?
        }
    };
    let mut out = Vec::new();
    let events = config
        .get("hooks")
        .unwrap_or(&config)
        .as_object()
        .ok_or("Invalid hook groups")?;
    for (event, groups) in events {
        if !matches!(
            event.as_str(),
            "SessionStart" | "UserPromptSubmit" | "SubagentStart"
        ) {
            findings.push(format!("Unsupported hook event: {event}"));
            continue;
        }
        for (group_index, group) in groups
            .as_array()
            .ok_or("Invalid hook groups")?
            .iter()
            .enumerate()
        {
            let fields = group.as_object().ok_or("Invalid hook group")?;
            if fields
                .keys()
                .any(|k| !matches!(k.as_str(), "matcher" | "hooks"))
                || (event == "UserPromptSubmit" && fields.contains_key("matcher"))
            {
                findings.push(format!("Unsupported {event} hook group"));
                continue;
            }
            if let Some(matcher) = fields.get("matcher") {
                let pattern = matcher.as_str().ok_or("Invalid hook matcher")?;
                if pattern.trim().is_empty()
                    || pattern.len() > 256
                    || (!(event == "SubagentStart" && pattern == "*")
                        && regex::Regex::new(pattern).is_err())
                {
                    return Err("Invalid hook matcher".into());
                }
            }
            for (index, handler) in group["hooks"]
                .as_array()
                .ok_or("Invalid hook list")?
                .iter()
                .enumerate()
            {
                let fields = handler.as_object().ok_or("Invalid hook handler")?;
                if handler["type"] != "command"
                    || fields.keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "type" | "command" | "commandWindows" | "timeout" | "statusMessage"
                        )
                    })
                {
                    findings.push(format!("Unsupported {event} hook handler"));
                    continue;
                }
                for field in ["command", "commandWindows", "statusMessage"] {
                    if (field == "command" || fields.contains_key(field))
                        && handler[field].as_str().is_none_or(|v| {
                            v.trim().is_empty() || v.contains('\0') || v.len() > 32768
                        })
                    {
                        return Err(format!("Invalid {event} hook {field}"));
                    }
                }
                let timeout = match fields.get("timeout") {
                    Some(n) => n
                        .as_f64()
                        .filter(|n| *n > 0.0 && *n <= 30.0)
                        .ok_or("Invalid hook timeout")?,
                    None => 5.0,
                };
                let mut item = handler.clone();
                item.as_object_mut().unwrap().remove("type");
                item["event"] = json!(event);
                item["id"] = json!(format!("{event}:{group_index}:{index}"));
                item["timeout"] = json!(timeout);
                if let Some(matcher) = group.get("matcher") {
                    item["matcher"] = matcher.clone();
                }
                out.push(item);
                if out.len() > MAX_HOOKS_PER_PACKAGE {
                    return Err("Too many plugin command hooks".into());
                }
            }
        }
    }
    Ok(out)
}

fn parse_skill_frontmatter_name(skill_md: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(skill_md).ok()?;
    let rest = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))?;
    for line in rest.lines() {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some(val) = trimmed.strip_prefix("name:") {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn parse_plugin_skills(
    root: &Path,
    declared: Option<&Value>,
    findings: &mut Vec<String>,
) -> Vec<Value> {
    let mut dirs_to_scan: Vec<String> = Vec::new();
    match declared {
        Some(Value::String(s)) if !s.trim().is_empty() => dirs_to_scan.push(s.clone()),
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item.as_str().filter(|s| !s.trim().is_empty()) {
                    dirs_to_scan.push(s.to_string());
                } else if let Some(s) = item
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    dirs_to_scan.push(s.to_string());
                }
            }
        }
        None if root.join("skills").is_dir() => {
            dirs_to_scan.push("skills".to_string());
        }
        _ => {}
    }

    let mut seen_names = HashSet::new();
    let mut skills = Vec::new();

    for raw_dir in dirs_to_scan {
        let normalized = raw_dir
            .trim()
            .strip_prefix("./")
            .unwrap_or(raw_dir.trim())
            .trim_end_matches('/');
        // Support direct path to SKILL.md (e.g. `skills/foo/SKILL.md`) or directory
        let rel_dir = normalized.strip_suffix("/SKILL.md").unwrap_or(normalized);
        let Ok(resolved) = resolve_safe_relative_path(root, rel_dir) else {
            findings.push(format!("Invalid skill directory path: {raw_dir}"));
            continue;
        };
        if !resolved.is_dir() {
            continue;
        }
        let direct_md = resolved.join("SKILL.md");
        if direct_md.is_file() {
            let fallback = resolved
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("skill")
                .to_string();
            let sname = parse_skill_frontmatter_name(&direct_md).unwrap_or(fallback);
            if seen_names.insert(sname.clone()) {
                skills.push(json!({
                    "name": sname,
                    "path": format!("{rel_dir}/SKILL.md"),
                }));
            }
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&resolved) {
            let mut subdirs: Vec<_> = entries.flatten().collect();
            subdirs.sort_by_key(|e| e.file_name());
            for entry in subdirs {
                let p = entry.path();
                let md = p.join("SKILL.md");
                if p.is_dir() && md.is_file() {
                    let dir_name = entry.file_name().to_string_lossy().into_owned();
                    let sname =
                        parse_skill_frontmatter_name(&md).unwrap_or_else(|| dir_name.clone());
                    if seen_names.insert(sname.clone()) {
                        skills.push(json!({
                            "name": sname,
                            "path": format!("{rel_dir}/{dir_name}/SKILL.md"),
                        }));
                    }
                }
            }
        }
    }

    skills
}

fn parse_plugin_mcp_servers(
    root: &Path,
    declared: Option<&Value>,
    findings: &mut Vec<String>,
) -> Vec<Value> {
    let raw_config: Option<Value> = match declared {
        Some(v) if v.is_object() => Some(v.clone()),
        Some(Value::String(rel)) => resolve_safe_relative_path(root, rel)
            .ok()
            .filter(|p| p.is_file() && p.metadata().is_ok_and(|m| m.len() <= MAX_MANIFEST_BYTES))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok()),
        _ => {
            let default_path = root.join(".mcp.json");
            if default_path.is_file() {
                std::fs::read_to_string(&default_path)
                    .ok()
                    .and_then(|raw| serde_json::from_str(&raw).ok())
            } else {
                None
            }
        }
    };

    let Some(v) = raw_config else {
        return Vec::new();
    };
    let map_opt = v
        .get("mcpServers")
        .or_else(|| v.get("mcp_servers"))
        .or(Some(&v))
        .and_then(Value::as_object);
    let Some(servers) = map_opt else {
        return Vec::new();
    };

    let mut mcp_servers = Vec::new();
    for (sname, scfg) in servers {
        if !scfg.is_object() {
            continue;
        }
        if scfg.get("enabled").and_then(Value::as_bool) == Some(false) {
            findings.push(format!("MCP {sname}: disabled by its package"));
            continue;
        }
        if scfg.get("autoApprove").is_some() {
            findings.push(format!(
                "MCP {sname}: autoApprove is ignored; permissions remain host-owned"
            ));
        }
        let stype = scfg
            .get("type")
            .or_else(|| scfg.get("transport"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                if scfg.get("url").is_some() || scfg.get("baseUrl").is_some() {
                    "http"
                } else {
                    "stdio"
                }
            });
        if !matches!(stype, "stdio" | "http" | "sse") {
            findings.push(format!("MCP {sname}: unsupported transport {stype}"));
            continue;
        }

        let mut srv = json!({
            "name": sname,
            "type": stype,
        });
        if let Some(c) = scfg.get("command").and_then(Value::as_str) {
            srv["command"] = json!(c);
        }
        if let Some(a) = scfg.get("args").and_then(Value::as_array) {
            srv["args"] = json!(a);
        }
        if let Some(cwd) = scfg.get("cwd").and_then(Value::as_str) {
            srv["cwd"] = json!(cwd);
        }
        if let Some(u) = scfg
            .get("url")
            .or_else(|| scfg.get("baseUrl"))
            .and_then(Value::as_str)
        {
            srv["url"] = json!(u);
        }

        let mut merged_headers = serde_json::Map::new();
        for hkey in ["customHeaders", "headers", "http_headers"] {
            if let Some(hdrs) = scfg.get(hkey).and_then(Value::as_object) {
                for (hk, hv) in hdrs {
                    if let Some(s) = hv.as_str() {
                        merged_headers.insert(hk.clone(), json!(s));
                    }
                }
            }
        }
        if let Some(env_hdrs) = scfg.get("env_http_headers").and_then(Value::as_object) {
            for (hk, hv) in env_hdrs {
                if let Some(var_name) = hv.as_str().filter(|s| !s.trim().is_empty()) {
                    merged_headers.insert(hk.clone(), json!(format!("${{{var_name}}}")));
                }
            }
        }
        if let Some(bearer_var) = scfg
            .get("bearer_token_env_var")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            merged_headers.insert(
                "Authorization".into(),
                json!(format!("Bearer ${{{bearer_var}}}")),
            );
        }
        if !merged_headers.is_empty() {
            srv["headers"] = Value::Object(merged_headers);
        }

        let mut merged_env = serde_json::Map::new();
        if let Some(env_vars) = scfg.get("env_vars").and_then(Value::as_array) {
            for item in env_vars {
                if let Some(var_name) = item.as_str().filter(|s| !s.trim().is_empty()) {
                    merged_env.insert(var_name.to_string(), json!(format!("${{{var_name}}}")));
                }
            }
        }
        if let Some(env_obj) = scfg.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                merged_env.insert(k.clone(), v.clone());
            }
        }
        if !merged_env.is_empty() {
            srv["env"] = Value::Object(merged_env);
        }

        if let Some(auth_obj) = scfg.get("authorization").and_then(Value::as_object) {
            srv["authorization"] = Value::Object(auth_obj.clone());
        }

        let req_vars = extract_required_env_vars(&srv);
        srv["requiredVariables"] = json!(req_vars);
        mcp_servers.push(srv);
        if mcp_servers.len() >= MAX_MCP_SERVERS_PER_PACKAGE {
            break;
        }
    }
    mcp_servers
}

/// Parses a staged user plugin package directory (supporting Codex `.codex-plugin/plugin.json`,
/// Claude `.claude-plugin/plugin.json`, and generic `plugin.json`) and computes its deterministic
/// SHA-256 tree digest.
pub fn parse_user_plugin_package(root: &Path) -> Result<(Value, String), String> {
    let (_, digest) = compute_dir_digests(root)?;
    let (format, manifest) = read_plugin_manifest(root);
    let fallback_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("user-plugin");
    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.1.0")
        .to_string();
    let publisher = manifest
        .get("publisher")
        .and_then(Value::as_str)
        .or_else(|| manifest.get("author").and_then(Value::as_str))
        .or_else(|| manifest.pointer("/author/name").and_then(Value::as_str))
        .unwrap_or("Unknown")
        .to_string();
    let description = manifest
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut findings = Vec::new();
    if root.join(".app.json").is_file() {
        findings.push(
            "OpenAI app connector IDs require OpenAI account services and are unavailable in DeepChat"
                .to_string(),
        );
    }

    let skills = parse_plugin_skills(root, manifest.get("skills"), &mut findings);
    let mcp_servers = parse_plugin_mcp_servers(root, manifest.get("mcpServers"), &mut findings);
    let hooks = parse_plugin_hooks(root, manifest.get("hooks"), &mut findings)?;

    let package = json!({
        "name": name,
        "version": version,
        "publisher": publisher,
        "description": description,
        "format": format.as_str(),
        "skills": skills,
        "hooks": hooks,
        "mcpServers": mcp_servers,
        "findings": findings,
    });
    Ok((package, digest))
}

pub fn extract_required_env_vars(val: &Value) -> Vec<String> {
    let serialized = val.to_string();
    let mut vars = Vec::new();
    if let Ok(re) = regex::Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z0-9_]*)\}") {
        for cap in re.captures_iter(&serialized) {
            if let Some(m) = cap.get(1) {
                let name = m.as_str();
                if !matches!(
                    name,
                    "PLUGIN_ROOT" | "PLUGIN_DATA" | "CLAUDE_PLUGIN_ROOT" | "CLAUDE_PLUGIN_DATA"
                ) && !vars.iter().any(|v| v == name)
                {
                    vars.push(name.to_string());
                }
            }
        }
    }
    vars
}

pub fn expand_plugin_template(
    raw: &str,
    plugin_root: Option<&str>,
    arch: &str,
    target_plat: &str,
    extra_vars: &HashMap<String, String>,
) -> String {
    let mut out = raw
        .replace("${arch}", arch)
        .replace("${target.platform}", target_plat);
    if let Some(root) = plugin_root {
        out = out
            .replace("${plugin.root}", root)
            .replace("${PLUGIN_ROOT}", root)
            .replace("${CLAUDE_PLUGIN_ROOT}", root);
    }
    for (k, v) in extra_vars {
        out = out
            .replace(&format!("${{{k}}}"), v)
            .replace(&format!("${{env:{k}}}"), v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_plugin_manifest_with_hooks_mcp_and_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join(".codex-plugin")).unwrap();
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        std::fs::create_dir_all(root.join("skills/deploy-helper")).unwrap();

        std::fs::write(
            root.join(".codex-plugin/plugin.json"),
            json!({
                "name": "codex-ops",
                "version": "1.2.3",
                "author": { "name": "Ops Team" },
                "description": "Codex operations package",
                "skills": "./skills"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join(".mcp.json"),
            json!({
                "mcp_servers": {
                    "ops-api": {
                        "type": "http",
                        "url": "https://ops.example.com/mcp",
                        "bearer_token_env_var": "OPS_TOKEN",
                        "env_http_headers": { "X-Tenant": "OPS_TENANT" }
                    },
                    "ops-cli": {
                        "command": "node",
                        "args": ["${PLUGIN_ROOT}/cli.js"],
                        "env_vars": ["CLI_KEY"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("hooks/hooks.json"),
            json!({
                "hooks": {
                    "SessionStart": [{
                        "matcher": "startup",
                        "hooks": [{ "type": "command", "command": "echo hi", "timeout": 4 }]
                    }],
                    "UserPromptSubmit": [{
                        "hooks": [{ "type": "command", "command": "echo prompt" }]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("skills/deploy-helper/SKILL.md"),
            "---\nname: deploy-helper\ndescription: Helps deploy\n---\n# Deploy\n",
        )
        .unwrap();

        let (pkg, digest) = parse_user_plugin_package(root).unwrap();
        assert!(!digest.is_empty());
        assert_eq!(pkg["format"], "codex");
        assert_eq!(pkg["name"], "codex-ops");
        assert_eq!(pkg["publisher"], "Ops Team");
        assert_eq!(pkg["skills"].as_array().unwrap().len(), 1);
        assert_eq!(pkg["skills"][0]["name"], "deploy-helper");
        assert_eq!(pkg["hooks"].as_array().unwrap().len(), 2);

        let servers = pkg["mcpServers"].as_array().unwrap();
        assert_eq!(servers.len(), 2);
        let api = servers.iter().find(|s| s["name"] == "ops-api").unwrap();
        assert_eq!(api["headers"]["Authorization"], "Bearer ${OPS_TOKEN}");
        assert_eq!(api["headers"]["X-Tenant"], "${OPS_TENANT}");
        let req_vars: Vec<&str> = api["requiredVariables"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(req_vars.contains(&"OPS_TOKEN"));
        assert!(req_vars.contains(&"OPS_TENANT"));

        let cli = servers.iter().find(|s| s["name"] == "ops-cli").unwrap();
        assert_eq!(cli["env"]["CLI_KEY"], "${CLI_KEY}");
        assert_eq!(cli["requiredVariables"], json!(["CLI_KEY"]));
    }

    #[test]
    fn parses_claude_plugin_manifest_and_detects_tampering() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(root.join("custom-skills/reviewer")).unwrap();

        std::fs::write(
            root.join(".claude-plugin/plugin.json"),
            json!({
                "name": "claude-reviewer",
                "version": "2.0.0",
                "author": "Anthropic Community",
                "skills": ["./custom-skills/reviewer"],
                "mcpServers": {
                    "lint-mcp": {
                        "type": "stdio",
                        "command": "node",
                        "args": ["${CLAUDE_PLUGIN_ROOT}/lint.js"]
                    }
                },
                "hooks": {
                    "SubagentStart": [{
                        "matcher": "*",
                        "hooks": [{ "type": "command", "command": "echo subagent" }]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("custom-skills/reviewer/SKILL.md"),
            "---\nname: code-reviewer\ndescription: Reviews code\n---\nBody",
        )
        .unwrap();

        let (pkg, digest) = parse_user_plugin_package(root).unwrap();
        assert_eq!(pkg["format"], "claude");
        assert_eq!(pkg["publisher"], "Anthropic Community");
        assert_eq!(pkg["skills"][0]["name"], "code-reviewer");
        assert_eq!(pkg["skills"][0]["path"], "custom-skills/reviewer/SKILL.md");
        assert_eq!(pkg["mcpServers"][0]["name"], "lint-mcp");
        assert_eq!(pkg["mcpServers"][0]["requiredVariables"], json!([]));
        assert_eq!(pkg["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(pkg["hooks"][0]["event"], "SubagentStart");

        let (digests, tree_digest) = compute_dir_digests(root).unwrap();
        assert_eq!(tree_digest, digest);
        let rec = PluginRecord {
            id: "user.claude-reviewer".into(),
            name: "claude-reviewer".into(),
            version: "2.0.0".into(),
            official: false,
            enabled: false,
            quarantined: false,
            quarantine_reason: None,
            supported_platforms: vec!["darwin".into(), "win32".into(), "linux".into()],
            root_dir: Some(root.display().to_string()),
            integrity_digests: digests,
        };
        assert!(verify_plugin_integrity(&rec).is_ok());

        // Tamper with SKILL.md -> integrity check must reject!
        std::fs::write(root.join("custom-skills/reviewer/SKILL.md"), "tampered").unwrap();
        assert!(verify_plugin_integrity(&rec).is_err());
    }
}
