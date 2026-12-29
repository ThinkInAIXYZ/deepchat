use crate::util::{
    hash_file_all, normalize_line_endings, read_app_version, read_command, run_capture, run_status,
};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MINIMUM_DARWIN_VERSION: &str = "23.0.0";

// ---------- Release Preflight ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseContext {
    pub schema_version: u32,
    pub tag: String,
    pub source_sha: String,
    pub version: String,
    pub prerelease: bool,
    #[serde(skip_serializing)]
    pub release_notes: String,
}

pub fn prepare_release_context(
    tag: &str,
    source_sha: &str,
    manifest_version: &str,
    changelog: &str,
) -> Result<ReleaseContext> {
    let tag_re = Regex::new(r"^v(\d+\.\d+\.\d+(?:-(?:alpha|beta)\.\d+)?)$").unwrap();
    let Some(cap) = tag_re.captures(tag) else {
        bail!("Release tag has unsupported format: {tag}");
    };
    let sha_re = Regex::new(r"^[a-f0-9]{40}$").unwrap();
    if !sha_re.is_match(source_sha) {
        bail!("release source SHA must be a 40-character lowercase hex SHA");
    }
    let version = cap[1].to_string();
    if manifest_version != version {
        bail!("Release tag {tag} does not match app version {manifest_version}");
    }

    let normalized = normalize_line_endings(changelog)
        .replace('（', "(")
        .replace('）', ")");
    let escaped = regex::escape(&version);
    let header_re = Regex::new(&format!(
        r"(?m)^##\s+v{escaped}\s*\(\d{{4}}-\d{{2}}-\d{{2}}\)\s*$"
    ))
    .unwrap();
    let matches: Vec<_> = header_re.find_iter(&normalized).collect();
    if matches.is_empty() {
        bail!("CHANGELOG.md is missing a dated v{version} section");
    }
    if matches.len() != 1 {
        bail!("CHANGELOG.md contains duplicate v{version} sections");
    }

    let m = matches[0];
    let after_header = &normalized[m.end()..];
    let next_header_re = Regex::new(r"(?m)^##\s+").unwrap();
    let section_end = next_header_re
        .find(after_header)
        .map(|n| m.end() + n.start())
        .unwrap_or(normalized.len());
    let release_notes = normalized[m.start()..section_end].trim().to_string();
    let body = release_notes[m.as_str().len()..].trim();
    if body.is_empty() {
        bail!("CHANGELOG.md section for v{version} is empty");
    }

    Ok(ReleaseContext {
        schema_version: 1,
        tag: tag.to_string(),
        source_sha: source_sha.to_string(),
        prerelease: version.contains('-'),
        version,
        release_notes: format!("{release_notes}\n"),
    })
}

pub fn run_preflight(
    repo_root: &Path,
    tag: &str,
    source_sha: &str,
    output_dir: &Path,
    project_dir: Option<&Path>,
) -> Result<()> {
    let project = project_dir.unwrap_or(repo_root);
    let nsh_version = read_app_version(project)?;

    // During transition, if package.json still exists, enforce version parity too.
    let pkg_path = project.join("package.json");
    if pkg_path.is_file() {
        let pkg: Value = serde_json::from_str(&fs::read_to_string(&pkg_path)?)?;
        if let Some(pkg_ver) = pkg.get("version").and_then(|v| v.as_str())
            && pkg_ver != nsh_version
        {
            bail!(
                "Version mismatch: package.json={pkg_ver} vs apps/desktop-nsh/nsh.json={nsh_version}"
            );
        }
    }

    let changelog =
        fs::read_to_string(project.join("CHANGELOG.md")).context("failed to read CHANGELOG.md")?;
    let ctx = prepare_release_context(tag, source_sha, &nsh_version, &changelog)?;

    fs::create_dir_all(output_dir)?;
    let mut ctx_json = serde_json::to_string_pretty(&ctx)?;
    ctx_json.push('\n');
    fs::write(output_dir.join("release-context.json"), &ctx_json)?;
    fs::write(output_dir.join("release-notes.md"), &ctx.release_notes)?;
    println!("{}", serde_json::to_string(&ctx)?);
    Ok(())
}

