use super::super::file_reads::{
    Bom, EncodingSource, FileReads, TextEncoding, TextFileBinding, WriteBinding,
};
#[cfg(unix)]
use super::NewFile;
use super::change::{DIFF_MAX_BYTES, FileChange, Operation, exact_hunks};
use super::codec;
use super::edit::unified_diff;
use super::{
    Access, Cancelled, FileTools, NotRegular, PathError, Target, TargetError, blocking, cancelled,
    failed, field, hex, invalid_input, not_regular, refused, resolve_path, revision, wrote,
};
use crate::host::HostError;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use dim_agent_types::ToolContent;
use dim_agent_types::{JsonObject, ToolEffect, ToolResult};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read, Write},
    path::Path,
};
use tokio_util::sync::CancellationToken;

pub(super) fn definition() -> Value {
    json!({
        "name": "write",
        "description": "Write content to a file. Creates the file if it does not exist, or overwrites the entire content if it does.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path to write." },
                "content": { "type": "string", "description": "Text content to write." },
                "env": { "type": "string", "description": "Optional execution environment ID when multiple environments are available in this session. Defaults to the session default environment." },
            },
            "required": ["path", "content"],
        },
        "source": "builtin",
        "risk": "write_filesystem",
        "fileChanges": {
            "preExecutePaths": { "selector": "path" },
            "postExecutePaths": "path",
        },
    })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceWriteReply {
    pub result: ToolResult,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<TextFileBinding>,
}
impl WorkspaceWriteReply {
    fn bare(result: ToolResult) -> Self {
        Self {
            result,
            path: String::new(),
            binding: None,
        }
    }
}

pub(super) enum WriteBindingSource<'a> {
    Provided(super::WriteBindingInput),
    Reads(&'a FileReads),
}

pub(super) async fn op(
    fs: &super::WorkspaceFs,
    cwd: &Path,
    input: &JsonObject,
    binding: super::WriteBindingInput,
    cancel: CancellationToken,
) -> Result<WorkspaceWriteReply, HostError> {
    op_inner(
        fs,
        cwd,
        input,
        WriteBindingSource::Provided(binding),
        cancel,
    )
    .await
}

async fn op_inner(
    fs: &super::WorkspaceFs,
    cwd: &Path,
    input: &JsonObject,
    binding: WriteBindingSource<'_>,
    cancel: CancellationToken,
) -> Result<WorkspaceWriteReply, HostError> {
    let Some(Value::String(display)) =
        field(input, "path").filter(|path| path.as_str() != Some(""))
    else {
        return Ok(WorkspaceWriteReply::bare(invalid_input(
            "write requires a non-empty string path.",
        )));
    };
    let Some(Value::String(content)) = field(input, "content") else {
        return Ok(WorkspaceWriteReply::bare(invalid_input(
            "write requires a string content.",
        )));
    };
    let (cwd, home, requested, boundary) = (
        cwd.to_owned(),
        fs.home().to_owned(),
        display.clone(),
        fs.boundary.clone(),
    );
    let path = match blocking(move || {
        resolve_path(&cwd, &home, boundary.as_ref(), Access::Write, &requested)
    })
    .await?
    {
        Ok(path) => path,
        Err(PathError::Refused(path)) => return Ok(WorkspaceWriteReply::bare(refused(&path))),
        Err(PathError::Message(message)) => {
            return Ok(WorkspaceWriteReply::bare(invalid_input(message)));
        }
    };
    if path.as_os_str().to_str().is_none() {
        return Ok(WorkspaceWriteReply::bare(failed(
            format!("The resolved write target is not representable text: {display}"),
            json!({ "code": "unrepresentable_path" }),
        )));
    }
    #[cfg(test)]
    if let Some(hook) = &fs.before_lock {
        hook(&path);
    }
    let _lock = fs.locks.lock(&path, &cancel).await?;
    let binding = match binding {
        WriteBindingSource::Provided(binding) => WriteBinding::from(binding),
        WriteBindingSource::Reads(reads) => reads.write_binding(&path).await?,
    };
    let (display, content, target, bounded) = (
        display.clone(),
        content.clone(),
        path.clone(),
        fs.boundary.is_some(),
    );
    #[cfg(test)]
    let hooks = super::MutationHooks {
        before_commit: fs.before_commit.clone(),
        #[cfg(unix)]
        before_sync: fs.before_sync.clone(),
    };
    let (_lock, written) = blocking(move || {
        let written = write_locked(
            &target,
            bounded,
            &display,
            &content,
            binding,
            &cancel,
            #[cfg(test)]
            hooks,
        );
        (_lock, written)
    })
    .await?;
    let (result, binding) = written.map_err(|Cancelled| cancelled())?;
    Ok(WorkspaceWriteReply {
        result,
        path: path.to_string_lossy().into_owned(),
        binding,
    })
}

