use std::fs;
use std::path::{Path, PathBuf};

/// Returns the Electron-aligned DeepChat `userData` directory so NSH seamlessly
/// inherits existing Electron 1.2.x databases, config, skills, and cached images.
pub fn default_user_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("DEEPCHAT_USER_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("DeepChat");
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("DeepChat");
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("DeepChat");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".config").join("DeepChat");
        }
    }

    std::env::temp_dir().join("DeepChat")
}

/// Safely resolves `imgcache://<filename>` or `deepcdn://<filename>` into an absolute local path
/// strictly confined inside `<userData>/images`, rejecting path traversal and symlink escapes.
pub fn resolve_media_uri(uri: &str, user_data: &Path) -> Result<PathBuf, String> {
    let raw_name = uri
        .strip_prefix("imgcache://")
        .or_else(|| uri.strip_prefix("deepcdn://"))
        .ok_or_else(|| format!("unsupported media URI scheme: {uri}"))?
        .trim_start_matches('/');

    if raw_name.is_empty()
        || raw_name.contains('/')
        || raw_name.contains('\\')
        || raw_name.contains("..")
        || raw_name.contains('\0')
    {
        return Err(format!("invalid media filename in URI: {uri}"));
    }

    let images_dir = user_data.join("images");
    let canon_root = fs::canonicalize(&images_dir)
        .map_err(|e| format!("media cache directory unavailable: {e}"))?;
    let target = canon_root.join(raw_name);
    let canon_target = fs::canonicalize(&target)
        .map_err(|e| format!("media cache file not found: {e}"))?;

    if !canon_target.starts_with(&canon_root) || !canon_target.is_file() {
        return Err("media path escapes cache root".into());
    }
    Ok(canon_target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_valid_imgcache_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        fs::create_dir_all(&images).unwrap();
        let png = images.join("sample.png");
        fs::write(&png, b"\x89PNG").unwrap();

        let resolved = resolve_media_uri("imgcache://sample.png", dir.path()).unwrap();
        assert_eq!(resolved, fs::canonicalize(&png).unwrap());

        assert!(resolve_media_uri("imgcache://../secret.json", dir.path()).is_err());
        assert!(resolve_media_uri("file:///etc/passwd", dir.path()).is_err());
    }
}