// ---------- Legacy Electron Updater YAML Emitter & Strict Schema Validator ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElectronUpdaterFile {
    pub url: String,
    pub sha512: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElectronUpdaterMetadata {
    pub version: String,
    pub files: Vec<ElectronUpdaterFile>,
    pub path: String,
    pub sha512: String,
    pub release_date: String,
    pub minimum_system_version: Option<String>,
}

fn yaml_scalar(value: &str) -> String {
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | '+' | '='))
        && !value.is_empty()
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "''"))
    }
}

/// Emits deterministic `electron-updater` compatible YAML (`latest*.yml` / `beta*.yml`).
pub fn format_electron_updater_yaml(meta: &ElectronUpdaterMetadata) -> String {
    let mut lines = Vec::new();
    lines.push(format!("version: {}", yaml_scalar(&meta.version)));
    lines.push("files:".to_string());
    for f in &meta.files {
        lines.push(format!("  - url: {}", yaml_scalar(&f.url)));
        lines.push(format!("    sha512: {}", yaml_scalar(&f.sha512)));
        lines.push(format!("    size: {}", f.size));
    }
    lines.push(format!("path: {}", yaml_scalar(&meta.path)));
    lines.push(format!("sha512: {}", yaml_scalar(&meta.sha512)));
    lines.push(format!(
        "releaseDate: '{}'",
        meta.release_date.replace('\'', "''")
    ));
    if let Some(min_ver) = &meta.minimum_system_version {
        lines.push(format!("minimumSystemVersion: {}", yaml_scalar(min_ver)));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn unquote_yaml(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].replace("''", "'");
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

fn assert_valid_sha512_base64(value: &str, label: &str) -> Result<()> {
    let decoded = BASE64_STANDARD
        .decode(value)
        .map_err(|e| anyhow!("{label} is not valid base64: {e}"))?;
    if decoded.len() != 64 {
        bail!(
            "{label} must decode to 64 SHA-512 bytes, got {}",
            decoded.len()
        );
    }
    Ok(())
}

/// Strictly parses and validates an emitted `electron-updater` YAML manifest without needing Node.
pub fn validate_electron_updater_yaml(
    yaml: &str,
    expected_version: &str,
    expected_file_count: usize,
) -> Result<ElectronUpdaterMetadata> {
    let mut version = None;
    let mut path = None;
    let mut sha512 = None;
    let mut release_date = None;
    let mut minimum_system_version = None;
    let mut files: Vec<ElectronUpdaterFile> = Vec::new();
    let mut in_files = false;

    let mut cur_url: Option<String> = None;
    let mut cur_sha: Option<String> = None;
    let mut cur_size: Option<u64> = None;

    let flush_file = |files: &mut Vec<ElectronUpdaterFile>,
                      cur_url: &mut Option<String>,
                      cur_sha: &mut Option<String>,
                      cur_size: &mut Option<u64>|
     -> Result<()> {
        if cur_url.is_some() || cur_sha.is_some() || cur_size.is_some() {
            let url = cur_url
                .take()
                .ok_or_else(|| anyhow!("electron-updater YAML file entry missing url"))?;
            let sha = cur_sha
                .take()
                .ok_or_else(|| anyhow!("electron-updater YAML file entry missing sha512"))?;
            let size = cur_size
                .take()
                .ok_or_else(|| anyhow!("electron-updater YAML file entry missing size"))?;
            if url.is_empty() {
                bail!("electron-updater YAML file url must not be empty");
            }
            assert_valid_sha512_base64(&sha, "files[].sha512")?;
            if size == 0 {
                bail!("electron-updater YAML file size must be positive");
            }
            files.push(ElectronUpdaterFile {
                url,
                sha512: sha,
                size,
            });
        }
        Ok(())
    };

    for raw_line in normalize_line_endings(yaml).lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = raw_line.strip_prefix("  - ") {
            if !in_files {
                bail!("Unexpected list item outside files section");
            }
            flush_file(&mut files, &mut cur_url, &mut cur_sha, &mut cur_size)?;
            if let Some(v) = rest.strip_prefix("url:") {
                cur_url = Some(unquote_yaml(v));
            } else {
                bail!("Unexpected list entry key: {rest}");
            }
            continue;
        }
        if let Some(rest) = raw_line.strip_prefix("    ")
            && in_files
        {
            if let Some(v) = rest.strip_prefix("url:") {
                cur_url = Some(unquote_yaml(v));
            } else if let Some(v) = rest.strip_prefix("sha512:") {
                cur_sha = Some(unquote_yaml(v));
            } else if let Some(v) = rest.strip_prefix("size:") {
                cur_size = Some(
                    v.trim()
                        .parse::<u64>()
                        .context("invalid size integer in updater YAML")?,
                );
            } else {
                bail!("Unexpected indented key in files: {rest}");
            }
            continue;
        }

        if in_files {
            flush_file(&mut files, &mut cur_url, &mut cur_sha, &mut cur_size)?;
            in_files = false;
        }
        if raw_line == "files:" {
            in_files = true;
            continue;
        }
        let Some((k, v)) = raw_line.split_once(':') else {
            bail!("Malformed YAML line: {raw_line}");
        };
        let val = unquote_yaml(v);
        match k.trim() {
            "version" => version = Some(val),
            "path" => path = Some(val),
            "sha512" => sha512 = Some(val),
            "releaseDate" => {
                if !v.trim().starts_with('\'') || !v.trim().ends_with('\'') {
                    bail!("releaseDate must be single-quoted for electron-updater compatibility");
                }
                chrono::DateTime::parse_from_rfc3339(&val)
                    .context("releaseDate must be valid RFC3339 ISO timestamp")?;
                release_date = Some(val);
            }
            "minimumSystemVersion" => minimum_system_version = Some(val),
            other => bail!("Unexpected top-level updater YAML key: {other}"),
        }
    }
    if in_files {
        flush_file(&mut files, &mut cur_url, &mut cur_sha, &mut cur_size)?;
    }

    let version = version.ok_or_else(|| anyhow!("updater YAML missing version"))?;
    let path = path.ok_or_else(|| anyhow!("updater YAML missing path"))?;
    let sha512 = sha512.ok_or_else(|| anyhow!("updater YAML missing sha512"))?;
    let release_date = release_date.ok_or_else(|| anyhow!("updater YAML missing releaseDate"))?;

    if version != expected_version {
        bail!("parsed version mismatch ({version} != {expected_version})");
    }
    if files.len() != expected_file_count || files.is_empty() {
        bail!(
            "parsed files count mismatch (expected {expected_file_count}, got {})",
            files.len()
        );
    }
    assert_valid_sha512_base64(&sha512, "top-level sha512")?;
    if path != files[0].url || sha512 != files[0].sha512 {
        bail!("top-level path/sha512 must match files[0]");
    }

    Ok(ElectronUpdaterMetadata {
        version,
        files,
        path,
        sha512,
        release_date,
        minimum_system_version,
    })
}

// ---------- Dual-Manifest Release Assembler ----------

pub struct AssembleOptions {
    pub artifacts_dir: PathBuf,
    pub output_dir: PathBuf,
    pub version: String,
    pub tag: Option<String>,
    pub notes_path: Option<PathBuf>,
    pub nsh_key_path: Option<PathBuf>,
    pub base_url: Option<String>,
    pub allow_partial: bool,
    pub skip_nsh_manifest: bool,
}

#[derive(Debug, Clone)]
struct ArtifactEntry {
    arch: String,
    name: String,
    bytes: u64,
    sha512: String,
}

fn discover_package_metas(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, Value)>) -> Result<()> {
    if depth > 3 || !dir.is_dir() {
        return Ok(());
    }
    let meta_path = dir.join("nsh-package-meta.json");
    if meta_path.is_file() {
        let meta: Value = serde_json::from_str(&fs::read_to_string(&meta_path)?)?;
        out.push((dir.to_path_buf(), meta));
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            discover_package_metas(&entry.path(), depth + 1, out)?;
        }
    }
    Ok(())
}

