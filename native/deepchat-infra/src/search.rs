use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

const DEFAULT_EXCLUDES: &[&str] = &[
    ".git",
    "node_modules",
    ".DS_Store",
    "dist",
    "build",
    "out",
    ".turbo",
    ".next",
    ".nuxt",
    ".cache",
    "coverage",
];

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "icns", "tiff", "tif", "pdf", "zip", "tar",
    "gz", "7z", "rar", "xz", "bz2", "zst", "woff", "woff2", "ttf", "otf", "eot", "mp3", "mp4",
    "mov", "avi", "mkv", "wav", "flac", "ogg", "webm", "exe", "dll", "so", "dylib", "node", "wasm",
    "o", "a", "class", "jar", "pyc", "pyo", "db", "sqlite", "sqlite3", "duckdb",
];

const SENSITIVE_FILENAMES: &[&str] = &[
    ".env",
    ".env.local",
    ".env.production",
    ".env.development",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "credentials.json",
    "secrets.json",
];

const MAX_SCAN_ENTRIES: usize = 50_000;
const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchHit {
    pub path: String,
    pub score: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepHit {
    pub path: String,
    pub line_number: usize,
    pub snippet: String,
    pub score: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileNode {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
}

fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn is_excluded_rel(rel_posix: &str, extra_excludes: &[String]) -> bool {
    for seg in rel_posix.split('/') {
        if DEFAULT_EXCLUDES.contains(&seg) {
            return true;
        }
        if extra_excludes.iter().any(|e| e == seg) {
            return true;
        }
    }
    false
}

fn is_binary_or_sensitive(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();
    if SENSITIVE_FILENAMES.contains(&name.as_str())
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
    {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && BINARY_EXTENSIONS.contains(&ext.to_lowercase().as_str())
    {
        return true;
    }
    false
}

fn fuzzy_score(rel_posix: &str, query: &str) -> Option<i64> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(1);
    }
    let rel_lower = rel_posix.to_lowercase();
    let base_lower = rel_lower.rsplit('/').next().unwrap_or(&rel_lower);

    if rel_lower == q {
        return Some(1000);
    }
    if base_lower == q {
        return Some(900);
    }
    if base_lower.starts_with(&q) {
        return Some(800 - (base_lower.len() as i64).min(100));
    }
    if base_lower.contains(&q) {
        return Some(700 - (base_lower.len() as i64).min(100));
    }
    if rel_lower.contains(&q) {
        return Some(600 - (rel_lower.len() as i64).min(150));
    }

    // Subsequence fuzzy match across relative path
    let mut qi = q.chars().peekable();
    let mut consecutive = 0i64;
    let mut bonus = 0i64;
    let mut prev_matched = false;
    for ch in rel_lower.chars() {
        if let Some(&target) = qi.peek() {
            if ch == target {
                qi.next();
                if prev_matched {
                    consecutive += 1;
                    bonus += consecutive * 5;
                } else {
                    consecutive = 0;
                    bonus += 10;
                }
                prev_matched = true;
            } else {
                prev_matched = false;
            }
        } else {
            break;
        }
    }
    if qi.peek().is_none() {
        Some((200 + bonus - (rel_lower.len() as i64)).max(1))
    } else {
        None
    }
}

fn build_scope_matcher(path_scope: &[String]) -> Option<GlobSet> {
    if path_scope.is_empty() {
        return None;
    }
    let mut builder = GlobSetBuilder::new();
    let mut added = false;
    for raw in path_scope {
        let normalized = raw.trim().replace('\\', "/");
        let trimmed = normalized.trim_start_matches("./");
        if trimmed.is_empty() || trimmed == "." {
            continue;
        }
        let pattern = if trimmed.ends_with('/') {
            format!("{trimmed}**")
        } else if trimmed.contains('*') || trimmed.contains('?') || trimmed.contains('[') {
            trimmed.to_string()
        } else {
            format!("{trimmed}/**")
        };
        if let Ok(glob) = Glob::new(&pattern) {
            builder.add(glob);
            added = true;
        }
        if let Ok(exact) = Glob::new(trimmed) {
            builder.add(exact);
            added = true;
        }
    }
    if added { builder.build().ok() } else { None }
}

fn walk_workspace_files(root: &Path, extra_excludes: &[String]) -> Vec<String> {
    let mut files = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !DEFAULT_EXCLUDES.contains(&name.as_ref())
        })
        .build();

    let mut scanned = 0usize;
    for entry in walker.flatten() {
        scanned += 1;
        if scanned > MAX_SCAN_ENTRIES {
            break;
        }
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel_posix = to_posix(rel);
        if rel_posix.is_empty() || is_excluded_rel(&rel_posix, extra_excludes) {
            continue;
        }
        files.push(rel_posix);
    }
    files
}

