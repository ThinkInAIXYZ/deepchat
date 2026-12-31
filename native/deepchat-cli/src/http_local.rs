use crate::errors::{CliClientError, CliExitCode, LocalControlErrorCode};
use crate::protocol::{LocalControlEndpoint, is_canonical_nonneg_int};
use std::collections::BTreeMap;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader, ReadBuf};
use tokio_util::sync::CancellationToken;

const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_HEADER_LINES: usize = 256;
const MAX_CHUNK_LINE_BYTES: usize = 8 * 1024;
const MAX_TRAILER_BYTES: usize = 16 * 1024;

pub enum LocalStream {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeClient),
}

impl AsyncRead for LocalStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for LocalStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

pub fn transport_failure(message: impl Into<String>) -> CliClientError {
    CliClientError::new(
        LocalControlErrorCode::Unavailable,
        message,
        CliExitCode::Unavailable,
        true,
    )
}

pub fn protocol_failure(message: impl Into<String>) -> CliClientError {
    CliClientError::new(
        LocalControlErrorCode::InternalError,
        message,
        CliExitCode::Internal,
        false,
    )
}

pub fn cancelled_error() -> CliClientError {
    CliClientError::new(
        LocalControlErrorCode::Cancelled,
        "CLI request was cancelled",
        CliExitCode::Cancelled,
        false,
    )
}

pub fn map_connect_io_error(error: &io::Error) -> CliClientError {
    let message = match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused | io::ErrorKind::BrokenPipe => {
            "DeepChat local control server is unavailable".to_string()
        }
        _ => format!("Cannot connect to DeepChat: {error}"),
    };
    transport_failure(message)
}

#[cfg(unix)]
pub async fn connect_local_endpoint(
    endpoint: &LocalControlEndpoint,
    cancel: &CancellationToken,
) -> Result<LocalStream, CliClientError> {
    let path = match endpoint {
        LocalControlEndpoint::Unix { path } => path,
        LocalControlEndpoint::Pipe { .. } => {
            return Err(transport_failure(
                "Named pipe endpoints are not supported on Unix",
            ));
        }
    };
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let stream = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(cancelled_error()),
        res = tokio::net::UnixStream::connect(path) => res.map_err(|e| map_connect_io_error(&e))?,
    };
    Ok(LocalStream::Unix(stream))
}

#[cfg(windows)]
pub async fn connect_local_endpoint(
    endpoint: &LocalControlEndpoint,
    cancel: &CancellationToken,
) -> Result<LocalStream, CliClientError> {
    use tokio::net::windows::named_pipe::ClientOptions;
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

    let name = match endpoint {
        LocalControlEndpoint::Pipe { name } => name,
        LocalControlEndpoint::Unix { .. } => {
            return Err(transport_failure(
                "Unix socket endpoints are not supported on Windows",
            ));
        }
    };

    loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        match ClientOptions::new().open(name) {
            Ok(client) => return Ok(LocalStream::Pipe(client)),
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(cancelled_error()),
                    () = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
                }
            }
            Err(err) => return Err(map_connect_io_error(&err)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponseHead {
    pub status_code: u16,
    pub headers: BTreeMap<String, Vec<String>>,
}

impl HttpResponseHead {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status_code)
    }

    pub fn singular_header(&self, name: &str) -> Result<Option<&str>, CliClientError> {
        let key = name.to_ascii_lowercase();
        let Some(values) = self.headers.get(&key) else {
            return Ok(None);
        };
        if values.len() != 1 {
            return Err(protocol_failure(format!(
                "DeepChat returned multiple {name} headers"
            )));
        }
        Ok(Some(values[0].as_str()))
    }

    pub fn has_header(&self, name: &str) -> bool {
        self.headers.contains_key(&name.to_ascii_lowercase())
    }

    pub fn declared_content_length(
        &self,
        max_bytes: usize,
    ) -> Result<Option<usize>, CliClientError> {
        let raw = self.singular_header("content-length")?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        if !is_canonical_nonneg_int(raw) {
            return Err(protocol_failure(
                "DeepChat returned an invalid Content-Length",
            ));
        }
        let len: usize = raw
            .parse()
            .map_err(|_| protocol_failure("DeepChat response exceeds the CLI byte limit"))?;
        if len > max_bytes {
            return Err(protocol_failure(
                "DeepChat response exceeds the CLI byte limit",
            ));
        }
        Ok(Some(len))
    }

    pub fn body_framing(&self) -> Result<BodyFraming, CliClientError> {
        let te_values = self.headers.get("transfer-encoding");
        let cl_values = self.headers.get("content-length");
        if te_values.is_some() && cl_values.is_some() {
            return Err(protocol_failure(
                "DeepChat returned both Transfer-Encoding and Content-Length",
            ));
        }
        if let Some(values) = te_values {
            let joined = values
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(",");
            if joined != "chunked" {
                return Err(protocol_failure(
                    "DeepChat returned an unsupported Transfer-Encoding",
                ));
            }
            return Ok(BodyFraming::Chunked);
        }
        if let Some(raw) = self.singular_header("content-length")? {
            if !is_canonical_nonneg_int(raw) {
                return Err(protocol_failure(
                    "DeepChat returned an invalid Content-Length",
                ));
            }
            let len: u64 = raw
                .parse()
                .map_err(|_| protocol_failure("DeepChat returned an invalid Content-Length"))?;
            return Ok(BodyFraming::ContentLength(len));
        }
        Ok(BodyFraming::UntilEof)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyFraming {
    ContentLength(u64),
    Chunked,
    UntilEof,
}

async fn read_line_bounded<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_len: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CliClientError> {
    let mut line = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let available = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(cancelled_error()),
            res = reader.fill_buf() => res.map_err(|e| transport_failure(format!("Local response failed: {e}")))?,
        };
        if available.is_empty() {
            return Ok(line);
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let take = nl + 1;
            if line.len().saturating_add(take) > max_len {
                return Err(protocol_failure("DeepChat response header exceeds limit"));
            }
            line.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(line);
        }
        let len = available.len();
        if line.len().saturating_add(len) > max_len {
            return Err(protocol_failure("DeepChat response header exceeds limit"));
        }
        line.extend_from_slice(available);
        reader.consume(len);
    }
}

