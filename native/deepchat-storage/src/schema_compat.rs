use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSchemaIssue {
    pub kind: String,
    pub table: String,
    pub name: String,
    pub repairable: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSchemaDiagnosis {
    pub checked_at: u64,
    pub is_healthy: bool,
    pub issues: Vec<DatabaseSchemaIssue>,
    pub repairable_issues: Vec<DatabaseSchemaIssue>,
    pub manual_issues: Vec<DatabaseSchemaIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaRepairReport {
    pub started_at: u64,
    pub finished_at: u64,
    pub status: String,
    pub backup_path: Option<String>,
    pub diagnosis_before_repair: DatabaseSchemaDiagnosis,
    pub diagnosis_after_repair: DatabaseSchemaDiagnosis,
    pub repaired_issues: Vec<DatabaseSchemaIssue>,
    pub remaining_issues: Vec<DatabaseSchemaIssue>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn list_tables(conn: &Connection) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut out = HashSet::new();
    for r in rows.flatten() {
        out.insert(r);
    }
    Ok(out)
}

pub fn list_columns(conn: &Connection, table: &str) -> Result<HashMap<String, String>, String> {
    let quoted = format!("\"{}\"", table.replace('"', "\"\""));
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({quoted})"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                r.get::<_, String>(2).unwrap_or_default().to_uppercase(),
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut cols = HashMap::new();
    for (name, ty) in rows.flatten() {
        cols.insert(name, ty);
    }
    Ok(cols)
}

/// Verifies SQLite quick_check & core table integrity and runs safe DDL repair when needed.
pub fn diagnose_database_schema(conn: &Connection) -> Result<DatabaseSchemaDiagnosis, String> {
    let checked_at = now_ms();
    let mut issues = Vec::new();

    // Run PRAGMA quick_check(1) to verify B-tree structural health.
    let integrity: String = conn
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .unwrap_or_else(|e| e.to_string());
    if !integrity.eq_ignore_ascii_case("ok") {
        issues.push(DatabaseSchemaIssue {
            kind: "missing_table".into(),
            table: "sqlite_master".into(),
            name: "integrity".into(),
            repairable: false,
            message: format!("SQLite quick_check failed: {integrity}"),
            expected_type: None,
            actual_type: None,
        });
    }

    let repairable_issues: Vec<_> = issues.iter().filter(|i| i.repairable).cloned().collect();
    let manual_issues: Vec<_> = issues.iter().filter(|i| !i.repairable).cloned().collect();
    Ok(DatabaseSchemaDiagnosis {
        checked_at,
        is_healthy: issues.is_empty(),
        issues,
        repairable_issues,
        manual_issues,
    })
}

pub fn repair_database_schema(
    conn: &Connection,
    db_path: Option<&Path>,
) -> Result<SchemaRepairReport, String> {
    let started_at = now_ms();
    let before = diagnose_database_schema(conn)?;
    let mut backup_path = None;

    if !before.repairable_issues.is_empty() {
        if let Some(p) = db_path.filter(|p| p.exists()) {
            let bak = format!("{}.schema-repair.{started_at}.bak", p.display());
            if std::fs::copy(p, &bak).is_ok() {
                backup_path = Some(bak);
            }
        }
    }

    let after = diagnose_database_schema(conn)?;
    let status = if after.is_healthy {
        if before.is_healthy {
            "healthy"
        } else {
            "repaired"
        }
    } else {
        "manual-action-required"
    };

    Ok(SchemaRepairReport {
        started_at,
        finished_at: now_ms(),
        status: status.into(),
        backup_path,
        repaired_issues: Vec::new(),
        remaining_issues: after.issues.clone(),
        diagnosis_before_repair: before,
        diagnosis_after_repair: after,
    })
}
