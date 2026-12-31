use crate::errors::{CliClientError, CliExitCode, LocalControlErrorCode};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

pub const MAX_CLI_STDIN_BYTES: usize = 4 * 1024 * 1024;

pub async fn read_bounded_utf8_stdin<R>(
    mut reader: R,
    cancel: CancellationToken,
    max_bytes: usize,
) -> Result<String, CliClientError>
where
    R: AsyncRead + Unpin,
{
    if max_bytes == 0 {
        return Err(CliClientError::new(
            LocalControlErrorCode::InternalError,
            "Invalid CLI stdin byte limit",
            CliExitCode::Internal,
            false,
        ));
    }
    if cancel.is_cancelled() {
        return Err(CliClientError::new(
            LocalControlErrorCode::Cancelled,
            "CLI input was cancelled",
            CliExitCode::Cancelled,
            false,
        ));
    }

    let mut buffer = Vec::new();
    let mut chunk = [0u8; 16 * 1024];

    loop {
        let read_result = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(CliClientError::new(
                    LocalControlErrorCode::Cancelled,
                    "CLI input was cancelled",
                    CliExitCode::Cancelled,
                    false,
                ));
            }
            res = reader.read(&mut chunk) => res,
        };

        let n = read_result.map_err(|err| {
            if cancel.is_cancelled() {
                CliClientError::new(
                    LocalControlErrorCode::Cancelled,
                    "CLI input was cancelled",
                    CliExitCode::Cancelled,
                    false,
                )
            } else {
                CliClientError::new(
                    LocalControlErrorCode::InternalError,
                    format!("Failed reading standard input: {err}"),
                    CliExitCode::Internal,
                    false,
                )
            }
        })?;

        if n == 0 {
            break;
        }
        if buffer.len().saturating_add(n) > max_bytes {
            return Err(CliClientError::new(
                LocalControlErrorCode::BodyTooLarge,
                "Standard input exceeds the CLI byte limit",
                CliExitCode::Usage,
                false,
            ));
        }
        buffer.extend_from_slice(&chunk[..n]);
    }

    String::from_utf8(buffer).map_err(|_| {
        CliClientError::new(
            LocalControlErrorCode::InvalidRequest,
            "Standard input is not valid UTF-8",
            CliExitCode::Usage,
            false,
        )
    })
}
