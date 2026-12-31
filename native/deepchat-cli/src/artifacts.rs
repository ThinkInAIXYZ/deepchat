use crate::discovery::normalize_path;
use crate::errors::{
    CliClientError, CliExitCode, LocalControlErrorCode, exit_code_for_remote_error,
};
use crate::http_local::{
    HttpBodyReader, HttpResponseHead, cancelled_error, connect_local_endpoint,
    format_http_request_head, map_connect_io_error, protocol_failure, read_response_head,
};
use crate::protocol::{
    LOCAL_CONTROL_ARTIFACT_PATH_PREFIX, LocalControlDescriptor, LocalControlRpcResponse,
    is_canonical_nonneg_int,
};
use crate::transport::CLI_VERSION;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

const MAX_ERROR_RESPONSE_BYTES: usize = 64 * 1024;
const PORTABLE_COPY_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArtifactMetadata {
    pub id: String,
    pub request_id: String,
    pub owner: String,
    pub mime_type: String,
    pub size: u64,
    pub sha256: String,
    pub filename: String,
    pub created_at: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone)]
pub struct ArtifactDownloadInput {
    pub descriptor: LocalControlDescriptor,
    pub token: String,
    pub metadata: ArtifactMetadata,
    pub output_path: PathBuf,
    pub overwrite: bool,
    pub cancel: CancellationToken,
}

async fn read_remote_failure<R: AsyncRead + Unpin>(
    head: &HttpResponseHead,
    reader: &mut BufReader<R>,
    cancel: &CancellationToken,
) -> CliClientError {
    let framing = match head.body_framing() {
        Ok(f) => f,
        Err(e) => return e,
    };
    let mut body_reader = HttpBodyReader::new(reader, framing);
    let mut body = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match body_reader.read_chunk(&mut chunk, cancel).await {
            Ok(0) => break,
            Ok(n) => {
                if body.len().saturating_add(n) > MAX_ERROR_RESPONSE_BYTES {
                    return protocol_failure(
                        "DeepChat artifact error response exceeds the byte limit",
                    );
                }
                body.extend_from_slice(&chunk[..n]);
            }
            Err(err) => return err,
        }
    }

    let Ok(raw) = serde_json::from_slice::<Value>(&body) else {
        return protocol_failure("DeepChat returned an invalid artifact error response");
    };
    match LocalControlRpcResponse::parse_value(raw) {
        Ok(LocalControlRpcResponse::Failure(fail)) => CliClientError::new(
            fail.error.code,
            fail.error.message.clone(),
            exit_code_for_remote_error(&fail.error),
            fail.error.retriable,
        ),
        Ok(LocalControlRpcResponse::Success(_)) => {
            protocol_failure("DeepChat returned a success envelope with an error status")
        }
        Err(_) => protocol_failure("DeepChat returned an invalid artifact error response"),
    }
}

async fn receive_artifact(
    input: &ArtifactDownloadInput,
    file: &mut tokio::fs::File,
) -> Result<(), CliClientError> {
    if input.cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let stream = connect_local_endpoint(&input.descriptor.endpoint, &input.cancel).await?;
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let path = format!("{LOCAL_CONTROL_ARTIFACT_PATH_PREFIX}{}", input.metadata.id);
    let head_bytes = format_http_request_head(
        "GET",
        &path,
        &[
            ("authorization", format!("Bearer {}", input.token)),
            ("connection", "close".to_string()),
            ("user-agent", format!("DeepChat-CLI/{CLI_VERSION}")),
        ],
    );

    tokio::select! {
        biased;
        () = input.cancel.cancelled() => return Err(cancelled_error()),
        res = async {
            write_half.write_all(&head_bytes).await?;
            write_half.flush().await
        } => res.map_err(|e| map_connect_io_error(&e))?,
    }

    let head = read_response_head(&mut reader, &input.cancel).await?;
    if !head.is_success() {
        return Err(read_remote_failure(&head, &mut reader, &input.cancel).await);
    }

    let content_length = head.singular_header("content-length")?;
    let content_type = head.singular_header("content-type")?;
    let artifact_id = head.singular_header("x-deepchat-artifact-id")?;
    let expected_hash = head.singular_header("x-content-sha256")?;

    let Some(cl_raw) = content_length.filter(|s| is_canonical_nonneg_int(s)) else {
        return Err(protocol_failure(
            "DeepChat returned an invalid artifact Content-Length",
        ));
    };
    let declared_size: u64 = cl_raw
        .parse()
        .map_err(|_| protocol_failure("DeepChat returned an invalid artifact Content-Length"))?;
    if declared_size != input.metadata.size {
        return Err(protocol_failure(
            "DeepChat artifact size changed after description",
        ));
    }
    if content_type
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
        != Some(input.metadata.mime_type.to_ascii_lowercase().as_str())
    {
        return Err(protocol_failure(
            "DeepChat artifact MIME type changed after description",
        ));
    }
    if artifact_id != Some(input.metadata.id.as_str())
        || expected_hash != Some(input.metadata.sha256.as_str())
    {
        return Err(protocol_failure(
            "DeepChat artifact identity changed after description",
        ));
    }

    let framing = head.body_framing()?;
    let mut body_reader = HttpBodyReader::new(&mut reader, framing);
    let mut hasher = Sha256::new();
    let mut bytes_written: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];

    loop {
        let n = body_reader.read_chunk(&mut buf, &input.cancel).await?;
        if n == 0 {
            break;
        }
        if bytes_written.saturating_add(n as u64) > input.metadata.size {
            return Err(protocol_failure(
                "DeepChat artifact exceeded its declared size",
            ));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).await.map_err(|err| {
            CliClientError::new(
                LocalControlErrorCode::Conflict,
                format!("Cannot write artifact output: {err}"),
                CliExitCode::Domain,
                false,
            )
        })?;
        bytes_written += n as u64;
    }

    if bytes_written != input.metadata.size {
        return Err(protocol_failure("DeepChat artifact was truncated"));
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if digest != input.metadata.sha256 {
        return Err(protocol_failure("DeepChat artifact checksum did not match"));
    }
    Ok(())
}

