use super::super::file_reads::{FileReads, TextEncoding, TextFileBinding};
use super::codec::{self, CodecError};
use super::{
    Access, Cancelled, FileTools, NotRegular, PathError, Target, TargetError, blocking, cancelled,
    failed, field, hex, invalid_input, js_len, not_regular, object, refused, resolve_path,
    succeeded,
};
use crate::file_storage::images::{self, ImageKind, ImageRefusal, ImageSize, ScaledImage, Sniffed};
use crate::host::{BLOB_REF_PREFIX, HostError, SessionFileErrorCode, SessionFiles};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_types::{
    ImageSource, ImageSourceType, JsonObject, ToolContent, ToolContentBlock, ToolResult,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

const READ_MAX_LINES: u64 = 10_000;
const DEFAULT_READ_LINES: u64 = 2000;
const READ_RESULT_MAX_UTF16_UNITS: usize = 256 * 1024;
const READ_INLINE_MAX_UTF16_UNITS: usize = 30_000;
const READ_OFFLOAD_PREVIEW_UTF16_UNITS: usize = 2_000;
const MAX_UTF8_BYTES_PER_UTF16_UNIT: usize = 3;
const READ_WINDOW_ENVELOPE_BYTES: usize = 4096;
const _: () = assert!(
    READ_RESULT_MAX_UTF16_UNITS * MAX_UTF8_BYTES_PER_UTF16_UNIT + READ_WINDOW_ENVELOPE_BYTES
        <= crate::file_storage::MAX_STAGED_SESSION_FILE_BYTES as usize
);
const DETECT_BYTES: usize = 4096;
const CHUNK_BYTES: usize = 64 * 1024;
const BLOB_OUTPUT_READ_CHUNK_BYTES: u64 = 1024 * 1024;

const BINARY_EXTENSIONS: &[&str] = &[
    "zip", "gz", "tar", "bz2", "xz", "7z", "rar", "exe", "dll", "so", "dylib", "bin", "wasm",
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "class", "pyc", "pyo", "o", "obj", "a",
    "lib", "ttf", "otf", "woff", "woff2", "eot", "ico", "sqlite", "db",
];

pub(super) fn definition() -> Value {
    json!({
        "name": "read",
        "description": "Read a file from the filesystem. Text comes back with line numbers; use offset and limit for large files. A PNG, JPEG, WebP or GIF image comes back with one line giving its path and pixel size, and as an image itself when the model accepts images in that format; otherwise it comes back as an img: reference or an omission placeholder.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path to read." },
                "offset": { "type": "number", "description": "Starting line number (1-indexed). Default: 1." },
                "limit": { "type": "number", "description": format!("Maximum number of lines to return. Default: {DEFAULT_READ_LINES}; values above {READ_MAX_LINES} are clamped to it.") },
                "encoding": { "type": "string" },
                "env": { "type": "string", "description": "Optional execution environment ID when multiple environments are available in this session. Defaults to the session default environment." },
            },
            "required": ["path"],
        },
        "source": "builtin",
        "risk": "read_filesystem",
    })
}

struct Input {
    path: String,
    requested_offset: Option<u64>,
    requested_limit: Option<u64>,
    limit: u64,
    clamped_from: Option<u64>,
    encoding: Option<String>,
}

impl Input {
    fn offset(&self) -> u64 {
        self.requested_offset.unwrap_or(1)
    }

    fn window_given(&self) -> bool {
        self.requested_offset.is_some() || self.requested_limit.is_some()
    }
}

fn parse(input: &JsonObject) -> Result<Input, ToolResult> {
    let Some(Value::String(path)) = field(input, "path").filter(|path| path.as_str() != Some(""))
    else {
        return Err(invalid_input("read requires a non-empty string path."));
    };
    let requested_offset = match field(input, "offset") {
        None => None,
        Some(value) => Some(
            positive_integer(value)
                .ok_or_else(|| invalid_input("read offset must be a positive integer (>= 1)."))?,
        ),
    };
    let requested_limit = match field(input, "limit") {
        None => None,
        Some(value) => Some(
            positive_integer(value)
                .ok_or_else(|| invalid_input("read limit must be a positive integer (>= 1)."))?,
        ),
    };
    let limit = requested_limit
        .unwrap_or(DEFAULT_READ_LINES)
        .min(READ_MAX_LINES);
    let clamped_from = requested_limit.filter(|limit| *limit > READ_MAX_LINES);
    let encoding = match field(input, "encoding") {
        None => None,
        Some(Value::String(name)) if !name.trim().is_empty() => Some(name.clone()),
        Some(_) => {
            return Err(invalid_input(
                "read encoding must be a non-empty string when provided.",
            ));
        }
    };
    Ok(Input {
        path: path.clone(),
        requested_offset,
        requested_limit,
        limit,
        clamped_from,
        encoding,
    })
}

