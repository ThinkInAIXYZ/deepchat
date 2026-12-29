use rusqlite::{Connection, params};

/// Escapes SQL LIKE wildcards (`\`, `%`, `_`) so literal substring queries never match unintended rows.
pub fn escape_like_pattern(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 8);
    for ch in query.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Builds a safe SQLite FTS5 `MATCH` expression supporting multi-term AND/OR queries
/// without allowing syntax injection via quotes, dashes, or operators.
pub fn build_fts5_match_query(raw: &str, match_all: bool) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| c == '"' || c == '\'' || c == '*'))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let joiner = if match_all { " AND " } else { " OR " };
    Some(tokens.join(joiner))
}

/// Checks whether a query contains CJK/non-ASCII characters or short punctuation
/// where SQLite's unicode61 FTS5 tokenizer benefits from a `LIKE ... ESCAPE '\'` fallback.
pub fn needs_substring_fallback(query: &str) -> bool {
    query
        .chars()
        .any(|c| !c.is_ascii_alphanumeric() && !c.is_whitespace())
}

/// Searches an FTS5 virtual table first, transparently falling back to escaped `LIKE`
/// substring search for CJK/path/code patterns when FTS5 returns zero hits.
pub fn search_text_with_fts_fallback(
    conn: &Connection,
    fts_table: &str,
    base_table: &str,
    id_column: &str,
    text_column: &str,
    query: &str,
    limit: usize,
) -> Result<(Vec<String>, &'static str), String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok((Vec::new(), "fts-only"));
    }

    if let Some(fts_expr) = build_fts5_match_query(trimmed, true) {
        let sql = format!(
            "SELECT {id_column} FROM {fts_table} WHERE {fts_table} MATCH ?1 ORDER BY bm25({fts_table}) LIMIT ?2"
        );
        if let Ok(mut stmt) = conn.prepare(&sql)
            && let Ok(rows) =
                stmt.query_map(params![fts_expr, limit as i64], |r| r.get::<_, String>(0))
        {
            let ids: Vec<String> = rows.flatten().collect();
            if !ids.is_empty() {
                return Ok((ids, "fts-only"));
            }
        }
    }

    // Escaped LIKE substring fallback (handles CJK substrings, file paths, symbols `%`, `_`).
    let escaped = format!("%{}%", escape_like_pattern(trimmed));
    let like_sql = format!(
        "SELECT {id_column} FROM {base_table} WHERE {text_column} LIKE ?1 ESCAPE '\\' LIMIT ?2"
    );
    let mut stmt = conn.prepare(&like_sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![escaped, limit as i64], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    Ok((rows.flatten().collect(), "like-fallback"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts5_and_escaped_like_fallback_handle_english_chinese_paths_and_wildcards() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE docs (id TEXT PRIMARY KEY, content TEXT NOT NULL);
             CREATE VIRTUAL TABLE docs_fts USING fts5(id UNINDEXED, content);
             INSERT INTO docs VALUES
               ('1', 'Rust SQLCipher unified storage engine'),
               ('2', '用户偏好深色主题和中文快捷键'),
               ('3', 'path/to/100%_coverage_report.ts');
             INSERT INTO docs_fts(id, content) SELECT id, content FROM docs;",
        )
        .unwrap();

        let (ids1, strat1) = search_text_with_fts_fallback(
            &conn,
            "docs_fts",
            "docs",
            "id",
            "content",
            "SQLCipher",
            10,
        )
        .unwrap();
        assert_eq!(ids1, vec!["1"]);
        assert_eq!(strat1, "fts-only");

        let (ids2, strat2) = search_text_with_fts_fallback(
            &conn,
            "docs_fts",
            "docs",
            "id",
            "content",
            "深色主题",
            10,
        )
        .unwrap();
        assert_eq!(ids2, vec!["2"]);
        assert_eq!(strat2, "like-fallback");

        // Wildcard `%` and `_` must be escaped so `100%_` does NOT match arbitrary rows
        let (ids3, _) =
            search_text_with_fts_fallback(&conn, "docs_fts", "docs", "id", "content", "100%_", 10)
                .unwrap();
        assert_eq!(ids3, vec!["3"]);
    }
}