fn output_already_exists(output_path: &Path) -> CliClientError {
    CliClientError::new(
        LocalControlErrorCode::Conflict,
        format!("Output already exists: {}", output_path.display()),
        CliExitCode::Domain,
        false,
    )
}

fn is_hardlink_unavailable(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
    ) {
        return true;
    }
    #[cfg(unix)]
    {
        matches!(
            error.raw_os_error(),
            Some(
                libc::EACCES
                    | libc::EINVAL
                    | libc::EMLINK
                    | libc::ENOSYS
                    | libc::ENOTSUP
                    | libc::EPERM
                    | libc::EXDEV
            )
        )
    }
    #[cfg(not(unix))]
    {
        false
    }
}

async fn copy_download_exclusive(
    temp_path: &Path,
    output_path: &Path,
) -> Result<(), CliClientError> {
    let mut open_opts = tokio::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        open_opts.mode(0o600);
    }
    let mut output = open_opts.open(output_path).await.map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            output_already_exists(output_path)
        } else {
            CliClientError::new(
                LocalControlErrorCode::Conflict,
                format!("Cannot publish artifact output: {err}"),
                CliExitCode::Domain,
                false,
            )
        }
    })?;

    let copy_result: Result<(), CliClientError> = async {
        let mut source = tokio::fs::File::open(temp_path).await.map_err(|err| {
            CliClientError::new(
                LocalControlErrorCode::Conflict,
                format!("Cannot read temporary artifact: {err}"),
                CliExitCode::Domain,
                false,
            )
        })?;
        let mut buffer = vec![0u8; PORTABLE_COPY_BUFFER_BYTES];
        loop {
            let n = source.read(&mut buffer).await.map_err(|err| {
                CliClientError::new(
                    LocalControlErrorCode::Conflict,
                    format!("Cannot read temporary artifact: {err}"),
                    CliExitCode::Domain,
                    false,
                )
            })?;
            if n == 0 {
                break;
            }
            output.write_all(&buffer[..n]).await.map_err(|err| {
                CliClientError::new(
                    LocalControlErrorCode::Conflict,
                    format!("Cannot write artifact output: {err}"),
                    CliExitCode::Domain,
                    false,
                )
            })?;
        }
        output.sync_all().await.map_err(|err| {
            CliClientError::new(
                LocalControlErrorCode::Conflict,
                format!("Cannot flush artifact output: {err}"),
                CliExitCode::Domain,
                false,
            )
        })?;
        Ok(())
    }
    .await;

    drop(output);
    if let Err(err) = copy_result {
        let _ = tokio::fs::remove_file(output_path).await;
        return Err(err);
    }
    Ok(())
}

pub async fn publish_artifact_download(
    temp_path: &Path,
    output_path: &Path,
    overwrite: bool,
) -> Result<(), CliClientError> {
    if !overwrite {
        match tokio::fs::hard_link(temp_path, output_path).await {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(output_already_exists(output_path));
            }
            Err(err) if is_hardlink_unavailable(&err) => {
                return copy_download_exclusive(temp_path, output_path).await;
            }
            Err(err) => {
                return Err(CliClientError::new(
                    LocalControlErrorCode::Conflict,
                    format!("Cannot publish artifact output: {err}"),
                    CliExitCode::Domain,
                    false,
                ));
            }
        }
    }

    tokio::fs::rename(temp_path, output_path)
        .await
        .map_err(|err| {
            CliClientError::new(
                LocalControlErrorCode::Conflict,
                format!("Cannot publish artifact output: {err}"),
                CliExitCode::Domain,
                false,
            )
        })
}

pub async fn download_artifact(input: &ArtifactDownloadInput) -> Result<PathBuf, CliClientError> {
    if input.output_path.to_string_lossy().contains('\0') {
        return Err(CliClientError::new(
            LocalControlErrorCode::InvalidRequest,
            "Output path contains NUL",
            CliExitCode::Usage,
            false,
        ));
    }

    let abs_output = if input.output_path.is_absolute() {
        normalize_path(&input.output_path)
    } else {
        let cwd = std::env::current_dir().map_err(|err| {
            CliClientError::new(
                LocalControlErrorCode::InternalError,
                format!("Cannot resolve current directory: {err}"),
                CliExitCode::Internal,
                false,
            )
        })?;
        normalize_path(&cwd.join(&input.output_path))
    };

    let parent = abs_output.parent().unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(".deepchat-{}.tmp", uuid::Uuid::new_v4()));

    let mut open_opts = tokio::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        open_opts.mode(0o600);
    }
    let mut handle = open_opts.open(&temp_path).await.map_err(|err| {
        CliClientError::new(
            LocalControlErrorCode::Conflict,
            format!(
                "Cannot create temporary output beside {}: {err}",
                abs_output.display()
            ),
            CliExitCode::Domain,
            false,
        )
    })?;

    let result = async {
        receive_artifact(input, &mut handle).await?;
        handle.sync_all().await.map_err(|err| {
            CliClientError::new(
                LocalControlErrorCode::Conflict,
                format!("Cannot flush artifact output: {err}"),
                CliExitCode::Domain,
                false,
            )
        })?;
        drop(handle);
        publish_artifact_download(&temp_path, &abs_output, input.overwrite).await?;
        Ok(abs_output)
    }
    .await;

    let _ = tokio::fs::remove_file(&temp_path).await;
    result
}