pub fn find_files(
    workspace_root: &str,
    query: &str,
    path_scope: &[String],
    max_results: usize,
) -> Result<Vec<FileSearchHit>, String> {
    let root = Path::new(workspace_root);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let limit = max_results.clamp(1, 200);
    let scope = build_scope_matcher(path_scope);
    let files = walk_workspace_files(root, &[]);
    let mut hits: Vec<FileSearchHit> = Vec::new();

    for rel in files {
        if let Some(ref gs) = scope
            && !gs.is_match(&rel)
        {
            continue;
        }
        if let Some(score) = fuzzy_score(&rel, query) {
            hits.push(FileSearchHit { path: rel, score });
        }
    }

    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    hits.truncate(limit);
    Ok(hits)
}

pub fn glob_files(
    workspace_root: &str,
    pattern: &str,
    max_results: usize,
    page_index: usize,
) -> Result<Vec<FileSearchHit>, String> {
    let root = Path::new(workspace_root);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let limit = max_results.clamp(1, 1000);
    let normalized = {
        let trimmed = pattern.trim().replace('\\', "/");
        if trimmed.is_empty() || trimmed == "*" || trimmed == "**" || trimmed == "**/*" {
            "**/*".to_string()
        } else if trimmed.contains('/') {
            trimmed
        } else {
            format!("**/{trimmed}")
        }
    };
    let glob = GlobBuilder::new(&normalized)
        .case_insensitive(true)
        .literal_separator(false)
        .build()
        .map_err(|e| format!("invalid glob pattern: {e}"))?
        .compile_matcher();

    let mut files = walk_workspace_files(root, &[]);
    files.retain(|rel| normalized == "**/*" || glob.is_match(rel));
    files.sort();

    let start = page_index.saturating_mul(limit);
    if start >= files.len() {
        return Ok(Vec::new());
    }
    Ok(files
        .into_iter()
        .skip(start)
        .take(limit)
        .map(|path| FileSearchHit { path, score: 100 })
        .collect())
}

pub fn grep_files(
    workspace_root: &str,
    query: &str,
    path_scope: &[String],
    context_lines: usize,
    max_results: usize,
    mode: Option<&str>,
) -> Result<Vec<GrepHit>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err("Search query is required".into());
    }
    let root = Path::new(workspace_root);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let limit = max_results.clamp(1, 200);
    let ctx = context_lines.min(5);
    let scope = build_scope_matcher(path_scope);
    let is_regex = mode == Some("regex");
    let smart_case_insensitive = !trimmed.chars().any(|c| c.is_uppercase());
    let pattern_str = if is_regex {
        trimmed.to_string()
    } else {
        regex::escape(trimmed)
    };
    let re = RegexBuilder::new(&pattern_str)
        .case_insensitive(smart_case_insensitive)
        .build()
        .map_err(|e| format!("invalid grep pattern: {e}"))?;

    let files = walk_workspace_files(root, &[]);
    let mut dedup: HashMap<String, GrepHit> = HashMap::new();

    for rel in files {
        if let Some(ref gs) = scope
            && !gs.is_match(&rel)
        {
            continue;
        }
        let full = root.join(&rel);
        if is_binary_or_sensitive(&full) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&full) else {
            continue;
        };
        if meta.len() > MAX_GREP_FILE_BYTES {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&full) else {
            continue;
        };
        let lines: Vec<&str> = content.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            if re.is_match(line) {
                let start = idx.saturating_sub(ctx);
                let end = (idx + 1 + ctx).min(lines.len());
                let snippet = lines[start..end].join("\n").trim_end().to_string();
                let is_def = {
                    let lt = line.trim_start();
                    lt.starts_with("fn ")
                        || lt.starts_with("pub fn ")
                        || lt.starts_with("export ")
                        || lt.starts_with("function ")
                        || lt.starts_with("class ")
                        || lt.starts_with("struct ")
                        || lt.starts_with("enum ")
                        || lt.starts_with("interface ")
                        || lt.starts_with("type ")
                        || lt.starts_with("def ")
                };
                let score = (if is_def { 150 } else { 100 }) - (dedup.len() as i64).min(90);
                let key = format!("{rel}:{}:{snippet}", idx + 1);
                dedup.entry(key).or_insert(GrepHit {
                    path: rel.clone(),
                    line_number: idx + 1,
                    snippet,
                    score,
                });
                if dedup.len() >= limit * 2 {
                    break;
                }
            }
        }
        if dedup.len() >= limit * 2 {
            break;
        }
    }

    let mut out: Vec<GrepHit> = dedup.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line_number.cmp(&b.line_number))
    });
    out.truncate(limit);
    Ok(out)
}

