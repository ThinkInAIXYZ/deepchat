use super::{HostPlatform, SandboxGrant};
use dim_agent_types::grant::{GrantKind, GrantMode};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

include!(concat!(env!("OUT_DIR"), "/sandbox_policy_defaults.rs"));

fn join_segments(base: &Path, segments: &[&str]) -> PathBuf {
    segments
        .iter()
        .fold(base.to_path_buf(), |path, segment| path.join(segment))
}

#[cfg(any(windows, test))]
pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

#[cfg(any(windows, test))]
pub(crate) fn normalize_path_key(path: &Path) -> String {
    let stripped = strip_verbatim_prefix(path);
    let mut normalized = stripped.to_string_lossy().replace('/', "\\");
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized.to_ascii_lowercase()
}

#[cfg(any(windows, test))]
fn path_key_starts_with(path: &str, prefix: &str) -> bool {
    if path == prefix {
        return true;
    }
    let Some(rest) = path.strip_prefix(prefix) else {
        return false;
    };
    prefix.ends_with('\\') || rest.starts_with('\\')
}

fn normalize_policy_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        strip_verbatim_prefix(path)
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

fn path_eq(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        normalize_path_key(left) == normalize_path_key(right)
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    #[cfg(windows)]
    {
        path_key_starts_with(&normalize_path_key(path), &normalize_path_key(prefix))
    }
    #[cfg(not(windows))]
    {
        path.starts_with(prefix)
    }
}

pub(super) fn push_unique(list: &mut Vec<(PathBuf, PathBuf)>, entry: (PathBuf, PathBuf)) {
    if !list.contains(&entry) {
        list.push(entry);
    }
}

pub(super) fn toolchain_roots(platform: &HostPlatform) -> Vec<PathBuf> {
    let runtimes = platform.home.join("runtimes");
    let mut roots: Vec<PathBuf> = Vec::new();
    for toolchain in platform.installed_toolchains() {
        let root = toolchain.root;
        if root == platform.home || root == runtimes || !root.is_dir() {
            continue;
        }
        if !roots.iter().any(|known| known == &root) {
            roots.push(root);
        }
    }
    roots
}

#[derive(Default)]
pub(super) struct ResolvedGrants {
    pub(super) read_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) read_files: Vec<(PathBuf, PathBuf)>,
    pub(super) write_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) write_files: Vec<(PathBuf, PathBuf)>,
}

pub(super) async fn resolve_sandbox_grants(
    platform: &HostPlatform,
    grants: &[SandboxGrant],
    allow_missing: bool,
) -> ResolvedGrants {
    let session_temp_roots = super::temp_scope::session_temp_root_paths();
    let is_session_temp = |candidate: &Path| {
        session_temp_roots
            .iter()
            .any(|root| path_starts_with(candidate, root))
    };
    let mut resolved = ResolvedGrants::default();
    for grant in grants {
        let path = PathBuf::from(&grant.path);
        if !path.is_absolute() {
            continue;
        }
        if is_session_temp(&path) {
            continue;
        }
        if grant.mode == GrantMode::Write
            && super::is_platform_protected_product_home_grant_write(platform, &path)
        {
            continue;
        }
        let Ok(canonical) = super::canonical_prefix(path.clone()) else {
            continue;
        };
        if is_session_temp(&canonical) {
            continue;
        }
        if grant.mode == GrantMode::Write
            && super::is_platform_protected_product_home_grant_write(platform, &canonical)
        {
            continue;
        }
        let entry = (
            normalize_policy_path(&path),
            normalize_policy_path(&canonical),
        );
        match tokio::fs::metadata(&canonical).await {
            Ok(metadata) => match (grant.kind, grant.mode) {
                (GrantKind::Dir, GrantMode::Read) if metadata.is_dir() => {
                    push_unique(&mut resolved.read_dirs, entry);
                }
                (GrantKind::Dir, GrantMode::Write) if metadata.is_dir() => {
                    push_unique(&mut resolved.write_dirs, entry);
                }
                (GrantKind::File, GrantMode::Read) if metadata.is_file() => {
                    push_unique(&mut resolved.read_files, entry);
                }
                (GrantKind::File, GrantMode::Write) if metadata.is_file() => {
                    push_unique(&mut resolved.write_files, entry);
                }
                _ => {}
            },
            Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
                if tokio::fs::symlink_metadata(&canonical)
                    .await
                    .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
                {
                    match (grant.kind, grant.mode) {
                        (GrantKind::Dir, GrantMode::Read) => {
                            push_unique(&mut resolved.read_dirs, entry);
                        }
                        (GrantKind::Dir, GrantMode::Write) => {
                            push_unique(&mut resolved.write_dirs, entry);
                        }
                        (GrantKind::File, GrantMode::Read) => {
                            push_unique(&mut resolved.read_files, entry);
                        }
                        (GrantKind::File, GrantMode::Write) => {
                            push_unique(&mut resolved.write_files, entry);
                        }
                    }
                }
            }
            Err(_) => {}
        }
    }
    resolved
        .read_dirs
        .sort_by_key(|(path, _)| path.components().count());
    resolved
        .write_dirs
        .sort_by_key(|(path, _)| path.components().count());
    resolved
}

pub(super) struct SensitiveDenylist {
    pub(super) dirs: Vec<PathBuf>,
    pub(super) files: Vec<PathBuf>,
}

impl SensitiveDenylist {
    fn contains_dir(&self, dest: &Path, src: &Path) -> bool {
        self.dirs
            .iter()
            .any(|dir| path_starts_with(dest, dir) || path_starts_with(src, dir))
    }