fn positive_integer(value: &Value) -> Option<u64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (number.fract() == 0.0 && number >= 1.0 && number <= u64::MAX as f64).then_some(number as u64)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceReadReply {
    pub result: ToolResult,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<TextFileBinding>,
}

pub(super) async fn op(
    fs: &super::WorkspaceFs,
    cwd: &Path,
    input: &JsonObject,
    cancel: CancellationToken,
) -> Result<WorkspaceReadReply, HostError> {
    let input = match parse(input) {
        Ok(input) => input,
        Err(result) => {
            return Ok(WorkspaceReadReply {
                result,
                path: String::new(),
                binding: None,
            });
        }
    };
    let (cwd, home, boundary, decode_budget) = (
        cwd.to_owned(),
        fs.home().to_owned(),
        fs.boundary.clone(),
        fs.image_decode_budget().clone(),
    );
    let outcome = blocking(move || {
        let path = match resolve_path(&cwd, &home, boundary.as_ref(), Access::Read, &input.path) {
            Ok(path) => path,
            Err(PathError::Refused(path)) => {
                return Ok((refused(&path), path, None));
            }
            Err(PathError::Message(message)) => {
                return Ok((invalid_input(message), PathBuf::new(), None));
            }
        };
        if path.as_os_str().to_str().is_none() {
            return Ok((
                super::failed(
                    format!(
                        "The resolved read target is not representable text: {}",
                        input.path
                    ),
                    serde_json::json!({ "code": "unrepresentable_path" }),
                ),
                PathBuf::new(),
                None,
            ));
        }
        let target = match Target::for_read(&path, boundary.is_some()) {
            Ok(target) => target,
            Err(TargetError::Refused) => return Ok((refused(&path), path, None)),
            Err(TargetError::Io(error)) => {
                return Ok((stat_failure(&error, &path, &input.path), path, None));
            }
        };
        read_text(&input, &target, &decode_budget, &cancel)
            .map(|(result, binding)| (result, path.clone(), binding.map(|(_, binding)| binding)))
    })
    .await?
    .map_err(|Cancelled| cancelled())?;
    let (result, path, binding) = outcome;
    Ok(WorkspaceReadReply {
        result,
        path: path.to_string_lossy().into_owned(),
        binding,
    })
}

pub(super) async fn run(
    tools: &FileTools,
    env: &super::FileEnv<'_>,
    call_id: &str,
    input: &JsonObject,
    reads: &FileReads,
    cancel: CancellationToken,
) -> Result<ToolResult, super::FsHostError> {
    let established = reads.established();
    let reply = if env.target.is_local()
        && input
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|raw| raw.starts_with(BLOB_REF_PREFIX))
    {
        read_blob(tools, env, input, cancel.clone()).await?
    } else {
        match env.host.as_ref() {
            Some(host) => {
                host.read(env.cwd, input.clone(), env.boundary.clone(), cancel.clone())
                    .await?
            }
            None => op(&tools.fs, env.cwd, input, cancel.clone())
                .await
                .map_err(super::FsHostError::Host)?,
        }
    };
    let result = offload(tools, env, call_id, reply.result, &cancel).await?;
    if let (Some(binding), path) = (reply.binding, reply.path)
        && !path.is_empty()
    {
        reads.set(super::reads_key(env.target, &path), binding, established);
    }
    Ok(result)
}

enum BlobReadTarget<'a> {
    SessionFile {
        file_id: &'a str,
        name: Option<&'a str>,
    },
    ExecOutput {
        name: &'a str,
    },
}

fn valid_blob_name_segment(segment: &str) -> bool {
    !segment.is_empty() && !matches!(segment, "." | "..") && !segment.contains(['/', '\\', '\0'])
}

