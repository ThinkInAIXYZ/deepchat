use crate::util::{
    assert_safe_relative_path, atomic_write, download_bytes_with_limit, host_node_arch,
    host_node_platform, http_client, is_valid_sha256, read_command, set_executable, sha256_bytes,
    sha256_file,
};
use anyhow::{Context, Result, anyhow, bail};
use flate2::read::GzDecoder;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use tar::Archive;
use zip::ZipArchive;

const SUPPORTED_SCHEMAS: &[u64] = &[2, 3];
const SUPPORTED_RUNTIME_TYPES: &[&str] = &["node", "uv", "cloudflared"];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeArtifact {
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub archive_sha256: Option<String>,
    pub executable_sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveArtifact {
    pub filename: String,
    pub archive_sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeVersions {
    pub schema_version: u64,
    pub node: String,
    pub uv: String,
    pub cloudflared: String,
    #[serde(default)]
    pub node_artifacts: BTreeMap<String, NodeArtifact>,
    #[serde(default)]
    pub uv_artifacts: BTreeMap<String, ArchiveArtifact>,
    #[serde(default)]
    pub cloudflared_artifacts: BTreeMap<String, ArchiveArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeInstallStep {
    pub runtime_type: String,
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub target_dir: PathBuf,
    pub download_url: Option<String>,
    pub archive_filename: Option<String>,
    pub archive_sha256: Option<String>,
    pub executable_path: Option<PathBuf>,
    pub expected_executable_sha256: Option<String>,
}

pub fn load_runtime_versions(manifest_path: &Path) -> Result<RuntimeVersions> {
    let raw = fs::read_to_string(manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    let parsed: RuntimeVersions = serde_json::from_str(&raw)
        .with_context(|| format!("invalid JSON in {}", manifest_path.display()))?;

    if !SUPPORTED_SCHEMAS.contains(&parsed.schema_version) {
        bail!(
            "Unsupported runtime version manifest schema: {}",
            parsed.schema_version
        );
    }
    for (name, val) in [
        ("node", &parsed.node),
        ("uv", &parsed.uv),
        ("cloudflared", &parsed.cloudflared),
    ] {
        if val.trim().is_empty() {
            bail!("Runtime version manifest is missing a valid {name} value");
        }
    }
    if parsed.node_artifacts.is_empty() {
        bail!("Runtime version manifest is missing Node artifact integrity metadata");
    }
    for (target, art) in &parsed.node_artifacts {
        if !target.contains('-')
            || !target
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !is_valid_sha256(&art.executable_sha256)
        {
            bail!("Runtime version manifest has invalid Node integrity metadata for {target}");
        }
    }
    Ok(parsed)
}

pub fn parse_runtime_types(raw: &str) -> Result<Vec<String>> {
    let mut set = BTreeSet::new();
    let mut ordered = Vec::new();
    for item in raw.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !SUPPORTED_RUNTIME_TYPES.contains(&item) {
            bail!("Unsupported runtime type selection: {raw}");
        }
        if set.insert(item.to_string()) {
            ordered.push(item.to_string());
        }
    }
    if ordered.is_empty() {
        bail!("Unsupported runtime type selection: {raw}");
    }
    Ok(ordered)
}

pub fn build_runtime_install_plan(
    platform: &str,
    arch: &str,
    root_dir: &Path,
    versions: &RuntimeVersions,
    types: Option<&[String]>,
) -> Result<Vec<RuntimeInstallStep>> {
    let target_key = format!("{platform}-{arch}");
    let known_platforms: BTreeSet<&str> = versions
        .node_artifacts
        .keys()
        .filter_map(|k| k.split('-').next())
        .collect();
    let known_arches: BTreeSet<&str> = versions
        .node_artifacts
        .keys()
        .filter_map(|k| k.split('-').nth(1))
        .collect();

    if !known_platforms.contains(platform) {
        bail!("Unsupported runtime platform: {platform}");
    }
    if !known_arches.contains(arch) {
        bail!("Unsupported runtime architecture: {arch}");
    }
    if !versions.node_artifacts.contains_key(&target_key) {
        bail!("Unsupported runtime target: {target_key}");
    }

    let mut selected: Vec<(&str, &str)> = vec![("uv", &versions.uv), ("node", &versions.node)];
    if versions.cloudflared_artifacts.contains_key(&target_key) {
        selected.push(("cloudflared", &versions.cloudflared));
    }

    selected.retain(|(rt, _)| match types {
        Some(list) => list.iter().any(|t| t == rt),
        None => *rt != "node",
    });

    if selected.is_empty() {
        bail!("No selected runtimes are available for {target_key}");
    }

    let mut plan = Vec::new();
    for (rt, ver) in selected {
        let target_dir = root_dir.join("runtime").join(rt);
        match rt {
            "node" => {
                let art = &versions.node_artifacts[&target_key];
                let filename = art.filename.clone().unwrap_or_else(|| {
                    if platform == "win32" {
                        format!("node-{ver}-win-{arch}.zip")
                    } else {
                        format!("node-{ver}-{platform}-{arch}.tar.gz")
                    }
                });
                let url = format!("https://nodejs.org/dist/{ver}/{filename}");
                let exec_path = if platform == "win32" {
                    target_dir.join("node.exe")
                } else {
                    target_dir.join("bin").join("node")
                };
                plan.push(RuntimeInstallStep {
                    runtime_type: "node".into(),
                    version: ver.to_string(),
                    platform: platform.to_string(),
                    arch: arch.to_string(),
                    target_dir,
                    download_url: Some(url),
                    archive_filename: Some(filename),
                    archive_sha256: art.archive_sha256.clone(),
                    executable_path: Some(exec_path),
                    expected_executable_sha256: Some(art.executable_sha256.clone()),
                });
            }
            "uv" => {
                let art = versions.uv_artifacts.get(&target_key);
                let url = art.map(|a| {
                    format!(
                        "https://github.com/astral-sh/uv/releases/download/{ver}/{}",
                        a.filename
                    )
                });
                plan.push(RuntimeInstallStep {
                    runtime_type: "uv".into(),
                    version: ver.to_string(),
                    platform: platform.to_string(),
                    arch: arch.to_string(),
                    target_dir,
                    download_url: url,
                    archive_filename: art.map(|a| a.filename.clone()),
                    archive_sha256: art.map(|a| a.archive_sha256.clone()),
                    executable_path: None,
                    expected_executable_sha256: None,
                });
            }
            "cloudflared" => {
                let art = &versions.cloudflared_artifacts[&target_key];
                let url = format!(
                    "https://github.com/cloudflare/cloudflared/releases/download/{ver}/{}",
                    art.filename
                );
                plan.push(RuntimeInstallStep {
                    runtime_type: "cloudflared".into(),
                    version: ver.to_string(),
                    platform: platform.to_string(),
                    arch: arch.to_string(),
                    target_dir,
                    download_url: Some(url),
                    archive_filename: Some(art.filename.clone()),
                    archive_sha256: Some(art.archive_sha256.clone()),
                    executable_path: None,
                    expected_executable_sha256: None,
                });
            }
            _ => unreachable!(),
        }
    }

    Ok(plan)
}

fn extract_zip_strip_prefix(bytes: &[u8], dest: &Path, strip_top: bool) -> Result<()> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    fs::create_dir_all(dest)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw_name = entry.name()?.replace('\\', "/");
        if raw_name.ends_with('/') {
            continue;
        }
        let rel = if strip_top {
            match raw_name.split_once('/') {
                Some((_, rest)) if !rest.is_empty() => rest,
                _ => continue,
            }
        } else {
            raw_name.as_str()
        };
        let safe = assert_safe_relative_path(rel, "runtime zip entry")?;
        let out_path = dest.join(safe);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out_file = fs::File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out_file)?;
    }
    Ok(())
}

