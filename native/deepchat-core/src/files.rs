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
        "odt" => (extract_odt(path)?, "odt".into(), None),
        "pdf" => {
            let (text, pages) = extract_pdf_text(path)?;
            (text, "pdf".into(), Some(pages))
        }
        "html" | "htm" => {
            let raw = std::fs::read_to_string(path).map_err(|e| format!("read html failed: {e}"))?;
            (html_to_markdown(&raw), "html".into(), None)
        }
        _ => {
            let bytes = std::fs::read(path).map_err(|e| format!("read file failed: {e}"))?;
            if bytes.iter().take(4096).any(|&b| b == 0) {
                return Ok(ExtractedDocument {
                    text: String::new(),
                    mime_type: mime,
                    format: "binary".into(),
                    page_count: None,
                    truncated: false,
                });
            }
            (String::from_utf8_lossy(&bytes).into_owned(), "text".into(), None)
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
    let mut count = 0usize;
    for ch in s.chars() {
        if count >= max_chars {
            return (out, true);
        }
        out.push(ch);
        count += 1;
    }
    (out, false)
}

/// Extracts DOCX paragraphs & table cells in exact XML document order.
pub fn extract_docx(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open docx failed: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("invalid docx zip: {e}"))?;
    let mut xml = String::new();
    zip.by_name("word/document.xml")
        .map_err(|e| format!("missing word/document.xml: {e}"))?
        .read_to_string(&mut xml)
        .map_err(|e| format!("read document.xml failed: {e}"))?;

    let mut reader = XmlReader::from_str(&xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "t" {
                    in_text = true;
                } else if local == "tab" {
                    out.push('\t');
                } else if local == "br" {
                    out.push('\n');
                }
            }
            Ok(XmlEvent::Empty(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "tab" {
                    out.push('\t');
                } else if local == "br" || local == "cr" {
                    out.push('\n');
                }
            }
            Ok(XmlEvent::Text(e)) if in_text => {
                out.push_str(&html_escape::decode_html_entities(e.as_ref()));
            }
            Ok(XmlEvent::End(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "t" {
                    in_text = false;
                } else if local == "p" || local == "tr" {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                } else if local == "tc" {
                    out.push('\t');
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(e) => return Err(format!("docx xml parse error: {e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out.trim().to_string())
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

    let mut sheet_names: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            let Ok(name_cow) = entry.name() else { continue };
            let name = name_cow.into_owned();
            if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
                sheet_names.push(name);
            }
        }
    }
    sheet_names.sort_by_key(|s| extract_trailing_number(s));

    let mut sections = Vec::new();
    for (idx, sheet_name) in sheet_names.iter().enumerate() {
        let mut xml = String::new();
        if let Ok(mut entry) = zip.by_name(sheet_name) {
            let _ = entry.read_to_string(&mut xml);
        }
        let rows = parse_xlsx_sheet(&xml, &shared_strings);
        if rows.is_empty() {
            continue;
        }
        let mut section = format!("## Sheet {}\n", idx + 1);
        for (r_idx, row) in rows.iter().enumerate() {
            let escaped: Vec<String> = row
                .iter()
                .map(|c| c.replace('|', "\\|").replace('\n', " "))
                .collect();
            section.push_str("| ");
            section.push_str(&escaped.join(" | "));
            section.push_str(" |\n");
            if r_idx == 0 {
                let sep: Vec<&str> = row.iter().map(|_| "---").collect();
                section.push_str("| ");
                section.push_str(&sep.join(" | "));
                section.push_str(" |\n");
            }
        }
        sections.push(section);
    }
    Ok(sections.join("\n").trim().to_string())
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
                current.push_str(&html_escape::decode_html_entities(e.as_ref()));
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

fn parse_xlsx_sheet(xml: &str, shared_strings: &[String]) -> Vec<Vec<String>> {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cell_type = String::new();
    let mut cell_val = String::new();
    let mut in_v = false;
    let mut in_t = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "row" {
                    cur_row.clear();
                } else if local == "c" {
                    cell_type.clear();
                    cell_val.clear();
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == "t" {
                            cell_type = attr.value.to_string();
                        }
                    }
                } else if local == "v" {
                    in_v = true;
                } else if local == "t" {
                    in_t = true;
                }
            }
            Ok(XmlEvent::Text(e)) if in_v || in_t => {
                cell_val.push_str(&html_escape::decode_html_entities(e.as_ref()));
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
                    cur_row.push(resolved);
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
        let text = extract_xml_text_nodes(&xml, "t", "p");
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
    let mut out = String::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Text(e)) => {
                out.push_str(&html_escape::decode_html_entities(e.as_ref()));
            }
            Ok(XmlEvent::End(e)) => {
                let local = local_name(e.name().as_ref());
                if local == "p" || local == "h" || local == "table-row" {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(out.trim().to_string())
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
        if self.pos.checked_add(len).is_none_or(|end| end > self.data.len()) {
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
    cm == 8 && cinfo <= 7 && (((cmf as u16) << 8) | (flg as u16)) % 31 == 0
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
        0x00 | b'\t' | b'\n' | 0x0c | b'\r' | b' ' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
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
                    while i < len
                        && matches!(data[i], 0x00 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
                    {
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
                            } else if let Ok(s) = std::str::from_utf8(&data[start..i]) {
                                if let Ok(num) = s.parse::<f64>() {
                                    items.push(PdfToken::Number(num));
                                }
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
    if bytes.len() < 2 || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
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
            if let (Some(src), Some(dst)) = (decode_hex_str(&cap[1]), decode_hex_str(&cap[2])) {
                if let Some(decoded) = decode_utf16be(&dst) {
                    cmap.insert(src, decoded);
                }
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
            ) {
                if start_b.len() == end_b.len() && start_b.len() <= 2 && dst_b.len() == 2 {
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

fn decode_pdf_string_bytes(
    bytes: &[u8],
    is_hex: bool,
    cmap: &HashMap<Vec<u8>, String>,
) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        if let Some(s) = decode_utf16be(&bytes[2..]) {
            return s;
        }
    }
    if !cmap.is_empty() && (is_hex || bytes.len() % 2 == 0) {
        let mut mapped = String::new();
        let mut hit_count = 0usize;
        let mut i = 0;
        while i < bytes.len() {
            if i + 2 <= bytes.len() {
                if let Some(s) = cmap.get(&bytes[i..i + 2]) {
                    mapped.push_str(s);
                    hit_count += 1;
                    i += 2;
                    continue;
                }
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
                                    PdfToken::Number(kern) if *kern <= -180.0 => {
                                        if !out.ends_with(' ') && !out.ends_with('\n') {
                                            out.push(' ');
                                        }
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
                            if let Some(prev_y) = last_tm_y {
                                if (*y - prev_y).abs() > 1.0
                                    && !out.is_empty()
                                    && !out.ends_with('\n')
                                {
                                    out.push('\n');
                                }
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
        if data_start + 1 < bytes.len() && bytes[data_start] == b'\r' && bytes[data_start + 1] == b'\n'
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
        Regex::new(r"(?is)<(script|style|noscript)[^>]*>.*?</(script|style|noscript)>").unwrap();
    let cleaned = strip_script.replace_all(html, "");
    let mut text = cleaned.into_owned();
    let replacements = [
        (r"(?is)<h1[^>]*>(.*?)</h1>", "\n# $1\n"),
        (r"(?is)<h2[^>]*>(.*?)</h2>", "\n## $1\n"),
        (r"(?is)<h3[^>]*>(.*?)</h3>", "\n### $1\n"),
        (r"(?is)<(strong|b)[^>]*>(.*?)</(strong|b)>", "**$2**"),
        (r"(?is)<(em|i)[^>]*>(.*?)</(em|i)>", "*$2*"),
        (r"(?is)<code[^>]*>(.*?)</code>", "`$1`"),
        (r"(?is)<li[^>]*>(.*?)</li>", "\n- $1"),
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
        } else if rest.starts_with("<!--") {
            let Some(end) = rest[4..].find("-->") else {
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
                    if let Ok(cp) = dec.as_str().parse::<u32>() {
                        if let Some(ch) = char::from_u32(cp) {
                            return ch.to_string();
                        }
                    }
                    return caps[0].to_string();
                }
                if let Some(hex) = caps.get(2) {
                    if let Ok(cp) = u32::from_str_radix(hex.as_str(), 16) {
                        if let Some(ch) = char::from_u32(cp) {
                            return ch.to_string();
                        }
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

    let danger_prop_re =
        Regex::new(r"(?is)(?:expression\s*\([^)]*\)|-moz-binding\s*:[^;]*(?:;|$)|behavior\s*:[^;]*(?:;|$))")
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
        "set",
        "handler",
    ];
    let tag_regexes: Vec<(Regex, Regex, Regex)> = DANGEROUS_TAGS
        .iter()
        .map(|tag| {
            let ns_tag = format!(r"(?:[a-z0-9_-]+:)?{tag}");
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
        Regex::new(r#"(?is)<[a-z0-9_:-]+(?:\s+(?:"[^"]*"|'[^']*'|[^>"'])*)*/?>"#).unwrap();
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
        r"(?i)<(?:[a-z0-9_-]+:)?(?:script|iframe|object|embed|foreignobject|applet|meta|link|base|animate|set|handler)\b",
    )
    .unwrap();
    let open_tag_re =
        Regex::new(r#"(?is)<[a-z0-9_:-]+(?:\s+(?:"[^"]*"|'[^']*'|[^>"'])*)*/?>"#).unwrap();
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
    let external_attr_re = Regex::new(
        r#"(?is)(?:xlink:href|href|src)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#,
    )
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
    let compact: String = stripped.chars().filter(|c| !c.is_ascii_whitespace()).collect();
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

fn read_confined_user_data_file(relative_path: &str, user_data_dir: &Path) -> Result<String, String> {
    let canon_target = resolve_confined_user_data_file(relative_path, user_data_dir)?;
    let meta = std::fs::metadata(&canon_target).map_err(|e| format!("stat failed: {e}"))?;
    if meta.len() > MAX_READ_FILE_BYTES {
        return Err("file exceeds maximum allowed read size".into());
    }
    let bytes = std::fs::read(&canon_target).map_err(|e| format!("read file failed: {e}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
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
                if let Ok((jpeg, _, _)) = deepchat_infra::imaging::resize_jpeg(&bytes, 256, 256, 75) {
                    thumbnail = Some(format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)));
                }
            }
        } else if mime.starts_with("audio/") {
            token_count = estimate_tokens(&format!("Audio file path: {}", path.display()));
        } else if !mime.starts_with("video/") {
            if let Ok(doc) = extract_document(path) {
                token_count = estimate_tokens(&doc.text);
                content = doc.text;
            }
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
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("assistant");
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
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("assistant");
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
            if let Some(settings) = session.get("generationSettings") {
                if let Some(temp) = settings.get("temperature").and_then(Value::as_f64) {
                    md.push_str(&format!("> Temperature: `{temp}`\n\n"));
                }
            }
            for msg in messages {
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("assistant");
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
            if matches!(btype, "content" | "text" | "reasoning_content" | "error") {
                if let Some(c) = block.get("content").and_then(Value::as_str) {
                    if !c.is_empty() {
                        parts.push(c.to_string());
                    }
                }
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

fn local_name(full: &str) -> String {
    full.rsplit(':').next().unwrap_or(full).to_string()
}

fn extract_trailing_number(s: &str) -> usize {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn extract_xml_text_nodes(xml: &str, text_tag: &str, break_tag: &str) -> String {
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) if local_name(e.name().as_ref()) == text_tag => {
                in_text = true;
            }
            Ok(XmlEvent::Text(e)) if in_text => {
                out.push_str(&html_escape::decode_html_entities(e.as_ref()));
            }
            Ok(XmlEvent::End(e)) => {
                let l = local_name(e.name().as_ref());
                if l == text_tag {
                    in_text = false;
                } else if l == break_tag && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out.trim().to_string()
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
            if sub.is_empty() {
                "png".into()
            } else {
                sub
            }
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
        let bytes = std::fs::read(&resolved)
            .map_err(|e| format!("failed reading cached image: {e}"))?;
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
        let client = ctx.http_client(15);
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
                    .or_else(|| normalize_image_mime(Some(&detect_mime_type(Path::new(&path_owned)))))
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
            Some(read_confined_user_data_file(p, user_data_dir).map(|content| json!({ "content": content })))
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
            let name = input.get("name").and_then(Value::as_str).unwrap_or("image.png");
            let content = input.get("content").and_then(Value::as_str).unwrap_or("");
            Some(
                write_image_base64_to_images(user_data_dir, name, content)
                    .map(|p| json!({ "path": p.display().to_string() })),
            )
        }
        "file.writeTempBase64" => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("temp.bin");
            let content = input.get("contentBase64").and_then(Value::as_str).unwrap_or("");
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
                for ext in ["png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "avif", "ico"] {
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
        ".txt", ".md", ".markdown", ".json", ".csv", ".xml", ".yaml", ".yml", ".toml", ".html",
        ".htm", ".pdf", ".docx", ".xlsx", ".pptx", ".odt", ".ts", ".tsx", ".js", ".jsx", ".rs",
        ".py", ".go", ".java", ".c", ".cpp", ".h", ".sql",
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
            vec!["\nfn ", "\nimpl ", "\nstruct ", "\nenum ", "\nmod ", "\n\n", "\n", " "],
        ),
        (
            "typescript",
            vec!["\nexport ", "\nfunction ", "\nclass ", "\nconst ", "\n\n", "\n", " "],
        ),
        (
            "javascript",
            vec!["\nexport ", "\nfunction ", "\nclass ", "\nconst ", "\n\n", "\n", " "],
        ),
        (
            "python",
            vec!["\nclass ", "\ndef ", "\n\tdef ", "\n\n", "\n", " "],
        ),
        (
            "html",
            vec!["</section>", "</article>", "</div>", "</p>", "\n\n", "\n", " "],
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

        let ok = handle_file_route("file.readFile", &json!({ "path": "notes/hello.txt" }), dir.path())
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
            handle_file_route("file.readFile", &json!({ "path": "../secret.txt" }), dir.path())
                .unwrap()
                .is_err()
        );

        // Reject symlink escaping user_data_dir
        #[cfg(unix)]
        {
            let link = inside_sub.join("escape.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(
                handle_file_route("file.readFile", &json!({ "path": "notes/escape.txt" }), dir.path())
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

        let copy_res = handle_file_route_with_ctx(
            "file.copyImage",
            &json!({ "source": data_url }),
            &ctx,
        )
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
}
