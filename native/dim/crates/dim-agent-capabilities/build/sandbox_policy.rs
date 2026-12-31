use serde::Deserialize;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const DEFAULT_POLICY_REL_PATH: &str = "resources/sandbox-policy.json";
pub(crate) const POLICY_FILE_ENV: &str = "DIM_SANDBOX_POLICY_FILE";
pub(crate) const POLICY_OVERLAY_ENV: &str = "DIM_SANDBOX_POLICY_OVERLAY";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SandboxPolicyManifest {
    pub(crate) sensitive: SensitivePolicy,
    pub(crate) environment: EnvironmentPolicy,
    pub(crate) platform_roots: PlatformRootsPolicy,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SandboxPolicyOverlay {
    #[serde(default)]
    pub(crate) sensitive: SensitivePolicyOverlay,
    #[serde(default)]
    pub(crate) environment: EnvironmentPolicy,
    #[serde(default)]
    pub(crate) platform_roots: PlatformRootsPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SensitivePolicy {
    pub(crate) shared: SensitiveScope,
    pub(crate) macos: SensitiveScope,
    pub(crate) linux: SensitiveScope,
    pub(crate) windows: SensitiveScope,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SensitivePolicyOverlay {
    #[serde(default)]
    pub(crate) shared: SensitiveScope,
    #[serde(default)]
    pub(crate) macos: SensitiveScope,
    #[serde(default)]
    pub(crate) linux: SensitiveScope,
    #[serde(default)]
    pub(crate) windows: SensitiveScope,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SensitiveScope {
    #[serde(default)]
    pub(crate) home_dirs: Vec<Vec<String>>,
    #[serde(default)]
    pub(crate) home_files: Vec<Vec<String>>,
    #[serde(default)]
    pub(crate) env_dirs: Vec<EnvPathRuleInput>,
    #[serde(default)]
    pub(crate) env_files: Vec<EnvPathRuleInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvPathRuleInput {
    pub(crate) env: String,
    #[serde(default)]
    pub(crate) path: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvironmentPolicy {
    #[serde(default)]
    pub(crate) shared: Vec<String>,
    #[serde(default)]
    pub(crate) unix: Vec<String>,
    #[serde(default)]
    pub(crate) macos: Vec<String>,
    #[serde(default)]
    pub(crate) linux: Vec<String>,
    #[serde(default)]
    pub(crate) windows: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlatformRootsPolicy {
    #[serde(default)]
    pub(crate) macos: Vec<String>,
    #[serde(default)]
    pub(crate) linux: Vec<String>,
    #[serde(default)]
    pub(crate) windows: Vec<String>,
}

fn non_empty_trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn resolve_input_path(manifest_dir: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        return path;
    }
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(manifest_dir);
    workspace_root.join(path)
}

pub(crate) fn resolve_policy_sources(
    manifest_dir: &Path,
    file_override: Option<&str>,
    overlay: Option<&str>,
) -> (PathBuf, Option<PathBuf>) {
    let base_path = match non_empty_trimmed(file_override) {
        Some(raw) => resolve_input_path(manifest_dir, raw),
        None => manifest_dir.join(DEFAULT_POLICY_REL_PATH),
    };
    let overlay_path = non_empty_trimmed(overlay).map(|raw| resolve_input_path(manifest_dir, raw));
    (base_path, overlay_path)
}

pub(crate) fn load_and_merge(
    base_path: &Path,
    overlay_path: Option<&Path>,
) -> Result<SandboxPolicyManifest, String> {
    let base_text = fs::read_to_string(base_path).map_err(|error| {
        format!(
            "failed to read sandbox policy manifest {}: {error}",
            base_path.display()
        )
    })?;
    let mut manifest = parse_manifest(&base_text)
        .map_err(|error| format!("invalid sandbox policy {}: {error}", base_path.display()))?;
    if let Some(overlay_path) = overlay_path {
        let overlay_text = fs::read_to_string(overlay_path).map_err(|error| {
            format!(
                "failed to read sandbox policy overlay {}: {error}",
                overlay_path.display()
            )
        })?;
        let overlay = parse_overlay(&overlay_text).map_err(|error| {
            format!(
                "invalid sandbox policy overlay {}: {error}",
                overlay_path.display()
            )
        })?;
        apply_overlay(&mut manifest, overlay);
    }
    Ok(manifest)
}

pub(crate) fn parse_manifest(text: &str) -> Result<SandboxPolicyManifest, String> {
    let manifest: SandboxPolicyManifest =
        serde_json::from_str(text).map_err(|error| format!("JSON parse error: {error}"))?;
    validate_sensitive_scope("sensitive.shared", &manifest.sensitive.shared)?;
    validate_sensitive_scope("sensitive.macos", &manifest.sensitive.macos)?;
    validate_sensitive_scope("sensitive.linux", &manifest.sensitive.linux)?;
    validate_sensitive_scope("sensitive.windows", &manifest.sensitive.windows)?;
    validate_environment(&manifest.environment)?;
    validate_platform_roots(&manifest.platform_roots)?;
    Ok(manifest)
}

pub(crate) fn parse_overlay(text: &str) -> Result<SandboxPolicyOverlay, String> {
    let overlay: SandboxPolicyOverlay =
        serde_json::from_str(text).map_err(|error| format!("JSON parse error: {error}"))?;
    validate_sensitive_scope("sensitive.shared", &overlay.sensitive.shared)?;
    validate_sensitive_scope("sensitive.macos", &overlay.sensitive.macos)?;
    validate_sensitive_scope("sensitive.linux", &overlay.sensitive.linux)?;
    validate_sensitive_scope("sensitive.windows", &overlay.sensitive.windows)?;
    validate_environment(&overlay.environment)?;
    validate_platform_roots(&overlay.platform_roots)?;
    Ok(overlay)
}

pub(crate) fn apply_overlay(manifest: &mut SandboxPolicyManifest, overlay: SandboxPolicyOverlay) {
    merge_sensitive_scope(&mut manifest.sensitive.shared, overlay.sensitive.shared);
    merge_sensitive_scope(&mut manifest.sensitive.macos, overlay.sensitive.macos);
    merge_sensitive_scope(&mut manifest.sensitive.linux, overlay.sensitive.linux);
    merge_sensitive_scope(&mut manifest.sensitive.windows, overlay.sensitive.windows);
    merge_unique(&mut manifest.environment.shared, overlay.environment.shared);
    merge_unique(&mut manifest.environment.unix, overlay.environment.unix);
    merge_unique(&mut manifest.environment.macos, overlay.environment.macos);
    merge_unique(&mut manifest.environment.linux, overlay.environment.linux);
    merge_unique(
        &mut manifest.environment.windows,
        overlay.environment.windows,
    );
    merge_unique(
        &mut manifest.platform_roots.macos,
        overlay.platform_roots.macos,
    );
    merge_unique(
        &mut manifest.platform_roots.linux,
        overlay.platform_roots.linux,
    );
    merge_unique(
        &mut manifest.platform_roots.windows,
        overlay.platform_roots.windows,
    );
}

fn merge_sensitive_scope(base: &mut SensitiveScope, extra: SensitiveScope) {
    merge_unique(&mut base.home_dirs, extra.home_dirs);
    merge_unique(&mut base.home_files, extra.home_files);
    merge_unique(&mut base.env_dirs, extra.env_dirs);
    merge_unique(&mut base.env_files, extra.env_files);
}

fn merge_unique<T: Eq>(target: &mut Vec<T>, extra: Vec<T>) {
    for item in extra {
        if !target.contains(&item) {
            target.push(item);
        }
    }
}

fn reject_duplicates<T: Eq + std::fmt::Debug>(section: &str, items: &[T]) -> Result<(), String> {
    for (index, item) in items.iter().enumerate() {
        if items[..index].contains(item) {
            return Err(format!("duplicate entry {item:?} in {section}"));
        }
    }
    Ok(())
}

fn validate_env_name(section: &str, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err(format!("empty environment variable name in {section}"));
    }
    if name
        .chars()
        .any(|ch| ch == '=' || ch == '\0' || ch.is_ascii_whitespace() || ch.is_ascii_control())
    {
        return Err(format!(
            "invalid environment variable name {name:?} in {section}"
        ));
    }
    Ok(())
}

fn validate_relative_segments(
    section: &str,
    segments: &[String],
    allow_empty: bool,
) -> Result<(), String> {
    if !allow_empty && segments.is_empty() {
        return Err(format!("empty relative path in {section}"));
    }
    for segment in segments {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("invalid path segment {segment:?} in {section}"));
        }
        if segment
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | '\0') || ch.is_ascii_control())
        {
            return Err(format!(
                "path segment {segment:?} in {section} must not contain separators or control chars"
            ));
        }
        let bytes = segment.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(format!(
                "path segment {segment:?} in {section} must be relative, not drive-prefixed"
            ));
        }
    }
    Ok(())
}