    fn contains_file(&self, dest: &Path, src: &Path) -> bool {
        self.contains_dir(dest, src)
            || self
                .files
                .iter()
                .any(|file| path_eq(dest, file) || path_eq(src, file))
    }
}

fn collect_candidate_homes(platform: &HostPlatform, env: &[(OsString, OsString)]) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut homes: Vec<PathBuf> = Vec::new();
        let mut push_home = |path: PathBuf| {
            if path.is_absolute() && !homes.iter().any(|existing| path_eq(existing, &path)) {
                homes.push(path);
            }
        };
        for key in ["USERPROFILE", "HOME"] {
            if let Some(value) = super::env_var(env, key).filter(|value| !value.is_empty()) {
                push_home(PathBuf::from(value));
            }
        }
        push_home(platform.home.clone());
        if let Some(process_home) = platform.process_home() {
            push_home(process_home.to_path_buf());
        }
        homes
    }
    #[cfg(not(windows))]
    {
        let home = super::env_var(env, "HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| platform.home.clone());
        let mut homes = vec![home];
        if let Some(process_home) = platform.process_home()
            && process_home.is_absolute()
            && !homes.iter().any(|existing| path_eq(existing, process_home))
        {
            homes.push(process_home.to_path_buf());
        }
        homes
    }
}

fn env_absolute_path(env: &[(OsString, OsString)], name: &str) -> Option<PathBuf> {
    super::env_var(env, name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(super) async fn compact_sensitive_denylist(
    platform: &HostPlatform,
    env: &[(OsString, OsString)],
    workspaces: &[(PathBuf, PathBuf)],
    product_homes: &[PathBuf],
) -> SensitiveDenylist {
    let homes = collect_candidate_homes(platform, env);
    let mut candidate_dirs: Vec<PathBuf> = product_homes.to_vec();
    let mut candidate_files = Vec::new();
    let session_temp_roots = super::temp_scope::session_temp_root_paths();
    for root in &session_temp_roots {
        #[cfg(all(unix, not(target_os = "macos")))]
        if root.starts_with(Path::new("/tmp")) {
            continue;
        }
        candidate_dirs.push(root.clone());
        if let Some(lock_path) = super::temp_scope::root_lock_path(root) {
            candidate_files.push(lock_path);
        }
    }

    for home in &homes {
        for segments in SENSITIVE_HOME_DIRS {
            candidate_dirs.push(join_segments(home, segments));
        }
        for segments in SENSITIVE_HOME_FILES {
            candidate_files.push(join_segments(home, segments));
        }
    }
    for rule in SENSITIVE_ENV_DIRS {
        if let Some(base) = env_absolute_path(env, rule.env) {
            candidate_dirs.push(join_segments(&base, rule.path));
        }
    }
    for rule in SENSITIVE_ENV_FILES {
        if let Some(base) = env_absolute_path(env, rule.env) {
            candidate_files.push(join_segments(&base, rule.path));
        }
    }
    candidate_files.extend(super::protected_files(platform));

    let is_workspace_exact = |candidate: &Path| {
        workspaces
            .iter()
            .any(|(dest, src)| path_eq(dest, candidate) || path_eq(src, candidate))
    };
    let is_product_home =
        |candidate: &Path| product_homes.iter().any(|home| path_eq(home, candidate));
    let is_session_temp_root = |candidate: &Path| {
        session_temp_roots
            .iter()
            .any(|root| path_eq(root, candidate))
    };

    let mut dirs: Vec<PathBuf> = Vec::new();
    for path in candidate_dirs {
        if !path.is_absolute() {
            continue;
        }
        let canonical = tokio::fs::canonicalize(&path)
            .await
            .ok()
            .or_else(|| super::canonical_prefix(path.clone()).ok())
            .map(|resolved| normalize_policy_path(&resolved));
        for target in std::iter::once(normalize_policy_path(&path)).chain(canonical) {
            if !is_product_home(&target)
                && !is_session_temp_root(&target)
                && is_workspace_exact(&target)
            {
                continue;
            }
            if !dirs.iter().any(|existing| path_eq(existing, &target)) {
                dirs.push(target);
            }
        }
    }
    dirs.sort_by_key(|path| path.components().count());

    let mut files: Vec<PathBuf> = Vec::new();
    for path in candidate_files {
        if !path.is_absolute() {
            continue;
        }
        let canonical = tokio::fs::canonicalize(&path)
            .await
            .ok()
            .or_else(|| super::canonical_prefix(path.clone()).ok())
            .map(|resolved| normalize_policy_path(&resolved));
        for target in std::iter::once(normalize_policy_path(&path)).chain(canonical) {
            if !files.iter().any(|existing| path_eq(existing, &target)) {
                files.push(target);
            }
        }
    }

    SensitiveDenylist { dirs, files }
}

#[derive(Default)]
pub(super) struct ModelAMounts {
    pub(super) outer_writable_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) outer_writable_files: Vec<(PathBuf, PathBuf)>,
    pub(super) inner_read_only_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) inner_read_only_files: Vec<(PathBuf, PathBuf)>,
    pub(super) inner_writable_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) inner_writable_files: Vec<(PathBuf, PathBuf)>,
}

pub(super) struct ModelAPartitionInputs {
    pub(super) workspace_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) output_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) temp_entry: (PathBuf, PathBuf),
    pub(super) toolchain_dirs: Vec<(PathBuf, PathBuf)>,
    pub(super) resolved_grants: ResolvedGrants,
}

