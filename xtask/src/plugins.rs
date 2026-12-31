use crate::util::{
    assert_safe_relative_path, command_exists, copy_dir_recursive, download_bytes_with_limit,
    ensure_tool, host_node_arch, host_node_platform, http_client, is_contained_path,
    is_valid_sha256, read_app_version, read_command, run_capture, run_status, set_executable,
    sha256_bytes, sha256_file,
};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use flate2::read::GzDecoder;
use rand::RngCore;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use tar::Archive;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const OFFICIAL_PLUGIN_SOURCE: &str = "deepchat-official";
pub const FREEFALL_PLUGIN_ID: &str = "com.deepchat.plugins.freefall";
pub const CUA_PLUGIN_ID: &str = "com.deepchat.plugins.cua";
pub const INTEGRITY_DESCRIPTOR_NAME: &str = "integrity.json";

pub const FREEFALL_DARWIN_HELPER_APP_NAME: &str = "DeepChat Freefall.app";
pub const FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME: &str = "deepchat-freefall";
pub const FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER: &str = "com.deepchat.freefall.helper";
pub const FREEFALL_HELPER_BINARY: &str = "DeepChat Freefall.app/Contents/MacOS/deepchat-freefall";
const FREEFALL_BUNDLE_NAME: &str = "DeepChat Freefall";

const RELATIVE_LOAD_PATH_PREFIXES: &[&str] = &["@executable_path/", "@loader_path/", "@rpath/"];
const SYSTEM_LOAD_PATH_PREFIXES: &[&str] = &["/System/Library/", "/usr/lib/"];
const FRAMEWORK_RELATIVE_LOAD_PATH_PREFIXES: &[&str] = &["@executable_path/", "@loader_path/"];

const MACH_O_MAGICS: &[[u8; 4]] = &[
    [0xbe, 0xba, 0xfe, 0xca],
    [0xbf, 0xba, 0xfe, 0xca],
    [0xca, 0xfe, 0xba, 0xbe],
    [0xca, 0xfe, 0xba, 0xbf],
    [0xce, 0xfa, 0xed, 0xfe],
    [0xcf, 0xfa, 0xed, 0xfe],
    [0xfe, 0xed, 0xfa, 0xce],
    [0xfe, 0xed, 0xfa, 0xcf],
];

pub fn freefall_allowed_entitlements() -> BTreeMap<String, bool> {
    BTreeMap::from([
        (
            "com.apple.security.automation.apple-events".to_string(),
            true,
        ),
        ("com.apple.security.device.screen-capture".to_string(), true),
    ])
}

fn cua_embedded_adapter_contract() -> Value {
    json!({
        "hostBundleId": "com.wefonk.deepchat",
        "driverVersion": "0.19.2",
        "contractVersion": "0.6.0",
        "toolsListSchemaVersion": "1",
        "capabilityVersion": "1",
        "mcpProtocolVersion": "2025-06-18"
    })
}

fn freefall_adapter_contract() -> Value {
    json!({
        "hostBundleId": "com.wefonk.deepchat",
        "driverVersion": "1.0.0",
        "contractVersion": "deepchat-stdio-v1",
        "toolsListSchemaVersion": "1",
        "capabilityVersion": "1",
        "mcpProtocolVersion": "2025-06-18"
    })
}

fn cua_platform_specific_tool_platforms(tool_name: &str) -> Option<&'static [&'static str]> {
    match tool_name {
        "debug_window_info" => Some(&["win32"]),
        "mouse_button_down" | "mouse_button_up" | "mouse_drag" | "parallel_mouse_drag" => {
            Some(&["linux"])
        }
        _ => None,
    }
}

// ---------- macOS release & load-path contracts ----------

pub fn is_release_notarization_enabled(env: &BTreeMap<String, String>) -> bool {
    env.get("build_for_release").is_some_and(|v| !v.is_empty())
}

pub fn current_env_map() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

pub fn parse_darwin_rpaths(output: &str) -> Vec<String> {
    let cmd_re = Regex::new(r"^\s*cmd (LC_[A-Z0-9_]+)\s*$").unwrap();
    let path_re = Regex::new(r"^\s*path (.+?) \(offset \d+\)\s*$").unwrap();
    let mut rpaths = Vec::new();
    let mut seen = BTreeSet::new();
    let mut expects_rpath = false;

    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(cap) = cmd_re.captures(line) {
            expects_rpath = &cap[1] == "LC_RPATH";
            continue;
        }
        if !expects_rpath {
            continue;
        }
        if let Some(cap) = path_re.captures(line) {
            let val = cap[1].to_string();
            if seen.insert(val.clone()) {
                rpaths.push(val);
            }
            expects_rpath = false;
        }
    }
    rpaths
}

pub fn parse_darwin_linked_libraries(output: &str) -> Vec<String> {
    let lib_re =
        Regex::new(r"^\s+(.+?) \((?:compatibility version|current version|offset) .+\)\s*$")
            .unwrap();
    let mut libs = Vec::new();
    let mut seen = BTreeSet::new();
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(cap) = lib_re.captures(line) {
            let val = cap[1].to_string();
            if seen.insert(val.clone()) {
                libs.push(val);
            }
        }
    }
    libs
}

pub fn is_allowed_darwin_load_path(value: &str) -> bool {
    if value.is_empty() || value.contains('\0') {
        return false;
    }
    if let Some(prefix) = RELATIVE_LOAD_PATH_PREFIXES
        .iter()
        .find(|p| value.starts_with(**p))
    {
        let rest = &value[prefix.len()..];
        let segments: Vec<&str> = rest.split('/').collect();
        if segments.is_empty() || segments[0].is_empty() {
            return false;
        }
        if !segments.iter().any(|s| *s == "." || *s == "..") {
            return true;
        }
        return FRAMEWORK_RELATIVE_LOAD_PATH_PREFIXES.contains(prefix)
            && segments.len() >= 2
            && segments[0] == ".."
            && segments[1] == "Frameworks"
            && !segments[2..].iter().any(|s| *s == "." || *s == "..");
    }

    if value.split('/').any(|s| s == "." || s == "..") {
        return false;
    }
    SYSTEM_LOAD_PATH_PREFIXES
        .iter()
        .any(|p| value.starts_with(*p))
}

pub fn find_disallowed_darwin_load_paths(values: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for v in values {
        if !is_allowed_darwin_load_path(v) && seen.insert(v.clone()) {
            out.push(v.clone());
        }
    }
    out
}

// ---------- Computer Use tool catalog contract ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComputerUseToolEntry {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComputerUseToolCatalog {
    pub version: String,
    pub tools: Vec<ComputerUseToolEntry>,
}

pub fn parse_computer_use_tool_catalog(
    input: &Value,
    source: &str,
) -> Result<ComputerUseToolCatalog> {
    let fail =
        |detail: &str| anyhow!("Invalid Computer Use MCP tool catalog \"{source}\": {detail}");
    let root = input
        .as_object()
        .ok_or_else(|| fail("root must be an object"))?;
    let version = root
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| fail("version must be a non-empty string"))?
        .to_string();
    let raw_tools = root
        .get("tools")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
        .ok_or_else(|| fail("tools must be a non-empty array"))?;

    let name_re = Regex::new(r"^[a-zA-Z0-9_-]+$").unwrap();
    let mut names = BTreeSet::new();
    let mut tools = Vec::with_capacity(raw_tools.len());

    for (idx, raw_tool) in raw_tools.iter().enumerate() {
        let loc = format!("tools[{idx}]");
        let obj = raw_tool
            .as_object()
            .ok_or_else(|| fail(&format!("{loc} must be an object")))?;
        let raw_name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let trimmed_name = raw_name.trim();
        if trimmed_name.is_empty() || trimmed_name != raw_name || !name_re.is_match(trimmed_name) {
            return Err(fail(&format!("{loc}.name must match ^[a-zA-Z0-9_-]+$")));
        }
        if !names.insert(trimmed_name.to_string()) {
            return Err(fail(&format!("duplicate tool name: {trimmed_name}")));
        }

        let description = obj
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| fail(&format!("{loc}.description must be a non-empty string")))?
            .to_string();

        let schema = obj
            .get("input_schema")
            .and_then(|v| v.as_object())
            .ok_or_else(|| fail(&format!("{loc}.input_schema must be an object")))?;
        if schema.get("type").and_then(|v| v.as_str()) != Some("object")
            || !schema.get("properties").is_some_and(|v| v.is_object())
        {
            return Err(fail(&format!(
                "{loc}.input_schema must declare type \"object\" and object properties"
            )));
        }
        if let Some(req_val) = schema.get("required") {
            let req_arr = req_val.as_array().ok_or_else(|| {
                fail(&format!(
                    "{loc}.input_schema.required must contain unique strings"
                ))
            })?;
            let mut req_seen = BTreeSet::new();
            for item in req_arr {
                let s = item.as_str().ok_or_else(|| {
                    fail(&format!(
                        "{loc}.input_schema.required must contain unique strings"
                    ))
                })?;
                if !req_seen.insert(s) {
                    return Err(fail(&format!(
                        "{loc}.input_schema.required must contain unique strings"
                    )));
                }
            }
        }

        let read_only = obj
            .get("read_only")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| fail(&format!("{loc}.read_only must be a boolean")))?;
        let destructive = obj
            .get("destructive")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| fail(&format!("{loc}.destructive must be a boolean")))?;
        let idempotent = obj
            .get("idempotent")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| fail(&format!("{loc}.idempotent must be a boolean")))?;

        tools.push(ComputerUseToolEntry {
            name: trimmed_name.to_string(),
            description,
            input_schema: Value::Object(schema.clone()),
            read_only,
            destructive,
            idempotent,
        });
    }

    Ok(ComputerUseToolCatalog { version, tools })
}

pub fn read_computer_use_tool_catalog(path: &Path) -> Result<ComputerUseToolCatalog> {
    let raw = fs::read_to_string(path).map_err(|e| {
        anyhow!(
            "Invalid Computer Use MCP tool catalog \"{}\": cannot read JSON: {e}",
            path.display()
        )
    })?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        anyhow!(
            "Invalid Computer Use MCP tool catalog \"{}\": cannot read JSON: {e}",
            path.display()
        )
    })?;
    parse_computer_use_tool_catalog(&parsed, &path.to_string_lossy())
}

pub fn generate_computer_use_tool_catalog(
    executable: &Path,
    output_path: &Path,
    expected_version: &str,
    repo_root: &Path,
) -> Result<ComputerUseToolCatalog> {
    let stdout = read_command(
        &executable.to_string_lossy(),
        &["dump-docs", "--type", "mcp", "--pretty"],
        repo_root,
    )
    .context("Unable to generate Computer Use MCP tool catalog")?;
    generate_computer_use_tool_catalog_from_json(
        &stdout,
        &format!("{} dump-docs --type mcp", executable.display()),
        output_path,
        expected_version,
    )
}

pub fn generate_computer_use_tool_catalog_from_json(
    raw_json: &str,
    source_label: &str,
    output_path: &Path,
    expected_version: &str,
) -> Result<ComputerUseToolCatalog> {
    let parsed: Value = serde_json::from_str(raw_json).with_context(|| {
        format!("Unable to generate Computer Use MCP tool catalog ({source_label})")
    })?;
    let catalog = parse_computer_use_tool_catalog(&parsed, source_label)?;
    if catalog.version != expected_version {
        bail!(
            "Computer Use MCP tool catalog version mismatch. Expected {expected_version}, got {}",
            catalog.version
        );
    }
    let mut rendered = serde_json::to_string_pretty(&catalog)?;
    rendered.push('\n');
    fs::write(output_path, rendered)?;
    Ok(catalog)
}

// ---------- macOS helper signing & verification ----------

fn is_ci_env(env: &BTreeMap<String, String>) -> bool {
    env.get("CI")
        .map(|v| {
            let low = v.trim().to_ascii_lowercase();
            !low.is_empty() && low != "0" && low != "false"
        })
        .unwrap_or(false)
}

pub fn validate_artifact_purpose(purpose: &str) -> Result<String> {
    if matches!(purpose, "distribution" | "verification") {
        Ok(purpose.to_string())
    } else {
        bail!("Unsupported artifact purpose: {purpose}");
    }
}

pub fn resolve_mac_signing_purpose(
    purpose: Option<&str>,
    env: &BTreeMap<String, String>,
) -> Result<String> {
    let norm = purpose.map(str::trim).unwrap_or("");
    if norm.is_empty() {
        if is_ci_env(env) {
            bail!(
                "macOS packaging in CI requires an explicit distribution or verification purpose"
            );
        }
        return Ok("development".to_string());
    }
    validate_artifact_purpose(norm)
}

