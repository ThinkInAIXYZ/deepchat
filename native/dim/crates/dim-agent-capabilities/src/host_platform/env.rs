use super::*;

pub(super) const RUNTIME_BIN_ENV_KEYS: [&str; 5] = [
    "DIMCODE_CLI_BIN",
    "DIMCODE_UV_BIN",
    "DIMCODE_PYTHON_BIN",
    "DIMCODE_NODE_BIN",
    "DIMCODE_BUNDLED_GIT_BIN",
];
pub(super) const PLUGIN_BIN_DIRS_ENV: &str = "DIMCODE_PLUGIN_BIN_DIRS";

impl HostPlatform {
    pub(super) fn installed_toolchains(&self) -> Vec<InstalledToolchain> {
        let Some(source) = self.toolchain.as_ref() else {
            return Vec::new();
        };
        let reply = match source.list(crate::host::port_faces::Empty {}) {
            Ok(reply) => reply,
            Err(error) => {
                tracing::warn!(%error, "the installed runtimes cannot cross as data");
                return Vec::new();
            }
        };
        reply
            .toolchains
            .into_iter()
            .map(|toolchain| InstalledToolchain {
                bin: toolchain.bin.into(),
                root: toolchain.root.into(),
            })
            .filter(|toolchain| toolchain.bin.starts_with(&toolchain.root))
            .collect()
    }

    pub(super) fn child_path_process(
        &self,
        directories: &[String],
        base: &OsStr,
    ) -> Option<OsString> {
        let windows = self.os == Os::Windows;
        let bins: Vec<PathBuf> = self
            .installed_toolchains()
            .into_iter()
            .map(|toolchain| toolchain.bin)
            .collect();
        let additions = new_path_entries(directories, base, &bins, windows);
        (!additions.is_empty()).then(|| compose_path(directories, base, &additions, windows))
    }

    pub(super) async fn build_process_spec(
        &self,
        command: &str,
        cwd: &Path,
    ) -> Result<(ProcessSpec, ExecShellRuntime), ProcessSpecError> {
        self.build_process_spec_inner(command, cwd, true, EnvPolicy::Inherit)
            .await
    }

    pub(super) async fn build_process_spec_inner(
        &self,
        command: &str,
        cwd: &Path,
        prepend_path: bool,
        policy: EnvPolicy<'_>,
    ) -> Result<(ProcessSpec, ExecShellRuntime), ProcessSpecError> {
        let shell = match self.exec_shell().await {
            ShellStatus::Available(shell) => shell,
            ShellStatus::Unavailable { code, reason } => {
                return Err(ProcessSpecError { code, reason });
            }
        };
        let kind = shell.edition.kind();
        if self.os == Os::Windows && kind == ShellKind::Cmd && windows_network_share(cwd) {
            return Err(ProcessSpecError {
                code: "EXEC_SHELL_CWD_UNSUPPORTED",
                reason:
                    "Command Prompt cannot use a network-share workspace as its current directory."
                        .into(),
            });
        }
        if !tokio::fs::metadata(cwd)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            return Err(ProcessSpecError {
                code: "cwd_not_found",
                reason: format!("Working directory not found: {}", cwd.display()),
            });
        }
        let mut env = build_env_with_policy(self, policy);
        let toolchain: Vec<PathBuf> = self
            .installed_toolchains()
            .into_iter()
            .map(|toolchain| toolchain.bin)
            .collect();
        let command = if kind == ShellKind::Posix {
            if prepend_path {
                prepend_runtime_path(
                    command,
                    &self.env,
                    &env,
                    self,
                    Path::new(&shell.executable_path),
                    shell.edition,
                    cwd,
                    &toolchain,
                )
                .await
                .map_err(|reason| ProcessSpecError {
                    code: "EXEC_SHELL_PATH_MAPPING_FAILED",
                    reason,
                })?
            } else {
                command.to_owned()
            }
        } else {
            append_toolchain_path(&mut env, &toolchain, true);
            command.to_owned()
        };
        let args: &[&str] = match kind {
            ShellKind::Posix => &["-lc"],
            ShellKind::Powershell => &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"],
            ShellKind::Cmd => &["/d", "/s", "/v:off", "/c"],
        };
        Ok((
            ProcessSpec {
                executable: PathBuf::from(&shell.executable_path),
                args: args
                    .iter()
                    .map(OsString::from)
                    .chain([command.into()])
                    .collect(),
                cwd: cwd.to_owned(),
                env,
            },
            shell,
        ))
    }

    pub(super) async fn direct_process_spec(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        policy: EnvPolicy<'_>,
    ) -> Result<ProcessSpec, ProcessSpecError> {
        if !tokio::fs::metadata(cwd)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            return Err(ProcessSpecError {
                code: "cwd_not_found",
                reason: format!("Working directory not found: {}", cwd.display()),
            });
        }
        let mut env = build_env_with_policy(self, policy);
        let toolchain: Vec<PathBuf> = self
            .installed_toolchains()
            .into_iter()
            .map(|toolchain| toolchain.bin)
            .collect();
        append_toolchain_path(&mut env, &toolchain, self.os == Os::Windows);
        Ok(ProcessSpec {
            executable: PathBuf::from(program),
            args: args.iter().map(OsString::from).collect(),
            cwd: cwd.to_owned(),
            env,
        })
    }
}

