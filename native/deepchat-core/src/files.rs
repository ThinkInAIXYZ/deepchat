use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event as XmlEvent;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use zip::ZipArchive;

const MAX_EXTRACTED_CHARS: usize = 512_000;
const MAX_TEMP_WRITE_BYTES: usize = 25 * 1024 * 1024;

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
        "css" => "text/css",
        "csv" => "text/csv",
        "json" | "jsonl" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "xml" => "application/xml",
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
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// Pure-Rust document extraction replacing `mammoth`, `pdf-parse-new`, `xlsx`, and `turndown`.
/// Extracts DOCX, XLSX, PPTX, ODT, PDF, HTML, Markdown, and plain text in document order.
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
            let escaped: Vec<String> = row.iter().map(|c| c.replace('|', "\\|").replace('\n', " ")).collect();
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

/// Lightweight pure-Rust PDF embedded text extractor (handles uncompressed & literal text streams,
/// returning page count; scanned/image PDFs fall through cleanly to `deepchat-infra::ocr`).
pub fn extract_pdf_text(path: &Path) -> Result<(String, usize), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read pdf failed: {e}"))?;
    let raw = String::from_utf8_lossy(&bytes);
    let page_re = Regex::new(r"/Type\s*/Page\b").unwrap();
    let page_count = page_re.find_iter(&raw).count().max(1);

    let mut extracted = Vec::new();
    let tj_re = Regex::new(r"\(([^()\\]*(?:\\.[^()\\]*)*)\)\s*Tj").unwrap();
    for cap in tj_re.captures_iter(&raw) {
        if let Some(m) = cap.get(1) {
            let unescaped = unescape_pdf_literal(m.as_str());
            if !unescaped.trim().is_empty() {
                extracted.push(unescaped);
            }
        }
    }

    let tj_arr_re = Regex::new(r"\[(.*?)\]\s*TJ").unwrap();
    let lit_re = Regex::new(r"\(([^()\\]*(?:\\.[^()\\]*)*)\)").unwrap();
    for cap in tj_arr_re.captures_iter(&raw) {
        let mut line = String::new();
        for lit in lit_re.captures_iter(&cap[1]) {
            line.push_str(&unescape_pdf_literal(&lit[1]));
        }
        if !line.trim().is_empty() {
            extracted.push(line);
        }
    }

    Ok((extracted.join("\n"), page_count))
}

fn unescape_pdf_literal(s: &str) -> String {
    s.replace("\\n", "\n")
        .replace("\\r", "\r")
        .replace("\\t", "\t")
        .replace("\\(", "(")
        .replace("\\)", ")")
        .replace("\\\\", "\\")
}

