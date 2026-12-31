use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

pub(crate) const HELPER_CHUNK_COUNT_ENV: &str = "DIM_MXC_HELPER_CHUNKS";
pub(crate) const HELPER_CHUNK_PREFIX_ENV: &str = "DIM_MXC_HELPER_CHUNK_";
const HELPER_CHUNK_BYTES: usize = 4096;
const HELPER_PAYLOAD_MAX_BYTES: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DirectoryMatch {
    Same,
    Different,
    Unknown,
}

pub(crate) struct VolumeEntry {
    pub(crate) path: PathBuf,
    pub(crate) is_symlink: bool,
}

pub(crate) trait VolumeOps {
    fn try_exists(&self, path: &Path) -> io::Result<bool>;
    fn is_regular_file_symlink_meta(&self, path: &Path) -> io::Result<Option<bool>>;
    fn compare_directories(&self, left: &Path, right: &Path) -> DirectoryMatch;
    fn read_dir_entries(&self, path: &Path) -> io::Result<Vec<VolumeEntry>>;
    fn canonicalize_link_target(&self, path: &Path) -> io::Result<(PathBuf, bool)>;
    fn is_inaccessible_volume(&self, error: &io::Error) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanInputs {
    pub(crate) strict: bool,
    pub(crate) network: bool,
    pub(crate) writable_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) writable_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) read_only_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) read_only_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) denied_dirs: Vec<PathBuf>,
    pub(crate) denied_files: Vec<PathBuf>,
    pub(crate) inner_read_only_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) inner_read_only_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) inner_writable_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) inner_writable_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) product_homes: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MxcTranslatedPolicy {
    pub(crate) readwrite_paths: Vec<String>,
    pub(crate) readonly_paths: Vec<String>,
    pub(crate) denied_paths: Vec<String>,
    pub(crate) network_allow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MxcLaunchPayload {
    pub(crate) command: String,
    pub(crate) working_directory: String,
    pub(crate) environment: Vec<(String, String)>,
    pub(crate) readwrite_paths: Vec<String>,
    pub(crate) readonly_paths: Vec<String>,
    pub(crate) denied_paths: Vec<String>,
    pub(crate) network_allow: bool,
}

pub(crate) fn normalize_windows_policy_path(path: &Path) -> Result<String, String> {
    let raw = path
        .to_str()
        .ok_or_else(|| "MXC requires UTF-8 filesystem policy paths".to_owned())?;
    normalize_windows_policy_str(raw)
}

pub(crate) fn normalize_windows_policy_str(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err("MXC policy path must be non-empty and NUL-free".to_owned());
    }
    let replaced = raw.replace('/', "\\");
    let stripped = if let Some(rest) = strip_prefix_ascii_ci(&replaced, r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = replaced.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            rest.to_owned()
        } else {
            replaced
        }
    } else {
        replaced
    };
    let bytes = stripped.as_bytes();
    let is_drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    let is_unc = stripped.starts_with(r"\\") && stripped.len() > 2;
    if !is_drive && !is_unc {
        return Err(format!("MXC policy path must be absolute: {raw}"));
    }
    if is_drive {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let tail = stripped[3..].trim_end_matches('\\');
        if tail.is_empty() {
            Ok(format!("{drive}:\\"))
        } else {
            Ok(format!("{drive}:\\{tail}"))
        }
    } else {
        let trimmed = stripped.trim_end_matches('\\');
        Ok(trimmed.to_owned())
    }
}

fn strip_prefix_ascii_ci<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    if value.len() < prefix.len() || !value.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = value.split_at(prefix.len());
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

pub(crate) fn windows_path_key(path: &str) -> String {
    let lower = path.replace('/', "\\").to_ascii_lowercase();
    if is_windows_drive_root(&lower) {
        lower
    } else {
        lower.trim_end_matches('\\').to_owned()
    }
}

fn is_windows_drive_root(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

pub(crate) fn is_windows_volume_root(path: &str) -> bool {
    let normalized = path.replace('/', "\\");
    if is_windows_drive_root(&normalized) {
        return true;
    }
    if let Some(rest) = normalized.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|part| !part.is_empty());
        let server = parts.next();
        let share = parts.next();
        let extra = parts.next();
        return server.is_some() && share.is_some() && extra.is_none();
    }
    false
}