fn parse_blob_read_target(raw: &str) -> Option<BlobReadTarget<'_>> {
    if let Some(rest) = raw.strip_prefix("blob:session-files/") {
        let (file_id, name) = match rest.split_once('/') {
            Some((file_id, name)) => (file_id, Some(name)),
            None => (rest, None),
        };
        uuid::Uuid::parse_str(file_id).ok()?;
        if let Some(name) = name
            && !valid_blob_name_segment(name)
        {
            return None;
        }
        return Some(BlobReadTarget::SessionFile { file_id, name });
    }
    if let Some(rest) = raw.strip_prefix("blob:exec-output/") {
        let (session_segment, name) = rest.split_once('/')?;
        if !valid_blob_name_segment(session_segment) || !valid_blob_name_segment(name) {
            return None;
        }
        return Some(BlobReadTarget::ExecOutput { name });
    }
    None
}

async fn fetch_session_file_bytes(
    files: &SessionFiles,
    session_id: &str,
    file_id: &str,
    display: &str,
    cancel: &CancellationToken,
) -> Result<Result<Vec<u8>, ToolResult>, super::FsHostError> {
    let mut bytes = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(super::FsHostError::Host(cancelled()));
        }
        let chunk = match AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
            .read(
                session_id.to_owned(),
                file_id.to_owned(),
                bytes.len() as u64,
                cancel.clone(),
            )
            .await
        {
            Ok(chunk) => chunk,
            Err(error) => {
                return match error.code {
                    SessionFileErrorCode::Cancelled => Err(super::FsHostError::Host(cancelled())),
                    SessionFileErrorCode::NotFound
                    | SessionFileErrorCode::Missing
                    | SessionFileErrorCode::Disappeared => Ok(Err(blob_not_found(display))),
                    _ => Ok(Err(failed(
                        format!("Failed to read file: {}", error.message),
                        json!({ "code": "read_error" }),
                    ))),
                };
            }
        };
        if chunk.is_empty() {
            return Ok(Ok(bytes));
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > crate::file_storage::MAX_STAGED_SESSION_FILE_BYTES {
            return Ok(Err(failed(
                format!("Stored file exceeds read limit: {display}"),
                json!({ "code": "read_error" }),
            )));
        }
    }
}

async fn fetch_exec_output_bytes(
    files: &SessionFiles,
    session_id: &str,
    output_ref: &str,
    cancel: &CancellationToken,
) -> Result<Result<Vec<u8>, ToolResult>, super::FsHostError> {
    let mut bytes = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(super::FsHostError::Host(cancelled()));
        }
        let range = match AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
            .read_output_range(
                session_id.to_owned(),
                output_ref.to_owned(),
                bytes.len() as u64,
                BLOB_OUTPUT_READ_CHUNK_BYTES,
                cancel.clone(),
            )
            .await
        {
            Ok(range) => range,
            Err(error) => {
                return match error.code {
                    SessionFileErrorCode::Cancelled => Err(super::FsHostError::Host(cancelled())),
                    SessionFileErrorCode::NotFound
                    | SessionFileErrorCode::Missing
                    | SessionFileErrorCode::Disappeared => Ok(Err(blob_not_found(output_ref))),
                    _ => Ok(Err(failed(
                        format!("Failed to read file: {}", error.message),
                        json!({ "code": "read_error" }),
                    ))),
                };
            }
        };
        if range.bytes.is_empty() {
            return Ok(Ok(bytes));
        }
        bytes.extend_from_slice(&range.bytes);
        if bytes.len() as u64 >= range.total_bytes {
            return Ok(Ok(bytes));
        }
        if bytes.len() as u64 > crate::host_platform::output::OUTPUT_FILE_BYTE_LIMIT {
            return Ok(Err(failed(
                format!("Stored output exceeds read limit: {output_ref}"),
                json!({ "code": "read_error" }),
            )));
        }
    }
}

fn blob_not_found(display: &str) -> ToolResult {
    failed(
        format!("File not found: {display}"),
        json!({ "code": "file_not_found" }),
    )
}

