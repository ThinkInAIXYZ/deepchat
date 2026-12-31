use crate::boundaries;
use crate::fmt_lint;
use crate::icons;
use crate::locales;
use crate::sync;
use crate::util::{discover_crate_manifests, has_root_cargo_workspace, run_status};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

pub fn run_rust_tests(repo_root: &Path) -> Result<()> {
    let env = BTreeMap::new();
    if has_root_cargo_workspace(repo_root) {
        run_status("cargo", &["test", "--workspace"], repo_root, &env)?;
    } else {
        for manifest in discover_crate_manifests(repo_root) {
            let manifest_str = manifest.to_string_lossy().into_owned();
            run_status(
                "cargo",
                &["test", "--manifest-path", &manifest_str],
                repo_root,
                &env,
            )?;
        }
    }
    Ok(())
}

pub fn run_nsh_tests(repo_root: &Path, extra_args: &[String]) -> Result<()> {
    let mut env = BTreeMap::new();
    if cfg!(target_os = "macos") {
        env.insert("DEEPCHAT_DISABLE_OS_KEYCHAIN".to_string(), "1".to_string());
    }
    let mut args = vec!["test".to_string(), "apps/desktop-nsh".to_string()];
    args.extend(extra_args.iter().cloned());
    run_status("nsh", &args, repo_root, &env)
}

pub fn run_test(
    repo_root: &Path,
    rust_only: bool,
    nsh_only: bool,
    nsh_args: &[String],
) -> Result<()> {
    if rust_only && nsh_only {
        bail!("--rust-only and --nsh-only cannot be used together");
    }
    if !nsh_only {
        run_rust_tests(repo_root)?;
    }
    if !rust_only {
        run_nsh_tests(repo_root, nsh_args)?;
    }
    Ok(())
}

pub fn run_ci(repo_root: &Path) -> Result<()> {
    println!("[ci] 1/9 Checking dependency boundaries and version parity...");
    boundaries::run(repo_root, true)?;

    println!("[ci] 2/9 Checking locales...");
    locales::run(repo_root, true, false)?;

    println!("[ci] 3/9 Checking icons...");
    icons::run(repo_root, true, false, None)?;

    println!("[ci] 4/9 Verifying vendored Dim digests...");
    sync::sync_dim(repo_root, None, true)?;

    println!("[ci] 5/9 Checking formatting...");
    fmt_lint::run_fmt(repo_root, true, false, false)?;

    println!("[ci] 6/9 Running linters...");
    fmt_lint::run_lint(repo_root, false, false)?;

    println!("[ci] 7/9 Running `nsh check apps/desktop-nsh`...");
    run_status(
        "nsh",
        &["check", "apps/desktop-nsh"],
        repo_root,
        &BTreeMap::new(),
    )?;

    println!("[ci] 8/9 Running Rust workspace tests...");
    run_rust_tests(repo_root)?;

    println!("[ci] 9/9 Running NSH tests...");
    run_nsh_tests(repo_root, &[])?;

    println!("[ci] All checks passed.");
    Ok(())
}