pub(crate) fn windows_path_parent(path: &str) -> Option<String> {
    let normalized = path.replace('/', "\\");
    if is_windows_volume_root(&normalized) {
        return None;
    }
    let trimmed = normalized.trim_end_matches('\\');
    let slash = trimmed.rfind('\\')?;
    let bytes = trimmed.as_bytes();
    if slash == 2 && bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{}:\\", bytes[0] as char));
    }
    if trimmed.starts_with(r"\\") && slash <= 1 {
        return None;
    }
    Some(trimmed[..slash].to_owned())
}

pub(crate) fn windows_path_starts_with(path: &str, prefix: &str) -> bool {
    let path_key = windows_path_key(path);
    let prefix_key = windows_path_key(prefix);
    if path_key == prefix_key {
        return true;
    }
    if prefix_key.ends_with('\\') {
        path_key.starts_with(&prefix_key)
    } else {
        path_key
            .strip_prefix(&prefix_key)
            .is_some_and(|rest| rest.starts_with('\\'))
    }
}

fn insert_normalized(map: &mut BTreeMap<String, String>, path: &Path) -> Result<(), String> {
    let normalized = normalize_windows_policy_path(path)?;
    let key = windows_path_key(&normalized);
    map.entry(key).or_insert(normalized);
    Ok(())
}

fn insert_pair(
    map: &mut BTreeMap<String, String>,
    pair: &(PathBuf, PathBuf),
) -> Result<(), String> {
    insert_normalized(map, &pair.0)?;
    insert_normalized(map, &pair.1)?;
    Ok(())
}

pub(crate) fn translate_policy(
    plan: &PlanInputs,
    volume_roots: &[PathBuf],
    implicit_read_roots: &[PathBuf],
    platform_read_roots: &[PathBuf],
    ops: &dyn VolumeOps,
) -> Result<MxcTranslatedPolicy, String> {
    let mut protected = BTreeSet::new();
    for path in &plan.product_homes {
        if let Ok(normalized) = normalize_windows_policy_path(path) {
            protected.insert(windows_path_key(&normalized));
        }
    }

    let mut write_map = BTreeMap::new();
    for pair in plan
        .writable_dirs
        .iter()
        .chain(&plan.writable_files)
        .chain(&plan.inner_writable_dirs)
        .chain(&plan.inner_writable_files)
    {
        insert_pair(&mut write_map, pair)?;
    }

    let mut read_map = BTreeMap::new();
    if !plan.strict {
        for root in implicit_read_roots {
            insert_normalized(&mut read_map, root)?;
        }
    }
    for root in platform_read_roots {
        insert_normalized(&mut read_map, root)?;
    }
    for pair in plan
        .read_only_dirs
        .iter()
        .chain(&plan.read_only_files)
        .chain(&plan.inner_read_only_dirs)
        .chain(&plan.inner_read_only_files)
    {
        insert_pair(&mut read_map, pair)?;
    }

    let mut exact_inner_unmasked = BTreeSet::new();
    for pair in plan
        .inner_read_only_dirs
        .iter()
        .chain(&plan.inner_read_only_files)
        .chain(&plan.inner_writable_dirs)
        .chain(&plan.inner_writable_files)
    {
        for path in [&pair.0, &pair.1] {
            if let Ok(normalized) = normalize_windows_policy_path(path) {
                exact_inner_unmasked.insert(windows_path_key(&normalized));
            }
        }
    }

    let mut raw_deny = BTreeMap::new();
    if !plan.strict {
        for path in plan.denied_dirs.iter().chain(&plan.denied_files) {
            let normalized = normalize_windows_policy_path(path)?;
            let key = windows_path_key(&normalized);
            if exact_inner_unmasked.contains(&key) && !protected.contains(&key) {
                continue;
            }
            raw_deny.entry(key).or_insert(normalized);
        }
    }

    let mut deny_map = BTreeMap::new();
    let writable_values: Vec<String> = write_map.values().cloned().collect();
    for (_, path) in raw_deny {
        if let Some(effective) = resolve_effective_deny_path(&path, &writable_values, ops) {
            let key = windows_path_key(&effective);
            deny_map.entry(key).or_insert(effective);
        }
    }

    let mut volume_keys = BTreeSet::new();
    for root in volume_roots {
        if let Ok(normalized) = normalize_windows_policy_path(root) {
            volume_keys.insert(windows_path_key(&normalized));
        }
    }

    prune_unavailable_volume_roots(&mut write_map, &volume_keys, ops);
    prune_unavailable_volume_roots(&mut read_map, &volume_keys, ops);

    let mut write_map = expand_volume_roots(write_map, &volume_keys, &read_map, &deny_map, ops)?;

    for key in deny_map.keys() {
        write_map.remove(key);
        read_map.remove(key);
    }
    for key in write_map.keys() {
        read_map.remove(key);
    }

    let mut readwrite_paths: Vec<String> = write_map.into_values().collect();
    let mut readonly_paths: Vec<String> = read_map.into_values().collect();
    let mut denied_paths: Vec<String> = deny_map.into_values().collect();
    readwrite_paths.sort();
    readonly_paths.sort();
    denied_paths.sort();

    Ok(MxcTranslatedPolicy {
        readwrite_paths,
        readonly_paths,
        denied_paths,
        network_allow: plan.network,
    })
}