async fn read_blob(
    tools: &FileTools,
    env: &super::FileEnv<'_>,
    input: &JsonObject,
    cancel: CancellationToken,
) -> Result<WorkspaceReadReply, super::FsHostError> {
    let input = match parse(input) {
        Ok(input) => input,
        Err(result) => {
            return Ok(WorkspaceReadReply {
                result,
                path: String::new(),
                binding: None,
            });
        }
    };
    let Some(files) = env.session_files else {
        return Ok(WorkspaceReadReply {
            result: blob_not_found(&input.path),
            path: String::new(),
            binding: None,
        });
    };
    let Some(target) = parse_blob_read_target(&input.path) else {
        return Ok(WorkspaceReadReply {
            result: blob_not_found(&input.path),
            path: String::new(),
            binding: None,
        });
    };
    let (fetched, extension) = match target {
        BlobReadTarget::SessionFile { file_id, name } => {
            let ext = name
                .and_then(|n| Path::new(n).extension())
                .map(|ext| ext.to_string_lossy().to_lowercase());
            let fetched =
                fetch_session_file_bytes(files, env.session_id, file_id, &input.path, &cancel)
                    .await?;
            (fetched, ext)
        }
        BlobReadTarget::ExecOutput { name } => {
            let ext = Path::new(name)
                .extension()
                .map(|ext| ext.to_string_lossy().to_lowercase());
            let fetched =
                fetch_exec_output_bytes(files, env.session_id, &input.path, &cancel).await?;
            (fetched, ext)
        }
    };
    let bytes = match fetched {
        Ok(bytes) => bytes,
        Err(result) => {
            return Ok(WorkspaceReadReply {
                result,
                path: String::new(),
                binding: None,
            });
        }
    };
    let decode_budget = tools.fs.image_decode_budget().clone();
    let result = blocking(move || {
        let size = bytes.len() as u64;
        let mut cursor = std::io::Cursor::new(bytes);
        read_from_reader(
            &mut cursor,
            size,
            extension.as_deref(),
            &input,
            &decode_budget,
            &cancel,
        )
        .map(|(result, _)| result)
    })
    .await
    .map_err(super::FsHostError::Host)?
    .map_err(|Cancelled| super::FsHostError::Host(cancelled()))?;
    Ok(WorkspaceReadReply {
        result,
        path: String::new(),
        binding: None,
    })
}

async fn offload(
    tools: &FileTools,
    env: &super::FileEnv<'_>,
    call_id: &str,
    result: ToolResult,
    cancel: &CancellationToken,
) -> Result<ToolResult, super::FsHostError> {
    let ToolContent::Text(content) = &result.content else {
        return Ok(result);
    };
    if result.is_error == Some(true) || js_len(content) <= READ_INLINE_MAX_UTF16_UNITS {
        return Ok(result);
    }
    let output_path = if env.target.is_local() {
        let dir = tools.output_dir.clone();
        let path = dir.join(format!(
            "read-{}-{}.txt",
            file_safe(call_id),
            uuid::Uuid::new_v4()
        ));
        let (text, target) = (content.clone(), path.clone());
        blocking(move || {
            let mut directory = std::fs::DirBuilder::new();
            directory.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
            directory.create(&dir)?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            std::io::Write::write_all(&mut options.open(&target)?, text.as_bytes())
        })
        .await
        .map_err(super::FsHostError::Host)?
        .map_err(|error| {
            super::FsHostError::Host(HostError::failed(format!(
                "Failed to write read output: {error}"
            )))
        })?;
        path.to_string_lossy().into_owned()
    } else {
        let Some(super::FsHost::Remote(remote)) = env.host.as_ref() else {
            return Err(super::FsHostError::Offline(env.target.clone()));
        };
        let session_id = if env.session_id.is_empty() {
            "session"
        } else {
            env.session_id
        };
        let staged = remote
            .stage_session_file(
                &crate::file_storage::StageSessionFileRequest {
                    session_id: crate::environment::sanitize_stage_name(session_id),
                    key: crate::environment::sanitize_stage_name(&format!("read-{call_id}")),
                    name: format!("{}.txt", uuid::Uuid::new_v4()),
                    read_only: true,
                },
                content.as_bytes().to_vec(),
                cancel,
            )
            .await
            .map_err(super::remote_host_error)?;
        staged.path
    };
    let preview = js_prefix(content, READ_OFFLOAD_PREVIEW_UTF16_UNITS);
    let mut structured = result.structured_content.clone().unwrap_or_default();
    structured.insert("offloaded".into(), Value::Bool(true));
    structured.insert("outputPath".into(), Value::String(output_path.clone()));
    if !env.target.is_local() || env.show_env {
        structured.insert("env".into(), Value::String(env.target.as_str().to_owned()));
    }
    let body = format!(
        "Read output too large ({} bytes). Full output: {output_path}\n\nPreview (first {READ_OFFLOAD_PREVIEW_UTF16_UNITS} chars):\n{preview}",
        content.len()
    );
    let text = if env.show_env {
        format!("Env: {}\n{body}", env.target.as_str())
    } else {
        body
    };
    Ok(ToolResult {
        content: ToolContent::Text(text),
        structured_content: Some(structured),
        ..result
    })
}