pub(super) async fn run(
    tools: &FileTools,
    env: &super::FileEnv<'_>,
    input: &JsonObject,
    reads: &FileReads,
    cancel: CancellationToken,
) -> Result<ToolResult, super::FsHostError> {
    let established = reads.established();
    if let Some(host) = env.host.as_ref() {
        let capture_path = match input.get("path").and_then(Value::as_str) {
            Some(display) if !display.is_empty() => tools
                .resolve_write_target_in(env.cwd, Some(host), display, &cancel)
                .await
                .ok()
                .map(|path| super::reads_key(env.target, &path.to_string_lossy())),
            _ => None,
        };
        let fifo = match &capture_path {
            Some(path) => Some(
                tools
                    .locks
                    .lock(path, &cancel)
                    .await
                    .map_err(super::FsHostError::Host)?,
            ),
            None => None,
        };
        let binding = match &capture_path {
            Some(path) => super::WriteBindingInput::from(
                reads
                    .write_binding(path)
                    .await
                    .map_err(super::FsHostError::Host)?,
            ),
            None => super::WriteBindingInput::None,
        };
        let reply = host
            .write(
                env.cwd,
                input.clone(),
                binding,
                env.boundary.clone(),
                cancel,
            )
            .await?;
        if let Some(binding) = reply.binding {
            reads.set(
                super::reads_key(env.target, &reply.path),
                binding,
                established,
            );
        }
        drop(fifo);
        return Ok(reply.result);
    }
    let reply = op_inner(
        &tools.fs,
        env.cwd,
        input,
        WriteBindingSource::Reads(reads),
        cancel,
    )
    .await
    .map_err(super::FsHostError::Host)?;
    if let Some(binding) = reply.binding {
        reads.set(
            super::reads_key(env.target, &reply.path),
            binding,
            established,
        );
    }
    Ok(reply.result)
}