pub async fn read_response_head<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    cancel: &CancellationToken,
) -> Result<HttpResponseHead, CliClientError> {
    let status_bytes = read_line_bounded(reader, MAX_RESPONSE_HEADER_BYTES, cancel).await?;
    if status_bytes.is_empty() {
        return Err(transport_failure(
            "DeepChat closed the connection before sending a response",
        ));
    }
    let status_line = std::str::from_utf8(&status_bytes)
        .map_err(|_| protocol_failure("DeepChat returned a non-UTF-8 HTTP status line"))?
        .trim_end_matches(['\r', '\n']);

    let mut parts = status_line.splitn(3, ' ');
    let version = parts
        .next()
        .ok_or_else(|| protocol_failure("Malformed HTTP status line"))?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(protocol_failure("Unsupported HTTP response version"));
    }
    let status_str = parts
        .next()
        .ok_or_else(|| protocol_failure("Malformed HTTP status line"))?;
    if status_str.len() != 3 || !status_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(protocol_failure("Invalid HTTP status code"));
    }
    let status_code: u16 = status_str
        .parse()
        .map_err(|_| protocol_failure("Invalid HTTP status code"))?;

    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut total_bytes = status_bytes.len();
    for _ in 0..MAX_RESPONSE_HEADER_LINES {
        let line_bytes = read_line_bounded(
            reader,
            MAX_RESPONSE_HEADER_BYTES.saturating_sub(total_bytes),
            cancel,
        )
        .await?;
        if line_bytes.is_empty() {
            return Err(transport_failure(
                "DeepChat closed the connection before completing response headers",
            ));
        }
        total_bytes = total_bytes.saturating_add(line_bytes.len());
        let line = std::str::from_utf8(&line_bytes)
            .map_err(|_| protocol_failure("DeepChat returned non-UTF-8 HTTP headers"))?
            .trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return Ok(HttpResponseHead {
                status_code,
                headers,
            });
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(protocol_failure("Malformed HTTP response header"));
        };
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(protocol_failure("Empty HTTP header name"));
        }
        headers
            .entry(key)
            .or_default()
            .push(value.trim().to_string());
    }

    Err(protocol_failure("DeepChat returned too many HTTP headers"))
}

pub struct HttpBodyReader<'a, R: AsyncRead + Unpin> {
    reader: &'a mut BufReader<R>,
    state: BodyReadState,
}

enum BodyReadState {
    ContentLength { remaining: u64 },
    Chunked { chunk_remaining: u64, done: bool },
    UntilEof { done: bool },
}

