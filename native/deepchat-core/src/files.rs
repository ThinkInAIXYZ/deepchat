use crate::runtime_ctx::CoreRuntimeContext;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event as XmlEvent;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use zip::ZipArchive;

mod tables;

const MAX_EXTRACTED_CHARS: usize = 512_000;
const MAX_TEMP_WRITE_BYTES: usize = 25 * 1024 * 1024;
const MAX_READ_FILE_BYTES: u64 = 30 * 1024 * 1024;
const MAX_SVG_BYTES: usize = 1024 * 1024;
const MAX_PDF_STREAM_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;
const MAX_REMOTE_IMAGE_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedDocument {
    pub text: String,
    pub mime_type: String,
    pub format: String,
    pub page_count: Option<usize>,
    pub truncated: bool,
}

pub fn detect_mime_type(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "log" | "env" | "gitignore" => "text/plain",
        "md" | "markdown" | "mdx" => "text/markdown",
        "html" | "htm" => "text/html",
        "css" | "scss" | "less" => "text/css",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" | "jsonl" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "xml" => "application/xml",
        "rtf" => "application/rtf",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "mts" | "cts" | "tsx" | "jsx" => "text/typescript",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "go" => "text/x-go",
        "java" => "text/x-java",
        "c" | "h" => "text/x-c",
        "cpp" | "cc" | "hpp" => "text/x-c++",
        "sh" | "bash" | "zsh" => "text/x-shellscript",
        "sql" => "application/sql",
        "pdf" => "application/pdf",
        "docx" | "docm" | "dotx" | "dotm" => {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        }
        "xlsx" | "xlsm" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" | "pptm" | "ppsx" | "ppsm" => {
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        }
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "opus" => "audio/opus",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// Pure-Rust document extraction replacing `mammoth`, `pdf-parse-new`, `xlsx`, and `turndown`.
/// Extracts DOCX, XLSX, PPTX, ODT, PDF (including FlateDecode compressed streams), HTML,
/// Markdown, and plain text in document order.
pub fn extract_document(path: &Path) -> Result<ExtractedDocument, String> {
    if !path.is_file() {
        return Err(format!("file does not exist: {}", path.display()));
    }
    let mime = detect_mime_type(path);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let (raw_text, format, page_count) = match ext.as_str() {
        "docx" => (extract_docx(path)?, "docx".into(), None),
        "xlsx" => (extract_xlsx(path)?, "xlsx".into(), None),
        "pptx" => {
            let (text, slides) = extract_pptx(path)?;
            (text, "pptx".into(), Some(slides))
        }
        "odt" | "odp" | "ods" => (extract_odt(path)?, ext.clone(), None),
        "pdf" => {
            let (text, pages) = extract_pdf_text(path)?;
            (text, "pdf".into(), Some(pages))
        }
        "rtf" => {
            let bytes = std::fs::read(path).map_err(|e| format!("read rtf failed: {e}"))?;
            (extract_rtf(&bytes), "rtf".into(), None)
        }
        "csv" | "tsv" => {
            let bytes = std::fs::read(path).map_err(|e| format!("read csv failed: {e}"))?;
            let decoded = decode_text_bytes(&bytes);
            let delimiter = if ext == "tsv" { '\t' } else { ',' };
            (extract_delimited_markdown(&decoded, delimiter), ext, None)
        }
        "html" | "htm" => {
            let bytes = std::fs::read(path).map_err(|e| format!("read html failed: {e}"))?;
            let raw = decode_text_bytes(&bytes);
            (html_to_markdown(&raw), "html".into(), None)
        }
        _ => {
            let bytes = std::fs::read(path).map_err(|e| format!("read file failed: {e}"))?;
            if let Some(decoded) = decode_utf16_bom_bytes(&bytes) {
                (decoded, "text".into(), None)
            } else if bytes.iter().take(4096).any(|&b| b == 0) {
                return Ok(ExtractedDocument {
                    text: String::new(),
                    mime_type: mime,
                    format: "binary".into(),
                    page_count: None,
                    truncated: false,
                });
            } else {
                (
                    String::from_utf8_lossy(&bytes).into_owned(),
                    "text".into(),
                    None,
                )
            }
        }
    };

    let (text, truncated) = truncate_chars(&raw_text, MAX_EXTRACTED_CHARS);
    Ok(ExtractedDocument {
        text,
        mime_type: mime,
        format,
        page_count,
        truncated,
    })
}

fn truncate_chars(s: &str, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    for (count, ch) in s.chars().enumerate() {
        if count >= max_chars {
            return (out, true);
        }
        out.push(ch);
    }
    (out, false)
}

/// Decodes UTF-16 LE/BE bytes when a UTF-16 BOM is present (excluding UTF-32 LE `FF FE 00 00`).
pub fn decode_utf16_bom_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0xFF, 0xFE]) && !(bytes.len() >= 4 && bytes[2] == 0 && bytes[3] == 0) {
        let (decoded, _) = encoding_rs::UTF_16LE.decode_without_bom_handling(&bytes[2..]);
        return Some(decoded.into_owned());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (decoded, _) = encoding_rs::UTF_16BE.decode_without_bom_handling(&bytes[2..]);
        return Some(decoded.into_owned());
    }
    None
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    decode_utf16_bom_bytes(bytes).unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

