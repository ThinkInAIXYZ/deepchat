use std::{
    collections::VecDeque,
    ffi::OsString,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Access {
    Read,
    Write,
}

pub(crate) fn expand_tilde(input: &str, home: &Path) -> Option<PathBuf> {
    if input == "~" {
        return Some(home.to_owned());
    }
    input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
        .map(|rest| home.join(rest))
}

pub(crate) fn resolve_path(
    cwd: &Path,
    home: &Path,
    boundary: Option<&FileToolBoundary>,
    access: Access,
    input: &str,
) -> Result<PathBuf, PathError> {
    resolve_path_failure(cwd, home, boundary, access, input).map_err(|failure| match failure {
        PathFailure::Refused(path) => PathError::Refused(path),
        failure => PathError::Message(failure.to_string()),
    })
}

pub(crate) enum PathFailure {
    Refused(PathBuf),
    Failed {
        path: PathBuf,
        error: std::io::Error,
    },
    Cannot {
        path: PathBuf,
        error: std::io::Error,
    },
    Message(String),
}
impl std::fmt::Display for PathFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(path) => write!(
                formatter,
                "Path is outside the configured file roots: {}",
                path.display()
            ),
            Self::Failed { path, error } => {
                write!(formatter, "Failed to resolve {}: {error}", path.display())
            }
            Self::Cannot { path, .. } => write!(formatter, "Cannot resolve {}", path.display()),
            Self::Message(message) => formatter.write_str(message),
        }
    }
}

pub(crate) fn resolve_path_failure(
    cwd: &Path,
    home: &Path,
    boundary: Option<&FileToolBoundary>,
    access: Access,
    input: &str,
) -> Result<PathBuf, PathFailure> {
    let expanded = match expand_tilde(input, home) {
        Some(path) => path,
        None => windows_path(input).map_err(PathFailure::Message)?,
    };
    match boundary {
        Some(boundary) => resolve_bounded_path(cwd, &expanded, boundary, access),
        None => canonical_prefix_typed(join_lexical(cwd, &expanded)),
    }
}

