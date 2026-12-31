use crate::tools::ensure_biome;
use crate::util::{discover_crate_manifests, has_root_cargo_workspace, run_status};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

/// DeepChat-owned workspace crates. Vendored upstream crates under `native/dim/` are
/// deliberately excluded from `cargo fmt` and `cargo clippy` so their SHA-256 digests
/// stay byte-identical to `native/dim/UPSTREAM.json` (`cargo xtask sync-dim --check`).
const DEEPCHAT_WORKSPACE_CRATES: &[&str] = &[
    "deepchat-infra",
    "deepchat-storage",
    "deepchat-core",
    "deepchat-cli",
    "deepchat-native",
    "xtask",
];

pub fn run_fmt(repo_root: &Path, check: bool, rust_only: bool, biome_only: bool) -> Result<()> {
    if rust_only && biome_only {
        bail!("--rust-only and --biome-only cannot be used together");
    }
    let env = BTreeMap::new();
    let run_rust = !biome_only;
    let run_biome = !rust_only;

    if run_rust {
        if has_root_cargo_workspace(repo_root) {
            let mut args = vec!["fmt"];
            for pkg in DEEPCHAT_WORKSPACE_CRATES {
                args.push("-p");
                args.push(pkg);
            }
            if check {
                args.push("--");
                args.push("--check");
            }
            run_status("cargo", &args, repo_root, &env)?;
        } else {
            for manifest in discover_crate_manifests(repo_root) {
                let manifest_str = manifest.to_string_lossy().into_owned();
                let mut args = vec![
                    "fmt".to_string(),
                    "--manifest-path".to_string(),
                    manifest_str,
                ];
                if check {
                    args.push("--".to_string());
                    args.push("--check".to_string());
                }
                run_status("cargo", &args, repo_root, &env)?;
            }
        }
    }

    if run_biome {
        let biome = ensure_biome(repo_root)?;
        let biome_cmd = biome.to_string_lossy().into_owned();
        let mut biome_args = vec!["format"];
        if !check {
            biome_args.push("--write");
        }
        biome_args.push(".");
        run_status(&biome_cmd, &biome_args, repo_root, &env)?;
    }
    Ok(())
}

pub fn run_lint(repo_root: &Path, rust_only: bool, biome_only: bool) -> Result<()> {
    if rust_only && biome_only {
        bail!("--rust-only and --biome-only cannot be used together");
    }
    let env = BTreeMap::new();
    let run_rust = !biome_only;
    let run_biome = !rust_only;

    if run_rust {
        if has_root_cargo_workspace(repo_root) {
            let mut args = vec!["clippy"];
            for pkg in DEEPCHAT_WORKSPACE_CRATES {
                args.push("-p");
                args.push(pkg);
            }
            args.extend(["--all-targets", "--", "-D", "warnings"]);
            run_status("cargo", &args, repo_root, &env)?;
        } else {
            for manifest in discover_crate_manifests(repo_root) {
                let manifest_str = manifest.to_string_lossy().into_owned();
                run_status(
                    "cargo",
                    &[
                        "clippy",
                        "--manifest-path",
                        &manifest_str,
                        "--all-targets",
                        "--",
                        "-D",
                        "warnings",
                    ],
                    repo_root,
                    &env,
                )?;
            }
        }
    }

    if run_biome {
        let biome = ensure_biome(repo_root)?;
        let biome_cmd = biome.to_string_lossy().into_owned();
        run_status(&biome_cmd, &["lint", "."], repo_root, &env)?;
    }
    Ok(())
}