fn extract_tar_gz_strip_prefix(bytes: &[u8], dest: &Path, strip_top: bool) -> Result<()> {
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut archive = Archive::new(decoder);
    fs::create_dir_all(dest)?;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw_path = entry.path()?.to_string_lossy().replace('\\', "/");
        let rel = if strip_top {
            match raw_path.split_once('/') {
                Some((_, rest)) if !rest.is_empty() => rest.to_string(),
                _ => continue,
            }
        } else {
            raw_path
        };
        let safe = assert_safe_relative_path(&rel, "runtime tar entry")?;
        let out_path = dest.join(&safe);
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&out_path)?;
        } else if entry.header().entry_type().is_file() {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            entry.unpack(&out_path)?;
        }
    }
    Ok(())
}

fn verify_installed_node(step: &RuntimeInstallStep, repo_root: &Path) -> Result<()> {
    let exec_path = step
        .executable_path
        .as_ref()
        .ok_or_else(|| anyhow!("missing node executable path"))?;
    let expected = step
        .expected_executable_sha256
        .as_ref()
        .ok_or_else(|| anyhow!("missing node executable sha256"))?;
    let actual = sha256_file(exec_path)?;
    if &actual != expected {
        bail!("node runtime executable checksum mismatch: {actual} != {expected}");
    }

    let companions: Vec<PathBuf> = if step.platform == "win32" {
        ["npm.cmd", "npx.cmd", "corepack.cmd"]
            .iter()
            .map(|c| step.target_dir.join(c))
            .collect()
    } else {
        ["npm", "npx", "corepack"]
            .iter()
            .map(|c| step.target_dir.join("bin").join(c))
            .collect()
    };
    for comp in companions {
        if !comp.is_file() {
            bail!(
                "node runtime is missing {}",
                comp.file_name().unwrap_or_default().to_string_lossy()
            );
        }
    }

    if step.platform == host_node_platform() && step.arch == host_node_arch() {
        let reported = read_command(&exec_path.to_string_lossy(), &["--version"], repo_root)?;
        if reported != step.version {
            bail!(
                "Installed node runtime version mismatch: {reported} != {}",
                step.version
            );
        }
    }
    Ok(())
}