fn build_merged_electron_metadata(
    entries: &[ArtifactEntry],
    version: &str,
    minimum_system_version: Option<&str>,
) -> ElectronUpdaterMetadata {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| {
        if a.arch == b.arch {
            std::cmp::Ordering::Equal
        } else if a.arch == "x64" {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        }
    });
    let files: Vec<ElectronUpdaterFile> = sorted
        .iter()
        .map(|item| ElectronUpdaterFile {
            url: item.name.clone(),
            sha512: item.sha512.clone(),
            size: item.bytes,
        })
        .collect();
    ElectronUpdaterMetadata {
        version: version.to_string(),
        path: files[0].url.clone(),
        sha512: files[0].sha512.clone(),
        files,
        release_date: Utc::now().to_rfc3339(),
        minimum_system_version: minimum_system_version.map(str::to_string),
    }
}

pub fn assemble_nsh_release(repo_root: &Path, opts: AssembleOptions) -> Result<Value> {
    let tag = opts
        .tag
        .clone()
        .unwrap_or_else(|| format!("v{}", opts.version));
    let is_prerelease = opts.version.contains('-');
    let base_url = opts.base_url.clone().unwrap_or_else(|| {
        format!("https://github.com/ThinkInAIXYZ/deepchat/releases/download/{tag}")
    });

    fs::create_dir_all(&opts.output_dir)?;
    let mut packages = Vec::new();
    discover_package_metas(&opts.artifacts_dir, 0, &mut packages)?;
    if packages.is_empty() {
        bail!(
            "No nsh-package-meta.json found under {}",
            opts.artifacts_dir.display()
        );
    }

    let mut mac_zips = Vec::new();
    let mut win_exes = Vec::new();
    let mut linux_x64: Option<ArtifactEntry> = None;
    let mut linux_arm64: Option<ArtifactEntry> = None;
    let mut nsh_archives: Vec<PathBuf> = Vec::new();
    let mut public_files: BTreeSet<String> = BTreeSet::new();

    for (dir, meta) in packages {
        let pkg_ver = meta["version"].as_str().unwrap_or("");
        let target = meta["target"].as_str().unwrap_or("");
        let arch = meta["arch"].as_str().unwrap_or("");
        if pkg_ver != opts.version {
            bail!(
                "Package {target}-{arch} version ({pkg_ver}) does not match release version ({})",
                opts.version
            );
        }
        let arts = meta["artifacts"]
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or(&[]);
        for art in arts {
            let name = art["name"].as_str().unwrap_or("");
            let role = art["role"].as_str().unwrap_or("");
            let declared_bytes = art["bytes"].as_u64().unwrap_or(0);
            let declared_sha256 = art["sha256"].as_str().unwrap_or("");
            let src_path = dir.join(name);
            if !src_path.is_file() {
                bail!("Missing declared artifact file: {}", src_path.display());
            }
            let verified = hash_file_all(&src_path)?;
            if verified.bytes != declared_bytes || verified.sha256 != declared_sha256 {
                bail!("Digest mismatch for artifact {name}");
            }
            let dst_path = opts.output_dir.join(name);
            fs::copy(&src_path, &dst_path)?;
            public_files.insert(name.to_string());

            let entry = ArtifactEntry {
                arch: arch.to_string(),
                name: name.to_string(),
                bytes: verified.bytes,
                sha512: verified.sha512_base64,
            };
            match (role, target) {
                ("electron-updater-zip", "macos") => mac_zips.push(entry),
                ("electron-updater-exe", "windows") => win_exes.push(entry),
                ("electron-updater-appimage", "linux") => {
                    if arch == "x64" {
                        linux_x64 = Some(entry);
                    } else if arch == "arm64" {
                        linux_arm64 = Some(entry);
                    }
                }
                ("nsh-update-archive", _) => nsh_archives.push(dst_path),
                _ => {}
            }
        }
    }

    if !opts.allow_partial {
        let mut mac_a: Vec<&str> = mac_zips.iter().map(|e| e.arch.as_str()).collect();
        mac_a.sort();
        if mac_a != ["arm64", "x64"] {
            bail!(
                "Expected macOS arm64 & x64 updater ZIPs, got: {}",
                mac_a.join(",")
            );
        }
        let mut win_a: Vec<&str> = win_exes.iter().map(|e| e.arch.as_str()).collect();
        win_a.sort();
        if win_a != ["arm64", "x64"] {
            bail!(
                "Expected Windows arm64 & x64 NSIS EXEs, got: {}",
                win_a.join(",")
            );
        }
        if linux_x64.is_none() || linux_arm64.is_none() {
            bail!("Expected Linux x64 and arm64 AppImages");
        }
    }

    let prefixes: &[&str] = if is_prerelease {
        &["latest", "beta"]
    } else {
        &["latest"]
    };
    let mut emitted_manifests = Vec::new();

    let mut emit_yaml = |file_name: String, meta: &ElectronUpdaterMetadata| -> Result<()> {
        let yaml = format_electron_updater_yaml(meta);
        validate_electron_updater_yaml(&yaml, &meta.version, meta.files.len())?;
        fs::write(opts.output_dir.join(&file_name), yaml)?;
        public_files.insert(file_name.clone());
        emitted_manifests.push(file_name);
        Ok(())
    };

    if !mac_zips.is_empty() {
        let mac_meta =
            build_merged_electron_metadata(&mac_zips, &opts.version, Some(MINIMUM_DARWIN_VERSION));
        for prefix in prefixes {
            emit_yaml(format!("{prefix}-mac.yml"), &mac_meta)?;
        }
    }
    if !win_exes.is_empty() {
        let win_meta = build_merged_electron_metadata(&win_exes, &opts.version, None);
        for prefix in prefixes {
            emit_yaml(format!("{prefix}.yml"), &win_meta)?;
        }
    }
    if let Some(lx64) = &linux_x64 {
        let meta = build_merged_electron_metadata(std::slice::from_ref(lx64), &opts.version, None);
        for prefix in prefixes {
            emit_yaml(format!("{prefix}-linux.yml"), &meta)?;
        }
    }
    if let Some(larm) = &linux_arm64 {
        let meta = build_merged_electron_metadata(std::slice::from_ref(larm), &opts.version, None);
        for prefix in prefixes {
            emit_yaml(format!("{prefix}-linux-arm64.yml"), &meta)?;
        }
    }

    if !opts.skip_nsh_manifest && !nsh_archives.is_empty() {
        let nsh_app_dir = repo_root.join("apps/desktop-nsh");
        let nsh_cfg: Value =
            serde_json::from_str(&fs::read_to_string(nsh_app_dir.join("nsh.json"))?)?;
        let requires_sig = nsh_cfg
            .get("updater")
            .and_then(|u| u.get("publicKey"))
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        if requires_sig && !opts.nsh_key_path.as_ref().is_some_and(|p| p.is_file()) {
            bail!(
                "apps/desktop-nsh/nsh.json defines updater.publicKey; --nsh-key pointing to the matching signing secret is required to emit latest.json.sig"
            );
        }
        let mut um_args = vec![
            "update-manifest".into(),
            "--entry".into(),
            nsh_app_dir.to_string_lossy().into_owned(),
            "--base-url".into(),
            base_url.clone(),
            "-o".into(),
            opts.output_dir.to_string_lossy().into_owned(),
        ];
        if let Some(k) = &opts.nsh_key_path
            && k.is_file()
        {
            um_args.push("--key".into());
            um_args.push(k.to_string_lossy().into_owned());
        }
        if let Some(n) = &opts.notes_path
            && n.is_file()
        {
            um_args.push("--notes".into());
            um_args.push(n.to_string_lossy().into_owned());
        }
        for archive in &nsh_archives {
            um_args.push(archive.to_string_lossy().into_owned());
        }
        run_status("nsh", &um_args, repo_root, &BTreeMap::new())?;

        if opts.output_dir.join("latest.json").is_file() {
            public_files.insert("latest.json".into());
            emitted_manifests.push("latest.json".into());
        }
        if opts.output_dir.join("latest.json.sig").is_file() {
            public_files.insert("latest.json.sig".into());
            emitted_manifests.push("latest.json.sig".into());
        } else if requires_sig {
            bail!("Expected latest.json.sig to be generated by nsh update-manifest --key");
        }
        let notes_re = Regex::new(r"^notes\.[A-Za-z0-9-]+\.md$").unwrap();
        for entry in fs::read_dir(&opts.output_dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if notes_re.is_match(&name) {
                public_files.insert(name.clone());
                emitted_manifests.push(name);
            }
        }
    }

    let mut checksum_lines = Vec::new();
    for name in &public_files {
        let digest = hash_file_all(&opts.output_dir.join(name))?.sha256;
        checksum_lines.push(format!("{digest}  {name}"));
    }
    let mut csum_text = checksum_lines.join("\n");
    csum_text.push('\n');
    fs::write(opts.output_dir.join("SHA256SUMS.txt"), csum_text)?;

    let summary = json!({
        "version": opts.version,
        "tag": tag,
        "baseUrl": base_url,
        "emittedManifests": emitted_manifests,
        "assetCount": public_files.len() + 1
    });
    println!(
        "[release-assemble] Success: {}",
        serde_json::to_string_pretty(&summary)?
    );
    Ok(summary)
}