pub fn validate_mac_signing_context(
    purpose: Option<&str>,
    env: &BTreeMap<String, String>,
) -> Result<String> {
    let resolved = resolve_mac_signing_purpose(purpose, env)?;
    if let Some(env_purpose) = env.get("PACKAGE_PURPOSE").map(|s| s.trim())
        && !env_purpose.is_empty()
    {
        let validated = validate_artifact_purpose(env_purpose)?;
        if validated != resolved {
            bail!(
                "macOS signing purpose mismatch: argument={resolved}, PACKAGE_PURPOSE={validated}"
            );
        }
    }
    let notarization = is_release_notarization_enabled(env);
    if resolved == "distribution" {
        if !notarization {
            bail!(
                "macOS distribution signing requires build_for_release to enable release notarization"
            );
        }
    } else if notarization {
        bail!("macOS {resolved} signing must not enable release notarization");
    }
    Ok(resolved)
}

fn is_file_path_like(val: &str) -> bool {
    (val.len() > 3 && val.as_bytes().get(1) == Some(&b':'))
        || val.starts_with('/')
        || val.starts_with("./")
        || val.starts_with("../")
}

pub fn redact_sensitive_security_diagnostic(value: &str, args: &[String]) -> String {
    let mut redacted = value.to_string();
    for i in 0..args.len().saturating_sub(1) {
        if matches!(args[i].as_str(), "-k" | "-p" | "-P") && !args[i + 1].is_empty() {
            redacted = redacted.replace(&args[i + 1], "<redacted>");
        }
    }
    for arg in args {
        if is_file_path_like(arg) {
            redacted = redacted.replace(arg, "<redacted>");
        }
    }
    let flag_re = Regex::new(r#"(^|\s)(-[kPp])(?:\s+|=)(?:"[^"]*"|'[^']*'|\S+)"#).unwrap();
    let cleaned = flag_re
        .replace_all(&redacted, "$1$2 <redacted>")
        .trim()
        .to_string();
    if cleaned.chars().count() > 1000 {
        format!("{}…", cleaned.chars().take(1000).collect::<String>())
    } else {
        cleaned
    }
}

pub fn assert_freefall_developer_id_metadata(details: &str) -> Result<()> {
    let auth_re = Regex::new(r"(?m)^Authority=Developer ID Application:").unwrap();
    if !auth_re.is_match(details) {
        bail!("Freefall macOS helper is not signed with a Developer ID Application certificate");
    }
    let ts_re = Regex::new(r"(?m)^Timestamp=(.+)$").unwrap();
    let ts = ts_re
        .captures(details)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();
    if ts.is_empty() || ts.eq_ignore_ascii_case("none") {
        bail!("Freefall macOS helper Developer ID signature does not contain a secure timestamp");
    }
    let rt_re = Regex::new(r"(?m)^CodeDirectory\b.*\bflags=.*\([^)]*\bruntime\b[^)]*\)").unwrap();
    if !rt_re.is_match(details) {
        bail!("Freefall macOS helper signature does not enable hardened runtime");
    }
    let id_re = Regex::new(r"(?m)^Identifier=(.+)$").unwrap();
    let id = id_re
        .captures(details)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();
    if id != FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER {
        bail!(
            "Freefall macOS helper bundle identifier mismatch: {}",
            if id.is_empty() { "<missing>" } else { &id }
        );
    }
    Ok(())
}

pub fn assert_freefall_entitlements(entitlements: &Value) -> Result<()> {
    let obj = entitlements
        .as_object()
        .ok_or_else(|| anyhow!("Freefall macOS helper entitlements must be a dictionary"))?;
    let expected = freefall_allowed_entitlements();
    let matches = obj.len() == expected.len()
        && expected
            .iter()
            .all(|(k, v)| obj.get(k).and_then(|val| val.as_bool()) == Some(*v));
    if !matches {
        bail!(
            "Freefall macOS helper entitlements must exactly match {}, received {}",
            serde_json::to_string(&expected)?,
            serde_json::to_string(entitlements)?
        );
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct MachOInspection {
    pub file_path: PathBuf,
    pub rpaths: Vec<String>,
    pub linked_libraries: Vec<String>,
}

pub fn assert_freefall_macho_load_paths(inspections: &[MachOInspection]) -> Result<()> {
    if inspections.is_empty() {
        bail!("Freefall macOS helper does not contain an inspectable Mach-O executable");
    }
    for insp in inspections {
        let bad_rpaths = find_disallowed_darwin_load_paths(&insp.rpaths);
        if !bad_rpaths.is_empty() {
            bail!(
                "Freefall Mach-O contains non-system RPATHs ({}): {}",
                bad_rpaths.join(", "),
                insp.file_path.display()
            );
        }
        let bad_libs = find_disallowed_darwin_load_paths(&insp.linked_libraries);
        if !bad_libs.is_empty() {
            bail!(
                "Freefall Mach-O contains non-system linked libraries ({}): {}",
                bad_libs.join(", "),
                insp.file_path.display()
            );
        }
    }
    Ok(())
}

pub fn has_macho_magic(path: &Path) -> Result<bool> {
    let mut f = fs::File::open(path)?;
    let mut buf = [0u8; 4];
    if f.read(&mut buf)? < 4 {
        return Ok(false);
    }
    Ok(MACH_O_MAGICS.contains(&buf))
}

fn collect_bundle_regular_files(dir: &Path, bundle_root_real: &Path) -> Result<Vec<PathBuf>> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|a| a.file_name());
    let mut files = Vec::new();
    for entry in entries {
        let p = entry.path();
        let meta = fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            let target = fs::canonicalize(&p).map_err(|_| {
                anyhow!(
                    "Freefall macOS helper contains a broken symbolic link: {}",
                    p.display()
                )
            })?;
            if !is_contained_path(bundle_root_real, &target) {
                bail!(
                    "Freefall macOS helper symbolic link escapes the bundle: {} -> {}",
                    p.display(),
                    target.display()
                );
            }
        } else if meta.is_dir() {
            files.extend(collect_bundle_regular_files(&p, bundle_root_real)?);
        } else if meta.is_file() {
            files.push(p);
        } else {
            bail!(
                "Freefall macOS helper contains an unsupported file type: {}",
                p.display()
            );
        }
    }
    Ok(files)
}

pub fn extract_freefall_entitlements(helper_app_path: &Path) -> Result<Value> {
    let tmp = tempfile::Builder::new()
        .prefix("deepchat-freefall-entitlements-")
        .tempdir()?;
    let ent_path = tmp.path().join("entitlements.plist");
    let out = run_capture(
        "/usr/bin/codesign",
        &[
            "--display",
            "--xml",
            "--entitlements",
            &ent_path.to_string_lossy(),
            &helper_app_path.to_string_lossy(),
        ],
        tmp.path(),
        &BTreeMap::new(),
    )?;
    if !out.status.success() {
        bail!(
            "codesign --entitlements failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let bytes = fs::read(&ent_path)
        .map_err(|_| anyhow!("Freefall macOS helper signature does not contain entitlements"))?;
    if bytes.is_empty() {
        bail!("Freefall macOS helper signature does not contain entitlements");
    }
    let plutil_out = read_command(
        "/usr/bin/plutil",
        &[
            "-convert",
            "json",
            "-o",
            "-",
            "--",
            &ent_path.to_string_lossy(),
        ],
        tmp.path(),
    )?;
    Ok(serde_json::from_str(&plutil_out)?)
}

pub fn inspect_freefall_helper_bundle(
    helper_app_path: &Path,
) -> Result<(Value, Vec<MachOInspection>)> {
    let helper_exec = helper_app_path
        .join("Contents")
        .join("MacOS")
        .join(FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME);
    for dir in [
        helper_app_path.to_path_buf(),
        helper_app_path.join("Contents"),
        helper_app_path.join("Contents/MacOS"),
    ] {
        let meta = fs::symlink_metadata(&dir)?;
        if meta.file_type().is_symlink() {
            bail!(
                "Freefall macOS helper directory must not be a symbolic link: {}",
                dir.display()
            );
        }
        if !meta.is_dir() {
            bail!(
                "Freefall macOS helper path is not a directory: {}",
                dir.display()
            );
        }
    }
    let exec_meta = fs::symlink_metadata(&helper_exec)?;
    if exec_meta.file_type().is_symlink() {
        bail!(
            "Freefall macOS helper executable must not be a symbolic link: {}",
            helper_exec.display()
        );
    }
    if !exec_meta.is_file() {
        bail!(
            "Freefall macOS helper executable is not a regular file: {}",
            helper_exec.display()
        );
    }

    let entitlements = extract_freefall_entitlements(helper_app_path)?;
    let root_real = fs::canonicalize(helper_app_path)?;
    let mut inspections = Vec::new();
    for file_path in collect_bundle_regular_files(helper_app_path, &root_real)? {
        if !has_macho_magic(&file_path)? {
            continue;
        }
        let file_desc = read_command(
            "/usr/bin/file",
            &["-b", &file_path.to_string_lossy()],
            &root_real,
        )?;
        if !file_desc.contains("Mach-O") {
            continue;
        }
        let load_cmds = read_command(
            "/usr/bin/otool",
            &["-l", &file_path.to_string_lossy()],
            &root_real,
        )?;
        let linked_libs = read_command(
            "/usr/bin/otool",
            &["-L", &file_path.to_string_lossy()],
            &root_real,
        )?;
        inspections.push(MachOInspection {
            file_path,
            rpaths: parse_darwin_rpaths(&load_cmds),
            linked_libraries: parse_darwin_linked_libraries(&linked_libs),
        });
    }
    if !inspections.iter().any(|i| i.file_path == helper_exec) {
        bail!(
            "Freefall macOS helper executable is not Mach-O: {}",
            helper_exec.display()
        );
    }
    Ok((entitlements, inspections))
}

pub fn verify_freefall_mac_helper_distribution(
    mac_app_path: &Path,
    team_id: &str,
) -> Result<usize> {
    let team_re = Regex::new(r"^[A-Z0-9]{10}$").unwrap();
    if !team_re.is_match(team_id) {
        bail!("Freefall helper Team ID must be a 10-character Apple team ID");
    }
    let helper_app_path = mac_app_path
        .join("Contents")
        .join("Helpers")
        .join(FREEFALL_DARWIN_HELPER_APP_NAME);
    let requirement =
        format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team_id}\"");

    let cwd = mac_app_path.parent().unwrap_or(Path::new("."));
    let empty = BTreeMap::new();
    run_status(
        "/usr/bin/codesign",
        &[
            "--verify",
            "--deep",
            "--strict",
            "--verbose=2",
            &helper_app_path.to_string_lossy(),
        ],
        cwd,
        &empty,
    )?;
    let disp = run_capture(
        "/usr/bin/codesign",
        &[
            "--display",
            "--verbose=4",
            &helper_app_path.to_string_lossy(),
        ],
        cwd,
        &empty,
    )?;
    let details = format!(
        "{}\n{}",
        String::from_utf8_lossy(&disp.stdout),
        String::from_utf8_lossy(&disp.stderr)
    );
    assert_freefall_developer_id_metadata(&details)?;
    run_status(
        "/usr/bin/codesign",
        &[
            "--verify",
            "--strict",
            "--test-requirement",
            &requirement,
            &helper_app_path.to_string_lossy(),
        ],
        cwd,
        &empty,
    )?;
    let (entitlements, inspections) = inspect_freefall_helper_bundle(&helper_app_path)?;
    assert_freefall_entitlements(&entitlements)?;
    assert_freefall_macho_load_paths(&inspections)?;
    for insp in &inspections {
        run_status(
            "/usr/bin/codesign",
            &[
                "--verify",
                "--strict",
                "--test-requirement",
                &requirement,
                &insp.file_path.to_string_lossy(),
            ],
            cwd,
            &empty,
        )?;
    }
    Ok(inspections.len())
}