fn resolve_effective_deny_path(
    path: &str,
    writable_roots: &[String],
    ops: &dyn VolumeOps,
) -> Option<String> {
    if ops.try_exists(Path::new(path)).unwrap_or(true) {
        return Some(path.to_owned());
    }
    if let Some(parent) = windows_path_parent(path)
        && ops.try_exists(Path::new(&parent)).unwrap_or(true)
    {
        return Some(path.to_owned());
    }
    let under_writable = writable_roots
        .iter()
        .any(|root| windows_path_starts_with(path, root));
    if !under_writable {
        return None;
    }
    let mut current = path.to_owned();
    while let Some(parent) = windows_path_parent(&current) {
        if ops.try_exists(Path::new(&parent)).unwrap_or(true) {
            let current_key = windows_path_key(&current);
            if writable_roots
                .iter()
                .any(|root| windows_path_key(root) == current_key)
            {
                return None;
            }
            return Some(current);
        }
        current = parent;
    }
    None
}

fn prune_unavailable_volume_roots(
    paths: &mut BTreeMap<String, String>,
    volume_keys: &BTreeSet<String>,
    ops: &dyn VolumeOps,
) {
    paths.retain(|key, path| {
        if !volume_keys.contains(key) && !is_windows_volume_root(path) {
            return true;
        }
        match ops.read_dir_entries(Path::new(path)) {
            Ok(_) => true,
            Err(error) => {
                error.kind() == io::ErrorKind::PermissionDenied
                    || !ops.is_inaccessible_volume(&error)
            }
        }
    });
}

fn directory_candidates<'a>(
    paths: &'a BTreeMap<String, String>,
    ops: &dyn VolumeOps,
) -> Vec<&'a Path> {
    paths
        .values()
        .filter(
            |path| match ops.is_regular_file_symlink_meta(Path::new(path)) {
                Ok(Some(true)) => false,
                Ok(Some(false)) => true,
                Ok(None) => false,
                Err(_) => true,
            },
        )
        .map(Path::new)
        .collect()
}

fn matching_directory<'a>(
    path: &Path,
    directories: &[&'a Path],
    ops: &dyn VolumeOps,
) -> Result<Option<&'a Path>, &'a Path> {
    let mut unknown = None;
    for &directory in directories {
        match ops.compare_directories(path, directory) {
            DirectoryMatch::Same => return Ok(Some(directory)),
            DirectoryMatch::Different => {}
            DirectoryMatch::Unknown => {
                unknown.get_or_insert(directory);
            }
        }
    }
    unknown.map_or(Ok(None), Err)
}

