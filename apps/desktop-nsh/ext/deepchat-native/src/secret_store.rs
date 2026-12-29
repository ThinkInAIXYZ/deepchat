use aes::Aes128;
use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
#[cfg(target_os = "windows")]
const MASTER_KEY_DPAPI_FILE: &str = ".nsh-master-key.dpapi";
#[cfg(any(target_os = "macos", target_os = "linux"))]
const KEYCHAIN_SERVICE: &str = "com.wefonk.deepchat.nsh";
#[cfg(any(target_os = "macos", target_os = "linux"))]
const KEYCHAIN_ACCOUNT: &str = "master-key-v1";
#[cfg(target_os = "macos")]
const ELECTRON_KEYCHAIN_SERVICE: &str = "DeepChat Safe Storage";
#[cfg(target_os = "macos")]
const ELECTRON_KEYCHAIN_ACCOUNTS: &[Option<&str>] = &[
    // Chromium / Electron os_crypt on macOS stores the key under "<AppName> Key".
    Some("DeepChat Key"),
    Some("DeepChat"),
    None,
];
/// Standard Windows DPAPI CryptProtectData blob header (`dwVersion=1` + DPAPI provider GUID).
const WINDOWS_DPAPI_HEADER: [u8; 8] = [0x01, 0x00, 0x00, 0x00, 0xD0, 0x8C, 0x9D, 0xDF];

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
pub fn decrypt_electron_oscrypt(
    blob: &[u8],
    passphrase: &str,
    iterations: u32,
) -> Result<String, String> {
    if blob.len() < 3 + 16 {
        return Err("electron safeStorage ciphertext is too short".into());
    }
    let prefix = &blob[0..3];
    if prefix != b"v10" && prefix != b"v11" {
        return Err(format!(
            "unsupported Electron safeStorage prefix: {:?}",
            prefix
        ));
    }
    let mut derived = [0u8; 16];
    pbkdf2::<Hmac<Sha1>>(
        passphrase.as_bytes(),
        OSCRYPT_SALT,
        iterations,
        &mut derived,
    )
    .map_err(|e| format!("pbkdf2 error: {e}"))?;
    let mut buf = blob[3..].to_vec();
    let pt = Aes128CbcDec::new(&derived.into(), &OSCRYPT_IV.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| {
            "Electron safeStorage decryption failed (wrong key or corrupt payload)".to_string()
        })?;
    String::from_utf8(pt.to_vec()).map_err(|e| format!("decrypted payload is not utf-8: {e}"))
}

pub fn is_windows_dpapi_blob(raw: &[u8]) -> bool {
    raw.len() >= 32 && raw[0..8] == WINDOWS_DPAPI_HEADER
}

pub fn is_legacy_electron_blob(raw: &[u8]) -> bool {
    (raw.len() >= 19 && (&raw[0..3] == b"v10" || &raw[0..3] == b"v11"))
        || is_windows_dpapi_blob(raw)
}

#[cfg(target_os = "windows")]
mod win_dpapi {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x01;

    pub fn protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = plaintext.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(input.len()).map_err(|_| "DPAPI input too large")?,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("Windows DPAPI CryptProtectData failed".into());
        }
        let result = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut c_void);
            vec
        };
        Ok(result)
    }

    pub fn unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = ciphertext.to_vec();
        let in_blob = DataBlob {
            cb_data: u32::try_from(input.len()).map_err(|_| "DPAPI ciphertext too large")?,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("Windows DPAPI CryptUnprotectData failed".into());
        }
        let result = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut c_void);
            vec
        };
        Ok(result)
    }
}