pub fn sign_mac_helper(
    app_path: &Path,
    entitlements_path: &Path,
    purpose: Option<&str>,
    label: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(String, String)> {
    let resolved_purpose = validate_mac_signing_context(purpose, env)?;
    let empty = BTreeMap::new();
    if resolved_purpose != "distribution" {
        run_status(
            "/usr/bin/codesign",
            &[
                "--force",
                "--sign",
                "-",
                "--entitlements",
                &entitlements_path.to_string_lossy(),
                "--options",
                "runtime",
                "--timestamp=none",
                &app_path.to_string_lossy(),
            ],
            cwd,
            &empty,
        )?;
        run_status(
            "/usr/bin/codesign",
            &[
                "--verify",
                "--deep",
                "--strict",
                "--verbose=2",
                &app_path.to_string_lossy(),
            ],
            cwd,
            &empty,
        )?;
        println!(
            "Signed {label} for {resolved_purpose}: {}",
            app_path.display()
        );
        return Ok((resolved_purpose, "ad-hoc".to_string()));
    }

    // Distribution signing with optional temporary keychain from CSC_LINK
    let mut temp_dir: Option<tempfile::TempDir> = None;
    let mut keychain_file: Option<PathBuf> = env
        .get("CSC_KEYCHAIN")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mut existing_keychains: Vec<String> = Vec::new();
    let mut created_keychain = false;
    let mut changed_search_list = false;

    let run_sec = |args: &[String], fail_msg: &str| -> Result<String> {
        let out = run_capture("/usr/bin/security", args, cwd, &empty)?;
        if !out.status.success() {
            let stderr =
                redact_sensitive_security_diagnostic(&String::from_utf8_lossy(&out.stderr), args);
            bail!(
                "{fail_msg} (status={:?}; stderr={stderr})",
                out.status.code()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    };

    let result: Result<()> = (|| {
        if let Some(csc_link) = env.get("CSC_LINK").filter(|s| !s.trim().is_empty()) {
            let td = tempfile::Builder::new()
                .prefix("deepchat-macos-codesign-")
                .tempdir()?;
            let kc_path = td.path().join("deepchat-macos.keychain");
            let mut pw_bytes = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut pw_bytes);
            let kc_password = BASE64_STANDARD.encode(pw_bytes);
            let cert_password = env.get("CSC_KEY_PASSWORD").cloned().unwrap_or_default();

            let cert_path = resolve_certificate_path(csc_link, td.path(), cwd)?;
            let kc_list_out = run_sec(
                &["list-keychains".into(), "-d".into(), "user".into()],
                "Unable to list user keychains",
            )?;
            existing_keychains = kc_list_out
                .lines()
                .map(|l| l.trim().trim_matches('"').to_string())
                .filter(|l| !l.is_empty())
                .collect();

            run_sec(
                &[
                    "create-keychain".into(),
                    "-p".into(),
                    kc_password.clone(),
                    kc_path.to_string_lossy().into_owned(),
                ],
                "Unable to create the temporary macOS signing keychain",
            )?;
            created_keychain = true;

            run_sec(
                &[
                    "unlock-keychain".into(),
                    "-p".into(),
                    kc_password.clone(),
                    kc_path.to_string_lossy().into_owned(),
                ],
                "Unable to unlock the temporary macOS signing keychain",
            )?;
            run_sec(
                &[
                    "set-keychain-settings".into(),
                    kc_path.to_string_lossy().into_owned(),
                ],
                "Unable to configure temporary keychain settings",
            )?;
            run_sec(
                &[
                    "import".into(),
                    cert_path.to_string_lossy().into_owned(),
                    "-k".into(),
                    kc_path.to_string_lossy().into_owned(),
                    "-T".into(),
                    "/usr/bin/codesign".into(),
                    "-P".into(),
                    cert_password,
                ],
                "Unable to import the macOS signing certificate",
            )?;
            run_sec(
                &[
                    "set-key-partition-list".into(),
                    "-S".into(),
                    "apple-tool:,apple:".into(),
                    "-s".into(),
                    "-k".into(),
                    kc_password,
                    kc_path.to_string_lossy().into_owned(),
                ],
                "Unable to configure access to the temporary macOS signing keychain",
            )?;

            let mut set_args = vec![
                "list-keychains".into(),
                "-d".into(),
                "user".into(),
                "-s".into(),
                kc_path.to_string_lossy().into_owned(),
            ];
            set_args.extend(existing_keychains.iter().cloned());
            run_sec(&set_args, "Unable to update keychain search list")?;
            changed_search_list = true;

            keychain_file = Some(kc_path);
            temp_dir = Some(td);
        }

        let mut find_args = vec![
            "find-identity".into(),
            "-v".into(),
            "-p".into(),
            "codesigning".into(),
        ];
        if let Some(kc) = &keychain_file {
            find_args.push(kc.to_string_lossy().into_owned());
        }
        let id_out = run_sec(&find_args, "Unable to find codesigning identities")?;
        let qualifier = env
            .get("DEEPCHAT_MAC_CODESIGN_IDENTITY")
            .or_else(|| env.get("CSC_NAME"))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let hex40 = Regex::new(r"[A-Fa-f0-9]{40}").unwrap();
        let identity = id_out
            .lines()
            .find(|line| {
                line.contains("\"Developer ID Application:")
                    && qualifier.is_none_or(|q| line.contains(q))
            })
            .and_then(|line| hex40.find(line))
            .map(|m| m.as_str().to_string())
            .ok_or_else(|| {
                anyhow!(
                    "Unable to find a Developer ID Application identity for macOS helper signing"
                )
            })?;

        let mut sign_args = vec![
            "--force".into(),
            "--sign".into(),
            identity,
            "--entitlements".into(),
            entitlements_path.to_string_lossy().into_owned(),
            "--options".into(),
            "runtime".into(),
            "--timestamp".into(),
        ];
        if let Some(kc) = &keychain_file {
            sign_args.push("--keychain".into());
            sign_args.push(kc.to_string_lossy().into_owned());
        }
        sign_args.push(app_path.to_string_lossy().into_owned());
        run_status("/usr/bin/codesign", &sign_args, cwd, &empty)?;
        run_status(
            "/usr/bin/codesign",
            &[
                "--verify",
                "--deep",
                "--strict",
                "--verbose=2",
                &app_path.to_string_lossy(),
            ],
            cwd,
            &empty,
        )?;
        let dv = run_capture(
            "/usr/bin/codesign",
            &["-dv", "--verbose=4", &app_path.to_string_lossy()],
            cwd,
            &empty,
        )?;
        let dv_text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&dv.stdout),
            String::from_utf8_lossy(&dv.stderr)
        );
        if !dv_text.contains("Authority=Developer ID Application:") {
            bail!("macOS helper must be signed with a Developer ID Application certificate");
        }
        if !dv_text.contains("Timestamp=") {
            bail!("macOS helper signature must include a secure timestamp");
        }
        Ok(())
    })();

    // Always restore keychain list & delete temp keychain
    if changed_search_list {
        let mut restore = vec![
            "list-keychains".into(),
            "-d".into(),
            "user".into(),
            "-s".into(),
        ];
        restore.extend(existing_keychains);
        let _ = run_capture("/usr/bin/security", &restore, cwd, &empty);
    }
    if created_keychain && let Some(kc) = &keychain_file {
        let _ = run_capture(
            "/usr/bin/security",
            &["delete-keychain".into(), kc.to_string_lossy().into_owned()],
            cwd,
            &empty,
        );
    }
    drop(temp_dir);

    result?;
    println!("Signed {label} for distribution: {}", app_path.display());
    Ok((resolved_purpose, "developer-id".to_string()))
}

fn resolve_certificate_path(csc_link: &str, temp_root: &Path, cwd: &Path) -> Result<PathBuf> {
    let trimmed = csc_link.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        return Ok(PathBuf::from(rest));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        return Ok(PathBuf::from(home).join(rest));
    }
    if is_file_path_like(trimmed) {
        return Ok(cwd.join(trimmed));
    }
    if trimmed.starts_with("https://") {
        let client = http_client(60, "DeepChat xtask codesign")?;
        let bytes = download_bytes_with_limit(&client, trimmed, 16 * 1024 * 1024)?;
        let cert_path = temp_root.join("certificate.p12");
        fs::write(&cert_path, bytes)?;
        return Ok(cert_path);
    }
    let b64 = match trimmed.find(";base64,") {
        Some(idx) if trimmed.starts_with("data:") => &trimmed[idx + 8..],
        _ => trimmed,
    };
    let decoded = BASE64_STANDARD
        .decode(b64.trim())
        .context("failed to base64-decode CSC_LINK certificate")?;
    let cert_path = temp_root.join("certificate.p12");
    fs::write(&cert_path, decoded)?;
    Ok(cert_path)
}

// ---------- Plugin manifest validation, integrity & packaging ----------

pub fn is_computer_use_plugin(plugin_id: &str) -> bool {
    plugin_id == CUA_PLUGIN_ID || plugin_id == FREEFALL_PLUGIN_ID
}

pub fn runtime_binary_path(platform: &str) -> Result<&'static str> {
    match platform {
        "darwin" => Ok(FREEFALL_HELPER_BINARY),
        "win32" => Ok("cua-driver.exe"),
        "linux" => Ok("cua-driver"),
        _ => bail!("Unsupported Computer Use runtime platform: {platform}"),
    }
}

pub fn is_manifest_target_supported(
    manifest: &Value,
    target_platform: &str,
    target_arch: &str,
) -> bool {
    let norm_p = target_platform.to_ascii_lowercase();
    let norm_a = target_arch.to_ascii_lowercase();
    let id = manifest.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if id == FREEFALL_PLUGIN_ID && norm_p != "darwin" {
        return false;
    }
    if id == CUA_PLUGIN_ID && norm_p != "win32" && norm_p != "linux" {
        return false;
    }
    let aliases: Vec<&str> = if norm_p == "darwin" {
        vec!["darwin", "macos", "mac"]
    } else {
        vec![norm_p.as_str()]
    };
    if let Some(targets) = manifest
        .get("engines")
        .and_then(|e| e.get("targets"))
        .and_then(|t| t.as_array())
        && !targets.is_empty()
    {
        let supported: Vec<String> = targets
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_ascii_lowercase()))
            .collect();
        return aliases
            .iter()
            .any(|p| supported.contains(&format!("{p}/{norm_a}")));
    }
    let platforms: BTreeSet<String> = manifest
        .get("engines")
        .and_then(|e| e.get("platforms"))
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_ascii_lowercase()))
                .collect()
        })
        .unwrap_or_default();
    aliases.iter().any(|p| platforms.contains(*p))
}

pub fn assert_unlinked_runtime_directories(
    plugin_dir: &Path,
    target_segments: &[&str],
) -> Result<()> {
    let mut dir = plugin_dir.to_path_buf();
    let mut segments = vec!["", "runtime"];
    segments.extend_from_slice(target_segments);
    for seg in segments {
        if !seg.is_empty() {
            dir = dir.join(seg);
        }
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    bail!(
                        "Computer Use runtime requires a real directory: {}",
                        dir.display()
                    );
                }
            }
        }
    }
    Ok(())
}

fn assert_plugin_file(plugin_dir: &Path, rel: &str, label: &str) -> Result<PathBuf> {
    let norm = assert_safe_relative_path(rel, label)?;
    let abs = plugin_dir.join(&norm);
    if !abs.is_file() {
        bail!("Missing {label}: {rel}");
    }
    Ok(abs)
}

fn plugin_file_exists(plugin_dir: &Path, rel: &str) -> Result<bool> {
    let norm = assert_safe_relative_path(rel, rel)?;
    Ok(plugin_dir.join(norm).exists())
}

fn read_plist_string(plist: &str, key: &str) -> Option<String> {
    let escaped = regex::escape(key);
    let re = Regex::new(&format!(r"<key>{escaped}</key>\s*<string>([^<]*)</string>")).ok()?;
    re.captures(plist).map(|c| c[1].to_string())
}

fn artifact_base_name(plugin_id: &str) -> String {
    if let Some(rest) = plugin_id.strip_prefix("com.deepchat.plugins.") {
        format!("deepchat-plugin-{rest}")
    } else {
        plugin_id.to_string()
    }
}

pub fn artifact_file_name(plugin_id: &str, version: &str, platform: &str, arch: &str) -> String {
    let base = artifact_base_name(plugin_id);
    let safe_id: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{safe_id}-{version}-{platform}-{arch}.dcplugin")
}