fn validate_sensitive_scope(section: &str, scope: &SensitiveScope) -> Result<(), String> {
    let home_dirs_section = format!("{section}.home_dirs");
    for path in &scope.home_dirs {
        validate_relative_segments(&home_dirs_section, path, false)?;
    }
    reject_duplicates(&home_dirs_section, &scope.home_dirs)?;

    let home_files_section = format!("{section}.home_files");
    for path in &scope.home_files {
        validate_relative_segments(&home_files_section, path, false)?;
    }
    reject_duplicates(&home_files_section, &scope.home_files)?;

    let env_dirs_section = format!("{section}.env_dirs");
    for rule in &scope.env_dirs {
        validate_env_name(&env_dirs_section, &rule.env)?;
        validate_relative_segments(&env_dirs_section, &rule.path, true)?;
    }
    reject_duplicates(&env_dirs_section, &scope.env_dirs)?;

    let env_files_section = format!("{section}.env_files");
    for rule in &scope.env_files {
        validate_env_name(&env_files_section, &rule.env)?;
        validate_relative_segments(&env_files_section, &rule.path, true)?;
    }
    reject_duplicates(&env_files_section, &scope.env_files)?;

    Ok(())
}

fn validate_environment(env: &EnvironmentPolicy) -> Result<(), String> {
    for (section, entries) in [
        ("environment.shared", &env.shared),
        ("environment.unix", &env.unix),
        ("environment.macos", &env.macos),
        ("environment.linux", &env.linux),
        ("environment.windows", &env.windows),
    ] {
        for name in entries {
            validate_env_name(section, name)?;
        }
        reject_duplicates(section, entries)?;
    }
    Ok(())
}

