use aes::Aes128;
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use std::fs;
use std::path::{Path, PathBuf};

type Aes128CbcDec = cbc::Decryptor<Aes128>;

/// Shared 4-byte envelope prefix for DeepChat NSH AES-256-GCM secret blobs.
pub const DCN1_MAGIC: &[u8; 4] = b"dcn1";
const OSCRYPT_SALT: &[u8] = b"saltysalt";
const OSCRYPT_IV: [u8; 16] = [b' '; 16];
const JOURNAL_FILE: &str = "nsh-secret-migration.journal.json";
const MASTER_KEY_FALLBACK_FILE: &str = ".nsh-master-key.sealed";
const KEYCHAIN_SERVICE: &str = "com.wefonk.deepchat.nsh";
const KEYCHAIN_ACCOUNT: &str = "master-key-v1";
const ELECTRON_KEYCHAIN_SERVICE: &str = "DeepChat Safe Storage";
const ELECTRON_KEYCHAIN_ACCOUNT: &str = "DeepChat";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationJournal {
    pub version: String,
    pub state: String,
    pub migrated_files: Vec<String>,
    pub backend: String,
    pub updated_at_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationStatus {
    pub version: String,
    pub backend: String,
    pub has_legacy_blobs: bool,
    pub legacy_blob_count: usize,
    pub migrated_blob_count: usize,
    pub pending_rollback: bool,
    #[serde(rename = "legacyCount")]
    pub legacy_count: usize,
    #[serde(rename = "migratedCount")]
    pub migrated_count: usize,
    #[serde(rename = "hasBackup")]
    pub has_backup: bool,
    #[serde(rename = "hasLegacyBlobs")]
    pub has_legacy_blobs_camel: bool,
    #[serde(rename = "pendingRollback")]
    pub pending_rollback_camel: bool,
}

pub fn encrypt_dcn1(key: &[u8; 32], plaintext: &str) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|e| format!("dcn1 encrypt failed: {e}"))?;
    let mut out = Vec::with_capacity(4 + 12 + ciphertext.len());
    out.extend_from_slice(DCN1_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub fn decrypt_dcn1(key: &[u8; 32], blob: &[u8]) -> Result<String, String> {
    if blob.len() < 4 + 12 + 16 {
        return Err("dcn1 blob is truncated".into());
    }
    if &blob[0..4] != DCN1_MAGIC {
        return Err("unsupported blob magic (expected dcn1)".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let nonce = Nonce::from_slice(&blob[4..16]);
    let plaintext = cipher
        .decrypt(nonce, &blob[16..])
        .map_err(|_| "dcn1 authentication failed".to_string())?;
    String::from_utf8(plaintext).map_err(|e| format!("invalid utf-8 secret: {e}"))
}

/// Decrypts Chromium / Electron `safeStorage` `v10` (macOS: 1003 iterations) or `v11` (Linux: 1 iteration)
/// OSCrypt AES-128-CBC ciphertext given the OS keyring password.
pub fn decrypt_electron_oscrypt(blob: &[u8], passphrase: &str, iterations: u32) -> Result<String, String> {
    if blob.len() < 3 + 16 {
        return Err("electron safeStorage ciphertext is too short".into());
    }
    let prefix = &blob[0..3];
    if prefix != b"v10" && prefix != b"v11" {
        return Err(format!("unsupported Electron safeStorage prefix: {:?}", prefix));
    }
    let mut derived = [0u8; 16];
    pbkdf2::<Hmac<Sha1>>(passphrase.as_bytes(), OSCRYPT_SALT, iterations, &mut derived)
        .map_err(|e| format!("pbkdf2 error: {e}"))?;
    let mut buf = blob[3..].to_vec();
    let pt = Aes128CbcDec::new(&derived.into(), &OSCRYPT_IV.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| "Electron safeStorage decryption failed (wrong key or corrupt payload)".to_string())?;
    String::from_utf8(pt.to_vec()).map_err(|e| format!("decrypted payload is not utf-8: {e}"))
}

pub fn is_legacy_electron_blob(raw: &[u8]) -> bool {
    raw.len() >= 19 && (&raw[0..3] == b"v10" || &raw[0..3] == b"v11")
}

pub fn is_dcn1_blob(raw: &[u8]) -> bool {
    raw.len() >= 32 && &raw[0..4] == DCN1_MAGIC
}

pub fn current_backend_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "keychain"
    }
    #[cfg(target_os = "windows")]
    {
        "dpapi"
    }
    #[cfg(target_os = "linux")]
    {
        "gnome_libsecret"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        "nsh-keyring"
    }
}

/// Loads or creates the 32-byte NSH profile master key.
/// On macOS uses `security` Keychain first; falls back to an owner-only (`0600`) file in `user_data`
/// when running headless CI/tests without interactive keychain access.
pub fn load_or_create_master_key(user_data: &Path) -> Result<([u8; 32], String), String> {
    if let Ok(env_key) = std::env::var("DEEPCHAT_TEST_MASTER_KEY") {
        let decoded = BASE64
            .decode(env_key.trim())
            .map_err(|e| format!("invalid DEEPCHAT_TEST_MASTER_KEY: {e}"))?;
        if decoded.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&decoded);
            return Ok((key, "nsh-keyring".to_string()));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if std::env::var("DEEPCHAT_DISABLE_OS_KEYCHAIN").ok().as_deref() != Some("1") {
            if let Some(key) = read_macos_keychain_master_key() {
                return Ok((key, "keychain".to_string()));
            }
            let mut fresh = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut fresh);
            if write_macos_keychain_master_key(&fresh).is_ok() {
                return Ok((fresh, "keychain".to_string()));
            }
        }
    }

    fs::create_dir_all(user_data).map_err(|e| e.to_string())?;
    let key_file = user_data.join(MASTER_KEY_FALLBACK_FILE);
    if key_file.exists() {
        let text = fs::read_to_string(&key_file).map_err(|e| e.to_string())?;
        let decoded = BASE64
            .decode(text.trim())
            .map_err(|e| format!("corrupt master key file: {e}"))?;
        if decoded.len() != 32 {
            return Err("invalid master key length".into());
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&decoded);
        return Ok((key, "nsh-keyring".to_string()));
    }

    let mut fresh = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut fresh);
    let encoded = BASE64.encode(fresh);
    fs::write(&key_file, encoded.as_bytes()).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600));
    }
    Ok((fresh, "nsh-keyring".to_string()))
}

