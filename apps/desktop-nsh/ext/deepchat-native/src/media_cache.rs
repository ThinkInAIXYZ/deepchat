use std::fs;
use std::path::{Component, Path, PathBuf};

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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("malformed percent-encoding in media URI".into());
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| "invalid percent-encoding hex in media URI".to_string())?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| "invalid percent-encoding hex in media URI".to_string())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in media URI".to_string())
}

/// Safely resolves `imgcache://<relative/path>` or `deepcdn://<relative/path>` into an absolute
/// local path strictly confined inside `<userData>/images`, supporting URL-decoded relative
/// subpaths while rejecting leading `/`, `..` traversal, backslashes, null bytes, and symlink escapes.
pub fn resolve_media_uri(uri: &str, user_data: &Path) -> Result<PathBuf, String> {
    let raw_rel = uri
        .strip_prefix("imgcache://")
        .or_else(|| uri.strip_prefix("deepcdn://"))
        .ok_or_else(|| format!("unsupported media URI scheme: {uri}"))?;

    // Strip any unencoded query or fragment before percent-decoding.
    let path_part = raw_rel.split(['?', '#']).next().unwrap_or(raw_rel);
    if path_part.is_empty()
        || path_part.starts_with('/')
        || path_part.starts_with('\\')
        || path_part.contains('\0')
    {
        return Err(format!("invalid media path in URI: {uri}"));
    }

    let decoded = percent_decode_utf8(path_part)?;
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.starts_with('\\')
        || decoded.contains('\\')
        || decoded.contains('\0')
        || Path::new(&decoded).is_absolute()
    {
        return Err(format!("invalid media path in URI: {uri}"));
    }
    let decoded_bytes = decoded.as_bytes();
    if decoded_bytes.len() >= 2
        && decoded_bytes[0].is_ascii_alphabetic()
        && decoded_bytes[1] == b':'
    {
        return Err(format!("drive-qualified media path rejected: {uri}"));
    }

    let mut clean_rel = PathBuf::new();
    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("invalid media path segment in URI: {uri}"));
        }
        clean_rel.push(segment);
    }
    for comp in clean_rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(format!("disallowed media path component in URI: {uri}"));
        }
    }

    let images_dir = user_data.join("images");
    let canon_root = fs::canonicalize(&images_dir)
        .map_err(|e| format!("media cache directory unavailable: {e}"))?;
    let target = canon_root.join(&clean_rel);
    let canon_target =
        fs::canonicalize(&target).map_err(|e| format!("media cache file not found: {e}"))?;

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

    #[test]
    fn resolves_nested_and_encoded_subpaths_and_rejects_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        let nested = images.join("subdir").join("2026");
        fs::create_dir_all(&nested).unwrap();

        let nested_png = nested.join("foo.png");
        fs::write(&nested_png, b"\x89PNG").unwrap();
        let spaced_png = images.join("subdir").join("my photo #1.png");
        fs::write(&spaced_png, b"\x89PNG").unwrap();
        let outside = dir.path().join("secret.txt");
        fs::write(&outside, b"secret").unwrap();

        let r1 = resolve_media_uri("imgcache://subdir/2026/foo.png", dir.path()).unwrap();
        assert_eq!(r1, fs::canonicalize(&nested_png).unwrap());

        let r2 = resolve_media_uri("imgcache://subdir/my%20photo%20%231.png", dir.path()).unwrap();
        assert_eq!(r2, fs::canonicalize(&spaced_png).unwrap());

        let r3 = resolve_media_uri("deepcdn://subdir/2026/foo.png?v=1", dir.path()).unwrap();
        assert_eq!(r3, fs::canonicalize(&nested_png).unwrap());

        // Reject leading slash, encoded traversal, backslash, null byte, empty segments
        assert!(resolve_media_uri("imgcache:///subdir/2026/foo.png", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://%2fsubdir/2026/foo.png", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://subdir/../../secret.txt", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://%2e%2e/secret.txt", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://subdir\\2026\\foo.png", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://subdir%5cfoo.png", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://subdir/foo%00.png", dir.path()).is_err());
        assert!(resolve_media_uri("imgcache://subdir//foo.png", dir.path()).is_err());

        #[cfg(unix)]
        {
            let link = images.join("subdir").join("escape.png");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(resolve_media_uri("imgcache://subdir/escape.png", dir.path()).is_err());
        }
    }
}