pub fn execute_install_step(step: &RuntimeInstallStep, repo_root: &Path) -> Result<()> {
    let url = step.download_url.as_deref().ok_or_else(|| {
        anyhow!(
            "No pinned download URL for {} ({}-{}) in resources/runtime-versions.json",
            step.runtime_type,
            step.platform,
            step.arch
        )
    })?;
    let filename = step.archive_filename.as_deref().unwrap_or("archive");
    let expected_sha = step.archive_sha256.as_deref().ok_or_else(|| {
        anyhow!(
            "Missing archiveSha256 for {} ({}-{})",
            step.runtime_type,
            step.platform,
            step.arch
        )
    })?;

    println!(
        "[install-runtime] Downloading {} {} ({}-{}) from {url}",
        step.runtime_type, step.version, step.platform, step.arch
    );
    let client = http_client(180, "DeepChat xtask runtime installer")?;
    let bytes = download_bytes_with_limit(&client, url, 256 * 1024 * 1024)?;
    let actual_sha = sha256_bytes(&bytes);
    if actual_sha != expected_sha {
        bail!(
            "{} archive checksum mismatch for {filename}: expected {expected_sha}, got {actual_sha}",
            step.runtime_type
        );
    }

    let staging = tempfile::Builder::new()
        .prefix(&format!("deepchat-{}-", step.runtime_type))
        .tempdir()?;

    match step.runtime_type.as_str() {
        "node" => {
            if filename.ends_with(".zip") {
                extract_zip_strip_prefix(&bytes, staging.path(), true)?;
            } else {
                extract_tar_gz_strip_prefix(&bytes, staging.path(), true)?;
            }
            if step.target_dir.exists() {
                fs::remove_dir_all(&step.target_dir)?;
            }
            crate::util::copy_dir_recursive(staging.path(), &step.target_dir, &[])?;
            if let Some(exec_path) = &step.executable_path {
                set_executable(exec_path)?;
            }
            verify_installed_node(step, repo_root)?;
        }
        "uv" => {
            let executables: &[&str] = if step.platform == "win32" {
                &["uv.exe", "uvx.exe"]
            } else {
                &["uv", "uvx"]
            };
            if filename.ends_with(".zip") {
                extract_zip_strip_prefix(&bytes, staging.path(), false)?;
            } else {
                extract_tar_gz_strip_prefix(&bytes, staging.path(), true)?;
            }
            fs::create_dir_all(&step.target_dir)?;
            for bin_name in executables {
                let found = walkdir::WalkDir::new(staging.path())
                    .into_iter()
                    .flatten()
                    .find(|e| {
                        e.file_type().is_file() && e.file_name().to_string_lossy() == *bin_name
                    })
                    .map(|e| e.into_path())
                    .ok_or_else(|| anyhow!("uv archive is missing {bin_name}"))?;
                let dst = step.target_dir.join(bin_name);
                atomic_write(&dst, &fs::read(&found)?)?;
                set_executable(&dst)?;
            }
        }
        "cloudflared" => {
            let bin_name = if step.platform == "win32" {
                "cloudflared.exe"
            } else {
                "cloudflared"
            };
            fs::create_dir_all(&step.target_dir)?;
            let dst = step.target_dir.join(bin_name);
            if filename.ends_with(".tgz") || filename.ends_with(".tar.gz") {
                extract_tar_gz_strip_prefix(&bytes, staging.path(), false)?;
                let found = staging.path().join(bin_name);
                if !found.is_file() {
                    bail!("cloudflared archive is missing {bin_name}");
                }
                atomic_write(&dst, &fs::read(&found)?)?;
            } else {
                atomic_write(&dst, &bytes)?;
            }
            set_executable(&dst)?;
        }
        other => bail!("Unsupported runtime type: {other}"),
    }

    println!(
        "[install-runtime] Installed {} {} -> {}",
        step.runtime_type,
        step.version,
        step.target_dir.display()
    );
    Ok(())
}