pub(super) fn windows_network_share(path: &Path) -> bool {
    let normalized = path.to_string_lossy().replace('/', "\\");
    normalized.to_uppercase().starts_with("\\\\?\\UNC\\")
        || (normalized.starts_with("\\\\") && !normalized.starts_with("\\\\?\\"))
}

#[derive(Clone, Copy)]
pub(super) enum EnvPolicy<'a> {
    Inherit,
    Allowlist(&'a [String]),
}

pub(super) fn build_env_with_policy(
    platform: &HostPlatform,
    policy: EnvPolicy<'_>,
) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = match policy {
        EnvPolicy::Inherit => platform.env.clone(),
        EnvPolicy::Allowlist(user_allowed) => platform
            .env
            .iter()
            .filter(|(key, value)| is_agent_allowed_env(key, value, user_allowed))
            .cloned()
            .collect(),
    };
    env.retain(|(key, _)| !env_name_eq(key, "DIMCODE_HOME"));
    if let Some(home) = &platform.product_home {
        env.push(("DIMCODE_HOME".into(), home.clone().into_os_string()));
    }
    if platform.os == Os::Windows
        && let Some(entry) = env.iter_mut().find(|(key, _)| {
            key.to_str()
                .is_some_and(|key| key.eq_ignore_ascii_case("PATH"))
        })
    {
        entry.0 = "PATH".into();
    }
    let forced = [
        ("TERM", "dumb"),
        ("NO_COLOR", "1"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
        ("GH_PAGER", "cat"),
    ];
    env.retain(|(key, _)| {
        !env_name_eq(key, "FORCE_COLOR") && !forced.iter().any(|(name, _)| env_name_eq(key, name))
    });
    env.extend(
        forced
            .iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );
    env
}

pub(super) fn env_name_eq(name: &OsStr, key: &str) -> bool {
    if cfg!(windows) {
        name.to_string_lossy().eq_ignore_ascii_case(key)
    } else {
        name == OsStr::new(key)
    }
}

pub(super) fn env_name_is_path(key: &str) -> bool {
    if cfg!(windows) {
        key.eq_ignore_ascii_case("PATH")
    } else {
        key == "PATH"
    }
}

pub(super) fn env_name_has_prefix(name: &OsStr, prefix: &str) -> bool {
    name.to_string_lossy()
        .to_ascii_uppercase()
        .starts_with(&prefix.to_ascii_uppercase())
}

pub(super) fn env_str<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a str> {
    crate::host_platform::env_var(env, key).and_then(|value| value.to_str())
}

pub(super) fn runtime_path_entries(
    env: &[(OsString, OsString)],
    windows_paths: bool,
) -> Vec<String> {
    let mut output: Vec<String> = vec![];
    let mut push = |entry: String| {
        if !output.contains(&entry) {
            output.push(entry);
        }
    };
    for key in RUNTIME_BIN_ENV_KEYS {
        if let Some(value) = env_str(env, key).filter(|value| !value.is_empty())
            && Path::new(value).is_absolute()
        {
            let path = Path::new(value);
            push(path.parent().unwrap_or(path).to_string_lossy().into_owned());
        }
    }
    if let Some(value) = env_str(env, PLUGIN_BIN_DIRS_ENV).map(str::trim) {
        let separator = if windows_paths { ';' } else { ':' };
        value
            .split(separator)
            .map(str::trim)
            .filter(|entry| !entry.is_empty() && Path::new(entry).is_absolute())
            .for_each(|entry| push(entry.to_owned()));
    }
    output
}

pub(super) fn quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(super) fn path_entry_matches(entry: &OsStr, directory: &Path, windows: bool) -> bool {
    if windows {
        entry
            .to_string_lossy()
            .eq_ignore_ascii_case(&directory.to_string_lossy())
    } else {
        entry == directory.as_os_str()
    }
}

pub(super) fn new_path_entries(
    host: &[String],
    base: &OsStr,
    directories: &[PathBuf],
    windows: bool,
) -> Vec<PathBuf> {
    let mut added: Vec<PathBuf> = Vec::new();
    for directory in directories {
        let present = host
            .iter()
            .any(|entry| path_entry_matches(OsStr::new(entry), directory, windows))
            || std::env::split_paths(base)
                .any(|entry| path_entry_matches(entry.as_os_str(), directory, windows))
            || added.iter().any(|entry| entry == directory);
        if !present {
            added.push(directory.clone());
        }
    }
    added
}