fn write_locked(
    path: &Path,
    bounded: bool,
    display: &str,
    content: &str,
    binding: WriteBinding,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: super::MutationHooks,
) -> Result<(ToolResult, Option<TextFileBinding>), Cancelled> {
    let done = |result| Ok((result, None));
    let target = match Target::for_mutation(path, bounded, true) {
        Ok(target) => target,
        Err(TargetError::Refused) => return done(refused(path)),
        Err(TargetError::Io(error)) => {
            return done(failed(
                format!("Failed to open the target's parent directory: {error}"),
                json!({ "code": "mkdir_error" }),
            ));
        }
    };
    Cancelled::check(cancel)?;
    let exists = match target.stat() {
        Ok(Some(stat)) if stat.directory => {
            return done(failed(
                format!("Cannot write to directory: {display}"),
                json!({ "code": "is_directory" }),
            ));
        }
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(TargetError::Refused) => return done(refused(path)),
        Err(TargetError::Io(error)) => {
            return done(failed(
                format!("Failed to stat file: {error}"),
                json!({ "code": "stat_error" }),
            ));
        }
    };
    Cancelled::check(cancel)?;
    let original = if exists {
        match target.open_regular() {
            Ok(Ok(file)) => Some(file),
            Ok(Err(NotRegular)) => return done(not_regular(display)),
            Err(TargetError::Refused) => return done(refused(path)),
            Err(TargetError::Io(error)) => return done(write_failure(&error, display, false)),
        }
    } else {
        None
    };
    let (binding, before, text) = if exists {
        let binding = match binding {
            WriteBinding::None => {
                return done(failed(
                    "Read the existing file before overwriting it so its encoding and line endings can be preserved.",
                    json!({ "code": "text_binding_required" }),
                ));
            }
            WriteBinding::Compacted => {
                return done(failed(
                    "What you last read or wrote of this file was compacted out of the context. Read the file again (a part is enough) or use edit.",
                    json!({ "code": "text_binding_required" }),
                ));
            }
            WriteBinding::Text(binding) => binding,
        };
        let bytes = match validated_bytes(&target, &binding.raw_revision, display) {
            Ok(bytes) => bytes,
            Err(conflict) => return done(conflict),
        };
        Cancelled::check(cancel)?;
        let before = if bytes.len() <= DIFF_MAX_BYTES {
            match codec::decode_text(&bytes, &binding) {
                Ok(text) => Some((bytes, text)),
                Err(error) => return done(error.into_result()),
            }
        } else {
            None
        };
        let text = codec::normalize_eol(content, binding.eol);
        (binding, before, text)
    } else {
        let binding = TextFileBinding {
            raw_revision: [0; 32],
            encoding: TextEncoding::Utf8,
            encoding_source: EncodingSource::Utf8Policy,
            bom: Bom::None,
            eol: codec::detect_eol(content),
        };
        (
            binding,
            Some((Vec::new(), String::new())),
            content.to_owned(),
        )
    };
    let bytes = match codec::encode_text(&text, &binding) {
        Ok(bytes) => bytes,
        Err(error) => return done(error.into_result()),
    };
    Cancelled::check(cancel)?;
    let change = FileChange {
        path,
        operation: if exists {
            Operation::Modify
        } else {
            Operation::Add
        },
        hunks: before
            .as_ref()
            .and_then(|(raw, _)| exact_hunks(&binding.encoding, raw, &bytes)),
    };
    Cancelled::check(cancel)?;
    let diff = before
        .map(|(_, text)| text)
        .filter(|before| before.len().saturating_add(text.len()) <= DIFF_MAX_BYTES)
        .map(|before| {
            format!(
                "--- {}\n+++ {display}\n{}",
                if exists { display } else { "/dev/null" },
                unified_diff(&before.replace("\r\n", "\n"), &text.replace("\r\n", "\n")),
            )
        })
        .filter(|diff| diff.len() <= DIFF_MAX_BYTES);
    Cancelled::check(cancel)?;
    if let Target::Path(target_path) = &target
        && let Some(parent) = target_path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return done(failed(
            format!("Failed to create parent directory: {error}"),
            json!({ "code": "mkdir_error" }),
        ));
    }
    Cancelled::check(cancel)?;
    let written = write_target(
        &target,
        &bytes,
        display,
        original.as_ref(),
        &binding.raw_revision,
        cancel,
        #[cfg(test)]
        hooks,
    )?;
    let warning = match written {
        Ok(warning) => warning,
        Err(result) => return done(result),
    };
    let raw_revision = revision(&bytes);
    let result = wrote(
        if diff.is_some() {
            format!("Wrote {display}{}", warning.unwrap_or_default())
        } else {
            format!(
                "Wrote {display}\nBefore/after comparison omitted: size limit exceeded.{}",
                warning.unwrap_or_default()
            )
        },
        json!({
            "path": display,
            "bytesWritten": bytes.len(),
            "revision": hex(&raw_revision),
            "diff": diff,
            "fileChange": change,
        }),
        display,
    );
    let binding = TextFileBinding {
        raw_revision,
        eol: codec::detect_eol(&text),
        ..binding
    };
    Ok((result, Some(binding)))
}