#[cfg(target_os = "macos")]
fn read_macos_keychain_master_key() -> Option<[u8; 32]> {
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            KEYCHAIN_ACCOUNT,
            "-w",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let b64 = String::from_utf8(output.stdout).ok()?;
    let decoded = BASE64.decode(b64.trim()).ok()?;
    if decoded.len() != 32 {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Some(key)
}

#[cfg(target_os = "macos")]
fn write_macos_keychain_master_key(key: &[u8; 32]) -> Result<(), String> {
    let encoded = BASE64.encode(key);
    let status = std::process::Command::new("/usr/bin/security")
        .args([
            "add-generic-password",
            "-U",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            KEYCHAIN_ACCOUNT,
            "-w",
            &encoded,
        ])
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("security add-generic-password failed".into())
    }
}

#[cfg(target_os = "macos")]
fn read_electron_legacy_keychain_password() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-s",
            ELECTRON_KEYCHAIN_SERVICE,
            "-a",
            ELECTRON_KEYCHAIN_ACCOUNT,
            "-w",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let pass = String::from_utf8(output.stdout).ok()?;
    let trimmed = pass.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(not(target_os = "macos"))]
fn read_electron_legacy_keychain_password() -> Option<String> {
    None
}

fn candidate_secret_files(user_data: &Path) -> Vec<PathBuf> {
    vec![
        user_data.join("database-security.json"),
        user_data.join("app-settings.json"),
        user_data.join("config.json"),
    ]
}

