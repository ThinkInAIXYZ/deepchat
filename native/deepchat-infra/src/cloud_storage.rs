use futures_util::TryStreamExt;
use opendal::layers::{RetryLayer, TimeoutLayer};
use opendal::{Operator, services};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "provider", rename_all = "camelCase")]
pub enum CloudSyncConfig {
    Webdav {
        url: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        folder: String,
    },
    S3 {
        endpoint: String,
        bucket: String,
        #[serde(default)]
        region: String,
        #[serde(rename = "accessKeyId")]
        access_key_id: String,
        #[serde(rename = "secretAccessKey")]
        secret_access_key: String,
        #[serde(default)]
        prefix: String,
    },
    /// Local filesystem operator used in smoke/unit tests and local-folder sync targets.
    Fs {
        root: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncBackupInfo {
    pub file_name: String,
    pub created_at: u64,
    pub size: u64,
}

fn to_opendal_root(folder: &str) -> String {
    let trimmed = folder.trim_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("/{trimmed}")
    }
}

pub fn build_operator(config: &CloudSyncConfig) -> Result<Operator, String> {
    let base_op = match config {
        CloudSyncConfig::Webdav {
            url,
            username,
            password,
            folder,
        } => {
            let mut builder = services::Webdav::default()
                .endpoint(url.trim_end_matches('/'))
                .root(&to_opendal_root(folder));
            if !username.is_empty() {
                builder = builder.username(username).password(password);
            }
            Operator::new(builder)
                .map_err(|e| format!("failed to construct WebDAV operator: {e}"))?
        }
        CloudSyncConfig::S3 {
            endpoint,
            bucket,
            region,
            access_key_id,
            secret_access_key,
            prefix,
        } => {
            let eff_region = if region.trim().is_empty() {
                "auto"
            } else {
                region.trim()
            };
            let builder = services::S3::default()
                .endpoint(endpoint)
                .bucket(bucket)
                .region(eff_region)
                .access_key_id(access_key_id)
                .secret_access_key(secret_access_key)
                .root(&to_opendal_root(prefix));
            Operator::new(builder)
                .map_err(|e| format!("failed to construct S3 operator: {e}"))?
        }
        CloudSyncConfig::Fs { root } => {
            let builder = services::Fs::default().root(root);
            Operator::new(builder)
                .map_err(|e| format!("failed to construct FS operator: {e}"))?
        }
    };

    let op = base_op
        .layer(
            TimeoutLayer::new()
                .with_timeout(Duration::from_secs(30))
                .with_io_timeout(Duration::from_secs(30)),
        )
        .layer(RetryLayer::new().with_max_times(3).with_jitter());

    Ok(op)
}

pub async fn test_connection(config: &CloudSyncConfig) -> Result<(), String> {
    let op = build_operator(config)?;
    if matches!(config, CloudSyncConfig::Webdav { .. }) {
        op.create_dir("/")
            .await
            .map_err(|e| format!("WebDAV create_dir failed: {e}"))?;
    }
    let mut lister = op
        .lister_with("/")
        .limit(1)
        .await
        .map_err(|e| format!("cloud list failed: {e}"))?;
    let _ = lister
        .try_next()
        .await
        .map_err(|e| format!("cloud list next failed: {e}"))?;
    Ok(())
}

pub async fn upload_backup(
    config: &CloudSyncConfig,
    local_zip_path: &str,
    file_name: &str,
) -> Result<(), String> {
    let op = build_operator(config)?;
    let mut file = tokio::fs::File::open(local_zip_path)
        .await
        .map_err(|e| format!("failed to open backup zip {local_zip_path}: {e}"))?;
    let mut writer = op
        .writer_with(file_name)
        .content_type("application/zip")
        .await
        .map_err(|e| format!("failed to open remote writer for {file_name}: {e}"))?;

    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| format!("failed reading local backup: {e}"))?;
        if n == 0 {
            break;
        }
        writer
            .write(buf[..n].to_vec())
            .await
            .map_err(|e| format!("failed uploading backup chunk: {e}"))?;
    }
    writer
        .close()
        .await
        .map_err(|e| format!("failed finalizing remote upload: {e}"))?;
    Ok(())
}

fn parse_backup_file_name(key: &str) -> Option<(String, u64)> {
    let file_name = key.rsplit('/').next()?;
    let stripped = file_name.strip_prefix("backup-")?.strip_suffix(".zip")?;
    if stripped.is_empty() || !stripped.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ts = stripped.parse::<u64>().ok()?;
    Some((file_name.to_string(), ts))
}