pub fn create_package_manifest(
    manifest: &Value,
    version: &str,
    target_platform: &str,
    target_arch: &str,
) -> Result<Value> {
    let mut cloned = manifest.clone();
    if let Some(obj) = cloned.as_object_mut() {
        obj.insert("version".into(), Value::String(version.to_string()));
    }
    let tag = if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    };
    let rendered = serde_json::to_string(&cloned)?
        .replace("${app.version}", version)
        .replace("${arch}", target_arch)
        .replace("${target.platform}", target_platform)
        .replace(
            "${github.release.download}",
            &format!("https://github.com/ThinkInAIXYZ/deepchat/releases/download/{tag}"),
        );
    let mut next: Value = serde_json::from_str(&rendered)?;
    if is_manifest_target_supported(&next, target_platform, target_arch)
        && let Some(engines) = next.get_mut("engines").and_then(|v| v.as_object_mut())
        && engines.get("targets").is_some_and(|v| v.is_array())
    {
        engines.insert(
            "targets".into(),
            json!([format!("{target_platform}/{target_arch}")]),
        );
    }
    if next
        .get("source")
        .and_then(|s| s.get("type"))
        .and_then(|v| v.as_str())
        == Some(OFFICIAL_PLUGIN_SOURCE)
    {
        let id = next.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let asset = artifact_file_name(id, version, target_platform, target_arch);
        if let Some(src) = next.get_mut("source").and_then(|v| v.as_object_mut()) {
            src.insert(
                "url".into(),
                Value::String(format!(
                    "https://github.com/ThinkInAIXYZ/deepchat/releases/download/{tag}/{asset}"
                )),
            );
        }
    }
    Ok(next)
}

pub fn validate_manifest(plugin_dir: &Path, manifest: &Value) -> Result<()> {
    for field in ["id", "name", "version", "publisher"] {
        let val = manifest
            .get(field)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if val.is_empty() {
            bail!("plugin.json field \"{field}\" is required");
        }
    }
    if manifest
        .get("source")
        .and_then(|s| s.get("type"))
        .and_then(|v| v.as_str())
        != Some(OFFICIAL_PLUGIN_SOURCE)
    {
        bail!("Only official-source plugins can be packaged");
    }
    if manifest
        .get("source")
        .and_then(|s| s.get("publisher"))
        .and_then(|v| v.as_str())
        != manifest.get("publisher").and_then(|v| v.as_str())
    {
        bail!("source.publisher must match publisher");
    }
    if !manifest
        .get("engines")
        .and_then(|e| e.get("platforms"))
        .and_then(|p| p.as_array())
        .is_some_and(|a| !a.is_empty())
    {
        bail!("engines.platforms must declare at least one platform");
    }
    if let Some(targets) = manifest.get("engines").and_then(|e| e.get("targets"))
        && !targets.as_array().is_some_and(|a| !a.is_empty())
    {
        bail!("engines.targets must be a non-empty array when declared");
    }
    if let Some(skills) = manifest.get("skills").and_then(|v| v.as_array()) {
        for s in skills {
            let sid = s.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let spath = s.get("path").and_then(|v| v.as_str()).unwrap_or("");
            assert_plugin_file(plugin_dir, spath, &format!("skill {sid}"))?;
        }
    }
    if let Some(contribs) = manifest
        .get("settingsContributions")
        .and_then(|v| v.as_array())
    {
        for c in contribs {
            let cid = c.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let entry = c.get("entry").and_then(|v| v.as_str()).unwrap_or("");
            let preload = c.get("preloadTypes").and_then(|v| v.as_str()).unwrap_or("");
            assert_plugin_file(plugin_dir, entry, &format!("settings entry {cid}"))?;
            assert_plugin_file(plugin_dir, preload, &format!("preload types {cid}"))?;
        }
    }
    Ok(())
}

pub fn scope_cua_tool_policy_to_target(
    plugin_dir: &Path,
    manifest: &mut Value,
    target_platform: &str,
    target_arch: &str,
) -> Result<()> {
    if manifest.get("id").and_then(|v| v.as_str()) != Some(CUA_PLUGIN_ID) {
        return Ok(());
    }
    let catalog_rel = manifest
        .get("mcpServers")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("id").and_then(|v| v.as_str()) == Some("cua-driver"))
        })
        .and_then(|s| s.get("toolCatalog"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("CUA plugin must declare a target-specific tool catalog"))?
        .to_string();

    let catalog_file = assert_plugin_file(
        plugin_dir,
        &catalog_rel,
        &format!("Computer Use MCP tool catalog {target_platform}/{target_arch}"),
    )?;
    let catalog = read_computer_use_tool_catalog(&catalog_file)?;
    let catalog_names: Vec<String> = catalog.tools.iter().map(|t| t.name.clone()).collect();
    let catalog_set: BTreeSet<&str> = catalog_names.iter().map(String::as_str).collect();

    let policies = manifest
        .get_mut("toolPolicies")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| anyhow!("CUA must declare exactly one cua-driver tool policy"))?;
    let mut matching_indices = Vec::new();
    for (idx, p) in policies.iter().enumerate() {
        if p.get("serverId").and_then(|v| v.as_str()) == Some("cua-driver") {
            matching_indices.push(idx);
        }
    }
    if matching_indices.len() != 1 {
        bail!("CUA must declare exactly one cua-driver tool policy");
    }
    let policy_tools = policies[matching_indices[0]]
        .get("tools")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow!("CUA must declare exactly one cua-driver tool policy"))?
        .clone();

    for (name, dec_val) in &policy_tools {
        let dec = dec_val.as_str().unwrap_or("");
        if !matches!(dec, "allow" | "ask" | "deny") {
            bail!("Computer Use tool policy {name} has invalid decision: {dec}");
        }
    }

    let missing: Vec<&str> = catalog_names
        .iter()
        .map(String::as_str)
        .filter(|n| !policy_tools.contains_key(*n))
        .collect();
    let invalid_platform: Vec<&str> = catalog_names
        .iter()
        .map(String::as_str)
        .filter(|n| {
            cua_platform_specific_tool_platforms(n)
                .is_some_and(|plats| !plats.contains(&target_platform))
        })
        .collect();
    let invalid_extra: Vec<&str> = policy_tools
        .keys()
        .map(String::as_str)
        .filter(|n| {
            if catalog_set.contains(n) {
                return false;
            }
            cua_platform_specific_tool_platforms(n)
                .is_none_or(|plats| plats.contains(&target_platform))
        })
        .collect();

    if !missing.is_empty() || !invalid_platform.is_empty() || !invalid_extra.is_empty() {
        let mut extra: Vec<&str> = invalid_platform
            .into_iter()
            .chain(invalid_extra)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        extra.sort();
        let mut missing_sorted = missing;
        missing_sorted.sort();
        bail!(
            "Computer Use tool policy/catalog mismatch (missing: {}; extra: {})",
            if missing_sorted.is_empty() {
                "none".to_string()
            } else {
                missing_sorted.join(", ")
            },
            if extra.is_empty() {
                "none".to_string()
            } else {
                extra.join(", ")
            }
        );
    }

    let mut scoped = Map::new();
    for name in &catalog_names {
        scoped.insert(name.clone(), policy_tools[name].clone());
    }
    policies[matching_indices[0]]
        .as_object_mut()
        .unwrap()
        .insert("tools".into(), Value::Object(scoped));
    Ok(())
}

fn validate_freefall_runtime_bundle(plugin_dir: &Path, target_arch: &str) -> Result<()> {
    let helper_root = format!("runtime/darwin/{target_arch}/{FREEFALL_DARWIN_HELPER_APP_NAME}");
    let legacy_exec =
        format!("runtime/darwin/{target_arch}/CuaDriver.app/Contents/MacOS/cua-driver");
    let legacy_res = format!("{helper_root}/Contents/CodeResources");
    if plugin_file_exists(plugin_dir, &legacy_exec)? {
        bail!("Freefall macOS runtime must not stage legacy helper path {legacy_exec}");
    }
    if plugin_file_exists(plugin_dir, &legacy_res)? {
        bail!("Freefall macOS runtime must not stage legacy signature file {legacy_res}");
    }
    let plist_path = assert_plugin_file(
        plugin_dir,
        &format!("{helper_root}/Contents/Info.plist"),
        &format!("Freefall macOS helper Info.plist {target_arch}"),
    )?;
    let plist = fs::read_to_string(&plist_path)?;
    if read_plist_string(&plist, "CFBundleIdentifier").as_deref()
        != Some(FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER)
    {
        bail!(
            "Freefall macOS helper CFBundleIdentifier must be {FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER}"
        );
    }
    if read_plist_string(&plist, "CFBundleExecutable").as_deref()
        != Some(FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME)
    {
        bail!(
            "Freefall macOS helper CFBundleExecutable must be {FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME}"
        );
    }
    Ok(())
}