/// Normalizes cell line breaks and tabs (`\r\n`, `\n`, `\r`, `\t`) into a single space.
fn normalize_table_cell(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut chars = cell.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' | '\t' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// Escapes Markdown table cell pipes in a backslash-aware manner: every contiguous run of `k`
/// backslashes immediately before `|` becomes `2*k + 1` backslashes + `|`, leaving backslashes
/// not preceding `|` untouched.
pub fn escape_markdown_table_pipes(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut backslashes = 0usize;
    for ch in cell.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '|' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('|');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out
}

fn parse_delimited_rows(content: &str, delimiter: char) -> Vec<Vec<String>> {
    let text = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut blank = true;
    let mut quoted_cell = false;

    let end_cell =
        |row: &mut Vec<String>, cell: &mut String, blank: &mut bool, quoted_cell: &mut bool| {
            let value = normalize_table_cell(cell);
            row.push(if *quoted_cell {
                value
            } else {
                value.trim().to_string()
            });
            cell.clear();
            *blank = true;
            *quoted_cell = false;
        };

    let end_row = |rows: &mut Vec<Vec<String>>,
                   row: &mut Vec<String>,
                   cell: &mut String,
                   blank: &mut bool,
                   quoted_cell: &mut bool| {
        end_cell(row, cell, blank, quoted_cell);
        if row.iter().any(|v| !v.is_empty()) {
            rows.push(std::mem::take(row));
        } else {
            row.clear();
        }
    };

    let read_quoted_cell = |start: usize, delimiter: char| -> Option<(String, usize)> {
        let mut out = String::new();
        let mut idx = start;
        while idx < len {
            if chars[idx] == '"' {
                if idx + 1 < len && chars[idx + 1] == '"' {
                    out.push('"');
                    idx += 2;
                    continue;
                }
                let mut after = idx + 1;
                while after < len
                    && (chars[after] == ' ' || (chars[after] == '\t' && delimiter != '\t'))
                {
                    after += 1;
                }
                if after < len
                    && chars[after] != delimiter
                    && chars[after] != '\n'
                    && chars[after] != '\r'
                {
                    return None;
                }
                return Some((out, idx + 1));
            }
            out.push(chars[idx]);
            idx += 1;
        }
        None
    };

    let mut i = 0;
    let mut delimiter = delimiter;
    if delimiter == ',' {
        // Infer CSV only from the first nonempty record. Use the same quote rules as the parser.
        let (mut commas, mut semicolons) = (0, 0);
        let (mut has_text, mut field_start) = (false, true);
        let mut cursor = 0;
        while cursor < len.min(65_536) {
            let ch = chars[cursor];
            cursor += 1;
            match ch {
                '\n' | '\r' if has_text => break,
                '\n' | '\r' => {
                    i = cursor;
                    (commas, semicolons) = (0, 0);
                    field_start = true;
                }
                ',' | ';' => {
                    if ch == ',' {
                        commas += 1;
                    } else {
                        semicolons += 1;
                    }
                    field_start = true;
                }
                '"' if field_start => {
                    if let Some((value, end)) =
                        read_quoted_cell(cursor, ',').or_else(|| read_quoted_cell(cursor, ';'))
                    {
                        has_text |= !value.is_empty();
                        cursor = end;
                    } else {
                        has_text = true;
                    }
                    field_start = false;
                }
                c if c.is_whitespace() => {}
                _ => {
                    has_text = true;
                    field_start = false;
                }
            }
        }
        if semicolons > commas {
            delimiter = ';';
        }
    }
    while i < len {
        let ch = chars[i];
        if ch == delimiter {
            i += 1;
            end_cell(&mut row, &mut cell, &mut blank, &mut quoted_cell);
        } else if ch == '\n' || ch == '\r' {
            i += 1;
            if ch == '\r' && i < len && chars[i] == '\n' {
                i += 1;
            }
            end_row(&mut rows, &mut row, &mut cell, &mut blank, &mut quoted_cell);
        } else if ch == '"' {
            if !blank {
                if !quoted_cell {
                    cell.push(ch);
                }
                i += 1;
            } else if let Some((val, next)) = read_quoted_cell(i + 1, delimiter) {
                cell = val;
                quoted_cell = true;
                blank = false;
                i = next;
            } else {
                cell.push(ch);
                blank = false;
                i += 1;
            }
        } else {
            if !quoted_cell {
                cell.push(ch);
            }
            if blank && !ch.is_whitespace() {
                blank = false;
            }
            i += 1;
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        end_row(&mut rows, &mut row, &mut cell, &mut blank, &mut quoted_cell);
    }
    rows
}

/// Formats delimited text (CSV / TSV) into a Markdown table with backslash-aware pipe escaping.
pub fn extract_delimited_markdown(content: &str, delimiter: char) -> String {
    let rows = parse_delimited_rows(content, delimiter);
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (r_idx, row) in rows.iter().enumerate() {
        let escaped: Vec<String> = row.iter().map(|c| escape_markdown_table_pipes(c)).collect();
        out.push_str("| ");
        out.push_str(&escaped.join(" | "));
        out.push_str(" |\n");
        if r_idx == 0 {
            let sep: Vec<&str> = row.iter().map(|_| "---").collect();
            out.push_str("| ");
            out.push_str(&sep.join(" | "));
            out.push_str(" |\n");
        }
    }
    out.trim().to_string()
}

fn rtf_font_charset_code_page(charset: i32) -> Option<u32> {
    match charset {
        0 | 2 => Some(1252),
        77 => Some(10000),
        128 => Some(932),
        129 => Some(949),
        134 => Some(936),
        136 => Some(950),
        161 => Some(1253),
        162 => Some(1254),
        163 => Some(1258),
        177 => Some(1255),
        178 => Some(1256),
        186 => Some(1257),
        204 => Some(1251),
        222 => Some(874),
        238 => Some(1250),
        _ => None,
    }
}

fn rtf_code_page_encoding(code_page: u32) -> &'static encoding_rs::Encoding {
    match code_page {
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => encoding_rs::WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        10000 => encoding_rs::MACINTOSH,
        65001 => encoding_rs::UTF_8,
        _ => encoding_rs::WINDOWS_1252,
    }
}

fn parse_rtf_control_word(bytes: &[u8], start: usize) -> Option<(&str, Option<i32>, usize)> {
    // bytes[start] == b'\\' and bytes[start + 1] is ASCII alphabetic
    let mut i = start + 1;
    let name_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let name = std::str::from_utf8(&bytes[name_start..i]).ok()?;
    let param_start = i;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let param = if i > digits_start {
        std::str::from_utf8(&bytes[param_start..i])
            .ok()
            .and_then(|s| s.parse::<i32>().ok())
    } else {
        i = param_start;
        None
    };
    if i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    Some((name, param, i))
}

fn parse_rtf_hex_byte(bytes: &[u8], start: usize) -> Option<u8> {
    if start + 1 >= bytes.len() {
        return None;
    }
    let hi = hex_nibble(bytes[start])?;
    let lo = hex_nibble(bytes[start + 1])?;
    Some((hi << 4) | lo)
}

/// Extracts plain text from RTF bytes with full document/font code-page decoding
/// (`\ansicpgN`, `\deffN`, `\fonttbl` + `\fcharsetM`, group-scoped `{ uc, font }`,
/// special control words, escaped symbols, and streaming MBCS `\'hh` decoding).
pub fn extract_rtf(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    // Trim paragraphs independently of table delimiters. The leading tab of
    // a row is significant when its first cell is empty.
    let mut text = String::new();
    let mut cells = Vec::new();
    let end_paragraphs = |out: &mut String, text: &mut String| {
        for (i, line) in out.split('\n').enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(line.trim_matches([' ', '\t']));
        }
        out.clear();
    };
    let end_cell = |out: &mut String, cells: &mut Vec<String>| {
        let mut cell = String::new();
        let mut separator = false;
        for ch in out.trim().chars() {
            if matches!(ch, '\n' | '\r' | '\t') {
                separator = true;
            } else if !separator || ch != ' ' {
                if separator && !cell.ends_with(' ') {
                    cell.push(' ');
                }
                separator = false;
                cell.push(ch);
            }
        }
        cells.push(cell);
        out.clear();
    };
    let end_row = |out: &mut String, cells: &mut Vec<String>, text: &mut String| {
        end_cell(out, cells);
        while cells.last().is_some_and(String::is_empty) {
            cells.pop();
        }
        text.push_str(&cells.join("\t"));
        text.push('\n');
        cells.clear();
    };
    let mut out = String::new();
    let mut run: Vec<u8> = Vec::new();
    let mut current_encoding: &'static encoding_rs::Encoding = encoding_rs::WINDOWS_1252;
    let mut decoder = current_encoding.new_decoder();
    let mut half_character = false;
    let mut pending_high_surrogate: Option<u16> = None;

    let flush_surrogate = |out: &mut String, pending: &mut Option<u16>| {
        if pending.take().is_some() {
            out.push('\u{FFFD}');
        }
    };

    let flush = |out: &mut String,
                 run: &mut Vec<u8>,
                 decoder: &mut encoding_rs::Decoder,
                 current_encoding: &'static encoding_rs::Encoding,
                 half_character: &mut bool,
                 pending_high_surrogate: &mut Option<u16>| {
        flush_surrogate(out, pending_high_surrogate);
        if !run.is_empty() {
            out.push_str(&String::from_utf8_lossy(run));
            run.clear();
        }
        if *half_character {
            let mut tmp = String::with_capacity(8);
            let _ = decoder.decode_to_string(&[], &mut tmp, true);
            out.push_str(&tmp);
            *decoder = current_encoding.new_decoder();
            *half_character = false;
        }
    };

    let mut document_code_page: u32 = 1252;
    let mut default_font: i32 = 0;
    let mut font: Option<i32> = None;
    let mut font_pages: HashMap<i32, u32> = HashMap::new();
    let mut font_table_entry: Option<(i32, usize)> = None;
    let mut font_table_depth: usize = 0;

    let mut depth: usize = 0;
    let mut skip_depth: usize = 0;
    let mut uc: i32 = 1;
    let mut group_stack: Vec<(i32, Option<i32>)> = Vec::new();

    let change_font = |next: Option<i32>,
                       font: &mut Option<i32>,
                       default_font: i32,
                       out: &mut String,
                       decoder: &mut encoding_rs::Decoder,
                       half: &mut bool| {
        if *half && font.unwrap_or(default_font) != next.unwrap_or(default_font) {
            let mut tail = String::with_capacity(8);
            let _ = decoder.decode_to_string(&[], &mut tail, true);
            out.push_str(&tail);
            *decoder = decoder.encoding().new_decoder();
            *half = false;
        }
        *font = next;
    };

    let push_encoded_byte = |byte: u8,
                             out: &mut String,
                             run: &mut Vec<u8>,
                             decoder: &mut encoding_rs::Decoder,
                             current_encoding: &mut &'static encoding_rs::Encoding,
                             half_character: &mut bool,
                             pending_high_surrogate: &mut Option<u16>,
                             font_pages: &HashMap<i32, u32>,
                             font: Option<i32>,
                             default_font: i32,
                             document_code_page: u32| {
        if !*half_character {
            flush(
                out,
                run,
                decoder,
                current_encoding,
                half_character,
                pending_high_surrogate,
            );
            let active_font = font.unwrap_or(default_font);
            let code_page = font_pages
                .get(&active_font)
                .copied()
                .unwrap_or(document_code_page);
            let target_encoding = rtf_code_page_encoding(code_page);
            if *current_encoding != target_encoding {
                *current_encoding = target_encoding;
                *decoder = target_encoding.new_decoder();
            }
        }
        let mut tmp = String::with_capacity(8);
        let _ = decoder.decode_to_string(&[byte], &mut tmp, false);
        out.push_str(&tmp);
        *half_character = tmp.is_empty();
    };

    let mut i = 0usize;
    let len = bytes.len();
    while i < len {
        let ch = bytes[i];
        if ch == b'{' {
            depth += 1;
            group_stack.push((uc, font));
            if skip_depth == 0 && i + 1 < len && bytes[i + 1] == b'\\' {
                if i + 2 < len && bytes[i + 2] == b'*' {
                    skip_depth = depth;
                } else if i + 2 < len && bytes[i + 2].is_ascii_alphabetic() {
                    let mut end = i + 2;
                    while end < len && end < i + 24 && bytes[end].is_ascii_alphabetic() {
                        end += 1;
                    }
                    if let Ok(dest) = std::str::from_utf8(&bytes[i + 2..end]) {
                        if matches!(
                            dest,
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict"
                        ) {
                            skip_depth = depth;
                        }
                        if dest == "fonttbl" {
                            font_table_depth = depth;
                        }
                    }
                }
            }
            i += 1;
        } else if ch == b'}' {
            let (outer_uc, outer_font) = group_stack.pop().unwrap_or((1, None));
            uc = outer_uc;
            change_font(
                outer_font,
                &mut font,
                default_font,
                &mut out,
                &mut decoder,
                &mut half_character,
            );
            if font_table_depth == depth {
                font_table_depth = 0;
            }
            if skip_depth == depth {
                skip_depth = 0;
            }
            depth = depth.saturating_sub(1);
            i += 1;
        } else if ch == b'\\' {
            if i + 1 >= len {
                break;
            }
            let next = bytes[i + 1];
            if next.is_ascii_alphabetic() {
                let Some((word, parameter, next_i)) = parse_rtf_control_word(bytes, i) else {
                    i += 1;
                    continue;
                };
                i = next_i;
                if word == "uc"
                    && let Some(p) = parameter
                {
                    uc = p;
                }
                if word == "bin"
                    && let Some(p) = parameter
                    && p > 0
                {
                    i = i.saturating_add(p as usize).min(len);
                }
                if font_table_depth != 0
                    && let Some(p) = parameter
                {
                    if word == "f" {
                        font_table_entry = Some((p, depth));
                    } else if let Some((entry, level)) = font_table_entry
                        && level == depth
                    {
                        // A nested \cpg describes the embedded file name, not the font.
                        if word == "fcharset"
                            && let Some(page) = rtf_font_charset_code_page(p)
                        {
                            font_pages.insert(entry, page);
                        } else if word == "cpg" && p > 0 {
                            font_pages.entry(entry).or_insert(p as u32);
                        }
                    }
                }
                if skip_depth != 0 {
                    continue;
                }
                match word {
                    "ansicpg" => {
                        if let Some(p) = parameter
                            && p >= 0
                        {
                            document_code_page = p as u32;
                        }
                    }
                    "deff" => {
                        if let Some(p) = parameter {
                            default_font = p;
                        }
                    }
                    "f" => {
                        if let Some(p) = parameter {
                            change_font(
                                Some(p),
                                &mut font,
                                default_font,
                                &mut out,
                                &mut decoder,
                                &mut half_character,
                            );
                        }
                    }
                    "plain" => {
                        change_font(
                            None,
                            &mut font,
                            default_font,
                            &mut out,
                            &mut decoder,
                            &mut half_character,
                        );
                    }
                    "lquote" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{2018}');
                    }
                    "rquote" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{2019}');
                    }
                    "ldblquote" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{201c}');
                    }
                    "rdblquote" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{201d}');
                    }
                    "bullet" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{2022}');
                    }
                    "endash" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{2013}');
                    }
                    "emdash" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\u{2014}');
                    }
                    "trowd" | "cell" | "row" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        match word {
                            // Word may repeat the row definition after writing its cells.
                            "trowd" if cells.is_empty() => end_paragraphs(&mut out, &mut text),
                            "cell" => end_cell(&mut out, &mut cells),
                            "row" => end_row(&mut out, &mut cells, &mut text),
                            _ => {}
                        }
                    }
                    "par" | "line" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\n');
                    }
                    "tab" => {
                        flush(
                            &mut out,
                            &mut run,
                            &mut decoder,
                            current_encoding,
                            &mut half_character,
                            &mut pending_high_surrogate,
                        );
                        out.push('\t');
                    }
                    "u" => {
                        if let Some(value) = parameter {
                            if !run.is_empty() {
                                out.push_str(&String::from_utf8_lossy(&run));
                                run.clear();
                            }
                            if half_character {
                                let mut tmp = String::with_capacity(8);
                                let _ = decoder.decode_to_string(&[], &mut tmp, true);
                                out.push_str(&tmp);
                                decoder = current_encoding.new_decoder();
                                half_character = false;
                            }
                            let code_unit = if value < 0 {
                                (value + 65536) as u16
                            } else {
                                value as u16
                            };
                            if (0xD800..=0xDBFF).contains(&code_unit) {
                                flush_surrogate(&mut out, &mut pending_high_surrogate);
                                pending_high_surrogate = Some(code_unit);
                            } else if (0xDC00..=0xDFFF).contains(&code_unit) {
                                if let Some(hi) = pending_high_surrogate.take() {
                                    let cp = 0x10000
                                        + (((hi as u32 - 0xD800) << 10)
                                            | (code_unit as u32 - 0xDC00));
                                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else {
                                flush_surrogate(&mut out, &mut pending_high_surrogate);
                                out.push(char::from_u32(code_unit as u32).unwrap_or('\u{FFFD}'));
                            }

                            let skip_units = uc.max(0);
                            let mut skipped = 0;
                            while skipped < skip_units && i < len {
                                let c = bytes[i];
                                if c == b'\r' || c == b'\n' {
                                    i += 1;
                                } else if c == b'\\' && i + 1 < len && bytes[i + 1] == b'\'' {
                                    i += if parse_rtf_hex_byte(bytes, i + 2).is_some() {
                                        4
                                    } else {
                                        2
                                    };
                                    skipped += 1;
                                } else if c == b'\\'
                                    && i + 1 < len
                                    && bytes[i + 1].is_ascii_alphabetic()
                                {
                                    if let Some((fb_word, fb_param, fb_next)) =
                                        parse_rtf_control_word(bytes, i)
                                    {
                                        i = fb_next;
                                        if fb_word == "bin"
                                            && let Some(p) = fb_param
                                            && p > 0
                                        {
                                            i = i.saturating_add(p as usize).min(len);
                                        }
                                    } else {
                                        i += 1;
                                    }
                                    skipped += 1;
                                } else if c == b'\\' && i + 1 < len {
                                    i += 2;
                                    skipped += 1;
                                } else if matches!(c, b'\\' | b'{' | b'}') {
                                    break;
                                } else {
                                    i += 1;
                                    skipped += 1;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else if next == b'\'' {
                let hex_val = parse_rtf_hex_byte(bytes, i + 2);
                if skip_depth == 0
                    && let Some(b) = hex_val
                {
                    push_encoded_byte(
                        b,
                        &mut out,
                        &mut run,
                        &mut decoder,
                        &mut current_encoding,
                        &mut half_character,
                        &mut pending_high_surrogate,
                        &font_pages,
                        font,
                        default_font,
                        document_code_page,
                    );
                }
                i += if hex_val.is_some() { 4 } else { 2 };
            } else if next == b'\r' || next == b'\n' {
                if skip_depth == 0 {
                    flush(
                        &mut out,
                        &mut run,
                        &mut decoder,
                        current_encoding,
                        &mut half_character,
                        &mut pending_high_surrogate,
                    );
                    out.push('\n');
                }
                i += if next == b'\r' && i + 2 < len && bytes[i + 2] == b'\n' {
                    3
                } else {
                    2
                };
            } else {
                if skip_depth == 0 {
                    match next {
                        b'\\' | b'{' | b'}' => {
                            push_encoded_byte(
                                next,
                                &mut out,
                                &mut run,
                                &mut decoder,
                                &mut current_encoding,
                                &mut half_character,
                                &mut pending_high_surrogate,
                                &font_pages,
                                font,
                                default_font,
                                document_code_page,
                            );
                        }
                        b'~' => {
                            flush(
                                &mut out,
                                &mut run,
                                &mut decoder,
                                current_encoding,
                                &mut half_character,
                                &mut pending_high_surrogate,
                            );
                            out.push('\u{00a0}');
                        }
                        b'_' => {
                            flush(
                                &mut out,
                                &mut run,
                                &mut decoder,
                                current_encoding,
                                &mut half_character,
                                &mut pending_high_surrogate,
                            );
                            out.push('\u{2011}');
                        }
                        _ => {}
                    }
                }
                i += 2;
            }
        } else {
            if skip_depth == 0 && ch != b'\r' && ch != b'\n' {
                if half_character {
                    push_encoded_byte(
                        ch,
                        &mut out,
                        &mut run,
                        &mut decoder,
                        &mut current_encoding,
                        &mut half_character,
                        &mut pending_high_surrogate,
                        &font_pages,
                        font,
                        default_font,
                        document_code_page,
                    );
                } else {
                    flush_surrogate(&mut out, &mut pending_high_surrogate);
                    run.push(ch);
                }
            }
            i += 1;
        }
    }

    flush(
        &mut out,
        &mut run,
        &mut decoder,
        current_encoding,
        &mut half_character,
        &mut pending_high_surrogate,
    );

    if cells.is_empty() {
        end_paragraphs(&mut out, &mut text);
    } else {
        end_row(&mut out, &mut cells, &mut text);
    }
    let text = text.trim_start_matches('\n').trim_end();
    Regex::new(r"\n{3,}")
        .unwrap()
        .replace_all(text, "\n\n")
        .into_owned()
}

fn parse_word_heading_level(raw: &str) -> Option<usize> {
    let norm: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let rest = norm.strip_prefix("heading")?;
    let level = rest.parse::<usize>().ok()?;
    if (1..=6).contains(&level) {
        Some(level)
    } else {
        None
    }
}

fn parse_docx_style_headings(xml: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut cur_style_id: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "style" {
                    cur_style_id = None;
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "styleId" {
                            cur_style_id = Some(attr.value.to_string());
                        }
                    }
                    if let Some(ref sid) = cur_style_id
                        && let Some(lvl) = parse_word_heading_level(sid)
                    {
                        map.insert(sid.clone(), lvl);
                    }
                } else if local == "name"
                    && let Some(ref sid) = cur_style_id
                {
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "val"
                            && let Some(lvl) = parse_word_heading_level(&attr.value)
                        {
                            map.insert(sid.clone(), lvl);
                        }
                    }
                }
            }
            Ok(XmlEvent::Empty(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "name"
                    && let Some(ref sid) = cur_style_id
                {
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "val"
                            && let Some(lvl) = parse_word_heading_level(&attr.value)
                        {
                            map.insert(sid.clone(), lvl);
                        }
                    }
                }
            }
            Ok(XmlEvent::End(e)) => {
                if local_name(e.name().as_ref()) == "style" {
                    cur_style_id = None;
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    map
}

/// Extracts DOCX paragraphs & table cells in exact XML document order, preserving
/// Word Heading1 / Heading2 style markers (`# ` / `## `) attached to their paragraphs.
pub fn extract_docx(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open docx failed: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("invalid docx zip: {e}"))?;

    let mut style_headings = HashMap::new();
    if let Ok(mut styles_entry) = zip.by_name("word/styles.xml") {
        let mut styles_xml = String::new();
        let _ = styles_entry.read_to_string(&mut styles_xml);
        style_headings = parse_docx_style_headings(&styles_xml);
    }

    let mut xml = String::new();
    zip.by_name("word/document.xml")
        .map_err(|e| format!("missing word/document.xml: {e}"))?
        .read_to_string(&mut xml)
        .map_err(|e| format!("read document.xml failed: {e}"))?;

    docx_text(&xml, &style_headings)
}

/// An `mc:AlternateContent` block of a Word file.
#[derive(Default)]
struct Alternate {
    /// The preferred content had text.
    has_text: bool,
    in_fallback: bool,
}

/// Notes `text` in the preferred content of the blocks it is in. Spaces alone are no text: a paragraph
/// of them is left out.
fn mark_text(alternates: &mut [Alternate], text: &str) {
    if !text.trim().is_empty() {
        for alternate in alternates.iter_mut().filter(|a| !a.in_fallback) {
            alternate.has_text = true;
        }
    }
}

fn docx_text(xml: &str, style_headings: &HashMap<String, usize>) -> Result<String, String> {
    let mut tables = tables::Tables::default();
    let mut lines = Vec::new();
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    let mut in_ppr = false;
    let mut alternates: Vec<Alternate> = Vec::new();
    let mut copied_boxes = 0usize;
    let mut para_stack: Vec<(Option<usize>, String)> = Vec::new();

    let extract_pstyle_level = |e: &quick_xml::events::BytesStart<'_>| -> Option<usize> {
        for attr in e.attributes().flatten() {
            if local_name(attr.key.as_ref()) == "val" {
                let val = attr.value.as_ref();
                if let Some(&lvl) = style_headings.get(val) {
                    return Some(lvl);
                }
                if let Some(lvl) = parse_word_heading_level(val) {
                    return Some(lvl);
                }
            }
        }
        None
    };

    loop {
        buf.clear();
        let event = reader.read_event_into(&mut buf);
        // A text box is stored twice, the second time in a fallback for older versions of Word.
        // The fallback can also hold the only readable text, as with emoji and diagrams.
        match &event {
            Ok(XmlEvent::Start(e)) => match local_name(e.name().as_ref()).as_str() {
                "AlternateContent" => alternates.push(Alternate::default()),
                "Fallback" => {
                    if let Some(alternate) = alternates.last_mut() {
                        alternate.in_fallback = true;
                    }
                }
                "txbxContent" if alternates.iter().any(|a| a.in_fallback && a.has_text) => {
                    copied_boxes += 1;
                }
                _ => {}
            },
            Ok(XmlEvent::End(e)) => match local_name(e.name().as_ref()).as_str() {
                "AlternateContent" => {
                    alternates.pop();
                }
                "txbxContent" if copied_boxes > 0 => copied_boxes -= 1,
                _ => {}
            },
            Ok(XmlEvent::Text(e)) if in_text => mark_text(&mut alternates, e.as_ref()),
            Ok(XmlEvent::GeneralRef(e)) if in_text => {
                mark_text(&mut alternates, &decode_xml_ref(e.as_ref()));
            }
            _ => {}
        }
        if copied_boxes > 0 && !matches!(event, Ok(XmlEvent::Eof) | Err(_)) {
            continue;
        }
        if let Ok(e) = &event {
            tables.observe(e, &mut lines, true);
        }
        match event {
            Ok(XmlEvent::Start(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "p" {
                    para_stack.push((None, String::new()));
                } else if local == "pPr" {
                    in_ppr = true;
                } else if local == "pStyle" && in_ppr {
                    if let Some(lvl) = extract_pstyle_level(&e)
                        && let Some(top) = para_stack.last_mut()
                    {
                        top.0 = Some(lvl);
                    }
                } else if local == "t" {
                    in_text = true;
                } else if local == "tab" && !in_ppr {
                    if let Some(top) = para_stack.last_mut() {
                        top.1.push('\t');
                    } else {
                        out.push('\t');
                    }
                } else if local == "br" {
                    if let Some(top) = para_stack.last_mut() {
                        top.1.push('\n');
                    } else {
                        out.push('\n');
                    }
                }
            }
            Ok(XmlEvent::Empty(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "pStyle" && in_ppr {
                    if let Some(lvl) = extract_pstyle_level(&e)
                        && let Some(top) = para_stack.last_mut()
                    {
                        top.0 = Some(lvl);
                    }
                } else if local == "tab" && !in_ppr {
                    if let Some(top) = para_stack.last_mut() {
                        top.1.push('\t');
                    } else {
                        out.push('\t');
                    }
                } else if local == "br" || local == "cr" {
                    if let Some(top) = para_stack.last_mut() {
                        top.1.push('\n');
                    } else {
                        out.push('\n');
                    }
                }
            }
            Ok(XmlEvent::Text(e)) if in_text => {
                if let Some(top) = para_stack.last_mut() {
                    top.1.push_str(e.as_ref());
                } else {
                    out.push_str(e.as_ref());
                }
            }
            Ok(XmlEvent::GeneralRef(e)) if in_text => {
                let decoded = decode_xml_ref(e.as_ref());
                if let Some(top) = para_stack.last_mut() {
                    top.1.push_str(&decoded);
                } else {
                    out.push_str(&decoded);
                }
            }
            Ok(XmlEvent::End(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "t" {
                    in_text = false;
                } else if local == "pPr" {
                    in_ppr = false;
                } else if local == "p" {
                    if let Some((heading_level, text)) = para_stack.pop() {
                        if let Some(lvl) = heading_level {
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                for _ in 0..lvl {
                                    out.push('#');
                                }
                                out.push(' ');
                                out.push_str(trimmed);
                            }
                        } else {
                            out.push_str(&text);
                        }
                    }
                    if !out.trim().is_empty() {
                        lines.push(std::mem::take(&mut out));
                    } else {
                        out.clear();
                    }
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(e) => return Err(format!("docx xml parse error: {e}")),
            _ => {}
        }
    }
    if !out.is_empty() {
        lines.push(out);
    }
    Ok(lines.join("\n").trim().to_string())
}

/// Extracts XLSX sheets into ordered Markdown tables using `xl/sharedStrings.xml` and `xl/worksheets/sheet*.xml`.
pub fn extract_xlsx(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open xlsx failed: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("invalid xlsx zip: {e}"))?;

    let mut shared_strings = Vec::new();
    if let Ok(mut ss_entry) = zip.by_name("xl/sharedStrings.xml") {
        let mut ss_xml = String::new();
        let _ = ss_entry.read_to_string(&mut ss_xml);
        shared_strings = parse_xlsx_shared_strings(&ss_xml);
    }

    let mut read_part = |name: &str| {
        let mut xml = String::new();
        if let Ok(mut entry) = zip.by_name(name) {
            let _ = entry.read_to_string(&mut xml);
        }
        xml
    };
    let mut sheets = parse_xlsx_sheet_list(
        &read_part("xl/workbook.xml"),
        &read_part("xl/_rels/workbook.xml.rels"),
    );
    if sheets.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        for i in 0..zip.len() {
            if let Ok(entry) = zip.by_index(i) {
                let Ok(name_cow) = entry.name() else { continue };
                let name = name_cow.into_owned();
                if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
                    parts.push(name);
                }
            }
        }
        parts.sort_by_key(|s| extract_trailing_number(s));
        sheets = (1..)
            .map(|number| format!("Sheet {number}"))
            .zip(parts)
            .collect();
    }

    // Bounds the empty cells an untrusted workbook can ask for. Text this long is cut off anyway.
    let mut padding_left = 1_000_000usize;
    let mut sections = Vec::new();
    for (title, part) in &sheets {
        let mut xml = String::new();
        if let Ok(mut entry) = zip.by_name(part) {
            let _ = entry.read_to_string(&mut xml);
        }
        let rows = parse_xlsx_sheet(&xml, &shared_strings, &mut padding_left);
        if rows.is_empty() {
            continue;
        }
        let mut section = format!("## {title}\n");
        let width = rows.iter().map(Vec::len).max().unwrap_or_default();
        for (r_idx, row) in rows.iter().enumerate() {
            let mut escaped: Vec<String> = row
                .iter()
                .map(|c| escape_markdown_table_pipes(&normalize_table_cell(c)))
                .collect();
            // Markdown drops cells beyond the header width.
            if r_idx == 0 {
                escaped.resize(width, String::new());
            }
            section.push_str("| ");
            section.push_str(&escaped.join(" | "));
            section.push_str(" |\n");
            if r_idx == 0 {
                let sep = vec!["---"; width];
                section.push_str("| ");
                section.push_str(&sep.join(" | "));
                section.push_str(" |\n");
            }
        }
        sections.push(section);
        if padding_left == 0 {
            break;
        }
    }
    Ok(sections.join("\n").trim().to_string())
}

/// Names and parts of the worksheets, in the order of the tabs.
fn parse_xlsx_sheet_list(workbook_xml: &str, rels_xml: &str) -> Vec<(String, String)> {
    let elements = |xml: &str, element: &str, keys: [&str; 2]| {
        let mut reader = XmlReader::from_str(xml);
        let mut found = Vec::new();
        while let Ok(event) = reader.read_event() {
            match event {
                XmlEvent::Start(e) | XmlEvent::Empty(e)
                    if local_name(e.name().as_ref()) == element =>
                {
                    let [first, second] = keys.map(|key| {
                        e.attributes()
                            .flatten()
                            .find(|attr| local_name(attr.key.as_ref()) == key)
                            .map(|attr| {
                                html_escape::decode_html_entities(attr.value.as_ref()).into_owned()
                            })
                    });
                    found.extend(first.zip(second));
                }
                XmlEvent::Eof => break,
                _ => {}
            }
        }
        found
    };
    let targets: HashMap<String, String> = elements(rels_xml, "Relationship", ["Id", "Target"])
        .into_iter()
        .collect();
    elements(workbook_xml, "sheet", ["name", "id"])
        .into_iter()
        .filter_map(|(name, id)| {
            let target = targets.get(&id)?;
            let part = match target.strip_prefix('/') {
                Some(absolute) => absolute.to_string(),
                None => format!("xl/{target}"),
            };
            // Chart sheets have no cells.
            part.contains("worksheets/").then_some((name, part))
        })
        .collect()
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_si = false;
    let mut in_t = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "si" {
                    in_si = true;
                    current.clear();
                } else if in_si && local == "t" {
                    in_t = true;
                }
            }
            Ok(XmlEvent::Text(e)) if in_t => {
                current.push_str(e.as_ref());
            }
            Ok(XmlEvent::GeneralRef(e)) if in_t => {
                current.push_str(&decode_xml_ref(e.as_ref()));
            }
            Ok(XmlEvent::End(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "t" {
                    in_t = false;
                } else if local == "si" {
                    in_si = false;
                    out.push(current.clone());
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// Zero-based column of a cell reference such as `C12`.
fn xlsx_column(reference: &str) -> Option<usize> {
    const MAX_COLUMNS: usize = 16_384;
    let mut column = 0usize;
    for b in reference.bytes().take_while(u8::is_ascii_alphabetic) {
        column = column * 26 + usize::from(b.to_ascii_uppercase() - b'A') + 1;
        if column > MAX_COLUMNS {
            return None;
        }
    }
    column.checked_sub(1)
}

/// Column in the optional reference of a cell.
fn xlsx_cell_column(cell: &quick_xml::events::BytesStart<'_>) -> Option<usize> {
    cell.attributes()
        .flatten()
        .find(|attr| attr.key.as_ref() == "r")
        .and_then(|attr| xlsx_column(attr.value.as_ref()))
}

/// Reads the rows of a sheet. Stops when `padding_left` cannot keep a cell in its column.
fn parse_xlsx_sheet(
    xml: &str,
    shared_strings: &[String],
    padding_left: &mut usize,
) -> Vec<Vec<String>> {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    // Column after the last cell read, blank or not.
    let mut next_column = 0usize;
    let mut cell_type = String::new();
    let mut cell_val = String::new();
    let mut in_v = false;
    let mut in_t = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Empty(e)) if local_name(e.name().as_ref()) == "c" => {
                next_column = xlsx_cell_column(&e).unwrap_or(0).max(next_column) + 1;
            }
            Ok(XmlEvent::Start(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "row" {
                    cur_row.clear();
                    next_column = 0;
                } else if local == "c" {
                    cell_type.clear();
                    cell_val.clear();
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == "t" {
                            cell_type = attr.value.to_string();
                        }
                    }
                    next_column = xlsx_cell_column(&e).unwrap_or(0).max(next_column) + 1;
                } else if local == "v" {
                    in_v = true;
                } else if local == "t" {
                    in_t = true;
                }
            }
            Ok(XmlEvent::Text(e)) if in_v || in_t => {
                cell_val.push_str(e.as_ref());
            }
            Ok(XmlEvent::GeneralRef(e)) if in_v || in_t => {
                cell_val.push_str(&decode_xml_ref(e.as_ref()));
            }
            Ok(XmlEvent::End(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "v" {
                    in_v = false;
                } else if local == "t" {
                    in_t = false;
                } else if local == "c" {
                    let resolved = if cell_type == "s" {
                        cell_val
                            .trim()
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| shared_strings.get(i))
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        cell_val.clone()
                    };
                    // Blank cells are only added once a value follows them in the row.
                    if !resolved.is_empty() {
                        let missing = (next_column - 1).saturating_sub(cur_row.len());
                        if missing > *padding_left {
                            *padding_left = 0;
                            return rows;
                        }
                        *padding_left -= missing;
                        cur_row.resize(cur_row.len() + missing, String::new());
                        cur_row.push(resolved);
                    }
                } else if local == "row" && !cur_row.is_empty() {
                    rows.push(cur_row.clone());
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    rows
}

/// Extracts PPTX slides in numeric slide order (`ppt/slides/slide1.xml`, `slide2.xml`, ...).
pub fn extract_pptx(path: &Path) -> Result<(String, usize), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open pptx failed: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("invalid pptx zip: {e}"))?;
    let mut slides = Vec::new();
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            let Ok(name_cow) = entry.name() else { continue };
            let name = name_cow.into_owned();
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                slides.push(name);
            }
        }
    }
    slides.sort_by_key(|s| extract_trailing_number(s));
    let mut out = Vec::new();
    for (idx, slide_name) in slides.iter().enumerate() {
        let mut xml = String::new();
        if let Ok(mut entry) = zip.by_name(slide_name) {
            let _ = entry.read_to_string(&mut xml);
        }
        let text = slide_text(&xml);
        if !text.is_empty() {
            out.push(format!("## Slide {}\n{}", idx + 1, text));
        }
    }
    Ok((out.join("\n\n"), slides.len()))
}