pub async fn list_remote_backups(config: &CloudSyncConfig) -> Result<Vec<SyncBackupInfo>, String> {
    let op = build_operator(config)?;
    let recursive = matches!(config, CloudSyncConfig::S3 { .. });
    let mut lister = op
        .lister_with("/")
        .recursive(recursive)
        .await
        .map_err(|e| format!("failed listing remote backups: {e}"))?;

    let mut backups = Vec::new();
    while let Some(entry) = lister
        .try_next()
        .await
        .map_err(|e| format!("failed iterating remote backups: {e}"))?
    {
        if let Some((file_name, created_at)) = parse_backup_file_name(entry.path()) {
            let meta = entry.metadata();
            let size = if meta.content_length() > 0 {
                meta.content_length()
            } else {
                op.stat(entry.path())
                    .await
                    .map(|m| m.content_length())
                    .unwrap_or(0)
            };
            backups.push(SyncBackupInfo {
                file_name,
                created_at,
                size,
            });
        }
    }
    backups.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(backups)
}

pub async fn download_latest(
    config: &CloudSyncConfig,
    target_dir: &str,
) -> Result<Option<String>, String> {
    let backups = list_remote_backups(config).await?;
    let Some(latest) = backups.first() else {
        return Ok(None);
    };
    tokio::fs::create_dir_all(target_dir)
        .await
        .map_err(|e| format!("failed to create target dir: {e}"))?;
    let target_path = Path::new(target_dir).join(&latest.file_name);
    let op = build_operator(config)?;
    let data = op
        .read(&latest.file_name)
        .await
        .map_err(|e| format!("failed reading remote backup {}: {e}", latest.file_name))?;
    let mut out = tokio::fs::File::create(&target_path)
        .await
        .map_err(|e| format!("failed creating local target {}: {e}", target_path.display()))?;
    out.write_all(&data.to_bytes())
        .await
        .map_err(|e| format!("failed writing downloaded backup: {e}"))?;
    out.flush()
        .await
        .map_err(|e| format!("failed flushing downloaded backup: {e}"))?;
    Ok(Some(latest.file_name.clone()))
}

pub async fn handle_rpc(method: &str, params: &Value) -> Result<Value, String> {
    let config_val = params
        .get("config")
        .ok_or_else(|| format!("{method} requires config"))?;
    let config: CloudSyncConfig =
        serde_json::from_value(config_val.clone()).map_err(|e| format!("invalid cloud config: {e}"))?;

    match method {
        "cloudStorage.testConnection" => {
            test_connection(&config).await?;
            Ok(json!({ "ok": true }))
        }
        "cloudStorage.uploadBackup" => {
            let local_zip_path = params
                .get("localZipPath")
                .and_then(Value::as_str)
                .ok_or_else(|| "cloudStorage.uploadBackup requires localZipPath".to_string())?;
            let file_name = params
                .get("fileName")
                .and_then(Value::as_str)
                .ok_or_else(|| "cloudStorage.uploadBackup requires fileName".to_string())?;
            upload_backup(&config, local_zip_path, file_name).await?;
            Ok(json!({ "ok": true }))
        }
        "cloudStorage.listRemoteBackups" => {
            let backups = list_remote_backups(&config).await?;
            Ok(json!({ "backups": backups }))
        }
        "cloudStorage.downloadLatest" => {
            let target_dir = params
                .get("targetDir")
                .and_then(Value::as_str)
                .ok_or_else(|| "cloudStorage.downloadLatest requires targetDir".to_string())?;
            let file_name = download_latest(&config, target_dir).await?;
            Ok(json!({ "fileName": file_name }))
        }
        _ => Err(format!("unsupported cloudStorage method: {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opendal_round_trip_upload_list_download_smoke() {
        let remote = tempfile::tempdir().unwrap();
        let local = tempfile::tempdir().unwrap();
        let download_dir = tempfile::tempdir().unwrap();

        let cfg = CloudSyncConfig::Fs {
            root: remote.path().to_string_lossy().into_owned(),
        };
        test_connection(&cfg).await.unwrap();

        let zip1 = local.path().join("backup-1000.zip");
        let zip2 = local.path().join("backup-2000.zip");
        std::fs::write(&zip1, b"deepchat-opendal-smoke-v1").unwrap();
        std::fs::write(&zip2, b"deepchat-opendal-smoke-v2").unwrap();

        upload_backup(&cfg, zip1.to_str().unwrap(), "backup-1000.zip")
            .await
            .unwrap();
        upload_backup(&cfg, zip2.to_str().unwrap(), "backup-2000.zip")
            .await
            .unwrap();

        let list = list_remote_backups(&cfg).await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].file_name, "backup-2000.zip");
        assert_eq!(list[0].created_at, 2000);
        assert_eq!(list[1].file_name, "backup-1000.zip");

        let downloaded = download_latest(&cfg, download_dir.path().to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(downloaded.as_deref(), Some("backup-2000.zip"));
        assert_eq!(
            std::fs::read(download_dir.path().join("backup-2000.zip")).unwrap(),
            b"deepchat-opendal-smoke-v2"
        );
    }
}
