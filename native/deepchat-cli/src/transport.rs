use crate::errors::{CliClientError, CliExitCode, LocalControlErrorCode};
use crate::http_local::{
    HttpBodyReader, HttpResponseHead, cancelled_error, connect_local_endpoint,
    format_http_request_head, protocol_failure, read_response_head, transport_failure,
};
use crate::protocol::{
    LOCAL_CONTROL_MAX_JSON_RESPONSE_BYTES, LOCAL_CONTROL_MAX_STREAM_RECORD_BYTES,
    LOCAL_CONTROL_MAX_UPLOAD_REQUEST_HEADER_BYTES, LOCAL_CONTROL_METHOD_HEADER,
    LOCAL_CONTROL_RPC_PATH, LOCAL_CONTROL_STREAM_PATH, LOCAL_CONTROL_UPLOAD_PATH,
    LOCAL_CONTROL_UPLOAD_REQUEST_HEADER, LocalControlDescriptor, LocalControlEventEnvelope,
    LocalControlRpcRequest, LocalControlRpcResponse, LocalControlStreamRecord,
    LocalControlUploadBinding, LocalControlUploadRequest,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::io::SeekFrom;
use std::path::PathBuf;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

pub const CLI_VERSION: &str = match option_env!("DEEPCHAT_CLI_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Debug, Clone)]
pub struct CliRpcInvocation {
    pub descriptor: LocalControlDescriptor,
    pub token: String,
    pub id: String,
    pub method: String,
    pub params: Value,
    pub cancel: CancellationToken,
}

#[derive(Debug, Clone)]
pub struct CliUploadInvocation {
    pub rpc: CliRpcInvocation,
    pub file_path: PathBuf,
    pub max_bytes: u64,
}

fn create_invocation_body(invocation: &CliRpcInvocation) -> Result<Vec<u8>, CliClientError> {
    let request = LocalControlRpcRequest {
        protocol_version: invocation.descriptor.protocol_version,
        surface_version: invocation.descriptor.surface_version,
        id: invocation.id.clone(),
        method: invocation.method.clone(),
        params: invocation.params.clone(),
    };
    request
        .validate()
        .map_err(|e| protocol_failure(format!("Invalid CLI RPC request: {e}")))?;
    serde_json::to_vec(&request)
        .map_err(|e| protocol_failure(format!("Failed serializing CLI RPC request: {e}")))
}

fn create_upload_invocation_header(
    invocation: &CliRpcInvocation,
    upload: LocalControlUploadBinding,
) -> Result<String, CliClientError> {
    let request = LocalControlUploadRequest {
        protocol_version: invocation.descriptor.protocol_version,
        surface_version: invocation.descriptor.surface_version,
        id: invocation.id.clone(),
        method: invocation.method.clone(),
        params: invocation.params.clone(),
        upload,
    };
    request
        .validate()
        .map_err(|e| protocol_failure(format!("Invalid CLI upload request: {e}")))?;
    let encoded = serde_json::to_vec(&request)
        .map_err(|e| protocol_failure(format!("Failed serializing CLI upload request: {e}")))?;
    Ok(BASE64URL.encode(encoded))
}

fn parse_media_type(content_type: Option<&str>) -> Option<(String, Vec<String>)> {
    let raw = content_type?;
    let mut parts = raw.split(';').map(|part| part.trim().to_ascii_lowercase());
    let media_type = parts.next()?;
    let params = parts.collect();
    Some((media_type, params))
}

fn validate_json_content_type(head: &HttpResponseHead) -> Result<(), CliClientError> {
    let ct = head.singular_header("content-type")?;
    let Some((media_type, params)) = parse_media_type(ct) else {
        return Err(protocol_failure("DeepChat returned a non-JSON response"));
    };
    if media_type != "application/json" || !params.iter().all(|p| p == "charset=utf-8") {
        return Err(protocol_failure("DeepChat returned a non-JSON response"));
    }
    if head.has_header("content-encoding") {
        return Err(protocol_failure(
            "Compressed local responses are not supported",
        ));
    }
    Ok(())
}

async fn read_json_response<R: AsyncRead + Unpin>(
    head: &HttpResponseHead,
    reader: &mut BufReader<R>,
    expected_request_id: &str,
    cancel: &CancellationToken,
) -> Result<LocalControlRpcResponse, CliClientError> {
    validate_json_content_type(head)?;
    let expected_length = head.declared_content_length(LOCAL_CONTROL_MAX_JSON_RESPONSE_BYTES)?;
    let framing = head.body_framing()?;
    let mut body_reader = HttpBodyReader::new(reader, framing);

    let mut body = Vec::with_capacity(expected_length.unwrap_or(0).min(64 * 1024));
    let mut chunk = [0u8; 32 * 1024];
    loop {
        let n = body_reader.read_chunk(&mut chunk, cancel).await?;
        if n == 0 {
            break;
        }
        if body.len().saturating_add(n) > LOCAL_CONTROL_MAX_JSON_RESPONSE_BYTES {
            return Err(protocol_failure(
                "DeepChat response exceeds the CLI byte limit",
            ));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    if let Some(expected) = expected_length
        && expected != body.len()
    {
        return Err(protocol_failure("DeepChat response length did not match"));
    }

    let raw: Value = serde_json::from_slice(&body)
        .map_err(|_| protocol_failure("DeepChat returned an invalid response envelope"))?;
    let parsed = LocalControlRpcResponse::parse_value(raw)
        .map_err(|_| protocol_failure("DeepChat returned an invalid response envelope"))?;
    if parsed.is_ok() != head.is_success() {
        return Err(protocol_failure(
            "DeepChat HTTP status and response envelope disagree",
        ));
    }
    if parsed.id() != expected_request_id && !(!parsed.is_ok() && parsed.id() == "unknown") {
        return Err(protocol_failure(
            "DeepChat response ID did not match the request",
        ));
    }
    Ok(parsed)
}

pub async fn invoke_local_control_rpc(
    invocation: &CliRpcInvocation,
) -> Result<LocalControlRpcResponse, CliClientError> {
    if invocation.cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let body = create_invocation_body(invocation)?;
    let stream =
        connect_local_endpoint(&invocation.descriptor.endpoint, &invocation.cancel).await?;
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let head_bytes = format_http_request_head(
        "POST",
        LOCAL_CONTROL_RPC_PATH,
        &[
            ("authorization", format!("Bearer {}", invocation.token)),
            ("content-type", "application/json".to_string()),
            ("content-length", body.len().to_string()),
            (LOCAL_CONTROL_METHOD_HEADER, invocation.method.clone()),
            ("connection", "close".to_string()),
            ("user-agent", format!("DeepChat-CLI/{CLI_VERSION}")),
        ],
    );

    tokio::select! {
        biased;
        () = invocation.cancel.cancelled() => return Err(cancelled_error()),
        res = async {
            write_half.write_all(&head_bytes).await?;
            write_half.write_all(&body).await?;
            write_half.flush().await
        } => res.map_err(|e| crate::http_local::map_connect_io_error(&e))?,
    }

    let response_head = read_response_head(&mut reader, &invocation.cancel).await?;
    read_json_response(
        &response_head,
        &mut reader,
        &invocation.id,
        &invocation.cancel,
    )
    .await
}

fn upload_file_error(message: impl Into<String>, code: LocalControlErrorCode) -> CliClientError {
    let exit_code = if code == LocalControlErrorCode::InvalidRequest {
        CliExitCode::Usage
    } else {
        CliExitCode::Domain
    };
    CliClientError::new(code, message, exit_code, false)
}

async fn hash_upload_file(
    file: &mut tokio::fs::File,
    size: u64,
    cancel: &CancellationToken,
) -> Result<String, CliClientError> {
    let mut hasher = Sha256::new();
    let buf_size = usize::try_from(size).unwrap_or(256 * 1024).min(256 * 1024);
    let mut buf = vec![0u8; buf_size];
    let mut position = 0u64;
    while position < size {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let want = usize::try_from(size - position)
            .unwrap_or(buf.len())
            .min(buf.len());
        let n = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(cancelled_error()),
            res = file.read(&mut buf[..want]) => res.map_err(|_| {
                upload_file_error("Upload source could not be read", LocalControlErrorCode::InvalidRequest)
            })?,
        };
        if n == 0 {
            return Err(upload_file_error(
                "Upload source changed while it was being read",
                LocalControlErrorCode::InvalidRequest,
            ));
        }
        hasher.update(&buf[..n]);
        position += n as u64;
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(unix)]
fn same_file_identity(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.is_file() && b.is_file() && a.len() == b.len() && a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file_identity(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.is_file() && b.is_file() && a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

pub async fn invoke_local_control_upload(
    invocation: &CliUploadInvocation,
) -> Result<LocalControlRpcResponse, CliClientError> {
    if invocation.rpc.cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    if invocation.max_bytes == 0 {
        return Err(protocol_failure("CLI upload limit is invalid"));
    }

    let path_meta = tokio::fs::symlink_metadata(&invocation.file_path)
        .await
        .map_err(|_| {
            upload_file_error(
                "Upload source is unavailable",
                LocalControlErrorCode::InvalidRequest,
            )
        })?;
    if !path_meta.is_file() || path_meta.file_type().is_symlink() {
        return Err(upload_file_error(
            "Upload source must be a regular non-symlink file",
            LocalControlErrorCode::InvalidRequest,
        ));
    }
    if path_meta.len() == 0 {
        return Err(upload_file_error(
            "Upload source is empty",
            LocalControlErrorCode::InvalidRequest,
        ));
    }
    if path_meta.len() > invocation.max_bytes {
        return Err(upload_file_error(
            "Upload source exceeds the command byte limit",
            LocalControlErrorCode::BodyTooLarge,
        ));
    }

    let mut open_opts = tokio::fs::OpenOptions::new();
    open_opts.read(true);
    #[cfg(unix)]
    {
        open_opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = open_opts.open(&invocation.file_path).await.map_err(|_| {
        upload_file_error(
            "Upload source could not be opened safely",
            LocalControlErrorCode::InvalidRequest,
        )
    })?;

    let opened_meta = file.metadata().await.map_err(|_| {
        upload_file_error(
            "Upload source could not be read",
            LocalControlErrorCode::InvalidRequest,
        )
    })?;
    if !same_file_identity(&path_meta, &opened_meta) {
        return Err(upload_file_error(
            "Upload source changed before it could be read",
            LocalControlErrorCode::InvalidRequest,
        ));
    }

    let sha256 = hash_upload_file(&mut file, opened_meta.len(), &invocation.rpc.cancel).await?;
    let hashed_meta = file.metadata().await.map_err(|_| {
        upload_file_error(
            "Upload source could not be read",
            LocalControlErrorCode::InvalidRequest,
        )
    })?;
    if !same_file_identity(&opened_meta, &hashed_meta) {
        return Err(upload_file_error(
            "Upload source changed while it was being read",
            LocalControlErrorCode::InvalidRequest,
        ));
    }

    let envelope = create_upload_invocation_header(
        &invocation.rpc,
        LocalControlUploadBinding {
            size: opened_meta.len(),
            sha256,
        },
    )?;
    if envelope.len() > LOCAL_CONTROL_MAX_UPLOAD_REQUEST_HEADER_BYTES {
        return Err(upload_file_error(
            "Upload metadata exceeds the CLI byte limit",
            LocalControlErrorCode::InvalidRequest,
        ));
    }

    file.seek(SeekFrom::Start(0)).await.map_err(|_| {
        upload_file_error(
            "Upload source could not be read",
            LocalControlErrorCode::InvalidRequest,
        )
    })?;

    let stream =
        connect_local_endpoint(&invocation.rpc.descriptor.endpoint, &invocation.rpc.cancel).await?;
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let head_bytes = format_http_request_head(
        "POST",
        LOCAL_CONTROL_UPLOAD_PATH,
        &[
            ("authorization", format!("Bearer {}", invocation.rpc.token)),
            ("content-type", "application/octet-stream".to_string()),
            ("content-length", opened_meta.len().to_string()),
            ("expect", "100-continue".to_string()),
            (LOCAL_CONTROL_UPLOAD_REQUEST_HEADER, envelope),
            ("connection", "close".to_string()),
            ("user-agent", format!("DeepChat-CLI/{CLI_VERSION}")),
        ],
    );

    tokio::select! {
        biased;
        () = invocation.rpc.cancel.cancelled() => return Err(cancelled_error()),
        res = async {
            write_half.write_all(&head_bytes).await?;
            write_half.flush().await
        } => res.map_err(|e| crate::http_local::map_connect_io_error(&e))?,
    }

    // Wait for `100 Continue` or an immediate final error response before transmitting body bytes.
    let first_head = read_response_head(&mut reader, &invocation.rpc.cancel).await?;
    let final_head = if first_head.status_code == 100 {
        let mut remaining = opened_meta.len();
        let mut buf = vec![0u8; 64 * 1024];
        while remaining > 0 {
            if invocation.rpc.cancel.is_cancelled() {
                return Err(cancelled_error());
            }
            let want = usize::try_from(remaining)
                .unwrap_or(buf.len())
                .min(buf.len());
            let n = tokio::select! {
                biased;
                () = invocation.rpc.cancel.cancelled() => return Err(cancelled_error()),
                res = file.read(&mut buf[..want]) => res.map_err(|_| transport_failure("Upload source could not be read"))?,
            };
            if n == 0 {
                return Err(transport_failure("Upload source could not be read"));
            }
            let write_res = tokio::select! {
                biased;
                () = invocation.rpc.cancel.cancelled() => return Err(cancelled_error()),
                res = write_half.write_all(&buf[..n]) => res,
            };
            if let Err(err) = write_res {
                // Server may have sent an early response while closing the connection; try reading it.
                if let Ok(early) = read_response_head(&mut reader, &invocation.rpc.cancel).await {
                    return read_json_response(
                        &early,
                        &mut reader,
                        &invocation.rpc.id,
                        &invocation.rpc.cancel,
                    )
                    .await;
                }
                return Err(crate::http_local::map_connect_io_error(&err));
            }
            remaining -= n as u64;
        }
        let _ = tokio::select! {
            biased;
            () = invocation.rpc.cancel.cancelled() => return Err(cancelled_error()),
            res = write_half.flush() => res,
        };
        read_response_head(&mut reader, &invocation.rpc.cancel).await?
    } else if first_head.status_code >= 200 {
        first_head
    } else {
        return Err(protocol_failure(
            "DeepChat returned an unexpected interim HTTP status",
        ));
    };

    read_json_response(
        &final_head,
        &mut reader,
        &invocation.rpc.id,
        &invocation.rpc.cancel,
    )
    .await
}

pub async fn invoke_local_control_stream<F, Fut>(
    invocation: &CliRpcInvocation,
    mut on_event: F,
) -> Result<LocalControlRpcResponse, CliClientError>
where
    F: FnMut(LocalControlEventEnvelope) -> Fut,
    Fut: Future<Output = Result<(), CliClientError>>,
{
    if invocation.cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let body = create_invocation_body(invocation)?;
    let stream =
        connect_local_endpoint(&invocation.descriptor.endpoint, &invocation.cancel).await?;
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let head_bytes = format_http_request_head(
        "POST",
        LOCAL_CONTROL_STREAM_PATH,
        &[
            ("authorization", format!("Bearer {}", invocation.token)),
            ("content-type", "application/json".to_string()),
            ("content-length", body.len().to_string()),
            (LOCAL_CONTROL_METHOD_HEADER, invocation.method.clone()),
            ("connection", "close".to_string()),
            ("user-agent", format!("DeepChat-CLI/{CLI_VERSION}")),
        ],
    );

    tokio::select! {
        biased;
        () = invocation.cancel.cancelled() => return Err(cancelled_error()),
        res = async {
            write_half.write_all(&head_bytes).await?;
            write_half.write_all(&body).await?;
            write_half.flush().await
        } => res.map_err(|e| crate::http_local::map_connect_io_error(&e))?,
    }

    let head = read_response_head(&mut reader, &invocation.cancel).await?;
    let content_type = head.singular_header("content-type")?;
    if head.has_header("content-encoding") {
        return Err(protocol_failure(
            "Compressed local responses are not supported",
        ));
    }

    if !head.is_success() {
        let Some((media_type, params)) = parse_media_type(content_type) else {
            return Err(protocol_failure(
                "DeepChat returned a non-JSON error response",
            ));
        };
        if media_type != "application/json" || !params.iter().all(|p| p == "charset=utf-8") {
            return Err(protocol_failure(
                "DeepChat returned a non-JSON error response",
            ));
        }
        return read_json_response(&head, &mut reader, &invocation.id, &invocation.cancel).await;
    }

    let Some((media_type, params)) = parse_media_type(content_type) else {
        return Err(protocol_failure("DeepChat returned a non-NDJSON stream"));
    };
    if media_type != "application/x-ndjson" || !params.iter().all(|p| p == "charset=utf-8") {
        return Err(protocol_failure("DeepChat returned a non-NDJSON stream"));
    }

    let framing = head.body_framing()?;
    let mut body_reader = HttpBodyReader::new(&mut reader, framing);
    let mut pending: Vec<u8> = Vec::new();
    let mut expected_sequence: u64 = 0;
    let mut terminal: Option<LocalControlRpcResponse> = None;
    let mut chunk = [0u8; 32 * 1024];

    loop {
        let n = body_reader
            .read_chunk(&mut chunk, &invocation.cancel)
            .await?;
        if n == 0 {
            break;
        }
        let mut offset = 0usize;
        while offset < n {
            let slice = &chunk[offset..n];
            let newline_pos = slice.iter().position(|&b| b == b'\n');
            let end = newline_pos.unwrap_or(slice.len());
            if pending.len().saturating_add(end) > LOCAL_CONTROL_MAX_STREAM_RECORD_BYTES {
                return Err(protocol_failure(
                    "DeepChat stream record exceeds the CLI byte limit",
                ));
            }
            pending.extend_from_slice(&slice[..end]);
            let Some(nl_rel) = newline_pos else {
                break;
            };

            if pending.is_empty() {
                return Err(protocol_failure("DeepChat returned an empty stream record"));
            }
            let raw: Value = serde_json::from_slice(&pending)
                .map_err(|_| protocol_failure("DeepChat returned an invalid stream record"))?;
            let record = LocalControlStreamRecord::parse_value(raw)
                .map_err(|_| protocol_failure("DeepChat returned an invalid stream record"))?;
            pending.clear();

            match record {
                LocalControlStreamRecord::Response(resp) => {
                    if terminal.is_some() {
                        return Err(protocol_failure(
                            "DeepChat returned multiple terminal records",
                        ));
                    }
                    if resp.id() != invocation.id {
                        return Err(protocol_failure(
                            "DeepChat stream result ID did not match the request",
                        ));
                    }
                    terminal = Some(resp);
                }
                LocalControlStreamRecord::Event(event) => {
                    if terminal.is_some() {
                        return Err(protocol_failure(
                            "DeepChat returned an event after the terminal record",
                        ));
                    }
                    if event.request_id.as_deref() != Some(invocation.id.as_str())
                        || event.sequence != expected_sequence
                    {
                        return Err(protocol_failure(
                            "DeepChat stream event identity or order did not match",
                        ));
                    }
                    expected_sequence += 1;
                    on_event(event).await?;
                }
            }
            offset += nl_rel + 1;
        }
    }

    if !pending.is_empty() {
        return Err(protocol_failure(
            "DeepChat stream ended with an incomplete record",
        ));
    }
    terminal.ok_or_else(|| protocol_failure("DeepChat stream ended without a terminal record"))
}