/// Extracts ODT `content.xml` text in document order.
pub fn extract_odt(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open odt failed: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("invalid odt zip: {e}"))?;
    let mut xml = String::new();
    zip.by_name("content.xml")
        .map_err(|e| format!("missing content.xml: {e}"))?
        .read_to_string(&mut xml)
        .map_err(|e| format!("read content.xml failed: {e}"))?;
    let mut reader = XmlReader::from_str(&xml);
    let mut buf = Vec::new();
    let mut lines = Vec::<String>::new();
    let mut paragraphs = Vec::<usize>::new();
    let layout = Regex::new(r"\s+").unwrap();
    let is_block = |name: &str| {
        matches!(name.rsplit(':').next(), Some("p" | "h" | "annotation"))
            || matches!(
                name,
                "table:title"
                    | "table:desc"
                    | "svg:title"
                    | "svg:desc"
                    | "dc:creator"
                    | "dc:date"
                    | "meta:creator-initials"
            )
    };
    let mut in_body = true;
    let mut tables = tables::Tables::default();
    loop {
        let event = reader.read_event_into(&mut buf);
        if in_body && let Ok(e) = &event {
            tables.observe(e, &mut lines, false);
        }
        match event {
            Ok(XmlEvent::Start(e)) if e.name().as_ref() == "office:document-content" => {
                in_body = false
            }
            Ok(XmlEvent::Start(e)) if e.name().as_ref() == "office:body" => in_body = true,
            Ok(XmlEvent::End(e)) if e.name().as_ref() == "office:body" => break,
            Ok(XmlEvent::Eof) => break,
            Err(e) => return Err(format!("invalid ODT content: {e}")),
            _ if !in_body => {}
            Ok(XmlEvent::Start(e)) if is_block(e.name().as_ref()) => {
                // Reserve the surrounding sentence before any anchored text or annotation metadata.
                paragraphs.push(lines.len());
                lines.push(String::new());
            }
            Ok(XmlEvent::End(e)) if is_block(e.name().as_ref()) => {
                paragraphs.pop();
            }
            Ok(XmlEvent::Start(e) | XmlEvent::Empty(e)) => {
                if let Some(&index) = paragraphs.last() {
                    let text = &mut lines[index];
                    match local_name(e.name().as_ref()).as_str() {
                        "line-break" if text.trim().is_empty() => text.clear(),
                        "line-break" => text.push('\n'),
                        "tab" => text.push('\t'),
                        "s" => {
                            let count = e
                                .attributes()
                                .flatten()
                                .find(|a| local_name(a.key.as_ref()) == "c")
                                .map(|a| {
                                    let raw: &str = a.value.as_ref();
                                    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
                                        raw.parse::<usize>().unwrap_or(1000).min(1000)
                                    } else {
                                        1
                                    }
                                })
                                .unwrap_or(1);
                            text.extend(std::iter::repeat_n(' ', count));
                        }
                        _ => {}
                    }
                }
            }
            Ok(XmlEvent::Text(e)) => {
                if let Some(&index) = paragraphs.last() {
                    let text = &mut lines[index];
                    let value = layout.replace_all(e.as_ref(), " ");
                    text.push_str(if text.is_empty() {
                        value.trim_start()
                    } else {
                        &value
                    });
                }
            }
            Ok(XmlEvent::GeneralRef(e)) => {
                if let Some(&index) = paragraphs.last() {
                    lines[index].push_str(&decode_xml_ref(e.as_ref()));
                }
            }
            Ok(XmlEvent::CData(e)) => {
                if let Some(&index) = paragraphs.last() {
                    lines[index].push_str(e.as_ref());
                }
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(lines
        .iter()
        .map(|line| line.trim_end_matches([' ', '\r', '\n']))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

// ============================================================================
// Pure-Rust RFC 1950 (zlib) + RFC 1951 (DEFLATE) decompressor for PDF /FlateDecode
// ============================================================================

struct DeflateBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> DeflateBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn read_bits(&mut self, n: u8) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        while self.bit_count < n {
            if self.pos >= self.data.len() {
                return Err("unexpected EOF in deflate stream".into());
            }
            self.bit_buf |= (self.data[self.pos] as u32) << self.bit_count;
            self.pos += 1;
            self.bit_count += 8;
        }
        let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
        let val = self.bit_buf & mask;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let drop_bits = self.bit_count & 7;
        self.bit_buf >>= drop_bits;
        self.bit_count -= drop_bits;
        let whole_bytes = (self.bit_count / 8) as usize;
        self.pos = self.pos.saturating_sub(whole_bytes);
        self.bit_buf = 0;
        self.bit_count = 0;
    }

    fn read_u16_le_aligned(&mut self) -> Result<u16, String> {
        if self.pos + 2 > self.data.len() {
            return Err("unexpected EOF reading stored block header".into());
        }
        let val = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        Ok(val)
    }

    fn read_slice_aligned(&mut self, len: usize) -> Result<&'a [u8], String> {
        if self
            .pos
            .checked_add(len)
            .is_none_or(|end| end > self.data.len())
        {
            return Err("unexpected EOF reading stored block payload".into());
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }
}

struct HuffmanTable {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len > 15 {
                return Err("invalid Huffman code length > 15".into());
            }
            if len > 0 {
                counts[len as usize] += 1;
            }
        }
        let mut left = 1i32;
        for &c in &counts[1..=15] {
            left <<= 1;
            left -= c as i32;
            if left < 0 {
                return Err("oversubscribed Huffman tree".into());
            }
        }
        let mut offsets = [0usize; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len] as usize;
        }
        let total = offsets[15] + counts[15] as usize;
        let mut symbols = vec![0u16; total];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let l = len as usize;
                symbols[offsets[l]] = sym as u16;
                offsets[l] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut DeflateBitReader<'_>) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0usize;
        for len in 1..=15 {
            code |= reader.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                let pos = index + (code - first) as usize;
                return self
                    .symbols
                    .get(pos)
                    .copied()
                    .ok_or_else(|| "Huffman decode index out of range".into());
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code in deflate stream".into())
    }
}

fn fixed_huffman_tables() -> (HuffmanTable, HuffmanTable) {
    let mut lit_lengths = [0u8; 288];
    for item in &mut lit_lengths[0..=143] {
        *item = 8;
    }
    for item in &mut lit_lengths[144..=255] {
        *item = 9;
    }
    for item in &mut lit_lengths[256..=279] {
        *item = 7;
    }
    for item in &mut lit_lengths[280..=287] {
        *item = 8;
    }
    let dist_lengths = [5u8; 32];
    (
        HuffmanTable::from_lengths(&lit_lengths).expect("valid fixed literal table"),
        HuffmanTable::from_lengths(&dist_lengths).expect("valid fixed distance table"),
    )
}

fn decode_dynamic_tables(
    reader: &mut DeflateBitReader<'_>,
) -> Result<(HuffmanTable, HuffmanTable), String> {
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 32 {
        return Err("invalid dynamic Huffman header counts".into());
    }
    let mut cl_lengths = [0u8; 19];
    for &idx in CL_ORDER.iter().take(hclen) {
        cl_lengths[idx] = reader.read_bits(3)? as u8;
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lengths)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_table.decode(reader)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths
                    .last()
                    .ok_or_else(|| "invalid repeat code with no prior length".to_string())?;
                let repeat = reader.read_bits(2)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err("dynamic Huffman length table overflow".into());
                }
                for _ in 0..repeat {
                    lengths.push(prev);
                }
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err("dynamic Huffman zero-run overflow".into());
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                if lengths.len() + repeat > total {
                    return Err("dynamic Huffman long zero-run overflow".into());
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            _ => return Err("invalid code-length symbol".into()),
        }
    }
    if lengths.get(256).copied().unwrap_or(0) == 0 {
        return Err("missing end-of-block symbol in dynamic Huffman table".into());
    }
    let lit_table = HuffmanTable::from_lengths(&lengths[..hlit])?;
    let dist_table = HuffmanTable::from_lengths(&lengths[hlit..total])?;
    Ok((lit_table, dist_table))
}