// ---------- Cross-Platform Pure-Rust Release Fast-Forward (Linux, macOS, Windows) ----------

struct BranchRestoreGuard<'a> {
    repo_root: &'a Path,
    original_branch: Option<String>,
}

impl Drop for BranchRestoreGuard<'_> {
    fn drop(&mut self) {
        if let Some(branch) = &self.original_branch
            && branch != "main"
        {
            let _ = run_capture("git", &["switch", branch], self.repo_root, &BTreeMap::new());
        }
    }
}

fn git_ok(repo_root: &Path, args: &[&str]) -> bool {
    run_capture("git", args, repo_root, &BTreeMap::new())
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn release_fast_forward(
    repo_root: &Path,
    target_ref: &str,
    tag_name: Option<&str>,
    remote: &str,
) -> Result<()> {
    let env = BTreeMap::new();
    let status_out = read_command("git", &["status", "--porcelain"], repo_root)?;
    if !status_out.is_empty() {
        bail!("Working tree must be clean before fast-forwarding main.");
    }

    println!("Fetching {remote}/dev and {remote}/main...");
    run_status(
        "git",
        &["fetch", remote, "dev", "main", "--prune"],
        repo_root,
        &env,
    )?;

    if !target_ref.starts_with("refs/") {
        if let Some(branch) = target_ref.strip_prefix(&format!("{remote}/")) {
            let spec = format!("{branch}:{target_ref}");
            let _ = run_capture("git", &["fetch", remote, &spec, "--prune"], repo_root, &env);
        } else {
            let spec = format!("{target_ref}:refs/remotes/{remote}/{target_ref}");
            let _ = run_capture("git", &["fetch", remote, &spec, "--prune"], repo_root, &env);
        }
    }

    let resolved_ref = if git_ok(
        repo_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{target_ref}^{{commit}}"),
        ],
    ) {
        target_ref.to_string()
    } else if git_ok(
        repo_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/remotes/{remote}/{target_ref}^{{commit}}"),
        ],
    ) {
        format!("{remote}/{target_ref}")
    } else {
        bail!("Unable to resolve target ref: {target_ref}");
    };

    let target_sha = read_command(
        "git",
        &["rev-parse", &format!("{resolved_ref}^{{commit}}")],
        repo_root,
    )?;
    let remote_main_ref = format!("refs/remotes/{remote}/main");
    let remote_dev_ref = format!("refs/remotes/{remote}/dev");
    let remote_main_sha = read_command(
        "git",
        &["rev-parse", &format!("{remote_main_ref}^{{commit}}")],
        repo_root,
    )?;

    if !git_ok(
        repo_root,
        &["merge-base", "--is-ancestor", &target_sha, &remote_dev_ref],
    ) {
        bail!("Target commit {target_sha} is not contained in {remote}/dev.");
    }
    if !git_ok(
        repo_root,
        &["merge-base", "--is-ancestor", &remote_main_sha, &target_sha],
    ) {
        bail!("{remote}/main is not an ancestor of target commit {target_sha}.");
    }

    if !resolved_ref.starts_with("release/")
        && !resolved_ref.starts_with(&format!("{remote}/release/"))
    {
        eprintln!(
            "Warning: target ref is not a release/* branch. Continuing because the commit passed ancestry checks."
        );
    }

    if let Some(tag) = tag_name {
        if !tag.starts_with('v') {
            bail!("Tag must start with 'v'.");
        }
        if git_ok(
            repo_root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/tags/{tag}"),
            ],
        ) {
            bail!("Local tag {tag} already exists.");
        }
        if git_ok(
            repo_root,
            &[
                "ls-remote",
                "--exit-code",
                "--tags",
                remote,
                &format!("refs/tags/{tag}"),
            ],
        ) {
            bail!("Remote tag {tag} already exists on {remote}.");
        }
    }

    let original_branch = read_command(
        "git",
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        repo_root,
    )
    .ok();
    let _guard = BranchRestoreGuard {
        repo_root,
        original_branch,
    };

    if git_ok(
        repo_root,
        &["show-ref", "--verify", "--quiet", "refs/heads/main"],
    ) {
        run_status("git", &["switch", "main"], repo_root, &env)?;
    } else {
        run_status(
            "git",
            &["switch", "--track", "-c", "main", &format!("{remote}/main")],
            repo_root,
            &env,
        )?;
    }

    if !git_ok(
        repo_root,
        &["merge-base", "--is-ancestor", "main", &remote_main_ref],
    ) {
        bail!(
            "Local main contains commits not present on {remote}/main. Sync or clean local main first."
        );
    }

    run_status(
        "git",
        &["merge", "--ff-only", &remote_main_ref],
        repo_root,
        &env,
    )?;
    run_status("git", &["merge", "--ff-only", &target_sha], repo_root, &env)?;
    run_status("git", &["push", remote, "main"], repo_root, &env)?;
    println!("Fast-forwarded {remote}/main to {target_sha}.");

    if let Some(tag) = tag_name {
        println!("Tag {tag} was validated but not created automatically.");
        println!("Create it on the released commit with:");
        println!("  git tag {tag} {target_sha}");
        println!("  git push {remote} {tag}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn prepares_release_context_and_validates_changelog() {
        let sha = "a".repeat(40);
        let changelog = "## v1.3.0-beta.0 (2026-12-29)\n- English note\n- 中文说明\n\n## v1.2.0 (2026-10-01)\n- Old\n";
        let ctx =
            prepare_release_context("v1.3.0-beta.0", &sha, "1.3.0-beta.0", changelog).unwrap();
        assert_eq!(ctx.version, "1.3.0-beta.0");
        assert!(ctx.prerelease);
        assert!(ctx.release_notes.contains("English note"));
        assert!(!ctx.release_notes.contains("v1.2.0"));

        assert!(prepare_release_context("1.3.0", &sha, "1.3.0", changelog).is_err());
        assert!(
            prepare_release_context("v1.3.0-beta.0", "short", "1.3.0-beta.0", changelog).is_err()
        );
        assert!(prepare_release_context("v1.3.0-beta.0", &sha, "1.2.9", changelog).is_err());
    }

    #[test]
    fn emits_and_validates_legacy_electron_updater_yaml() {
        let fake_sha512 = BASE64_STANDARD.encode([0x42u8; 64]);
        let meta = ElectronUpdaterMetadata {
            version: "1.3.0-beta.0".into(),
            files: vec![
                ElectronUpdaterFile {
                    url: "DeepChat-1.3.0-beta.0-mac-x64.zip".into(),
                    sha512: fake_sha512.clone(),
                    size: 123456,
                },
                ElectronUpdaterFile {
                    url: "DeepChat-1.3.0-beta.0-mac-arm64.zip".into(),
                    sha512: fake_sha512.clone(),
                    size: 123457,
                },
            ],
            path: "DeepChat-1.3.0-beta.0-mac-x64.zip".into(),
            sha512: fake_sha512.clone(),
            release_date: "2026-12-29T12:00:00.000Z".into(),
            minimum_system_version: Some("23.0.0".into()),
        };

        let yaml = format_electron_updater_yaml(&meta);
        assert!(yaml.contains("releaseDate: '2026-12-29T12:00:00.000Z'"));
        let parsed = validate_electron_updater_yaml(&yaml, "1.3.0-beta.0", 2).unwrap();
        assert_eq!(parsed, meta);

        // Tampered unquoted releaseDate fails validation
        let unquoted = yaml.replace("'2026-12-29T12:00:00.000Z'", "2026-12-29T12:00:00.000Z");
        assert!(validate_electron_updater_yaml(&unquoted, "1.3.0-beta.0", 2).is_err());

        // Short sha512 fails validation
        let bad_sha = yaml.replace(&fake_sha512, "AAAA");
        assert!(validate_electron_updater_yaml(&bad_sha, "1.3.0-beta.0", 2).is_err());
    }

    #[test]
    fn assembles_partial_release_with_dual_beta_and_latest_yaml_and_sha256sums() {
        let tmp = TempDir::new().unwrap();
        let art_dir = tmp.path().join("artifacts/macos-arm64");
        let out_dir = tmp.path().join("out");
        fs::create_dir_all(&art_dir).unwrap();
        let zip_name = "DeepChat-1.3.0-beta.0-mac-arm64.zip";
        let zip_path = art_dir.join(zip_name);
        fs::write(&zip_path, b"fake-zip-payload").unwrap();
        let h = hash_file_all(&zip_path).unwrap();
        fs::write(
            art_dir.join("nsh-package-meta.json"),
            serde_json::to_string_pretty(&json!({
                "schemaVersion": 1,
                "target": "macos",
                "arch": "arm64",
                "nshArch": "aarch64",
                "version": "1.3.0-beta.0",
                "bundleId": "com.wefonk.deepchat",
                "artifacts": [{
                    "role": "electron-updater-zip",
                    "name": zip_name,
                    "bytes": h.bytes,
                    "sha256": h.sha256,
                    "sha512": h.sha512_base64
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let summary = assemble_nsh_release(
            tmp.path(),
            AssembleOptions {
                artifacts_dir: tmp.path().join("artifacts"),
                output_dir: out_dir.clone(),
                version: "1.3.0-beta.0".into(),
                tag: Some("v1.3.0-beta.0".into()),
                notes_path: None,
                nsh_key_path: None,
                base_url: None,
                allow_partial: true,
                skip_nsh_manifest: true,
            },
        )
        .unwrap();

        assert!(out_dir.join("latest-mac.yml").is_file());
        assert!(out_dir.join("beta-mac.yml").is_file());
        assert!(out_dir.join("SHA256SUMS.txt").is_file());
        assert_eq!(
            summary["emittedManifests"],
            json!(["latest-mac.yml", "beta-mac.yml"])
        );
    }
}