fn scan_value_blobs(val: &Value, legacy: &mut usize, migrated: &mut usize) {
    match val {
        Value::String(s) => {
            if let Ok(bytes) = BASE64.decode(s.trim()) {
                if is_legacy_electron_blob(&bytes) {
                    *legacy += 1;
                } else if is_dcn1_blob(&bytes) {
                    *migrated += 1;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scan_value_blobs(item, legacy, migrated);
            }
        }
        Value::Object(map) => {
            for (_, v) in map {
                scan_value_blobs(v, legacy, migrated);
            }
        }
        _ => {}
    }
}

pub fn inspect_migration_status(user_data: &Path) -> Result<MigrationStatus, String> {
    let journal_path = user_data.join(JOURNAL_FILE);
    let journal: Option<MigrationJournal> = if journal_path.exists() {
        fs::read_to_string(&journal_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    } else {
        None
    };

    let mut legacy_count = 0usize;
    let mut migrated_count = 0usize;
    for file in candidate_secret_files(user_data) {
        if let Ok(raw) = fs::read_to_string(&file) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                scan_value_blobs(&val, &mut legacy_count, &mut migrated_count);
            }
        }
    }

    let pending_rollback = journal
        .as_ref()
        .map(|j| j.state == "in_progress")
        .unwrap_or(false);
    let has_backup = candidate_secret_files(user_data)
        .iter()
        .any(|f| backup_path_for(f).exists());

    Ok(MigrationStatus {
        version: journal
            .as_ref()
            .map(|j| j.version.clone())
            .unwrap_or_else(|| "legacy".to_string()),
        backend: current_backend_name().to_string(),
        has_legacy_blobs: legacy_count > 0,
        legacy_blob_count: legacy_count,
        migrated_blob_count: migrated_count,
        pending_rollback,
        legacy_count,
        migrated_count,
        has_backup,
        has_legacy_blobs_camel: legacy_count > 0,
        pending_rollback_camel: pending_rollback,
    })
}

