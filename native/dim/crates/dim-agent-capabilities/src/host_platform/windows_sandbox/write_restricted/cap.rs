use super::super::normalize_path_key;
use std::{
    collections::BTreeMap,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Mutex,
};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};

static STORE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CapSidStore {
    #[serde(default)]
    roots: BTreeMap<String, String>,
}

pub(crate) fn store_path(product_home: &Path) -> PathBuf {
    product_home.join("sandbox").join("windows-cap-sids.json")
}

pub(crate) fn random_capability_sid() -> String {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    let a = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let b = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let c = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let d = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    format!("S-1-5-21-{a}-{b}-{c}-{d}")
}

fn load_store(path: &Path) -> io::Result<CapSidStore> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(CapSidStore::default()),
        Err(error) => Err(error),
    }
}

fn save_store(path: &Path, store: &CapSidStore) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "capability SID store path has no parent directory",
        ));
    };
    std::fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec_pretty(store)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let temp = parent.join(format!(
        "windows-cap-sids-{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&temp, &bytes)?;
    let from: Vec<u16> = temp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `from` and `to` are NUL-terminated UTF-16 file paths.
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    if moved == 0 {
        let error = io::Error::last_os_error();
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

pub(crate) fn capability_sids_for_roots(
    product_home: &Path,
    roots: &[PathBuf],
) -> io::Result<Vec<(PathBuf, String)>> {
    let _guard = STORE_LOCK
        .lock()
        .map_err(|_| io::Error::other("capability SID store lock poisoned"))?;
    let path = store_path(product_home);
    let mut store = load_store(&path)?;
    let mut dirty = false;
    let mut out = Vec::with_capacity(roots.len());
    for root in roots {
        let key = normalize_path_key(root);
        let sid = match store.roots.get(&key) {
            Some(existing) => existing.clone(),
            None => {
                let fresh = random_capability_sid();
                store.roots.insert(key, fresh.clone());
                dirty = true;
                fresh
            }
        };
        out.push((root.clone(), sid));
    }
    if dirty {
        save_store(&path, &store)?;
    }
    Ok(out)
}

pub(crate) fn lookup_sid_for_root(product_home: &Path, root: &Path) -> io::Result<Option<String>> {
    let _guard = STORE_LOCK
        .lock()
        .map_err(|_| io::Error::other("capability SID store lock poisoned"))?;
    let store = load_store(&store_path(product_home))?;
    Ok(store.roots.get(&normalize_path_key(root)).cloned())
}

pub(crate) fn remove_sid_for_root(product_home: &Path, root: &Path) -> io::Result<Option<String>> {
    let _guard = STORE_LOCK
        .lock()
        .map_err(|_| io::Error::other("capability SID store lock poisoned"))?;
    let path = store_path(product_home);
    let mut store = load_store(&path)?;
    let removed = store.roots.remove(&normalize_path_key(root));
    if removed.is_some() {
        save_store(&path, &store)?;
    }
    Ok(removed)
}