pub fn decrypt_windows_dpapi_string(blob: &[u8]) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let raw = win_dpapi::unprotect(blob)?;
        String::from_utf8(raw).map_err(|e| format!("DPAPI decrypted payload is not utf-8: {e}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = blob;
        Err("Windows DPAPI decryption is only supported on Windows".into())
    }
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
/// Prefers and reuses any existing profile-local `.nsh-master-key.sealed` fallback key (migrating
/// that exact key to the OS keychain when available without overwriting an existing keychain key),
/// and never silently rotates keys when a fallback or OS keychain entry is unreadable/corrupt.
pub fn load_or_create_master_key(user_data: &Path) -> Result<([u8; 32], String), String> {
    if let Ok(env_key) = std::env::var("DEEPCHAT_TEST_MASTER_KEY") {
        let trimmed = env_key.trim();
        if !trimmed.is_empty() {
            let decoded = BASE64
                .decode(trimmed)
                .map_err(|e| format!("invalid DEEPCHAT_TEST_MASTER_KEY: {e}"))?;
            if decoded.len() != 32 {
                return Err("invalid DEEPCHAT_TEST_MASTER_KEY length (expected 32 bytes)".into());
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&decoded);
            return Ok((key, "nsh-keyring".to_string()));
        }
    }

    load_or_create_master_key_with_store(user_data, &OsMasterKeyStore)
}

#[derive(Debug)]
enum MasterKeyStoreError {
    Unavailable(String),
    AlreadyExists,
    Corrupt(String),
}

trait MasterKeyStore {
    fn backend_name(&self) -> &'static str;
    fn read(&self, user_data: &Path) -> Result<Option<[u8; 32]>, MasterKeyStoreError>;
    fn write_if_absent(&self, user_data: &Path, key: &[u8; 32]) -> Result<(), MasterKeyStoreError>;
}

struct OsMasterKeyStore;

fn os_keychain_disabled() -> bool {
    std::env::var("DEEPCHAT_DISABLE_OS_KEYCHAIN")
        .ok()
        .as_deref()
        == Some("1")
}

impl MasterKeyStore for OsMasterKeyStore {
    fn backend_name(&self) -> &'static str {
        current_backend_name()
    }

    fn read(&self, user_data: &Path) -> Result<Option<[u8; 32]>, MasterKeyStoreError> {
        if os_keychain_disabled() {
            return Err(MasterKeyStoreError::Unavailable(
                "OS keychain disabled via DEEPCHAT_DISABLE_OS_KEYCHAIN".into(),
            ));
        }

        #[cfg(target_os = "macos")]
        {
            let _ = user_data;
            read_macos_keychain_master_key()
        }

        #[cfg(target_os = "windows")]
        {
            let dpapi_file = user_data.join(MASTER_KEY_DPAPI_FILE);
            let exists = dpapi_file
                .try_exists()
                .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
            if !exists {
                return Ok(None);
            }
            let sealed = fs::read(&dpapi_file).map_err(|e| {
                MasterKeyStoreError::Corrupt(format!("failed reading DPAPI master key file: {e}"))
            })?;
            let plain = win_dpapi::unprotect(&sealed).map_err(|e| {
                MasterKeyStoreError::Corrupt(format!(
                    "failed unprotecting existing DPAPI master key file: {e}"
                ))
            })?;
            if plain.len() != 32 {
                return Err(MasterKeyStoreError::Corrupt(
                    "invalid existing DPAPI master key length".into(),
                ));
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&plain);
            Ok(Some(key))
        }

        #[cfg(target_os = "linux")]
        {
            let _ = user_data;
            read_linux_libsecret_master_key()
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = user_data;
            Err(MasterKeyStoreError::Unavailable(
                "OS keychain backend unavailable on this platform".into(),
            ))
        }
    }

    fn write_if_absent(&self, user_data: &Path, key: &[u8; 32]) -> Result<(), MasterKeyStoreError> {
        if os_keychain_disabled() {
            return Err(MasterKeyStoreError::Unavailable(
                "OS keychain disabled via DEEPCHAT_DISABLE_OS_KEYCHAIN".into(),
            ));
        }

        #[cfg(target_os = "macos")]
        {
            let _ = user_data;
            write_macos_keychain_master_key_if_absent(key)
        }

        #[cfg(target_os = "windows")]
        {
            use std::io::Write;
            fs::create_dir_all(user_data)
                .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
            let dpapi_file = user_data.join(MASTER_KEY_DPAPI_FILE);
            let sealed = win_dpapi::protect(key).map_err(MasterKeyStoreError::Unavailable)?;
            let mut file = match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dpapi_file)
            {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(MasterKeyStoreError::AlreadyExists);
                }
                Err(e) => return Err(MasterKeyStoreError::Unavailable(e.to_string())),
            };
            if let Err(e) = file.write_all(&sealed).and_then(|_| file.sync_all()) {
                let _ = fs::remove_file(&dpapi_file);
                return Err(MasterKeyStoreError::Unavailable(e.to_string()));
            }
            Ok(())
        }

        #[cfg(target_os = "linux")]
        {
            let _ = user_data;
            write_linux_libsecret_master_key_if_absent(key)
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (user_data, key);
            Err(MasterKeyStoreError::Unavailable(
                "OS keychain backend unavailable on this platform".into(),
            ))
        }
    }
}

fn read_fallback_master_key(key_file: &Path) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(key_file)
        .map_err(|e| format!("failed reading fallback master key file: {e}"))?;
    let decoded = BASE64
        .decode(text.trim())
        .map_err(|e| format!("corrupt master key file: {e}"))?;
    if decoded.len() != 32 {
        return Err("corrupt master key file: invalid master key length".into());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Ok(key)
}