fn js_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, ch) in text.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

fn file_safe(id: &str) -> String {
    id.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

type Outcome = (ToolResult, Option<(PathBuf, TextFileBinding)>);

fn read_text(
    input: &Input,
    target: &Target,
    decode_budget: &images::ImageDecodeBudget,
    cancel: &CancellationToken,
) -> Result<Outcome, Cancelled> {
    let done = |result| Ok((result, None));
    let display = &input.path;
    let path = target.path().to_owned();
    let stat = match target.stat() {
        Ok(Some(stat)) => stat,
        Ok(None) => {
            return done(stat_failure(
                &std::io::Error::from(ErrorKind::NotFound),
                &path,
                display,
            ));
        }
        Err(TargetError::Refused) => return done(refused(&path)),
        Err(TargetError::Io(error)) => return done(stat_failure(&error, &path, display)),
    };
    Cancelled::check(cancel)?;
    if stat.directory {
        return done(failed(
            format!("Cannot read directory: {display}"),
            json!({ "code": "is_directory" }),
        ));
    }
    let mut file = match target.open_regular() {
        Ok(Ok(file)) => file,
        Ok(Err(NotRegular)) => return done(not_regular(display)),
        Err(TargetError::Refused) => return done(refused(&path)),
        Err(TargetError::Io(error)) => return done(open_failure(&error, display)),
    };
    let size = match file.metadata() {
        Ok(opened) => opened.len(),
        Err(error) => return done(open_failure(&error, display)),
    };
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase());
    let (result, binding) = read_from_reader(
        &mut file,
        size,
        extension.as_deref(),
        input,
        decode_budget,
        cancel,
    )?;
    Ok((result, binding.map(|binding| (path, binding))))
}

fn read_from_reader<R: Read + Seek>(
    file: &mut R,
    size: u64,
    extension: Option<&str>,
    input: &Input,
    decode_budget: &images::ImageDecodeBudget,
    cancel: &CancellationToken,
) -> Result<(ToolResult, Option<TextFileBinding>), Cancelled> {
    let done = |result| Ok((result, None));
    let display = &input.path;
    let mut head = Vec::with_capacity(DETECT_BYTES);
    if let Err(error) = (&mut *file)
        .take(DETECT_BYTES as u64)
        .read_to_end(&mut head)
    {
        return done(open_failure(&error, display));
    }
    Cancelled::check(cancel)?;
    if let Some(sniffed) = images::sniff(&head) {
        return match sniffed {
            Sniffed::Image(_) => Ok((
                read_image(file, display, size, input, decode_budget, cancel)?,
                None,
            )),
            Sniffed::Unsupported(name) => done(unsupported_image(display, name)),
        };
    }
    if extension.is_some_and(|extension| BINARY_EXTENSIONS.contains(&extension)) {
        return done(binary(display));
    }
    let resolved = match codec::resolve_encoding(&head, input.encoding.as_deref()) {
        Ok(resolved) => resolved,
        Err(error) => return done(error.into_result()),
    };
    if !matches!(
        resolved.encoding,
        TextEncoding::Utf16Le | TextEncoding::Utf16Be
    ) && head.contains(&0)
    {
        return done(binary(display));
    }
    let content_bytes = size.saturating_sub(codec::bom_bytes(resolved.bom).len() as u64);
    if content_bytes > 0 && input.offset() > content_bytes {
        return done(offset_out_of_range(input.offset()));
    }
    let text = match stream_text(file, display, &resolved, input, cancel)? {
        Ok(text) => text,
        Err(result) => return done(result),
    };
    Cancelled::check(cancel)?;
    let binding = TextFileBinding {
        raw_revision: text.revision,
        encoding: resolved.encoding,
        encoding_source: resolved.source,
        bom: resolved.bom,
        eol: text.eol,
    };
    let mut structured = json!({
        "path": display,
        "size": size,
        "revision": hex(&binding.raw_revision),
        "encoding": codec::encoding_json(&binding.encoding),
        "encodingSource": codec::source_str(binding.encoding_source),
        "bom": codec::bom_str(binding.bom),
        "eol": codec::eol_str(binding.eol),
    });
    if !text.has_content {
        return Ok((succeeded("", structured), Some(binding)));
    }
    if input.offset() > text.total_lines {
        return done(offset_out_of_range(input.offset()));
    }
    structured["kind"] = json!("text");
    let content = render_window(&text.window, input, text.total_lines);
    Ok((succeeded(content, structured), Some(binding)))
}