pub fn validate_computer_use_runtime(
    plugin_dir: &Path,
    manifest: &mut Value,
    target_platform: &str,
    target_arch: &str,
) -> Result<()> {
    let plugin_id = manifest
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !is_computer_use_plugin(&plugin_id) {
        return Ok(());
    }
    let key = format!("{target_platform}/{target_arch}");
    let freefall = plugin_id == FREEFALL_PLUGIN_ID;
    let server_id = if freefall { "freefall" } else { "cua-driver" };

    assert_unlinked_runtime_directories(plugin_dir, &[target_platform, target_arch])?;
    scope_cua_tool_policy_to_target(plugin_dir, manifest, target_platform, target_arch)?;

    let bin_rel = format!("runtime/{key}/{}", runtime_binary_path(target_platform)?);
    assert_plugin_file(
        plugin_dir,
        &bin_rel,
        &format!("Computer Use runtime binary {key}"),
    )?;
    if target_platform == "win32"
        && plugin_file_exists(
            plugin_dir,
            &format!("runtime/win32/{target_arch}/cua-driver-uia.exe"),
        )?
    {
        bail!("CUA Windows runtime {key} must not bundle cua-driver-uia.exe");
    }
    if freefall {
        validate_freefall_runtime_bundle(plugin_dir, target_arch)?;
    }

    let expected_detect = if freefall {
        json!([
            format!("app-helper:{FREEFALL_HELPER_BINARY}"),
            format!("plugin:runtime/darwin/{target_arch}/{FREEFALL_HELPER_BINARY}")
        ])
    } else {
        json!([
            format!("plugin:runtime/win32/{target_arch}/cua-driver.exe"),
            format!("plugin:runtime/linux/{target_arch}/cua-driver")
        ])
    };
    if manifest.get("runtime").and_then(|r| r.get("detect")) != Some(&expected_detect) {
        bail!("{plugin_id} runtime detect paths must match {expected_detect}");
    }

    let servers = manifest
        .get("mcpServers")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("{plugin_id} must declare mcpServers"))?;
    let expected_cmd = format!("${{runtime.{server_id}.command}}");
    if manifest
        .get("runtime")
        .and_then(|r| r.get("id"))
        .and_then(|v| v.as_str())
        != Some(server_id)
        || servers.len() != 1
        || servers[0].get("id").and_then(|v| v.as_str()) != Some(server_id)
        || servers[0].get("command").and_then(|v| v.as_str()) != Some(expected_cmd.as_str())
        || servers[0].get("transport").and_then(|v| v.as_str()) != Some("stdio")
    {
        bail!("{plugin_id} must declare the {server_id} stdio server and runtime");
    }

    let expected_adapter = if freefall {
        "freefall-stdio-v1"
    } else {
        "cua-embedded-v1"
    };
    if manifest
        .get("runtime")
        .and_then(|r| r.get("adapter"))
        .and_then(|v| v.as_str())
        != Some(expected_adapter)
    {
        bail!("{plugin_id} runtime must use the {expected_adapter} adapter");
    }
    let expected_integrity =
        format!("runtime/{target_platform}/{target_arch}/{INTEGRITY_DESCRIPTOR_NAME}");
    if manifest
        .get("runtime")
        .and_then(|r| r.get("integrityDescriptor"))
        .and_then(|v| v.as_str())
        != Some(expected_integrity.as_str())
    {
        bail!("Computer Use runtime integrityDescriptor must be {expected_integrity}");
    }

    let expected_contract = if freefall {
        freefall_adapter_contract()
    } else {
        cua_embedded_adapter_contract()
    };
    if manifest
        .get("runtime")
        .and_then(|r| r.get("adapterContract"))
        != Some(&expected_contract)
    {
        bail!("Computer Use runtime adapter contract must be {expected_contract}");
    }

    let server = &servers[0];
    if server.get("args") != Some(&json!(["mcp", "--embedded"])) {
        bail!("Computer Use MCP server args must be [\"mcp\",\"--embedded\"]");
    }
    if server.get("startMode").and_then(|v| v.as_str()) != Some("onDemand")
        || server.get("surfaces") != Some(&json!(["tools"]))
        || server.get("inheritEnv").and_then(|v| v.as_str()) != Some("minimal")
    {
        bail!(
            "Computer Use MCP server must be on-demand, tools-only, and use minimal environment inheritance"
        );
    }
    let expected_catalog = format!("runtime/{target_platform}/{target_arch}/tool-catalog.json");
    if server.get("toolCatalog").and_then(|v| v.as_str()) != Some(expected_catalog.as_str()) {
        bail!("Computer Use MCP server toolCatalog must be {expected_catalog}");
    }
    if let Some(env_val) = server.get("env")
        && env_val != &json!({})
    {
        bail!("Computer Use MCP server must not declare environment overrides");
    }

    let catalog_path = assert_plugin_file(
        plugin_dir,
        &expected_catalog,
        &format!("Computer Use MCP tool catalog {key}"),
    )?;
    let catalog = read_computer_use_tool_catalog(&catalog_path)?;
    let expected_drv = expected_contract["driverVersion"].as_str().unwrap();
    if catalog.version != expected_drv {
        bail!("Computer Use MCP tool catalog version must be {expected_drv}");
    }

    let policies = manifest
        .get("toolPolicies")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("{plugin_id} must declare exactly one {server_id} tool policy"))?;
    if policies.len() != 1
        || policies[0].get("serverId").and_then(|v| v.as_str()) != Some(server_id)
    {
        bail!("{plugin_id} must declare exactly one {server_id} tool policy");
    }
    let tools_map = policies[0]
        .get("tools")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow!("{plugin_id} must declare exactly one {server_id} tool policy"))?;
    let mut cat_names: Vec<&str> = catalog.tools.iter().map(|t| t.name.as_str()).collect();
    cat_names.sort();
    let mut pol_names: Vec<&str> = tools_map.keys().map(String::as_str).collect();
    pol_names.sort();
    if cat_names != pol_names {
        bail!("Computer Use tool policy/catalog mismatch");
    }
    for (k, v) in tools_map {
        let dec = v.as_str().unwrap_or("");
        if !matches!(dec, "allow" | "ask" | "deny") {
            bail!("Computer Use tool policy {k} has invalid decision: {dec}");
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PackagedFile {
    pub content: Vec<u8>,
    pub mode: u32,
}

fn file_unix_mode(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

fn should_skip_package_entry(
    rel_path: &str,
    plugin_id: &str,
    target_platform: &str,
    target_arch: &str,
) -> bool {
    if !is_computer_use_plugin(plugin_id) {
        return false;
    }
    let parts: Vec<&str> = rel_path.split('/').collect();
    if parts.len() >= 3 && parts[0] == "runtime" {
        return parts[1] != target_platform || parts[2] != target_arch;
    }
    false
}

fn collect_plugin_files(
    plugin_dir: &Path,
    plugin_id: &str,
    target_platform: &str,
    target_arch: &str,
) -> Result<BTreeMap<String, PackagedFile>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![plugin_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let ft = entry.file_type()?;
            if ft.is_symlink()
                || matches!(
                    name.as_str(),
                    ".DS_Store" | "vendor" | "build" | "node_modules" | ".build"
                )
            {
                continue;
            }
            let abs = entry.path();
            let rel = abs
                .strip_prefix(plugin_dir)?
                .to_string_lossy()
                .replace('\\', "/");
            if should_skip_package_entry(&rel, plugin_id, target_platform, target_arch) {
                continue;
            }
            if ft.is_dir() {
                stack.push(abs);
            } else if ft.is_file() {
                let meta = fs::metadata(&abs)?;
                files.insert(
                    rel,
                    PackagedFile {
                        content: fs::read(&abs)?,
                        mode: file_unix_mode(&meta),
                    },
                );
            }
        }
    }
    Ok(files)
}

fn is_packaged_executable(
    rel_path: &str,
    mode: u32,
    target_platform: &str,
    host_is_windows: bool,
) -> Result<bool> {
    let lower_ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    if target_platform == "win32" {
        return Ok(matches!(
            lower_ext.as_str(),
            ".bat" | ".cmd" | ".com" | ".exe" | ".ps1"
        ));
    }
    if host_is_windows {
        return Ok((mode & 0o111) != 0
            || rel_path == runtime_binary_path(target_platform)?
            || matches!(
                lower_ext.as_str(),
                ".bat" | ".cmd" | ".com" | ".exe" | ".ps1" | ".sh"
            ));
    }
    Ok((mode & 0o111) != 0)
}

pub fn create_computer_use_runtime_integrity_descriptor(
    files: &BTreeMap<String, PackagedFile>,
    manifest: &Value,
    target_platform: &str,
    target_arch: &str,
    purpose: Option<&str>,
    host_is_windows: bool,
    env: &BTreeMap<String, String>,
) -> Result<Value> {
    let plugin_id = manifest.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if !is_computer_use_plugin(plugin_id)
        || !is_manifest_target_supported(manifest, target_platform, target_arch)
    {
        bail!(
            "Cannot create Computer Use integrity descriptor for {plugin_id} on {target_platform}/{target_arch}"
        );
    }
    let runtime_root = format!("runtime/{target_platform}/{target_arch}");
    let prefix = format!("{runtime_root}/");
    let skip_name = format!("{runtime_root}/{INTEGRITY_DESCRIPTOR_NAME}");

    let mut target_files: BTreeMap<String, &PackagedFile> = BTreeMap::new();
    for (p, f) in files {
        if p.starts_with(&prefix) && p != &skip_name {
            target_files.insert(p[prefix.len()..].to_string(), f);
        }
    }
    if target_files.is_empty() {
        bail!("Computer Use runtime integrity cannot describe an empty target: {runtime_root}");
    }

    let binary_path = runtime_binary_path(target_platform)?;
    let catalog_path = "tool-catalog.json";

    let mut file_hashes = Map::new();
    for (p, f) in &target_files {
        file_hashes.insert(p.clone(), Value::String(sha256_bytes(&f.content)));
    }
    for req in [binary_path, catalog_path] {
        if !file_hashes.contains_key(req) {
            bail!("Computer Use runtime integrity is missing required artifact: {req}");
        }
    }

    let mut exec_paths = Vec::new();
    for (p, f) in &target_files {
        if is_packaged_executable(p, f.mode, target_platform, host_is_windows)? {
            exec_paths.push(p.clone());
        }
    }
    if exec_paths.len() != 1 || exec_paths[0] != binary_path {
        bail!(
            "Computer Use runtime integrity requires exactly one executable ({binary_path}), received {}",
            if exec_paths.is_empty() {
                "none".to_string()
            } else {
                exec_paths.join(", ")
            }
        );
    }

    let mut desc = Map::new();
    desc.insert("schemaVersion".into(), json!(1));
    desc.insert("pluginId".into(), json!(plugin_id));
    desc.insert("runtimeId".into(), manifest["runtime"]["id"].clone());
    desc.insert(
        "runtimeVersion".into(),
        manifest["runtime"]["adapterContract"]["driverVersion"].clone(),
    );
    desc.insert(
        "target".into(),
        json!(format!("{target_platform}/{target_arch}")),
    );
    desc.insert("runtimeRoot".into(), json!(runtime_root));
    desc.insert("binaryPath".into(), json!(binary_path));
    desc.insert("catalogPath".into(), json!(catalog_path));
    desc.insert("files".into(), Value::Object(file_hashes));
    desc.insert("executablePaths".into(), json!(exec_paths));

    if target_platform == "darwin" {
        let distribution = purpose == Some("distribution");
        let team_id: Value = if distribution {
            let tid = env
                .get("DEEPCHAT_APPLE_NOTARY_TEAM_ID")
                .cloned()
                .unwrap_or_default();
            let team_re = Regex::new(r"^[A-Z0-9]{10}$").unwrap();
            if !team_re.is_match(&tid) {
                bail!(
                    "Freefall macOS distribution integrity descriptor requires a valid Apple Team ID"
                );
            }
            Value::String(tid)
        } else {
            Value::Null
        };
        desc.insert(
            "macos".into(),
            json!({
                "bundlePath": FREEFALL_DARWIN_HELPER_APP_NAME,
                "bundleIdentifier": FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER,
                "signatureType": if distribution { "developer-id" } else { "ad-hoc" },
                "teamId": team_id,
                "hardenedRuntime": true,
                "entitlements": freefall_allowed_entitlements()
            }),
        );
    }

    Ok(Value::Object(desc))
}

pub fn write_computer_use_runtime_integrity_descriptor(
    plugin_dir: &Path,
    target_platform: &str,
    target_arch: &str,
    purpose: Option<&str>,
    host_is_windows: bool,
    env: &BTreeMap<String, String>,
) -> Result<(Value, PathBuf)> {
    assert_unlinked_runtime_directories(plugin_dir, &[target_platform, target_arch])?;
    let source_manifest: Value =
        serde_json::from_str(&fs::read_to_string(plugin_dir.join("plugin.json"))?)?;
    let ver = source_manifest
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.0.0")
        .to_string();
    let manifest = create_package_manifest(&source_manifest, &ver, target_platform, target_arch)?;
    let plugin_id = manifest["id"].as_str().unwrap_or("");
    let files = collect_plugin_files(plugin_dir, plugin_id, target_platform, target_arch)?;
    let descriptor = create_computer_use_runtime_integrity_descriptor(
        &files,
        &manifest,
        target_platform,
        target_arch,
        purpose,
        host_is_windows,
        env,
    )?;
    let rel = assert_safe_relative_path(
        manifest["runtime"]["integrityDescriptor"]
            .as_str()
            .unwrap_or(""),
        "Computer Use runtime integrity descriptor",
    )?;
    let descriptor_path = plugin_dir.join(rel);
    let mut rendered = serde_json::to_string_pretty(&descriptor)?;
    rendered.push('\n');
    crate::util::atomic_write(&descriptor_path, rendered.as_bytes())?;
    Ok((descriptor, descriptor_path))
}

fn collect_strict_runtime_files(
    plugin_dir: &Path,
    current_dir: &Path,
    out: &mut BTreeMap<String, PackagedFile>,
) -> Result<()> {
    for entry in fs::read_dir(current_dir)? {
        let entry = entry?;
        let abs = entry.path();
        let rel = abs
            .strip_prefix(plugin_dir)?
            .to_string_lossy()
            .replace('\\', "/");
        let meta = fs::symlink_metadata(&abs)?;
        if meta.file_type().is_symlink() {
            bail!("Symlink is not allowed in Computer Use runtime: {rel}");
        }
        if meta.is_dir() {
            collect_strict_runtime_files(plugin_dir, &abs, out)?;
        } else if meta.is_file() {
            out.insert(
                rel,
                PackagedFile {
                    content: fs::read(&abs)?,
                    mode: file_unix_mode(&meta),
                },
            );
        } else {
            bail!("Unsupported file type in Computer Use runtime: {rel}");
        }
    }
    Ok(())
}

pub fn verify_computer_use_runtime_integrity(
    plugin_dir: &Path,
    target_platform: &str,
    target_arch: &str,
    purpose: Option<&str>,
    host_is_windows: bool,
    env: &BTreeMap<String, String>,
) -> Result<Value> {
    let source_manifest: Value =
        serde_json::from_str(&fs::read_to_string(plugin_dir.join("plugin.json"))?)?;
    let ver = source_manifest
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.0.0")
        .to_string();
    let mut manifest =
        create_package_manifest(&source_manifest, &ver, target_platform, target_arch)?;
    validate_manifest(plugin_dir, &manifest)?;
    if !is_manifest_target_supported(&manifest, target_platform, target_arch) {
        bail!(
            "Plugin {} does not support {target_platform}/{target_arch}",
            manifest["id"].as_str().unwrap_or("")
        );
    }
    validate_computer_use_runtime(plugin_dir, &mut manifest, target_platform, target_arch)?;

    let runtime_root = plugin_dir
        .join("runtime")
        .join(target_platform)
        .join(target_arch);
    let mut files = BTreeMap::new();
    collect_strict_runtime_files(plugin_dir, &runtime_root, &mut files)?;

    let rel = assert_safe_relative_path(
        manifest["runtime"]["integrityDescriptor"]
            .as_str()
            .unwrap_or(""),
        "Computer Use runtime integrity descriptor",
    )?;
    let desc_path = assert_plugin_file(
        plugin_dir,
        &rel,
        "Computer Use runtime integrity descriptor",
    )?;
    let actual: Value = serde_json::from_str(&fs::read_to_string(&desc_path)?)?;
    let expected = create_computer_use_runtime_integrity_descriptor(
        &files,
        &manifest,
        target_platform,
        target_arch,
        purpose,
        host_is_windows,
        env,
    )?;
    if actual != expected {
        bail!("Computer Use runtime integrity descriptor mismatch: {rel}");
    }
    Ok(expected)
}

pub struct PackagePluginOptions<'a> {
    pub version: &'a str,
    pub target_platform: &'a str,
    pub target_arch: &'a str,
    pub purpose: Option<&'a str>,
    pub validate_only: bool,
}