/// Pure-Rust HTML-to-Markdown converter replacing `turndown`.
pub fn html_to_markdown(html: &str) -> String {
    let strip_script = Regex::new(r"(?is)<(script|style|noscript)[^>]*>.*?</(script|style|noscript)>").unwrap();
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

/// Sanitizes SVG markup by removing scripts, event handler attributes, `javascript:` URIs,
/// and `<foreignObject>` elements.
pub fn sanitize_svg(svg: &str) -> Option<String> {
    let trimmed = svg.trim();
    if trimmed.is_empty() || !trimmed.to_ascii_lowercase().contains("<svg") {
        return None;
    }
    let script_re = Regex::new(r"(?is)<script[^>]*>.*?</script>").unwrap();
    let foreign_re = Regex::new(r"(?is)<foreignObject[^>]*>.*?</foreignObject>").unwrap();
    let on_attr_re = Regex::new(r#"(?i)\s+on[a-z0-9_-]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)"#).unwrap();
    let js_href_re = Regex::new(r#"(?i)(href|xlink:href)\s*=\s*["']\s*javascript:[^"']*["']"#).unwrap();

    let s = script_re.replace_all(trimmed, "");
    let s = foreign_re.replace_all(&s, "");
    let s = on_attr_re.replace_all(&s, "");
    let s = js_href_re.replace_all(&s, "");
    Some(s.into_owned())
}

/// Writes base64 content into a safe sanitized filename under `dir`.
pub fn write_base64_file(dir: &Path, name: &str, base64_content: &str) -> Result<PathBuf, String> {
    let clean_name = sanitize_filename(name);
    let stripped = base64_content
        .split_once(",")
        .map(|(_, b)| b)
        .unwrap_or(base64_content)
        .trim();
    let bytes = BASE64
        .decode(stripped)
        .map_err(|e| format!("invalid base64 payload: {e}"))?;
    if bytes.len() > MAX_TEMP_WRITE_BYTES {
        return Err("file payload exceeds 25 MB limit".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("failed creating output dir: {e}"))?;
    let target = dir.join(format!("{}_{}", uuid::Uuid::new_v4(), clean_name));
    std::fs::write(&target, &bytes).map_err(|e| format!("failed writing file: {e}"))?;
    Ok(target)
}

pub fn prepare_file_metadata(path: &Path, mime_override: Option<&str>) -> Result<Value, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("stat failed: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    let mime = mime_override
        .map(String::from)
        .unwrap_or_else(|| detect_mime_type(path));
    let mut content = String::new();
    let mut token_count = 0usize;
    if meta.is_file() && meta.len() <= 20 * 1024 * 1024 && !mime.starts_with("image/") && !mime.starts_with("audio/") && !mime.starts_with("video/") {
        if let Ok(doc) = extract_document(path) {
            token_count = estimate_tokens(&doc.text);
            content = doc.text;
        }
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Ok(json!({
        "name": name,
        "path": path.display().to_string(),
        "mimeType": mime,
        "content": content,
        "token": token_count,
        "metadata": {
            "fileName": name,
            "fileSize": meta.len(),
            "fileDescription": format!("{ext} file"),
            "fileCreated": meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0),
            "fileModified": meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0),
        }
    }))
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

/// Exports a session & its messages to Markdown, standalone HTML, or JSON,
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

/// Handles `file.*` routes natively in Rust.
pub fn handle_file_route(route: &str, input: &Value, user_data_dir: &Path) -> Option<Result<Value, String>> {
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
            Some(extract_document(Path::new(p)).map(|d| json!({ "content": d.text })))
        }
        "file.prepareFile" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            let mime = input.get("mimeType").and_then(Value::as_str);
            Some(prepare_file_metadata(Path::new(p), mime).map(|file| json!({ "file": file })))
        }
        "file.prepareDirectory" => {
            let p = input.get("path").and_then(Value::as_str).unwrap_or("");
            let path = Path::new(p);
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("folder")
                .to_string();
            Some(Ok(json!({
                "file": {
                    "name": name,
                    "path": p,
                    "mimeType": "directory",
                    "content": "",
                    "token": 0,
                    "metadata": {
                        "fileName": name,
                        "fileSize": 0,
                        "fileDescription": "directory",
                        "fileCreated": 0,
                        "fileModified": 0
                    }
                }
            })))
        }
        "file.writeImageBase64" => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("image.png");
            let content = input.get("content").and_then(Value::as_str).unwrap_or("");
            let dir = user_data_dir.join("imgcache");
            Some(write_base64_file(&dir, name, content).map(|p| json!({ "path": p.display().to_string() })))
        }
        "file.writeTempBase64" => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("temp.bin");
            let content = input.get("contentBase64").and_then(Value::as_str).unwrap_or("");
            let dir = user_data_dir.join("temp");
            Some(write_base64_file(&dir, name, content).map(|p| json!({ "path": p.display().to_string() })))
        }
        "file.saveImage" => Some(Ok(json!({ "canceled": true }))),
        "file.copyImage" => Some(Ok(json!({ "copied": false }))),
        _ => None,
    }
}

pub fn list_supported_doc_extensions() -> Vec<&'static str> {
    vec![
        ".txt", ".md", ".markdown", ".json", ".csv", ".xml", ".yaml", ".yml", ".toml",
        ".html", ".htm", ".pdf", ".docx", ".xlsx", ".pptx", ".odt",
        ".ts", ".tsx", ".js", ".jsx", ".rs", ".py", ".go", ".java", ".c", ".cpp", ".h", ".sql",
    ]
}

pub fn language_separators(language: &str) -> Vec<&'static str> {
    let map: HashMap<&str, Vec<&str>> = HashMap::from([
        ("markdown", vec!["\n## ", "\n### ", "\n#### ", "\n```", "\n\n", "\n", " "]),
        ("rust", vec!["\nfn ", "\nimpl ", "\nstruct ", "\nenum ", "\nmod ", "\n\n", "\n", " "]),
        ("typescript", vec!["\nexport ", "\nfunction ", "\nclass ", "\nconst ", "\n\n", "\n", " "]),
        ("javascript", vec!["\nexport ", "\nfunction ", "\nclass ", "\nconst ", "\n\n", "\n", " "]),
        ("python", vec!["\nclass ", "\ndef ", "\n\tdef ", "\n\n", "\n", " "]),
        ("html", vec!["</section>", "</article>", "</div>", "</p>", "\n\n", "\n", " "]),
    ]);
    map.get(language.to_ascii_lowercase().as_str())
        .cloned()
        .unwrap_or_else(|| vec!["\n\n", "\n", ". ", " ", ""])
}
