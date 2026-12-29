use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// Locates the DeepChat repository root starting from `CARGO_MANIFEST_DIR` or cwd.
pub fn repo_root() -> Result<PathBuf> {
    if let Ok(explicit) = std::env::var("DEEPCHAT_ROOT_DIR")
        && !explicit.trim().is_empty()
    {
        return Ok(PathBuf::from(explicit));
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(parent) = manifest_dir.parent()
        && parent.join("apps/desktop-nsh/nsh.json").is_file()
    {
        return Ok(parent.to_path_buf());
    }

    let mut dir = std::env::current_dir().context("failed to read current directory")?;
    loop {
        if dir.join("apps/desktop-nsh/nsh.json").is_file() {
            return Ok(dir);
        }
        if !dir.pop() {
            bail!("unable to locate DeepChat repository root (missing apps/desktop-nsh/nsh.json)");
        }
    }
}

/// Returns whether the repository root currently has a unified Cargo workspace.
pub fn has_root_cargo_workspace(root: &Path) -> bool {
    let cargo_toml = root.join("Cargo.toml");
    fs::read_to_string(cargo_toml)
        .map(|text| text.contains("[workspace]"))
        .unwrap_or(false)
}

/// Lists standalone Cargo.toml manifests when no root Cargo workspace exists yet.
pub fn discover_crate_manifests(root: &Path) -> Vec<PathBuf> {
    let mut manifests = Vec::new();
    let candidates = [
        "native/deepchat-infra/Cargo.toml",
        "native/deepchat-storage/Cargo.toml",
        "native/deepchat-core/Cargo.toml",
        "native/dim-ocr/Cargo.toml",
        "native/deepchat-cli/Cargo.toml",
        "apps/desktop-nsh/ext/deepchat-native/Cargo.toml",
        "xtask/Cargo.toml",
    ];
    for rel in candidates {
        let p = root.join(rel);
        if p.is_file() {
            manifests.push(p);
        }
    }
    manifests
}

/// Reads the canonical application version from `apps/desktop-nsh/nsh.json`.
pub fn read_app_version(root: &Path) -> Result<String> {
    let nsh_path = root.join("apps/desktop-nsh/nsh.json");
    if nsh_path.is_file() {
        let raw = fs::read_to_string(&nsh_path)
            .with_context(|| format!("failed to read {}", nsh_path.display()))?;
        let parsed: serde_json::Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", nsh_path.display()))?;
        if let Some(version) = parsed.get("version").and_then(|v| v.as_str())
            && !version.trim().is_empty()
        {
            return Ok(version.to_string());
        }
    }

    let pkg_path = root.join("package.json");
    if pkg_path.is_file() {
        let raw = fs::read_to_string(&pkg_path)
            .with_context(|| format!("failed to read {}", pkg_path.display()))?;
        let parsed: serde_json::Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", pkg_path.display()))?;
        if let Some(version) = parsed.get("version").and_then(|v| v.as_str())
            && !version.trim().is_empty()
        {
            return Ok(version.to_string());
        }
    }

    bail!("unable to determine DeepChat version from apps/desktop-nsh/nsh.json")
}

pub fn normalize_line_endings(input: &str) -> String {
    input.replace("\r\n", "\n")
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        fs::File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDigests {
    pub bytes: u64,
    pub sha256: String,
    pub sha512_base64: String,
}

pub fn hash_file_all(path: &Path) -> Result<FileDigests> {
    let mut file =
        fs::File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut h256 = Sha256::new();
    let mut h512 = Sha512::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h256.update(&buf[..n]);
        h512.update(&buf[..n]);
    }
    Ok(FileDigests {
        bytes: total,
        sha256: hex::encode(h256.finalize()),
        sha512_base64: BASE64_STANDARD.encode(h512.finalize()),
    })
}

pub fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn http_client(timeout_secs: u64, user_agent: &str) -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(user_agent)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .context("failed to build HTTP client")
}

