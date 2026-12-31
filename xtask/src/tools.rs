use crate::util::{
    atomic_write, command_exists, download_bytes_with_limit, host_node_arch, host_node_platform,
    http_client, set_executable, sha256_bytes, sha256_file,
};
use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

pub const BIOME_VERSION: &str = "2.6.12";
pub const LUCIDE_VERSION: &str = "1.2.130";
pub const LUCIDE_ICONS_URL: &str =
    "https://cdn.jsdelivr.net/npm/@iconify-json/lucide@1.2.130/icons.json";
pub const LUCIDE_ICONS_SHA256: &str =
    "cb952bab3a63c8c9dc1ceb9e3359d3dbadde582d0aa56209b1c33f5885676f93";

#[derive(Debug, Clone, Copy)]
pub struct BiomeAsset {
    pub file_name: &'static str,
    pub sha256: &'static str,
}

pub fn biome_asset_for(platform: &str, arch: &str) -> Result<BiomeAsset> {
    match (platform, arch) {
        ("darwin", "arm64") => Ok(BiomeAsset {
            file_name: "biome-darwin-arm64",
            sha256: "5cbf5433d99a00f836d6082067acd1d39a973a12fb726617e4e28756ad0d93ff",
        }),
        ("darwin", "x64") => Ok(BiomeAsset {
            file_name: "biome-darwin-x64",
            sha256: "1212a6891e8437f231862df52036447e2e91315cfa2adc8e6f8905205bdd7c5d",
        }),
        ("linux", "arm64") => Ok(BiomeAsset {
            file_name: "biome-linux-arm64",
            sha256: "2fa8e850408874cdc01302f49d5951273be076521e4d5e0872ac8d455bf9c703",
        }),
        ("linux", "x64") => Ok(BiomeAsset {
            file_name: "biome-linux-x64",
            sha256: "d28f1c467655b1e1dd0a90e3459d6f954c50a9e9f463838042fd82ddb2dee400",
        }),
        ("win32", "arm64") => Ok(BiomeAsset {
            file_name: "biome-win32-arm64.exe",
            sha256: "e142f515dc5fa87abb97a115b12e593dd651a73456dfd3b7a2b38271f392e61b",
        }),
        ("win32", "x64") => Ok(BiomeAsset {
            file_name: "biome-win32-x64.exe",
            sha256: "4079a3bdc2b0eac898ac626831b779bd8547236a10cbbbe2138a005b2e9f3ecd",
        }),
        _ => bail!("Unsupported Biome platform/arch: {platform}/{arch}"),
    }
}

pub fn biome_download_url(asset: BiomeAsset) -> String {
    format!(
        "https://github.com/biomejs/biome/releases/download/%40biomejs/biome%40{BIOME_VERSION}/{}",
        asset.file_name
    )
}

fn cache_hit_matches(path: &Path, expected_sha256: &str) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let marker = verified_marker_path(path);
    let expected_marker = format!("{expected_sha256}:{}\n", meta.len());
    if fs::read_to_string(&marker).ok().as_deref() == Some(expected_marker.as_str()) {
        return true;
    }
    if sha256_file(path).ok().as_deref() == Some(expected_sha256) {
        let _ = atomic_write(&marker, expected_marker.as_bytes());
        return true;
    }
    false
}

fn verified_marker_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".verified");
    PathBuf::from(os)
}

fn write_verified_marker(path: &Path, sha256: &str, len: usize) -> Result<()> {
    let marker = verified_marker_path(path);
    let content = format!("{sha256}:{len}\n");
    atomic_write(&marker, content.as_bytes())
}

/// Resolves the standalone native Biome binary:
/// 1. `DEEPCHAT_BIOME_BIN` / `BIOME_BIN` override
/// 2. Cached SHA-256 verified binary in `<root>/target/xtask-tools/biome-<version>/`
/// 3. `biome` on `PATH`
/// 4. Auto-downloads the pinned official Biome binary and verifies SHA-256.
pub fn ensure_biome(repo_root: &Path) -> Result<PathBuf> {
    for var in ["DEEPCHAT_BIOME_BIN", "BIOME_BIN"] {
        if let Ok(explicit) = std::env::var(var)
            && !explicit.trim().is_empty()
        {
            return Ok(PathBuf::from(explicit));
        }
    }

    let asset = biome_asset_for(host_node_platform(), host_node_arch())?;
    let cache_dir = repo_root
        .join("target")
        .join("xtask-tools")
        .join(format!("biome-{BIOME_VERSION}"));
    let cached_bin = cache_dir.join(asset.file_name);

    if cache_hit_matches(&cached_bin, asset.sha256) {
        return Ok(cached_bin);
    }

    if command_exists("biome") {
        return Ok(PathBuf::from("biome"));
    }

    let url = biome_download_url(asset);
    println!("[xtask] Downloading standalone Biome {BIOME_VERSION} from {url}...");
    let client = http_client(180, "DeepChat xtask tool fetcher")?;
    let bytes = download_bytes_with_limit(&client, &url, 128 * 1024 * 1024)?;
    let actual = sha256_bytes(&bytes);
    if actual != asset.sha256 {
        bail!(
            "Biome binary SHA-256 mismatch for {}: expected {}, got {actual}",
            asset.file_name,
            asset.sha256
        );
    }
    fs::create_dir_all(&cache_dir)?;
    atomic_write(&cached_bin, &bytes)?;
    set_executable(&cached_bin)?;
    write_verified_marker(&cached_bin, asset.sha256, bytes.len())?;
    Ok(cached_bin)
}

/// Ensures pinned `@iconify-json/lucide` `icons.json` is cached and SHA-256 verified.
pub fn ensure_lucide_icons_json(repo_root: &Path) -> Result<PathBuf> {
    let cache_dir = repo_root
        .join("target")
        .join("xtask-tools")
        .join(format!("lucide-{LUCIDE_VERSION}"));
    let cached = cache_dir.join("icons.json");

    if cache_hit_matches(&cached, LUCIDE_ICONS_SHA256) {
        return Ok(cached);
    }

    println!("[xtask] Downloading pinned @iconify-json/lucide@{LUCIDE_VERSION} icons.json...");
    let client = http_client(120, "DeepChat xtask icon fetcher")?;
    let bytes = download_bytes_with_limit(&client, LUCIDE_ICONS_URL, 32 * 1024 * 1024)?;
    let actual = sha256_bytes(&bytes);
    if actual != LUCIDE_ICONS_SHA256 {
        bail!("Lucide icons.json SHA-256 mismatch: expected {LUCIDE_ICONS_SHA256}, got {actual}");
    }
    fs::create_dir_all(&cache_dir)?;
    atomic_write(&cached, &bytes)?;
    write_verified_marker(&cached, LUCIDE_ICONS_SHA256, bytes.len())?;
    Ok(cached)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biome_assets_cover_all_desktop_targets() {
        for (platform, arch) in [
            ("darwin", "arm64"),
            ("darwin", "x64"),
            ("linux", "arm64"),
            ("linux", "x64"),
            ("win32", "arm64"),
            ("win32", "x64"),
        ] {
            let asset = biome_asset_for(platform, arch).unwrap();
            assert_eq!(asset.sha256.len(), 64);
            let url = biome_download_url(asset);
            assert!(url.contains(BIOME_VERSION));
            assert!(url.ends_with(asset.file_name));
        }
        assert!(biome_asset_for("freebsd", "x64").is_err());
    }
}