/// Inspects `database-security.json` and unwraps the stored SQLCipher password if encryption is enabled.
/// Supports `dcn1:` prefixed ciphertext, base64(`dcn1`||nonce||ct), and legacy Electron `v10`/`v11` OSCrypt.
pub fn unwrap_database_security_password(
    user_data: &Path,
    master_key: &[u8; 32],
) -> (bool, Option<String>) {
    let sec_path = user_data.join("database-security.json");
    let Ok(raw) = fs::read_to_string(&sec_path) else {
        return (false, None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return (false, None);
    };
    let meta = val.get("metadata").unwrap_or(&val);
    let enabled = meta
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return (false, None);
    }
    let wrapped = meta
        .get("wrappedPassword")
        .or_else(|| meta.get("encryptedPassword"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(w) = wrapped else {
        return (true, None);
    };
    // 1. Try `dcn1:` prefix or base64(`dcn1`||...)
    let dec = deepchat_core::schema::decrypt_secret(Some(master_key), w);
    if !dec.is_empty() && dec != w {
        return (true, Some(dec));
    }
    // 2. Try base64 binary dcn1 directly
    if let Ok(bytes) = BASE64.decode(w) {
        if is_dcn1_blob(&bytes) {
            if let Ok(pt) = decrypt_dcn1(master_key, &bytes) {
                return (true, Some(pt));
            }
        }
        // 3. Fallback: direct Electron legacy OSCrypt decrypt if not yet migrated
        if is_legacy_electron_blob(&bytes) {
            let pass = read_electron_legacy_keychain_password().unwrap_or_else(|| "peanuts".into());
            let iters = if &bytes[0..3] == b"v11" { 1 } else { 1003 };
            if let Ok(pt) = decrypt_electron_oscrypt(&bytes, &pass, iters) {
                return (true, Some(pt));
            }
        }
    }
    (true, None)
}

fn migrate_json_value(
    val: &mut Value,
    legacy_passphrase: &str,
    iterations: u32,
    new_key: &[u8; 32],
    migrated_count: &mut usize,
) -> Result<(), String> {
    match val {
        Value::String(s) => {
            if let Ok(bytes) = BASE64.decode(s.trim()) {
                if is_legacy_electron_blob(&bytes) {
                    let iters = if &bytes[0..3] == b"v11" { 1 } else { iterations };
                    let plaintext = decrypt_electron_oscrypt(&bytes, legacy_passphrase, iters)?;
                    let re_encrypted = encrypt_dcn1(new_key, &plaintext)?;
                    // Verify round-trip before replacing!
                    let verified = decrypt_dcn1(new_key, &re_encrypted)?;
                    if verified != plaintext {
                        return Err("dcn1 round-trip verification mismatch".into());
                    }
                    *s = BASE64.encode(re_encrypted);
                    *migrated_count += 1;
                }
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                migrate_json_value(item, legacy_passphrase, iterations, new_key, migrated_count)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                migrate_json_value(v, legacy_passphrase, iterations, new_key, migrated_count)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn backup_path_for(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    file.with_file_name(format!("{name}.pre-nsh-backup"))
}

fn rollback_backups(files: &[PathBuf]) {
    for file in files {
        let backup = backup_path_for(file);
        if backup.exists() {
            let _ = fs::copy(&backup, file);
        }
    }
}

/// Performs atomic, journaled migration from Electron `safeStorage` blobs to NSH `dcn1` blobs.
/// Automatically rolls back from `.pre-nsh-backup` if any decryption or verification step fails.
pub fn run_atomic_migration(
    user_data: &Path,
    explicit_legacy_passphrase: Option<String>,
) -> Result<Value, String> {
    fs::create_dir_all(user_data).map_err(|e| e.to_string())?;
    let journal_path = user_data.join(JOURNAL_FILE);
    let candidate_files: Vec<PathBuf> = candidate_secret_files(user_data)
        .into_iter()
        .filter(|p| p.exists())
        .collect();

    // Recover any interrupted previous migration before starting.
    if journal_path.exists() {
        if let Ok(raw) = fs::read_to_string(&journal_path) {
            if let Ok(prev) = serde_json::from_str::<MigrationJournal>(&raw) {
                if prev.state == "in_progress" {
                    rollback_backups(&candidate_files);
                }
            }
        }
    }

    let status = inspect_migration_status(user_data)?;
    if !status.has_legacy_blobs {
        return Ok(json!({
            "migrated": 0,
            "version": "nsh-v1",
            "status": "up_to_date"
        }));
    }

    let legacy_passphrase = explicit_legacy_passphrase
        .or_else(read_electron_legacy_keychain_password)
        .unwrap_or_else(|| "peanuts".to_string());
    let default_iterations = if cfg!(target_os = "macos") { 1003 } else { 1 };
    let (master_key, backend) = load_or_create_master_key(user_data)?;

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    // 1. Write backup copies and mark journal in_progress.
    let mut backed_up = Vec::new();
    for file in &candidate_files {
        let backup = backup_path_for(file);
        fs::copy(file, &backup).map_err(|e| format!("backup failed: {e}"))?;
        backed_up.push(file.clone());
    }
    let in_progress = MigrationJournal {
        version: "nsh-v1".into(),
        state: "in_progress".into(),
        migrated_files: backed_up
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(String::from))
            .collect(),
        backend: backend.clone(),
        updated_at_ms: now_ms,
    };
    fs::write(
        &journal_path,
        serde_json::to_string_pretty(&in_progress).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    // 2. Decrypt, re-encrypt, verify, and atomically write each file.
    let mut migrated_total = 0usize;
    for file in &candidate_files {
        let result = (|| -> Result<(), String> {
            let raw = fs::read_to_string(file).map_err(|e| e.to_string())?;
            let mut doc: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let mut file_migrated = 0usize;
            migrate_json_value(
                &mut doc,
                &legacy_passphrase,
                default_iterations,
                &master_key,
                &mut file_migrated,
            )?;
            if file_migrated > 0 {
                let tmp = file.with_extension("json.nsh-tmp");
                let serialized =
                    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
                fs::write(&tmp, serialized.as_bytes()).map_err(|e| e.to_string())?;
                fs::rename(&tmp, file).map_err(|e| e.to_string())?;
                migrated_total += file_migrated;
            }
            Ok(())
        })();

        if let Err(err) = result {
            rollback_backups(&backed_up);
            let failed_journal = MigrationJournal {
                state: "rolled_back".into(),
                ..in_progress
            };
            let _ = fs::write(
                &journal_path,
                serde_json::to_string_pretty(&failed_journal).unwrap_or_default(),
            );
            return Err(format!("secret migration rolled back safely: {err}"));
        }
    }

    // 3. Commit completed journal.
    let completed = MigrationJournal {
        state: "completed".into(),
        ..in_progress
    };
    fs::write(
        &journal_path,
        serde_json::to_string_pretty(&completed).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    Ok(json!({
        "migrated": migrated_total,
        "version": "nsh-v1",
        "backend": backend,
        "status": "completed"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockEncryptMut;
    type Aes128CbcEnc = cbc::Encryptor<Aes128>;

    fn make_electron_v10_blob(plaintext: &str, passphrase: &str, iterations: u32) -> String {
        let mut derived = [0u8; 16];
        pbkdf2::<Hmac<Sha1>>(passphrase.as_bytes(), OSCRYPT_SALT, iterations, &mut derived)
            .unwrap();
        let pt = plaintext.as_bytes();
        let mut buf = vec![0u8; pt.len() + 16];
        buf[..pt.len()].copy_from_slice(pt);
        let ct = Aes128CbcEnc::new(&derived.into(), &OSCRYPT_IV.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, pt.len())
            .unwrap();
        let mut out = Vec::from(b"v10".as_slice());
        out.extend_from_slice(ct);
        BASE64.encode(out)
    }

    #[test]
    fn round_trips_dcn1_and_rejects_tampered_ciphertext() {
        let key = [0x42u8; 32];
        let enc = encrypt_dcn1(&key, "sk-deepchat-secret").unwrap();
        assert_eq!(&enc[0..4], DCN1_MAGIC);
        assert_eq!(decrypt_dcn1(&key, &enc).unwrap(), "sk-deepchat-secret");

        let mut tampered = enc.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert!(decrypt_dcn1(&key, &tampered).is_err());
    }

    #[test]
    fn atomically_migrates_legacy_blobs_and_rolls_back_on_wrong_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let iters = if cfg!(target_os = "macos") { 1003 } else { 1 };
        let legacy_blob = make_electron_v10_blob("my-db-pass-123", "correct-keychain-pw", iters);
        let db_sec_path = dir.path().join("database-security.json");
        let initial_doc = json!({
            "metadata": {
                "enabled": true,
                "wrappedPassword": legacy_blob
            }
        });
        fs::write(&db_sec_path, serde_json::to_string_pretty(&initial_doc).unwrap()).unwrap();

        let status_before = inspect_migration_status(dir.path()).unwrap();
        assert!(status_before.has_legacy_blobs);
        assert_eq!(status_before.legacy_blob_count, 1);

        // Wrong passphrase must fail AND leave original file completely untouched via rollback.
        unsafe { std::env::set_var("DEEPCHAT_DISABLE_OS_KEYCHAIN", "1") };
        let bad = run_atomic_migration(dir.path(), Some("wrong-keychain-pw".into()));
        assert!(bad.is_err());
        let after_rollback: Value =
            serde_json::from_str(&fs::read_to_string(&db_sec_path).unwrap()).unwrap();
        assert_eq!(after_rollback, initial_doc);

        // Correct passphrase migrates cleanly to dcn1 and decrypts back to original secret.
        let ok = run_atomic_migration(dir.path(), Some("correct-keychain-pw".into())).unwrap();
        assert_eq!(ok["migrated"], 1);
        let after_ok: Value =
            serde_json::from_str(&fs::read_to_string(&db_sec_path).unwrap()).unwrap();
        let new_b64 = after_ok["metadata"]["wrappedPassword"].as_str().unwrap();
        let new_bytes = BASE64.decode(new_b64).unwrap();
        assert!(is_dcn1_blob(&new_bytes));

        let (master_key, _) = load_or_create_master_key(dir.path()).unwrap();
        assert_eq!(decrypt_dcn1(&master_key, &new_bytes).unwrap(), "my-db-pass-123");
    }
}
