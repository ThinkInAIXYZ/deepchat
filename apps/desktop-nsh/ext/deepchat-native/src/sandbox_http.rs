use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use rand::RngCore;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread;

#[derive(Debug, Clone)]
enum SandboxContent {
    Html(String),
    Directory(PathBuf),
    Binary {
        bytes: Vec<u8>,
        content_type: String,
        filename: String,
    },
}

#[derive(Debug, Clone)]
struct SandboxViewEntry {
    token: String,
    content: SandboxContent,
    csp: String,
}

#[derive(Debug, Clone)]
pub struct SandboxHttpServer {
    origin: String,
    views: Arc<RwLock<HashMap<String, SandboxViewEntry>>>,
}

const DEFAULT_CSP: &str = "default-src 'self' 'unsafe-inline' data: blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

const SENSITIVE_WORKSPACE_PATTERNS: &[&str] =
    &[".env", ".pem", ".key", "credentials", "secret", "password"];

fn is_sensitive_workspace_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/").to_ascii_lowercase();
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == ".env.example" {
        return false;
    }
    if let Some(parent) = trimmed.strip_suffix("/.env.example")
        && !SENSITIVE_WORKSPACE_PATTERNS
            .iter()
            .any(|p| parent.contains(p))
    {
        return false;
    }
    SENSITIVE_WORKSPACE_PATTERNS
        .iter()
        .any(|p| trimmed.contains(p))
}

impl SandboxHttpServer {
    pub fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("failed to bind loopback sandbox HTTP server: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let views: Arc<RwLock<HashMap<String, SandboxViewEntry>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let thread_views = Arc::clone(&views);

        thread::Builder::new()
            .name("deepchat-sandbox-http".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let views_ref = Arc::clone(&thread_views);
                    thread::spawn(move || {
                        let _ = handle_connection(stream, &views_ref);
                    });
                }
            })
            .map_err(|e| format!("failed to spawn sandbox HTTP thread: {e}"))?;

        Ok(Self { origin, views })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn register_view(
        &self,
        view_id: String,
        mode: &str,
        content_or_dir: String,
        csp: Option<String>,
    ) -> Result<Value, String> {
        let mut token_bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut token_bytes);
        let token = hex_encode(&token_bytes);
        let (content, entry_filename) = match mode {
            "dir" | "directory" => {
                let canon = fs::canonicalize(&content_or_dir)
                    .map_err(|e| format!("invalid sandbox root dir: {e}"))?;
                (SandboxContent::Directory(canon), "index.html")
            }
            "pdf" => {
                let bytes = BASE64
                    .decode(content_or_dir.trim())
                    .map_err(|e| format!("invalid base64 PDF payload: {e}"))?;
                (
                    SandboxContent::Binary {
                        bytes,
                        content_type: "application/pdf".to_string(),
                        filename: "document.pdf".to_string(),
                    },
                    "document.pdf",
                )
            }
            _ => (SandboxContent::Html(content_or_dir), "index.html"),
        };
        let entry = SandboxViewEntry {
            token: token.clone(),
            content,
            csp: csp.unwrap_or_else(|| DEFAULT_CSP.to_string()),
        };
        self.views
            .write()
            .map_err(|_| "sandbox lock poisoned".to_string())?
            .insert(view_id.clone(), entry);

        let url = format!(
            "{}/view/{}/{}/{}",
            self.origin, view_id, token, entry_filename
        );
        Ok(json!({
            "origin": self.origin,
            "url": url,
            "token": token
        }))
    }

    pub fn unregister_view(&self, view_id: &str) -> Result<(), String> {
        self.views
            .write()
            .map_err(|_| "sandbox lock poisoned".to_string())?
            .remove(view_id);
        Ok(())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn mime_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    csp: &str,
    body: &[u8],
) -> std::io::Result<()> {
    write_http_response_with_headers(stream, status, content_type, csp, "", body.len(), body)
}

