use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use dim_agent_runtime::AgentError;

use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

pub const OUTPUT_PREVIEW_MAX_LINES: usize = 2_000;
pub const OUTPUT_PREVIEW_MAX_BYTES: usize = 50 * 1024;
pub const PREVIEW_BUFFER_HEADROOM_BYTES: usize = OUTPUT_PREVIEW_MAX_BYTES * 2;
pub const OUTPUT_FILE_BYTE_LIMIT: u64 = 64 * 1024 * 1024;
pub(crate) const OUTPUT_PAGE_BYTES: u64 = 1024 * 1024;
pub(crate) const OUTPUT_PAGE_BYTES_MAX: u64 = 4 * 1024 * 1024;
pub const EXIT_STDIO_GRACE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
}
impl Decoder {
    pub fn write(&mut self, chunk: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(chunk);
        self.decode(&input, false)
    }
    pub fn end(&mut self) -> String {
        let input = std::mem::take(&mut self.pending);
        self.decode(&input, true)
    }
    fn decode(&mut self, input: &[u8], last: bool) -> String {
        let mut output = String::new();
        let mut offset = 0;
        while offset < input.len() {
            let first = input[offset];
            if first <= 0x7f {
                output.push(first as char);
                offset += 1;
                continue;
            }
            let length = match first {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => 0,
            };
            if length == 0 {
                output.push_str(&escape_byte(first));
                offset += 1;
                continue;
            }
            if offset + length > input.len() {
                if !last {
                    self.pending = input[offset..].to_vec();
                    break;
                }
                output.push_str(&escape_byte(first));
                offset += 1;
                continue;
            }
            match std::str::from_utf8(&input[offset..offset + length]) {
                Ok(text) => {
                    output.push_str(text);
                    offset += length;
                }
                Err(_) => {
                    output.push_str(&escape_byte(first));
                    offset += 1;
                }
            }
        }
        output
    }
}

fn escape_byte(byte: u8) -> String {
    format!("<0x{byte:02X}>")
}

pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|&ch| {
            !(matches!(ch, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}')
                || matches!(ch, '\u{7f}'..='\u{9f}' | '\u{fff9}'..='\u{fffb}'))
        })
        .collect()
}

pub(crate) fn head_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn tail_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

