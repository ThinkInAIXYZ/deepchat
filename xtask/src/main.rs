mod boundaries;
mod commit;
mod fmt_lint;
mod icons;
mod locales;
mod package;
mod plugins;
mod release;
mod runtime;
mod sync;
mod test_runner;
mod tools;
mod util;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "xtask",
    about = "DeepChat cross-platform Rust build, verification, sync, and release tooling"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Validate i18n source contracts and generate/check apps/desktop-nsh/locales/*.json
    Locales {
        /// Fail if generated locale files are out of date instead of writing
        #[arg(long)]
        check: bool,
        /// Skip i18n namespace and message contract validation
        #[arg(long)]
        skip_validate: bool,
    },

    /// Check committed Lucide SVGs/registry (zero node_modules) or sync from pinned Lucide JSON
    Icons {
        /// Verify SVG icons and iconRegistry.generated.ts are up to date
        #[arg(long)]
        check: bool,
        /// Download pinned Lucide icons.json (SHA-256 verified) and regenerate SVGs + registry
        #[arg(long)]
        sync: bool,
        /// Optional path to a local Lucide icons.json collection
        #[arg(long)]
        lucide_json: Option<PathBuf>,
    },

    /// Format Rust (cargo fmt) and TypeScript/TSX/JSON (standalone Biome)
    Fmt {
        /// Check formatting without modifying files
        #[arg(long)]
        check: bool,
        /// Format/check Rust crates only
        #[arg(long)]
        rust_only: bool,
        /// Format/check TypeScript/TSX/JSON via Biome only
        #[arg(long)]
        biome_only: bool,
    },

    /// Lint Rust (cargo clippy -D warnings) and TypeScript/TSX (standalone Biome)
    Lint {
        /// Lint Rust crates only
        #[arg(long)]
        rust_only: bool,
        /// Lint TypeScript/TSX via Biome only
        #[arg(long)]
        biome_only: bool,
    },

    /// Run Rust workspace tests and/or NSH desktop tests
    Test {
        /// Run only Rust crate tests
        #[arg(long)]
        rust_only: bool,
        /// Run only NSH tests (sets DEEPCHAT_DISABLE_OS_KEYCHAIN=1 on macOS)
        #[arg(long)]
        nsh_only: bool,
        /// Extra arguments forwarded to `nsh test apps/desktop-nsh`
        #[arg(last = true)]
        nsh_args: Vec<String>,
    },

    /// Check zero-Electron/Vue import boundaries and optional CHANGELOG version parity
    CheckBoundaries {
        /// Also verify apps/desktop-nsh/nsh.json version exists in CHANGELOG.md
        #[arg(long)]
        check_changelog: bool,
    },

    /// Validate commit message(s) for Conventional Commits and zero AI co-author trailers
    CheckCommit {
        /// Path to commit message file (e.g. from .githooks/commit-msg)
        #[arg(long, visible_alias = "edit")]
        file: Option<PathBuf>,
        /// Check all commits in `<base>..<head>`
        #[arg(long, num_args = 2, value_names = ["BASE", "HEAD"])]
        range: Option<Vec<String>>,
    },

    /// Configure git core.hooksPath = .githooks
    HooksInstall,

    /// Refresh resources/model-db/providers.json from upstream PublicProviderConf
    SyncProviders,

    /// Refresh resources/acp-registry/ manifest and SVG icons
    SyncAcp,

    /// Sync or verify vendored upstream Dim harness crates under native/dim/
    SyncDim {
        /// Upstream commit SHA, tag, or ref to sync
        #[arg(long)]
        rev: Option<String>,
        /// Verify local native/dim/ matches native/dim/UPSTREAM.json SHA-256 digests
        #[arg(long)]
        check: bool,
    },

    /// Validate, package, bundle, or verify DeepChat official plugins
    Plugin {
        /// Action: validate, package, bundle, verify
        action: String,
        /// Plugin directory name under plugins/
        #[arg(long)]
        name: Option<String>,
        /// Target platform (darwin, win32, linux)
        #[arg(long, env = "TARGET_PLATFORM")]
        platform: Option<String>,
        /// Target architecture (arm64, x64)
        #[arg(long, env = "TARGET_ARCH")]
        arch: Option<String>,
        /// Artifact purpose (distribution or verification)
        #[arg(long, env = "PACKAGE_PURPOSE")]
        purpose: Option<String>,
        /// Plugin root directory (used by verify)
        #[arg(long)]
        plugin_root: Option<PathBuf>,
        /// Output directory for packaged .dcplugin archives
        #[arg(long)]
        out: Option<PathBuf>,
        /// Development runtime mode
        #[arg(long)]
        dev: bool,
    },

    /// Package installable DeepChat NSH desktop builds with native CLI, helpers, and manifests
    Package {
        /// Target OS (macos, windows, linux)
        #[arg(long)]
        target: Option<String>,
        /// Target architecture (arm64, x64)
        #[arg(long)]
        arch: Option<String>,
        /// Optional NSH package format (e.g. appimage, deb, flatpak, msix, pkg)
        #[arg(long)]
        format: Option<String>,
        /// Output directory (default: dist-nsh)
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
        /// macOS code signing identity or `-` for ad-hoc
        #[arg(long)]
        sign: Option<String>,
        /// Submit macOS artifacts for Apple notarization
        #[arg(long)]
        notarize: bool,
        /// Fail if platform installer generator (e.g. makensis) is missing
        #[arg(long)]
        require_installer: bool,
        /// Require computer-use helpers to be staged (default)
        #[arg(long)]
        require_helpers: bool,
        /// Allow packaging without staged computer-use helpers (local dev)
        #[arg(long)]
        allow_missing_helpers: bool,
        /// Skip prereq checks (locales, icons, boundaries, registries)
        #[arg(long)]
        skip_prereqs: bool,
        /// Skip macOS DMG generation
        #[arg(long)]
        skip_dmg: bool,
        /// Print resolved JSON packaging plan without building
        #[arg(long)]
        dry_run: bool,
    },

    /// Validate release tag, version parity, and CHANGELOG.md section
    ReleasePreflight {
        #[arg(long)]
        tag: String,
        #[arg(long)]
        source_sha: String,
        #[arg(long)]
        output_dir: PathBuf,
        #[arg(long)]
        project_dir: Option<PathBuf>,
    },

    /// Assemble dual update manifests (legacy latest*.yml + signed NSH latest.json) and SHA256SUMS.txt
    ReleaseAssemble {
        #[arg(long)]
        artifacts_dir: PathBuf,
        #[arg(long)]
        output_dir: PathBuf,
        #[arg(long)]
        version: String,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        notes: Option<PathBuf>,
        #[arg(long)]
        nsh_key: Option<PathBuf>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        allow_partial: bool,
        #[arg(long)]
        skip_nsh_manifest: bool,
    },

    /// Fast-forward origin/main to an approved release branch/commit contained in origin/dev
    ReleaseFf {
        /// Target branch or commit ref (e.g. release/v1.3.0)
        target_ref: String,
        /// Optional release tag to validate (e.g. v1.3.0)
        #[arg(long)]
        tag: Option<String>,
        /// Git remote name (default: origin)
        #[arg(long, default_value = "origin")]
        remote: String,
    },

    /// Download & SHA-256 verify optional end-user runtimes (uv, node, cloudflared)
    InstallRuntime {
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        arch: Option<String>,
        #[arg(long)]
        types: Option<String>,
        #[arg(long)]
        root_dir: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },

    /// Run full CI verification pipeline (boundaries, locales, icons, fmt, lint, nsh check, tests)
    Ci,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = util::repo_root()?;

    match cli.command {
        Commands::Locales {
            check,
            skip_validate,
        } => locales::run(&root, check, skip_validate),

        Commands::Icons {
            check,
            sync,
            lucide_json,
        } => {
            let eff_check = check || !sync;
            icons::run(&root, eff_check, sync, lucide_json.as_deref())
        }

        Commands::Fmt {
            check,
            rust_only,
            biome_only,
        } => fmt_lint::run_fmt(&root, check, rust_only, biome_only),

        Commands::Lint {
            rust_only,
            biome_only,
        } => fmt_lint::run_lint(&root, rust_only, biome_only),

        Commands::Test {
            rust_only,
            nsh_only,
            nsh_args,
        } => test_runner::run_test(&root, rust_only, nsh_only, &nsh_args),

        Commands::CheckBoundaries { check_changelog } => boundaries::run(&root, check_changelog),

        Commands::CheckCommit { file, range } => match (file, range) {
            (Some(f), None) => commit::check_commit_file(&f),
            (None, Some(r)) if r.len() == 2 => commit::check_commit_range(&root, &r[0], &r[1]),
            _ => bail!("Expected either --file <path> or --range <base> <head>"),
        },

        Commands::HooksInstall => commit::hooks_install(&root),

        Commands::SyncProviders => sync::sync_providers(&root),

        Commands::SyncAcp => sync::sync_acp(&root),

        Commands::SyncDim { rev, check } => sync::sync_dim(&root, rev.as_deref(), check),

        Commands::Plugin {
            action,
            name,
            platform,
            arch,
            purpose,
            plugin_root,
            out,
            dev,
        } => plugins::run(
            &root,
            plugins::PluginCommandArgs {
                action,
                name,
                platform: platform.unwrap_or_else(|| util::host_node_platform().into()),
                arch: arch.unwrap_or_else(|| util::host_node_arch().into()),
                purpose,
                plugin_root,
                out_dir: out,
                dev,
            },
        ),

        Commands::Package {
            target,
            arch,
            format,
            out,
            sign,
            notarize,
            require_installer,
            require_helpers,
            allow_missing_helpers,
            skip_prereqs,
            skip_dmg,
            dry_run,
        } => {
            let allow_missing = allow_missing_helpers && !require_helpers;
            let out_dir = out
                .map(|p| if p.is_absolute() { p } else { root.join(p) })
                .unwrap_or_else(|| root.join("dist-nsh"));
            package::run(
                &root,
                package::PackageOptions {
                    target: target.unwrap_or_else(package::PackageOptions::default_target),
                    arch: arch.unwrap_or_else(package::PackageOptions::default_arch),
                    format,
                    out_dir,
                    sign_identity: sign,
                    notarize,
                    require_installer,
                    allow_missing_helpers: allow_missing,
                    skip_prereqs,
                    skip_dmg,
                    dry_run,
                },
            )
        }

        Commands::ReleasePreflight {
            tag,
            source_sha,
            output_dir,
            project_dir,
        } => release::run_preflight(
            &root,
            &tag,
            &source_sha,
            &output_dir,
            project_dir.as_deref(),
        ),

        Commands::ReleaseAssemble {
            artifacts_dir,
            output_dir,
            version,
            tag,
            notes,
            nsh_key,
            base_url,
            allow_partial,
            skip_nsh_manifest,
        } => {
            release::assemble_nsh_release(
                &root,
                release::AssembleOptions {
                    artifacts_dir,
                    output_dir,
                    version,
                    tag,
                    notes_path: notes,
                    nsh_key_path: nsh_key,
                    base_url,
                    allow_partial,
                    skip_nsh_manifest,
                },
            )?;
            Ok(())
        }

        Commands::ReleaseFf {
            target_ref,
            tag,
            remote,
        } => release::release_fast_forward(&root, &target_ref, tag.as_deref(), &remote),

        Commands::InstallRuntime {
            platform,
            arch,
            types,
            root_dir,
            dry_run,
        } => runtime::run(
            &root,
            platform.as_deref(),
            arch.as_deref(),
            types.as_deref(),
            root_dir.as_deref(),
            dry_run,
        ),

        Commands::Ci => test_runner::run_ci(&root),
    }
}