fn validated_bytes(
    target: &Target,
    expected: &[u8; 32],
    display: &str,
) -> Result<Vec<u8>, ToolResult> {
    let modified = || {
        failed(
            "File was modified after it was last read. Use the read tool again before writing.",
            json!({ "code": "file_modified_since_read" }),
        )
    };
    let mut bytes = Vec::new();
    let read = match target.open_regular() {
        Ok(Ok(mut file)) => file.read_to_end(&mut bytes),
        Ok(Err(NotRegular)) => return Err(not_regular(display)),
        Err(TargetError::Refused) => return Err(refused(target.path())),
        Err(TargetError::Io(error)) => Err(error),
    };
    match read {
        Ok(_) if revision(&bytes) == *expected => Ok(bytes),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Err(failed(
            format!("Permission denied: {display}"),
            json!({ "code": "permission_denied" }),
        )),
        _ => Err(modified()),
    }
}

struct Temporary<'a> {
    target: &'a Target,
    #[cfg(target_os = "linux")]
    below: Option<&'a NewFile<'a>>,
    name: std::ffi::OsString,
    file: std::fs::File,
}
impl Temporary<'_> {
    fn staged_owned(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(new_file) = self.below {
            return new_file.staged_owned(&self.name, &self.file);
        }
        self.target.staged_owned(&self.name, &self.file)
    }

    fn remove_staged(&self) {
        #[cfg(target_os = "linux")]
        if let Some(new_file) = self.below {
            new_file.remove_staged(&self.name);
            return;
        }
        self.target.remove_staged(&self.name);
    }

    #[cfg(unix)]
    fn remove_name(&self) {
        if !self.staged_owned() {
            return;
        }
        self.remove_staged();
    }
}
impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if !self.staged_owned() {
            return;
        }
        #[cfg(windows)]
        if let Ok(metadata) = self.file.metadata() {
            let mut permissions = metadata.permissions();
            permissions.set_readonly(false);
            let _ = self.file.set_permissions(permissions);
        }
        self.remove_staged();
    }
}