pub(super) fn compose_path(
    host: &[String],
    base: &OsStr,
    directories: &[PathBuf],
    windows: bool,
) -> OsString {
    let separator = if windows { ";" } else { ":" };
    let mut segments: Vec<OsString> = host.iter().map(OsString::from).collect();
    if !base.is_empty() {
        segments.push(base.to_owned());
    }
    segments.extend(
        directories
            .iter()
            .map(|directory| directory.as_os_str().to_owned()),
    );
    let mut value = OsString::new();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            value.push(separator);
        }
        value.push(segment);
    }
    value
}

pub(super) fn append_toolchain_path(
    env: &mut Vec<(OsString, OsString)>,
    directories: &[PathBuf],
    windows: bool,
) {
    if directories.is_empty() {
        return;
    }
    match env.iter_mut().find(|(key, _)| key == "PATH") {
        Some((_, value)) => {
            let additions = new_path_entries(&[], value, directories, windows);
            if !additions.is_empty() {
                *value = compose_path(&[], value, &additions, windows);
            }
        }
        None => env.push((
            "PATH".into(),
            compose_path(&[], OsStr::new(""), directories, windows),
        )),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "runtime env and process env are distinct after allowlist filtering"
)]
pub(super) async fn prepend_runtime_path(
    command: &str,
    runtime_env: &[(OsString, OsString)],
    env: &[(OsString, OsString)],
    platform: &HostPlatform,
    shell: &Path,
    edition: ShellEdition,
    cwd: &Path,
    toolchain: &[PathBuf],
) -> Result<String, String> {
    let git_bash = edition == ShellEdition::GitBash;
    let host = runtime_path_entries(runtime_env, git_bash);
    let additions: Vec<String> = new_path_entries(&host, OsStr::new("$PATH"), toolchain, git_bash)
        .into_iter()
        .map(|directory| directory.to_string_lossy().into_owned())
        .collect();
    let mut entries = host;
    let host = entries.len();
    entries.extend(additions);
    if entries.is_empty() {
        return Ok(command.to_owned());
    }
    let mapped = if git_bash {
        map_git_bash_entries(&entries, platform, shell, env, cwd).await?
    } else {
        entries
    };
    let (host, additions) = mapped.split_at(host);
    let mut path: Vec<String> = host.iter().map(|entry| quote_posix(entry)).collect();
    path.push("\"$PATH\"".into());
    path.extend(additions.iter().map(|entry| quote_posix(entry)));
    Ok(format!("export PATH={}; {command}", path.join(":")))
}

pub(super) async fn map_git_bash_entries(
    entries: &[String],
    platform: &HostPlatform,
    shell: &Path,
    env: &[(OsString, OsString)],
    cwd: &Path,
) -> Result<Vec<String>, String> {
    let cygpath = git_bash_cygpath(shell).ok_or_else(|| {
        format!(
            "Git Bash path converter is unavailable: {}",
            shell.display()
        )
    })?;
    let run = |args: [&str; 2]| {
        capture(
            platform,
            ProcessSpec {
                executable: cygpath.clone(),
                args: args.iter().map(OsString::from).collect(),
                cwd: cwd.to_owned(),
                env: env.to_vec(),
            },
        )
    };
    let normalize = |value: &str| {
        value
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let mut output = vec![];
    for entry in entries {
        let result: Result<String, String> = async {
            let mapped = run(["-u", entry]).await?.trim().to_owned();
            if !mapped.starts_with('/') {
                return Err(format!("cygpath returned a non-absolute path for {entry}"));
            }
            let bytes = entry.as_bytes();
            let drive = bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/');
            if drive || entry.starts_with("\\\\") {
                let round_trip = run(["-w", &mapped]).await?.trim().to_owned();
                if normalize(&round_trip) != normalize(entry) {
                    return Err(format!("cygpath round-trip mismatch for {entry}"));
                }
            }
            Ok(mapped)
        }
        .await;
        output.push(result.map_err(|error| {
            format!("Failed to map bundled runtime paths for Git Bash: {error}")
        })?);
    }
    Ok(output)
}

pub(super) fn git_bash_cygpath(bash: &Path) -> Option<PathBuf> {
    let mut current = bash.parent()?;
    for _ in 0..4 {
        let git = current.join("cmd").join("git.exe");
        let cygpath = current.join("usr").join("bin").join("cygpath.exe");
        if git.is_file() && cygpath.is_file() {
            return Some(cygpath);
        }
        current = current.parent()?;
    }
    None
}

pub(super) async fn capture(platform: &HostPlatform, spec: ProcessSpec) -> Result<String, String> {
    let mut tree = platform
        .spawn_tree(spec)
        .map_err(|error| error.to_string())?;
    let mut stdout = tree.stdout();
    drop(tree.stderr());
    let mut bytes = vec![];
    let read = stdout.read_to_end(&mut bytes).await;
    let status = tree.wait().await.map_err(|error| error.to_string())?;
    read.map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!("converter exited with {status}"));
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

pub(crate) fn env_var<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
    env.iter()
        .find(|(key, _)| {
            if cfg!(windows) {
                key.to_str()
                    .is_some_and(|key| key.eq_ignore_ascii_case(name))
            } else {
                key == name
            }
        })
        .map(|(_, value)| value.as_os_str())
}