pub(crate) enum PathError {
    Refused(PathBuf),
    Message(String),
}
impl std::fmt::Display for PathError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(path) => write!(
                formatter,
                "Path is outside the configured file roots: {}",
                path.display()
            ),
            Self::Message(message) => formatter.write_str(message),
        }
    }
}
impl From<String> for PathError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}
impl From<PathError> for String {
    fn from(error: PathError) -> Self {
        error.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileToolBoundary {
    pub workspace: PathBuf,
    pub home: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_roots: Vec<PathBuf>,
    pub read_only_roots: Vec<PathBuf>,
}

impl FileToolBoundary {
    pub fn write_space(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.workspace).chain(
            self.write_roots
                .iter()
                .filter(|root| **root != self.workspace),
        )
    }

    pub fn canonicalize(&self) -> std::io::Result<Self> {
        Ok(Self {
            workspace: std::fs::canonicalize(&self.workspace)?,
            home: std::fs::canonicalize(&self.home)?,
            write_roots: self
                .write_roots
                .iter()
                .map(std::fs::canonicalize)
                .collect::<std::io::Result<_>>()?,
            read_only_roots: self
                .read_only_roots
                .iter()
                .map(|root| match std::fs::canonicalize(root) {
                    Ok(path) => Ok(path),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::NotFound
                            && root.is_absolute()
                            && !root
                                .components()
                                .any(|component| matches!(component, Component::ParentDir)) =>
                    {
                        canonical_prefix(root.clone()).map_err(|message| {
                            std::io::Error::new(std::io::ErrorKind::NotFound, message)
                        })
                    }
                    Err(error) => Err(error),
                })
                .collect::<std::io::Result<_>>()?,
        })
    }
    pub(crate) fn allows(&self, path: &Path, access: Access) -> bool {
        if self.write_space().any(|root| path.starts_with(root)) {
            true
        } else if access == Access::Write {
            false
        } else {
            path.starts_with(&self.home)
                || self
                    .read_only_roots
                    .iter()
                    .any(|root| path.starts_with(root))
        }
    }
}

pub(crate) fn inside(boundary: &FileToolBoundary, path: &Path, access: Access) -> bool {
    boundary.allows(path, access)
}

#[cfg(any(test, windows))]
fn normalize_windows_path(input: &str) -> String {
    if let Some(rest) = input.strip_prefix(r"\\?\") {
        if let Some(unc) = rest
            .strip_prefix(r"UNC\")
            .or_else(|| rest.strip_prefix("UNC/"))
        {
            return format!(r"\\?\UNC\{}", unc.replace('/', "\\"));
        }
        if let [drive, b':', b'\\' | b'/', ..] = rest.as_bytes()
            && drive.is_ascii_alphabetic()
        {
            return format!(r"\\?\{}:\{}", *drive as char, rest[3..].replace('/', "\\"));
        }
        return input.to_owned();
    }
    if let Some(rest) = input.strip_prefix("/cygdrive/")
        && let Some(drive) = rest.chars().next().filter(char::is_ascii_alphabetic)
        && (rest.len() == 1 || matches!(rest.as_bytes()[1], b'/' | b'\\'))
    {
        let tail = rest.get(2..).unwrap_or("");
        return format!(
            "{}:\\{}",
            drive.to_ascii_uppercase(),
            tail.replace('/', "\\")
        );
    }
    if input.len() >= 3
        && input.as_bytes()[0] == b'/'
        && input.as_bytes()[1].is_ascii_alphabetic()
        && input.as_bytes()[2] == b':'
    {
        return format!("{}{}", &input[1..3], input[3..].replace('/', "\\"));
    }
    input.to_owned()
}

#[cfg(windows)]
pub(crate) fn windows_path(input: &str) -> Result<PathBuf, String> {
    let corrected = normalize_windows_path(input);
    let tail = corrected.strip_prefix(r"\\?\").unwrap_or(&corrected);
    let bytes = tail.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || !matches!(bytes[2], b'\\' | b'/'))
    {
        return Err(format!(
            "Drive-relative path is not supported: {input}. Use an absolute path such as C:\\dir\\file."
        ));
    }
    Ok(PathBuf::from(corrected))
}
#[cfg(not(windows))]
pub(crate) fn windows_path(input: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(input))
}

pub fn strip_windows_verbatim(text: &str) -> String {
    if let Some(tail) = text.strip_prefix(r"\\?\") {
        if let Some((prefix, unc)) = tail.split_at_checked(4)
            && prefix.eq_ignore_ascii_case(r"UNC\")
        {
            return format!(r"\\{unc}");
        }
        if matches!(
            tail.as_bytes(),
            [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
        ) {
            return tail.to_owned();
        }
    }
    text.to_owned()
}

pub(crate) fn display_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        strip_windows_verbatim(&path.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        path.display().to_string()
    }
}

const MAX_SYMLINK_HOPS: usize = 40;

enum PathStep {
    CurDir,
    ParentDir,
    Normal(OsString),
}

#[cfg(windows)]
fn normalize_prefix_root(
    prefix: std::path::PrefixComponent<'_>,
    normalize_verbatim: bool,
) -> PathBuf {
    use std::path::Prefix;
    if normalize_verbatim {
        match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                return PathBuf::from(format!(r"\\?\{}:\", char::from(drive).to_ascii_uppercase()));
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                let mut root = OsString::from(r"\\?\UNC\");
                root.push(server);
                root.push(r"\");
                root.push(share);
                root.push(r"\");
                return PathBuf::from(root);
            }
            _ => {}
        }
    }
    let mut root = PathBuf::from(prefix.as_os_str());
    root.push(std::path::MAIN_SEPARATOR_STR);
    root
}

#[cfg(windows)]
fn push_normal_steps(name: &std::ffi::OsStr, steps: &mut VecDeque<PathStep>) {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide: Vec<u16> = name.encode_wide().collect();
    for segment in wide.split(|unit| *unit == u16::from(b'/') || *unit == u16::from(b'\\')) {
        if segment.is_empty() {
            continue;
        }
        if segment == [u16::from(b'.')] {
            steps.push_back(PathStep::CurDir);
        } else if segment == [u16::from(b'.'), u16::from(b'.')] {
            steps.push_back(PathStep::ParentDir);
        } else {
            steps.push_back(PathStep::Normal(OsString::from_wide(segment)));
        }
    }
}

fn split_path(
    path: &Path,
    normalize_verbatim: bool,
) -> (Option<PathBuf>, bool, VecDeque<PathStep>) {
    let mut root = None;
    let mut has_root_dir = false;
    let mut steps = VecDeque::new();
    for component in path.components() {
        match component {
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                root = Some(normalize_prefix_root(prefix, normalize_verbatim));
            }
            #[cfg(not(windows))]
            Component::Prefix(_) => {
                let _ = normalize_verbatim;
            }
            Component::RootDir => {
                has_root_dir = true;
                #[cfg(not(windows))]
                if root.is_none() {
                    root = Some(PathBuf::from("/"));
                }
            }
            Component::CurDir => steps.push_back(PathStep::CurDir),
            Component::ParentDir => steps.push_back(PathStep::ParentDir),
            Component::Normal(name) => {
                #[cfg(windows)]
                push_normal_steps(name, &mut steps);
                #[cfg(not(windows))]
                steps.push_back(PathStep::Normal(name.to_owned()));
            }
        }
    }
    (root, has_root_dir, steps)
}

fn combine_base(
    cwd: &Path,
    expanded: &Path,
    normalize_verbatim: bool,
) -> (PathBuf, VecDeque<PathStep>) {
    let (exp_root, exp_has_root, exp_steps) = split_path(expanded, normalize_verbatim);
    if let Some(root) = exp_root {
        return (root, exp_steps);
    }
    if exp_has_root {
        #[cfg(windows)]
        {
            let (cwd_root, _, _) = split_path(cwd, normalize_verbatim);
            return (cwd_root.unwrap_or_else(|| PathBuf::from(r"\")), exp_steps);
        }
        #[cfg(not(windows))]
        return (PathBuf::from("/"), exp_steps);
    }
    let (cwd_root, _, mut cwd_steps) = split_path(cwd, normalize_verbatim);
    cwd_steps.extend(exp_steps);
    (
        cwd_root.unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR)),
        cwd_steps,
    )
}

pub(crate) fn join_lexical(cwd: &Path, expanded: &Path) -> PathBuf {
    let (mut out, steps) = combine_base(cwd, expanded, false);
    for step in steps {
        match step {
            PathStep::CurDir => {}
            PathStep::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            PathStep::Normal(name) => out.push(name),
        }
    }
    out
}

fn append_remaining(base: &Path, pending: &VecDeque<PathStep>) -> PathBuf {
    let mut out = base.to_path_buf();
    for step in pending {
        match step {
            PathStep::CurDir => {}
            PathStep::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            PathStep::Normal(name) => out.push(name),
        }
    }
    out
}

fn is_reparse_or_symlink(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_type().is_symlink()
            || metadata.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn read_link_target(link: &Path) -> std::io::Result<PathBuf> {
    let target = std::fs::read_link(link)?;
    #[cfg(windows)]
    {
        if let Some(text) = target.to_str() {
            if let Some(rest) = text.strip_prefix(r"\??\") {
                let converted = format!(r"\\?\{rest}");
                return Ok(PathBuf::from(normalize_windows_path(&converted)));
            }
            return Ok(PathBuf::from(normalize_windows_path(text)));
        }
    }
    Ok(target)
}

fn symlink_loop_error() -> std::io::Error {
    #[cfg(unix)]
    {
        std::io::Error::from_raw_os_error(libc::ELOOP)
    }
    #[cfg(windows)]
    {
        std::io::Error::from_raw_os_error(
            windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME as i32,
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::io::Error::new(
            std::io::ErrorKind::FilesystemLoop,
            "too many levels of symbolic links",
        )
    }
}

fn not_a_directory_error() -> std::io::Error {
    #[cfg(unix)]
    {
        std::io::Error::from_raw_os_error(libc::ENOTDIR)
    }
    #[cfg(windows)]
    {
        std::io::Error::from_raw_os_error(windows_sys::Win32::Foundation::ERROR_DIRECTORY as i32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a directory")
    }
}

pub(crate) fn resolve_bounded_path(
    cwd: &Path,
    expanded: &Path,
    boundary: &FileToolBoundary,
    access: Access,
) -> Result<PathBuf, PathFailure> {
    let (mut current, mut pending) = combine_base(cwd, expanded, true);
    let mut hops = 0usize;
    let mut last_is_file = false;
    let mut entered_root = inside(boundary, &current, access);
    let mut escaped_from_inside = false;
    let mut outside_anchor: Option<PathBuf> = None;

    while let Some(step) = pending.pop_front() {
        if last_is_file {
            let full = match step {
                PathStep::Normal(name) => append_remaining(&current.join(name), &pending),
                PathStep::CurDir | PathStep::ParentDir => append_remaining(&current, &pending),
            };
            if !inside(boundary, &current, access) {
                return Err(PathFailure::Refused(outside_anchor.unwrap_or(full)));
            }
            return Err(PathFailure::Failed {
                path: full,
                error: not_a_directory_error(),
            });
        }
        match step {
            PathStep::CurDir => {}
            PathStep::ParentDir => {
                if matches!(current.components().next_back(), Some(Component::Normal(_))) {
                    current.pop();
                }
            }
            PathStep::Normal(name) => {
                let candidate = current.join(&name);
                match std::fs::symlink_metadata(&candidate) {
                    Ok(metadata) => {
                        if is_reparse_or_symlink(&metadata) {
                            hops += 1;
                            if hops > MAX_SYMLINK_HOPS {
                                let full = append_remaining(&candidate, &pending);
                                if escaped_from_inside || !inside(boundary, &candidate, access) {
                                    return Err(PathFailure::Refused(
                                        outside_anchor.unwrap_or(full),
                                    ));
                                }
                                return Err(PathFailure::Failed {
                                    path: full,
                                    error: symlink_loop_error(),
                                });
                            }
                            if !inside(boundary, &candidate, access) {
                                if entered_root {
                                    escaped_from_inside = true;
                                }
                                outside_anchor
                                    .get_or_insert_with(|| append_remaining(&candidate, &pending));
                            }
                            match read_link_target(&candidate) {
                                Ok(target) => {
                                    let (target_root, target_has_root, target_steps) =
                                        split_path(&target, true);
                                    if let Some(root) = target_root {
                                        current = root;
                                    } else if target_has_root {
                                        #[cfg(windows)]
                                        {
                                            let (current_root, _, _) = split_path(&current, true);
                                            current =
                                                current_root.unwrap_or_else(|| PathBuf::from(r"\"));
                                        }
                                        #[cfg(not(windows))]
                                        {
                                            current = PathBuf::from("/");
                                        }
                                    }
                                    for part in target_steps.into_iter().rev() {
                                        pending.push_front(part);
                                    }
                                }
                                Err(error) => {
                                    let full = append_remaining(&candidate, &pending);
                                    if cfg!(windows) || !inside(boundary, &candidate, access) {
                                        return Err(PathFailure::Refused(
                                            outside_anchor.unwrap_or(full),
                                        ));
                                    }
                                    return Err(PathFailure::Failed { path: full, error });
                                }
                            }
                        } else {
                            current = std::fs::canonicalize(&candidate).unwrap_or(candidate);
                            last_is_file = !metadata.is_dir();
                            if inside(boundary, &current, access) {
                                entered_root = true;
                                if !escaped_from_inside {
                                    outside_anchor = None;
                                }
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        if pending
                            .iter()
                            .any(|step| matches!(step, PathStep::ParentDir))
                        {
                            if !inside(boundary, &candidate, access) {
                                return Err(PathFailure::Refused(
                                    outside_anchor.unwrap_or(candidate),
                                ));
                            }
                            return Err(PathFailure::Failed {
                                path: candidate,
                                error,
                            });
                        }
                        let missing = append_remaining(&candidate, &pending);
                        if !inside(boundary, &missing, access) {
                            return Err(PathFailure::Refused(outside_anchor.unwrap_or(missing)));
                        }
                        return Ok(missing);
                    }
                    Err(error) => {
                        let full = append_remaining(&candidate, &pending);
                        if !inside(boundary, &candidate, access) {
                            return Err(PathFailure::Refused(outside_anchor.unwrap_or(full)));
                        }
                        return Err(PathFailure::Failed { path: full, error });
                    }
                }
            }
        }
    }

    if !inside(boundary, &current, access) {
        return Err(PathFailure::Refused(outside_anchor.unwrap_or(current)));
    }
    Ok(current)
}

pub fn canonical_prefix(path: PathBuf) -> Result<PathBuf, String> {
    canonical_prefix_typed(path).map_err(|failure| failure.to_string())
}
fn canonical_prefix_typed(path: PathBuf) -> Result<PathBuf, PathFailure> {
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    loop {
        let error = match std::fs::canonicalize(existing) {
            Ok(mut canonical) => {
                canonical.extend(missing.iter().rev());
                return Ok(canonical);
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(existing)
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                error
            }
            Err(error) => {
                return Err(PathFailure::Failed {
                    path: existing.to_owned(),
                    error,
                });
            }
        };
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                existing = parent;
            }
            _ => {
                return Err(PathFailure::Cannot { path, error });
            }
        }
    }
}

#[cfg(test)]
mod path_format_tests {
    use super::{normalize_windows_path, strip_windows_verbatim};

    #[test]
    fn normalize_windows_path_accepts_every_absolute_spelling() {
        assert_eq!(
            normalize_windows_path(r"\\?\D:\work\app\src\a.rs"),
            r"\\?\D:\work\app\src\a.rs"
        );
        assert_eq!(
            normalize_windows_path(r"\\?\D:\work\app/src/a.rs"),
            r"\\?\D:\work\app\src\a.rs"
        );
        assert_eq!(
            normalize_windows_path(r"\\?\D:/work/app"),
            r"\\?\D:\work\app"
        );
        assert_eq!(
            normalize_windows_path(r"\\?\UNC\server\share\dir"),
            r"\\?\UNC\server\share\dir"
        );
        assert_eq!(
            normalize_windows_path(r"\\?\UNC\server\share/dir"),
            r"\\?\UNC\server\share\dir"
        );
        assert_eq!(normalize_windows_path(r"/D:/work/app"), r"D:\work\app");
        assert_eq!(normalize_windows_path(r"/D:\work/app"), r"D:\work\app");
        assert_eq!(
            normalize_windows_path(r"/cygdrive/d/work/app"),
            r"D:\work\app"
        );
        assert_eq!(
            normalize_windows_path(r"/cygdrive/d\work/app"),
            r"D:\work\app"
        );
        assert_eq!(
            normalize_windows_path(r"/cygdrive/d\work\app"),
            r"D:\work\app"
        );
        assert_eq!(normalize_windows_path("src/a.rs"), "src/a.rs");
    }

    #[test]
    fn normalize_windows_path_fixes_separators_at_the_unc_boundary() {
        assert_eq!(
            normalize_windows_path(r"\\?\UNC/server/share/目录/notes.txt"),
            r"\\?\UNC\server\share\目录\notes.txt"
        );
        assert_eq!(
            normalize_windows_path(r"\\?\UNC/server\share/dir"),
            r"\\?\UNC\server\share\dir"
        );
    }

    #[test]
    fn normalize_windows_path_leaves_other_forms_alone() {
        assert_eq!(normalize_windows_path(r"\\?\D:rel"), r"\\?\D:rel");
        assert_eq!(
            normalize_windows_path(r"\\?\Volume{abc}\x"),
            r"\\?\Volume{abc}\x"
        );
        assert_eq!(normalize_windows_path(r"\\?\D:"), r"\\?\D:");
    }

    #[test]
    fn display_text_strips_only_drive_and_unc_prefixes() {
        assert_eq!(
            strip_windows_verbatim(r"\\?\D:\work\app\src\a.rs"),
            r"D:\work\app\src\a.rs"
        );
        assert_eq!(
            strip_windows_verbatim(r"\\?\UNC\server\share\dir"),
            r"\\server\share\dir"
        );
        assert_eq!(
            strip_windows_verbatim(r"\\?\Volume{abc}\x"),
            r"\\?\Volume{abc}\x"
        );
        assert_eq!(strip_windows_verbatim(r"D:\work\app"), r"D:\work\app");
    }
}