pub(super) fn write_target(
    target: &Target,
    bytes: &[u8],
    display: &str,
    original: Option<&std::fs::File>,
    expected: &[u8; 32],
    cancel: &CancellationToken,
    #[cfg(test)] hooks: super::MutationHooks,
) -> Result<Result<Option<String>, ToolResult>, Cancelled> {
    #[cfg(unix)]
    if original.is_none() {
        return Ok(
            match write_new_file(
                target,
                bytes,
                display,
                cancel,
                #[cfg(test)]
                hooks,
            )? {
                Ok(()) => Ok(None),
                Err(result) => Err(result),
            },
        );
    }
    let path = target.path();
    if let Some(original) = original {
        let writable = match target.open_writable() {
            Ok(file) => file,
            Err(TargetError::Refused) => return Ok(Err(refused(path))),
            Err(TargetError::Io(error)) => return Ok(Err(write_failure(&error, display, false))),
        };
        if !same_identity(original, &writable).unwrap_or(false) {
            return Ok(Err(failed(
                "File was replaced during preparation. Read it again.",
                json!({"code": "file_modified_since_read"}),
            )));
        }
    }
    let metadata_before = match original.map(metadata_revision).transpose() {
        Ok(value) => value,
        Err(error) => return Ok(Err(write_failure(&error, display, false))),
    };
    #[cfg(windows)]
    if original.is_some_and(|file| file.metadata().is_ok_and(|m| m.permissions().readonly())) {
        return Ok(Err(write_failure(
            &ErrorKind::PermissionDenied.into(),
            display,
            false,
        )));
    }
    let staged = std::ffi::OsString::from(format!(".dim-write-{}", uuid::Uuid::new_v4()));
    let file = match target.create_staged(&staged) {
        Ok(file) => file,
        Err(TargetError::Refused) => return Ok(Err(refused(path))),
        Err(TargetError::Io(error)) => return Ok(Err(write_failure(&error, display, false))),
    };
    let mut temporary = Temporary {
        target,
        #[cfg(target_os = "linux")]
        below: None,
        name: staged.clone(),
        file,
    };
    let prepare = (|| -> std::io::Result<()> {
        temporary.file.write_all(bytes)?;
        if let Some(original) = original {
            #[cfg(unix)]
            {
                use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
                let metadata = original.metadata()?;
                let staged = temporary.file.metadata()?;
                if (metadata.uid(), metadata.gid()) != (staged.uid(), staged.gid())
                    && unsafe {
                        libc::fchown(temporary.file.as_raw_fd(), metadata.uid(), metadata.gid())
                    } != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
            }
            temporary
                .file
                .set_permissions(original.metadata()?.permissions())?;
            preserve_metadata(original, &temporary.file)?;
        }
        temporary.file.sync_all()
    })();
    if let Err(error) = prepare {
        return Ok(Err(write_failure(&error, display, false)));
    }
    #[cfg(test)]
    if let Some(hook) = &hooks.before_commit {
        hook(path);
    }
    Cancelled::check(cancel)?;
    #[cfg(windows)]
    let mut warning = None;
    if let Some(original) = original {
        if let Err(conflict) = validated_bytes(target, expected, display) {
            return Ok(Err(conflict));
        }
        let current = match metadata_revision(original) {
            Ok(current) => current,
            Err(error) => return Ok(Err(write_failure(&error, display, false))),
        };
        let same = target
            .open_regular()
            .ok()
            .and_then(Result::ok)
            .is_some_and(|current| same_identity(original, &current).unwrap_or(false))
            && metadata_before
                .as_ref()
                .is_some_and(|before| current == *before)
            && target.final_regular()
            && original
                .metadata()
                .and_then(|metadata| {
                    temporary
                        .file
                        .metadata()
                        .map(|staged| metadata.permissions() == staged.permissions())
                })
                .unwrap_or(false);
        if !same {
            return Ok(Err(failed(
                "File was replaced during preparation. Read it again.",
                json!({"code": "file_modified_since_read"}),
            )));
        }
        #[cfg(windows)]
        match crate::file_storage::windows::replacement_security(original, &temporary.file) {
            Ok(crate::file_storage::windows::ReplacementSecurity::Preserved) => {}
            Ok(crate::file_storage::windows::ReplacementSecurity::OwnerGroupChanged {
                target_owner,
                target_group,
                staged_owner,
                staged_group,
            }) => {
                let mut text = format!(
                    "\n{display} kept its access control list, but its owner or group could not be preserved."
                );
                if target_owner != staged_owner {
                    text.push_str(&format!("\nOwner: {target_owner} became {staged_owner}."));
                }
                if target_group != staged_group {
                    text.push_str(&format!("\nGroup: {target_group} became {staged_group}."));
                }
                warning = Some(text);
            }
            Ok(crate::file_storage::windows::ReplacementSecurity::AccessControlChanged) => {
                return Ok(Err(failed(
                    "Cannot preserve the file's access control during replacement.",
                    json!({"code": "write_error"}),
                )));
            }
            Err(error) => return Ok(Err(write_failure(&error, display, false))),
        }
    }
    Cancelled::check(cancel)?;
    if !target.staged_owned(&staged, &temporary.file) {
        return Ok(Err(failed(
            "Staged file was replaced during preparation.",
            json!({"code": "write_error"}),
        )));
    }
    let committed = target.install(&staged, &temporary.file, original.is_some());
    if let Err(error) = committed {
        return Ok(Err(match error {
            TargetError::Refused => refused(path),
            TargetError::Io(error)
                if original.is_none() && error.kind() == ErrorKind::AlreadyExists =>
            {
                failed(
                    "Read the existing file before overwriting it.",
                    json!({"code": "text_binding_required"}),
                )
            }
            TargetError::Io(error) => write_failure(&error, display, false),
        }));
    }
    drop(temporary);
    #[cfg(unix)]
    return Ok(match sync_parent(target, path, display)? {
        Ok(()) => Ok(None),
        Err(result) => Err(result),
    });
    #[cfg(not(unix))]
    Ok(Ok(warning))
}

