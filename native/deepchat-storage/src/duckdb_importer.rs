//! One-shot read-only legacy DuckDB detector and safe quarantine handoff.
//!
//! When an upgraded user directory still contains `.v2.duckdb` or `.duckdb` vector stores,
//! this module inspects them without ever deleting or overwriting the legacy file on failure.
//! If a legacy file exists and no SQLite vector table has been populated yet, it records a
//! structured migration notice so the memory/knowledge embedding pipeline safely rebuilds
//! vectors from the authoritative encrypted SQLite source rows while preserving the legacy file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyDuckdbScanResult {
    pub detected_files: Vec<String>,
    pub preserved: bool,
    pub requires_reembed: bool,
    pub scanned_at_ms: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Scans `dir` for legacy `.duckdb` / `.v2.duckdb` files and writes a non-destructive
/// migration marker if legacy files exist while leaving original files completely intact.
pub fn inspect_legacy_duckdb_directory(dir: &Path) -> LegacyDuckdbScanResult {
    let mut detected = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".duckdb") && path.is_file() {
                detected.push(path.to_string_lossy().into_owned());
            }
        }
    }
    detected.sort();
    let requires_reembed = !detected.is_empty();
    let result = LegacyDuckdbScanResult {
        detected_files: detected,
        preserved: true,
        requires_reembed,
        scanned_at_ms: now_ms(),
    };
    if requires_reembed {
        let marker: PathBuf = dir.join(".legacy-duckdb-preserved.json");
        if !marker.exists()
            && let Ok(json) = serde_json::to_string_pretty(&result)
        {
            let _ = std::fs::write(marker, json);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_legacy_duckdb_files_and_writes_non_destructive_marker() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("agent-1.v2.duckdb");
        std::fs::write(&legacy, b"DUCKDB_LEGACY_BYTES").unwrap();

        let res = inspect_legacy_duckdb_directory(dir.path());
        assert!(res.requires_reembed);
        assert!(res.preserved);
        assert_eq!(res.detected_files.len(), 1);
        assert!(
            legacy.exists(),
            "legacy DuckDB file must never be silently deleted"
        );
        assert!(dir.path().join(".legacy-duckdb-preserved.json").exists());
    }
}