pub fn run(
    repo_root: &Path,
    platform: Option<&str>,
    arch: Option<&str>,
    types: Option<&str>,
    root_dir: Option<&Path>,
    dry_run: bool,
) -> Result<()> {
    let manifest_path = repo_root.join("resources/runtime-versions.json");
    let versions = load_runtime_versions(&manifest_path)?;
    let parsed_types = match types {
        Some(t) => Some(parse_runtime_types(t)?),
        None => None,
    };
    let eff_platform = platform.unwrap_or(host_node_platform());
    let eff_arch = arch.unwrap_or(host_node_arch());
    let eff_root = root_dir.unwrap_or(repo_root);

    let plan = build_runtime_install_plan(
        eff_platform,
        eff_arch,
        eff_root,
        &versions,
        parsed_types.as_deref(),
    )?;

    if dry_run {
        for step in &plan {
            println!(
                "{} {} ({}-{}) -> {} [{}]",
                step.runtime_type,
                step.version,
                step.platform,
                step.arch,
                step.target_dir.display(),
                step.download_url.as_deref().unwrap_or("<no-url>")
            );
        }
        return Ok(());
    }

    for step in &plan {
        execute_install_step(step, repo_root)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::repo_root;

    #[test]
    fn loads_manifest_and_builds_default_plan_without_node() {
        let root = repo_root().unwrap();
        let versions =
            load_runtime_versions(&root.join("resources/runtime-versions.json")).unwrap();
        let plan = build_runtime_install_plan("linux", "x64", Path::new("/repo"), &versions, None)
            .unwrap();
        let types: Vec<&str> = plan.iter().map(|s| s.runtime_type.as_str()).collect();
        assert_eq!(types, vec!["uv", "cloudflared"]);
        assert!(
            plan[0]
                .download_url
                .as_deref()
                .unwrap()
                .contains("astral-sh/uv")
        );
        assert!(plan[0].archive_sha256.is_some());
    }

    #[test]
    fn builds_node_only_plan_and_rejects_invalid_targets() {
        let root = repo_root().unwrap();
        let versions =
            load_runtime_versions(&root.join("resources/runtime-versions.json")).unwrap();
        for arch in ["x64", "arm64"] {
            let selected = parse_runtime_types("node").unwrap();
            let plan = build_runtime_install_plan(
                "linux",
                arch,
                Path::new("/repo"),
                &versions,
                Some(&selected),
            )
            .unwrap();
            assert_eq!(plan.len(), 1);
            assert_eq!(plan[0].runtime_type, "node");
            assert_eq!(
                plan[0].executable_path.as_deref(),
                Some(Path::new("/repo/runtime/node/bin/node"))
            );
            assert!(is_valid_sha256(
                plan[0].expected_executable_sha256.as_deref().unwrap()
            ));
        }

        assert!(
            build_runtime_install_plan("freebsd", "x64", Path::new("/repo"), &versions, None)
                .unwrap_err()
                .to_string()
                .contains("Unsupported runtime platform")
        );
        assert!(
            build_runtime_install_plan("linux", "ia32", Path::new("/repo"), &versions, None)
                .unwrap_err()
                .to_string()
                .contains("Unsupported runtime architecture")
        );
        assert!(parse_runtime_types("node,unknown").is_err());
    }
}