#[cfg(unix)]
fn write_new_file(
    target: &Target,
    bytes: &[u8],
    display: &str,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: super::MutationHooks,
) -> Result<Result<(), ToolResult>, Cancelled> {
    let path = target.path();
    let new_file = match NewFile::new(target) {
        Ok(new_file) => new_file,
        Err(TargetError::Refused) => return Ok(Err(refused(path))),
        Err(TargetError::Io(error)) => return Ok(Err(write_failure(&error, display, false))),
    };
    #[cfg(all(test, target_os = "linux"))]
    let mut hooks = hooks;
    #[cfg(target_os = "linux")]
    match new_file.create_anonymous() {
        Ok(Some(file)) => {
            let publication = match publish_anonymous_new(
                &new_file,
                file,
                bytes,
                display,
                cancel,
                #[cfg(test)]
                super::MutationHooks {
                    before_commit: hooks.before_commit.take(),
                    before_sync: hooks.before_sync.clone(),
                },
            )? {
                Ok(publication) => publication,
                Err(result) => return Ok(Err(result)),
            };
            if let AnonymousPublication::Published = publication {
                return Ok(Ok(()));
            }
        }
        Ok(None) => {}
        Err(TargetError::Refused) => return Ok(Err(refused(path))),
        Err(TargetError::Io(error)) => return Ok(Err(write_failure(&error, display, false))),
    }
    publish_named_new(
        &new_file,
        bytes,
        display,
        cancel,
        #[cfg(test)]
        hooks,
    )
}

#[cfg(target_os = "linux")]
enum AnonymousPublication {
    Published,
    Unsupported,
}

#[cfg(target_os = "linux")]
fn anonymous_publication_unsupported(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EOPNOTSUPP | libc::EXDEV | libc::EINVAL | libc::ENOENT)
    )
}

#[cfg(target_os = "linux")]
fn publish_anonymous_new(
    new_file: &NewFile<'_>,
    mut file: std::fs::File,
    bytes: &[u8],
    display: &str,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: super::MutationHooks,
) -> Result<Result<AnonymousPublication, ToolResult>, Cancelled> {
    let path = new_file.path();
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        return Ok(Err(write_failure(&error, display, false)));
    }
    #[cfg(test)]
    if let Some(hook) = hooks.before_commit {
        hook(path);
    }
    Cancelled::check(cancel)?;
    if let Err(error) = new_file.strip_tmpfile_umask(&file) {
        return Ok(Err(match error {
            TargetError::Refused => refused(path),
            TargetError::Io(error) => write_failure(&error, display, false),
        }));
    }
    match new_file.publish_anonymous(&file) {
        Ok(()) => {}
        Err(TargetError::Refused) => return Ok(Err(refused(path))),
        Err(TargetError::Io(error)) if error.kind() == ErrorKind::AlreadyExists => {
            return Ok(Err(failed(
                "Read the existing file before overwriting it.",
                json!({"code": "text_binding_required"}),
            )));
        }
        Err(TargetError::Io(error)) if anonymous_publication_unsupported(&error) => {
            return Ok(Ok(AnonymousPublication::Unsupported));
        }
        Err(TargetError::Io(error)) => return Ok(Err(write_failure(&error, display, false))),
    }
    #[cfg(test)]
    if let Some(hook) = hooks.before_sync {
        hook(path);
    }
    let synced = new_file.sync();
    if !new_file.published_at_target(&file) {
        return Ok(Err(path_not_written(display)));
    }
    if let Err(error) = synced {
        return Ok(Err(sync_failure(error, path, display)));
    }
    Ok(Ok(AnonymousPublication::Published))
}

