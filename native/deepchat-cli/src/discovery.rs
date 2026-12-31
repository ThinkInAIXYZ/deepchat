use crate::errors::{CliClientError, CliExitCode, LocalControlErrorCode};
use crate::protocol::{
    LOCAL_CONTROL_AGENT_TOKEN_ENV, LOCAL_CONTROL_DESCRIPTOR_FILENAME,
    LOCAL_CONTROL_PROTOCOL_VERSION, LOCAL_CONTROL_SURFACE_VERSION, LocalControlDescriptor,
    LocalControlEndpoint, is_valid_token,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_DESCRIPTOR_BYTES: u64 = 64 * 1024;
pub const EXPLICIT_E2E_PROFILE_ENV: &str = "DEEPCHAT_E2E_USER_DATA_DIR";
pub const EXPLICIT_USER_DATA_ENV: &str = "DEEPCHAT_USER_DATA_DIR";
const MAX_POSIX_SOCKET_PATH_BYTES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Darwin,
    Win32,
    Linux,
}

impl Platform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Darwin
        }
        #[cfg(target_os = "windows")]
        {
            Self::Win32
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

pub type ProcessAliveFn = fn(u32) -> bool;

#[derive(Clone)]
pub struct CliDiscoveryOptions {
    pub env: BTreeMap<String, String>,
    pub platform: Platform,
    pub home_directory: Option<String>,
    pub explicit_user_data_dir: Option<String>,
    pub process_alive: Option<ProcessAliveFn>,
}

impl Default for CliDiscoveryOptions {
    fn default() -> Self {
        Self {
            env: std::env::vars().collect(),
            platform: Platform::current(),
            home_directory: default_home_directory(),
            explicit_user_data_dir: None,
            process_alive: None,
        }
    }
}

fn default_home_directory() -> Option<String> {
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE")
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| {
                let drive = std::env::var("HOMEDRIVE").ok()?;
                let path = std::env::var("HOMEPATH").ok()?;
                Some(format!("{drive}{path}"))
            })
            .or_else(|| std::env::var("HOME").ok().filter(|v| !v.is_empty()))
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").ok().filter(|v| !v.is_empty())
    }
}

fn posix_join(base: &str, parts: &[&str]) -> String {
    let mut out = base.trim_end_matches('/').to_string();
    for part in parts {
        let segment = part.trim_matches('/');
        if segment.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(segment);
    }
    if out.is_empty() && base.starts_with('/') {
        "/".to_string()
    } else {
        out
    }
}

fn win32_join(base: &str, parts: &[&str]) -> String {
    let mut out = base.trim_end_matches(['\\', '/']).to_string();
    for part in parts {
        let segment = part.trim_matches(['\\', '/']);
        if segment.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\\');
        }
        out.push_str(segment);
    }
    out
}

fn resolve_explicit_path(raw: &str) -> String {
    let path = PathBuf::from(raw);
    let abs = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    };
    normalize_path(&abs).to_string_lossy().into_owned()
}

pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_default_profile_path(
    env: &BTreeMap<String, String>,
    platform: Platform,
    home_directory: &str,
) -> String {
    match platform {
        Platform::Darwin => posix_join(
            home_directory,
            &["Library", "Application Support", "DeepChat"],
        ),
        Platform::Win32 => {
            let app_data = env
                .get("APPDATA")
                .cloned()
                .unwrap_or_else(|| win32_join(home_directory, &["AppData", "Roaming"]));
            win32_join(&app_data, &["DeepChat"])
        }
        Platform::Linux => {
            let xdg = env
                .get("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .cloned()
                .unwrap_or_else(|| posix_join(home_directory, &[".config"]));
            posix_join(&xdg, &["DeepChat"])
        }
    }
}

pub fn resolve_cli_user_data_path(options: &CliDiscoveryOptions) -> String {
    if let Some(explicit) = options
        .explicit_user_data_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return resolve_explicit_path(explicit);
    }
    if let Some(explicit) = options
        .env
        .get(EXPLICIT_E2E_PROFILE_ENV)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return resolve_explicit_path(explicit);
    }
    if let Some(explicit) = options
        .env
        .get(EXPLICIT_USER_DATA_ENV)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return resolve_explicit_path(explicit);
    }

    let home = options
        .home_directory
        .clone()
        .or_else(default_home_directory)
        .unwrap_or_default();
    resolve_default_profile_path(&options.env, options.platform, &home)
}

#[cfg(unix)]
pub fn default_process_alive(pid: u32) -> bool {
    let Ok(pid_i32) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid_i32 <= 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid_i32, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EPERM) => true,
        Some(libc::ESRCH) => false,
        _ => false,
    }
}

#[cfg(windows)]
pub fn default_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    // SAFETY: Win32 OpenProcess + GetExitCodeProcess + CloseHandle with checked handle.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

fn unavailable(message: impl Into<String>) -> CliClientError {
    CliClientError::new(
        LocalControlErrorCode::Unavailable,
        message,
        CliExitCode::Unavailable,
        true,
    )
}