struct StreamedText {
    window: Vec<String>,
    has_content: bool,
    revision: [u8; 32],
    total_lines: u64,
    eol: super::super::file_reads::Eol,
}

fn stream_text<R: Read + Seek>(
    file: &mut R,
    display: &str,
    resolved: &codec::ResolvedEncoding,
    input: &Input,
    cancel: &CancellationToken,
) -> Result<Result<StreamedText, ToolResult>, Cancelled> {
    let first = input.offset();
    let last_line = input.offset().saturating_add(input.limit - 1);
    let read_error = |error: std::io::Error| {
        failed(
            format!("Failed to read file: {error}"),
            json!({ "code": "read_error" }),
        )
    };
    if let Err(error) = file.seek(SeekFrom::Start(0)) {
        return Ok(Err(read_error(error)));
    }
    let mut decoder = codec::encoding_rs_of(&resolved.encoding).new_decoder_without_bom_handling();
    let mut hash = Sha256::new();
    let mut window: Vec<String> = Vec::new();
    let (mut line_no, mut current, mut current_units, mut kept_units) =
        (1u64, String::new(), 0usize, 0usize);
    let mut decoded = String::new();
    let mut buffer = vec![0; CHUNK_BYTES];
    let mut skip = codec::bom_bytes(resolved.bom).len();
    let (mut lines, mut crlf, mut lone_lf) = (0u64, 0u64, 0u64);
    let (mut has_content, mut last_is_newline, mut previous_cr) = (false, false, false);
    let mut collecting = true;
    let finish_line =
        |line: &mut String, units: &mut usize, kept: &mut usize, window: &mut Vec<String>| {
            let text = std::mem::take(line);
            let text = text.strip_suffix('\r').map(str::to_owned).unwrap_or(text);
            *kept += *units + 1;
            *units = 0;
            window.push(text);
            *kept > READ_RESULT_MAX_UTF16_UNITS
        };
    loop {
        Cancelled::check(cancel)?;
        let read = match file.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Ok(Err(read_error(error))),
        };
        let last = read == 0;
        let chunk = &buffer[..read];
        hash.update(chunk);
        let body = &chunk[skip.min(chunk.len())..];
        skip = skip.saturating_sub(chunk.len());
        decoded.clear();
        if codec::decode_chunk(&mut decoder, body, last, &mut decoded).is_err() {
            return Ok(Err(invalid_bytes(&resolved.encoding).into_result()));
        }
        if decoded.contains('\0') {
            return Ok(Err(binary(display)));
        }
        if !decoded.is_empty() {
            has_content = true;
            last_is_newline = decoded.ends_with('\n');
        }
        for ch in decoded.chars() {
            let in_window = collecting && line_no >= first && line_no <= last_line;
            if ch == '\n' {
                if previous_cr {
                    crlf += 1;
                } else {
                    lone_lf += 1;
                }
                lines += 1;
                if in_window
                    && finish_line(
                        &mut current,
                        &mut current_units,
                        &mut kept_units,
                        &mut window,
                    )
                {
                    collecting = false;
                }
                line_no += 1;
                if line_no > last_line {
                    collecting = false;
                }
            } else if in_window && current_units <= READ_RESULT_MAX_UTF16_UNITS {
                current.push(ch);
                current_units += ch.len_utf16();
            }
            previous_cr = ch == '\r';
        }
        if last {
            break;
        }
    }
    if collecting && has_content && !last_is_newline && line_no >= first && line_no <= last_line {
        finish_line(
            &mut current,
            &mut current_units,
            &mut kept_units,
            &mut window,
        );
    }
    let total_lines = match (has_content, last_is_newline) {
        (false, _) => 0,
        (true, true) => lines,
        (true, false) => lines + 1,
    };
    let eol = match (crlf, lone_lf) {
        (0, 0) => super::super::file_reads::Eol::None,
        (_, 0) => super::super::file_reads::Eol::Crlf,
        (0, _) => super::super::file_reads::Eol::Lf,
        _ => super::super::file_reads::Eol::Mixed,
    };
    Ok(Ok(StreamedText {
        window,
        has_content,
        revision: hash.finalize().into(),
        total_lines,
        eol,
    }))
}