#[cfg(unix)]
fn publish_named_new(
    new_file: &NewFile<'_>,
    bytes: &[u8],
    display: &str,
    cancel: &CancellationToken,
    #[cfg(test)] hooks: super::MutationHooks,
) -> Result<Result<(), ToolResult>, Cancelled> {
    let path = new_file.path();
    let staged = std::ffi::OsString::from(format!(".dim-write-{}", uuid::Uuid::new_v4()));
    let file = match new_file.create_staged(&staged) {
        Ok(file) => file,
        Err(TargetError::Refused) => return Ok(Err(refused(path))),
        Err(TargetError::Io(error)) => return Ok(Err(write_failure(&error, display, false))),
    };
    let mut temporary = Temporary {
        target: new_file.target,
        #[cfg(target_os = "linux")]
        below: Some(new_file),
        name: staged.clone(),
        file,
    };
    if let Err(error) = temporary
        .file
        .write_all(bytes)
        .and_then(|()| temporary.file.sync_all())
    {
        return Ok(Err(write_failure(&error, display, false)));
    }
    #[cfg(test)]
    if let Some(hook) = hooks.before_commit {
        hook(path);
    }
    Cancelled::check(cancel)?;
    if !new_file.staged_owned(&staged, &temporary.file) {
        return Ok(Err(failed(
            "Staged file was replaced during preparation.",
            json!({"code": "write_error"}),
        )));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let replaced = match new_file.prepare(&temporary.file) {
        Ok(replaced) => replaced,
        Err(error) => {
            return Ok(Err(match error {
                TargetError::Refused => refused(path),
                TargetError::Io(error) => write_failure(&error, display, false),
            }));
        }
    };
    if let Err(error) = new_file.install(&staged, &temporary.file) {
        let mut result = match error {
            TargetError::Refused => refused(path),
            TargetError::Io(error) if error.kind() == ErrorKind::AlreadyExists => failed(
                "Read the existing file before overwriting it.",
                json!({"code": "text_binding_required"}),
            ),
            TargetError::Io(error) => write_failure(&error, display, false),
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(replaced) = replaced
            && let Err(error) = new_file.restore_staging_mode(&temporary.file, replaced)
            && let ToolContent::Text(content) = &mut result.content
        {
            content.push_str(&format!(
                "\nThe staging entry could not be restored to its starting mode: {error}"
            ));
        }
        return Ok(Err(result));
    }
    temporary.remove_name();
    #[cfg(test)]
    if let Some(hook) = hooks.before_sync {
        hook(path);
    }
    let synced = new_file.sync();
    if !new_file.published_at_target(&temporary.file) {
        return Ok(Err(path_not_written(display)));
    }
    drop(temporary);
    if let Err(error) = synced {
        return Ok(Err(sync_failure(error, path, display)));
    }
    Ok(Ok(()))
}

#[cfg(unix)]
fn path_not_written(display: &str) -> ToolResult {
    failed(
        format!(
            "The parent directory was renamed during the write, so the file was not published at {display}. Write the file again."
        ),
        json!({ "code": "write_error" }),
    )
}

#[cfg(unix)]
fn sync_failure(error: TargetError, path: &Path, display: &str) -> ToolResult {
    match error {
        TargetError::Refused => refused(path),
        TargetError::Io(error) => write_failure(&error, display, true),
    }
}

#[cfg(unix)]
fn sync_parent(
    target: &Target,
    path: &Path,
    display: &str,
) -> Result<Result<(), ToolResult>, Cancelled> {
    match target.sync_parent() {
        Ok(()) => Ok(Ok(())),
        Err(error) => Ok(Err(sync_failure(error, path, display))),
    }
}

#[cfg(unix)]
fn metadata_revision(file: &std::fs::File) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(format!(
        "{}:{}:{}:{}:{}",
        m.ctime(),
        m.ctime_nsec(),
        m.uid(),
        m.gid(),
        m.mode()
    )
    .into_bytes())
}

#[cfg(windows)]
fn metadata_revision(file: &std::fs::File) -> std::io::Result<Vec<u8>> {
    crate::file_storage::windows::workspace_security_revision(file)
}

#[cfg(target_os = "macos")]
const COPYFILE_OMIT_FLAGS: u32 = 0x0000_0040 | 0x0000_0080 | 0x0008_0000 | 0x0010_0000;

fn preserve_metadata(source: &std::fs::File, target: &std::fs::File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        use std::os::macos::fs::MetadataExt;
        if unsafe {
            libc::fcopyfile(
                source.as_raw_fd(),
                target.as_raw_fd(),
                std::ptr::null_mut(),
                libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let flags = source.metadata()?.st_flags() & !COPYFILE_OMIT_FLAGS;
        if flags != 0 {
            let _ = unsafe { libc::fchflags(target.as_raw_fd(), flags) };
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::collections::BTreeMap;
        use std::os::fd::AsRawFd;
        let read = |file: &std::fs::File| -> std::io::Result<BTreeMap<Vec<u8>, Vec<u8>>> {
            let fd = file.as_raw_fd();
            let size = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0) };
            if size < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut names = vec![0u8; (size as usize).max(1)];
            let size = unsafe { libc::flistxattr(fd, names.as_mut_ptr().cast(), names.len()) };
            if size < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut attributes = BTreeMap::new();
            for name in names[..size as usize].split_inclusive(|b| *b == 0) {
                let size =
                    unsafe { libc::fgetxattr(fd, name.as_ptr().cast(), std::ptr::null_mut(), 0) };
                if size < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let mut value = vec![0u8; (size as usize).max(1)];
                let size = unsafe {
                    libc::fgetxattr(
                        fd,
                        name.as_ptr().cast(),
                        value.as_mut_ptr().cast(),
                        value.len(),
                    )
                };
                if size < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                value.truncate(size as usize);
                attributes.insert(name.to_vec(), value);
            }
            Ok(attributes)
        };
        let (wanted, inherited) = (read(source)?, read(target)?);
        for name in inherited.keys().filter(|name| !wanted.contains_key(*name)) {
            if unsafe { libc::fremovexattr(target.as_raw_fd(), name.as_ptr().cast()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        for (name, value) in wanted {
            if inherited.get(&name) == Some(&value) {
                continue;
            }
            if unsafe {
                libc::fsetxattr(
                    target.as_raw_fd(),
                    name.as_ptr().cast(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    #[cfg(windows)]
    let _ = (source, target);
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    return Err(std::io::ErrorKind::Unsupported.into());
    Ok(())
}

pub(super) fn same_identity(a: &std::fs::File, b: &std::fs::File) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (a.metadata()?, b.metadata()?);
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let info = |file: &std::fs::File| -> std::io::Result<BY_HANDLE_FILE_INFORMATION> {
            let mut info = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(info)
        };
        let (a, b) = (info(a)?, info(b)?);
        Ok(a.dwVolumeSerialNumber == b.dwVolumeSerialNumber
            && a.nFileIndexHigh == b.nFileIndexHigh
            && a.nFileIndexLow == b.nFileIndexLow)
    }
}

fn write_failure(error: &std::io::Error, display: &str, may_have_modified: bool) -> ToolResult {
    let warning = if may_have_modified {
        "\nThe file may have been partially written. Read it before retrying."
    } else {
        ""
    };
    let (code, message) = if is_locked(error) {
        (
            "file_locked",
            format!(
                "File is locked by another process: {display}. Close the process that is using it and retry.{warning}"
            ),
        )
    } else if error.kind() == ErrorKind::PermissionDenied {
        (
            "permission_denied",
            format!("Permission denied: {display}{warning}"),
        )
    } else if error.kind() == ErrorKind::StorageFull {
        (
            "no_space_left",
            format!("No space left on device: {display}.{warning}"),
        )
    } else {
        (
            "write_error",
            format!("Failed to write file: {error}.{warning}"),
        )
    };
    let mut structured = json!({ "code": code });
    if may_have_modified {
        structured["mayHaveModified"] = json!(true);
    }
    let mut result = failed(message, structured);
    if may_have_modified {
        result.effects = Some(vec![ToolEffect::FileWritten {
            path: display.to_owned(),
        }]);
    }
    result
}

const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;

fn is_locked(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::ResourceBusy
        || (cfg!(windows)
            && matches!(
                error.raw_os_error(),
                Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
            ))
}