pub fn package_plugin_dir(
    plugin_dir: &Path,
    out_dir: &Path,
    opts: PackagePluginOptions<'_>,
    env: &BTreeMap<String, String>,
) -> Result<Option<PathBuf>> {
    let PackagePluginOptions {
        version,
        target_platform,
        target_arch,
        purpose,
        validate_only,
    } = opts;
    let source_manifest: Value =
        serde_json::from_str(&fs::read_to_string(plugin_dir.join("plugin.json"))?)?;
    let mut manifest =
        create_package_manifest(&source_manifest, version, target_platform, target_arch)?;
    validate_manifest(plugin_dir, &manifest)?;
    let plugin_id = manifest["id"].as_str().unwrap_or("").to_string();
    if !is_manifest_target_supported(&manifest, target_platform, target_arch) {
        bail!("Plugin {plugin_id} does not support {target_platform}/{target_arch}");
    }
    validate_computer_use_runtime(plugin_dir, &mut manifest, target_platform, target_arch)?;

    if validate_only {
        println!("Plugin {plugin_id}@{version} is valid");
        return Ok(None);
    }

    let mut files = collect_plugin_files(plugin_dir, &plugin_id, target_platform, target_arch)?;
    let mut manifest_bytes = serde_json::to_string_pretty(&manifest)?;
    manifest_bytes.push('\n');
    files.insert(
        "plugin.json".into(),
        PackagedFile {
            content: manifest_bytes.into_bytes(),
            mode: 0o644,
        },
    );

    if is_computer_use_plugin(&plugin_id) {
        let server = &manifest["mcpServers"][0];
        let server_id = server["id"].as_str().unwrap();
        let mut srv_text = serde_json::to_string_pretty(server)?;
        srv_text.push('\n');
        files.insert(
            format!("mcp/{server_id}.json"),
            PackagedFile {
                content: srv_text.into_bytes(),
                mode: 0o644,
            },
        );
        let policy = &manifest["toolPolicies"][0];
        let mut pol_text = serde_json::to_string_pretty(policy)?;
        pol_text.push('\n');
        let pol_mode = files
            .get("policies/tool-policy.json")
            .map(|f| f.mode)
            .unwrap_or(0o644);
        files.insert(
            "policies/tool-policy.json".into(),
            PackagedFile {
                content: pol_text.into_bytes(),
                mode: pol_mode,
            },
        );
        let desc = create_computer_use_runtime_integrity_descriptor(
            &files,
            &manifest,
            target_platform,
            target_arch,
            purpose,
            cfg!(windows),
            env,
        )?;
        let mut desc_text = serde_json::to_string_pretty(&desc)?;
        desc_text.push('\n');
        let desc_key = manifest["runtime"]["integrityDescriptor"]
            .as_str()
            .unwrap()
            .to_string();
        files.insert(
            desc_key,
            PackagedFile {
                content: desc_text.into_bytes(),
                mode: 0o644,
            },
        );
    }

    let mut checksums = Map::new();
    for (p, f) in &files {
        checksums.insert(p.clone(), Value::String(sha256_bytes(&f.content)));
    }
    let mut csum_text = serde_json::to_string_pretty(&Value::Object(checksums))?;
    csum_text.push('\n');
    files.insert(
        "checksums.json".into(),
        PackagedFile {
            content: csum_text.into_bytes(),
            mode: 0o644,
        },
    );

    fs::create_dir_all(out_dir)?;
    let out_path = out_dir.join(artifact_file_name(
        &plugin_id,
        version,
        target_platform,
        target_arch,
    ));
    let out_file = fs::File::create(&out_path)?;
    let mut zip = ZipWriter::new(out_file);
    for (rel_path, f) in &files {
        let mut opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let perms = f.mode & 0o777;
        if (perms & 0o111) != 0 {
            opts = opts.unix_permissions(perms);
        }
        zip.start_file(rel_path, opts)?;
        zip.write_all(&f.content)?;
    }
    zip.finish()?;
    println!("Packaged {plugin_id}@{version}: {}", out_path.display());
    Ok(Some(out_path))
}

// ---------- CUA & Freefall runtime builders ----------

pub fn stage_windows_cua_runtime(extract_dir: &Path, runtime_dir: &Path) -> Result<PathBuf> {
    let driver = WalkDir::new(extract_dir)
        .into_iter()
        .flatten()
        .find(|e| e.file_type().is_file() && e.file_name().to_string_lossy() == "cua-driver.exe")
        .map(|e| e.into_path())
        .ok_or_else(|| anyhow!("CUA Windows archive is missing cua-driver.exe"))?;
    fs::create_dir_all(runtime_dir)?;
    fs::copy(&driver, runtime_dir.join("cua-driver.exe"))?;
    let _ = fs::remove_file(runtime_dir.join("cua-driver-uia.exe"));
    Ok(driver)
}

fn stage_linux_cua_runtime(extract_dir: &Path, runtime_dir: &Path) -> Result<PathBuf> {
    let driver = WalkDir::new(extract_dir)
        .into_iter()
        .flatten()
        .find(|e| e.file_type().is_file() && e.file_name().to_string_lossy() == "cua-driver")
        .map(|e| e.into_path())
        .ok_or_else(|| anyhow!("CUA Linux archive is missing cua-driver"))?;
    fs::create_dir_all(runtime_dir)?;
    let target = runtime_dir.join("cua-driver");
    fs::copy(&driver, &target)?;
    set_executable(&target)?;
    Ok(driver)
}

pub fn build_cua_plugin_runtime(
    repo_root: &Path,
    platform: &str,
    arch: &str,
    dev: bool,
) -> Result<()> {
    let plugin_dir = std::env::var("DEEPCHAT_CUA_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root.join("plugins/cua"));
    let vendor_root = std::env::var("DEEPCHAT_CUA_VENDOR_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| plugin_dir.join("vendor/cua-driver"));
    let target = format!("{platform}/{arch}");
    let asset_key = match target.as_str() {
        "win32/x64" => "windows-x64",
        "win32/arm64" => "windows-arm64",
        "linux/x64" => "linux-x64",
        _ => {
            if dev {
                return Ok(());
            }
            bail!("CUA plugin runtime target {target} is unsupported");
        }
    };
    if platform != host_node_platform() || arch != host_node_arch() {
        bail!(
            "CUA MCP tool catalog must be generated on its native target; host is {}/{}, target is {target}",
            host_node_platform(),
            host_node_arch()
        );
    }

    let metadata: Value =
        serde_json::from_str(&fs::read_to_string(vendor_root.join("upstream.json"))?)?;
    let tag = metadata["tag"]
        .as_str()
        .ok_or_else(|| anyhow!("CUA upstream metadata missing tag"))?;
    let version = metadata["version"]
        .as_str()
        .ok_or_else(|| anyhow!("CUA upstream metadata missing version"))?;
    let checksums_asset = metadata["checksumsAsset"]
        .as_str()
        .ok_or_else(|| anyhow!("CUA upstream metadata missing checksumsAsset"))?;
    let checksums_sha = metadata["checksumsSha256"]
        .as_str()
        .filter(|s| is_valid_sha256(s))
        .ok_or_else(|| anyhow!("CUA upstream metadata has invalid checksumsSha256"))?;
    let asset = &metadata["assets"][asset_key];
    let asset_name = asset["name"]
        .as_str()
        .ok_or_else(|| anyhow!("CUA upstream metadata missing asset for {target}"))?;
    let asset_sha = asset["sha256"]
        .as_str()
        .filter(|s| is_valid_sha256(s))
        .ok_or_else(|| anyhow!("CUA upstream metadata has invalid sha256 for {asset_key}"))?;

    let cache_dir = std::env::var("DEEPCHAT_CUA_DOWNLOAD_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("deepchat-cua-driver-cache")
                .join(tag)
        });
    fs::create_dir_all(&cache_dir)?;

    let client = http_client(180, "DeepChat xtask CUA runtime fetcher")?;
    let dl = |name: &str| -> Result<PathBuf> {
        let path = cache_dir.join(name);
        if !path.is_file() {
            let url = format!("https://github.com/trycua/cua/releases/download/{tag}/{name}");
            let bytes = download_bytes_with_limit(&client, &url, 128 * 1024 * 1024)?;
            fs::write(&path, bytes)?;
        }
        Ok(path)
    };

    let checksums_path = dl(checksums_asset)?;
    if sha256_file(&checksums_path)? != checksums_sha {
        let _ = fs::remove_file(&checksums_path);
        bail!("Checksum mismatch for {checksums_asset}");
    }
    let asset_path = dl(asset_name)?;
    if sha256_file(&asset_path)? != asset_sha {
        let _ = fs::remove_file(&asset_path);
        bail!("Checksum mismatch for {asset_name}");
    }
    let csums_text = fs::read_to_string(&checksums_path)?;
    let has_entry = csums_text.lines().any(|l| {
        let mut parts = l.split_whitespace();
        matches!((parts.next(), parts.next()), (Some(h), Some(n)) if h.eq_ignore_ascii_case(asset_sha) && n == asset_name)
    });
    if !has_entry {
        bail!("checksums.txt does not contain matching entry for {asset_name}");
    }

    let work = tempfile::Builder::new()
        .prefix("deepchat-cua-plugin-")
        .tempdir()?;
    let extract_dir = work.path().join("extract");
    fs::create_dir_all(&extract_dir)?;
    let archive_bytes = fs::read(&asset_path)?;
    if asset_name.ends_with(".zip") {
        let mut zip = ZipArchive::new(Cursor::new(&archive_bytes))?;
        for i in 0..zip.len() {
            let mut e = zip.by_index(i)?;
            let name = e.name()?.replace('\\', "/");
            if name.ends_with('/') {
                continue;
            }
            let safe = assert_safe_relative_path(&name, "CUA release archive path")?;
            let out_p = extract_dir.join(safe);
            if let Some(parent) = out_p.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut f = fs::File::create(&out_p)?;
            std::io::copy(&mut e, &mut f)?;
        }
    } else {
        let mut tar = Archive::new(GzDecoder::new(Cursor::new(&archive_bytes)));
        for entry in tar.entries()? {
            let mut entry = entry?;
            let raw = entry.path()?.to_string_lossy().replace('\\', "/");
            let safe = assert_safe_relative_path(&raw, "CUA release archive path")?;
            let out_p = extract_dir.join(safe);
            if entry.header().entry_type().is_dir() {
                fs::create_dir_all(&out_p)?;
            } else if entry.header().entry_type().is_file() {
                if let Some(parent) = out_p.parent() {
                    fs::create_dir_all(parent)?;
                }
                entry.unpack(&out_p)?;
            }
        }
    }

    let runtime_dir = plugin_dir.join("runtime").join(platform).join(arch);
    assert_unlinked_runtime_directories(&plugin_dir, &[platform])?;
    if runtime_dir.exists() {
        fs::remove_dir_all(&runtime_dir)?;
    }
    fs::create_dir_all(&runtime_dir)?;
    if platform == "win32" {
        stage_windows_cua_runtime(&extract_dir, &runtime_dir)?;
    } else {
        stage_linux_cua_runtime(&extract_dir, &runtime_dir)?;
    }
    let exec_name = if platform == "win32" {
        "cua-driver.exe"
    } else {
        "cua-driver"
    };
    let executable = runtime_dir.join(exec_name);
    let smoke = run_capture(
        &executable.to_string_lossy(),
        &["--version"],
        repo_root,
        &BTreeMap::new(),
    )?;
    if !smoke.status.success() {
        let out = format!(
            "{}{}",
            String::from_utf8_lossy(&smoke.stderr),
            String::from_utf8_lossy(&smoke.stdout)
        );
        if !(platform == "linux" && out.contains("libc.so.6") && out.contains("GLIBC_")) {
            bail!("CUA runtime smoke check failed: {out}");
        }
    }
    generate_computer_use_tool_catalog(
        &executable,
        &runtime_dir.join("tool-catalog.json"),
        version,
        repo_root,
    )?;
    let env = current_env_map();
    write_computer_use_runtime_integrity_descriptor(
        &plugin_dir,
        platform,
        arch,
        None,
        cfg!(windows),
        &env,
    )?;
    println!("Computer Use {version} staged at {}", runtime_dir.display());
    Ok(())
}

pub fn build_freefall_plugin_runtime(
    repo_root: &Path,
    arch: &str,
    purpose: Option<&str>,
) -> Result<()> {
    if !cfg!(target_os = "macos") || !matches!(arch, "arm64" | "x64") {
        bail!("DeepChat Freefall requires a macOS build host and arm64 or x64");
    }
    if host_node_arch() != arch {
        bail!(
            "Freefall MCP tool catalog must be generated on its native target; host is darwin/{}, target is darwin/{arch}",
            host_node_arch()
        );
    }
    let plugin_dir = std::env::var("DEEPCHAT_FREEFALL_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root.join("plugins/freefall"));
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(plugin_dir.join("plugin.json"))?)?;
    let version = manifest["runtime"]["adapterContract"]["driverVersion"]
        .as_str()
        .ok_or_else(|| anyhow!("Freefall plugin.json missing driverVersion"))?;

    let platform_dir = plugin_dir.join("runtime/darwin");
    let runtime_dir = platform_dir.join(arch);
    assert_unlinked_runtime_directories(&plugin_dir, &["darwin"])?;
    fs::create_dir_all(&platform_dir)?;

    let work = tempfile::Builder::new()
        .prefix("deepchat-freefall-plugin-")
        .tempdir_in(&platform_dir)?;
    let staged_runtime = work.path().join("runtime/darwin").join(arch);
    let contents_dir = staged_runtime
        .join(FREEFALL_DARWIN_HELPER_APP_NAME)
        .join("Contents");
    let binary = contents_dir
        .join("MacOS")
        .join(FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME);
    fs::create_dir_all(binary.parent().unwrap())?;

    // Copy plugin metadata & Swift sources into staging workspace
    let mut swift_inputs = Vec::new();
    let src_macos = plugin_dir.join("build/macos");
    for entry in fs::read_dir(&src_macos)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".swift") {
            let p = entry.path();
            if fs::symlink_metadata(&p)?.file_type().is_symlink() {
                bail!("Expected a regular Swift source file: {}", p.display());
            }
            swift_inputs.push(p);
        }
    }
    swift_inputs.sort();

    let swift_arch = if arch == "x64" { "x86_64" } else { arch };
    let mut swift_args = vec![
        "--sdk".into(),
        "macosx".into(),
        "swiftc".into(),
        "-O".into(),
        "-parse-as-library".into(),
        "-target".into(),
        format!("{swift_arch}-apple-macosx14.0"),
    ];
    for s in &swift_inputs {
        swift_args.push(s.to_string_lossy().into_owned());
    }
    swift_args.push("-o".into());
    swift_args.push(binary.to_string_lossy().into_owned());
    run_status("xcrun", &swift_args, repo_root, &BTreeMap::new())?;

    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleName</key><string>{FREEFALL_BUNDLE_NAME}</string>
    <key>CFBundleDisplayName</key><string>{FREEFALL_BUNDLE_NAME}</string>
    <key>CFBundleIdentifier</key><string>{FREEFALL_DARWIN_HELPER_BUNDLE_IDENTIFIER}</string>
    <key>CFBundleExecutable</key><string>{FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME}</string>
    <key>CFBundleShortVersionString</key><string>{version}</string>
    <key>CFBundleVersion</key><string>{version}</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <key>LSUIElement</key><true/>
  </dict>