pub(super) fn partition_model_a_mounts(
    platform: &HostPlatform,
    product_homes: &[PathBuf],
    sensitive: &SensitiveDenylist,
    inputs: ModelAPartitionInputs,
) -> ModelAMounts {
    let is_inside_product_home = |dest: &Path, src: &Path| {
        product_homes
            .iter()
            .any(|home| path_starts_with(dest, home) || path_starts_with(src, home))
    };
    let is_strict_child_of_product_home = |dest: &Path, src: &Path| {
        product_homes.iter().any(|home| {
            (path_starts_with(dest, home) && !path_eq(dest, home))
                || (path_starts_with(src, home) && !path_eq(src, home))
        })
    };

    let mut mounts = ModelAMounts::default();
    for (dest, src) in inputs.workspace_dirs {
        if is_inside_product_home(&dest, &src) {
            if super::is_managed_worktree_path(platform, &src)
                || super::is_managed_worktree_path(platform, &dest)
            {
                push_unique(&mut mounts.inner_writable_dirs, (dest, src));
            }
        } else if sensitive.contains_dir(&dest, &src) {
            push_unique(&mut mounts.inner_writable_dirs, (dest, src));
        } else {
            push_unique(&mut mounts.outer_writable_dirs, (dest, src));
        }
    }
    for (dest, src) in inputs.output_dirs {
        if is_inside_product_home(&dest, &src) {
            if is_strict_child_of_product_home(&dest, &src) {
                push_unique(&mut mounts.inner_writable_dirs, (dest, src));
            }
        } else if sensitive.contains_dir(&dest, &src) {
            push_unique(&mut mounts.inner_writable_dirs, (dest, src));
        } else {
            push_unique(&mut mounts.outer_writable_dirs, (dest, src));
        }
    }
    let temp_entry = inputs.temp_entry;
    if sensitive.contains_dir(&temp_entry.0, &temp_entry.1) {
        push_unique(&mut mounts.inner_writable_dirs, temp_entry);
    } else {
        push_unique(&mut mounts.outer_writable_dirs, temp_entry);
    }
    for entry in inputs.toolchain_dirs {
        push_unique(&mut mounts.inner_read_only_dirs, entry);
    }
    for entry in inputs.resolved_grants.read_dirs {
        push_unique(&mut mounts.inner_read_only_dirs, entry);
    }
    for entry in inputs.resolved_grants.read_files {
        push_unique(&mut mounts.inner_read_only_files, entry);
    }
    for (dest, src) in inputs.resolved_grants.write_dirs {
        if sensitive.contains_dir(&dest, &src) {
            push_unique(&mut mounts.inner_writable_dirs, (dest, src));
        } else {
            push_unique(&mut mounts.outer_writable_dirs, (dest, src));
        }
    }
    for (dest, src) in inputs.resolved_grants.write_files {
        if sensitive.contains_file(&dest, &src) {
            push_unique(&mut mounts.inner_writable_files, (dest, src));
        } else {
            push_unique(&mut mounts.outer_writable_files, (dest, src));
        }
    }
    mounts
        .outer_writable_dirs
        .sort_by_key(|(path, _)| path.components().count());
    mounts
        .inner_read_only_dirs
        .sort_by_key(|(path, _)| path.components().count());
    mounts
        .inner_writable_dirs
        .sort_by_key(|(path, _)| path.components().count());
    mounts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_platform::ShellStatus;

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_test_dir(tag: &str) -> TempDirGuard {
        let base =
            normalize_policy_path(&std::fs::canonicalize(std::env::temp_dir()).unwrap()).join(
                format!("dim-sandbox-policy-{tag}-{}", uuid::Uuid::new_v4().simple()),
            );
        std::fs::create_dir_all(&base).unwrap();
        TempDirGuard(base)
    }

    fn test_platform(home: &Path, product_home: &Path) -> HostPlatform {
        let mut platform = HostPlatform::current(ShellStatus::Unavailable {
            code: "test",
            reason: String::new(),
        })
        .unwrap();
        platform.home = home.to_path_buf();
        platform.product_home = Some(product_home.to_path_buf());
        platform.env = vec![
            (OsString::from("HOME"), home.as_os_str().to_os_string()),
            (
                OsString::from("DIMCODE_HOME"),
                product_home.as_os_str().to_os_string(),
            ),
        ];
        platform
    }

    #[test]
    fn windows_path_helpers_strip_verbatim_and_match_case_insensitively() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Work\dir")),
            PathBuf::from(r"C:\Work\dir")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Work\dir")),
            PathBuf::from(r"C:\Work\dir")
        );

        assert_eq!(
            normalize_path_key(Path::new(r"\\?\C:/Work/Dir/")),
            r"c:\work\dir"
        );
        assert_eq!(normalize_path_key(Path::new(r"C:\")), r"c:\");

        assert!(path_key_starts_with(r"c:\work\sub", r"c:\work"));
        assert!(path_key_starts_with(r"c:\work", r"c:\work"));
        assert!(path_key_starts_with(r"c:\work", r"c:\"));
        assert!(!path_key_starts_with(r"c:\work2", r"c:\work"));
    }

    #[tokio::test]
    async fn compact_sensitive_denylist_keeps_credentials_and_exempts_workspace() {
        let root = temp_test_dir("denylist");
        let home = root.0.join("home");
        let product_home = root.0.join("product-home");
        let xdg_config = root.0.join("xdg");
        let docker_config = root.0.join("docker");
        let ssh_dir = home.join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::create_dir_all(&product_home).unwrap();
        std::fs::create_dir_all(&xdg_config).unwrap();
        std::fs::create_dir_all(&docker_config).unwrap();

        let platform = test_platform(&home, &product_home);
        let env = vec![
            (OsString::from("HOME"), home.as_os_str().to_os_string()),
            (
                OsString::from("USERPROFILE"),
                home.as_os_str().to_os_string(),
            ),
            (
                OsString::from("XDG_CONFIG_HOME"),
                xdg_config.as_os_str().to_os_string(),
            ),
            (
                OsString::from("DOCKER_CONFIG"),
                docker_config.as_os_str().to_os_string(),
            ),
        ];
        let product_homes = vec![normalize_policy_path(&product_home)];
        let workspaces = vec![
            (
                normalize_policy_path(&ssh_dir),
                normalize_policy_path(&ssh_dir),
            ),
            (
                normalize_policy_path(&product_home),
                normalize_policy_path(&product_home),
            ),
        ];

        let denylist =
            compact_sensitive_denylist(&platform, &env, &workspaces, &product_homes).await;

        assert!(
            !denylist.dirs.iter().any(|dir| path_eq(dir, &ssh_dir)),
            "exact non-product workspace should be exempted from denylist"
        );
        assert!(
            denylist.dirs.iter().any(|dir| path_eq(dir, &product_home)),
            "product home must remain denied even when passed as a workspace"
        );
        assert!(
            denylist
                .dirs
                .iter()
                .any(|dir| path_eq(dir, &home.join(".aws")))
        );
        assert!(
            denylist
                .dirs
                .iter()
                .any(|dir| path_eq(dir, &xdg_config.join("gh")))
        );
        assert!(
            denylist
                .dirs
                .iter()
                .any(|dir| path_eq(dir, &xdg_config.join("gcloud")))
        );
        assert!(
            denylist
                .files
                .iter()
                .any(|file| path_eq(file, &home.join(".netrc")))
        );
        assert!(
            denylist
                .files
                .iter()
                .any(|file| path_eq(file, &home.join(".cargo").join("credentials.toml")))
        );
        assert!(
            denylist
                .files
                .iter()
                .any(|file| path_eq(file, &docker_config.join("config.json")))
        );
    }

    #[tokio::test]
    async fn resolve_sandbox_grants_enforces_allow_missing_and_protected_product_home() {
        let root = temp_test_dir("grants");
        let home = root.0.join("home");
        let product_home = root.0.join("product-home");
        let existing_dir = root.0.join("existing-dir");
        let existing_file = root.0.join("existing.txt");
        let missing_dir = root.0.join("missing-dir");
        let missing_file = root.0.join("missing.txt");
        let product_file = product_home.join("config.toml");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&product_home).unwrap();
        std::fs::create_dir_all(&existing_dir).unwrap();
        std::fs::write(&existing_file, "ok").unwrap();
        std::fs::write(&product_file, "secret").unwrap();

        let platform = test_platform(&home, &product_home);
        let grants = vec![
            SandboxGrant {
                path: existing_dir.to_string_lossy().into_owned(),
                kind: GrantKind::Dir,
                mode: GrantMode::Read,
            },
            SandboxGrant {
                path: existing_file.to_string_lossy().into_owned(),
                kind: GrantKind::File,
                mode: GrantMode::Write,
            },
            SandboxGrant {
                path: missing_dir.to_string_lossy().into_owned(),
                kind: GrantKind::Dir,
                mode: GrantMode::Write,
            },
            SandboxGrant {
                path: missing_file.to_string_lossy().into_owned(),
                kind: GrantKind::File,
                mode: GrantMode::Read,
            },
            SandboxGrant {
                path: product_file.to_string_lossy().into_owned(),
                kind: GrantKind::File,
                mode: GrantMode::Write,
            },
            SandboxGrant {
                path: product_file.to_string_lossy().into_owned(),
                kind: GrantKind::File,
                mode: GrantMode::Read,
            },
        ];

        let strict_existing = resolve_sandbox_grants(&platform, &grants, false).await;
        assert_eq!(strict_existing.read_dirs.len(), 1);
        assert_eq!(strict_existing.write_files.len(), 1);
        assert!(strict_existing.write_dirs.is_empty());
        assert_eq!(strict_existing.read_files.len(), 1);
        assert!(path_eq(&strict_existing.read_files[0].0, &product_file));

        let with_missing = resolve_sandbox_grants(&platform, &grants, true).await;
        assert_eq!(with_missing.read_dirs.len(), 1);
        assert_eq!(with_missing.write_dirs.len(), 1);
        assert!(path_eq(&with_missing.write_dirs[0].0, &missing_dir));
        assert_eq!(with_missing.write_files.len(), 1);
        assert!(path_eq(&with_missing.write_files[0].0, &existing_file));
        assert_eq!(with_missing.read_files.len(), 2);
    }

    #[test]
    fn partition_model_a_mounts_separates_product_home_sensitive_and_outer_targets() {
        let root = temp_test_dir("partition");
        let home = root.0.join("home");
        let product_home = root.0.join("product-home");
        let worktree = product_home.join("worktrees").join("wt-1");
        let product_output = product_home.join("outputs").join("run-1");
        let regular_workspace = root.0.join("workspace");
        let sensitive_dir = home.join(".aws");
        let sensitive_sub = sensitive_dir.join("profiles");
        let sensitive_file = home.join(".netrc");
        let outer_file = root.0.join("notes.txt");
        let toolchain_dir = root.0.join("toolchain");
        let temp_dir = root.0.join("tmp");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&product_output).unwrap();
        std::fs::create_dir_all(&regular_workspace).unwrap();

        let platform = test_platform(&home, &product_home);
        let product_homes = vec![normalize_policy_path(&product_home)];
        let sensitive = SensitiveDenylist {
            dirs: vec![
                normalize_policy_path(&product_home),
                normalize_policy_path(&sensitive_dir),
            ],
            files: vec![normalize_policy_path(&sensitive_file)],
        };

        let mounts = partition_model_a_mounts(
            &platform,
            &product_homes,
            &sensitive,
            ModelAPartitionInputs {
                workspace_dirs: vec![
                    (regular_workspace.clone(), regular_workspace.clone()),
                    (product_home.clone(), product_home.clone()),
                    (worktree.clone(), worktree.clone()),
                ],
                output_dirs: vec![
                    (product_home.clone(), product_home.clone()),
                    (product_output.clone(), product_output.clone()),
                ],
                temp_entry: (temp_dir.clone(), temp_dir.clone()),
                toolchain_dirs: vec![(toolchain_dir.clone(), toolchain_dir.clone())],
                resolved_grants: ResolvedGrants {
                    read_dirs: Vec::new(),
                    read_files: Vec::new(),
                    write_dirs: vec![(sensitive_sub.clone(), sensitive_sub.clone())],
                    write_files: vec![
                        (sensitive_file.clone(), sensitive_file.clone()),
                        (outer_file.clone(), outer_file.clone()),
                    ],
                },
            },
        );

        assert!(
            mounts
                .outer_writable_dirs
                .iter()
                .any(|(dest, _)| path_eq(dest, &regular_workspace))
        );
        assert!(
            mounts
                .outer_writable_dirs
                .iter()
                .any(|(dest, _)| path_eq(dest, &temp_dir))
        );
        assert!(
            !mounts
                .outer_writable_dirs
                .iter()
                .chain(&mounts.inner_writable_dirs)
                .any(|(dest, _)| path_eq(dest, &product_home))
        );
        assert!(
            mounts
                .inner_writable_dirs
                .iter()
                .any(|(dest, _)| path_eq(dest, &worktree))
        );
        assert!(
            mounts
                .inner_writable_dirs
                .iter()
                .any(|(dest, _)| path_eq(dest, &product_output))
        );
        assert!(
            mounts
                .inner_writable_dirs
                .iter()
                .any(|(dest, _)| path_eq(dest, &sensitive_sub))
        );
        assert_eq!(
            mounts.inner_writable_files,
            vec![(sensitive_file.clone(), sensitive_file)]
        );
        assert_eq!(
            mounts.outer_writable_files,
            vec![(outer_file.clone(), outer_file)]
        );
        assert_eq!(
            mounts.inner_read_only_dirs,
            vec![(toolchain_dir.clone(), toolchain_dir)]
        );
    }

    #[test]
    fn active_embedded_policy_matches_build_inputs() {
        assert_eq!(policy_manifest::POLICY_FILE_ENV, "DIM_SANDBOX_POLICY_FILE");
        assert_eq!(
            policy_manifest::POLICY_OVERLAY_ENV,
            "DIM_SANDBOX_POLICY_OVERLAY"
        );

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (default_base, default_overlay) =
            policy_manifest::resolve_policy_sources(manifest_dir, Some("  "), None);
        assert_eq!(
            default_base,
            manifest_dir.join(policy_manifest::DEFAULT_POLICY_REL_PATH)
        );
        assert!(default_overlay.is_none());

        let (base_path, overlay_path) = policy_manifest::resolve_policy_sources(
            manifest_dir,
            option_env!("DIM_SANDBOX_POLICY_FILE"),
            option_env!("DIM_SANDBOX_POLICY_OVERLAY"),
        );
        let active = policy_manifest::load_and_merge(&base_path, overlay_path.as_deref()).unwrap();

        #[cfg(target_os = "macos")]
        let (expected_roots, expected_env, os_scope) = (
            &active.platform_roots.macos[..],
            policy_manifest::combine_unique(&[
                &active.environment.shared,
                &active.environment.unix,
                &active.environment.macos,
            ]),
            Some(&active.sensitive.macos),
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        let (expected_roots, expected_env, os_scope) = (
            &active.platform_roots.linux[..],
            policy_manifest::combine_unique(&[
                &active.environment.shared,
                &active.environment.unix,
                &active.environment.linux,
            ]),
            Some(&active.sensitive.linux),
        );
        #[cfg(windows)]
        let (expected_roots, expected_env, os_scope) = (
            &active.platform_roots.windows[..],
            policy_manifest::combine_unique(&[
                &active.environment.shared,
                &active.environment.windows,
            ]),
            Some(&active.sensitive.windows),
        );
        #[cfg(all(not(unix), not(windows)))]
        let (expected_roots, expected_env, os_scope) = (
            &[][..],
            active.environment.shared.clone(),
            None::<&policy_manifest::SensitiveScope>,
        );

        let actual_roots: Vec<String> = PLATFORM_ROOTS.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(actual_roots, expected_roots);

        let actual_env: Vec<String> = ENVIRONMENT.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(actual_env, expected_env);

        let expected_home_dirs = match os_scope {
            Some(os) => policy_manifest::combine_unique(&[
                &active.sensitive.shared.home_dirs,
                &os.home_dirs,
            ]),
            None => active.sensitive.shared.home_dirs.clone(),
        };
        let actual_home_dirs: Vec<Vec<String>> = SENSITIVE_HOME_DIRS
            .iter()
            .map(|segments| segments.iter().map(|s| (*s).to_owned()).collect())
            .collect();
        assert_eq!(actual_home_dirs, expected_home_dirs);

        let expected_home_files = match os_scope {
            Some(os) => policy_manifest::combine_unique(&[
                &active.sensitive.shared.home_files,
                &os.home_files,
            ]),
            None => active.sensitive.shared.home_files.clone(),
        };
        let actual_home_files: Vec<Vec<String>> = SENSITIVE_HOME_FILES
            .iter()
            .map(|segments| segments.iter().map(|s| (*s).to_owned()).collect())
            .collect();
        assert_eq!(actual_home_files, expected_home_files);

        let expected_env_dirs = match os_scope {
            Some(os) => {
                policy_manifest::combine_unique(&[&active.sensitive.shared.env_dirs, &os.env_dirs])
            }
            None => active.sensitive.shared.env_dirs.clone(),
        };
        let actual_env_dirs: Vec<policy_manifest::EnvPathRuleInput> = SENSITIVE_ENV_DIRS
            .iter()
            .map(|rule| policy_manifest::EnvPathRuleInput {
                env: rule.env.to_owned(),
                path: rule.path.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect();
        assert_eq!(actual_env_dirs, expected_env_dirs);

        let expected_env_files = match os_scope {
            Some(os) => policy_manifest::combine_unique(&[
                &active.sensitive.shared.env_files,
                &os.env_files,
            ]),
            None => active.sensitive.shared.env_files.clone(),
        };
        let actual_env_files: Vec<policy_manifest::EnvPathRuleInput> = SENSITIVE_ENV_FILES
            .iter()
            .map(|rule| policy_manifest::EnvPathRuleInput {
                env: rule.env.to_owned(),
                path: rule.path.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect();
        assert_eq!(actual_env_files, expected_env_files);
    }

    #[test]
    fn committed_default_manifest_pins_all_os_lists() {
        let to_paths = |items: &[&[&str]]| -> Vec<Vec<String>> {
            items
                .iter()
                .map(|segments| segments.iter().map(|s| (*s).to_owned()).collect())
                .collect()
        };
        let to_rules = |items: &[(&str, &[&str])]| -> Vec<policy_manifest::EnvPathRuleInput> {
            items
                .iter()
                .map(|(env, path)| policy_manifest::EnvPathRuleInput {
                    env: (*env).to_owned(),
                    path: path.iter().map(|s| (*s).to_owned()).collect(),
                })
                .collect()
        };
        let to_strings =
            |items: &[&str]| -> Vec<String> { items.iter().map(|s| (*s).to_owned()).collect() };

        let manifest_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(policy_manifest::DEFAULT_POLICY_REL_PATH);
        let manifest = policy_manifest::load_and_merge(&manifest_path, None).unwrap();

        assert_eq!(
            manifest.platform_roots.macos,
            to_strings(&[
                "/System",
                "/usr",
                "/bin",
                "/sbin",
                "/Library/Apple",
                "/private/etc",
                "/etc",
                "/var/select",
            ])
        );
        assert_eq!(
            manifest.platform_roots.linux,
            to_strings(&["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"])
        );
        assert!(manifest.platform_roots.windows.is_empty());

        assert_eq!(
            manifest.environment.shared,
            to_strings(&[
                "PATH",
                "HOME",
                "LANG",
                "LC_ALL",
                "LC_CTYPE",
                "LC_COLLATE",
                "LC_MESSAGES",
                "LC_MONETARY",
                "LC_NUMERIC",
                "LC_TIME",
                "TERM",
                "NO_COLOR",
                "PAGER",
                "GIT_PAGER",
                "GH_PAGER",
                "DIMCODE_HOME",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "GOPATH",
                "GOROOT",
                "GOMODCACHE",
                "GOCACHE",
                "VIRTUAL_ENV",
                "CONDA_PREFIX",
                "UV_CACHE_DIR",
                "NVM_DIR",
                "FNM_DIR",
                "VOLTA_HOME",
                "PNPM_HOME",
                "BUN_INSTALL",
                "JAVA_HOME",
                "ANDROID_HOME",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "NO_PROXY",
                "http_proxy",
                "https_proxy",
                "all_proxy",
                "no_proxy",
            ])
        );
        assert_eq!(
            manifest.environment.unix,
            to_strings(&[
                "USER",
                "LOGNAME",
                "SHELL",
                "TMPDIR",
                "TZ",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
            ])
        );
        assert_eq!(
            manifest.environment.macos,
            to_strings(&["DEVELOPER_DIR", "SDKROOT"])
        );
        assert!(manifest.environment.linux.is_empty());
        assert_eq!(
            manifest.environment.windows,
            to_strings(&[
                "SystemRoot",
                "WINDIR",
                "SystemDrive",
                "ComSpec",
                "PATHEXT",
                "TEMP",
                "TMP",
                "USERPROFILE",
                "HOMEDRIVE",
                "HOMEPATH",
                "APPDATA",
                "LOCALAPPDATA",
                "ProgramData",
                "ProgramFiles",
                "ProgramFiles(x86)",
                "CommonProgramFiles",
                "CommonProgramFiles(x86)",
                "OS",
                "NUMBER_OF_PROCESSORS",
                "PROCESSOR_ARCHITECTURE",
            ])
        );

        assert_eq!(
            manifest.sensitive.shared.home_dirs,
            to_paths(&[
                &[".ssh"],
                &[".aws"],
                &[".gnupg"],
                &[".kube"],
                &[".azure"],
                &[".terraform.d"],
                &[".config", "gh"],
                &[".config", "gcloud"],
            ])
        );
        assert_eq!(
            manifest.sensitive.shared.home_files,
            to_paths(&[
                &[".netrc"],
                &[".git-credentials"],
                &[".npmrc"],
                &[".cargo", "credentials.toml"],
                &[".cargo", "credentials"],
                &[".pypirc"],
                &[".docker", "config.json"],
                &[".terraformrc"],
            ])
        );
        assert_eq!(
            manifest.sensitive.shared.env_dirs,
            to_rules(&[
                ("XDG_CONFIG_HOME", &["gh"]),
                ("XDG_CONFIG_HOME", &["gcloud"]),
            ])
        );
        assert_eq!(
            manifest.sensitive.shared.env_files,
            to_rules(&[("DOCKER_CONFIG", &["config.json"])])
        );

        assert_eq!(
            manifest.sensitive.macos.home_dirs,
            to_paths(&[
                &["Library", "Keychains"],
                &["Library", "Safari"],
                &["Library", "Application Support", "Google", "Chrome"],
                &["Library", "Application Support", "Chromium"],
                &["Library", "Application Support", "BraveSoftware"],
                &["Library", "Application Support", "Arc"],
                &["Library", "Application Support", "Firefox"],
            ])
        );
        assert!(manifest.sensitive.macos.home_files.is_empty());
        assert!(manifest.sensitive.macos.env_dirs.is_empty());
        assert!(manifest.sensitive.macos.env_files.is_empty());

        assert_eq!(
            manifest.sensitive.linux.home_dirs,
            to_paths(&[
                &[".local", "share", "keyrings"],
                &[".mozilla", "firefox"],
                &[".config", "google-chrome"],
                &[".config", "chromium"],
                &[".config", "BraveSoftware"],
            ])
        );
        assert!(manifest.sensitive.linux.home_files.is_empty());
        assert_eq!(
            manifest.sensitive.linux.env_dirs,
            to_rules(&[
                ("XDG_CONFIG_HOME", &["google-chrome"]),
                ("XDG_CONFIG_HOME", &["chromium"]),
                ("XDG_CONFIG_HOME", &["BraveSoftware"]),
            ])
        );
        assert!(manifest.sensitive.linux.env_files.is_empty());

        assert_eq!(
            manifest.sensitive.windows.home_dirs,
            to_paths(&[
                &["AppData", "Local", "Google", "Chrome", "User Data"],
                &["AppData", "Local", "Microsoft", "Edge", "User Data"],
                &[
                    "AppData",
                    "Local",
                    "BraveSoftware",
                    "Brave-Browser",
                    "User Data"
                ],
                &["AppData", "Local", "Chromium", "User Data"],
                &["AppData", "Local", "Vivaldi", "User Data"],
                &["AppData", "Roaming", "Mozilla", "Firefox"],
                &["AppData", "Roaming", "Opera Software"],
                &["AppData", "Roaming", "GitHub CLI"],
                &["AppData", "Roaming", "gcloud"],
            ])
        );
        assert!(manifest.sensitive.windows.home_files.is_empty());
        assert_eq!(
            manifest.sensitive.windows.env_dirs,
            to_rules(&[
                ("LOCALAPPDATA", &["Google", "Chrome", "User Data"]),
                ("LOCALAPPDATA", &["Microsoft", "Edge", "User Data"]),
                (
                    "LOCALAPPDATA",
                    &["BraveSoftware", "Brave-Browser", "User Data"],
                ),
                ("LOCALAPPDATA", &["Chromium", "User Data"]),
                ("LOCALAPPDATA", &["Vivaldi", "User Data"]),
                ("APPDATA", &["Mozilla", "Firefox"]),
                ("APPDATA", &["Opera Software"]),
                ("APPDATA", &["GitHub CLI"]),
                ("APPDATA", &["gcloud"]),
            ])
        );
        assert!(manifest.sensitive.windows.env_files.is_empty());

        assert!(
            !manifest
                .sensitive
                .shared
                .home_dirs
                .iter()
                .any(|segments| segments == &[".dimcode"])
        );

        let rendered = policy_manifest::render_rust(&manifest);
        assert!(rendered.contains("pub(super) const PLATFORM_ROOTS"));
        assert!(rendered.contains("pub(super) const ENVIRONMENT"));
        assert!(rendered.contains("const SENSITIVE_HOME_DIRS"));
    }

    #[test]
    fn policy_overlay_and_file_override_merge_and_deduplicate() {
        let root = temp_test_dir("policy-override");
        let base_file = root.0.join("custom-base.json");
        let overlay_file = root.0.join("overlay.json");

        std::fs::write(
            &base_file,
            r#"{
              "sensitive": {
                "shared": {
                  "home_dirs": [[".ssh"]],
                  "home_files": [[".netrc"]],
                  "env_dirs": [],
                  "env_files": []
                },
                "macos": {},
                "linux": {},
                "windows": {}
              },
              "environment": {
                "shared": ["PATH", "HOME"]
              },
              "platform_roots": {
                "macos": ["/usr"],
                "linux": ["/usr"],
                "windows": ["C:\\Windows"]
              }
            }"#,
        )
        .unwrap();

        std::fs::write(
            &overlay_file,
            r#"{
              "sensitive": {
                "shared": {
                  "home_dirs": [[".ssh"], [".corp-sso"]],
                  "env_files": [
                    { "env": "AWS_SHARED_CREDENTIALS_FILE", "path": [] },
                    { "env": "CARGO_HOME", "path": ["credentials.toml"] }
                  ]
                }
              },
              "environment": {
                "shared": ["PATH", "CORP_CA_BUNDLE"],
                "windows": ["CORP_WIN_TOOL"]
              },
              "platform_roots": {
                "linux": ["/usr", "/opt/corp"],
                "windows": ["\\\\corp-fs\\shared"]
              }
            }"#,
        )
        .unwrap();

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (resolved_base, resolved_overlay) = policy_manifest::resolve_policy_sources(
            manifest_dir,
            Some(base_file.to_str().unwrap()),
            Some(overlay_file.to_str().unwrap()),
        );
        assert_eq!(resolved_base, base_file);
        assert_eq!(resolved_overlay.as_deref(), Some(overlay_file.as_path()));

        let (rel_base, rel_overlay) = policy_manifest::resolve_policy_sources(
            manifest_dir,
            Some("custom/base.json"),
            Some("custom/overlay.json"),
        );
        let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
        assert_eq!(rel_base, workspace_root.join("custom/base.json"));
        assert_eq!(
            rel_overlay,
            Some(workspace_root.join("custom/overlay.json"))
        );

        let merged =
            policy_manifest::load_and_merge(&resolved_base, resolved_overlay.as_deref()).unwrap();
        assert_eq!(
            merged.sensitive.shared.home_dirs,
            vec![vec![".ssh".to_owned()], vec![".corp-sso".to_owned()]]
        );
        assert_eq!(merged.sensitive.shared.env_files.len(), 2);
        assert!(merged.sensitive.shared.env_files[0].path.is_empty());
        assert_eq!(
            merged.environment.shared,
            vec!["PATH", "HOME", "CORP_CA_BUNDLE"]
        );
        assert_eq!(merged.environment.windows, vec!["CORP_WIN_TOOL"]);
        assert_eq!(merged.platform_roots.linux, vec!["/usr", "/opt/corp"]);
        assert_eq!(
            merged.platform_roots.windows,
            vec![r"C:\Windows", r"\\corp-fs\shared"]
        );

        let rendered = policy_manifest::render_rust(&merged);
        assert!(rendered.contains("CORP_CA_BUNDLE"));
        assert!(rendered.contains("AWS_SHARED_CREDENTIALS_FILE"));
        assert!(rendered.contains(".corp-sso"));
    }

    #[test]
    fn policy_manifest_rejects_malformed_or_unsafe_entries() {
        let base_valid = |patch: &str| {
            format!(
                r#"{{
                  "sensitive": {{
                    "shared": {{}},
                    "macos": {{}},
                    "linux": {{}},
                    "windows": {{}}
                  }},
                  "environment": {{}},
                  "platform_roots": {{}},
                  {patch}
                }}"#
            )
        };

        assert!(policy_manifest::parse_manifest("{not json").is_err());
        assert!(policy_manifest::parse_manifest(&base_valid(r#""extra": 1"#)).is_err());
        assert!(policy_manifest::parse_overlay(r#"{ "unknown_section": {} }"#).is_err());

        let invalid_overlays = [
            r#"{ "sensitive": { "shared": { "home_dirs": [[]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_files": [[]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [[".."]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [["."]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [["a/b"]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [["a\\b"]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [["a\u0000b"]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [["C:foo"]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [["Example", "D:Reports"]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_files": [["Example", "D:secret.txt"]] } } }"#,
            r#"{ "sensitive": { "shared": { "home_dirs": [[".ssh"], [".ssh"]] } } }"#,
            r#"{ "sensitive": { "shared": { "env_dirs": [{ "env": "", "path": ["a"] }] } } }"#,
            concat!(
                r#"{ "sensitive": { "shared": { "env_dirs": "#,
                r#"[{ "env": "APPDATA", "path": ["Example", "D:Reports"] }] } } }"#,
            ),
            r#"{ "sensitive": { "shared": { "env_files": [{ "env": "A=B", "path": [] }] } } }"#,
            concat!(
                r#"{ "sensitive": { "shared": { "env_files": "#,
                r#"[{ "env": "DOCKER_CONFIG", "path": ["sub", "D:config.json"] }] } } }"#,
            ),
            r#"{ "environment": { "shared": [""] } }"#,
            r#"{ "environment": { "shared": ["BAD NAME"] } }"#,
            r#"{ "environment": { "shared": ["A=B"] } }"#,
            r#"{ "environment": { "shared": ["PATH", "PATH"] } }"#,
            r#"{ "platform_roots": { "macos": ["/"] } }"#,
            r#"{ "platform_roots": { "macos": ["usr"] } }"#,
            r#"{ "platform_roots": { "macos": ["/usr/"] } }"#,
            r#"{ "platform_roots": { "linux": ["/usr//bin"] } }"#,
            r#"{ "platform_roots": { "linux": ["/usr/../etc"] } }"#,
            r#"{ "platform_roots": { "linux": ["/usr", "/usr"] } }"#,
            r#"{ "platform_roots": { "windows": ["Windows"] } }"#,
            r#"{ "platform_roots": { "windows": ["C:/Windows"] } }"#,
            r#"{ "platform_roots": { "windows": ["C:\\Windows\\"] } }"#,
            r#"{ "platform_roots": { "windows": ["C:\\..\\Windows"] } }"#,
            r#"{ "platform_roots": { "windows": ["\\\\server"] } }"#,
        ];

        for case in invalid_overlays {
            assert!(
                policy_manifest::parse_overlay(case).is_err(),
                "expected invalid overlay to fail: {case}"
            );
        }
    }
}

#[cfg(test)]
#[path = "../../build/sandbox_policy.rs"]
mod policy_manifest;