fn write_fallback_master_key_if_absent(
    user_data: &Path,
    key_file: &Path,
    key: &[u8; 32],
) -> Result<[u8; 32], String> {
    use std::io::Write;
    fs::create_dir_all(user_data).map_err(|e| e.to_string())?;
    let encoded = BASE64.encode(key);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(key_file) {
        Ok(mut file) => {
            if let Err(e) = file
                .write_all(encoded.as_bytes())
                .and_then(|_| file.sync_all())
            {
                let _ = fs::remove_file(key_file);
                return Err(format!("failed writing fallback master key file: {e}"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(key_file, fs::Permissions::from_mode(0o600));
            }
            Ok(*key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            read_fallback_master_key(key_file)
        }
        Err(e) => Err(format!("failed creating fallback master key file: {e}")),
    }
}

fn load_or_create_master_key_with_store<S: MasterKeyStore>(
    user_data: &Path,
    store: &S,
) -> Result<([u8; 32], String), String> {
    let key_file = user_data.join(MASTER_KEY_FALLBACK_FILE);
    let os_marker = user_data.join(".nsh-master-key.os");
    let use_os_key = |key: [u8; 32]| -> Result<([u8; 32], String), String> {
        // Persist ownership before retiring the fallback, even before the first DB open.
        if !os_marker.try_exists().map_err(|e| e.to_string())? {
            fs::create_dir_all(user_data).map_err(|e| e.to_string())?;
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&os_marker)
                .map_err(|e| format!("failed recording profile key backend: {e}"))?;
        }
        Ok((key, store.backend_name().to_string()))
    };
    let fallback_exists = key_file
        .try_exists()
        .map_err(|e| format!("failed checking fallback master key file: {e}"))?;

    // 1. If a profile-local fallback key already exists, prefer and reuse that exact key so
    //    previously encrypted profile secrets remain decryptable even if the OS keychain later
    //    becomes available. Migrate the exact key to the OS store only when the OS store is
    //    available and empty (never overwriting an existing keychain key).
    if fallback_exists {
        let fallback_key = read_fallback_master_key(&key_file)?;
        match store.read(user_data) {
            Ok(Some(existing_key)) if existing_key == fallback_key => {
                let selected = use_os_key(fallback_key)?;
                let _ = fs::remove_file(&key_file);
                return Ok(selected);
            }
            Ok(Some(_other_key)) => {
                // Keep using this profile's fallback key and never overwrite the other keychain key.
                return Ok((fallback_key, "nsh-keyring".to_string()));
            }
            Ok(None) => {
                if store.write_if_absent(user_data, &fallback_key).is_ok()
                    && matches!(store.read(user_data), Ok(Some(verified)) if verified == fallback_key)
                {
                    let selected = use_os_key(fallback_key)?;
                    let _ = fs::remove_file(&key_file);
                    return Ok(selected);
                }
                return Ok((fallback_key, "nsh-keyring".to_string()));
            }
            Err(_) => {
                return Ok((fallback_key, "nsh-keyring".to_string()));
            }
        }
    }

    // 2. No fallback key exists on disk: perform a read-only OS store lookup before creating.
    match store.read(user_data) {
        Ok(Some(existing_key)) => use_os_key(existing_key),
        Err(MasterKeyStoreError::Corrupt(err)) => Err(err),
        _ if os_marker.try_exists().map_err(|e| e.to_string())?
            || deepchat_core::schema::is_legacy_json_migration_completed(user_data)
            || inspect_migration_status(user_data)?.migrated_blob_count > 0 =>
        {
            Err(
                "The OS master key for this profile is unavailable. Unlock the keychain and retry."
                    .into(),
            )
        }
        Ok(None) => {
            let mut fresh = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut fresh);
            match store.write_if_absent(user_data, &fresh) {
                Ok(()) => {
                    if let Ok(Some(verified)) = store.read(user_data) {
                        return use_os_key(verified);
                    }
                }
                Err(MasterKeyStoreError::AlreadyExists) => match store.read(user_data) {
                    Ok(Some(existing)) => return use_os_key(existing),
                    Ok(None) => {}
                    Err(MasterKeyStoreError::Corrupt(err)) => return Err(err),
                    Err(MasterKeyStoreError::Unavailable(err)) => {
                        return Err(format!(
                            "OS keychain already contains a master key entry that could not be read: {err}"
                        ));
                    }
                    Err(MasterKeyStoreError::AlreadyExists) => {
                        return Err(
                            "OS keychain already contains a master key entry that could not be read"
                                .into(),
                        );
                    }
                },
                Err(MasterKeyStoreError::Corrupt(err)) => return Err(err),
                Err(MasterKeyStoreError::Unavailable(_)) => {}
            }
            let persisted = write_fallback_master_key_if_absent(user_data, &key_file, &fresh)?;
            Ok((persisted, "nsh-keyring".to_string()))
        }
        Err(MasterKeyStoreError::Unavailable(_)) | Err(MasterKeyStoreError::AlreadyExists) => {
            let mut fresh = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut fresh);
            let persisted = write_fallback_master_key_if_absent(user_data, &key_file, &fresh)?;
            Ok((persisted, "nsh-keyring".to_string()))
        }
    }
}