/// Direct Rust implementation for the `workspace.searchFiles` route contract.
pub fn search_workspace_nodes(
    workspace_path: &str,
    query: &str,
) -> Result<Vec<WorkspaceFileNode>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let root = Path::new(workspace_path);
    if !root.is_dir() {
        return Ok(Vec::new());
    }

    let hits = if trimmed == "**/*" {
        glob_files(workspace_path, "**/*", 50, 0)?
    } else {
        find_files(workspace_path, trimmed, &[], 50)?
    };

    let mut nodes = Vec::new();
    for hit in hits {
        let full = root.join(&hit.path);
        if is_binary_or_sensitive(&full) {
            continue;
        }
        let name = full
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&hit.path)
            .to_string();
        nodes.push(WorkspaceFileNode {
            name,
            path: full.to_string_lossy().into_owned(),
            is_directory: false,
        });
    }
    Ok(nodes)
}

pub fn handle_rpc(method: &str, params: &Value) -> Result<Value, String> {
    let root = params
        .get("workspaceRoot")
        .or_else(|| params.get("workspacePath"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{method} requires workspaceRoot"))?;
    let path_scope: Vec<String> = params
        .get("pathScope")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    match method {
        "search.findFiles" => {
            let query = params.get("query").and_then(Value::as_str).unwrap_or("");
            let max_results = params
                .get("maxResults")
                .and_then(Value::as_u64)
                .unwrap_or(50) as usize;
            let hits = find_files(root, query, &path_scope, max_results)?;
            Ok(json!({ "hits": hits }))
        }
        "search.globFiles" => {
            let pattern = params
                .get("pattern")
                .and_then(Value::as_str)
                .unwrap_or("**/*");
            let max_results = params
                .get("maxResults")
                .and_then(Value::as_u64)
                .unwrap_or(50) as usize;
            let page_index = params.get("pageIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
            let hits = glob_files(root, pattern, max_results, page_index)?;
            Ok(json!({ "hits": hits }))
        }
        "search.grep" => {
            let query = params
                .get("query")
                .and_then(Value::as_str)
                .ok_or_else(|| "search.grep requires query".to_string())?;
            let context_lines = params
                .get("contextLines")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let max_results = params
                .get("maxResults")
                .and_then(Value::as_u64)
                .unwrap_or(100) as usize;
            let mode = params.get("mode").and_then(Value::as_str);
            let hits = grep_files(root, query, &path_scope, context_lines, max_results, mode)?;
            Ok(json!({ "hits": hits }))
        }
        _ => Err(format!("unsupported search method: {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_glob_and_grep_respect_excludes_and_ranking() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/pkg")).unwrap();
        std::fs::write(
            dir.path().join("src/helloWorld.ts"),
            "export function greetUser() {\n  return '你好 DeepChat'\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("node_modules/pkg/helloWorld.ts"),
            "export function greetUser() {}\n",
        )
        .unwrap();
        std::fs::write(dir.path().join(".env"), "SECRET=123").unwrap();

        let root = dir.path().to_str().unwrap();
        let found = find_files(root, "helloWorld", &[], 20).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "src/helloWorld.ts");

        let globbed = glob_files(root, "**/*.ts", 20, 0).unwrap();
        assert_eq!(globbed.len(), 1);

        let grepped = grep_files(root, "greetUser", &[], 1, 20, None).unwrap();
        assert_eq!(grepped.len(), 1);
        assert_eq!(grepped[0].line_number, 1);
        assert!(grepped[0].snippet.contains("你好 DeepChat"));

        // Workspace search excludes .env sensitive files
        let nodes = search_workspace_nodes(root, "**/*").unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "helloWorld.ts");
    }

    #[test]
    fn path_scope_normalizes_windows_separators_before_stripping_dot_prefix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("other")).unwrap();
        std::fs::write(
            dir.path().join("src/helloWorld.ts"),
            "export function greetUser() {}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("other/helloWorld.ts"),
            "export function greetUser() {}\n",
        )
        .unwrap();

        let root = dir.path().to_str().unwrap();

        let dir_hits = find_files(root, "helloWorld", &[r".\src".to_string()], 20).unwrap();
        assert_eq!(dir_hits.len(), 1);
        assert_eq!(dir_hits[0].path, "src/helloWorld.ts");

        let exact_hits = grep_files(
            root,
            "greetUser",
            &[r".\src\helloWorld.ts".to_string()],
            0,
            20,
            None,
        )
        .unwrap();
        assert_eq!(exact_hits.len(), 1);
        assert_eq!(exact_hits[0].path, "src/helloWorld.ts");

        let rel_exact_hits =
            find_files(root, "helloWorld", &[r"src\helloWorld.ts".to_string()], 20).unwrap();
        assert_eq!(rel_exact_hits.len(), 1);
        assert_eq!(rel_exact_hits[0].path, "src/helloWorld.ts");

        let dot_slash_hits = find_files(root, "helloWorld", &[r".\".to_string()], 20).unwrap();
        assert_eq!(dot_slash_hits.len(), 2);
    }
}