</plist>
"#
    );
    fs::write(contents_dir.join("Info.plist"), plist)?;

    // Validate arch & sanitize non-system RPATHs
    let archs_out = read_command(
        "/usr/bin/lipo",
        &["-archs", &binary.to_string_lossy()],
        repo_root,
    )?;
    if !archs_out.split_whitespace().any(|a| a == swift_arch) {
        bail!("Helper arch mismatch. Expected {swift_arch}, got {archs_out}");
    }
    let otool_l = read_command(
        "/usr/bin/otool",
        &["-l", &binary.to_string_lossy()],
        repo_root,
    )?;
    let otool_libs = read_command(
        "/usr/bin/otool",
        &["-L", &binary.to_string_lossy()],
        repo_root,
    )?;
    let bad_libs = find_disallowed_darwin_load_paths(&parse_darwin_linked_libraries(&otool_libs));
    if !bad_libs.is_empty() {
        bail!(
            "Freefall helper contains non-system linked libraries ({})",
            bad_libs.join(", ")
        );
    }
    for rpath in find_disallowed_darwin_load_paths(&parse_darwin_rpaths(&otool_l)) {
        run_status(
            "/usr/bin/install_name_tool",
            &["-delete_rpath", &rpath, &binary.to_string_lossy()],
            repo_root,
            &BTreeMap::new(),
        )?;
    }

    ensure_tool("codesign", &["--version"])?;
    let env = current_env_map();
    let (resolved_purpose, _) = sign_mac_helper(
        &staged_runtime.join(FREEFALL_DARWIN_HELPER_APP_NAME),
        &plugin_dir.join("build/entitlements.plist"),
        purpose,
        "Freefall helper",
        repo_root,
        &env,
    )?;

    run_status(
        &binary.to_string_lossy(),
        &["--version"],
        repo_root,
        &BTreeMap::new(),
    )?;
    generate_computer_use_tool_catalog(
        &binary,
        &staged_runtime.join("tool-catalog.json"),
        version,
        repo_root,
    )?;

    // Copy non-runtime plugin entries so integrity descriptor & verification run against staging
    for entry in fs::read_dir(&plugin_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(name.as_str(), "runtime" | "build") {
            continue;
        }
        let src = entry.path();
        let dst = work.path().join(&name);
        if src.is_dir() {
            copy_dir_recursive(&src, &dst, &[])?;
        } else {
            fs::copy(&src, &dst)?;
        }
    }
    write_computer_use_runtime_integrity_descriptor(
        work.path(),
        "darwin",
        arch,
        Some(&resolved_purpose),
        false,
        &env,
    )?;
    verify_computer_use_runtime_integrity(
        work.path(),
        "darwin",
        arch,
        Some(&resolved_purpose),
        false,
        &env,
    )?;
    let (entitlements, inspections) =
        inspect_freefall_helper_bundle(&staged_runtime.join(FREEFALL_DARWIN_HELPER_APP_NAME))?;
    assert_freefall_entitlements(&entitlements)?;
    assert_freefall_macho_load_paths(&inspections)?;

    if runtime_dir.exists() {
        fs::remove_dir_all(&runtime_dir)?;
    }
    fs::rename(&staged_runtime, &runtime_dir)?;
    println!("Freefall {version} staged at {}", runtime_dir.display());
    Ok(())
}

// ---------- High-level `xtask plugin` CLI dispatch ----------

pub struct PluginCommandArgs {
    pub action: String,
    pub name: Option<String>,
    pub platform: String,
    pub arch: String,
    pub purpose: Option<String>,
    pub plugin_root: Option<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub dev: bool,
}