pub fn download_bytes_with_limit(
    client: &reqwest::blocking::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let mut resp = client
        .get(url)
        .send()
        .with_context(|| format!("HTTP request failed for {url}"))?;
    if !resp.status().is_success() {
        bail!("HTTP {} fetching {url}", resp.status());
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if out.len() + n > max_bytes {
            bail!("downloaded payload from {url} exceeds {max_bytes} byte limit");
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

pub fn command_exists(cmd: &str) -> bool {
    let probe = if cfg!(windows) { "where" } else { "which" };
    Command::new(probe)
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn ensure_tool(cmd: &str, probe_args: &[&str]) -> Result<()> {
    let status = Command::new(cmd)
        .args(probe_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(_) => Ok(()),
        Err(err) => bail!("Required tool is missing: {cmd} ({err})"),
    }
}

pub fn run_status<S: AsRef<OsStr>>(
    cmd: &str,
    args: &[S],
    cwd: &Path,
    extra_env: &BTreeMap<String, String>,
) -> Result<()> {
    let rendered = args
        .iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    println!("$ {cmd} {rendered}");
    let mut command = Command::new(cmd);
    command.args(args).current_dir(cwd).envs(extra_env);
    let status = command
        .status()
        .with_context(|| format!("failed to spawn `{cmd}`"))?;
    if !status.success() {
        bail!(
            "Command failed ({}): {cmd} {rendered}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string())
        );
    }
    Ok(())
}

pub fn run_capture<S: AsRef<OsStr>>(
    cmd: &str,
    args: &[S],
    cwd: &Path,
    extra_env: &BTreeMap<String, String>,
) -> Result<Output> {
    let mut command = Command::new(cmd);
    command
        .args(args)
        .current_dir(cwd)
        .envs(extra_env)
        .stdin(Stdio::null());
    command
        .output()
        .with_context(|| format!("failed to execute `{cmd}`"))
}

pub fn read_command<S: AsRef<OsStr>>(cmd: &str, args: &[S], cwd: &Path) -> Result<String> {
    let out = run_capture(cmd, args, cwd, &BTreeMap::new())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        bail!(
            "Command failed ({:?}): {cmd}: {}{}",
            out.status.code(),
            stderr.trim(),
            stdout.trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn assert_safe_relative_path(rel: &str, label: &str) -> Result<String> {
    let normalized = rel.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.split('/').any(|s| s == "..")
        || (normalized.len() >= 2
            && normalized.as_bytes()[0].is_ascii_alphabetic()
            && normalized.as_bytes()[1] == b':')
    {
        bail!("Unsafe {label}: {rel}");
    }
    Ok(normalized)
}

pub fn is_contained_path(root: &Path, candidate: &Path) -> bool {
    let Ok(rel) = candidate.strip_prefix(root) else {
        return false;
    };
    !rel.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let suffix: u64 = rand::random();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("invalid target file path {}", path.display()))?;
    let tmp = path.with_file_name(format!(".{file_name}.{suffix:016x}.tmp"));
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(err2) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(err2).with_context(|| format!("failed to write {}", path.display()));
            }
        } else {
            let _ = fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("failed to write {}", path.display()));
        }
    }
    Ok(())
}

pub fn copy_dir_recursive(src: &Path, dst: &Path, skip_names: &[&str]) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src).with_context(|| format!("reading {}", src.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if skip_names.iter().any(|s| *s == name_str.as_ref()) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::metadata(&src_path)?;
        if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path, skip_names)?;
        } else if meta.is_file() {
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&src_path, &dst_path)?;
            #[cfg(unix)]
            {
                let _ = fs::set_permissions(&dst_path, meta.permissions());
            }
        }
    }
    Ok(())
}

pub fn host_node_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

pub fn host_node_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

#[cfg(unix)]
pub fn set_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(not(unix))]
pub fn set_executable(_path: &Path) -> Result<()> {
    Ok(())
}
