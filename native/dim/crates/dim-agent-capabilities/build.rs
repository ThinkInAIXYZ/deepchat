#[path = "build/sandbox_policy.rs"]
mod sandbox_policy;

use std::fs;
use std::path::PathBuf;

fn read_optional_env(key: &str) -> Result<Option<String>, String> {
    match std::env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{key} must be valid UTF-8")),
    }
}

fn main() {
    println!(
        "cargo:rerun-if-env-changed={}",
        sandbox_policy::POLICY_FILE_ENV
    );
    println!(
        "cargo:rerun-if-env-changed={}",
        sandbox_policy::POLICY_OVERLAY_ENV
    );

    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let file_override = read_optional_env(sandbox_policy::POLICY_FILE_ENV)
        .unwrap_or_else(|error| panic!("{error}"));
    let overlay = read_optional_env(sandbox_policy::POLICY_OVERLAY_ENV)
        .unwrap_or_else(|error| panic!("{error}"));
    let (base_path, overlay_path) = sandbox_policy::resolve_policy_sources(
        &manifest_dir,
        file_override.as_deref(),
        overlay.as_deref(),
    );

    println!("cargo:rerun-if-changed={}", base_path.display());
    if let Some(overlay_path) = &overlay_path {
        println!("cargo:rerun-if-changed={}", overlay_path.display());
    }

    let manifest = sandbox_policy::load_and_merge(&base_path, overlay_path.as_deref())
        .unwrap_or_else(|error| panic!("{error}"));
    let generated = sandbox_policy::render_rust(&manifest);

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    fs::write(out_dir.join("sandbox_policy_defaults.rs"), generated).unwrap();
}