#[cfg(target_os = "macos")]
fn read_macos_keychain_master_key() -> Result<Option<[u8; 32]>, MasterKeyStoreError> {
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
        .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
    if !output.status.success() {
        let code = output.status.code();
        let stderr = String::from_utf8_lossy(&output.stderr);
        if code == Some(44) || stderr.contains("could not be found") {
            return Ok(None);
        }
        return Err(MasterKeyStoreError::Unavailable(format!(
            "security find-generic-password failed ({code:?}): {}",
            stderr.trim()
        )));
    }
    let b64 = String::from_utf8(output.stdout).map_err(|e| {
        MasterKeyStoreError::Corrupt(format!("corrupt macOS keychain master key UTF-8: {e}"))
    })?;
    let decoded = BASE64.decode(b64.trim()).map_err(|e| {
        MasterKeyStoreError::Corrupt(format!("corrupt macOS keychain master key base64: {e}"))
    })?;
    if decoded.len() != 32 {
        return Err(MasterKeyStoreError::Corrupt(
            "corrupt macOS keychain master key length".into(),
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Ok(Some(key))
}

#[cfg(target_os = "macos")]
fn write_macos_keychain_master_key_if_absent(key: &[u8; 32]) -> Result<(), MasterKeyStoreError> {
    let encoded = BASE64.encode(key);
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "add-generic-password",
            "-s",
            KEYCHAIN_SERVICE,
            "-a",
            KEYCHAIN_ACCOUNT,
            "-w",
            &encoded,
        ])
        .output()
        .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    let code = output.status.code();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if code == Some(45) || stderr.contains("already exists") {
        Err(MasterKeyStoreError::AlreadyExists)
    } else {
        Err(MasterKeyStoreError::Unavailable(format!(
            "security add-generic-password failed ({code:?}): {}",
            stderr.trim()
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
enum LegacyKeychainLookup {
    Found(String),
    NotFound,
    AccessDenied(String),
}

#[cfg(any(target_os = "macos", test))]
trait LegacyKeychainProbe {
    fn exists(&self, service: &str, account: Option<&str>) -> bool;
    fn read_password(&self, service: &str, account: Option<&str>) -> Result<String, String>;
}

#[cfg(any(target_os = "macos", test))]
fn lookup_macos_legacy_keychain_with<P: LegacyKeychainProbe>(
    probe: &P,
    service: &str,
    accounts: &[Option<&str>],
) -> LegacyKeychainLookup {
    for &account in accounts {
        if !probe.exists(service, account) {
            continue;
        }
        return match probe.read_password(service, account) {
            Ok(raw) => {
                let trimmed = raw.trim_end_matches(&['\r', '\n'][..]).to_string();
                if trimmed.is_empty() {
                    LegacyKeychainLookup::AccessDenied(format!(
                        "macOS Keychain item '{service}' returned an empty passphrase"
                    ))
                } else {
                    LegacyKeychainLookup::Found(trimmed)
                }
            }
            Err(err) => {
                let acct_label = account.unwrap_or("<default>");
                LegacyKeychainLookup::AccessDenied(format!(
                    "macOS Keychain access to '{service}' (account '{acct_label}') failed: {err}"
                ))
            }
        };
    }
    LegacyKeychainLookup::NotFound
}

#[cfg(target_os = "macos")]
struct MacOsLegacyKeychainProbe;

#[cfg(target_os = "macos")]
impl LegacyKeychainProbe for MacOsLegacyKeychainProbe {
    fn exists(&self, service: &str, account: Option<&str>) -> bool {
        // Metadata lookup without `-w` never triggers a Keychain password prompt.
        let mut cmd = std::process::Command::new("/usr/bin/security");
        cmd.args(["find-generic-password", "-s", service]);
        if let Some(acct) = account {
            cmd.args(["-a", acct]);
        }
        cmd.output().map(|o| o.status.success()).unwrap_or(false)
    }

    fn read_password(&self, service: &str, account: Option<&str>) -> Result<String, String> {
        let mut cmd = std::process::Command::new("/usr/bin/security");
        cmd.args(["find-generic-password", "-s", service]);
        if let Some(acct) = account {
            cmd.args(["-a", acct]);
        }
        cmd.arg("-w");
        let output = cmd.output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            let code = output.status.code();
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "security find-generic-password failed ({code:?}): {}",
                stderr.trim()
            ));
        }
        String::from_utf8(output.stdout).map_err(|e| format!("invalid UTF-8 keychain secret: {e}"))
    }
}

#[cfg(target_os = "macos")]
fn lookup_electron_legacy_keychain_password() -> LegacyKeychainLookup {
    if os_keychain_disabled() {
        return LegacyKeychainLookup::NotFound;
    }
    lookup_macos_legacy_keychain_with(
        &MacOsLegacyKeychainProbe,
        ELECTRON_KEYCHAIN_SERVICE,
        ELECTRON_KEYCHAIN_ACCOUNTS,
    )
}

#[cfg(target_os = "macos")]
fn read_electron_legacy_keychain_password() -> Option<String> {
    match lookup_electron_legacy_keychain_password() {
        LegacyKeychainLookup::Found(pass) => Some(pass),
        LegacyKeychainLookup::NotFound | LegacyKeychainLookup::AccessDenied(_) => None,
    }
}

#[cfg(target_os = "linux")]
fn read_linux_libsecret_master_key() -> Result<Option<[u8; 32]>, MasterKeyStoreError> {
    let output = std::process::Command::new("secret-tool")
        .args([
            "lookup",
            "service",
            KEYCHAIN_SERVICE,
            "account",
            KEYCHAIN_ACCOUNT,
        ])
        .output()
        .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.trim().is_empty() && output.stdout.is_empty() {
            return Ok(None);
        }
        return Err(MasterKeyStoreError::Unavailable(format!(
            "secret-tool lookup failed: {}",
            stderr.trim()
        )));
    }
    let b64 = String::from_utf8(output.stdout).map_err(|e| {
        MasterKeyStoreError::Corrupt(format!("corrupt libsecret master key UTF-8: {e}"))
    })?;
    let trimmed = b64.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let decoded = BASE64.decode(trimmed).map_err(|e| {
        MasterKeyStoreError::Corrupt(format!("corrupt libsecret master key base64: {e}"))
    })?;
    if decoded.len() != 32 {
        return Err(MasterKeyStoreError::Corrupt(
            "corrupt libsecret master key length".into(),
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Ok(Some(key))
}

#[cfg(target_os = "linux")]
fn write_linux_libsecret_master_key_if_absent(key: &[u8; 32]) -> Result<(), MasterKeyStoreError> {
    use std::io::Write;
    if read_linux_libsecret_master_key()?.is_some() {
        return Err(MasterKeyStoreError::AlreadyExists);
    }
    let encoded = BASE64.encode(key);
    let mut child = std::process::Command::new("secret-tool")
        .args([
            "store",
            "--label=DeepChat NSH Master Key",
            "service",
            KEYCHAIN_SERVICE,
            "account",
            KEYCHAIN_ACCOUNT,
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(encoded.as_bytes())
            .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| MasterKeyStoreError::Unavailable(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(MasterKeyStoreError::Unavailable(format!(
            "secret-tool store failed: {}",
            stderr.trim()
        )))
    }
}

#[cfg(target_os = "linux")]
fn read_electron_legacy_keychain_password() -> Option<String> {
    if os_keychain_disabled() {
        return None;
    }
    for args in [
        ["lookup", "application", "DeepChat"].as_slice(),
        ["lookup", "application", "deepchat"].as_slice(),
        [
            "lookup",
            "xdg:schema",
            "chrome_libsecret_os_crypt_password_v2",
            "application",
            "DeepChat",
        ]
        .as_slice(),
    ] {
        if let Ok(output) = std::process::Command::new("secret-tool")
            .args(args)
            .output()
        {
            if output.status.success() {
                if let Ok(pass) = String::from_utf8(output.stdout) {
                    let trimmed = pass.trim().to_string();
                    if !trimmed.is_empty() {
                        return Some(trimmed);
                    }
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn lookup_electron_legacy_keychain_password() -> LegacyKeychainLookup {
    match read_electron_legacy_keychain_password() {
        Some(pass) => LegacyKeychainLookup::Found(pass),
        None => LegacyKeychainLookup::NotFound,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_electron_legacy_keychain_password() -> Option<String> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn lookup_electron_legacy_keychain_password() -> LegacyKeychainLookup {
    LegacyKeychainLookup::NotFound
}

fn candidate_secret_files(user_data: &Path) -> Vec<PathBuf> {
    vec![
        user_data.join("database-security.json"),
        user_data.join("app-settings.json"),
        user_data.join("config.json"),
        user_data.join("mcp-oauth-credentials.json"),
        user_data.join("chatgpt-oauth-account.json"),
        user_data.join("xai-grok-oauth.json"),
        user_data.join("chatgpt-auth").join("credentials.json"),
        user_data.join("xai-grok-auth").join("credentials.json"),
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

fn value_has_oscrypt_legacy_blob(val: &Value) -> bool {
    match val {
        Value::String(s) => BASE64.decode(s.trim()).is_ok_and(|bytes| {
            bytes.len() >= 19 && (&bytes[0..3] == b"v10" || &bytes[0..3] == b"v11")
        }),
        Value::Array(items) => items.iter().any(value_has_oscrypt_legacy_blob),
        Value::Object(map) => map.values().any(value_has_oscrypt_legacy_blob),
        _ => false,
    }
}

/// Returns `true` when `database-security.json` enables database encryption AND still wraps the
/// SQLCipher password in an unmigrated legacy Electron `safeStorage` blob.
pub fn has_unmigrated_legacy_db_security_blob(user_data: &Path) -> bool {
    let sec_path = user_data.join("database-security.json");
    let Ok(raw) = fs::read_to_string(&sec_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    let meta = val.get("metadata").unwrap_or(&val);
    if !meta
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return false;
    }
    let Some(wrapped) = meta
        .get("wrappedPassword")
        .or_else(|| meta.get("encryptedPassword"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    BASE64
        .decode(wrapped)
        .is_ok_and(|bytes| is_legacy_electron_blob(&bytes))
}

pub fn is_migration_deferred(user_data: &Path) -> bool {
    let journal_path = user_data.join(JOURNAL_FILE);
    fs::read_to_string(&journal_path)
        .ok()
        .and_then(|s| serde_json::from_str::<MigrationJournal>(&s).ok())
        .is_some_and(|j| j.state == "deferred")
}

pub fn record_migration_deferred(user_data: &Path) {
    let journal_path = user_data.join(JOURNAL_FILE);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let deferred = MigrationJournal {
        version: "nsh-v1".into(),
        state: "deferred".into(),
        migrated_files: Vec::new(),
        backend: current_backend_name().to_string(),
        updated_at_ms: now_ms,
    };
    if let Ok(serialized) = serde_json::to_string_pretty(&deferred) {
        let _ = fs::write(&journal_path, serialized);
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
        if let Ok(raw) = fs::read_to_string(&file)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            scan_value_blobs(&val, &mut legacy_count, &mut migrated_count);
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
        if is_dcn1_blob(&bytes)
            && let Ok(pt) = decrypt_dcn1(master_key, &bytes)
        {
            return (true, Some(pt));
        }
        // 3. Fallback: direct Electron legacy decrypt (Windows DPAPI or macOS/Linux OSCrypt)
        if is_windows_dpapi_blob(&bytes) {
            if let Ok(pt) = decrypt_windows_dpapi_string(&bytes) {
                return (true, Some(pt));
            }
        } else if is_legacy_electron_blob(&bytes) {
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
                if is_windows_dpapi_blob(&bytes) {
                    let plaintext = decrypt_windows_dpapi_string(&bytes)?;
                    let re_encrypted = encrypt_dcn1(new_key, &plaintext)?;
                    let verified = decrypt_dcn1(new_key, &re_encrypted)?;
                    if verified != plaintext {
                        return Err("dcn1 round-trip verification mismatch".into());
                    }
                    *s = BASE64.encode(re_encrypted);
                    *migrated_count += 1;
                } else if is_legacy_electron_blob(&bytes) {
                    let iters = if &bytes[0..3] == b"v11" {
                        1
                    } else {
                        iterations
                    };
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
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("file");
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
    if journal_path.exists()
        && let Ok(raw) = fs::read_to_string(&journal_path)
        && let Ok(prev) = serde_json::from_str::<MigrationJournal>(&raw)
        && prev.state == "in_progress"
    {
        rollback_backups(&candidate_files);
    }

    let status = inspect_migration_status(user_data)?;
    if !status.has_legacy_blobs {
        return Ok(json!({
            "migrated": 0,
            "version": "nsh-v1",
            "status": "up_to_date"
        }));
    }

    let needs_oscrypt_passphrase = candidate_files.iter().any(|file| {
        fs::read_to_string(file)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .is_some_and(|val| value_has_oscrypt_legacy_blob(&val))
    });
    let legacy_passphrase = if let Some(explicit) = explicit_legacy_passphrase {
        explicit
    } else if needs_oscrypt_passphrase {
        match lookup_electron_legacy_keychain_password() {
            LegacyKeychainLookup::Found(pass) => pass,
            LegacyKeychainLookup::NotFound => "peanuts".to_string(),
            LegacyKeychainLookup::AccessDenied(reason) => {
                return Err(format!("secret migration rolled back safely: {reason}"));
            }
        }
    } else {
        String::new()
    };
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
            .map(|p| {
                p.strip_prefix(user_data)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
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
                let serialized = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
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
pub(crate) fn make_test_electron_v10_blob(
    plaintext: &str,
    passphrase: &str,
    iterations: u32,
) -> String {
    use cbc::cipher::BlockEncryptMut;
    type Aes128CbcEnc = cbc::Encryptor<Aes128>;

    let mut derived = [0u8; 16];
    pbkdf2::<Hmac<Sha1>>(
        passphrase.as_bytes(),
        OSCRYPT_SALT,
        iterations,
        &mut derived,
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockKeychainState {
        available: bool,
        corrupt: bool,
        stored_key: Option<[u8; 32]>,
        write_attempts: usize,
    }

    struct MockMasterKeyStore {
        state: Mutex<MockKeychainState>,
    }

    impl MockMasterKeyStore {
        fn new(available: bool, stored_key: Option<[u8; 32]>) -> Self {
            Self {
                state: Mutex::new(MockKeychainState {
                    available,
                    corrupt: false,
                    stored_key,
                    write_attempts: 0,
                }),
            }
        }
    }

    impl MasterKeyStore for MockMasterKeyStore {
        fn backend_name(&self) -> &'static str {
            "mock-keychain"
        }

        fn read(&self, _user_data: &Path) -> Result<Option<[u8; 32]>, MasterKeyStoreError> {
            let guard = self.state.lock().unwrap();
            if !guard.available {
                return Err(MasterKeyStoreError::Unavailable("keychain locked".into()));
            }
            if guard.corrupt {
                return Err(MasterKeyStoreError::Corrupt(
                    "corrupt mock keychain entry".into(),
                ));
            }
            Ok(guard.stored_key)
        }

        fn write_if_absent(
            &self,
            _user_data: &Path,
            key: &[u8; 32],
        ) -> Result<(), MasterKeyStoreError> {
            let mut guard = self.state.lock().unwrap();
            guard.write_attempts += 1;
            if !guard.available {
                return Err(MasterKeyStoreError::Unavailable("keychain locked".into()));
            }
            if guard.stored_key.is_some() {
                return Err(MasterKeyStoreError::AlreadyExists);
            }
            guard.stored_key = Some(*key);
            Ok(())
        }
    }

    fn make_electron_v10_blob(plaintext: &str, passphrase: &str, iterations: u32) -> String {
        make_test_electron_v10_blob(plaintext, passphrase, iterations)
    }

    #[test]
    fn os_profile_does_not_rotate_its_key_during_an_outage() {
        let dir = tempfile::tempdir().unwrap();
        let store = MockMasterKeyStore::new(true, Some([17; 32]));
        let load = || load_or_create_master_key_with_store(dir.path(), &store);
        assert_eq!(load().unwrap().0, [17; 32]);
        store.state.lock().unwrap().available = false;
        assert!(load().unwrap_err().contains("retry"));
        assert!(!dir.path().join(MASTER_KEY_FALLBACK_FILE).exists());
        store.state.lock().unwrap().available = true;
        assert_eq!(load().unwrap().0, [17; 32]);
    }

    #[test]
    fn reuses_and_migrates_fallback_master_key_when_keychain_becomes_available() {
        let dir = tempfile::tempdir().unwrap();
        let store = MockMasterKeyStore::new(false, None);

        // Launch 1: keychain unavailable -> creates fallback file and encrypts a secret.
        let (key_launch1, backend1) =
            load_or_create_master_key_with_store(dir.path(), &store).unwrap();
        assert_eq!(backend1, "nsh-keyring");
        assert!(dir.path().join(MASTER_KEY_FALLBACK_FILE).exists());
        assert_eq!(store.state.lock().unwrap().stored_key, None);

        let ciphertext = encrypt_dcn1(&key_launch1, "sk-persisted-across-launches").unwrap();

        // Launch 2: keychain is now available and empty -> reuses exact fallback key & migrates it.
        store.state.lock().unwrap().available = true;
        let (key_launch2, backend2) =
            load_or_create_master_key_with_store(dir.path(), &store).unwrap();
        assert_eq!(key_launch2, key_launch1);
        assert_eq!(backend2, "mock-keychain");
        assert_eq!(store.state.lock().unwrap().stored_key, Some(key_launch1));
        assert!(!dir.path().join(MASTER_KEY_FALLBACK_FILE).exists());
        assert_eq!(
            decrypt_dcn1(&key_launch2, &ciphertext).unwrap(),
            "sk-persisted-across-launches"
        );

        // Launch 3: reads migrated key directly from keychain and still decrypts.
        let (key_launch3, backend3) =
            load_or_create_master_key_with_store(dir.path(), &store).unwrap();
        assert_eq!(key_launch3, key_launch1);
        assert_eq!(backend3, "mock-keychain");
        assert_eq!(
            decrypt_dcn1(&key_launch3, &ciphertext).unwrap(),
            "sk-persisted-across-launches"
        );
    }

    #[test]
    fn preserves_fallback_key_without_overwriting_existing_different_keychain_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = MockMasterKeyStore::new(false, None);

        let (fallback_key, _) = load_or_create_master_key_with_store(dir.path(), &store).unwrap();
        let ciphertext = encrypt_dcn1(&fallback_key, "sk-profile-specific").unwrap();

        let other_profile_key = [0x99u8; 32];
        {
            let mut guard = store.state.lock().unwrap();
            guard.available = true;
            guard.stored_key = Some(other_profile_key);
        }

        let (reloaded, backend) = load_or_create_master_key_with_store(dir.path(), &store).unwrap();
        assert_eq!(reloaded, fallback_key);
        assert_eq!(backend, "nsh-keyring");
        assert_eq!(
            store.state.lock().unwrap().stored_key,
            Some(other_profile_key)
        );
        assert_eq!(store.state.lock().unwrap().write_attempts, 0);
        assert!(dir.path().join(MASTER_KEY_FALLBACK_FILE).exists());
        assert_eq!(
            decrypt_dcn1(&reloaded, &ciphertext).unwrap(),
            "sk-profile-specific"
        );
    }

    #[test]
    fn errors_on_corrupted_fallback_master_key_instead_of_rotating() {
        let dir = tempfile::tempdir().unwrap();
        let fallback_path = dir.path().join(MASTER_KEY_FALLBACK_FILE);
        fs::write(&fallback_path, "not-valid-base64!!!").unwrap();

        let available_store = MockMasterKeyStore::new(true, None);
        let err = load_or_create_master_key_with_store(dir.path(), &available_store).unwrap_err();
        assert!(
            err.contains("corrupt master key file"),
            "unexpected err: {err}"
        );
        assert_eq!(available_store.state.lock().unwrap().stored_key, None);
        assert_eq!(available_store.state.lock().unwrap().write_attempts, 0);
        assert_eq!(
            fs::read_to_string(&fallback_path).unwrap(),
            "not-valid-base64!!!"
        );

        // Valid base64 but wrong length must also fail instead of rotating.
        fs::write(&fallback_path, BASE64.encode(b"too-short")).unwrap();
        let err_len =
            load_or_create_master_key_with_store(dir.path(), &available_store).unwrap_err();
        assert!(
            err_len.contains("invalid master key length"),
            "unexpected err: {err_len}"
        );
        assert_eq!(available_store.state.lock().unwrap().stored_key, None);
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
        fs::write(
            &db_sec_path,
            serde_json::to_string_pretty(&initial_doc).unwrap(),
        )
        .unwrap();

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
        assert_eq!(
            decrypt_dcn1(&master_key, &new_bytes).unwrap(),
            "my-db-pass-123"
        );
    }

    #[test]
    fn detects_windows_dpapi_blobs_and_oauth_secret_files() {
        let mut fake_dpapi = Vec::from(WINDOWS_DPAPI_HEADER);
        fake_dpapi.extend_from_slice(&[0xaa; 40]);
        assert!(is_windows_dpapi_blob(&fake_dpapi));
        assert!(is_legacy_electron_blob(&fake_dpapi));

        let dir = tempfile::tempdir().unwrap();
        let oauth_path = dir.path().join("mcp-oauth-credentials.json");
        fs::write(
            &oauth_path,
            json!({ "storage": "safeStorage", "wrapped": BASE64.encode(&fake_dpapi) }).to_string(),
        )
        .unwrap();
        let status = inspect_migration_status(dir.path()).unwrap();
        assert!(status.has_legacy_blobs);
        assert_eq!(status.legacy_blob_count, 1);
    }

    #[test]
    fn macos_legacy_keychain_lookup_prefers_deepchat_key_and_stops_on_denial() {
        struct MockProbe {
            existing: Vec<Option<&'static str>>,
            response: Result<&'static str, &'static str>,
            read_calls: Mutex<Vec<Option<String>>>,
        }

        impl LegacyKeychainProbe for MockProbe {
            fn exists(&self, _service: &str, account: Option<&str>) -> bool {
                self.existing.contains(&account)
            }

            fn read_password(
                &self,
                _service: &str,
                account: Option<&str>,
            ) -> Result<String, String> {
                self.read_calls
                    .lock()
                    .unwrap()
                    .push(account.map(String::from));
                self.response.map(String::from).map_err(String::from)
            }
        }

        let accounts: &[Option<&str>] = &[Some("DeepChat Key"), Some("DeepChat"), None];

        // 1. Standard Electron macOS account ("DeepChat Key") wins first and trims trailing LF.
        let found_probe = MockProbe {
            existing: vec![Some("DeepChat Key"), Some("DeepChat"), None],
            response: Ok("electron-secret-pass\n"),
            read_calls: Mutex::new(Vec::new()),
        };
        assert_eq!(
            lookup_macos_legacy_keychain_with(&found_probe, "DeepChat Safe Storage", accounts),
            LegacyKeychainLookup::Found("electron-secret-pass".into())
        );
        assert_eq!(
            *found_probe.read_calls.lock().unwrap(),
            vec![Some("DeepChat Key".into())]
        );

        // 2. Access denial on existing "DeepChat Key" stops immediately without spamming prompts.
        let denied_probe = MockProbe {
            existing: vec![Some("DeepChat Key"), Some("DeepChat"), None],
            response: Err("User interaction is not allowed"),
            read_calls: Mutex::new(Vec::new()),
        };
        assert!(matches!(
            lookup_macos_legacy_keychain_with(&denied_probe, "DeepChat Safe Storage", accounts),
            LegacyKeychainLookup::AccessDenied(msg) if msg.contains("DeepChat Key")
        ));
        assert_eq!(
            *denied_probe.read_calls.lock().unwrap(),
            vec![Some("DeepChat Key".into())]
        );

        // 3. Falls back to "DeepChat" if "DeepChat Key" is absent.
        let compat_probe = MockProbe {
            existing: vec![Some("DeepChat")],
            response: Ok("compat-pass\n"),
            read_calls: Mutex::new(Vec::new()),
        };
        assert_eq!(
            lookup_macos_legacy_keychain_with(&compat_probe, "DeepChat Safe Storage", accounts),
            LegacyKeychainLookup::Found("compat-pass".into())
        );
        assert_eq!(
            *compat_probe.read_calls.lock().unwrap(),
            vec![Some("DeepChat".into())]
        );

        // 4. Returns NotFound when no entry exists.
        let empty_probe = MockProbe {
            existing: vec![],
            response: Ok("unused"),
            read_calls: Mutex::new(Vec::new()),
        };
        assert_eq!(
            lookup_macos_legacy_keychain_with(&empty_probe, "DeepChat Safe Storage", accounts),
            LegacyKeychainLookup::NotFound
        );
        assert!(empty_probe.read_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn has_unmigrated_legacy_db_security_blob_checks_enabled_and_prefix() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_unmigrated_legacy_db_security_blob(dir.path()));

        let iters = if cfg!(target_os = "macos") { 1003 } else { 1 };
        let legacy_blob = make_electron_v10_blob("db-pass", "pw", iters);
        let sec_path = dir.path().join("database-security.json");

        // Disabled DB security -> false even if wrappedPassword still exists.
        fs::write(
            &sec_path,
            json!({ "metadata": { "enabled": false, "wrappedPassword": legacy_blob } }).to_string(),
        )
        .unwrap();
        assert!(!has_unmigrated_legacy_db_security_blob(dir.path()));

        // Enabled DB security with legacy v10 blob -> true.
        fs::write(
            &sec_path,
            json!({ "metadata": { "enabled": true, "wrappedPassword": legacy_blob } }).to_string(),
        )
        .unwrap();
        assert!(has_unmigrated_legacy_db_security_blob(dir.path()));

        // Enabled DB security with migrated dcn1 blob -> false.
        let dcn1_blob = BASE64.encode(encrypt_dcn1(&[0x33u8; 32], "db-pass").unwrap());
        fs::write(
            &sec_path,
            json!({ "metadata": { "enabled": true, "wrappedPassword": dcn1_blob } }).to_string(),
        )
        .unwrap();
        assert!(!has_unmigrated_legacy_db_security_blob(dir.path()));
    }
}