fn offset_out_of_range(offset: u64) -> ToolResult {
    failed(
        format!("Read offset {offset} exceeds file length."),
        json!({ "code": "offset_out_of_range" }),
    )
}

fn invalid_bytes(encoding: &TextEncoding) -> CodecError {
    match encoding {
        TextEncoding::Legacy { name, .. } => CodecError::new(
            "text_encoding_required",
            format!("File bytes are not valid {name} text."),
        ),
        _ => CodecError::new(
            "text_encoding_required",
            "File bytes are not valid for the selected text encoding. Specify the correct encoding and read again.",
        ),
    }
}

fn render_window(window: &[String], input: &Input, total_lines: u64) -> String {
    let start = input.offset();
    let end = start.saturating_add(input.limit - 1).min(total_lines);
    let records: Vec<String> = window
        .iter()
        .enumerate()
        .map(|(index, line)| format!("{}\t{line}", start + index as u64))
        .collect();
    let mut shown = records.len();
    let mut budget = 0;
    for (index, record) in records.iter().enumerate() {
        budget += js_len(record) + usize::from(index > 0);
        if budget > READ_RESULT_MAX_UTF16_UNITS {
            if index == 0 {
                return format!(
                    "Line {start} exceeds the safe read budget and is truncated. The rest of this line is not included; a line-based offset cannot retrieve it. Use exec to inspect it in smaller chunks.\n\n{}",
                    js_prefix(record, READ_RESULT_MAX_UTF16_UNITS)
                );
            }
            shown = index;
            break;
        }
    }
    let budget_cut = (shown as u64) < end - start + 1;
    let mut content = String::new();
    if let Some(requested) = input.clamped_from {
        content.push_str(&format!(
            "Requested limit {requested} is above the {READ_MAX_LINES}-line maximum; using {READ_MAX_LINES}.\n\n"
        ));
    }
    content.push_str(&records[..shown].join("\n"));
    if end < total_lines || budget_cut {
        let actual_end = if budget_cut {
            start + shown as u64 - 1
        } else {
            end
        };
        let cause = if budget_cut {
            "File is larger than the safe read budget for one response.".to_owned()
        } else if input.clamped_from.is_some() || input.requested_limit == Some(READ_MAX_LINES) {
            format!("The maximum limit of {READ_MAX_LINES} lines was reached.")
        } else {
            match input.requested_limit {
                None => format!(
                    "The {DEFAULT_READ_LINES}-line default window was reached; a larger limit returns more."
                ),
                Some(_) => {
                    "The requested limit was reached; a larger limit returns more.".to_owned()
                }
            }
        };
        content.push_str(&format!(
            "\n\n{cause} Showing lines {start}-{actual_end} of {total_lines}. Continue with read({{ path: \"{}\", offset: {} }}).",
            input.path,
            actual_end + 1
        ));
    }
    content
}

fn read_image<R: Read + Seek>(
    file: &mut R,
    display: &str,
    size: u64,
    input: &Input,
    decode_budget: &images::ImageDecodeBudget,
    cancel: &CancellationToken,
) -> Result<ToolResult, Cancelled> {
    if let Err(error) = file.seek(SeekFrom::Start(0)) {
        return Ok(open_failure(&error, display));
    }
    Cancelled::check(cancel)?;
    let source = std::io::BufReader::new(&mut *file);
    match images::scale_image_with_budget(source, decode_budget, cancel) {
        Ok(image) => Ok(image_result(display, size, input, image)),
        Err(ImageRefusal::Cancelled) => Err(Cancelled),
        Err(ImageRefusal::NotAnImage) => Ok(binary(display)),
        Err(ImageRefusal::UnsupportedFormat(name)) => Ok(unsupported_image(display, name)),
        Err(ImageRefusal::TooManyPixels(dimensions)) => Ok(image_too_large(display, dimensions)),
        Err(ImageRefusal::Invalid { kind, reason }) => Ok(invalid_image(display, kind, &reason)),
    }
}