fn validate_unix_root(section: &str, root: &str) -> Result<(), String> {
    if root.is_empty() || !root.starts_with('/') || root == "/" || root.ends_with('/') {
        return Err(format!("invalid Unix platform root {root:?} in {section}"));
    }
    if root
        .chars()
        .any(|ch| ch == '\\' || ch == '\0' || ch.is_ascii_control())
        || root.contains("//")
    {
        return Err(format!(
            "invalid characters in Unix platform root {root:?} in {section}"
        ));
    }
    if root
        .split('/')
        .skip(1)
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(format!(
            "invalid path segment in Unix platform root {root:?} in {section}"
        ));
    }
    Ok(())
}

fn validate_windows_root(section: &str, root: &str) -> Result<(), String> {
    if root.is_empty()
        || root
            .chars()
            .any(|ch| ch == '/' || ch == '\0' || ch.is_ascii_control())
    {
        return Err(format!(
            "invalid Windows platform root {root:?} in {section}"
        ));
    }
    let bytes = root.as_bytes();
    let remainder = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        &root[3..]
    } else if let Some(unc) = root.strip_prefix(r"\\") {
        let mut parts = unc.splitn(3, '\\');
        let host = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if host.is_empty() || share.is_empty() {
            return Err(format!(
                "invalid Windows UNC platform root {root:?} in {section}"
            ));
        }
        parts.next().unwrap_or("")
    } else {
        return Err(format!(
            "Windows platform root {root:?} in {section} must be absolute"
        ));
    };
    if !remainder.is_empty() {
        if remainder.ends_with('\\') || remainder.contains(r"\\") {
            return Err(format!(
                "invalid separator in Windows platform root {root:?} in {section}"
            ));
        }
        if remainder
            .split('\\')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        {
            return Err(format!(
                "invalid path segment in Windows platform root {root:?} in {section}"
            ));
        }
    }
    Ok(())
}

fn validate_platform_roots(roots: &PlatformRootsPolicy) -> Result<(), String> {
    for root in &roots.macos {
        validate_unix_root("platform_roots.macos", root)?;
    }
    reject_duplicates("platform_roots.macos", &roots.macos)?;

    for root in &roots.linux {
        validate_unix_root("platform_roots.linux", root)?;
    }
    reject_duplicates("platform_roots.linux", &roots.linux)?;

    for root in &roots.windows {
        validate_windows_root("platform_roots.windows", root)?;
    }
    reject_duplicates("platform_roots.windows", &roots.windows)?;

    Ok(())
}

pub(crate) fn combine_unique<T: Eq + Clone>(slices: &[&[T]]) -> Vec<T> {
    let mut combined = Vec::new();
    for slice in slices {
        for item in *slice {
            if !combined.contains(item) {
                combined.push(item.clone());
            }
        }
    }
    combined
}

fn write_str_slice(out: &mut String, cfg: &str, vis: &str, name: &str, items: &[String]) {
    let _ = writeln!(out, "{cfg}");
    let _ = writeln!(out, "{vis}const {name}: &[&str] = &[");
    for item in items {
        let _ = writeln!(out, "    {item:?},");
    }
    let _ = writeln!(out, "];");
}

fn write_segment_slices(out: &mut String, cfg: &str, name: &str, items: &[Vec<String>]) {
    let _ = writeln!(out, "{cfg}");
    let _ = writeln!(out, "const {name}: &[&[&str]] = &[");
    for segments in items {
        out.push_str("    &[");
        for (index, segment) in segments.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{segment:?}");
        }
        out.push_str("],\n");
    }
    let _ = writeln!(out, "];");
}