fn discover_official_plugins(repo_root: &Path) -> Result<Vec<(String, Value)>> {
    let plugins_root = repo_root.join("plugins");
    if !plugins_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&plugins_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let manifest_path = entry.path().join("plugin.json");
        if !manifest_path.is_file() {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&manifest_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
            && val
                .get("source")
                .and_then(|s| s.get("type"))
                .and_then(|v| v.as_str())
                == Some(OFFICIAL_PLUGIN_SOURCE)
        {
            out.push((name, val));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn stage_freefall_helper(repo_root: &Path, plugin_dir: &Path, arch: &str) -> Result<()> {
    let src = plugin_dir
        .join("runtime/darwin")
        .join(arch)
        .join(FREEFALL_DARWIN_HELPER_APP_NAME);
    let exec = src
        .join("Contents/MacOS")
        .join(FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME);
    if !exec.is_file() {
        bail!("Missing Freefall helper executable: {}", exec.display());
    }
    let out_root = repo_root.join("build/managed-helpers");
    let target = out_root.join(FREEFALL_DARWIN_HELPER_APP_NAME);
    if target.exists() {
        fs::remove_dir_all(&target)?;
    }
    fs::create_dir_all(&out_root)?;
    if cfg!(target_os = "macos") && command_exists("ditto") {
        run_status("ditto", &[&src, &target], repo_root, &BTreeMap::new())?;
    } else {
        copy_dir_recursive(&src, &target, &[])?;
    }
    println!("Staged Freefall helper: {}", target.display());
    Ok(())
}

pub fn run(repo_root: &Path, args: PluginCommandArgs) -> Result<()> {
    let platform = args.platform.to_ascii_lowercase();
    let arch = args.arch.to_ascii_lowercase();
    let env = current_env_map();
    let app_version = read_app_version(repo_root)?;

    match args.action.as_str() {
        "verify-freefall" => {
            let app_path = args.plugin_root.ok_or_else(|| {
                anyhow!("Missing required --plugin-root <DeepChat.app> for verify-freefall")
            })?;
            let team_id = env
                .get("DEEPCHAT_APPLE_NOTARY_TEAM_ID")
                .map(String::as_str)
                .unwrap_or("");
            let count = verify_freefall_mac_helper_distribution(&app_path, team_id)?;
            println!(
                "Verified Freefall macOS helper distribution ({count} Mach-O executable(s)) in {}",
                app_path.display()
            );
            Ok(())
        }
        "verify" => {
            let plugin_root = args
                .plugin_root
                .ok_or_else(|| anyhow!("Missing required --plugin-root <path> for verify"))?;
            let official = discover_official_plugins(repo_root)?;
            let selected: Vec<(String, Value)> = match &args.name {
                Some(n) => official.into_iter().filter(|(k, _)| k == n).collect(),
                None => official,
            };
            if let Some(name) = &args.name
                && selected.is_empty()
            {
                bail!("Official plugin not found: {name}");
            }
            let expected: Vec<(String, Value)> = selected
                .into_iter()
                .filter(|(_, m)| is_manifest_target_supported(m, &platform, &arch))
                .collect();
            if expected.is_empty() {
                bail!("No official plugins are expected for {platform}/{arch}");
            }
            for (_, manifest) in expected {
                let id = manifest["id"].as_str().unwrap_or("");
                let file_name = artifact_file_name(id, &app_version, &platform, &arch);
                let art_path = plugin_root.join(&file_name);
                if !art_path.is_file() {
                    bail!("Missing bundled official plugin: {}", art_path.display());
                }
                println!("Verified {}", art_path.display());
            }
            Ok(())
        }
        "validate" | "package" | "bundle" => {
            let name = args
                .name
                .as_deref()
                .ok_or_else(|| anyhow!("Missing required --name <plugin> argument"))?;
            let plugin_dir = repo_root.join("plugins").join(name);
            let manifest_path = plugin_dir.join("plugin.json");
            if !manifest_path.is_file() {
                bail!("Plugin not found: {}", manifest_path.display());
            }
            let manifest: Value = serde_json::from_str(&fs::read_to_string(&manifest_path)?)?;
            if !is_manifest_target_supported(&manifest, &platform, &arch) {
                bail!(
                    "Plugin {} does not support {platform}/{arch}",
                    manifest["id"].as_str().unwrap_or(name)
                );
            }

            if args.action == "bundle" {
                match name {
                    "cua" => build_cua_plugin_runtime(repo_root, &platform, &arch, args.dev)?,
                    "freefall" => {
                        build_freefall_plugin_runtime(repo_root, &arch, args.purpose.as_deref())?
                    }
                    _ => {}
                }
            }

            let out_dir = args.out_dir.unwrap_or_else(|| {
                if args.action == "bundle" {
                    repo_root.join("build/bundled-plugins")
                } else {
                    repo_root.join("dist/plugins")
                }
            });
            package_plugin_dir(
                &plugin_dir,
                &out_dir,
                PackagePluginOptions {
                    version: &app_version,
                    target_platform: &platform,
                    target_arch: &arch,
                    purpose: args.purpose.as_deref(),
                    validate_only: args.action == "validate",
                },
                &env,
            )?;

            if args.action == "bundle" && name == "freefall" {
                stage_freefall_helper(repo_root, &plugin_dir, &arch)?;
            }
            Ok(())
        }
        other => bail!("Unsupported plugin action: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn create_cua_fixture() -> (TempDir, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("cua");
        let manifest = json!({
            "id": "com.deepchat.plugins.cua",
            "name": "Computer Use",
            "version": "0.0.0",
            "publisher": "DeepChat",
            "engines": {
                "deepchat": ">=0.0.0",
                "platforms": ["win32", "linux"],
                "targets": ["win32/x64", "win32/arm64", "linux/x64"]
            },
            "activationEvents": ["onEnable"],
            "capabilities": ["runtime.manage", "mcp.register"],
            "source": {
                "type": "deepchat-official",
                "url": "${github.release.download}/deepchat-plugin-cua-${app.version}-${target.platform}-${arch}.dcplugin",
                "publisher": "DeepChat"
            },
            "runtime": {
                "id": "cua-driver",
                "type": "external-helper",
                "displayName": "CUA Driver",
                "adapter": "cua-embedded-v1",
                "integrityDescriptor": "runtime/${target.platform}/${arch}/integrity.json",
                "adapterContract": {
                    "hostBundleId": "com.wefonk.deepchat",
                    "driverVersion": "0.19.2",
                    "contractVersion": "0.6.0",
                    "toolsListSchemaVersion": "1",
                    "capabilityVersion": "1",
                    "mcpProtocolVersion": "2025-06-18"
                },
                "detect": [
                    "plugin:runtime/win32/${arch}/cua-driver.exe",
                    "plugin:runtime/linux/${arch}/cua-driver"
                ]
            },
            "mcpServers": [{
                "id": "cua-driver",
                "displayName": "CUA Driver",
                "transport": "stdio",
                "command": "${runtime.cua-driver.command}",
                "args": ["mcp", "--embedded"],
                "startMode": "onDemand",
                "surfaces": ["tools"],
                "toolCatalog": "runtime/${target.platform}/${arch}/tool-catalog.json",
                "inheritEnv": "minimal"
            }],
            "toolPolicies": [{
                "serverId": "cua-driver",
                "tools": {
                    "check_permissions": "allow",
                    "debug_window_info": "deny",
                    "mouse_button_down": "deny",
                    "mouse_button_up": "deny",
                    "mouse_drag": "deny",
                    "parallel_mouse_drag": "ask"
                }
            }]
        });
        let base_tool = |name: &str, destructive: bool| {
            json!({
                "name": name,
                "description": format!("{name} fixture."),
                "input_schema": { "type": "object", "properties": {}, "required": [] },
                "read_only": !destructive,
                "destructive": destructive,
                "idempotent": true
            })
        };
        let win_catalog = json!({
            "version": "0.19.2",
            "tools": [base_tool("check_permissions", false), base_tool("debug_window_info", false)]
        });
        let linux_catalog = json!({
            "version": "0.19.2",
            "tools": [
                base_tool("check_permissions", false),
                base_tool("mouse_button_down", true),
                base_tool("mouse_button_up", true),
                base_tool("mouse_drag", true),
                base_tool("parallel_mouse_drag", true)
            ]
        });

        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("plugin.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        for arch in ["x64", "arm64"] {
            let dir = plugin_dir.join("runtime/win32").join(arch);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("cua-driver.exe"), "driver").unwrap();
            fs::write(
                dir.join("tool-catalog.json"),
                serde_json::to_string_pretty(&win_catalog).unwrap(),
            )
            .unwrap();
        }
        let ldir = plugin_dir.join("runtime/linux/x64");
        fs::create_dir_all(&ldir).unwrap();
        let lbin = ldir.join("cua-driver");
        fs::write(&lbin, "driver").unwrap();
        set_executable(&lbin).unwrap();
        fs::write(
            ldir.join("tool-catalog.json"),
            serde_json::to_string_pretty(&linux_catalog).unwrap(),
        )
        .unwrap();
        (tmp, plugin_dir)
    }

    #[test]
    fn parses_darwin_rpaths_and_enforces_allowed_load_paths() {
        let output = r#"
driver (architecture x86_64):
          cmd LC_RPATH
      cmdsize 32
         path /usr/lib/swift (offset 12)
          cmd LC_RPATH
      cmdsize 120
         path /Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx (offset 12)
driver (architecture arm64):
          cmd LC_RPATH
      cmdsize 32
         path /usr/lib/swift (offset 12)
          cmd LC_FILESET_ENTRY
      cmdsize 48
         path /Users/runner/not-an-rpath (offset 24)
"#;
        assert_eq!(
            parse_darwin_rpaths(output),
            vec![
                "/usr/lib/swift",
                "/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx"
            ]
        );

        for allowed in [
            "/System/Library/Frameworks/AppKit.framework/AppKit",
            "/usr/lib/swift/libswiftCore.dylib",
            "@rpath/libswiftCore.dylib",
            "@loader_path/../Frameworks",
            "@loader_path/../Frameworks/Example.framework/Example",
            "@executable_path/../Frameworks/Example.framework/Example",
        ] {
            assert!(is_allowed_darwin_load_path(allowed), "{allowed}");
        }
        let disallowed = find_disallowed_darwin_load_paths(&[
            "/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx".into(),
            "/Users/runner/build/libInjected.dylib".into(),
            "/usr/lib/../../Users/runner/build/libInjected.dylib".into(),
            "@loader_path/../../../../etc/evil.dylib".into(),
            "@loader_path/../Frameworks/../../etc/evil.dylib".into(),
            "@executable_path/../Resources/evil.dylib".into(),
            "@rpath/../evil.dylib".into(),
            "@rpath/./evil.dylib".into(),
        ]);
        assert_eq!(disallowed.len(), 8);
    }

    #[test]
    fn validates_freefall_metadata_entitlements_and_signing_context() {
        let valid = "\
Identifier=com.deepchat.freefall.helper
CodeDirectory v=20500 size=123 flags=0x10000(runtime) hashes=1+1 location=embedded
Authority=Developer ID Application: ThinkInAIXYZ (Y7P5QLKLYG)
TeamIdentifier=Y7P5QLKLYG
Timestamp=Jul 26, 2026 at 12:00:00";
        assert_freefall_developer_id_metadata(valid).unwrap();
        assert!(
            assert_freefall_developer_id_metadata(
                &valid.replace("Timestamp=Jul 26, 2026 at 12:00:00", "Timestamp=none")
            )
            .is_err()
        );
        assert!(assert_freefall_developer_id_metadata(&valid.replace("(runtime)", "()")).is_err());

        assert_freefall_entitlements(&json!({
            "com.apple.security.automation.apple-events": true,
            "com.apple.security.device.screen-capture": true
        }))
        .unwrap();
        assert!(assert_freefall_entitlements(&json!({})).is_err());

        let empty = BTreeMap::new();
        assert_eq!(
            resolve_mac_signing_purpose(None, &empty).unwrap(),
            "development"
        );
        let ci_env = BTreeMap::from([("CI".into(), "true".into())]);
        assert!(resolve_mac_signing_purpose(None, &ci_env).is_err());

        assert!(validate_mac_signing_context(Some("distribution"), &empty).is_err());
        let rel_env = BTreeMap::from([("build_for_release".into(), "1".into())]);
        assert_eq!(
            validate_mac_signing_context(Some("distribution"), &rel_env).unwrap(),
            "distribution"
        );
        assert!(validate_mac_signing_context(Some("verification"), &rel_env).is_err());

        let redacted = redact_sensitive_security_diagnostic(
            "security import -P supersecret /tmp/cert.p12",
            &[
                "import".into(),
                "/tmp/cert.p12".into(),
                "-P".into(),
                "supersecret".into(),
            ],
        );
        assert!(!redacted.contains("supersecret"));
        assert!(!redacted.contains("/tmp/cert.p12"));
    }

    #[test]
    fn stages_windows_cua_and_rejects_malformed_tool_catalog() {
        let tmp = TempDir::new().unwrap();
        let extract = tmp.path().join("extract/nested");
        let runtime = tmp.path().join("runtime");
        fs::create_dir_all(&extract).unwrap();
        fs::create_dir_all(&runtime).unwrap();
        fs::write(extract.join("cua-driver.exe"), "driver").unwrap();
        fs::write(extract.join("cua-driver-uia.exe"), "uia").unwrap();
        fs::write(runtime.join("cua-driver-uia.exe"), "stale-uia").unwrap();

        stage_windows_cua_runtime(&tmp.path().join("extract"), &runtime).unwrap();
        assert_eq!(
            fs::read_to_string(runtime.join("cua-driver.exe")).unwrap(),
            "driver"
        );
        assert!(!runtime.join("cua-driver-uia.exe").exists());

        let bad_catalog = json!({
            "version": "0.19.2",
            "tools": [{
                "name": "click",
                "description": "Click.",
                "input_schema": { "type": "object", "properties": {} },
                "read_only": false,
                "destructive": "yes",
                "idempotent": false
            }]
        });
        let out_path = tmp.path().join("tool-catalog.json");
        let err = generate_computer_use_tool_catalog_from_json(
            &bad_catalog.to_string(),
            "fixture",
            &out_path,
            "0.19.2",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("destructive must be a boolean"), "{err}");
        assert!(!out_path.exists());
    }

    #[test]
    fn packages_cua_scoping_platform_tools_and_recognizes_linux_binary_on_windows_host() {
        let (tmp, plugin_dir) = create_cua_fixture();
        let out_dir = tmp.path().join("out");
        let env = BTreeMap::new();

        for (platform, expected_tools) in [
            (
                "linux",
                json!({
                    "check_permissions": "allow",
                    "mouse_button_down": "deny",
                    "mouse_button_up": "deny",
                    "mouse_drag": "deny",
                    "parallel_mouse_drag": "ask"
                }),
            ),
            (
                "win32",
                json!({
                    "check_permissions": "allow",
                    "debug_window_info": "deny"
                }),
            ),
        ] {
            let zip_path = package_plugin_dir(
                &plugin_dir,
                &out_dir,
                PackagePluginOptions {
                    version: "0.0.0",
                    target_platform: platform,
                    target_arch: "x64",
                    purpose: None,
                    validate_only: false,
                },
                &env,
            )
            .unwrap()
            .unwrap();
            let mut archive = ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
            let mut manifest_str = String::new();
            archive
                .by_name("plugin.json")
                .unwrap()
                .read_to_string(&mut manifest_str)
                .unwrap();
            let packaged: Value = serde_json::from_str(&manifest_str).unwrap();
            assert_eq!(packaged["toolPolicies"][0]["tools"], expected_tools);
        }

        // Unsupported target rejected
        assert!(
            package_plugin_dir(
                &plugin_dir,
                &out_dir,
                PackagePluginOptions {
                    version: "0.0.0",
                    target_platform: "darwin",
                    target_arch: "x64",
                    purpose: None,
                    validate_only: false,
                },
                &env,
            )
            .is_err()
        );

        // Windows host packaging Linux cua-driver with 0o644 still recognizes executable
        let (desc, _) = write_computer_use_runtime_integrity_descriptor(
            &plugin_dir,
            "linux",
            "x64",
            None,
            true,
            &env,
        )
        .unwrap();
        assert_eq!(desc["executablePaths"], json!(["cua-driver"]));

        // Rejects disallowed Mach-O load paths
        assert!(
            assert_freefall_macho_load_paths(&[MachOInspection {
                file_path: PathBuf::from("/tmp/helper"),
                rpaths: vec!["/usr/lib/swift".into()],
                linked_libraries: vec!["/System/Library/Frameworks/AppKit.framework/AppKit".into()],
            }])
            .is_ok()
        );
        assert!(
            assert_freefall_macho_load_paths(&[MachOInspection {
                file_path: PathBuf::from("/tmp/helper"),
                rpaths: vec![
                    "/Applications/Xcode.app/Contents/Developer/usr/lib/swift/macosx".into()
                ],
                linked_libraries: vec!["/usr/lib/libSystem.B.dylib".into()],
            }])
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_runtime_directories() {
        let (tmp, plugin_dir) = create_cua_fixture();
        let env = BTreeMap::new();
        write_computer_use_runtime_integrity_descriptor(
            &plugin_dir,
            "linux",
            "x64",
            None,
            false,
            &env,
        )
        .unwrap();
        let runtime_linux = plugin_dir.join("runtime/linux/x64");
        let moved = tmp.path().join("moved-runtime");
        fs::rename(&runtime_linux, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &runtime_linux).unwrap();
        let err =
            verify_computer_use_runtime_integrity(&plugin_dir, "linux", "x64", None, false, &env)
                .unwrap_err()
                .to_string();
        assert!(err.contains("real directory"), "{err}");
    }
}