pub fn truncate_preview(text: &str) -> String {
    let sanitized = sanitize(text);
    if sanitized.is_empty() {
        return sanitized;
    }
    let lines: Vec<&str> = sanitized.split('\n').collect();
    let tail = &lines[lines.len().saturating_sub(OUTPUT_PREVIEW_MAX_LINES)..];
    let joined = tail.join("\n");
    if joined.len() <= OUTPUT_PREVIEW_MAX_BYTES {
        return joined;
    }
    if tail.len() == 1 || (tail.len() == 2 && tail[1].is_empty()) {
        let suffix = if tail.len() == 2 { "\n" } else { "" };
        return format!(
            "{}{suffix}",
            tail_bytes(tail[0], OUTPUT_PREVIEW_MAX_BYTES - suffix.len())
        );
    }
    let (mut low, mut high) = (0, tail.len() - 1);
    while low < high {
        let middle = (low + high) / 2;
        if tail[middle..].join("\n").len() <= OUTPUT_PREVIEW_MAX_BYTES {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    let joined = tail[low..].join("\n");
    tail_bytes(&joined, OUTPUT_PREVIEW_MAX_BYTES).to_owned()
}

pub fn bounded_preview(preview: &str, decoded: usize) -> (String, bool) {
    let text = truncate_preview(preview);
    let truncated = decoded > preview.len() || text.len() < sanitize(preview).len();
    (text, truncated)
}

pub fn capture_preview(preview: &mut String, text: &str) {
    preview.push_str(text);
    if preview.len() > PREVIEW_BUFFER_HEADROOM_BYTES {
        let keep = tail_bytes(preview, PREVIEW_BUFFER_HEADROOM_BYTES);
        let keep = keep
            .find('\n')
            .filter(|index| index + 1 < keep.len())
            .map_or(keep, |index| &keep[index + 1..]);
        *preview = keep.to_owned();
    }
}

pub trait OutputSink: Send + Sync {
    fn push(&self, text: &str) -> impl Future<Output = ()> + Send;
}

pub async fn pump(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    output: Arc<impl OutputSink>,
    stop: CancellationToken,
) {
    let mut decoder = Decoder::default();
    let mut buffer = vec![0; 16 * 1024];
    let mut drain_budget = EXIT_STDIO_GRACE;
    loop {
        let draining = stop.is_cancelled();
        let started = Instant::now();
        let read = if draining {
            if drain_budget.is_zero() {
                break;
            }
            match tokio::time::timeout(drain_budget, pipe.read(&mut buffer)).await {
                Ok(read) => read,
                Err(_) => break,
            }
        } else {
            tokio::select! {
                read = pipe.read(&mut buffer) => read,
                _ = stop.cancelled() => continue,
            }
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let text = decoder.write(&buffer[..count]);
                if draining {
                    drain_budget = drain_budget.saturating_sub(started.elapsed());
                }
                output.push(&text).await;
            }
        }
    }
    output.push(&decoder.end()).await;
}

#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputPageError {
    #[error("{0}")]
    Read(#[serde(skip)] AgentError),
    #[error("no such task is known on this branch")]
    Unknown,
    #[error("the task's output file is no longer available")]
    Unavailable,
    #[error("environment `{target}` is offline")]
    EnvOffline { target: String },
    #[error("BackgroundExec is closed")]
    Closed,
    #[error("limit must be at least 1")]
    InvalidLimit,
}

pub(crate) const PAGE_CHAR_TRAILING_BYTES: usize = 3;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPage {
    pub text: String,
    pub bytes: u64,
    pub total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<u64>,
    pub truncated: bool,
}

pub(crate) fn decode_page(
    buffer: &[u8],
    cursor: u64,
    limit_bytes: usize,
    truncated: bool,
) -> Result<OutputPage, OutputPageError> {
    let read = buffer.len();
    let budget = read.min(limit_bytes);
    let mut end = std::str::from_utf8(&buffer[..budget]).map_or_else(|e| e.valid_up_to(), str::len);
    if end == 0 && read > 0 {
        let whole = match buffer[0] {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        if whole <= read {
            end = whole;
        }
    }
    let text =
        sanitize(std::str::from_utf8(&buffer[..end]).map_err(|_| OutputPageError::Unavailable)?);
    let next_cursor = (read >= limit_bytes && end > 0).then_some(cursor + end as u64);
    Ok(OutputPage {
        text,
        bytes: end as u64,
        total_bytes: 0,
        next_cursor,
        truncated,
    })
}

#[cfg_attr(
    not(any(feature = "pty", test)),
    allow(
        dead_code,
        reason = "terminal output regularization is used when PTY support is enabled"
    )
)]
pub fn regularize_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\x07' {
                            break;
                        }
                    }
                }
                Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
                    chars.next();
                    chars.next();
                }
                _ => {}
            }
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
                out.push('\n');
            } else {
                let mut segment = String::new();
                while let Some(&next) = chars.peek() {
                    if next == '\n' {
                        break;
                    }
                    segment.push(next);
                    chars.next();
                }
                out.push_str(&segment);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) async fn page_file(
    path: &std::path::Path,
    cursor: u64,
    limit: usize,
) -> Result<OutputPage, OutputPageError> {
    use std::io::SeekFrom;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| OutputPageError::Unavailable)?;
    file.seek(SeekFrom::Start(cursor))
        .await
        .map_err(|_| OutputPageError::Unavailable)?;
    let mut buffer = vec![0u8; limit + PAGE_CHAR_TRAILING_BYTES];
    let mut read = 0;
    while read < buffer.len() {
        match file.read(&mut buffer[read..]).await {
            Ok(0) => break,
            Ok(bytes) => read += bytes,
            Err(_) => return Err(OutputPageError::Unavailable),
        }
    }
    let metadata = file.metadata().await.ok();
    let truncated = metadata
        .as_ref()
        .is_some_and(|m| m.len() >= OUTPUT_FILE_BYTE_LIMIT);
    let mut page = decode_page(&buffer[..read], cursor, limit, truncated)?;
    page.total_bytes = metadata.map(|m| m.len()).unwrap_or(0);
    Ok(page)
}