fn expand_volume_roots(
    mut paths: BTreeMap<String, String>,
    volume_keys: &BTreeSet<String>,
    readonly: &BTreeMap<String, String>,
    denied: &BTreeMap<String, String>,
    ops: &dyn VolumeOps,
) -> Result<BTreeMap<String, String>, String> {
    let is_volume =
        |key: &String, path: &String| volume_keys.contains(key) || is_windows_volume_root(path);
    if !paths.iter().any(|(key, path)| is_volume(key, path)) {
        return Ok(paths);
    }
    let denied_dirs = directory_candidates(denied, ops);
    let readonly_dirs = directory_candidates(readonly, ops);
    let restricted_dirs: Vec<&Path> = readonly_dirs
        .iter()
        .copied()
        .chain(denied_dirs.iter().copied())
        .collect();
    let writable_paths: Vec<PathBuf> = paths.values().map(PathBuf::from).collect();
    let writable_refs: Vec<&Path> = writable_paths.iter().map(PathBuf::as_path).collect();

    let mut children = Vec::new();
    let mut unavailable = Vec::new();

    for (key, path) in &paths {
        if !is_volume(key, path) {
            continue;
        }
        let volume = Path::new(path);
        let indeterminate = |restriction: &Path| {
            format!(
                "cannot determine whether writable MXC volume {} aliases restricted directory {}",
                volume.display(),
                restriction.display()
            )
        };
        if let Some(denial) =
            matching_directory(volume, &denied_dirs, ops).map_err(indeterminate)?
        {
            return Err(format!(
                "writable MXC volume {} is also denied through {}",
                volume.display(),
                denial.display()
            ));
        }
        if matching_directory(volume, &readonly_dirs, ops)
            .map_err(indeterminate)?
            .is_some()
        {
            continue;
        }
        match ops.read_dir_entries(volume) {
            Ok(entries) => {
                for entry in entries {
                    let Ok(normalized) = normalize_windows_policy_path(&entry.path) else {
                        continue;
                    };
                    if entry.is_symlink
                        && !can_generate_link_grant(
                            &entry.path,
                            &restricted_dirs,
                            &writable_refs,
                            ops,
                        )
                    {
                        continue;
                    }
                    children.push((windows_path_key(&normalized), normalized));
                }
            }
            Err(error) if ops.is_inaccessible_volume(&error) => unavailable.push(key.clone()),
            Err(error) => {
                return Err(format!(
                    "failed to enumerate writable MXC volume {}: {error}",
                    volume.display()
                ));
            }
        }
    }

    for key in unavailable {
        paths.remove(&key);
    }
    for (key, path) in children {
        paths.entry(key).or_insert(path);
    }
    Ok(paths)
}

fn can_generate_link_grant(
    link: &Path,
    restricted: &[&Path],
    writable: &[&Path],
    ops: &dyn VolumeOps,
) -> bool {
    let Ok((mut target, is_file)) = ops.canonicalize_link_target(link) else {
        return false;
    };
    if restricted.is_empty() {
        return true;
    }
    if is_file {
        target.pop();
    }
    let Ok(mut current) = normalize_windows_policy_path(&target) else {
        return false;
    };
    loop {
        let ancestor = Path::new(&current);
        if matching_directory(ancestor, restricted, ops) != Ok(None) {
            return false;
        }
        if matches!(matching_directory(ancestor, writable, ops), Ok(Some(_))) {
            return true;
        }
        let Some(parent) = windows_path_parent(&current) else {
            break;
        };
        current = parent;
    }
    true
}

pub(crate) fn ensure_required_child_env(
    env: &mut Vec<(String, String)>,
    host_lookup: impl Fn(&str) -> Option<String>,
) -> Result<(), String> {
    for required in ["SystemRoot", "LOCALAPPDATA"] {
        let present = env
            .iter()
            .any(|(key, value)| key.eq_ignore_ascii_case(required) && !value.is_empty());
        if !present {
            let value = host_lookup(required)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    format!(
                        "Windows MXC requires host environment variable {required} to be available"
                    )
                })?;
            env.retain(|(key, _)| !key.eq_ignore_ascii_case(required));
            env.push((required.to_owned(), value));
        }
    }
    if !env
        .iter()
        .any(|(key, value)| key.eq_ignore_ascii_case("SystemDrive") && !value.is_empty())
        && let Some(value) = host_lookup("SystemDrive").filter(|value| !value.is_empty())
    {
        env.retain(|(key, _)| !key.eq_ignore_ascii_case("SystemDrive"));
        env.push(("SystemDrive".to_owned(), value));
    }
    Ok(())
}