fn write_env_rules(out: &mut String, cfg: &str, name: &str, rules: &[EnvPathRuleInput]) {
    let _ = writeln!(out, "{cfg}");
    let _ = writeln!(out, "const {name}: &[EnvPathRule] = &[");
    for rule in rules {
        let _ = write!(out, "    EnvPathRule {{ env: {:?}, path: &[", rule.env);
        for (index, segment) in rule.path.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{segment:?}");
        }
        out.push_str("] },\n");
    }
    let _ = writeln!(out, "];");
}

pub(crate) fn render_rust(manifest: &SandboxPolicyManifest) -> String {
    const CFG_MACOS: &str = r#"#[cfg(target_os = "macos")]"#;
    const CFG_LINUX: &str = r#"#[cfg(all(unix, not(target_os = "macos")))] "#;
    const CFG_WINDOWS: &str = r#"#[cfg(windows)]"#;
    const CFG_OTHER: &str = r#"#[cfg(all(not(unix), not(windows)))]"#;

    let mut out = String::from(
        "struct EnvPathRule {\n    env: &'static str,\n    path: &'static [&'static str],\n}\n\n",
    );

    write_str_slice(
        &mut out,
        CFG_MACOS,
        "pub(super) ",
        "PLATFORM_ROOTS",
        &manifest.platform_roots.macos,
    );
    write_str_slice(
        &mut out,
        CFG_LINUX.trim_end(),
        "pub(super) ",
        "PLATFORM_ROOTS",
        &manifest.platform_roots.linux,
    );
    write_str_slice(
        &mut out,
        CFG_WINDOWS,
        "pub(super) ",
        "PLATFORM_ROOTS",
        &manifest.platform_roots.windows,
    );
    write_str_slice(&mut out, CFG_OTHER, "pub(super) ", "PLATFORM_ROOTS", &[]);
    out.push('\n');

    let env_macos = combine_unique(&[
        &manifest.environment.shared,
        &manifest.environment.unix,
        &manifest.environment.macos,
    ]);
    let env_linux = combine_unique(&[
        &manifest.environment.shared,
        &manifest.environment.unix,
        &manifest.environment.linux,
    ]);
    let env_windows =
        combine_unique(&[&manifest.environment.shared, &manifest.environment.windows]);
    write_str_slice(
        &mut out,
        CFG_MACOS,
        "pub(super) ",
        "ENVIRONMENT",
        &env_macos,
    );
    write_str_slice(
        &mut out,
        CFG_LINUX.trim_end(),
        "pub(super) ",
        "ENVIRONMENT",
        &env_linux,
    );
    write_str_slice(
        &mut out,
        CFG_WINDOWS,
        "pub(super) ",
        "ENVIRONMENT",
        &env_windows,
    );
    write_str_slice(
        &mut out,
        CFG_OTHER,
        "pub(super) ",
        "ENVIRONMENT",
        &manifest.environment.shared,
    );
    out.push('\n');

    for (cfg, scope) in [
        (CFG_MACOS, Some(&manifest.sensitive.macos)),
        (CFG_LINUX.trim_end(), Some(&manifest.sensitive.linux)),
        (CFG_WINDOWS, Some(&manifest.sensitive.windows)),
        (CFG_OTHER, None),
    ] {
        let home_dirs = match scope {
            Some(os) => combine_unique(&[&manifest.sensitive.shared.home_dirs, &os.home_dirs]),
            None => manifest.sensitive.shared.home_dirs.clone(),
        };
        let home_files = match scope {
            Some(os) => combine_unique(&[&manifest.sensitive.shared.home_files, &os.home_files]),
            None => manifest.sensitive.shared.home_files.clone(),
        };
        let env_dirs = match scope {
            Some(os) => combine_unique(&[&manifest.sensitive.shared.env_dirs, &os.env_dirs]),
            None => manifest.sensitive.shared.env_dirs.clone(),
        };
        let env_files = match scope {
            Some(os) => combine_unique(&[&manifest.sensitive.shared.env_files, &os.env_files]),
            None => manifest.sensitive.shared.env_files.clone(),
        };
        write_segment_slices(&mut out, cfg, "SENSITIVE_HOME_DIRS", &home_dirs);
        write_segment_slices(&mut out, cfg, "SENSITIVE_HOME_FILES", &home_files);
        write_env_rules(&mut out, cfg, "SENSITIVE_ENV_DIRS", &env_dirs);
        write_env_rules(&mut out, cfg, "SENSITIVE_ENV_FILES", &env_files);
    }

    out
}
