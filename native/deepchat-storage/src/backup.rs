use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAX_BACKUP_ENTRIES: usize = 100_000;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

pub fn sanitize_entry_path(name: &str) -> Result<String, String> {
    let normalized = name.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains('\0')
        || normalized.contains(':')
    {
        return Err("sync.error.noValidBackup".into());
    }
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "..") {
        return Err("sync.error.noValidBackup".into());
    }
    Ok(parts.join("/"))
}

#[derive(Debug, Clone)]
pub enum BackupSource {
    Data(Vec<u8>),
    File(PathBuf),
}

#[derive(Debug, Clone)]
pub struct BackupEntrySpec {
    pub name: String,
    pub source: BackupSource,
}

/// Streams entries into a ZIP archive atomically (writes to `.tmp` then renames).
pub fn write_backup_archive(
    target_zip: &Path,
    entries: &[BackupEntrySpec],
) -> Result<(), String> {
    if entries.len() > MAX_BACKUP_ENTRIES {
        return Err("Backup contains too many entries".into());
    }
    if let Some(parent) = target_zip.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = PathBuf::from(format!("{}.tmp.{}", target_zip.display(), std::process::id()));
    let file = File::create(&tmp).map_err(|e| format!("failed creating backup zip: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }

    let mut writer = ZipWriter::new(file);
    let mut seen = HashSet::new();
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o600);

    let mut copy_buf = vec![0u8; 64 * 1024];
    for entry in entries {
        let clean_name = sanitize_entry_path(&entry.name)?;
        if !seen.insert(clean_name.clone()) {
            let _ = std::fs::remove_file(&tmp);
            return Err("Duplicate backup entry".into());
        }
        writer
            .start_file(&clean_name, opts)
            .map_err(|e| format!("failed starting zip entry {clean_name}: {e}"))?;
        match &entry.source {
            BackupSource::Data(bytes) => {
                writer
                    .write_all(bytes)
                    .map_err(|e| format!("failed writing zip entry {clean_name}: {e}"))?;
            }
            BackupSource::File(path) => {
                let mut src =
                    File::open(path).map_err(|e| format!("failed opening source {}: {e}", path.display()))?;
                loop {
                    let n = src.read(&mut copy_buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    writer
                        .write_all(&copy_buf[..n])
                        .map_err(|e| format!("failed streaming zip entry {clean_name}: {e}"))?;
                }
            }
        }
    }

    writer
        .finish()
        .map_err(|e| format!("failed finalizing backup zip: {e}"))?;

    std::fs::rename(&tmp, target_zip).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("failed committing backup zip: {e}")
    })?;
    Ok(())
}

/// Safely extracts a backup ZIP archive with strict traversal protection and CRC32 checks.
pub fn extract_backup_archive(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("failed opening backup zip: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|_| "sync.error.noValidBackup".to_string())?;
    if archive.len() > MAX_BACKUP_ENTRIES {
        return Err("sync.error.noValidBackup".into());
    }
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    let mut copy_buf = vec![0u8; 64 * 1024];

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|_| "sync.error.noValidBackup".to_string())?;
        let raw_name = entry
            .name()
            .map_err(|_| "sync.error.noValidBackup".to_string())?
            .into_owned();
        let clean = sanitize_entry_path(&raw_name)?;
        if !seen.insert(clean.clone()) {
            return Err("sync.error.noValidBackup".into());
        }
        let dest = target_dir.join(&clean);
        if entry.is_dir() || raw_name.ends_with('/') {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = File::create(&dest).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
        }
        loop {
            let n = entry.read(&mut copy_buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&copy_buf[..n]).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn read_backup_manifest(zip_path: &Path) -> Option<Value> {
    let file = File::open(zip_path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    if archive.len() > MAX_BACKUP_ENTRIES {
        return None;
    }
    let mut entry = archive.by_name("manifest.json").ok()?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).ok()?;
    let parsed: Value = serde_json::from_slice(&buf).ok()?;
    if parsed.is_object() {
        Some(parsed)
    } else {
        None
    }
}

pub fn handle_rpc(method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "backup.writeArchive" => {
            let target = params
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.writeArchive requires target".to_string())?;
            let raw_entries = params
                .get("entries")
                .and_then(Value::as_array)
                .ok_or_else(|| "backup.writeArchive requires entries".to_string())?;
            let mut entries = Vec::with_capacity(raw_entries.len());
            for item in raw_entries {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "backup entry missing name".to_string())?
                    .to_string();
                let source = if let Some(file_path) = item.get("file").and_then(Value::as_str) {
                    BackupSource::File(PathBuf::from(file_path))
                } else if let Some(b64) = item.get("dataBase64").and_then(Value::as_str) {
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .map_err(|e| e.to_string())?;
                    BackupSource::Data(bytes)
                } else {
                    return Err("backup entry requires file or dataBase64".into());
                };
                entries.push(BackupEntrySpec { name, source });
            }
            write_backup_archive(Path::new(target), &entries)?;
            Ok(json!({ "ok": true }))
        }
        "backup.extractArchive" => {
            let file = params
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.extractArchive requires file".to_string())?;
            let directory = params
                .get("directory")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.extractArchive requires directory".to_string())?;
            extract_backup_archive(Path::new(file), Path::new(directory))?;
            Ok(json!({ "ok": true }))
        }
        "backup.readManifest" => {
            let file = params
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.readManifest requires file".to_string())?;
            let manifest = read_backup_manifest(Path::new(file));
            Ok(json!({ "manifest": manifest }))
        }
        _ => Err(format!("unsupported backup method: {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_archive_roundtrip_and_traversal_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let src_file = dir.path().join("agent.db");
        std::fs::write(&src_file, b"SQLite format 3\0payload").unwrap();
        let zip_path = dir.path().join("backup-12345.zip");

        write_backup_archive(
            &zip_path,
            &[
                BackupEntrySpec {
                    name: "manifest.json".into(),
                    source: BackupSource::Data(br#"{"version":1,"app":"DeepChat"}"#.to_vec()),
                },
                BackupEntrySpec {
                    name: "app_db/agent.db".into(),
                    source: BackupSource::File(src_file),
                },
            ],
        )
        .unwrap();

        let manifest = read_backup_manifest(&zip_path).unwrap();
        assert_eq!(manifest["app"], "DeepChat");

        let out_dir = dir.path().join("extracted");
        extract_backup_archive(&zip_path, &out_dir).unwrap();
        assert_eq!(
            std::fs::read(out_dir.join("app_db/agent.db")).unwrap(),
            b"SQLite format 3\0payload"
        );

        assert!(sanitize_entry_path("../escape.txt").is_err());
        assert!(sanitize_entry_path("/etc/passwd").is_err());
    }
}