impl<'a, R: AsyncRead + Unpin> HttpBodyReader<'a, R> {
    pub fn new(reader: &'a mut BufReader<R>, framing: BodyFraming) -> Self {
        let state = match framing {
            BodyFraming::ContentLength(len) => BodyReadState::ContentLength { remaining: len },
            BodyFraming::Chunked => BodyReadState::Chunked {
                chunk_remaining: 0,
                done: false,
            },
            BodyFraming::UntilEof => BodyReadState::UntilEof { done: false },
        };
        Self { reader, state }
    }

    /// Reads the next chunk of body bytes into `buf`, returning `0` on clean EOF.
    pub async fn read_chunk(
        &mut self,
        buf: &mut [u8],
        cancel: &CancellationToken,
    ) -> Result<usize, CliClientError> {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        match &mut self.state {
            BodyReadState::ContentLength { remaining } => {
                if *remaining == 0 {
                    return Ok(0);
                }
                let want = usize::try_from(*remaining)
                    .unwrap_or(buf.len())
                    .min(buf.len());
                let n = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(cancelled_error()),
                    res = self.reader.read(&mut buf[..want]) => res.map_err(|e| transport_failure(format!("Local response failed: {e}")))?,
                };
                if n == 0 {
                    return Err(protocol_failure("DeepChat response length did not match"));
                }
                *remaining -= n as u64;
                Ok(n)
            }
            BodyReadState::UntilEof { done } => {
                if *done {
                    return Ok(0);
                }
                let n = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(cancelled_error()),
                    res = self.reader.read(buf) => res.map_err(|e| transport_failure(format!("Local response failed: {e}")))?,
                };
                if n == 0 {
                    *done = true;
                }
                Ok(n)
            }
            BodyReadState::Chunked {
                chunk_remaining,
                done,
            } => {
                if *done {
                    return Ok(0);
                }
                if *chunk_remaining == 0 {
                    let size_line =
                        read_line_bounded(self.reader, MAX_CHUNK_LINE_BYTES, cancel).await?;
                    if size_line.is_empty() {
                        return Err(protocol_failure("DeepChat chunked response was truncated"));
                    }
                    let size_str = std::str::from_utf8(&size_line)
                        .map_err(|_| protocol_failure("Invalid HTTP chunk header"))?
                        .trim_end_matches(['\r', '\n']);
                    let hex_part = size_str.split(';').next().unwrap_or("").trim();
                    if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(protocol_failure("Invalid HTTP chunk size"));
                    }
                    let chunk_size = u64::from_str_radix(hex_part, 16)
                        .map_err(|_| protocol_failure("Invalid HTTP chunk size"))?;
                    if chunk_size == 0 {
                        // Consume optional trailers until empty line
                        let mut trailer_bytes = 0usize;
                        loop {
                            let trailer = read_line_bounded(
                                self.reader,
                                MAX_TRAILER_BYTES.saturating_sub(trailer_bytes),
                                cancel,
                            )
                            .await?;
                            if trailer.is_empty() {
                                break;
                            }
                            trailer_bytes = trailer_bytes.saturating_add(trailer.len());
                            if trailer == b"\r\n" || trailer == b"\n" {
                                break;
                            }
                        }
                        *done = true;
                        return Ok(0);
                    }
                    *chunk_remaining = chunk_size;
                }

                let want = usize::try_from(*chunk_remaining)
                    .unwrap_or(buf.len())
                    .min(buf.len());
                let n = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(cancelled_error()),
                    res = self.reader.read(&mut buf[..want]) => res.map_err(|e| transport_failure(format!("Local response failed: {e}")))?,
                };
                if n == 0 {
                    return Err(protocol_failure("DeepChat chunked response was truncated"));
                }
                *chunk_remaining -= n as u64;
                if *chunk_remaining == 0 {
                    // Consume trailing CRLF after chunk payload
                    let crlf = read_line_bounded(self.reader, 2, cancel).await?;
                    if crlf != b"\r\n" && crlf != b"\n" {
                        return Err(protocol_failure("Invalid HTTP chunk terminator"));
                    }
                }
                Ok(n)
            }
        }
    }
}

pub fn format_http_request_head(method: &str, path: &str, headers: &[(&str, String)]) -> Vec<u8> {
    let mut out = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n");
    for (name, value) in headers {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out.into_bytes()
}