fn write_http_response_with_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    csp: &str,
    extra_headers: &str,
    content_length: usize,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {content_length}\r\n\
         Content-Security-Policy: {csp}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\n\
         {extra_headers}\
         Connection: close\r\n\r\n"
    );
    stream.write_all(header.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn parse_single_byte_range(header_val: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_str, end_str) = spec.split_once('-')?;
    if start_str.is_empty() {
        let suffix: usize = end_str.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: usize = start_str.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_str.trim().is_empty() {
        total - 1
    } else {
        end_str.trim().parse::<usize>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn handle_connection(
    mut stream: TcpStream,
    views: &Arc<RwLock<HashMap<String, SandboxViewEntry>>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("range")
        {
            range_header = Some(val.trim().to_string());
        }
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 || (parts[0] != "GET" && parts[0] != "HEAD") {
        return write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            DEFAULT_CSP,
            b"Method Not Allowed",
        );
    }

    let raw_path = parts[1].split('?').next().unwrap_or("/");
    if raw_path.contains("..") || raw_path.contains('\\') || raw_path.contains('\0') {
        return write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            DEFAULT_CSP,
            b"Forbidden",
        );
    }

    // Expected: /view/<viewId>/<token>/<relPath...>
    let segs: Vec<&str> = raw_path.trim_start_matches('/').split('/').collect();
    if segs.len() < 4 || segs[0] != "view" {
        return write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            DEFAULT_CSP,
            b"Forbidden",
        );
    }
    let view_id = segs[1];
    let token = segs[2];
    let rel_path = segs[3..].join("/");

    let entry = {
        let guard = match views.read() {
            Ok(g) => g,
            Err(_) => {
                return write_http_response(
                    &mut stream,
                    "500 Internal Server Error",
                    "text/plain",
                    DEFAULT_CSP,
                    b"Internal Error",
                );
            }
        };
        guard.get(view_id).cloned()
    };

    let Some(entry) = entry else {
        return write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            DEFAULT_CSP,
            b"Not Found",
        );
    };

    if entry.token != token {
        return write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            DEFAULT_CSP,
            b"Invalid token",
        );
    }

    let is_head = parts[0] == "HEAD";
    match entry.content {
        SandboxContent::Html(html) => {
            if rel_path != "index.html" && !rel_path.is_empty() {
                return write_http_response(
                    &mut stream,
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    &entry.csp,
                    b"Not Found",
                );
            }
            let bytes = html.as_bytes();
            let body = if is_head { &[][..] } else { bytes };
            write_http_response_with_headers(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &entry.csp,
                "",
                bytes.len(),
                body,
            )
        }
        SandboxContent::Binary {
            bytes,
            content_type,
            filename,
        } => {
            if rel_path != filename && !rel_path.is_empty() {
                return write_http_response(
                    &mut stream,
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    &entry.csp,
                    b"Not Found",
                );
            }
            let total = bytes.len();
            if let Some(ref rh) = range_header
                && let Some((start, end)) = parse_single_byte_range(rh, total)
            {
                let slice = &bytes[start..=end];
                let extra = format!(
                    "Accept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Disposition: inline\r\n"
                );
                let body = if is_head { &[][..] } else { slice };
                return write_http_response_with_headers(
                    &mut stream,
                    "206 Partial Content",
                    &content_type,
                    &entry.csp,
                    &extra,
                    slice.len(),
                    body,
                );
            }
            let extra = "Accept-Ranges: bytes\r\nContent-Disposition: inline\r\n";
            let body = if is_head { &[][..] } else { &bytes[..] };
            write_http_response_with_headers(
                &mut stream,
                "200 OK",
                &content_type,
                &entry.csp,
                extra,
                total,
                body,
            )
        }
        SandboxContent::Directory(root) => {
            if is_sensitive_workspace_path(&rel_path) {
                return write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain; charset=utf-8",
                    &entry.csp,
                    b"Sensitive file access blocked",
                );
            }
            let joined = root.join(Path::new(&rel_path));
            let canon = match fs::canonicalize(&joined) {
                Ok(p) => p,
                Err(_) => {
                    return write_http_response(
                        &mut stream,
                        "404 Not Found",
                        "text/plain; charset=utf-8",
                        &entry.csp,
                        b"Not Found",
                    );
                }
            };
            if !canon.starts_with(&root) || !canon.is_file() {
                return write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain; charset=utf-8",
                    &entry.csp,
                    b"Path escape rejected",
                );
            }
            let canon_rel = canon
                .strip_prefix(&root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| rel_path.clone());
            if is_sensitive_workspace_path(&canon_rel) {
                return write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain; charset=utf-8",
                    &entry.csp,
                    b"Sensitive file access blocked",
                );
            }
            let data = match fs::read(&canon) {
                Ok(d) => d,
                Err(_) => {
                    return write_http_response(
                        &mut stream,
                        "404 Not Found",
                        "text/plain; charset=utf-8",
                        &entry.csp,
                        b"Not Found",
                    );
                }
            };
            let body = if is_head { &[][..] } else { &data[..] };
            write_http_response_with_headers(
                &mut stream,
                "200 OK",
                mime_for_path(&rel_path),
                &entry.csp,
                "",
                data.len(),
                body,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn http_get(url: &str) -> String {
        let stripped = url.strip_prefix("http://").unwrap();
        let (host, path) = stripped.split_once('/').unwrap();
        let mut stream = TcpStream::connect(host).unwrap();
        let req = format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        resp
    }

    #[test]
    fn serves_registered_html_with_token_and_rejects_bad_token_and_traversal() {
        let server = SandboxHttpServer::start().unwrap();
        let reg = server
            .register_view("mcp-1".into(), "html", "<h1>MCP App</h1>".into(), None)
            .unwrap();
        let url = reg["url"].as_str().unwrap();

        let ok = http_get(url);
        assert!(ok.starts_with("HTTP/1.1 200 OK"));
        assert!(ok.contains("Content-Security-Policy:"));
        assert!(ok.contains("<h1>MCP App</h1>"));

        let bad_token_url = format!("{}/view/mcp-1/wrongtoken/index.html", server.origin());
        assert!(http_get(&bad_token_url).starts_with("HTTP/1.1 403 Forbidden"));

        let traversal_url = format!("{}/view/mcp-1/../../etc/passwd", server.origin());
        assert!(http_get(&traversal_url).starts_with("HTTP/1.1 403 Forbidden"));

        server.unregister_view("mcp-1").unwrap();
        assert!(http_get(url).starts_with("HTTP/1.1 404 Not Found"));
    }

    #[test]
    fn serves_registered_pdf_binary_with_ranges_and_token_guard() {
        let server = SandboxHttpServer::start().unwrap();
        let pdf_bytes = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
        let reg = server
            .register_view("pdf-1".into(), "pdf", BASE64.encode(pdf_bytes), None)
            .unwrap();
        let url = reg["url"].as_str().unwrap();
        assert!(url.ends_with("/document.pdf"));

        let ok = http_get(url);
        assert!(ok.starts_with("HTTP/1.1 200 OK"));
        assert!(ok.contains("Content-Type: application/pdf"));
        assert!(ok.contains("Accept-Ranges: bytes"));
        assert!(ok.contains("%PDF-1.4"));

        // Verify Range 206 support for WebKit PDFKit
        let stripped = url.strip_prefix("http://").unwrap();
        let (host, path) = stripped.split_once('/').unwrap();
        let mut stream = TcpStream::connect(host).unwrap();
        let req = format!(
            "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-7\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut partial = String::new();
        stream.read_to_string(&mut partial).unwrap();
        assert!(partial.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(partial.contains("Content-Range: bytes 0-7/"));
        assert!(partial.ends_with("%PDF-1.4"));

        let bad_token = format!("{}/view/pdf-1/wrong/document.pdf", server.origin());
        assert!(http_get(&bad_token).starts_with("HTTP/1.1 403 Forbidden"));
    }

    #[test]
    fn directory_sandbox_blocks_sensitive_files_and_allows_env_example() {
        let dir = std::env::temp_dir().join(format!(
            "deepchat-sandbox-sec-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("tls")).unwrap();
        fs::write(dir.join("index.html"), "<h1>Safe</h1>").unwrap();
        fs::write(dir.join(".env"), "TOKEN=secret").unwrap();
        fs::write(dir.join(".env.example"), "TOKEN=example").unwrap();
        fs::write(dir.join("tls/server.pem"), "PRIVATE").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join(".env"), dir.join("public.txt")).unwrap();

        let server = SandboxHttpServer::start().unwrap();
        let reg = server
            .register_view(
                "dir-1".into(),
                "dir",
                dir.to_string_lossy().into_owned(),
                None,
            )
            .unwrap();
        let token = reg["token"].as_str().unwrap();

        let ok_html = http_get(&format!(
            "{}/view/dir-1/{token}/index.html",
            server.origin()
        ));
        assert!(ok_html.starts_with("HTTP/1.1 200 OK"));

        let ok_example = http_get(&format!(
            "{}/view/dir-1/{token}/.env.example",
            server.origin()
        ));
        assert!(ok_example.starts_with("HTTP/1.1 200 OK"));

        let blocked_env = http_get(&format!("{}/view/dir-1/{token}/.env", server.origin()));
        assert!(blocked_env.starts_with("HTTP/1.1 403 Forbidden"));

        let blocked_pem = http_get(&format!(
            "{}/view/dir-1/{token}/tls/server.pem",
            server.origin()
        ));
        assert!(blocked_pem.starts_with("HTTP/1.1 403 Forbidden"));

        #[cfg(unix)]
        {
            let blocked_sym = http_get(&format!(
                "{}/view/dir-1/{token}/public.txt",
                server.origin()
            ));
            assert!(blocked_sym.starts_with("HTTP/1.1 403 Forbidden"));
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
