use crate::host::{
    HostError, HostErrorKind, ImportSessionFile, PutSessionFile, ReadSessionFile,
    SessionFileErrorCode, SessionFileFailure, SessionFileOwns, SessionFilePage, SessionFilePath,
    SessionFilePaths, SessionFileRef, SessionFileRegistered, SessionFileSession, SessionFiles,
    StoredSessionFile,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_runtime::{
    QueryFilter, QueryOperand, QueryOutput, QueryPage, QuerySelect, QuerySpec, Timeline,
    TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    EventKind, ImageSource, ImageSourceType, InputAttachmentRef, MessageContent, MessagePart,
    ModelRequest, ReferencedAttachments, ToolContent, ToolContentBlock,
};
use rutis::Ctx;
use rutis::host::CtxHost;
use std::collections::HashMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const IMAGE_MAX_BYTES: u64 = 16 * 1024 * 1024;

pub async fn image(
    files: &SessionFiles,
    session: &str,
    source: &ImageSource,
    cancel: &CancellationToken,
) -> Result<ImageSource, HostError> {
    let id = source.file_id.as_ref().ok_or_else(|| {
        HostError::classified(HostErrorKind::InvalidRequest, "Image file id is missing")
    })?;
    let mut bytes = Vec::new();
    loop {
        let chunk = AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
            .read(
                session.to_owned(),
                id.clone(),
                bytes.len() as u64,
                cancel.clone(),
            )
            .await
            .map_err(|e| match e.code {
                SessionFileErrorCode::Cancelled => HostError::Cancelled(e.message),
                SessionFileErrorCode::NodeUnavailable => {
                    HostError::classified(HostErrorKind::Transport, e.message)
                }
                SessionFileErrorCode::Missing | SessionFileErrorCode::Disappeared => {
                    HostError::classified(
                        HostErrorKind::FileMissing,
                        format!("Session image file is missing: {id}"),
                    )
                }
                _ => HostError::failed(e.message),
            })?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend(chunk);
        if bytes.len() as u64 > IMAGE_MAX_BYTES {
            return Err(HostError::classified(
                HostErrorKind::InvalidRequest,
                "Image file exceeds its storage limit",
            ));
        }
    }

    Ok(ImageSource {
        source_type: ImageSourceType::Base64,
        media_type: source.media_type.clone(),
        data: Some(STANDARD.encode(bytes)),
        url: None,
        file_id: None,
    })
}

pub async fn materialize(
    request: &Arc<ModelRequest>,
    files: Option<&SessionFiles>,
    cancel: &CancellationToken,
) -> Result<Arc<ModelRequest>, HostError> {
    let mut changed = None;
    let mut image_bytes = request
        .messages
        .iter()
        .flat_map(|message| match &message.content {
            MessageContent::Parts(parts) => parts.as_slice(),
            _ => &[],
        })
        .map(|part| match part {
            MessagePart::Image { source } => source.data.as_ref().map_or(0, String::len),
            MessagePart::ToolResult {
                content: ToolContent::Blocks(blocks),
                ..
            } => blocks
                .iter()
                .map(|block| match block {
                    ToolContentBlock::Image { source } => {
                        source.data.as_ref().map_or(0, String::len)
                    }
                    _ => 0,
                })
                .sum(),
            _ => 0,
        })
        .sum::<usize>();
    check_image_budget(image_bytes)?;
    let operator = request.operator_message();
    for (index, message) in request.messages.iter().enumerate() {
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        if !parts.iter().any(|part| match part {
            MessagePart::Image { source } => source.source_type == ImageSourceType::File,
            MessagePart::ToolResult { content: ToolContent::Blocks(blocks), .. } => blocks.iter().any(|block| matches!(block, ToolContentBlock::Image {source} if source.source_type == ImageSourceType::File)),
            _ => false,
        }) {
            continue;
        }
        let required = Some(index) == operator;
        let mut copy = parts.clone();
        for part in &mut copy {
            match part {
                MessagePart::Image { source } if source.source_type == ImageSourceType::File => {
                    match resolve(request, files, source, cancel).await {
                        Ok(resolved) => {
                            *source = resolved;
                            image_bytes += source.data.as_ref().map_or(0, String::len);
                            check_image_budget(image_bytes)?;
                        }
                        Err(HostError::Failed {
                            kind: HostErrorKind::FileMissing,
                            ..
                        }) if !required => {
                            *part = MessagePart::Text {
                                provider_metadata: None,
                                text: crate::file_storage::images::MISSING_STORED_FILE.into(),
                                start_time: None,
                                end_time: None,
                            };
                        }
                        Err(error) => return Err(error),
                    }
                }
                MessagePart::ToolResult {
                    content: ToolContent::Blocks(blocks),
                    ..
                } => {
                    for block in blocks {
                        if let ToolContentBlock::Image { source } = block
                            && source.source_type == ImageSourceType::File
                        {
                            match resolve(request, files, source, cancel).await {
                                Ok(resolved) => {
                                    *source = resolved;
                                    image_bytes += source.data.as_ref().map_or(0, String::len);
                                    check_image_budget(image_bytes)?;
                                }
                                Err(HostError::Failed {
                                    kind: HostErrorKind::FileMissing,
                                    ..
                                }) if !required => {
                                    *block = ToolContentBlock::Text {
                                        text: crate::file_storage::images::MISSING_STORED_FILE
                                            .into(),
                                    };
                                }
                                Err(error) => return Err(error),
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let messages = changed.get_or_insert_with(|| request.messages.clone());
        let mut message = (**message).clone();
        message.content = MessageContent::Parts(copy);
        messages[index] = Arc::new(message);
    }
    match changed {
        None => Ok(request.clone()),
        Some(messages) => {
            let mut copy = (**request).clone();
            copy.messages = messages;
            Ok(Arc::new(copy))
        }
    }
}

pub(crate) fn check_image_budget(bytes: usize) -> Result<(), HostError> {
    if bytes > crate::file_storage::images::REQUEST_IMAGE_BYTES {
        return Err(HostError::classified(
            HostErrorKind::InvalidRequest,
            "Model request images exceed 32 MiB of encoded data",
        ));
    }
    Ok(())
}

pub(crate) async fn resolve(
    request: &ModelRequest,
    files: Option<&SessionFiles>,
    source: &ImageSource,
    cancel: &CancellationToken,
) -> Result<ImageSource, HostError> {
    let files = files.ok_or_else(|| {
        HostError::classified(
            HostErrorKind::InvalidRequest,
            "Session file service is unavailable",
        )
    })?;
    let session = request
        .metadata
        .as_ref()
        .and_then(|m| m.session_id.as_deref())
        .ok_or_else(|| {
            HostError::classified(
                HostErrorKind::InvalidRequest,
                "Image file requires a Session identity",
            )
        })?;
    image(files, session, source, cancel).await
}

pub async fn store_result(
    files: &SessionFiles,
    session: &str,
    result: &mut dim_agent_types::ToolResult,
    decode_budget: &Arc<crate::file_storage::images::ImageDecodeBudget>,
    cancel: &CancellationToken,
) -> Result<(), HostError> {
    let ToolContent::Blocks(blocks) = &mut result.content else {
        return Ok(());
    };
    for block in blocks {
        if let ToolContentBlock::Image { source } = block {
            if source.source_type != ImageSourceType::Base64 {
                continue;
            }
            let data = source.data.as_deref().ok_or_else(|| {
                HostError::classified(HostErrorKind::InvalidRequest, "Image data is missing")
            })?;
            if data.len() as u64 >= crate::file_storage::images::base64_len(IMAGE_MAX_BYTES) {
                let decoded = decoded_len(data)?;
                if decoded > IMAGE_MAX_BYTES {
                    *block = ToolContentBlock::Text {
                        text: format!(
                            "[Image omitted: the tool image is {decoded} bytes, above the 16 MiB limit.]"
                        ),
                    };
                    continue;
                }
            }
            let bytes = STANDARD
                .decode(data)
                .map_err(|e| HostError::classified(HostErrorKind::InvalidRequest, e.to_string()))?;
            let budget = decode_budget.clone();
            let token = cancel.clone();
            let accepted = tokio::task::spawn_blocking(move || {
                crate::file_storage::images::scale_image_with_budget(
                    std::io::Cursor::new(bytes),
                    &budget,
                    &token,
                )
            })
            .await
            .map_err(|e| HostError::failed(e.to_string()))?;
            let accepted = match accepted {
                Ok(accepted) => accepted,
                Err(crate::file_storage::images::ImageRefusal::Cancelled) => {
                    return Err(HostError::Cancelled("Image processing cancelled".into()));
                }
                Err(_) => {
                    *block = ToolContentBlock::Text {
                        text: "[Image omitted: the image cannot be sent to this model.]".into(),
                    };
                    continue;
                }
            };
            let stored = AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
                .put(
                    session.to_owned(),
                    "image".into(),
                    accepted.bytes,
                    cancel.clone(),
                )
                .await
                .map_err(|e| HostError::failed(e.to_string()))?;
            *source = ImageSource {
                source_type: ImageSourceType::File,
                file_id: Some(stored.file_id),
                media_type: accepted.media_type.into(),
                data: None,
                url: None,
            };
        }
    }
    Ok(())
}

fn decoded_len(data: &str) -> Result<u64, HostError> {
    const ENCODED_CHUNK_BYTES: usize = 64 * 1024;
    const _: () = assert!(ENCODED_CHUNK_BYTES.is_multiple_of(4));
    let encoded = data.as_bytes();
    let padding = encoded
        .iter()
        .rev()
        .take(2)
        .filter(|byte| **byte == b'=')
        .count();
    if encoded[..encoded.len() - padding].contains(&b'=') {
        return Err(HostError::classified(
            HostErrorKind::InvalidRequest,
            "Invalid base64 padding",
        ));
    }
    let mut buffer = vec![0u8; ENCODED_CHUNK_BYTES / 4 * 3];
    let mut decoded = 0u64;
    for chunk in encoded.chunks(ENCODED_CHUNK_BYTES) {
        let written = STANDARD
            .decode_slice(chunk, &mut buffer[..chunk.len() / 4 * 3])
            .map_err(|error| {
                HostError::classified(HostErrorKind::InvalidRequest, error.to_string())
            })?;
        decoded += written as u64;
    }
    Ok(decoded)
}

#[rutis::service(name = "sessionFiles")]
impl SessionFiles {
    pub async fn put(
        &self,
        caller: &Ctx,
        request: PutSessionFile,
    ) -> Result<StoredSessionFile, SessionFileFailure> {
        let content =
            STANDARD
                .decode(request.content)
                .map_err(|error| SessionFileFailure::Invalid {
                    message: error.to_string(),
                })?;
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
            .put(
                request.session_id,
                request.name,
                content,
                caller.cancellation_token(),
            )
            .await
            .map_err(SessionFileFailure::from)
    }

    pub async fn import(
        &self,
        caller: &Ctx,
        request: ImportSessionFile,
    ) -> Result<StoredSessionFile, SessionFileFailure> {
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
            .import(
                request.session_id,
                request.name,
                request.source,
                caller.cancellation_token(),
            )
            .await
            .map_err(SessionFileFailure::from)
    }

    pub async fn size(
        &self,
        caller: &Ctx,
        request: SessionFileRef,
    ) -> Result<u64, SessionFileFailure> {
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
            .size(
                request.session_id,
                request.file_id,
                caller.cancellation_token(),
            )
            .await
            .map_err(SessionFileFailure::from)
    }

    pub async fn read(
        &self,
        caller: &Ctx,
        request: ReadSessionFile,
    ) -> Result<SessionFilePage, SessionFileFailure> {
        let bytes = AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
            .read(
                request.session_id,
                request.file_id,
                request.offset,
                caller.cancellation_token(),
            )
            .await
            .map_err(SessionFileFailure::from)?;
        Ok(SessionFilePage {
            data: STANDARD.encode(&bytes),
            eof: bytes.is_empty(),
        })
    }

    pub async fn register(
        &self,
        request: SessionFilePath,
    ) -> Result<SessionFileRegistered, SessionFileFailure> {
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
            .register(request.session_id, request.path.into())
            .await
            .map_err(SessionFileFailure::from)?;
        Ok(SessionFileRegistered {})
    }

    pub async fn owns(
        &self,
        request: SessionFilePath,
    ) -> Result<SessionFileOwns, SessionFileFailure> {
        Ok(SessionFileOwns {
            owned: AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
                .owns(request.session_id, request.path.into())
                .await
                .map_err(SessionFileFailure::from)?,
        })
    }

    pub async fn owned_paths(
        &self,
        request: SessionFileSession,
    ) -> Result<SessionFilePaths, SessionFileFailure> {
        Ok(SessionFilePaths {
            paths: AsRef::<dyn crate::host::SessionFilesService>::as_ref(self)
                .owned_paths(request.session_id)
                .await
                .map_err(SessionFileFailure::from)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StagedRemoteFile {
    path: String,
}

#[derive(Default)]
pub(crate) struct RemoteStageCache {
    entries: std::sync::Mutex<
        HashMap<
            (crate::environment::MountTarget, String),
            (crate::environment::EnvMountIdentity, StagedRemoteFile),
        >,
    >,
}

impl RemoteStageCache {
    fn get(
        &self,
        target: &crate::environment::MountTarget,
        mount: &crate::environment::EnvMountIdentity,
        file_id: &str,
    ) -> Option<StagedRemoteFile> {
        let entries = self.entries.lock().expect("remote stage cache");
        let (recorded_mount, staged) = entries.get(&(target.clone(), file_id.to_owned()))?;
        recorded_mount.same_mount(mount).then(|| staged.clone())
    }

    fn insert(
        &self,
        target: &crate::environment::MountTarget,
        mount: crate::environment::EnvMountIdentity,
        file_id: String,
        staged: StagedRemoteFile,
    ) {
        if target.is_local() {
            return;
        }
        self.entries
            .lock()
            .expect("remote stage cache")
            .insert((target.clone(), file_id), (mount, staged));
    }
}

struct AttachmentMention {
    part_index: Option<usize>,
    file_id: String,
    name: String,
    bytes: u64,
}

enum StagedOutcome {
    Local,
    Remote { env: String, path: String },
    Offline { target: String },
    Failed { target: String },
}

pub(crate) struct StageContext<'a> {
    pub(crate) ctx: &'a Ctx,
    pub(crate) timeline: &'a Timeline,
    pub(crate) through: u64,
    pub(crate) environments: &'a crate::environment::SessionEnvironments,
    pub(crate) cache: &'a RemoteStageCache,
    pub(crate) files: Option<&'a SessionFiles>,
    pub(crate) session_id: &'a str,
}

struct StageTarget<'a> {
    cache: &'a RemoteStageCache,
    default_env: &'a crate::environment::MountTarget,
    on_demand: bool,
    remote: Option<crate::environment::RemoteFsClient>,
    mount: Option<crate::environment::EnvMountIdentity>,
    files: Option<&'a SessionFiles>,
    session_id: &'a str,
}

async fn read_session_file_bytes(
    files: &SessionFiles,
    session_id: &str,
    file_id: &str,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, HostError> {
    let mut bytes = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(HostError::Cancelled(
                "Session file staging cancelled".into(),
            ));
        }
        let chunk = AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
            .read(
                session_id.to_owned(),
                file_id.to_owned(),
                bytes.len() as u64,
                cancel.clone(),
            )
            .await
            .map_err(|error| match error.code {
                SessionFileErrorCode::Cancelled => HostError::Cancelled(error.message),
                SessionFileErrorCode::NodeUnavailable => {
                    HostError::classified(HostErrorKind::Transport, error.message)
                }
                _ => HostError::failed(error.message),
            })?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > crate::file_storage::MAX_STAGED_SESSION_FILE_BYTES {
            return Err(HostError::classified(
                HostErrorKind::InvalidRequest,
                "Session file exceeds the 16 MiB staging limit",
            ));
        }
    }
    Ok(bytes)
}

async fn stage_one(
    target: &StageTarget<'_>,
    file_id: &str,
    name: &str,
    cancel: &CancellationToken,
) -> Result<StagedOutcome, HostError> {
    if target.default_env.is_local() {
        return Ok(StagedOutcome::Local);
    }
    let (Some(remote), Some(mount)) = (target.remote.as_ref(), target.mount.as_ref()) else {
        return Ok(StagedOutcome::Offline {
            target: target.default_env.as_str().to_owned(),
        });
    };
    let Some(files) = target.files else {
        return Ok(StagedOutcome::Failed {
            target: target.default_env.as_str().to_owned(),
        });
    };
    if let Some(cached) = target.cache.get(target.default_env, mount, file_id) {
        return Ok(StagedOutcome::Remote {
            env: target.default_env.as_str().to_owned(),
            path: cached.path,
        });
    }
    let bytes = match read_session_file_bytes(files, target.session_id, file_id, cancel).await {
        Ok(bytes) => bytes,
        Err(error @ HostError::Cancelled(_)) => return Err(error),
        Err(_) => {
            return Ok(StagedOutcome::Failed {
                target: target.default_env.as_str().to_owned(),
            });
        }
    };
    let request = crate::file_storage::StageSessionFileRequest {
        session_id: crate::environment::sanitize_stage_name(target.session_id),
        key: crate::environment::sanitize_stage_name(file_id),
        name: crate::environment::sanitize_stage_name(name),
        read_only: true,
    };
    match remote.stage_session_file(&request, bytes, cancel).await {
        Ok(reply) => {
            target.cache.insert(
                target.default_env,
                mount.clone(),
                file_id.to_owned(),
                StagedRemoteFile {
                    path: reply.path.clone(),
                },
            );
            Ok(StagedOutcome::Remote {
                env: target.default_env.as_str().to_owned(),
                path: reply.path,
            })
        }
        Err(crate::environment::RemoteEnvError::Cancelled) => Err(HostError::Cancelled(
            "Session file staging cancelled".into(),
        )),
        Err(crate::environment::RemoteEnvError::Offline { .. }) => Ok(StagedOutcome::Offline {
            target: target.default_env.as_str().to_owned(),
        }),
        Err(_) => Ok(StagedOutcome::Failed {
            target: target.default_env.as_str().to_owned(),
        }),
    }
}

fn extract_paste_lines(original: &str) -> Option<&str> {
    let rest = original.strip_prefix("[Pasted text: ")?.strip_suffix(']')?;
    let start = rest.rfind(" (")?;
    let tail = &rest[start + 2..];
    tail.strip_suffix(')')
        .filter(|value| value.ends_with(" lines"))
}

fn extract_local_attachment_path(original: &str) -> Option<&str> {
    if let Some(rest) = original
        .strip_prefix("[Pasted text: ")
        .and_then(|s| s.strip_suffix(']'))
        && let Some(idx) = rest.rfind(" (")
        && !rest[..idx].is_empty()
    {
        return Some(&rest[..idx]);
    }
    if let Some(rest) = original
        .strip_prefix("[Attached file: ")
        .and_then(|s| s.strip_suffix(']'))
        && !rest.is_empty()
    {
        return Some(rest);
    }
    if original.starts_with('[')
        && original.ends_with(')')
        && let Some(idx) = original.rfind("](")
    {
        let candidate = &original[idx + 2..original.len() - 1];
        if !candidate.is_empty() {
            return Some(candidate);
        }
    }
    None
}

fn format_attachment_text(
    original: &str,
    mention: &AttachmentMention,
    outcome: &StagedOutcome,
    local_allowed: bool,
    on_demand: bool,
) -> String {
    let paste_lines = extract_paste_lines(original);
    let local_path = local_allowed
        .then(|| extract_local_attachment_path(original))
        .flatten();
    match outcome {
        StagedOutcome::Remote { env, path } => match paste_lines {
            Some(lines) => format!(
                "[Pasted text: {} ({lines}) | env: {env} | path: {path} | fileId: {}]",
                mention.name, mention.file_id
            ),
            None => format!(
                "[Attached file: {} | env: {env} | path: {path} | fileId: {} | bytes: {}]",
                mention.name, mention.file_id, mention.bytes
            ),
        },
        StagedOutcome::Local => match (paste_lines, local_path) {
            (Some(lines), Some(path)) => format!(
                "[Pasted text: {} ({lines}) | env: local | path: {path} | fileId: {}]",
                mention.name, mention.file_id
            ),
            (None, Some(path)) => format!(
                "[Attached file: {} | env: local | path: {path} | fileId: {} | bytes: {}]",
                mention.name, mention.file_id, mention.bytes
            ),
            _ => format!(
                "[Attached file: {} | env: local | fileId: {} | bytes: {}]",
                mention.name, mention.file_id, mention.bytes
            ),
        },
        StagedOutcome::Offline { target } | StagedOutcome::Failed { target } => {
            let status = if matches!(outcome, StagedOutcome::Offline { .. }) {
                if on_demand {
                    format!(
                        "unavailable until the on-demand env {target} starts; start it per the host's instructions"
                    )
                } else {
                    format!("unavailable on offline env {target}")
                }
            } else {
                format!("unavailable on env {target}")
            };
            match (paste_lines, local_path) {
                (Some(lines), Some(path)) => format!(
                    "[Pasted text: {} ({lines}) | env: local | path: {path} | fileId: {} | note: {status}]",
                    mention.name, mention.file_id
                ),
                (None, Some(path)) => format!(
                    "[Attached file: {} | env: local | path: {path} | fileId: {} | bytes: {} | note: {status}]",
                    mention.name, mention.file_id, mention.bytes
                ),
                (Some(lines), None) => format!(
                    "[Pasted text: {} ({lines}) | fileId: {} | {status}]",
                    mention.name, mention.file_id
                ),
                (None, None) => format!(
                    "[Attached file: {} | fileId: {} | bytes: {} | {status}]",
                    mention.name, mention.file_id, mention.bytes
                ),
            }
        }
    }
}

fn unescape_xml_attr(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn extract_dim_event_file_attr(text: &str) -> Option<(usize, usize, String)> {
    if !text.starts_with("<dim-event ") {
        return None;
    }
    let tag_end = text.find('>')?;
    let opening = &text[..tag_end];
    let marker = " file=\"";
    let start = opening.find(marker)?;
    let value_start = start + marker.len();
    let rest = &opening[value_start..];
    let rel_end = rest.find('"')?;
    let attr_end = value_start + rel_end + 1;
    Some((start, attr_end, unescape_xml_attr(&rest[..rel_end])))
}

fn extract_session_file_from_path(raw: &str) -> Option<(String, String)> {
    if let Some(rest) = raw.strip_prefix("blob:session-files/")
        && let Some((file_id, name)) = rest.split_once('/')
        && !name.is_empty()
        && !name.contains('/')
        && uuid::Uuid::parse_str(file_id).is_ok()
    {
        return Some((file_id.to_owned(), name.to_owned()));
    }
    let path = std::path::Path::new(raw);
    let name = path.file_name()?.to_str()?.to_owned();
    let file_dir = path.parent()?;
    let file_id = file_dir.file_name()?.to_str()?;
    uuid::Uuid::parse_str(file_id).ok()?;
    let container = file_dir.parent()?.file_name()?.to_str()?;
    if !container.ends_with(".session-files") {
        return None;
    }
    Some((file_id.to_owned(), name))
}

fn rewrite_dim_event_text(
    text: &str,
    attr_start: usize,
    attr_end: usize,
    outcome: &StagedOutcome,
    local_allowed: bool,
) -> Option<String> {
    match outcome {
        StagedOutcome::Remote { env, path } => {
            let replacement = format!(
                " env=\"{}\" file=\"{}\"",
                dim_agent_types::markup::escaped(env),
                dim_agent_types::markup::escaped(path),
            );
            let mut out = String::with_capacity(text.len() + replacement.len());
            out.push_str(&text[..attr_start]);
            out.push_str(&replacement);
            out.push_str(&text[attr_end..]);
            Some(out)
        }
        StagedOutcome::Local => {
            let mut out = String::with_capacity(text.len() + 12);
            out.push_str(&text[..attr_start]);
            out.push_str(" env=\"local\"");
            out.push_str(&text[attr_start..]);
            Some(out)
        }
        StagedOutcome::Offline { .. } | StagedOutcome::Failed { .. } => {
            if local_allowed {
                let mut out = String::with_capacity(text.len() + 12);
                out.push_str(&text[..attr_start]);
                out.push_str(" env=\"local\"");
                out.push_str(&text[attr_start..]);
                Some(out)
            } else {
                let mut out = String::with_capacity(text.len());
                out.push_str(&text[..attr_start]);
                out.push_str(" truncated=\"true\"");
                out.push_str(&text[attr_end..]);
                Some(out)
            }
        }
    }
}

async fn load_referenced_attachments(
    timeline: &Timeline,
    through: u64,
    input_ids: &[String],
) -> HashMap<String, Vec<InputAttachmentRef>> {
    let mut map: HashMap<String, Vec<InputAttachmentRef>> = HashMap::new();
    if input_ids.is_empty() {
        return map;
    }
    let mut query = TimelineQuery {
        scope: TimelineQueryScope::Chain,
        from: None,
        through: Some(through),
        include_publishing: true,
        query: QuerySpec {
            filter: Some(QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: vec!["attachments/referenced".into()],
            }),
            select: QuerySelect::Events,
            group_by: Vec::new(),
            pick: None,
            order_by: Vec::new(),
        },
        page: Some(QueryPage {
            limit: std::num::NonZeroU64::new(256).expect("attachment reference page"),
            after: None,
        }),
    };
    loop {
        let Ok(reply) = timeline.query(query.clone()).await else {
            break;
        };
        let QueryOutput::Events { events } = reply.result else {
            break;
        };
        for row in events {
            if let EventKind::Extension(ext) = &row.event.kind
                && ext.key() == "attachments/referenced"
                && let Ok(refs) =
                    serde_json::from_value::<ReferencedAttachments>(ext.data().clone())
                && input_ids.iter().any(|id| id == &refs.input_id)
            {
                map.insert(refs.input_id, refs.attachments);
            }
        }
        let Some(next) = reply.next else {
            break;
        };
        query.page.as_mut().expect("paged query").after = Some(next);
    }
    map
}

fn mentions_for_entry(
    entry: &crate::history::HistoryEntry,
    message: &dim_agent_types::Message,
    referenced: &HashMap<String, Vec<InputAttachmentRef>>,
) -> Vec<AttachmentMention> {
    let Some(input_id) = entry.input_id.as_deref() else {
        return Vec::new();
    };
    let Some(refs) = referenced.get(input_id) else {
        return Vec::new();
    };
    let single_text = matches!(message.content, MessageContent::Text(_));
    refs.iter()
        .map(|item| AttachmentMention {
            part_index: (!single_text).then_some(item.block_index),
            file_id: item.file_id.clone(),
            name: item.name.clone(),
            bytes: item.bytes,
        })
        .collect()
}

pub(crate) async fn stage_for_environment(
    stage: StageContext<'_>,
    entries: &[crate::history::HistoryEntry],
    history: &mut [Arc<dim_agent_types::Message>],
    cancel: &CancellationToken,
) -> Result<(), HostError> {
    let snapshot = stage.environments.get().snapshot();
    if snapshot.is_local_only() {
        return Ok(());
    }
    let default_env = &snapshot.default_env;
    let local_allowed = snapshot
        .envs
        .contains_key(&crate::environment::MountTarget::Local);
    let (remote, mount) = if default_env.is_local() {
        (None, None)
    } else {
        (
            crate::environment::RemoteFsClient::resolve(stage.ctx, default_env).ok(),
            crate::environment::env_service_mount_identity(
                stage.ctx,
                default_env,
                crate::environment::EnvService::FileStorage,
            ),
        )
    };
    let target = StageTarget {
        cache: stage.cache,
        default_env,
        on_demand: snapshot.on_demand_envs.contains(default_env),
        remote,
        mount,
        files: stage.files,
        session_id: stage.session_id,
    };
    let operator_ids: Vec<String> = entries
        .iter()
        .filter(|entry| entry.operator)
        .filter_map(|entry| entry.input_id.clone())
        .collect();
    let referenced =
        load_referenced_attachments(stage.timeline, stage.through, &operator_ids).await;
    let prefix_offset = history.len().saturating_sub(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let Some(slot) = history.get_mut(prefix_offset + index) else {
            continue;
        };
        let mentions = mentions_for_entry(entry, slot, &referenced);
        let mut handled_parts: Vec<Option<usize>> = Vec::new();
        let mut updated = (**slot).clone();
        let mut changed = false;
        for mention in &mentions {
            let outcome = stage_one(&target, &mention.file_id, &mention.name, cancel).await?;
            match (&mut updated.content, mention.part_index) {
                (MessageContent::Text(text), None) => {
                    *text = format_attachment_text(
                        text,
                        mention,
                        &outcome,
                        local_allowed,
                        target.on_demand,
                    );
                    handled_parts.push(None);
                    changed = true;
                }
                (MessageContent::Parts(parts), Some(part_index)) => {
                    if let Some(MessagePart::Text { text, .. }) = parts.get_mut(part_index) {
                        *text = format_attachment_text(
                            text,
                            mention,
                            &outcome,
                            local_allowed,
                            target.on_demand,
                        );
                        handled_parts.push(Some(part_index));
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        if entry.operator {
            let texts: Vec<(Option<usize>, String)> = match &updated.content {
                MessageContent::Text(text) => vec![(None, text.clone())],
                MessageContent::Parts(parts) => parts
                    .iter()
                    .enumerate()
                    .filter_map(|(part_idx, part)| match part {
                        MessagePart::Text { text, .. } => Some((Some(part_idx), text.clone())),
                        _ => None,
                    })
                    .collect(),
            };
            for (part_idx, text) in texts {
                if handled_parts.contains(&part_idx) {
                    continue;
                }
                let Some(local_path) = extract_local_attachment_path(&text) else {
                    continue;
                };
                let Some((file_id, name)) = extract_session_file_from_path(local_path) else {
                    continue;
                };
                let bytes = match stage.files {
                    Some(files) => {
                        match AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
                            .size(stage.session_id.to_owned(), file_id.clone(), cancel.clone())
                            .await
                        {
                            Ok(size) => size,
                            Err(_) => continue,
                        }
                    }
                    None => continue,
                };
                let mention = AttachmentMention {
                    part_index: part_idx,
                    file_id: file_id.clone(),
                    name: name.clone(),
                    bytes,
                };
                let outcome = stage_one(&target, &file_id, &name, cancel).await?;
                let replacement = format_attachment_text(
                    &text,
                    &mention,
                    &outcome,
                    local_allowed,
                    target.on_demand,
                );
                match (&mut updated.content, part_idx) {
                    (MessageContent::Text(target), None) => {
                        *target = replacement;
                        changed = true;
                    }
                    (MessageContent::Parts(parts), Some(idx)) => {
                        if let Some(MessagePart::Text { text: target, .. }) = parts.get_mut(idx) {
                            *target = replacement;
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
            if changed {
                *slot = Arc::new(updated);
            }
            continue;
        }
        if changed {
            *slot = Arc::new(updated);
            continue;
        }
        if let MessageContent::Text(text) = &slot.content
            && let Some((attr_start, attr_end, file_path)) = extract_dim_event_file_attr(text)
        {
            let outcome = if let Some((file_id, name)) = extract_session_file_from_path(&file_path)
            {
                let owned = match stage.files {
                    Some(files) => AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
                        .size(stage.session_id.to_owned(), file_id.clone(), cancel.clone())
                        .await
                        .is_ok(),
                    None => false,
                };
                if owned {
                    stage_one(&target, &file_id, &name, cancel).await?
                } else {
                    StagedOutcome::Failed {
                        target: default_env.as_str().to_owned(),
                    }
                }
            } else {
                StagedOutcome::Failed {
                    target: default_env.as_str().to_owned(),
                }
            };
            if let Some(rewritten) =
                rewrite_dim_event_text(text, attr_start, attr_end, &outcome, local_allowed)
            {
                let mut updated = (**slot).clone();
                updated.content = MessageContent::Text(rewritten);
                *slot = Arc::new(updated);
            }
        }
    }
    Ok(())
}