pub async fn load_local_control_descriptor(
    options: &CliDiscoveryOptions,
) -> Result<LocalControlDescriptor, CliClientError> {
    let user_data = resolve_cli_user_data_path(options);
    let descriptor_path = PathBuf::from(user_data)
        .join("local-control")
        .join(LOCAL_CONTROL_DESCRIPTOR_FILENAME);

    let descriptor_meta = match tokio::fs::symlink_metadata(&descriptor_path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(unavailable(
                "DeepChat is not running or its CLI descriptor is unavailable",
            ));
        }
        Err(err) => {
            return Err(unavailable(format!(
                "Cannot inspect the DeepChat CLI descriptor: {err}"
            )));
        }
    };

    if !descriptor_meta.is_file() || descriptor_meta.file_type().is_symlink() {
        return Err(unavailable("DeepChat CLI descriptor is not a regular file"));
    }
    if descriptor_meta.len() == 0 || descriptor_meta.len() > MAX_DESCRIPTOR_BYTES {
        return Err(unavailable("DeepChat CLI descriptor has an invalid size"));
    }

    #[cfg(unix)]
    if options.platform != Platform::Win32 {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid() is always safe to call on Unix.
        let current_uid = unsafe { libc::geteuid() };
        if descriptor_meta.uid() != current_uid {
            return Err(unavailable(
                "DeepChat CLI descriptor is owned by another user",
            ));
        }
        if (descriptor_meta.mode() & 0o077) != 0 {
            return Err(unavailable(
                "DeepChat CLI descriptor permissions are not private",
            ));
        }
    }

    let serialized = tokio::fs::read_to_string(&descriptor_path)
        .await
        .map_err(|err| unavailable(format!("Cannot read the DeepChat CLI descriptor: {err}")))?;

    let raw: Value = serde_json::from_str(&serialized)
        .map_err(|_| unavailable("DeepChat CLI descriptor is not valid JSON"))?;
    let Some(obj) = raw.as_object() else {
        return Err(unavailable("DeepChat CLI descriptor has an invalid shape"));
    };

    let Some(protocol_val) = obj.get("protocolVersion").and_then(Value::as_number) else {
        return Err(unavailable(
            "DeepChat CLI descriptor has no valid protocol version",
        ));
    };
    let Some(surface_val) = obj.get("surfaceVersion").and_then(Value::as_number) else {
        return Err(unavailable(
            "DeepChat CLI descriptor has no valid protocol version",
        ));
    };
    if protocol_val.as_u64() != Some(u64::from(LOCAL_CONTROL_PROTOCOL_VERSION))
        || surface_val.as_u64() != Some(u64::from(LOCAL_CONTROL_SURFACE_VERSION))
    {
        return Err(CliClientError::new(
            LocalControlErrorCode::UnsupportedVersion,
            format!(
                "CLI requires protocol {LOCAL_CONTROL_PROTOCOL_VERSION} and surface {LOCAL_CONTROL_SURFACE_VERSION}; descriptor has protocol {protocol_val} and surface {surface_val}"
            ),
            CliExitCode::Unavailable,
            false,
        ));
    }

    let descriptor: LocalControlDescriptor = serde_json::from_value(raw)
        .map_err(|_| unavailable("DeepChat CLI descriptor failed validation"))?;
    descriptor
        .validate()
        .map_err(|_| unavailable("DeepChat CLI descriptor failed validation"))?;

    let alive_check = options.process_alive.unwrap_or(default_process_alive);
    if !alive_check(descriptor.pid) {
        return Err(unavailable(
            "DeepChat CLI descriptor points to a stopped process",
        ));
    }

    if options.platform == Platform::Win32 {
        match &descriptor.endpoint {
            LocalControlEndpoint::Pipe { name } if name.starts_with(r"\\.\pipe\") => {}
            _ => {
                return Err(unavailable(
                    "DeepChat CLI descriptor does not contain a local named pipe",
                ));
            }
        }
    } else {
        let socket_path = match &descriptor.endpoint {
            LocalControlEndpoint::Unix { path }
                if path.starts_with('/') && path.len() <= MAX_POSIX_SOCKET_PATH_BYTES =>
            {
                path
            }
            _ => {
                return Err(unavailable(
                    "DeepChat CLI descriptor does not contain a valid Unix socket",
                ));
            }
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let socket_meta = tokio::fs::symlink_metadata(socket_path)
                .await
                .map_err(|_| unavailable("DeepChat CLI Unix socket is unavailable"))?;
            if !socket_meta.file_type().is_socket() {
                return Err(unavailable("DeepChat CLI endpoint is not a Unix socket"));
            }
            // SAFETY: geteuid() is always safe to call on Unix.
            let current_uid = unsafe { libc::geteuid() };
            if socket_meta.uid() != current_uid {
                return Err(unavailable(
                    "DeepChat CLI endpoint is owned by another user",
                ));
            }
            if (socket_meta.mode() & 0o077) != 0 {
                return Err(unavailable(
                    "DeepChat CLI endpoint permissions are not private",
                ));
            }
        }
    }

    Ok(descriptor)
}

pub fn select_local_control_token(
    descriptor: &LocalControlDescriptor,
    env: &BTreeMap<String, String>,
) -> Result<String, CliClientError> {
    if let Some(agent_token) = env.get(LOCAL_CONTROL_AGENT_TOKEN_ENV) {
        if !is_valid_token(agent_token) {
            return Err(CliClientError::new(
                LocalControlErrorCode::AuthenticationFailed,
                format!(
                    "{LOCAL_CONTROL_AGENT_TOKEN_ENV} is present but invalid; refusing human-token fallback"
                ),
                CliExitCode::Authorization,
                false,
            ));
        }
        return Ok(agent_token.clone());
    }
    Ok(descriptor.token.clone())
}