fn image_result(display: &str, size: u64, input: &Input, image: ScaledImage) -> ToolResult {
    let mut line = format!(
        "Read image: {display} ({}x{} px).",
        image.original.width, image.original.height
    );
    if image.animated {
        line.push_str(&format!(
            " Animated {}: only the first frame was sent.",
            image.kind.name()
        ));
    }
    if image.scaled {
        line.push_str(&format!(
            " Sent {}x{} px as {} ({} bytes).",
            image.sent.width,
            image.sent.height,
            image.media_type,
            image.bytes.len()
        ));
    }
    if input.window_given() {
        line.push_str(" Offset and limit do not apply to images.");
    }
    let mut structured = json!({
        "kind": "image",
        "path": display,
        "size": size,
        "format": image.kind.name(),
        "mediaType": image.media_type,
        "width": image.original.width,
        "height": image.original.height,
    });
    if image.scaled {
        structured["sentWidth"] = json!(image.sent.width);
        structured["sentHeight"] = json!(image.sent.height);
        structured["sentBytes"] = json!(image.bytes.len());
    }
    if image.animated {
        structured["animated"] = json!(true);
    }
    let source = ImageSource {
        file_id: None,
        source_type: ImageSourceType::Base64,
        media_type: image.media_type.to_string(),
        data: Some(STANDARD.encode(&image.bytes)),
        url: None,
    };
    ToolResult {
        content: ToolContent::Blocks(vec![
            ToolContentBlock::Text { text: line },
            ToolContentBlock::Image { source },
        ]),
        structured_content: Some(object(structured)),
        is_error: None,
        blob_refs: None,
        background_task: None,
        context_messages: None,
        effects: None,
    }
}

fn unsupported_image(display: &str, name: &str) -> ToolResult {
    failed(
        format!("{name} images are not supported by read: {display}."),
        json!({ "code": "binary_unsupported" }),
    )
}

fn image_too_large(display: &str, size: ImageSize) -> ToolResult {
    failed(
        format!(
            "Image is too large for read: {display} is {}x{} pixels. Make a smaller copy and read that.",
            size.width, size.height
        ),
        json!({ "code": "binary_unsupported" }),
    )
}

fn invalid_image(display: &str, kind: ImageKind, reason: &str) -> ToolResult {
    failed(
        format!(
            "read could not decode the {} image {display}: {reason}",
            kind.name()
        ),
        json!({ "code": "binary_unsupported" }),
    )
}

fn binary(display: &str) -> ToolResult {
    failed(
        format!("Binary file is not supported by read: {display}."),
        json!({ "code": "binary_unsupported" }),
    )
}

fn stat_failure(error: &std::io::Error, path: &Path, display: &str) -> ToolResult {
    match error.kind() {
        ErrorKind::NotFound => {
            let suggestions = similar_files(path);
            let message = if suggestions.is_empty() {
                format!("File not found: {display}")
            } else {
                format!(
                    "File not found: {display}\nDid you mean: {}",
                    suggestions.join(", ")
                )
            };
            failed(message, json!({ "code": "file_not_found" }))
        }
        ErrorKind::PermissionDenied => failed(
            format!("Permission denied: {display}"),
            json!({ "code": "permission_denied" }),
        ),
        _ if is_symlink_loop(error) => failed(
            format!("Symlink loop detected: {display}"),
            json!({ "code": "symlink_loop" }),
        ),
        _ => failed(
            format!("Failed to read file: {error}"),
            json!({ "code": "read_error" }),
        ),
    }
}

fn open_failure(error: &std::io::Error, display: &str) -> ToolResult {
    if error.kind() == ErrorKind::PermissionDenied {
        return failed(
            format!("Permission denied: {display}"),
            json!({ "code": "permission_denied" }),
        );
    }
    failed(
        format!("Failed to read file: {error}"),
        json!({ "code": "read_error" }),
    )
}

fn is_symlink_loop(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    return error.raw_os_error() == Some(libc::ELOOP);
    #[cfg(not(unix))]
    return {
        let _ = error;
        false
    };
}

fn similar_files(path: &Path) -> Vec<String> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let name = name.to_string_lossy();
    let lower = name.to_lowercase();
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|entry| entry.to_lowercase() == lower && *entry != name)
        .take(3)
        .collect()
}