pub(crate) fn encode_helper_env(
    payload: &MxcLaunchPayload,
) -> Result<Vec<(String, String)>, String> {
    let json = serde_json::to_string(payload)
        .map_err(|error| format!("failed to encode MXC helper payload: {error}"))?;
    if json.len() > HELPER_PAYLOAD_MAX_BYTES {
        return Err(format!(
            "MXC helper payload exceeded {HELPER_PAYLOAD_MAX_BYTES} bytes"
        ));
    }
    let mut chunks = Vec::new();
    let mut offset = 0usize;
    while offset < json.len() {
        let mut end = (offset + HELPER_CHUNK_BYTES).min(json.len());
        while !json.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(json[offset..end].to_owned());
        offset = end;
    }
    let mut vars = Vec::with_capacity(chunks.len() + 1);
    vars.push((HELPER_CHUNK_COUNT_ENV.to_owned(), chunks.len().to_string()));
    for (index, chunk) in chunks.into_iter().enumerate() {
        vars.push((format!("{HELPER_CHUNK_PREFIX_ENV}{index}"), chunk));
    }
    Ok(vars)
}

pub(crate) fn decode_helper_env(
    entries: impl IntoIterator<Item = (String, String)>,
) -> Result<MxcLaunchPayload, String> {
    let mut count: Option<usize> = None;
    let mut chunks = BTreeMap::new();
    for (key, value) in entries {
        if key.eq_ignore_ascii_case(HELPER_CHUNK_COUNT_ENV) {
            count = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| "invalid MXC helper chunk count".to_owned())?,
            );
        } else if let Some(rest) = strip_prefix_ascii_ci(&key, HELPER_CHUNK_PREFIX_ENV) {
            let index = rest
                .parse::<usize>()
                .map_err(|_| "invalid MXC helper chunk index".to_owned())?;
            chunks.insert(index, value);
        }
    }
    let count = count.ok_or_else(|| "missing MXC helper chunk count".to_owned())?;
    let mut json = String::new();
    for index in 0..count {
        let chunk = chunks
            .get(&index)
            .ok_or_else(|| format!("missing MXC helper chunk {index}"))?;
        if json.len().saturating_add(chunk.len()) > HELPER_PAYLOAD_MAX_BYTES {
            return Err("MXC helper payload exceeded size limit".to_owned());
        }
        json.push_str(chunk);
    }
    serde_json::from_str(&json).map_err(|_| "invalid MXC helper payload".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeOps {
        existing: BTreeSet<String>,
        files: BTreeSet<String>,
        same_pairs: Vec<(String, String)>,
        unknown_pairs: Vec<(String, String)>,
        dir_entries: BTreeMap<String, Vec<(String, bool)>>,
        link_targets: BTreeMap<String, (String, bool)>,
    }

    impl FakeOps {
        fn new() -> Self {
            Self {
                existing: BTreeSet::new(),
                files: BTreeSet::new(),
                same_pairs: Vec::new(),
                unknown_pairs: Vec::new(),
                dir_entries: BTreeMap::new(),
                link_targets: BTreeMap::new(),
            }
        }

        fn add_dir(&mut self, path: &str) {
            self.existing.insert(windows_path_key(path));
        }

        fn add_file(&mut self, path: &str) {
            let key = windows_path_key(path);
            self.existing.insert(key.clone());
            self.files.insert(key);
        }
    }

    impl VolumeOps for FakeOps {
        fn try_exists(&self, path: &Path) -> io::Result<bool> {
            Ok(self
                .existing
                .contains(&windows_path_key(&path.to_string_lossy())))
        }

        fn is_regular_file_symlink_meta(&self, path: &Path) -> io::Result<Option<bool>> {
            let key = windows_path_key(&path.to_string_lossy());
            if !self.existing.contains(&key) {
                return Ok(None);
            }
            Ok(Some(self.files.contains(&key)))
        }

        fn compare_directories(&self, left: &Path, right: &Path) -> DirectoryMatch {
            let l = windows_path_key(&left.to_string_lossy());
            let r = windows_path_key(&right.to_string_lossy());
            if l == r
                || self
                    .same_pairs
                    .iter()
                    .any(|(a, b)| (a == &l && b == &r) || (a == &r && b == &l))
            {
                return DirectoryMatch::Same;
            }
            if self
                .unknown_pairs
                .iter()
                .any(|(a, b)| (a == &l && b == &r) || (a == &r && b == &l))
            {
                return DirectoryMatch::Unknown;
            }
            DirectoryMatch::Different
        }

        fn read_dir_entries(&self, path: &Path) -> io::Result<Vec<VolumeEntry>> {
            let key = windows_path_key(&path.to_string_lossy());
            let Some(entries) = self.dir_entries.get(&key) else {
                return Ok(Vec::new());
            };
            Ok(entries
                .iter()
                .map(|(child, is_symlink)| VolumeEntry {
                    path: PathBuf::from(child),
                    is_symlink: *is_symlink,
                })
                .collect())
        }

        fn canonicalize_link_target(&self, path: &Path) -> io::Result<(PathBuf, bool)> {
            let key = windows_path_key(&path.to_string_lossy());
            self.link_targets
                .get(&key)
                .map(|(target, is_file)| (PathBuf::from(target), *is_file))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no target"))
        }

        fn is_inaccessible_volume(&self, _error: &io::Error) -> bool {
            false
        }
    }

    #[test]
    fn normalizes_verbatim_drive_and_unc_paths() {
        assert_eq!(
            normalize_windows_policy_str(r"\\?\C:\Users\dev\work\").unwrap(),
            r"C:\Users\dev\work"
        );
        assert_eq!(normalize_windows_policy_str(r"\\?\c:\").unwrap(), r"C:\");
        assert_eq!(
            normalize_windows_policy_str(r"\\?\UNC\server\share\dir\").unwrap(),
            r"\\server\share\dir"
        );
        assert!(normalize_windows_policy_str(r"relative\path").is_err());
    }

    #[test]
    fn translate_policy_unmasks_managed_worktree_and_grants_while_protecting_dimcode_home() {
        let mut ops = FakeOps::new();
        for dir in [
            r"C:\",
            r"C:\Windows",
            r"C:\Users\dev",
            r"C:\Users\dev\.dimcode",
            r"C:\Users\dev\.dimcode\worktrees\abc\repo",
            r"C:\Users\dev\.ssh",
            r"C:\work",
            r"C:\temp\dim-1",
        ] {
            ops.add_dir(dir);
        }
        ops.add_file(r"C:\Users\dev\.ssh\id_ed25519.pub");
        let plan = PlanInputs {
            strict: false,
            network: false,
            writable_dirs: vec![
                (PathBuf::from(r"C:\work"), PathBuf::from(r"C:\work")),
                (
                    PathBuf::from(r"C:\temp\dim-1"),
                    PathBuf::from(r"C:\temp\dim-1"),
                ),
            ],
            writable_files: Vec::new(),
            read_only_dirs: Vec::new(),
            read_only_files: Vec::new(),
            denied_dirs: vec![
                PathBuf::from(r"C:\Users\dev\.dimcode"),
                PathBuf::from(r"C:\Users\dev\.ssh"),
                PathBuf::from(r"C:\Users\dev\AppData\Local\Vivaldi\User Data"),
            ],
            denied_files: vec![PathBuf::from(r"C:\Users\dev\.netrc")],
            inner_read_only_dirs: Vec::new(),
            inner_read_only_files: vec![(
                PathBuf::from(r"C:\Users\dev\.ssh\id_ed25519.pub"),
                PathBuf::from(r"C:\Users\dev\.ssh\id_ed25519.pub"),
            )],
            inner_writable_dirs: vec![(
                PathBuf::from(r"C:\Users\dev\.dimcode\worktrees\abc\repo"),
                PathBuf::from(r"C:\Users\dev\.dimcode\worktrees\abc\repo"),
            )],
            inner_writable_files: Vec::new(),
            product_homes: vec![PathBuf::from(r"C:\Users\dev\.dimcode")],
        };
        let translated = translate_policy(
            &plan,
            &[PathBuf::from(r"C:\")],
            &[PathBuf::from(r"C:\")],
            &[PathBuf::from(r"C:\Windows")],
            &ops,
        )
        .unwrap();
        assert!(!translated.network_allow);
        assert!(
            translated
                .denied_paths
                .contains(&r"C:\Users\dev\.dimcode".to_owned())
        );
        assert!(
            translated
                .denied_paths
                .contains(&r"C:\Users\dev\.ssh".to_owned())
        );
        assert!(
            translated
                .denied_paths
                .contains(&r"C:\Users\dev\.netrc".to_owned())
        );
        assert!(
            !translated
                .denied_paths
                .contains(&r"C:\Users\dev\AppData\Local\Vivaldi\User Data".to_owned())
        );
        assert!(
            translated
                .readwrite_paths
                .contains(&r"C:\Users\dev\.dimcode\worktrees\abc\repo".to_owned())
        );
        assert!(
            translated
                .readonly_paths
                .contains(&r"C:\Users\dev\.ssh\id_ed25519.pub".to_owned())
        );
    }

    #[test]
    fn writable_volume_root_rejects_denied_alias_and_skips_restricted_junction_children() {
        let mut ops = FakeOps::new();
        ops.add_dir(r"V:\");
        ops.add_dir(r"C:\secret");
        ops.same_pairs
            .push((windows_path_key(r"V:\"), windows_path_key(r"C:\secret")));
        let conflicting = PlanInputs {
            strict: false,
            network: true,
            writable_dirs: vec![(PathBuf::from(r"V:\"), PathBuf::from(r"V:\"))],
            writable_files: Vec::new(),
            read_only_dirs: Vec::new(),
            read_only_files: Vec::new(),
            denied_dirs: vec![PathBuf::from(r"C:\secret")],
            denied_files: Vec::new(),
            inner_read_only_dirs: Vec::new(),
            inner_read_only_files: Vec::new(),
            inner_writable_dirs: Vec::new(),
            inner_writable_files: Vec::new(),
            product_homes: Vec::new(),
        };
        let err =
            translate_policy(&conflicting, &[PathBuf::from(r"V:\")], &[], &[], &ops).unwrap_err();
        assert!(err.contains("denied"), "{err}");

        let mut ops2 = FakeOps::new();
        for dir in [
            r"V:\",
            r"V:\safe",
            r"V:\escape",
            r"C:\denied",
            r"C:\denied\sub",
        ] {
            ops2.add_dir(dir);
        }
        ops2.dir_entries.insert(
            windows_path_key(r"V:\"),
            vec![
                (r"V:\safe".to_owned(), false),
                (r"V:\escape".to_owned(), true),
            ],
        );
        ops2.link_targets.insert(
            windows_path_key(r"V:\escape"),
            (r"C:\denied\sub".to_owned(), false),
        );
        let plan2 = PlanInputs {
            strict: false,
            network: true,
            writable_dirs: vec![(PathBuf::from(r"V:\"), PathBuf::from(r"V:\"))],
            writable_files: Vec::new(),
            read_only_dirs: Vec::new(),
            read_only_files: Vec::new(),
            denied_dirs: vec![PathBuf::from(r"C:\denied")],
            denied_files: Vec::new(),
            inner_read_only_dirs: Vec::new(),
            inner_read_only_files: Vec::new(),
            inner_writable_dirs: Vec::new(),
            inner_writable_files: Vec::new(),
            product_homes: Vec::new(),
        };
        let translated =
            translate_policy(&plan2, &[PathBuf::from(r"V:\")], &[], &[], &ops2).unwrap();
        assert!(translated.readwrite_paths.contains(&r"V:\safe".to_owned()));
        assert!(
            !translated
                .readwrite_paths
                .contains(&r"V:\escape".to_owned())
        );
    }

    #[test]
    fn helper_env_transport_round_trips_multi_chunk_payload() {
        let payload = MxcLaunchPayload {
            command: r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo"#
                .into(),
            working_directory: r"C:\work".into(),
            environment: vec![
                ("SystemRoot".into(), r"C:\Windows".into()),
                ("LOCALAPPDATA".into(), r"C:\Users\dev\AppData\Local".into()),
            ],
            readwrite_paths: (0..200).map(|i| format!(r"C:\work\dir-{i:04}")).collect(),
            readonly_paths: vec![r"C:\".into()],
            denied_paths: vec![r"C:\Users\dev\.ssh".into()],
            network_allow: false,
        };
        let vars = encode_helper_env(&payload).unwrap();
        assert!(vars.len() > 2, "expected multiple chunks: {}", vars.len());
        let decoded = decode_helper_env(vars).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn required_child_env_fills_missing_systemroot_and_localappdata() {
        let mut env = vec![("PATH".into(), r"C:\Windows\System32".into())];
        ensure_required_child_env(&mut env, |key| match key {
            "SystemRoot" => Some(r"C:\Windows".into()),
            "LOCALAPPDATA" => Some(r"C:\Users\dev\AppData\Local".into()),
            "SystemDrive" => Some("C:".into()),
            _ => None,
        })
        .unwrap();
        assert!(
            env.iter()
                .any(|(k, v)| k == "SystemRoot" && v == r"C:\Windows")
        );
        assert!(
            env.iter()
                .any(|(k, v)| k == "LOCALAPPDATA" && v == r"C:\Users\dev\AppData\Local")
        );
        assert!(env.iter().any(|(k, v)| k == "SystemDrive" && v == "C:"));
    }

    #[test]
    fn resolve_effective_deny_path_handles_missing_parent_fallbacks() {
        let mut ops = FakeOps::new();
        ops.add_dir(r"C:\");
        ops.add_dir(r"C:\work");
        let writable = vec![r"C:\work".to_owned(), r"C:\missing_root".to_owned()];

        assert_eq!(
            resolve_effective_deny_path(r"C:\work\nested\deep\.env", &writable, &ops),
            Some(r"C:\work\nested".to_owned())
        );
        assert_eq!(
            resolve_effective_deny_path(r"C:\missing_root\sub\secret.key", &writable, &ops),
            None
        );
        assert_eq!(
            resolve_effective_deny_path(r"C:\outside\missing\secret.key", &writable, &ops),
            None
        );

        let plan = PlanInputs {
            strict: false,
            network: true,
            writable_dirs: vec![
                (PathBuf::from(r"C:\work"), PathBuf::from(r"C:\work")),
                (
                    PathBuf::from(r"C:\missing_root"),
                    PathBuf::from(r"C:\missing_root"),
                ),
            ],
            writable_files: Vec::new(),
            read_only_dirs: Vec::new(),
            read_only_files: Vec::new(),
            denied_dirs: vec![
                PathBuf::from(r"C:\work\nested\deep"),
                PathBuf::from(r"C:\missing_root\sub"),
                PathBuf::from(r"C:\outside\missing"),
            ],
            denied_files: Vec::new(),
            inner_read_only_dirs: Vec::new(),
            inner_read_only_files: Vec::new(),
            inner_writable_dirs: Vec::new(),
            inner_writable_files: Vec::new(),
            product_homes: Vec::new(),
        };
        let translated = translate_policy(&plan, &[PathBuf::from(r"C:\")], &[], &[], &ops).unwrap();
        assert_eq!(translated.denied_paths, vec![r"C:\work\nested".to_owned()]);
    }

    #[test]
    fn session_temp_root_is_denied_while_own_session_temp_dir_stays_writable() {
        let mut ops = FakeOps::new();
        for dir in [
            r"C:\",
            r"C:\work",
            r"C:\temp",
            r"C:\temp\dim-s",
            r"C:\temp\dim-s\inst1",
            r"C:\temp\dim-s\inst1\sess-a",
            r"C:\temp\dim-s\inst1\sess-b",
        ] {
            ops.add_dir(dir);
        }
        let plan = PlanInputs {
            strict: false,
            network: true,
            writable_dirs: vec![(PathBuf::from(r"C:\work"), PathBuf::from(r"C:\work"))],
            writable_files: Vec::new(),
            read_only_dirs: Vec::new(),
            read_only_files: Vec::new(),
            denied_dirs: vec![PathBuf::from(r"C:\temp\dim-s")],
            denied_files: Vec::new(),
            inner_read_only_dirs: Vec::new(),
            inner_read_only_files: Vec::new(),
            inner_writable_dirs: vec![(
                PathBuf::from(r"C:\temp\dim-s\inst1\sess-a"),
                PathBuf::from(r"C:\temp\dim-s\inst1\sess-a"),
            )],
            inner_writable_files: Vec::new(),
            product_homes: Vec::new(),
        };
        let translated = translate_policy(
            &plan,
            &[PathBuf::from(r"C:\")],
            &[PathBuf::from(r"C:\")],
            &[PathBuf::from(r"C:\Windows")],
            &ops,
        )
        .unwrap();
        assert!(
            translated
                .denied_paths
                .contains(&r"C:\temp\dim-s".to_owned()),
            "{:?}",
            translated.denied_paths
        );
        assert!(
            translated
                .readwrite_paths
                .contains(&r"C:\temp\dim-s\inst1\sess-a".to_owned()),
            "{:?}",
            translated.readwrite_paths
        );
        assert!(
            !translated
                .readwrite_paths
                .iter()
                .any(|path| path.contains("sess-b")),
            "{:?}",
            translated.readwrite_paths
        );
    }
}