fn decompress_deflate_raw(input: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    let mut reader = DeflateBitReader::new(input);
    let mut out = Vec::new();

    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_byte();
                let len = reader.read_u16_le_aligned()?;
                let nlen = reader.read_u16_le_aligned()?;
                if len != !nlen {
                    return Err("stored block length checksum mismatch".into());
                }
                let len_usize = len as usize;
                if out.len().saturating_add(len_usize) > max_output {
                    return Err("decompressed stream exceeds safety limit".into());
                }
                let slice = reader.read_slice_aligned(len_usize)?;
                out.extend_from_slice(slice);
            }
            1 | 2 => {
                let (lit_table, dist_table) = if btype == 1 {
                    fixed_huffman_tables()
                } else {
                    decode_dynamic_tables(&mut reader)?
                };
                loop {
                    let sym = lit_table.decode(&mut reader)?;
                    if sym < 256 {
                        if out.len() >= max_output {
                            return Err("decompressed stream exceeds safety limit".into());
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else if (257..=285).contains(&sym) {
                        let len_idx = (sym - 257) as usize;
                        let length = LEN_BASE[len_idx] as usize
                            + reader.read_bits(LEN_EXTRA[len_idx])? as usize;
                        let dist_sym = dist_table.decode(&mut reader)? as usize;
                        if dist_sym >= DIST_BASE.len() {
                            return Err("invalid LZ77 distance symbol".into());
                        }
                        let dist = DIST_BASE[dist_sym] as usize
                            + reader.read_bits(DIST_EXTRA[dist_sym])? as usize;
                        if dist == 0 || dist > out.len() {
                            return Err("invalid LZ77 back-reference distance".into());
                        }
                        if out.len().saturating_add(length) > max_output {
                            return Err("decompressed stream exceeds safety limit".into());
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    } else {
                        return Err(format!("invalid literal/length symbol {sym}"));
                    }
                }
            }
            _ => return Err("invalid deflate block type 3".into()),
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

fn has_valid_zlib_header(data: &[u8]) -> bool {
    if data.len() < 2 {
        return false;
    }
    let cmf = data[0];
    let flg = data[1];
    let cm = cmf & 0x0f;
    let cinfo = cmf >> 4;
    cm == 8 && cinfo <= 7 && (((cmf as u16) << 8) | (flg as u16)).is_multiple_of(31)
}

fn decompress_zlib(data: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    if has_valid_zlib_header(data) {
        let fdict = (data[1] & 0x20) != 0;
        let offset = if fdict { 6 } else { 2 };
        if data.len() < offset {
            return Err("truncated zlib header".into());
        }
        if let Ok(decoded) = decompress_deflate_raw(&data[offset..], max_output) {
            return Ok(decoded);
        }
    }
    decompress_deflate_raw(data, max_output)
}

// ============================================================================
// Pure-Rust PDF embedded text extractor (FlateDecode + uncompressed + ToUnicode CMap)
// ============================================================================

#[derive(Debug, Clone)]
enum PdfToken {
    LiteralString(Vec<u8>),
    HexString(Vec<u8>),
    Number(f64),
    Array(Vec<PdfToken>),
    Operator(String),
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() || needle.len() > haystack.len() - from {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| from + pos)
}

fn is_pdf_delim_or_ws(b: u8) -> bool {
    matches!(
        b,
        0x00 | b'\t'
            | b'\n'
            | 0x0c
            | b'\r'
            | b' '
            | b'('
            | b')'
            | b'<'
            | b'>'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'/'
            | b'%'
    )
}

fn parse_pdf_literal_string(data: &[u8], start: usize) -> (Vec<u8>, usize) {
    // data[start] == b'('
    let mut i = start + 1;
    let mut depth = 1usize;
    let mut out = Vec::new();
    while i < data.len() && depth > 0 {
        let b = data[i];
        match b {
            b'\\' => {
                i += 1;
                if i >= data.len() {
                    break;
                }
                match data[i] {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'(' => out.push(b'('),
                    b')' => out.push(b')'),
                    b'\\' => out.push(b'\\'),
                    b'\r' => {
                        if i + 1 < data.len() && data[i + 1] == b'\n' {
                            i += 1;
                        }
                    }
                    b'\n' => {}
                    c if (b'0'..=b'7').contains(&c) => {
                        let mut val = (c - b'0') as u16;
                        for _ in 0..2 {
                            if i + 1 < data.len() && (b'0'..=b'7').contains(&data[i + 1]) {
                                i += 1;
                                val = val * 8 + (data[i] - b'0') as u16;
                            } else {
                                break;
                            }
                        }
                        out.push((val & 0xff) as u8);
                    }
                    other => out.push(other),
                }
                i += 1;
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    out.push(b')');
                }
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    (out, i)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_pdf_hex_string(data: &[u8], start: usize) -> (Vec<u8>, usize) {
    // data[start] == b'<' (not '<<')
    let mut i = start + 1;
    let mut nibbles = Vec::new();
    while i < data.len() && data[i] != b'>' {
        if let Some(n) = hex_nibble(data[i]) {
            nibbles.push(n);
        }
        i += 1;
    }
    if i < data.len() && data[i] == b'>' {
        i += 1;
    }
    let mut bytes = Vec::with_capacity(nibbles.len().div_ceil(2));
    let mut idx = 0;
    while idx < nibbles.len() {
        let hi = nibbles[idx];
        let lo = nibbles.get(idx + 1).copied().unwrap_or(0);
        bytes.push((hi << 4) | lo);
        idx += 2;
    }
    (bytes, i)
}

fn tokenize_pdf_content(data: &[u8]) -> Vec<PdfToken> {
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let len = data.len();
    while i < len {
        let b = data[i];
        match b {
            0x00 | b'\t' | b'\n' | 0x0c | b'\r' | b' ' => {
                i += 1;
            }
            b'%' => {
                while i < len && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            b'(' => {
                let (bytes, next) = parse_pdf_literal_string(data, i);
                tokens.push(PdfToken::LiteralString(bytes));
                i = next;
            }
            b'<' => {
                if i + 1 < len && data[i + 1] == b'<' {
                    // Dictionary start; skip marker
                    i += 2;
                } else {
                    let (bytes, next) = parse_pdf_hex_string(data, i);
                    tokens.push(PdfToken::HexString(bytes));
                    i = next;
                }
            }
            b'>' => {
                if i + 1 < len && data[i + 1] == b'>' {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            b'[' => {
                i += 1;
                let mut items = Vec::new();
                while i < len {
                    while i < len && matches!(data[i], 0x00 | b'\t' | b'\n' | 0x0c | b'\r' | b' ') {
                        i += 1;
                    }
                    if i >= len || data[i] == b']' {
                        if i < len {
                            i += 1;
                        }
                        break;
                    }
                    match data[i] {
                        b'(' => {
                            let (bytes, next) = parse_pdf_literal_string(data, i);
                            items.push(PdfToken::LiteralString(bytes));
                            i = next;
                        }
                        b'<' if i + 1 < len && data[i + 1] != b'<' => {
                            let (bytes, next) = parse_pdf_hex_string(data, i);
                            items.push(PdfToken::HexString(bytes));
                            i = next;
                        }
                        _ => {
                            let start = i;
                            while i < len && !is_pdf_delim_or_ws(data[i]) {
                                i += 1;
                            }
                            if i == start {
                                i += 1;
                            } else if let Ok(s) = std::str::from_utf8(&data[start..i])
                                && let Ok(num) = s.parse::<f64>()
                            {
                                items.push(PdfToken::Number(num));
                            }
                        }
                    }
                }
                tokens.push(PdfToken::Array(items));
            }
            b'/' => {
                // PDF name object; skip name
                i += 1;
                while i < len && !is_pdf_delim_or_ws(data[i]) {
                    i += 1;
                }
            }
            b'\'' | b'"' => {
                tokens.push(PdfToken::Operator((b as char).to_string()));
                i += 1;
            }
            b']' | b')' | b'{' | b'}' => {
                i += 1;
            }
            _ => {
                let start = i;
                while i < len && !is_pdf_delim_or_ws(data[i]) {
                    i += 1;
                }
                if let Ok(word) = std::str::from_utf8(&data[start..i]) {
                    if let Ok(num) = word.parse::<f64>() {
                        tokens.push(PdfToken::Number(num));
                    } else {
                        tokens.push(PdfToken::Operator(word.to_string()));
                    }
                }
            }
        }
    }
    tokens
}

fn decode_utf16be(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn parse_tounicode_cmap(data: &[u8], cmap: &mut HashMap<Vec<u8>, String>) {
    let text = String::from_utf8_lossy(data);
    if !text.contains("beginbfchar") && !text.contains("beginbfrange") {
        return;
    }
    let hex_pair_re = Regex::new(r"<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>").unwrap();
    let hex_range_re =
        Regex::new(r"<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>").unwrap();

    for section in text.split("beginbfchar").skip(1) {
        let body = section.split("endbfchar").next().unwrap_or("");
        for cap in hex_pair_re.captures_iter(body) {
            if let (Some(src), Some(dst)) = (decode_hex_str(&cap[1]), decode_hex_str(&cap[2]))
                && let Some(decoded) = decode_utf16be(&dst)
            {
                cmap.insert(src, decoded);
            }
        }
    }
    for section in text.split("beginbfrange").skip(1) {
        let body = section.split("endbfrange").next().unwrap_or("");
        for cap in hex_range_re.captures_iter(body) {
            if let (Some(start_b), Some(end_b), Some(dst_b)) = (
                decode_hex_str(&cap[1]),
                decode_hex_str(&cap[2]),
                decode_hex_str(&cap[3]),
            ) && start_b.len() == end_b.len()
                && start_b.len() <= 2
                && dst_b.len() == 2
            {
                let s_val = bytes_to_u32_be(&start_b);
                let e_val = bytes_to_u32_be(&end_b);
                let base_cp = u16::from_be_bytes([dst_b[0], dst_b[1]]) as u32;
                let span = e_val.saturating_sub(s_val).min(512);
                for offset in 0..=span {
                    let code = s_val + offset;
                    let key = if start_b.len() == 1 {
                        vec![code as u8]
                    } else {
                        vec![(code >> 8) as u8, (code & 0xff) as u8]
                    };
                    if let Some(ch) = char::from_u32(base_cp + offset) {
                        cmap.insert(key, ch.to_string());
                    }
                }
            }
        }
    }
}

fn decode_hex_str(s: &str) -> Option<Vec<u8>> {
    let mut nibbles = Vec::with_capacity(s.len());
    for b in s.bytes() {
        nibbles.push(hex_nibble(b)?);
    }
    let mut out = Vec::with_capacity(nibbles.len().div_ceil(2));
    let mut i = 0;
    while i < nibbles.len() {
        let hi = nibbles[i];
        let lo = nibbles.get(i + 1).copied().unwrap_or(0);
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn bytes_to_u32_be(bytes: &[u8]) -> u32 {
    let mut v = 0u32;
    for &b in bytes {
        v = (v << 8) | (b as u32);
    }
    v
}

fn decode_pdf_string_bytes(bytes: &[u8], is_hex: bool, cmap: &HashMap<Vec<u8>, String>) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.starts_with(&[0xfe, 0xff])
        && let Some(s) = decode_utf16be(&bytes[2..])
    {
        return s;
    }
    if !cmap.is_empty() && (is_hex || bytes.len().is_multiple_of(2)) {
        let mut mapped = String::new();
        let mut hit_count = 0usize;
        let mut i = 0;
        while i < bytes.len() {
            if i + 2 <= bytes.len()
                && let Some(s) = cmap.get(&bytes[i..i + 2])
            {
                mapped.push_str(s);
                hit_count += 1;
                i += 2;
                continue;
            }
            if let Some(s) = cmap.get(&bytes[i..i + 1]) {
                mapped.push_str(s);
                hit_count += 1;
                i += 1;
                continue;
            }
            i += 1;
        }
        if hit_count > 0 {
            return mapped;
        }
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    // PDFDocEncoding / Latin-1 fallback for single-byte strings
    bytes.iter().map(|&b| b as char).collect()
}

fn extract_pdf_text_from_stream(
    data: &[u8],
    cmap: &HashMap<Vec<u8>, String>,
    require_bt_et: bool,
) -> String {
    let tokens = tokenize_pdf_content(data);
    let mut out = String::new();
    let mut operands: Vec<PdfToken> = Vec::new();
    let mut in_text = !require_bt_et;
    let mut last_tm_y: Option<f64> = None;

    for tok in tokens {
        match tok {
            PdfToken::Operator(op) => {
                match op.as_str() {
                    "BT" => {
                        in_text = true;
                        last_tm_y = None;
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    "ET" => {
                        if require_bt_et {
                            in_text = false;
                        }
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    "Tj" if in_text => {
                        if let Some(last) = operands.last() {
                            append_pdf_text_token(&mut out, last, cmap);
                        }
                    }
                    "TJ" if in_text => {
                        if let Some(PdfToken::Array(arr)) = operands.last() {
                            for item in arr {
                                match item {
                                    PdfToken::LiteralString(_) | PdfToken::HexString(_) => {
                                        append_pdf_text_token(&mut out, item, cmap);
                                    }
                                    PdfToken::Number(kern)
                                        if *kern <= -180.0
                                            && !out.ends_with(' ')
                                            && !out.ends_with('\n') =>
                                    {
                                        out.push(' ');
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    "'" if in_text => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        if let Some(last) = operands.last() {
                            append_pdf_text_token(&mut out, last, cmap);
                        }
                    }
                    "\"" if in_text => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        if let Some(last) = operands.last() {
                            append_pdf_text_token(&mut out, last, cmap);
                        }
                    }
                    "T*" if in_text => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    "Td" | "TD" if in_text => {
                        if operands.len() >= 2 {
                            let ty = match operands.last() {
                                Some(PdfToken::Number(y)) => *y,
                                _ => 0.0,
                            };
                            let tx = match operands.get(operands.len() - 2) {
                                Some(PdfToken::Number(x)) => *x,
                                _ => 0.0,
                            };
                            if ty.abs() > 0.5 {
                                if !out.is_empty() && !out.ends_with('\n') {
                                    out.push('\n');
                                }
                            } else if tx.abs() > 2.0
                                && !out.is_empty()
                                && !out.ends_with(' ')
                                && !out.ends_with('\n')
                            {
                                out.push(' ');
                            }
                        }
                    }
                    "Tm" if in_text => {
                        if let Some(PdfToken::Number(y)) = operands.last() {
                            if let Some(prev_y) = last_tm_y
                                && (*y - prev_y).abs() > 1.0
                                && !out.is_empty()
                                && !out.ends_with('\n')
                            {
                                out.push('\n');
                            }
                            last_tm_y = Some(*y);
                        }
                    }
                    _ => {}
                }
                operands.clear();
            }
            other => {
                if operands.len() < 16 {
                    operands.push(other);
                } else {
                    operands.remove(0);
                    operands.push(other);
                }
            }
        }
    }
    out
}

fn append_pdf_text_token(out: &mut String, tok: &PdfToken, cmap: &HashMap<Vec<u8>, String>) {
    match tok {
        PdfToken::LiteralString(b) => {
            out.push_str(&decode_pdf_string_bytes(b, false, cmap));
        }
        PdfToken::HexString(b) => {
            out.push_str(&decode_pdf_string_bytes(b, true, cmap));
        }
        _ => {}
    }
}

/// Pure-Rust PDF embedded text extractor supporting `/FlateDecode` compressed streams
/// (`BT ... ET` blocks with `Tj`, `TJ`, `'`, `"` operators and `ToUnicode` CMaps) plus
/// raw uncompressed stream fallback. Scanned/image PDFs return empty text cleanly for OCR.
pub fn extract_pdf_text(path: &Path) -> Result<(String, usize), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read pdf failed: {e}"))?;
    let raw = String::from_utf8_lossy(&bytes);

    let page_re = Regex::new(r"/Type\s*/Page\b").unwrap();
    let mut page_count = page_re.find_iter(&raw).count();
    if page_count == 0 {
        let pages_count_re = Regex::new(r"/Type\s*/Pages\b[^>]{0,400}/Count\s+(\d+)").unwrap();
        if let Some(cap) = pages_count_re.captures(&raw) {
            page_count = cap[1].parse::<usize>().unwrap_or(0);
        }
    }

    // Collect all streams (decompressing /FlateDecode streams in pure Rust).
    let mut decoded_streams: Vec<Vec<u8>> = Vec::new();
    let mut cmap: HashMap<Vec<u8>, String> = HashMap::new();
    let mut cursor = 0usize;

    while let Some(pos) = find_bytes(&bytes, b"stream", cursor) {
        cursor = pos + 6;
        // Skip "endstream" matches
        if pos >= 3 && &bytes[pos - 3..pos] == b"end" {
            continue;
        }
        // Check preceding byte boundary
        if pos > 0 && !is_pdf_delim_or_ws(bytes[pos - 1]) {
            continue;
        }
        // PDF spec §7.3.8.1: stream keyword is followed by CRLF or LF (tolerate optional spaces / CR)
        let mut data_start = pos + 6;
        while data_start < bytes.len() && bytes[data_start] == b' ' {
            data_start += 1;
        }
        if data_start + 1 < bytes.len()
            && bytes[data_start] == b'\r'
            && bytes[data_start + 1] == b'\n'
        {
            data_start += 2;
        } else if data_start < bytes.len()
            && (bytes[data_start] == b'\n' || bytes[data_start] == b'\r')
        {
            data_start += 1;
        } else {
            continue;
        }

        let Some(end_pos) = find_bytes(&bytes, b"endstream", data_start) else {
            break;
        };
        cursor = end_pos + 9;

        let mut data_end = end_pos;
        if data_end > data_start && bytes[data_end - 1] == b'\n' {
            data_end -= 1;
            if data_end > data_start && bytes[data_end - 1] == b'\r' {
                data_end -= 1;
            }
        } else if data_end > data_start && bytes[data_end - 1] == b'\r' {
            data_end -= 1;
        }
        if data_end <= data_start {
            continue;
        }

        let dict_start = pos.saturating_sub(2048);
        let dict_header = String::from_utf8_lossy(&bytes[dict_start..pos]);
        let is_flate = dict_header.contains("/FlateDecode") || dict_header.contains("/Fl");
        let is_image_or_other_filter = dict_header.contains("/Subtype /Image")
            || dict_header.contains("/Subtype/Image")
            || dict_header.contains("/DCTDecode")
            || dict_header.contains("/JPXDecode")
            || dict_header.contains("/CCITTFaxDecode")
            || dict_header.contains("/JBIG2Decode");

        if is_image_or_other_filter {
            continue;
        }

        let slice = &bytes[data_start..data_end];
        let payload = if is_flate || has_valid_zlib_header(slice) {
            match decompress_zlib(slice, MAX_PDF_STREAM_DECOMPRESSED_BYTES) {
                Ok(dec) => dec,
                Err(_) if !is_flate => slice.to_vec(),
                Err(_) => continue,
            }
        } else {
            slice.to_vec()
        };

        parse_tounicode_cmap(&payload, &mut cmap);
        if page_count == 0 {
            let s = String::from_utf8_lossy(&payload);
            page_count += page_re.find_iter(&s).count();
        }
        decoded_streams.push(payload);
    }

    let mut extracted_chunks = Vec::new();
    for stream_bytes in &decoded_streams {
        let text = extract_pdf_text_from_stream(stream_bytes, &cmap, true);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            extracted_chunks.push(trimmed.to_string());
        }
    }

    // Raw fallback for minimal uncompressed PDFs without stream wrappers or BT/ET delimiters.
    if extracted_chunks.is_empty() {
        let fallback = extract_pdf_text_from_stream(&bytes, &cmap, false);
        let trimmed = fallback.trim();
        if !trimmed.is_empty() {
            extracted_chunks.push(trimmed.to_string());
        }
    }

    let joined = extracted_chunks.join("\n");
    let multi_nl = Regex::new(r"\n{3,}").unwrap();
    let cleaned = multi_nl.replace_all(joined.trim(), "\n\n").into_owned();
    Ok((cleaned, page_count.max(1)))
}

/// Pure-Rust HTML-to-Markdown converter replacing `turndown`.
pub fn html_to_markdown(html: &str) -> String {
    let strip_script =
        Regex::new(r"(?is)<(script|style|noscript)(?:[\s/][^>]*)?>.*?</(script|style|noscript)>")
            .unwrap();
    let cleaned = strip_script.replace_all(html, "");
    let mut text = cleaned.into_owned();
    let replacements = [
        (r"(?is)<h1(?:[\s/][^>]*)?>(.*?)</h1>", "\n# $1\n"),
        (r"(?is)<h2(?:[\s/][^>]*)?>(.*?)</h2>", "\n## $1\n"),
        (r"(?is)<h3(?:[\s/][^>]*)?>(.*?)</h3>", "\n### $1\n"),
        (
            r"(?is)<(strong|b)(?:[\s/][^>]*)?>(.*?)</(strong|b)>",
            "**$2**",
        ),
        (r"(?is)<(em|i)(?:[\s/][^>]*)?>(.*?)</(em|i)>", "*$2*"),
        (r"(?is)<code(?:[\s/][^>]*)?>(.*?)</code>", "`$1`"),
        (r"(?is)<li(?:[\s/][^>]*)?>(.*?)</li>", "\n- $1"),
        (r"(?is)<br\s*/?>", "\n"),
        (r"(?is)</p>", "\n\n"),
        (r"(?is)<[^>]+>", ""),
    ];
    for (pat, rep) in replacements {
        let re = Regex::new(pat).unwrap();
        text = re.replace_all(&text, rep).into_owned();
    }
    let decoded = html_escape::decode_html_entities(&text).into_owned();
    let multi_nl = Regex::new(r"\n{3,}").unwrap();
    multi_nl.replace_all(decoded.trim(), "\n\n").into_owned()
}

// ============================================================================
// Security S05: Hardened SVG sanitizer
// ============================================================================

fn strip_svg_prolog(content: &str) -> &str {
    let bytes = content.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let rest = &content[idx..];
        if rest.starts_with("<?xml") {
            let Some(end) = rest.find("?>") else {
                break;
            };
            idx += end + 2;
        } else if let Some(after_comment) = rest.strip_prefix("<!--") {
            let Some(end) = after_comment.find("-->") else {
                break;
            };
            idx += 4 + end + 3;
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case("<!DOCTYPE") {
            let Some(end) = find_doctype_end(&rest[9..]) else {
                break;
            };
            idx += 9 + end;
        } else {
            break;
        }
    }
    let tail = content[idx..].trim_end();
    if tail.len() >= 4 && tail[..4].eq_ignore_ascii_case("<svg") {
        tail
    } else {
        content.trim()
    }
}

fn find_doctype_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                i += 1;
            }
            // Reject internal DTD entity declarations (XXE / billion-laughs)
            b'[' => return None,
            b'>' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn decode_html_entities_iter(value: &str) -> String {
    let entity_re = Regex::new(r"(?i)&(?:#(\d+)|#x([0-9a-f]+)|([a-z][a-z0-9]+));?").unwrap();
    let mut decoded = value.to_string();
    for _ in 0..5 {
        let next = entity_re
            .replace_all(&decoded, |caps: &regex::Captures<'_>| {
                if let Some(dec) = caps.get(1) {
                    if let Ok(cp) = dec.as_str().parse::<u32>()
                        && let Some(ch) = char::from_u32(cp)
                    {
                        return ch.to_string();
                    }
                    return caps[0].to_string();
                }
                if let Some(hex) = caps.get(2) {
                    if let Ok(cp) = u32::from_str_radix(hex.as_str(), 16)
                        && let Some(ch) = char::from_u32(cp)
                    {
                        return ch.to_string();
                    }
                    return caps[0].to_string();
                }
                if let Some(named) = caps.get(3) {
                    let mapped = match named.as_str().to_ascii_lowercase().as_str() {
                        "amp" => Some("&"),
                        "apos" => Some("'"),
                        "colon" => Some(":"),
                        "commat" => Some("@"),
                        "gt" => Some(">"),
                        "lt" => Some("<"),
                        "newline" => Some("\n"),
                        "quot" => Some("\""),
                        "tab" => Some("\t"),
                        "sol" => Some("/"),
                        "lpar" => Some("("),
                        "rpar" => Some(")"),
                        _ => None,
                    };
                    if let Some(m) = mapped {
                        return m.to_string();
                    }
                }
                caps[0].to_string()
            })
            .into_owned();
        if next == decoded {
            break;
        }
        decoded = next;
    }
    decoded
}

fn strip_control_chars_and_ws(value: &str) -> String {
    value
        .chars()
        .filter(|&ch| {
            let cp = ch as u32;
            cp > 0x20 && !(0x7f..=0x9f).contains(&cp)
        })
        .collect()
}

fn strip_ascii_controls_preserve_ws(value: &str) -> String {
    value
        .chars()
        .filter(|&ch| {
            let cp = ch as u32;
            matches!(ch, '\t' | '\n' | '\r') || (cp >= 0x20 && !(0x7f..=0x9f).contains(&cp))
        })
        .collect()
}

fn is_dangerous_svg_url(raw_value: &str) -> bool {
    let decoded = decode_html_entities_iter(raw_value);
    let normalized = strip_control_chars_and_ws(&decoded).to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if normalized.starts_with("javascript:")
        || normalized.starts_with("vbscript:")
        || normalized.starts_with("data:text/html")
        || normalized.starts_with("data:application/")
        || normalized.starts_with("data:image/svg")
        || normalized.starts_with("http://")
        || normalized.starts_with("https://")
        || normalized.starts_with("//")
        || normalized.starts_with("file:")
    {
        return true;
    }
    // Reject any other unknown non-fragment data: or scheme: except safe raster data:image/*
    if let Some(rest) = normalized.strip_prefix("data:") {
        let is_safe_raster = rest.starts_with("image/png;")
            || rest.starts_with("image/jpeg;")
            || rest.starts_with("image/jpg;")
            || rest.starts_with("image/gif;")
            || rest.starts_with("image/webp;");
        return !is_safe_raster;
    }
    false
}

fn decode_css_escapes(value: &str) -> String {
    let css_hex_re = Regex::new(r"\\([0-9a-fA-F]{1,6})\s?").unwrap();
    let unescaped = css_hex_re.replace_all(value, |caps: &regex::Captures<'_>| {
        u32::from_str_radix(&caps[1], 16)
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_default()
    });
    let comment_re = Regex::new(r"(?s)/\*.*?\*/").unwrap();
    comment_re.replace_all(&unescaped, "").into_owned()
}

fn sanitize_css_content(css: &str) -> String {
    let decoded = decode_css_escapes(&decode_html_entities_iter(css));
    let mut cleaned = decoded;
    let import_re = Regex::new(r"(?is)@import\b[^;]*(?:;|$)").unwrap();
    cleaned = import_re.replace_all(&cleaned, "").into_owned();

    let danger_prop_re = Regex::new(
        r"(?is)(?:expression\s*\([^)]*\)|-moz-binding\s*:[^;]*(?:;|$)|behavior\s*:[^;]*(?:;|$))",
    )
    .unwrap();
    cleaned = danger_prop_re.replace_all(&cleaned, "").into_owned();

    let url_re = Regex::new(r#"(?is)url\s*\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)"#).unwrap();
    cleaned = url_re
        .replace_all(&cleaned, |caps: &regex::Captures<'_>| {
            let target = caps
                .get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .map(|m| m.as_str())
                .unwrap_or("");
            if is_dangerous_svg_url(target) {
                "none".to_string()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();
    cleaned = cleaned.replace('<', "");
    cleaned
}

/// Hardened SVG sanitizer (Security S05):
/// - Enforces 1 MB max size and valid `<svg>...</svg>` root element.
/// - Strips dangerous tags (`<script>`, `<iframe>`, `<object>`, `<embed>`, `<foreignObject>`,
///   `<applet>`, `<meta>`, `<link>`, `<base>`, `<animate>`, `<set>`, `<handler>`).
/// - Strips ASCII control characters and all `on*` event handler attributes (quoted or unquoted).
/// - Decodes HTML entities before rejecting dangerous schemes (`javascript:`, `vbscript:`,
///   `data:text/html`, `data:application/`, external `http://`/`https://`/`//` URLs).
/// - Sanitizes CSS `@import`, `expression(...)`, `-moz-binding`, `behavior:`, and external `url(...)`.
pub fn sanitize_svg(svg: &str) -> Option<String> {
    if svg.is_empty() || svg.len() > MAX_SVG_BYTES {
        return None;
    }

    let stripped = strip_svg_prolog(svg);
    let lower_start = stripped.trim();
    if lower_start.len() < 11
        || !lower_start[..4].eq_ignore_ascii_case("<svg")
        || !lower_start
            .get(lower_start.len().saturating_sub(6)..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("</svg>"))
    {
        return None;
    }

    let mut s = strip_ascii_controls_preserve_ws(lower_start);

    // Strip dangerous comments & CDATA sections
    let comment_re = Regex::new(r"(?s)<!--.*?-->").unwrap();
    let comment_on_re = Regex::new(r"(?i)\bon[a-z]+\s*=").unwrap();
    s = comment_re
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let decoded = decode_html_entities_iter(&caps[0]).to_ascii_lowercase();
            if decoded.contains("<script")
                || decoded.contains("javascript:")
                || decoded.contains("vbscript:")
                || decoded.contains("data:text/html")
                || comment_on_re.is_match(&decoded)
            {
                String::new()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    let cdata_re = Regex::new(r"(?s)<!\[CDATA\[.*?\]\]>").unwrap();
    s = cdata_re
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let decoded = decode_html_entities_iter(&caps[0]).to_ascii_lowercase();
            if decoded.contains("<script")
                || decoded.contains("javascript:")
                || decoded.contains("vbscript:")
                || decoded.contains("@import")
                || decoded.contains("expression(")
                || decoded.contains("-moz-binding")
                || decoded.contains("behavior:")
            {
                String::new()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    // Strip ALL dangerous tags (self-closing, paired, or orphan, with optional namespace prefix)
    // in a fixed-point loop to block nested tag reconstruction attacks without eating sibling tags.
    const DANGEROUS_TAGS: &[&str] = &[
        "script",
        "iframe",
        "object",
        "embed",
        "foreignobject",
        "applet",
        "meta",
        "link",
        "base",
        "animate",
        "animatecolor",
        "animatemotion",
        "animatetransform",
        "set",
        "discard",
        "handler",
    ];
    let tag_regexes: Vec<(Regex, Regex, Regex)> = DANGEROUS_TAGS
        .iter()
        .map(|tag| {
            let ns_tag = format!(r"(?:[a-z0-9_.-]+:)?{tag}");
            (
                Regex::new(&format!(r"(?is)<{ns_tag}\b[^>]*/>")).unwrap(),
                Regex::new(&format!(r"(?is)<{ns_tag}\b[^>]*>.*?</{ns_tag}\s*>")).unwrap(),
                Regex::new(&format!(r"(?is)</?{ns_tag}\b[^>]*>")).unwrap(),
            )
        })
        .collect();

    for _ in 0..8 {
        let prev = s.clone();
        for (self_closing, paired, orphan) in &tag_regexes {
            s = self_closing.replace_all(&s, "").into_owned();
            s = paired.replace_all(&s, "").into_owned();
            s = orphan.replace_all(&s, "").into_owned();
        }
        if s == prev {
            break;
        }
    }

    // Strip ALL on* event handler attributes inside opening tags (quoted or unquoted, case-insensitive)
    let open_tag_re =
        Regex::new(r#"(?is)<[a-z0-9_.:-]+(?:\s+(?:"[^"]*"|'[^']*'|[^>"'])*)*/?>"#).unwrap();
    let on_attr_re =
        Regex::new(r#"(?is)\s+on[a-z0-9_:-]+\s*=\s*(?:"[^"]*"|'[^']*'|(?:/[^>]|[^\s"'=<>`/])+)"#)
            .unwrap();
    for _ in 0..4 {
        let prev = s.clone();
        s = open_tag_re
            .replace_all(&s, |caps: &regex::Captures<'_>| {
                on_attr_re.replace_all(&caps[0], "").into_owned()
            })
            .into_owned();
        if s == prev {
            break;
        }
    }

    // Sanitize URL-bearing attributes (href, xlink:href, src, action, formaction, poster, background)
    let url_attr_re = Regex::new(
        r#"(?is)(\s)(?:xlink:href|href|src|action|formaction|poster|background)\s*=\s*(?:"([^"]*)"|'([^']*)'|((?:/[^>]|[^\s"'=<>`/])+))"#,
    )
    .unwrap();
    s = url_attr_re
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let val = caps
                .get(2)
                .or_else(|| caps.get(3))
                .or_else(|| caps.get(4))
                .map(|m| m.as_str())
                .unwrap_or("");
            if is_dangerous_svg_url(val) {
                caps[1].to_string()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    // Sanitize inline style="..." attributes
    let style_attr_re =
        Regex::new(r#"(?is)(\s)style\s*=\s*(?:"([^"]*)"|'([^']*)'|((?:/[^>]|[^\s"'=<>`/])+))"#)
            .unwrap();
    s = style_attr_re
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let raw_val = caps
                .get(2)
                .or_else(|| caps.get(3))
                .or_else(|| caps.get(4))
                .map(|m| m.as_str())
                .unwrap_or("");
            let cleaned_css = sanitize_css_content(raw_val);
            if cleaned_css.trim().is_empty() {
                caps[1].to_string()
            } else {
                format!(
                    "{}style=\"{}\"",
                    &caps[1],
                    cleaned_css.replace('"', "&quot;")
                )
            }
        })
        .into_owned();

    // Sanitize <style>...</style> blocks
    let style_block_re = Regex::new(r"(?is)(<style\b[^>]*>)(.*?)(</style>)").unwrap();
    s = style_block_re
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            format!("{}{}{}", &caps[1], sanitize_css_content(&caps[2]), &caps[3])
        })
        .into_owned();

    let final_trimmed = s.trim();
    if !validate_sanitized_svg(final_trimmed) {
        return None;
    }
    Some(final_trimmed.to_string())
}

fn validate_sanitized_svg(output: &str) -> bool {
    if output.len() < 11
        || output.len() > MAX_SVG_BYTES
        || !output[..4].eq_ignore_ascii_case("<svg")
        || !output
            .get(output.len().saturating_sub(6)..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("</svg>"))
    {
        return false;
    }
    let decoded = decode_html_entities_iter(output);
    let compact_decoded = strip_control_chars_and_ws(&decoded).to_ascii_lowercase();

    let dangerous_tag_re = Regex::new(
        r"(?i)<(?:[a-z0-9_.-]+:)?(?:script|iframe|object|embed|foreignobject|applet|meta|link|base|animate(?:color|motion|transform)?|set|discard|handler)\b",
    )
    .unwrap();
    let open_tag_re =
        Regex::new(r#"(?is)<[a-z0-9_.:-]+(?:\s+(?:"[^"]*"|'[^']*'|[^>"'])*)*/?>"#).unwrap();
    let on_event_re = Regex::new(r"(?i)\son[a-z0-9_:-]+\s*=").unwrap();
    let css_danger_re =
        Regex::new(r"(?i)(?:expression\s*\(|@import\b|-moz-binding\s*:|behavior\s*:)").unwrap();

    let has_tag_event = |src: &str| {
        open_tag_re
            .find_iter(src)
            .any(|m| on_event_re.is_match(m.as_str()))
    };

    if dangerous_tag_re.is_match(output)
        || dangerous_tag_re.is_match(&decoded)
        || has_tag_event(output)
        || has_tag_event(&decoded)
        || css_danger_re.is_match(output)
        || css_danger_re.is_match(&decoded)
        || compact_decoded.contains("javascript:")
        || compact_decoded.contains("vbscript:")
        || compact_decoded.contains("data:text/html")
        || compact_decoded.contains("data:application/")
        || compact_decoded.contains("data:image/svg")
    {
        return false;
    }

    // Ensure no surviving external URLs inside href/xlink:href/src/url(...)
    let external_attr_re =
        Regex::new(r#"(?is)(?:xlink:href|href|src)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#)
            .unwrap();
    for caps in external_attr_re.captures_iter(output) {
        let val = caps
            .get(1)
            .or_else(|| caps.get(2))
            .or_else(|| caps.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        if is_dangerous_svg_url(val) {
            return false;
        }
    }
    true
}

// ============================================================================
// File writing, metadata preparation, image saving/copying, and security S02
// ============================================================================

/// Writes base64 content into a safe sanitized filename under `dir`.
pub fn write_base64_file(dir: &Path, name: &str, base64_content: &str) -> Result<PathBuf, String> {
    let clean_name = sanitize_filename(name);
    let stripped = base64_content
        .split_once(",")
        .map(|(_, b)| b)
        .unwrap_or(base64_content)
        .trim();
    let compact: String = stripped
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = BASE64
        .decode(&compact)
        .map_err(|e| format!("invalid base64 payload: {e}"))?;
    if bytes.len() > MAX_TEMP_WRITE_BYTES {
        return Err("file payload exceeds 25 MB limit".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("failed creating output dir: {e}"))?;
    let target = dir.join(format!("{}_{}", uuid::Uuid::new_v4(), clean_name));
    std::fs::write(&target, &bytes).map_err(|e| format!("failed writing file: {e}"))?;
    Ok(target)
}

fn write_image_base64_to_images(
    user_data_dir: &Path,
    name: &str,
    content: &str,
) -> Result<PathBuf, String> {
    let trimmed = content.trim();
    let inferred_ext = if let Some(rest) = trimmed.strip_prefix("data:image/") {
        rest.split(';')
            .next()
            .map(|sub| match sub.to_ascii_lowercase().as_str() {
                "jpeg" | "jpg" => "jpg".to_string(),
                "svg+xml" => "svg".to_string(),
                "x-icon" | "vnd.microsoft.icon" => "ico".to_string(),
                other => other
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>(),
            })
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let base_name = sanitize_filename(name);
    let final_name = if Path::new(&base_name).extension().is_some() {
        base_name
    } else {
        let ext = inferred_ext.as_deref().unwrap_or("png");
        format!("{base_name}.{ext}")
    };

    let images_dir = user_data_dir.join("images");
    write_base64_file(&images_dir, &final_name, trimmed)
}

/// Strictly resolves `relative_path` inside `user_data_dir`, rejecting absolute paths,
/// `..` traversal, backslash escapes, null bytes, and symlink escapes (Security S02).
fn resolve_confined_user_data_file(
    relative_path: &str,
    user_data_dir: &Path,
) -> Result<PathBuf, String> {
    let trimmed = relative_path.trim();
    if trimmed.is_empty() {
        return Err("file path is required".into());
    }
    if trimmed.contains('\0') {
        return Err("invalid null byte in file path".into());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || Path::new(trimmed).is_absolute() {
        return Err("absolute paths are not allowed".into());
    }
    if trimmed.contains('\\') {
        return Err("backslash path separators are not allowed".into());
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("drive-qualified paths are not allowed".into());
    }

    let rel = Path::new(trimmed);
    let mut normalized_rel = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                if seg.is_empty() || seg == "." || seg == ".." {
                    return Err("path traversal is not allowed".into());
                }
                normalized_rel.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("path traversal outside user data directory is not allowed".into());
            }
        }
    }
    if normalized_rel.as_os_str().is_empty() {
        return Err("file path is required".into());
    }

    let canon_root = std::fs::canonicalize(user_data_dir)
        .map_err(|e| format!("user data directory unavailable: {e}"))?;
    let candidate = canon_root.join(&normalized_rel);
    let canon_target = std::fs::canonicalize(&candidate)
        .map_err(|e| format!("file not found in user data directory: {e}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err("file path escapes user data directory".into());
    }
    if !canon_target.is_file() {
        return Err("target path is not a regular file".into());
    }
    Ok(canon_target)
}

fn read_confined_user_data_file(
    relative_path: &str,
    user_data_dir: &Path,
) -> Result<String, String> {
    let canon_target = resolve_confined_user_data_file(relative_path, user_data_dir)?;
    let meta = std::fs::metadata(&canon_target).map_err(|e| format!("stat failed: {e}"))?;
    if meta.len() > MAX_READ_FILE_BYTES {
        return Err("file exceeds maximum allowed read size".into());
    }
    let bytes = std::fs::read(&canon_target).map_err(|e| format!("read file failed: {e}"))?;
    Ok(decode_text_bytes(&bytes))
}

pub fn prepare_file_metadata(path: &Path, mime_override: Option<&str>) -> Result<Value, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("stat failed: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    let mime = mime_override
        .filter(|m| !m.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| detect_mime_type(path));
    let file_size = meta.len();
    let mut content = String::new();
    let mut token_count = 0usize;
    let mut thumbnail: Option<String> = None;
    let mut image_width: Option<u32> = None;
    let mut image_height: Option<u32> = None;

    if meta.is_file() && file_size <= MAX_TEMP_WRITE_BYTES as u64 {
        if mime.starts_with("image/") && mime != "image/svg+xml" {
            if let Ok(bytes) = std::fs::read(path) {
                if let Ok(img_meta) = deepchat_infra::imaging::read_metadata(&bytes) {
                    image_width = Some(img_meta.width);
                    image_height = Some(img_meta.height);
                    let w = img_meta.width.min(1024) as f64;
                    let h = img_meta.height.min(1024) as f64;
                    token_count = ((w * h) / 750.0).round().max(1.0) as usize;
                }
                if let Ok((jpeg, _, _)) = deepchat_infra::imaging::resize_jpeg(&bytes, 256, 256, 75)
                {
                    thumbnail = Some(format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)));
                }
            }
        } else if mime.starts_with("audio/") {
            token_count = estimate_tokens(&format!("Audio file path: {}", path.display()));
        } else if !mime.starts_with("video/")
            && let Ok(doc) = extract_document(path)
        {
            token_count = estimate_tokens(&doc.text);
            content = doc.text;
        }
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let created_ms = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let mut metadata_obj = json!({
        "fileName": name,
        "fileSize": file_size,
        "fileDescription": if ext.is_empty() { "file".to_string() } else { format!("{ext} file") },
        "fileCreated": created_ms,
        "fileModified": modified_ms,
    });
    if let (Some(w), Some(h)) = (image_width, image_height) {
        metadata_obj["imageWidth"] = json!(w);
        metadata_obj["imageHeight"] = json!(h);
    }

    let mut out = json!({
        "name": name,
        "path": path.display().to_string(),
        "type": mime,
        "size": file_size,
        "mimeType": mime,
        "content": content,
        "token": token_count,
        "metadata": metadata_obj,
    });
    if let Some(thumb) = thumbnail {
        out["thumbnail"] = json!(thumb);
    }
    Ok(out)
}

pub fn estimate_tokens(text: &str) -> usize {
    // Fast CJK + Latin hybrid token estimator (~1.5 chars per token for CJK, ~4 chars for ASCII).
    let mut units = 0.0f64;
    for ch in text.chars() {
        if ch.is_ascii() {
            units += 0.25;
        } else {
            units += 0.7;
        }
    }
    units.ceil() as usize
}

/// Exports a session & its messages to Markdown, standalone HTML, plain text, Nowledge-Mem, or JSON,
/// strictly preserving exact generation settings (including `temperature: 0.0`!).
pub fn export_session(
    session: &Value,
    messages: &[Value],
    format: &str,
) -> Result<(String, String), String> {
    let title = session
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("DeepChat Session");
    let safe_slug = sanitize_filename(title);

    match format {
        "json" => {
            let doc = json!({
                "version": 1,
                "exportedAt": crate::schema::now_ms(),
                "session": session,
                "messages": messages,
            });
            let content = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
            Ok((format!("{safe_slug}.json"), content))
        }
        "nowledge-mem" => {
            let exported_messages: Vec<Value> = messages
                .iter()
                .map(|msg| {
                    json!({
                        "role": msg.get("role").and_then(Value::as_str).unwrap_or("assistant"),
                        "content": extract_message_display_text(msg),
                        "timestamp": msg.get("createdAt").or_else(|| msg.get("timestamp")).cloned().unwrap_or(json!(0)),
                    })
                })
                .collect();
            let doc = json!({
                "title": title,
                "source": "deepchat",
                "exportedAt": crate::schema::now_ms(),
                "messages": exported_messages,
            });
            let content = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
            Ok((format!("{safe_slug}.json"), content))
        }
        "txt" => {
            let mut txt = format!("{title}\n{}\n\n", "=".repeat(title.chars().count().max(4)));
            for msg in messages {
                let role = msg
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("assistant");
                let heading = if role == "user" { "User" } else { "Assistant" };
                txt.push_str(&format!("[{heading}]\n"));
                txt.push_str(&extract_message_display_text(msg));
                txt.push_str("\n\n");
            }
            Ok((format!("{safe_slug}.txt"), txt))
        }
        "html" => {
            let mut body = String::new();
            body.push_str(&format!("<h1>{}</h1>\n", html_escape::encode_text(title)));
            for msg in messages {
                let role = msg
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("assistant");
                let text = extract_message_display_text(msg);
                let parser = pulldown_cmark::Parser::new(&text);
                let mut html_frag = String::new();
                pulldown_cmark::html::push_html(&mut html_frag, parser);
                body.push_str(&format!(
                    "<section class=\"msg msg-{role}\"><h3>{}</h3><div class=\"body\">{html_frag}</div></section>\n",
                    html_escape::encode_text(role)
                ));
            }
            let doc = format!(
                "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
                 <style>body{{font-family:-apple-system,BlinkMacSystemFont,sans-serif;max-width:860px;margin:2rem auto;padding:0 1rem;line-height:1.6}}\
                 .msg{{margin:1.25rem 0;padding:1rem;border-radius:10px;border:1px solid #e5e7eb}}\
                 .msg-user{{background:#f8fafc}}pre{{background:#0f172a;color:#e2e8f0;padding:0.75rem;border-radius:8px;overflow:auto}}</style>\
                 </head><body>{body}</body></html>",
                html_escape::encode_text(title)
            );
            Ok((format!("{safe_slug}.html"), doc))
        }
        _ => {
            let mut md = format!("# {title}\n\n");
            if let Some(settings) = session.get("generationSettings")
                && let Some(temp) = settings.get("temperature").and_then(Value::as_f64)
            {
                md.push_str(&format!("> Temperature: `{temp}`\n\n"));
            }
            for msg in messages {
                let role = msg
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("assistant");
                let heading = if role == "user" { "User" } else { "Assistant" };
                md.push_str(&format!("## {heading}\n\n"));
                md.push_str(&extract_message_display_text(msg));
                md.push_str("\n\n---\n\n");
            }
            Ok((format!("{safe_slug}.md"), md))
        }
    }
}

pub fn extract_message_display_text(msg: &Value) -> String {
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        if let Ok(parsed) = serde_json::from_str::<Value>(s) {
            return extract_text_from_content_value(&parsed);
        }
        return s.to_string();
    }
    if let Some(c) = msg.get("content") {
        return extract_text_from_content_value(c);
    }
    String::new()
}

fn extract_text_from_content_value(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(text) = val.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for block in arr {
            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(btype, "content" | "text" | "reasoning_content" | "error")
                && let Some(c) = block.get("content").and_then(Value::as_str)
                && !c.is_empty()
            {
                parts.push(c.to_string());
            }
        }
        return parts.join("\n\n");
    }
    String::new()
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_');
    if trimmed.is_empty() {
        "document".into()
    } else {
        trimmed.chars().take(120).collect()
    }
}

/// Decodes the name of an entity or character reference, which the reader reports apart from text.
fn decode_xml_ref(name: &str) -> String {
    html_escape::decode_html_entities(&format!("&{name};")).into_owned()
}

fn local_name(full: &str) -> String {
    full.rsplit(':').next().unwrap_or(full).to_string()
}

fn extract_trailing_number(s: &str) -> usize {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn slide_text(xml: &str) -> String {
    let mut reader = XmlReader::from_str(xml);
    let mut tables = tables::Tables::default();
    let mut lines = Vec::new();
    let mut text = String::new();
    let mut in_text = false;
    while let Ok(event) = reader.read_event() {
        tables.observe(&event, &mut lines, false);
        match event {
            XmlEvent::Start(e) if local_name(e.name().as_ref()) == "t" => in_text = true,
            XmlEvent::Text(e) if in_text => text.push_str(e.as_ref()),
            XmlEvent::GeneralRef(e) if in_text => {
                text.push_str(&decode_xml_ref(e.as_ref()));
            }
            XmlEvent::Empty(e) if local_name(e.name().as_ref()) == "br" => text.push('\n'),
            XmlEvent::End(e) => match local_name(e.name().as_ref()).as_str() {
                "t" => in_text = false,
                "p" if !text.is_empty() => lines.push(std::mem::take(&mut text)),
                _ => {}
            },
            XmlEvent::Eof => break,
            _ => {}
        }
    }
    if !text.is_empty() {
        lines.push(text);
    }
    lines
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

// ============================================================================
// Image source resolution for `file.saveImage` and `file.copyImage`
// ============================================================================

fn normalize_image_mime(mime: Option<&str>) -> Option<String> {
    let normalized = mime?.split(';').next()?.trim().to_ascii_lowercase();
    if normalized.starts_with("image/") {
        Some(normalized)
    } else {
        None
    }
}

fn image_ext_from_mime(mime: &str) -> String {
    match normalize_image_mime(Some(mime)).as_deref() {
        Some("image/jpeg") | Some("image/jpg") => "jpg".into(),
        Some("image/svg+xml") => "svg".into(),
        Some("image/x-icon") | Some("image/vnd.microsoft.icon") => "ico".into(),
        Some(other) => {
            let sub: String = other
                .trim_start_matches("image/")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect();
            if sub.is_empty() { "png".into() } else { sub }
        }
        None => "png".into(),
    }
}

fn percent_decode_relative_path(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("malformed percent-encoding in image URI".into());
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| "invalid hex digit in image URI".to_string())?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| "invalid hex digit in image URI".to_string())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in image URI".to_string())
}

fn is_private_or_loopback_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower == "0.0.0.0"
    {
        return true;
    }
    let trimmed = lower.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_broadcast()
                    || v4.is_unspecified()
                    || v4.is_multicast()
            }
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
    }
    false
}

fn resolve_image_source(
    source: &str,
    mime_hint: Option<&str>,
    ctx: &CoreRuntimeContext,
) -> Result<(Vec<u8>, String), String> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("image source is required".into());
    }

    if let Some(rest) = trimmed.strip_prefix("data:") {
        let (meta, b64) = rest
            .split_once(',')
            .ok_or_else(|| "invalid image data URL".to_string())?;
        let mime = normalize_image_mime(meta.split(';').next())
            .ok_or_else(|| "invalid image data URL MIME type".to_string())?;
        let compact: String = b64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let bytes = BASE64
            .decode(&compact)
            .map_err(|e| format!("invalid base64 image data: {e}"))?;
        if bytes.is_empty() {
            return Err("image data URL is empty".into());
        }
        return Ok((bytes, mime));
    }

    if let Some(raw_rel) = trimmed
        .strip_prefix("imgcache://")
        .or_else(|| trimmed.strip_prefix("deepcdn://"))
    {
        let without_query = raw_rel.split(['?', '#']).next().unwrap_or(raw_rel);
        let decoded = percent_decode_relative_path(without_query)?;
        let images_dir = ctx.user_data_dir.join("images");
        let resolved = resolve_confined_user_data_file(&decoded, &images_dir)?;
        let detected = detect_mime_type(&resolved);
        let mime = normalize_image_mime(Some(&detected))
            .or_else(|| normalize_image_mime(mime_hint))
            .ok_or_else(|| "invalid cached image type".to_string())?;
        let bytes =
            std::fs::read(&resolved).map_err(|e| format!("failed reading cached image: {e}"))?;
        return Ok((bytes, mime));
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = url::Url::parse(trimmed).map_err(|e| format!("invalid image URL: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "image URL missing host".to_string())?;
        if is_private_or_loopback_host(host) {
            return Err("remote image URL points to a disallowed private/local address".into());
        }
        let client = ctx.http_client(15)?;
        let url_owned = parsed.to_string();
        let hint_owned = mime_hint.map(String::from);
        let path_owned = parsed.path().to_string();
        let res = std::thread::spawn(move || -> Result<(Vec<u8>, String), String> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("failed initializing HTTP runtime: {e}"))?;
            rt.block_on(async move {
                let resp = client
                    .get(&url_owned)
                    .send()
                    .await
                    .map_err(|e| format!("failed to download image: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("failed to download image: HTTP {}", resp.status()));
                }
                let header_mime = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("failed reading image body: {e}"))?;
                if bytes.is_empty() || bytes.len() > MAX_REMOTE_IMAGE_BYTES {
                    return Err("remote image size out of allowed range".into());
                }
                let mime = normalize_image_mime(header_mime.as_deref())
                    .or_else(|| normalize_image_mime(hint_owned.as_deref()))
                    .or_else(|| {
                        normalize_image_mime(Some(&detect_mime_type(Path::new(&path_owned))))
                    })
                    .ok_or_else(|| "remote URL is not an image".to_string())?;
                Ok((bytes.to_vec(), mime))
            })
        })
        .join()
        .map_err(|_| "remote image fetch thread panicked".to_string())??;
        return Ok(res);
    }

    let mime = normalize_image_mime(mime_hint)
        .ok_or_else(|| "raw image data requires an image MIME type".to_string())?;
    let compact: String = trimmed
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = BASE64
        .decode(&compact)
        .map_err(|e| format!("invalid raw base64 image data: {e}"))?;
    if bytes.is_empty() {
        return Err("raw image payload is empty".into());
    }
    Ok((bytes, mime))
}

fn build_default_image_filename(mime: &str, suggested_name: Option<&str>) -> String {
    let ext = image_ext_from_mime(mime);
    if let Some(raw) = suggested_name.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = sanitize_filename(raw);
        if Path::new(&clean).extension().is_some() {
            return clean;
        }
        return format!("{clean}.{ext}");
    }
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    format!("deepchat-image-{ts}.{ext}")
}

fn handle_prepare_directory(path_str: &str) -> Result<Value, String> {
    let path = Path::new(path_str);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("folder")
        .to_string();
    let (created_ms, modified_ms) = std::fs::metadata(path)
        .ok()
        .map(|meta| {
            let c = meta
                .created()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let m = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            (c, m)
        })
        .unwrap_or((0, 0));
    Ok(json!({
        "file": {
            "name": name,
            "path": path_str,
            "type": "directory",
            "size": 0,
            "mimeType": "directory",
            "content": "",
            "token": estimate_tokens(&name),
            "thumbnail": "",
            "metadata": {
                "fileName": name,
                "fileSize": 0,
                "fileDescription": "directory",
                "fileCreated": created_ms,
                "fileModified": modified_ms
            }
        }
    }))
}

/// Handles `file.*` routes natively in Rust (standalone signature without host bridge).
pub fn handle_file_route(
    route: &str,
    input: &Value,
    user_data_dir: &Path,
) -> Option<Result<Value, String>> {
    match route {
        "file.getMimeType" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            Some(Ok(json!({ "mimeType": detect_mime_type(Path::new(p)) })))
        }
        "file.isDirectory" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            Some(Ok(json!({ "isDirectory": Path::new(p).is_dir() })))
        }
        "file.readFile" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            Some(
                read_confined_user_data_file(p, user_data_dir)
                    .map(|content| json!({ "content": content })),
            )
        }
        "file.prepareFile" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            let mime = input.get("mimeType").and_then(Value::as_str);
            Some(prepare_file_metadata(Path::new(p), mime).map(|file| json!({ "file": file })))
        }
        "file.prepareDirectory" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            Some(handle_prepare_directory(p))
        }
        "file.writeImageBase64" => {
            let name = input
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("image.png");
            let content = input.get("content").and_then(Value::as_str).unwrap_or("");
            Some(
                write_image_base64_to_images(user_data_dir, name, content)
                    .map(|p| json!({ "path": p.display().to_string() })),
            )
        }
        "file.writeTempBase64" => {
            let name = input
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("temp.bin");
            let content = input
                .get("contentBase64")
                .and_then(Value::as_str)
                .unwrap_or("");
            let dir = user_data_dir.join("temp");
            Some(
                write_base64_file(&dir, name, content)
                    .map(|p| json!({ "path": p.display().to_string() })),
            )
        }
        "file.saveImage" => Some(Ok(json!({ "canceled": true }))),
        "file.copyImage" => Some(Ok(json!({ "copied": false }))),
        _ => None,
    }
}

/// Handles `file.*` routes with full `CoreRuntimeContext` host bridge integration
/// (`file.saveImage` via `show_save_dialog`, `file.copyImage` via `copy_image`, `file.openFile` via `open_path`).
pub fn handle_file_route_with_ctx(
    route: &str,
    input: &Value,
    ctx: &CoreRuntimeContext,
) -> Option<Result<Value, String>> {
    match route {
        "file.saveImage" => {
            let source = input.get("source").and_then(Value::as_str).unwrap_or("");
            let mime_hint = input.get("mimeType").and_then(Value::as_str);
            let suggested_name = input.get("suggestedName").and_then(Value::as_str);
            let res = (|| -> Result<Value, String> {
                let (bytes, mime) = resolve_image_source(source, mime_hint, ctx)?;
                let default_name = build_default_image_filename(&mime, suggested_name);
                let preferred_ext = image_ext_from_mime(&mime);
                let mut exts = vec![preferred_ext.clone()];
                for ext in [
                    "png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "avif", "ico",
                ] {
                    if ext != preferred_ext {
                        exts.push(ext.to_string());
                    }
                }
                let dialog_res = ctx.host.show_save_dialog(&json!({
                    "title": "Save Image",
                    "defaultPath": default_name,
                    "filters": [
                        { "name": "Images", "extensions": exts },
                        { "name": "All Files", "extensions": ["*"] }
                    ]
                }))?;
                let canceled = dialog_res
                    .get("canceled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let file_path = dialog_res
                    .get("filePath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if canceled {
                    return Ok(json!({ "canceled": true }));
                }
                let Some(target) = file_path else {
                    return Ok(json!({ "canceled": true }));
                };
                std::fs::write(target, &bytes)
                    .map_err(|e| format!("failed saving image to {target}: {e}"))?;
                Ok(json!({ "canceled": false, "path": target }))
            })();
            Some(res)
        }
        "file.copyImage" => {
            let source = input.get("source").and_then(Value::as_str).unwrap_or("");
            let mime_hint = input.get("mimeType").and_then(Value::as_str);
            let res = (|| -> Result<Value, String> {
                let (bytes, mime) = resolve_image_source(source, mime_hint, ctx)?;
                if bytes.is_empty() {
                    return Err("image data cannot be copied to clipboard".into());
                }
                let data_url = format!("data:{mime};base64,{}", BASE64.encode(&bytes));
                let copied = ctx.host.copy_image(&data_url)?;
                Ok(json!({ "copied": copied }))
            })();
            Some(res)
        }
        "file.openFile" => {
            let path = input
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if path.is_empty() || path.contains('\0') {
                return Some(Err("file.openFile requires a valid path".into()));
            }
            Some(ctx.host.open_path(path).map(|()| json!({ "ok": true })))
        }
        _ => handle_file_route(route, input, &ctx.user_data_dir),
    }
}

pub fn list_supported_doc_extensions() -> Vec<&'static str> {
    vec![
        ".txt",
        ".md",
        ".markdown",
        ".json",
        ".csv",
        ".tsv",
        ".xml",
        ".yaml",
        ".yml",
        ".toml",
        ".html",
        ".htm",
        ".rtf",
        ".pdf",
        ".docx",
        ".xlsx",
        ".pptx",
        ".odt",
        ".odp",
        ".ods",
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        ".rs",
        ".py",
        ".go",
        ".java",
        ".c",
        ".cpp",
        ".h",
        ".sql",
    ]
}

pub fn language_separators(language: &str) -> Vec<&'static str> {
    let map: HashMap<&str, Vec<&str>> = HashMap::from([
        (
            "markdown",
            vec!["\n## ", "\n### ", "\n#### ", "\n```", "\n\n", "\n", " "],
        ),
        (
            "rust",
            vec![
                "\nfn ",
                "\nimpl ",
                "\nstruct ",
                "\nenum ",
                "\nmod ",
                "\n\n",
                "\n",
                " ",
            ],
        ),
        (
            "typescript",
            vec![
                "\nexport ",
                "\nfunction ",
                "\nclass ",
                "\nconst ",
                "\n\n",
                "\n",
                " ",
            ],
        ),
        (
            "javascript",
            vec![
                "\nexport ",
                "\nfunction ",
                "\nclass ",
                "\nconst ",
                "\n\n",
                "\n",
                " ",
            ],
        ),
        (
            "python",
            vec!["\nclass ", "\ndef ", "\n\tdef ", "\n\n", "\n", " "],
        ),
        (
            "html",
            vec![
                "</section>",
                "</article>",
                "</div>",
                "</p>",
                "\n\n",
                "\n",
                " ",
            ],
        ),
    ]);
    map.get(language.to_ascii_lowercase().as_str())
        .cloned()
        .unwrap_or_else(|| vec!["\n\n", "\n", ". ", " ", ""])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_ctx::NativeHostBridge;
    use std::sync::{Arc, Mutex};

    struct MockHostBridge {
        save_path: Option<String>,
        copied: Arc<Mutex<Vec<String>>>,
        opened: Arc<Mutex<Vec<String>>>,
    }

    impl NativeHostBridge for MockHostBridge {
        fn show_open_dialog(&self, _params: &Value) -> Result<Value, String> {
            Ok(json!({ "canceled": true, "filePaths": [] }))
        }

        fn show_save_dialog(&self, _params: &Value) -> Result<Value, String> {
            match &self.save_path {
                Some(p) => Ok(json!({ "canceled": false, "filePath": p })),
                None => Ok(json!({ "canceled": true })),
            }
        }

        fn open_external(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }

        fn open_path(&self, path: &str) -> Result<(), String> {
            self.opened.lock().unwrap().push(path.to_string());
            Ok(())
        }

        fn reveal_in_folder(&self, _path: &str) -> Result<(), String> {
            Ok(())
        }

        fn copy_image(&self, path_or_data_url: &str) -> Result<bool, String> {
            self.copied
                .lock()
                .unwrap()
                .push(path_or_data_url.to_string());
            Ok(true)
        }

        fn register_sandbox_view(
            &self,
            _view_id: &str,
            _mode: &str,
            _content_or_dir: &str,
            _csp: Option<&str>,
        ) -> Result<Value, String> {
            Ok(json!({}))
        }

        fn unregister_sandbox_view(&self, _view_id: &str) -> Result<(), String> {
            Ok(())
        }

        fn request_host_ui(&self, _method: &str, _params: &Value) -> Result<Value, String> {
            Err("unavailable".into())
        }
    }

    #[test]
    fn read_file_enforces_user_data_confinement_s02() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inside_sub = dir.path().join("notes");
        std::fs::create_dir_all(&inside_sub).unwrap();
        let allowed = inside_sub.join("hello.txt");
        std::fs::write(&allowed, "safe-content").unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "top-secret").unwrap();

        let ok = handle_file_route(
            "file.readFile",
            &json!({ "path": "notes/hello.txt" }),
            dir.path(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(ok["content"], "safe-content");

        // Reject absolute path
        assert!(
            handle_file_route(
                "file.readFile",
                &json!({ "path": secret.display().to_string() }),
                dir.path(),
            )
            .unwrap()
            .is_err()
        );

        // Reject .. traversal
        assert!(
            handle_file_route(
                "file.readFile",
                &json!({ "path": "../secret.txt" }),
                dir.path()
            )
            .unwrap()
            .is_err()
        );

        // Reject symlink escaping user_data_dir
        #[cfg(unix)]
        {
            let link = inside_sub.join("escape.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(
                handle_file_route(
                    "file.readFile",
                    &json!({ "path": "notes/escape.txt" }),
                    dir.path()
                )
                .unwrap()
                .is_err()
            );
        }
    }

    #[test]
    fn extract_pdf_text_handles_flate_compressed_and_uncompressed_streams() {
        // Real zlib-compressed bytes (CMF=0x78, FLG=0x01, uncompressed DEFLATE block) of:
        // "BT /F1 12 Tf (Hello Flate PDF) Tj [(Deep) -200 (Chat)] TJ (Line 2) ' 0 0 (Line 3) \" ET"
        let stream_content =
            b"BT /F1 12 Tf (Hello Flate PDF) Tj [(Deep) -200 (Chat)] TJ (Line 2) ' 0 0 (Line 3) \" ET";
        let mut zlib_bytes = Vec::new();
        zlib_bytes.extend_from_slice(&[0x78, 0x01]); // zlib header (DEFLATE, valid mod 31)
        zlib_bytes.push(0x01); // BFINAL=1, BTYPE=00 (stored block)
        let len = stream_content.len() as u16;
        zlib_bytes.extend_from_slice(&len.to_le_bytes());
        zlib_bytes.extend_from_slice(&(!len).to_le_bytes());
        zlib_bytes.extend_from_slice(stream_content);
        zlib_bytes.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]); // trailer

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Type /Page >>\nendobj\n2 0 obj\n<< /Filter /FlateDecode /Length ");
        pdf.extend_from_slice(zlib_bytes.len().to_string().as_bytes());
        pdf.extend_from_slice(b" >>\nstream\n");
        pdf.extend_from_slice(&zlib_bytes);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");

        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("flate.pdf");
        std::fs::write(&pdf_path, &pdf).unwrap();

        let (text, pages) = extract_pdf_text(&pdf_path).unwrap();
        assert_eq!(pages, 1);
        assert!(text.contains("Hello Flate PDF"));
        assert!(text.contains("Deep Chat"));
        assert!(text.contains("Line 2"));
        assert!(text.contains("Line 3"));

        // Verify fixed-Huffman zlib decompression vector ("hello hello hello")
        let fixed_zlib: &[u8] = &[
            0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00, 0x3a, 0x2e,
            0x06, 0x7d,
        ];
        let inflated = decompress_zlib(fixed_zlib, 1024).unwrap();
        assert_eq!(inflated, b"hello hello hello");

        // Verify dynamic-Huffman (BTYPE=2) real FlateDecode PDF stream
        let dynamic_zlib: &[u8] = &[
            0x78, 0xda, 0xed, 0x8f, 0xcb, 0x52, 0xc2, 0x30, 0x18, 0x85, 0xf7, 0x3e, 0xc5, 0x19,
            0x37, 0x24, 0x0b, 0x87, 0xb6, 0x78, 0x41, 0x77, 0x96, 0x52, 0x2b, 0x82, 0xa2, 0x06,
            0xbc, 0x8d, 0x8b, 0xd8, 0xfe, 0xb5, 0xc1, 0x36, 0xa9, 0x4d, 0xa0, 0xe2, 0xd3, 0x0b,
            0xba, 0xf5, 0x09, 0x1c, 0xe7, 0x6c, 0xce, 0x59, 0x7d, 0xdf, 0x09, 0x05, 0xba, 0xb1,
            0x0f, 0x3f, 0x80, 0xc8, 0xc1, 0x12, 0x2a, 0x4b, 0x83, 0xb8, 0x94, 0x8e, 0x30, 0x8d,
            0x62, 0x0e, 0xb1, 0xc0, 0x13, 0x8b, 0x88, 0x6a, 0x8e, 0xbd, 0xc0, 0xf3, 0xc0, 0x06,
            0x85, 0x74, 0xfc, 0x19, 0x62, 0x04, 0x36, 0x56, 0x9a, 0x10, 0x70, 0x74, 0xe0, 0x6d,
            0xf2, 0x33, 0x7b, 0x1c, 0xbb, 0x18, 0x8a, 0x9d, 0x50, 0x80, 0x45, 0x6b, 0x2d, 0x2b,
            0x95, 0x22, 0x59, 0xe6, 0x79, 0x25, 0x35, 0x52, 0x53, 0xd5, 0x0d, 0x59, 0xab, 0x8c,
            0x86, 0x23, 0xeb, 0xd0, 0x2a, 0x57, 0xa0, 0xa1, 0x9a, 0x36, 0xb8, 0x0c, 0xad, 0x69,
            0x32, 0x7b, 0x82, 0x2d, 0x6c, 0x0b, 0xf9, 0xa5, 0xf8, 0x41, 0x6f, 0xff, 0xe0, 0xf0,
            0xa8, 0x7f, 0xec, 0xe1, 0x34, 0x1c, 0x44, 0xc3, 0xf8, 0x2c, 0x39, 0x1f, 0x5d, 0x8c,
            0x27, 0x97, 0x57, 0xd3, 0xeb, 0x9b, 0x5b, 0x31, 0x9b, 0xdf, 0xdd, 0x3f, 0x3c, 0x42,
            0xbe, 0xa4, 0x19, 0xe5, 0xaf, 0x85, 0x5a, 0xbc, 0x95, 0x95, 0x36, 0xf5, 0x7b, 0x63,
            0xdd, 0x72, 0xd5, 0x7e, 0xac, 0x3f, 0xbf, 0xef, 0xfc, 0xcb, 0xfd, 0x55, 0xb9, 0x2f,
            0x63, 0xae, 0xec, 0x1b,
        ];
        let mut dyn_pdf = Vec::new();
        dyn_pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Type /Page >>\nendobj\n2 0 obj\n<< /Filter /FlateDecode >>\nstream\n");
        dyn_pdf.extend_from_slice(dynamic_zlib);
        dyn_pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        let dyn_path = dir.path().join("flate-dynamic.pdf");
        std::fs::write(&dyn_path, &dyn_pdf).unwrap();
        let (dyn_text, dyn_pages) = extract_pdf_text(&dyn_path).unwrap();
        assert_eq!(dyn_pages, 1);
        assert!(dyn_text.contains("Hello Flate PDF"));
        assert!(dyn_text.contains("Dynamic Huffman compression test"));
    }

    #[test]
    fn sanitize_svg_blocks_xss_ssrf_and_entity_bypasses_s05() {
        // Basic script/event/js href stripped while preserving valid SVG
        let clean = sanitize_svg(
            r#"<svg onclick="alert(1)"><script>evil()</script><a href="javascript:alert(2)">ok</a></svg>"#,
        )
        .unwrap();
        assert!(!clean.contains("script"));
        assert!(!clean.contains("onclick"));
        assert!(!clean.contains("javascript:"));

        // HTML entity + control-char bypasses stripped
        let entity_svg = sanitize_svg(
            r#"<svg><a href="&#106;&#x61;va&#x09;script&#58;alert(1)">link</a><image href="https://evil.example/a.png"/><image xlink:href="//evil.example/b.png"/><iframe src="https://evil.example"></iframe><animate attributeName="href" to="javascript:alert(1)"/><rect onmouseover=alert(3) style="background:url(https://evil.example/c.png);behavior:url(x.htc)"/></svg>"#,
        )
        .unwrap();
        let lower = entity_svg.to_ascii_lowercase();
        assert!(!lower.contains("javascript"));
        assert!(!lower.contains("evil.example"));
        assert!(!lower.contains("iframe"));
        assert!(!lower.contains("animate"));
        assert!(!lower.contains("onmouseover"));
        assert!(!lower.contains("behavior"));

        // Reject oversized SVG > 1 MB
        let huge = format!("<svg>{}</svg>", "a".repeat(MAX_SVG_BYTES + 16));
        assert!(sanitize_svg(&huge).is_none());

        // Reject non-SVG root
        assert!(sanitize_svg("<div>not svg</div>").is_none());
    }

    #[test]
    fn write_image_prepare_thumbnail_and_ctx_routes_work() {
        let dir = tempfile::tempdir().unwrap();
        // Minimal valid 1x1 RGB PNG
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let data_url = format!("data:image/png;base64,{png_b64}");

        let written = handle_file_route(
            "file.writeImageBase64",
            &json!({ "name": "clip.png", "content": data_url }),
            dir.path(),
        )
        .unwrap()
        .unwrap();
        let saved_path = PathBuf::from(written["path"].as_str().unwrap());
        assert!(saved_path.starts_with(dir.path().join("images")));
        assert!(saved_path.is_file());

        let prepared = prepare_file_metadata(&saved_path, None).unwrap();
        assert_eq!(prepared["mimeType"], "image/png");
        assert!(prepared["size"].as_u64().unwrap() > 0);
        assert!(
            prepared["thumbnail"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );

        let export_target = dir.path().join("saved-copy.png");
        let copied_log = Arc::new(Mutex::new(Vec::new()));
        let opened_log = Arc::new(Mutex::new(Vec::new()));
        let host = Arc::new(MockHostBridge {
            save_path: Some(export_target.display().to_string()),
            copied: Arc::clone(&copied_log),
            opened: Arc::clone(&opened_log),
        });
        let ctx = CoreRuntimeContext::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            "1.2.1-test".into(),
            None,
            Arc::new(|_, _| {}),
            host,
        );

        let save_res = handle_file_route_with_ctx(
            "file.saveImage",
            &json!({ "source": data_url, "suggestedName": "pic" }),
            &ctx,
        )
        .unwrap()
        .unwrap();
        assert_eq!(save_res["canceled"], false);
        assert!(export_target.is_file());

        let copy_res =
            handle_file_route_with_ctx("file.copyImage", &json!({ "source": data_url }), &ctx)
                .unwrap()
                .unwrap();
        assert_eq!(copy_res["copied"], true);
        assert_eq!(copied_log.lock().unwrap().len(), 1);

        let open_res = handle_file_route_with_ctx(
            "file.openFile",
            &json!({ "path": export_target.display().to_string() }),
            &ctx,
        )
        .unwrap()
        .unwrap();
        assert_eq!(open_res["ok"], true);
        assert_eq!(opened_log.lock().unwrap().len(), 1);
    }

    #[test]
    fn extract_document_decodes_utf16_bom_and_excludes_utf32_le() {
        let dir = tempfile::tempdir().unwrap();

        // UTF-16 LE BOM + "Hello 你好"
        let text = "Hello 你好";
        let mut le_bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            le_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let le_path = dir.path().join("utf16le.txt");
        std::fs::write(&le_path, &le_bytes).unwrap();
        let le_doc = extract_document(&le_path).unwrap();
        assert_eq!(le_doc.format, "text");
        assert_eq!(le_doc.text, text);

        // UTF-16 BE BOM + "Hi 世界"
        let be_text = "Hi 世界";
        let mut be_bytes = vec![0xFE, 0xFF];
        for unit in be_text.encode_utf16() {
            be_bytes.extend_from_slice(&unit.to_be_bytes());
        }
        let be_path = dir.path().join("utf16be.txt");
        std::fs::write(&be_path, &be_bytes).unwrap();
        let be_doc = extract_document(&be_path).unwrap();
        assert_eq!(be_doc.format, "text");
        assert_eq!(be_doc.text, be_text);

        // Truncated UTF-16 LE trailing odd byte emits U+FFFD
        let trunc_path = dir.path().join("utf16-trunc.txt");
        std::fs::write(&trunc_path, [0xFF, 0xFE, b'A', 0x00, 0x42]).unwrap();
        let trunc_doc = extract_document(&trunc_path).unwrap();
        assert_eq!(trunc_doc.format, "text");
        assert_eq!(trunc_doc.text, "A\u{FFFD}");

        // UTF-32 LE BOM (FF FE 00 00) must NOT be decoded as UTF-16 LE
        let utf32_path = dir.path().join("utf32le.txt");
        std::fs::write(
            &utf32_path,
            [0xFF, 0xFE, 0x00, 0x00, b'A', 0x00, 0x00, 0x00],
        )
        .unwrap();
        let utf32_doc = extract_document(&utf32_path).unwrap();
        assert_eq!(utf32_doc.format, "binary");
        assert!(utf32_doc.text.is_empty());
    }

    #[test]
    fn html_tags_with_a_shared_prefix_are_not_mixed_up() {
        assert_eq!(
            html_to_markdown("<body><p>One<br>two <b>bold</b></p></body>"),
            "One\ntwo **bold**"
        );
        assert_eq!(
            html_to_markdown(r#"<p><img src="a.png">Text <i class="x">slanted</i></p>"#),
            "Text *slanted*"
        );
        assert_eq!(
            html_to_markdown(r#"<link rel="icon"><p>Intro</p><ul><li>First</li></ul>"#),
            "Intro\n\n- First"
        );
        assert_eq!(
            html_to_markdown("<b-note>plain <b>bold</b></b-note>"),
            "plain **bold**"
        );
    }

    #[test]
    fn office_tables_preserve_columns_and_limit_untrusted_repeats() {
        let word = r#"<w:tbl><w:tr><w:tc><w:gridSpan w:val="2"/><w:p><w:t>Title</w:t></w:p></w:tc><w:tc><w:p><w:t>Note</w:t></w:p></w:tc></w:tr>
            <w:tr><w:tc><w:p><w:t>a|b</w:t></w:p></w:tc><w:tc/><w:tc><w:p><w:t>x</w:t></w:p><w:p><w:t>y</w:t></w:p></w:tc></w:tr></w:tbl>"#;
        let doc = |xml: &str| docx_text(xml, &HashMap::new()).unwrap();
        assert_eq!(
            doc(word),
            "| Title |  | Note |\n| --- | --- | --- |\n| a\\|b |  | x<br>y |"
        );
        for fallback in [
            word.replace("gridSpan", "gridBefore"),
            word.replace("2", "999999999"),
        ] {
            assert_eq!(doc(&fallback), "Title\nNote\na|b\nx\ny");
        }
        assert_eq!(
            slide_text(
                "<a:tbl><a:tr><a:tc><a:p><a:t>A</a:t></a:p></a:tc><a:tc/><a:tc><a:p><a:t>hot</a:t><a:br/><a:t>now</a:t></a:p></a:tc></a:tr></a:tbl>"
            ),
            "A\t\thot now"
        );
        let odf = r#"<table:table><svg:title>Title</svg:title><table:table-row table:number-rows-repeated="2"><table:table-cell><text:p>Tea</text:p></table:table-cell><table:covered-table-cell table:number-columns-repeated="2"/><table:table-cell><text:p>4</text:p></table:table-cell></table:table-row></table:table>"#;
        assert_eq!(odt_text(odf), "Title\nTea\t\t\t4\nTea\t\t\t4");
        assert_eq!(
            odt_text(&odf.replace("2", "999999999999999999999")),
            "Title\nTea\n4"
        );
    }

    #[test]
    fn word_and_excel_text_keeps_escaped_characters() {
        assert_eq!(
            docx_text(
                "<w:p><w:t>R&amp;D: a &lt; b &gt; c&#8212;&amp;lt;</w:t></w:p>",
                &HashMap::new()
            )
            .unwrap(),
            "R&D: a < b > c\u{2014}&lt;"
        );
        let shared = parse_xlsx_shared_strings("<sst><si><t>Q&amp;A</t></si></sst>");
        assert_eq!(shared, ["Q&A"]);
        assert_eq!(
            parse_xlsx_sheet(
                r#"<row><c t="s"><v>0</v></c><c t="str"><v>x &lt; y</v></c><c t="inlineStr"><is><t>A&amp;B</t></is></c></row>"#,
                &shared,
                &mut 1_000,
            ),
            [["Q&A", "x < y", "A&B"]]
        );
    }

    #[test]
    fn excel_sheets_keep_their_names_and_order() {
        let workbook = r#"<workbook xmlns:r="r"><sheets><sheet name="Q1 &amp; Q2" sheetId="3" r:id="rId2"/><sheet name="Chart" sheetId="4" r:id="rId3"/><sheet name="Notes" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
        let rels = r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="/xl/worksheets/sheet2.xml"/><Relationship Id="rId3" Target="chartsheets/sheet1.xml"/></Relationships>"#;
        let sheet = |text: &str| {
            format!(
                r#"<sheetData><row><c t="inlineStr"><is><t>{text}</t></is></c></row></sheetData>"#
            )
        };
        let extract = |parts: &[(&str, &str)]| {
            use std::io::Write;
            let file = tempfile::NamedTempFile::new().unwrap();
            let mut z = zip::ZipWriter::new(file.reopen().unwrap());
            for (name, xml) in parts {
                z.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                z.write_all(xml.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            extract_xlsx(file.path()).unwrap()
        };
        let (first, second) = (sheet("first part"), sheet("second part"));
        let sheets = [
            ("xl/worksheets/sheet1.xml", first.as_str()),
            ("xl/worksheets/sheet2.xml", second.as_str()),
        ];
        assert_eq!(
            extract(&sheets),
            "## Sheet 1\n| first part |\n| --- |\n\n## Sheet 2\n| second part |\n| --- |"
        );
        assert_eq!(
            extract(
                &[
                    &sheets[..],
                    &[
                        ("xl/workbook.xml", workbook),
                        ("xl/_rels/workbook.xml.rels", rels),
                    ],
                ]
                .concat()
            ),
            "## Q1 & Q2\n| second part |\n| --- |\n\n## Notes\n| first part |\n| --- |"
        );
    }

    #[test]
    fn excel_cells_stay_in_their_column() {
        let sheet = |xml: &str| parse_xlsx_sheet(xml, &[], &mut 1_000);
        assert_eq!(
            sheet(
                r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><v>2</v></c><c r="C1"><v>3</v></c></row>
                <row r="2"><c r="A2"><v>4</v></c><c r="C2"><v>5</v></c></row>
                <row r="3"><c r="A3" s="1"/><c r="B3" s="1"/><c r="C3"><v>6</v></c><c r="D3" s="1"/></row>"#
            ),
            [vec!["1", "2", "3"], vec!["4", "", "5"], vec!["", "", "6"]]
        );
        // The reference is optional.
        assert_eq!(sheet("<row><c/><c><v>7</v></c></row>"), [["", "7"]]);
        // Blank cells count with and without a reference, in both notations.
        for blank in [r#"<c r="B2"/>"#, r#"<c r="B2"></c>"#, "<c/>", "<c></c>"] {
            assert_eq!(
                sheet(&format!(
                    r#"<row r="2"><c r="A2"><v>8</v></c>{blank}<c><v>9</v></c><c/></row>"#
                )),
                [["8", "", "9"]],
                "{blank}"
            );
        }
        // A row without a value is left out, so it does not become the header.
        assert_eq!(
            sheet("<row><c/></row><row><c></c></row><row><c><v>1</v></c></row>"),
            [["1"]]
        );
        assert_eq!(xlsx_column("XFD1"), Some(16_383));
        assert_eq!(xlsx_column("XFE1"), None);

        // The budget is shared by all sheets, and no cell ends up in a wrong column without it.
        let mut left = 5;
        let far = r#"<row><c r="C1"><v>8</v></c></row>"#.repeat(9);
        assert_eq!(
            parse_xlsx_sheet(&far, &[], &mut left),
            [["", "", "8"], ["", "", "8"]]
        );
        assert_eq!(left, 0);
        assert!(parse_xlsx_sheet(&far, &[], &mut left).is_empty());
    }

    #[test]
    fn word_tab_stops_and_text_box_fallbacks_add_no_text() {
        let text = |xml: &str| docx_text(xml, &HashMap::new()).unwrap();
        assert_eq!(
            text(
                r#"<w:p><w:t>Dear all,</w:t></w:p>
                <w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/><w:tab w:val="right" w:pos="9360"/></w:tabs></w:pPr>
                <w:r><w:t>Total</w:t><w:tab/><w:t>9</w:t></w:r></w:p>"#
            ),
            "Dear all,\nTotal\t9"
        );
        let text_box = "<w:txbxContent><w:p><w:t>Draft</w:t></w:p></w:txbxContent>";
        assert_eq!(
            text(&format!(
                "<w:p><mc:AlternateContent><mc:Choice>{text_box}</mc:Choice>\
                 <mc:Fallback>{text_box}</mc:Fallback></mc:AlternateContent><w:t>Report</w:t></w:p>"
            )),
            "Draft\nReport"
        );
        assert_eq!(
            text(
                r#"<w:p><w:t>Done </w:t><mc:AlternateContent>
                <mc:Choice Requires="w16se"><w16se:symEx w16se:char="2705"/></mc:Choice>
                <mc:Fallback><w:t>✅</w:t></mc:Fallback></mc:AlternateContent></w:p>"#
            ),
            "Done ✅"
        );
        for unread in [
            r#"<dgm:relIds r:dm="rId1"/>"#,
            r#"<w:t xml:space="preserve"> </w:t>"#,
            "<w:t>&#160;</w:t>",
        ] {
            assert_eq!(
                text(&format!(
                    "<w:p><mc:AlternateContent><mc:Choice>{unread}</mc:Choice>\
                     <mc:Fallback>{text_box}{text_box}</mc:Fallback></mc:AlternateContent></w:p>"
                )),
                "Draft\nDraft",
                "{unread}"
            );
        }
    }

    #[test]
    fn empty_word_tables_do_not_consume_the_document_budget() {
        let blank = "<w:tbl><w:tr><w:tc/><w:tc><w:p><w:t>  </w:t></w:p></w:tc></w:tr></w:tbl>";
        assert_eq!(docx_text(blank, &HashMap::new()).unwrap(), "");
        let row = r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="63"/></w:tcPr><w:p/></w:tc></w:tr>"#;
        let xml = format!(
            "<w:tbl>{}</w:tbl><w:p><w:t>FINAL</w:t></w:p>",
            row.repeat(2700)
        );
        assert_eq!(docx_text(&xml, &HashMap::new()).unwrap(), "FINAL");
    }

    #[test]
    fn odt_table_keeps_title_description_and_spaces() {
        let xml = r#"<table:table><table:title>Prices</table:title><table:desc>Per cup</table:desc>
            <table:table-row><table:table-cell><text:p>a<text:s text:c="3"/>b</text:p></table:table-cell>
            <table:table-cell><text:p><text:s text:c="2"/>c</text:p></table:table-cell></table:table-row></table:table>"#;
        assert_eq!(odt_text(xml), "Prices\nPer cup\na   b\t  c");
    }

    fn odt_text(xml: &str) -> String {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("indent.odt");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file("content.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
        extract_document(&path).unwrap().text
    }

    #[test]
    fn odt_keeps_annotations_out_of_sentences_in_document_order() {
        let text = odt_text(
            r#"<office:document-content>
            <office:styles><text:p>Hidden</text:p></office:styles>
            <office:body><office:text>
                <text:h>Summary</text:h>
                <text:p>Revenue was <text:span>not</text:span><text:s/>down<office:annotation><dc:creator>Ada</dc:creator><text:p>Check this</text:p></office:annotation> in <text:span>March</text:span>.</text:p>
                <text:list>
                  <text:list-item><text:p>First risk</text:p></text:list-item>
                  <text:list-item><text:p>Second risk</text:p></text:list-item>
                </text:list>
                <text:h>Costs</text:h>
                <table:table><table:table-row>
                  <table:table-cell><text:p>Desk</text:p></table:table-cell>
                  <table:table-cell><text:p>40</text:p></table:table-cell>
                </table:table-row></table:table>
                <text:p>Closing note</text:p>
            </office:text></office:body>
        </office:document-content>"#,
        );
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "Summary",
                "Revenue was not down in March.",
                "Ada",
                "Check this",
                "First risk",
                "Second risk",
                "Costs",
                "Desk\t40",
                "Closing note"
            ]
        );
    }

    #[test]
    fn odt_preserves_explicit_indents_after_leading_breaks() {
        let text = odt_text(
            r#"<office:body>
            <text:p><text:line-break/>
              first</text:p>
            <text:p><text:span><text:line-break/> <text:line-break/> </text:span> <text:s text:c="2"/>second<text:line-break/> third</text:p>
            <text:p><text:line-break/><text:tab/>A &amp; B</text:p>
            <text:p>On <text:date>Monday</text:date>.</text:p>
            <text:p>Desk <text:s text:c="3"/>40<text:s/><text:span> EUR</text:span><text:s text:c="2"/></text:p>
            <text:p>a<text:s text:c="0"/>b<text:s text:c="x"/>c</text:p>
            <text:p>a<text:s text:c="999999999999"/>b</text:p>
        </office:body>"#,
        );
        assert_eq!(
            text,
            format!(
                "first\n  second\n third\n\tA & B\nOn Monday.\nDesk    40  EUR\nab c\na{}b",
                " ".repeat(1000)
            )
        );
    }

    #[test]
    fn csv_detects_unquoted_header_separators_only() {
        for (input, expected) in [
            (
                "\u{feff},\"\"\r\n;;\n\"Preis, netto\";Menge\r\n1,5;2",
                "| Preis, netto | Menge |",
            ),
            (
                "Produkt;Preis;Notiz\nKaffee;4,50;\"heiß; frisch\"",
                "| Kaffee | 4,50 | heiß; frisch |",
            ),
            ("Name,\"a;b;c\"\nx;y,2", "| x;y | 2 |"),
            ("\n\"Na\"\"me;x\"\na;b", "| a;b |"),
            ("A\"x,y,z\",B;C;D", "| A\"x | y | z\" | B;C;D |"),
            ("A;B;C,\"D,E,F", "| A;B;C | \"D | E | F |"),
            (" ;;\r\nName,Role\r\n;;,;", "| ;; | ; |"),
        ] {
            assert!(
                extract_delimited_markdown(input, ',').contains(expected),
                "{input}"
            );
        }
        assert!(extract_delimited_markdown("a;b\tc", '\t').contains("| a;b | c |"));
    }

    #[test]
    fn escape_markdown_table_pipes_csv_xlsx_and_docx_headings() {
        assert_eq!(escape_markdown_table_pipes("a|b"), r"a\|b");
        assert_eq!(escape_markdown_table_pipes(r"a\|b"), r"a\\\|b");
        assert_eq!(escape_markdown_table_pipes(r"a\\|b"), r"a\\\\\|b");
        assert_eq!(
            escape_markdown_table_pipes(r"C:\temp\file\"),
            r"C:\temp\file\"
        );

        let dir = tempfile::tempdir().unwrap();
        // CSV preview with pipes, backslashes before pipes, and embedded newlines
        let csv_path = dir.path().join("pipes.csv");
        std::fs::write(
            &csv_path,
            "\u{FEFF}Col,Val\n\"a|b\",\"c\\|d\"\n\"x\\\\|y\",\"line1\r\nline2\t3\"\n",
        )
        .unwrap();
        let csv_doc = extract_document(&csv_path).unwrap();
        assert_eq!(csv_doc.format, "csv");
        assert!(csv_doc.text.contains(r"| a\|b | c\\\|d |"));
        assert!(csv_doc.text.contains(r"| x\\\\\|y | line1 line2 3 |"));

        // XLSX with multiline/tabbed cell + backslash-pipe
        let xlsx_path = dir.path().join("cells.xlsx");
        {
            use std::io::Write;
            let file = std::fs::File::create(&xlsx_path).unwrap();
            let mut z = zip::ZipWriter::new(file);
            z.start_file(
                "xl/sharedStrings.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            z.write_all(
                b"<sst><si><t>Name</t></si><si><t>Notes</t></si><si><t>Ada</t></si><si><t>Line1\r\nLine2\tCol\\|Pipe</t></si></sst>",
            )
            .unwrap();
            z.start_file(
                "xl/worksheets/sheet1.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            z.write_all(
                b"<worksheet><sheetData><row><c t=\"s\"><v>0</v></c><c t=\"s\"><v>1</v></c></row><row><c t=\"s\"><v>2</v></c><c t=\"s\"><v>3</v></c></row><row><c r=\"C3\"><v>7</v></c></row></sheetData></worksheet>",
            )
            .unwrap();
            z.finish().unwrap();
        }
        let xlsx_doc = extract_document(&xlsx_path).unwrap();
        assert!(
            xlsx_doc
                .text
                .contains("| Name | Notes |  |\n| --- | --- | --- |")
        );
        assert!(xlsx_doc.text.contains("|  |  | 7 |"));
        assert!(xlsx_doc.text.contains(r"| Ada | Line1 Line2 Col\\\|Pipe |"));

        // DOCX with intro paragraph + Heading1 + Heading2
        let docx_path = dir.path().join("headings.docx");
        {
            use std::io::Write;
            let file = std::fs::File::create(&docx_path).unwrap();
            let mut z = zip::ZipWriter::new(file);
            z.start_file("word/styles.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(
                br#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/></w:style></w:styles>"#,
            )
            .unwrap();
            z.start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            z.write_all(
                br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Intro</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Opening</w:t></w:r></w:p><w:p><w:r><w:t>Details</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>Next</w:t></w:r></w:p></w:body></w:document>"#,
            )
            .unwrap();
            z.finish().unwrap();
        }
        let docx_doc = extract_document(&docx_path).unwrap();
        assert_eq!(docx_doc.text, "Intro\n# Opening\nDetails\n## Next");
    }

    #[test]
    fn rtf_rows_preserve_empty_columns_and_normalize_cell_content() {
        let rtf = br"{\rtf1\ansi
\trowd\cellx1800\cellx3600\pard\intbl\cell Price\cell\row
\trowd\cellx1800\cellx3600\pard\intbl 2\cell\line 10\cell\trowd\row
\trowd\cellx1800\cellx3600\pard\intbl 2\line 10\cell 20\cell\row
\trowd\cellx1800\cellx3600\pard\intbl 3\tab 15\cell 30\cell\row
\pard Total\tab 60\par}";
        assert_eq!(
            extract_rtf(rtf),
            "\tPrice\n2\t10\n2 10\t20\n3 15\t30\nTotal\t60"
        );
        let padded = format!(
            r"{{\rtf1 Before\par\trowd Qty{}\cell 10\cell}}",
            " ".repeat(100_000)
        );
        assert_eq!(extract_rtf(padded.as_bytes()), "Before\nQty\t10");
    }

    #[test]
    fn extract_rtf_decodes_code_pages_fonts_mbcs_and_special_words() {
        let cases: &[(&[u8], &str)] = &[
            (
                br#"{\rtf1\ansi\ansicpg1252 \'93Don\'92t\'94 \'96 5 \'80, caf\'e9}"#,
                "“Don’t” – 5 €, café",
            ),
            (
                br#"{\rtf1\ansi\ansicpg1251 \'cf\'f0\'e8\'e2\'e5\'f2}"#,
                "Привет",
            ),
            (
                br#"{\rtf1\ansi\ansicpg936 Hi \'c4\'e3\'ba\'c3, ok}"#,
                "Hi 你好, ok",
            ),
            // Shift_JIS: second byte of ア is ASCII 'A'
            (br#"{\rtf1\ansi\ansicpg932 \'83A\'83\'43}"#, "アイ"),
            (br#"{\rtf1\ansi\ansicpg932 \'83\\\'81\{\'81\} \\ \{\}}"#, "ソ＋± \\ {}"),
            (br#"{\rtf1\ansi{\fonttbl{\f0\fcharset0 Arial;}{\f1\fcharset134 SimSun;}{\f2\fcharset128 MS Gothic;}}{\f1 \'c4}ABC \f1\'c4\f2 ABC \'c4\plain ABC}"#, "�ABC �ABC ﾄABC"),
            (br#"{\rtf1\ansi\deff0{\fonttbl{\f0\fcharset134 SimSun;}}\'c4\f0\'e3 \'c4\plain\'e3 {\f0\'c4}\'e3}"#, "你 你 你"),
            (br#"{\rtf1\ansi\ansicpg1252{\fonttbl{\f0\cpg1251 Arial;}{\f1\fcharset1\cpg1253 Arial;}{\f2\fcharset204\cpg1252 Arial;}{\f3{\*\fontemb\ftruetype{\*\fontfile\cpg1251 a.ttf}}Arial;}}\f0 \'cf\'f0 \f1 \'e1 \f2 \'cf\'f0 \f3 \'e9}"#, "Пр α Пр é"),
            // Font charset overrides document code page inside group and until \plain
            (
                br#"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fswiss\fcharset0 Arial;}{\f1\fnil\fcharset134 SimSun;}}\f0 caf\'e9 {\f1 \'c4\'e3}\'e9 \f1\'ba\'c3\plain \'e9}"#,
                "café 你é 好é",
            ),
            // Symbol font (\fcharset2) bullet does not swallow following ASCII text
            (
                br#"{\rtf1\ansi\ansicpg936\deff0{\fonttbl\f0\fnil\fcharset134 SimSun;\f1\ftech\fcharset2 Symbol;}{\f1 \'b7}One \'c4\'e3}"#,
                "·One 你",
            ),
            // Incomplete lead byte before \par emits U+FFFD without corrupting next paragraph
            (br#"{\rtf1\ansi\ansicpg936 a\'c4\par b}"#, "a\u{FFFD}\nb"),
            // Special control words and escaped symbols
            (
                br#"{\rtf1\ansi \ldblquote Don\rquote t\rdblquote  \endash  10\~km\emdash\lquote x\rquote \bullet  e\_mail}"#,
                "“Don’t” – 10\u{00a0}km—‘x’• e\u{2011}mail",
            ),
        ];

        for (raw, expected) in cases {
            assert_eq!(extract_rtf(raw), *expected);
        }

        let dir = tempfile::tempdir().unwrap();
        let rtf_path = dir.path().join("sample.rtf");
        std::fs::write(&rtf_path, br#"{\rtf1\ansi\ansicpg936 \'c4\'e3\'ba\'c3}"#).unwrap();
        let doc = extract_document(&rtf_path).unwrap();
        assert_eq!(doc.format, "rtf");
        assert_eq!(doc.text, "你好");
    }

    #[test]
    fn sanitize_svg_hardens_smil_tags_and_dotted_namespace_prefixes() {
        for tag in [
            "animate",
            "animateColor",
            "animateMotion",
            "animateTransform",
            "set",
            "discard",
            "svg.1:animateTransform",
            "ns.v2:discard",
        ] {
            let input = format!(
                r##"<svg><{tag} attributeName="href" to="#target" /><rect width="10" height="10"/></svg>"##
            );
            assert!(
                !validate_sanitized_svg(&input),
                "validate_sanitized_svg must reject SMIL tag `{tag}`"
            );
            let sanitized = sanitize_svg(&input).unwrap();
            let lower = sanitized.to_ascii_lowercase();
            assert!(
                !lower.contains(&tag.to_ascii_lowercase()),
                "sanitize_svg must strip SMIL tag `{tag}`, got: {sanitized}"
            );
            assert!(lower.contains("<rect"));
        }
    }
}
