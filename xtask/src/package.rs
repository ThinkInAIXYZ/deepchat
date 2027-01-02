use crate::boundaries;
use crate::icons;
use crate::locales;
use crate::plugins::{
    FREEFALL_DARWIN_HELPER_APP_NAME, FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME, has_macho_magic,
};
use crate::release::{
    ElectronUpdaterFile, ElectronUpdaterMetadata, format_electron_updater_yaml,
    validate_electron_updater_yaml,
};
use crate::sync;
use crate::util::{
    command_exists, copy_dir_recursive, has_root_cargo_workspace, hash_file_all, host_node_arch,
    host_node_platform, read_app_version, run_status, set_executable,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const MINIMUM_DARWIN_VERSION: &str = "23.0.0";

pub fn to_nsh_arch(arch: &str) -> &'static str {
    if arch == "arm64" || arch == "aarch64" {
        "aarch64"
    } else {
        "x86_64"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseHelperSpec {
    pub plugin_name: String,
    pub os_key: String,
    pub arch: String,
    pub runtime_rel_dir: PathBuf,
    pub helper_app_rel_path: Option<PathBuf>,
    pub helper_rel_path: PathBuf,
    pub catalog_rel_path: PathBuf,
    pub build_command: String,
}

pub fn get_required_computer_use_helper_spec(
    target: &str,
    arch: &str,
) -> Option<ComputerUseHelperSpec> {
    if target == "macos" && matches!(arch, "arm64" | "x64") {
        let runtime_rel = PathBuf::from("runtime").join("darwin").join(arch);
        let app_rel = runtime_rel.join(FREEFALL_DARWIN_HELPER_APP_NAME);
        let helper_rel = app_rel
            .join("Contents")
            .join("MacOS")
            .join(FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME);
        return Some(ComputerUseHelperSpec {
            plugin_name: "freefall".into(),
            os_key: "darwin".into(),
            arch: arch.into(),
            runtime_rel_dir: runtime_rel.clone(),
            helper_app_rel_path: Some(app_rel),
            helper_rel_path: helper_rel,
            catalog_rel_path: runtime_rel.join("tool-catalog.json"),
            build_command: format!(
                "cargo xtask plugin bundle --name freefall --platform darwin --arch {arch}"
            ),
        });
    }
    if target == "windows" && matches!(arch, "x64" | "arm64") {
        let runtime_rel = PathBuf::from("runtime").join("win32").join(arch);
        return Some(ComputerUseHelperSpec {
            plugin_name: "cua".into(),
            os_key: "win32".into(),
            arch: arch.into(),
            runtime_rel_dir: runtime_rel.clone(),
            helper_app_rel_path: None,
            helper_rel_path: runtime_rel.join("cua-driver.exe"),
            catalog_rel_path: runtime_rel.join("tool-catalog.json"),
            build_command: format!(
                "cargo xtask plugin bundle --name cua --platform win32 --arch {arch}"
            ),
        });
    }
    if target == "linux" && arch == "x64" {
        let runtime_rel = PathBuf::from("runtime").join("linux").join(arch);
        return Some(ComputerUseHelperSpec {
            plugin_name: "cua".into(),
            os_key: "linux".into(),
            arch: arch.into(),
            runtime_rel_dir: runtime_rel.clone(),
            helper_app_rel_path: None,
            helper_rel_path: runtime_rel.join("cua-driver"),
            catalog_rel_path: runtime_rel.join("tool-catalog.json"),
            build_command: format!(
                "cargo xtask plugin bundle --name cua --platform linux --arch {arch}"
            ),
        });
    }
    None
}

fn validate_tool_catalog_file(catalog_path: &Path, issues: &mut Vec<String>) {
    if !catalog_path.is_file() {
        issues.push(format!("Missing tool catalog: {}", catalog_path.display()));
        return;
    }
    match fs::read_to_string(catalog_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(v)
            if v.get("tools")
                .and_then(|t| t.as_array())
                .is_some_and(|a| !a.is_empty()) => {}
        Some(_) => issues.push(format!(
            "Invalid or empty tool catalog (missing tools array): {}",
            catalog_path.display()
        )),
        None => issues.push(format!(
            "Invalid JSON in tool catalog {}",
            catalog_path.display()
        )),
    }
}

pub fn assert_computer_use_helper_ready(
    target: &str,
    arch: &str,
    repo_root: &Path,
) -> Result<Option<ComputerUseHelperSpec>> {
    let Some(spec) = get_required_computer_use_helper_spec(target, arch) else {
        return Ok(None);
    };
    let plugin_dir = repo_root.join("plugins").join(&spec.plugin_name);
    let manifest_path = plugin_dir.join("plugin.json");
    let helper_path = plugin_dir.join(&spec.helper_rel_path);
    let catalog_path = plugin_dir.join(&spec.catalog_rel_path);
    let mut issues = Vec::new();
    if !manifest_path.is_file() {
        issues.push(format!(
            "Missing plugin manifest: {}",
            manifest_path.display()
        ));
    }
    if !helper_path.is_file() {
        issues.push(format!(
            "Missing computer-use helper binary: {}",
            helper_path.display()
        ));
    }
    validate_tool_catalog_file(&catalog_path, &mut issues);

    if !issues.is_empty() {
        bail!(
            "Required computer-use helper/catalog is missing for {target}/{arch} ({}):\n{}\nBuild it before packaging: {}\n(For local development without helpers, pass --allow-missing-helpers.)",
            spec.plugin_name,
            issues
                .iter()
                .map(|i| format!("  - {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
            spec.build_command
        );
    }
    Ok(Some(spec))
}

pub fn assert_assembled_computer_use_helper(
    core_dest: &Path,
    target: &str,
    arch: &str,
    app_bundle: Option<&Path>,
) -> Result<Option<ComputerUseHelperSpec>> {
    let Some(spec) = get_required_computer_use_helper_spec(target, arch) else {
        return Ok(None);
    };
    let assembled_plugin_dir = core_dest.join("plugins").join(&spec.plugin_name);
    let assembled_helper = assembled_plugin_dir.join(&spec.helper_rel_path);
    let assembled_catalog = assembled_plugin_dir.join(&spec.catalog_rel_path);
    let mut issues = Vec::new();
    if !assembled_helper.is_file() {
        issues.push(format!(
            "Assembled package is missing helper binary: {}",
            assembled_helper.display()
        ));
    }
    validate_tool_catalog_file(&assembled_catalog, &mut issues);

    if target == "macos"
        && let Some(bundle) = app_bundle
    {
        let helper_bin = bundle
            .join("Contents/Helpers")
            .join(FREEFALL_DARWIN_HELPER_APP_NAME)
            .join("Contents/MacOS")
            .join(FREEFALL_DARWIN_HELPER_EXECUTABLE_NAME);
        if !helper_bin.is_file() {
            issues.push(format!(
                "Assembled macOS bundle is missing helper app binary: {}",
                helper_bin.display()
            ));
        }
    }

    if !issues.is_empty() {
        bail!(
            "Packaged output is missing required computer-use helper/catalog for {target}/{arch} ({}):\n{}",
            spec.plugin_name,
            issues
                .iter()
                .map(|i| format!("  - {i}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    Ok(Some(spec))
}

#[derive(Debug, Clone)]
pub struct PackageOptions {
    pub target: String,
    pub arch: String,
    pub format: Option<String>,
    pub out_dir: PathBuf,
    pub sign_identity: Option<String>,
    pub notarize: bool,
    pub require_installer: bool,
    pub allow_missing_helpers: bool,
    pub skip_prereqs: bool,
    pub skip_dmg: bool,
    pub dry_run: bool,
}

impl PackageOptions {
    pub fn default_target() -> String {
        match host_node_platform() {
            "darwin" => "macos".into(),
            "win32" => "windows".into(),
            _ => "linux".into(),
        }
    }

    pub fn default_arch() -> String {
        host_node_arch().into()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppMetadata {
    pub name: String,
    pub id: String,
    pub version: String,
}

pub fn read_app_metadata(repo_root: &Path) -> Result<AppMetadata> {
    let nsh_path = repo_root.join("apps/desktop-nsh/nsh.json");
    let raw = fs::read_to_string(&nsh_path)
        .with_context(|| format!("failed to read {}", nsh_path.display()))?;
    let nsh: Value = serde_json::from_str(&raw)?;
    let version = read_app_version(repo_root)?;
    Ok(AppMetadata {
        name: nsh
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("DeepChat")
            .to_string(),
        id: nsh
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("com.wefonk.deepchat")
            .to_string(),
        version,
    })
}

pub fn build_package_plan(repo_root: &Path, opts: &PackageOptions) -> Result<Value> {
    let meta = read_app_metadata(repo_root)?;
    let nsh_arch = to_nsh_arch(&opts.arch);
    let nsh_mac_arch = if opts.arch == "x64" {
        "x86_64"
    } else {
        "arm64"
    };
    let nsh_app_dir = repo_root.join("apps/desktop-nsh");
    let mut nsh_args = vec![
        "package".to_string(),
        nsh_app_dir.to_string_lossy().into_owned(),
        "--target".to_string(),
        opts.target.clone(),
        "-o".to_string(),
        opts.out_dir.to_string_lossy().into_owned(),
    ];
    if opts.target == "macos" {
        nsh_args.push("--arch".into());
        nsh_args.push(nsh_mac_arch.into());
    }
    if let Some(fmt) = &opts.format {
        nsh_args.push("--format".into());
        nsh_args.push(fmt.clone());
    }
    let core_rel = if opts.target == "macos" {
        PathBuf::from(format!("{}.app", meta.name))
            .join("Contents")
            .join("Resources")
            .join("core")
    } else {
        PathBuf::from(&meta.name).join("core")
    };
    Ok(json!({
        "meta": meta,
        "target": opts.target,
        "arch": opts.arch,
        "nshArch": nsh_arch,
        "requireHelpers": !opts.allow_missing_helpers,
        "requiredComputerUseHelper": get_required_computer_use_helper_spec(&opts.target, &opts.arch),
        "cliRuntimeRequirement": {
            "desktopRequiresBundledNode": false,
            "cliNativeBinary": true,
            "cliRequiresNode": false
        },
        "nshPackageArgs": nsh_args,
        "coreRelativeDest": core_rel.to_string_lossy()
    }))
}

fn build_and_stage_native_cli(repo_root: &Path, core_dest: &Path, target: &str) -> Result<bool> {
    let cli_manifest = repo_root.join("native/deepchat-cli/Cargo.toml");
    let bin_name = if target == "windows" {
        "deepchat.exe"
    } else {
        "deepchat"
    };
    if !cli_manifest.is_file() {
        return Ok(false);
    }

    let env = BTreeMap::new();
    let built_bin = if has_root_cargo_workspace(repo_root) {
        run_status(
            "cargo",
            &["build", "--release", "-p", "deepchat-cli"],
            repo_root,
            &env,
        )?;
        repo_root.join("target/release").join(bin_name)
    } else {
        run_status(
            "cargo",
            &[
                "build",
                "--release",
                "--manifest-path",
                &cli_manifest.to_string_lossy(),
            ],
            repo_root,
            &env,
        )?;
        repo_root
            .join("native/deepchat-cli/target/release")
            .join(bin_name)
    };

    if !built_bin.is_file() {
        bail!(
            "Built deepchat-cli binary not found at {}",
            built_bin.display()
        );
    }
    let cli_dest_dir = core_dest.join("cli");
    fs::create_dir_all(&cli_dest_dir)?;
    let dst = cli_dest_dir.join(bin_name);
    fs::copy(&built_bin, &dst)?;
    set_executable(&dst)?;
    Ok(true)
}

fn copy_official_plugins(
    repo_root: &Path,
    plugins_dest: &Path,
    target: &str,
    arch: &str,
) -> Result<Vec<String>> {
    let plugins_src = repo_root.join("plugins");
    if !plugins_src.is_dir() {
        return Ok(Vec::new());
    }
    let platform_names: &[&str] = match target {
        "macos" => &["freefall", "feishu", "nowledge-mem", "memcode"],
        "windows" => &["cua", "feishu", "nowledge-mem", "memcode"],
        _ if arch == "x64" => &["cua", "feishu", "nowledge-mem", "memcode"],
        _ => &["feishu", "nowledge-mem", "memcode"],
    };
    let os_key = match target {
        "macos" => "darwin",
        "windows" => "win32",
        _ => "linux",
    };

    let mut assembled = Vec::new();
    for name in platform_names {
        let src = plugins_src.join(name);
        if !src.join("plugin.json").is_file() {
            continue;
        }
        let dest = plugins_dest.join(name);
        fs::create_dir_all(&dest)?;
        for entry in fs::read_dir(&src)? {
            let entry = entry?;
            let ename = entry.file_name().to_string_lossy().into_owned();
            if matches!(ename.as_str(), "node_modules" | ".git" | "src") {
                continue;
            }
            let esrc = entry.path();
            let edst = dest.join(&ename);
            if ename == "runtime" && esrc.is_dir() {
                let arch_src = esrc.join(os_key).join(arch);
                if arch_src.is_dir() {
                    copy_dir_recursive(&arch_src, &edst.join(os_key).join(arch), &[])?;
                }
            } else if esrc.is_dir() {
                copy_dir_recursive(&esrc, &edst, &[])?;
            } else if esrc.is_file() {
                fs::copy(&esrc, &edst)?;
            }
        }
        assembled.push((*name).to_string());
    }
    Ok(assembled)
}

fn copy_if_exists(src: &Path, dst: &Path) -> Result<bool> {
    if !src.exists() {
        return Ok(false);
    }
    if src.is_dir() {
        copy_dir_recursive(src, dst, &[])?;
    } else {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(src, dst)?;
    }
    Ok(true)
}

fn assemble_core_assets(
    repo_root: &Path,
    core_dest: &Path,
    meta: &AppMetadata,
    opts: &PackageOptions,
) -> Result<Value> {
    fs::create_dir_all(core_dest)?;
    let cli_native = build_and_stage_native_cli(repo_root, core_dest, &opts.target)?;
    let model_db = copy_if_exists(
        &repo_root.join("resources/model-db"),
        &core_dest.join("resources/model-db"),
    )?;
    let acp_reg = copy_if_exists(
        &repo_root.join("resources/acp-registry"),
        &core_dest.join("resources/acp-registry"),
    )?;
    let runtime_ver = copy_if_exists(
        &repo_root.join("resources/runtime-versions.json"),
        &core_dest.join("resources/runtime-versions.json"),
    )?;
    let skills = copy_if_exists(
        &repo_root.join("resources/skills"),
        &core_dest.join("resources/skills"),
    )?;
    let plugins = copy_official_plugins(
        repo_root,
        &core_dest.join("plugins"),
        &opts.target,
        &opts.arch,
    )?;
    let runtime = copy_if_exists(&repo_root.join("runtime"), &core_dest.join("runtime"))?;

    // Retired legacy artifacts must never ship
    for retired in [
        "headless",
        "resources/cdn",
        "runtime/duckdb",
        "runtime/dim",
        "runtime/rtk",
    ] {
        let p = core_dest.join(retired);
        if p.try_exists()? {
            fs::remove_dir_all(&p)
                .with_context(|| format!("failed to remove retired directory {}", p.display()))?;
        }
    }
    let _ = fs::remove_file(core_dest.join("resources/model-db/.gitkeep"));

    let provenance = json!({
        "schemaVersion": 4,
        "coreMode": "native-rust-in-process",
        "appName": meta.name,
        "bundleId": meta.id,
        "version": meta.version,
        "target": opts.target,
        "arch": opts.arch,
        "assembledAt": Utc::now().to_rfc3339(),
        "cliRuntime": {
            "nativeBinary": cli_native,
            "bundledNode": false,
            "requiresNode": false
        },
        "assets": {
            "nativeRustCoreEmbedded": true,
            "cli": cli_native,
            "modelDb": model_db,
            "acpRegistry": acp_reg,
            "runtimeVersions": runtime_ver,
            "skills": skills,
            "plugins": plugins,
            "runtime": runtime
        }
    });
    let mut rendered = serde_json::to_string_pretty(&provenance)?;
    rendered.push('\n');
    fs::write(core_dest.join("assembly-manifest.json"), rendered)?;
    Ok(provenance)
}

fn write_electron_updater_yaml(
    file_path: &Path,
    version: &str,
    file_name: &str,
    sha512: &str,
    bytes: u64,
    minimum_system_version: Option<&str>,
) -> Result<()> {
    let meta = ElectronUpdaterMetadata {
        version: version.to_string(),
        files: vec![ElectronUpdaterFile {
            url: file_name.to_string(),
            sha512: sha512.to_string(),
            size: bytes,
        }],
        path: file_name.to_string(),
        sha512: sha512.to_string(),
        release_date: Utc::now().to_rfc3339(),
        minimum_system_version: minimum_system_version.map(str::to_string),
    };
    let yaml = format_electron_updater_yaml(&meta);
    validate_electron_updater_yaml(&yaml, version, 1)?;
    fs::write(file_path, yaml)?;
    Ok(())
}

fn sign_macos_inside_out(repo_root: &Path, app_bundle: &Path, sign_identity: &str) -> Result<()> {
    let entitlements = repo_root.join("build/entitlements.mac.plist");
    let freefall_ent = repo_root.join("plugins/freefall/build/entitlements.plist");
    let is_adhoc = sign_identity == "-";
    let env = BTreeMap::new();
    let common_flags: Vec<String> = if is_adhoc {
        vec!["--force".into(), "--sign".into(), "-".into()]
    } else {
        vec![
            "--force".into(),
            "--options".into(),
            "runtime".into(),
            "--timestamp".into(),
            "--sign".into(),
            sign_identity.into(),
        ]
    };

    let sign_helper = |bundle_path: &Path| -> Result<()> {
        let mut flags = common_flags.clone();
        if bundle_path.file_name().and_then(|n| n.to_str()) == Some(FREEFALL_DARWIN_HELPER_APP_NAME)
            && freefall_ent.is_file()
        {
            flags.push("--entitlements".into());
            flags.push(freefall_ent.to_string_lossy().into_owned());
        }
        flags.push("--deep".into());
        flags.push(bundle_path.to_string_lossy().into_owned());
        run_status("codesign", &flags, repo_root, &env)
    };

    let helper_app = app_bundle
        .join("Contents/Helpers")
        .join(FREEFALL_DARWIN_HELPER_APP_NAME);
    if helper_app.exists() {
        sign_helper(&helper_app)?;
    }

    let core_dir = app_bundle.join("Contents/Resources/core");
    if core_dir.is_dir() {
        let mut nested_apps = Vec::new();
        let mut native_files = Vec::new();
        let mut stack = vec![core_dir];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let p = entry.path();
                let meta = fs::symlink_metadata(&p)?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if meta.file_type().is_symlink() {
                    let _ = fs::remove_file(&p);
                } else if meta.is_dir() {
                    if name.ends_with(".app") {
                        nested_apps.push(p);
                    } else {
                        stack.push(p);
                    }
                } else if name.ends_with(".dylib")
                    || name.ends_with(".node")
                    || name.ends_with(".so")
                    || has_macho_magic(&p).unwrap_or(false)
                {
                    native_files.push(p);
                }
            }
        }
        for nested in nested_apps {
            sign_helper(&nested)?;
        }
        for f in native_files {
            let mut flags = common_flags.clone();
            flags.push(f.to_string_lossy().into_owned());
            run_status("codesign", &flags, repo_root, &env)?;
        }
    }

    let mut main_flags = common_flags;
    if !is_adhoc && entitlements.is_file() {
        main_flags.push("--entitlements".into());
        main_flags.push(entitlements.to_string_lossy().into_owned());
    }
    main_flags.push(app_bundle.to_string_lossy().into_owned());
    run_status("codesign", &main_flags, repo_root, &env)?;
    run_status(
        "codesign",
        &[
            "--verify",
            "--deep",
            "--strict",
            &app_bundle.to_string_lossy(),
        ],
        repo_root,
        &env,
    )?;
    Ok(())
}

fn submit_notarization(repo_root: &Path, target_path: &Path) -> Result<()> {
    let env = BTreeMap::new();
    let target = target_path.to_string_lossy().into_owned();
    if let (Ok(user), Ok(team), Ok(pass)) = (
        std::env::var("DEEPCHAT_APPLE_NOTARY_USERNAME"),
        std::env::var("DEEPCHAT_APPLE_NOTARY_TEAM_ID"),
        std::env::var("DEEPCHAT_APPLE_NOTARY_PASSWORD"),
    ) && !user.is_empty()
        && !team.is_empty()
        && !pass.is_empty()
    {
        return run_status(
            "xcrun",
            &[
                "notarytool",
                "submit",
                &target,
                "--apple-id",
                &user,
                "--team-id",
                &team,
                "--password",
                &pass,
                "--wait",
            ],
            repo_root,
            &env,
        );
    }
    let profile = std::env::var("APPLE_NOTARY_PROFILE").unwrap_or_else(|_| "DeepChatNotary".into());
    run_status(
        "xcrun",
        &[
            "notarytool",
            "submit",
            &target,
            "--keychain-profile",
            &profile,
            "--wait",
        ],
        repo_root,
        &env,
    )
}

fn zip_directory(src_dir: &Path, zip_path: &Path) -> Result<()> {
    let file = fs::File::create(zip_path)?;
    let mut zip = ZipWriter::new(file);
    for entry in WalkDir::new(src_dir).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(src_dir)?
            .to_string_lossy()
            .replace('\\', "/");
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file(rel, opts)?;
        zip.write_all(&fs::read(entry.path())?)?;
    }
    zip.finish()?;
    Ok(())
}

fn tar_gz_directory(base_dir: &Path, entry_name: &str, out_path: &Path) -> Result<()> {
    if command_exists("tar") {
        return run_status(
            "tar",
            &[
                "-czf",
                &out_path.to_string_lossy(),
                "-C",
                &base_dir.to_string_lossy(),
                entry_name,
            ],
            base_dir,
            &BTreeMap::new(),
        );
    }
    let f = fs::File::create(out_path)?;
    let enc = GzEncoder::new(f, Compression::default());
    let mut tar = tar::Builder::new(enc);
    tar.append_dir_all(entry_name, base_dir.join(entry_name))?;
    tar.finish()?;
    Ok(())
}

pub fn run(repo_root: &Path, opts: PackageOptions) -> Result<()> {
    let plan = build_package_plan(repo_root, &opts)?;
    if opts.dry_run {
        println!("{}", serde_json::to_string_pretty(&plan)?);
        return Ok(());
    }

    if !opts.allow_missing_helpers {
        assert_computer_use_helper_ready(&opts.target, &opts.arch, repo_root)?;
    }

    fs::create_dir_all(&opts.out_dir)?;

    if !opts.skip_prereqs {
        locales::run(repo_root, true, false)?;
        icons::run(repo_root, true, false, None)?;
        boundaries::run(repo_root, false)?;
        if !repo_root
            .join("resources/model-db/providers.json")
            .is_file()
        {
            sync::sync_providers(repo_root)?;
        }
        if !repo_root
            .join("resources/acp-registry/registry.json")
            .is_file()
        {
            sync::sync_acp(repo_root)?;
        }
    }

    let meta = read_app_metadata(repo_root)?;
    let nsh_arch = to_nsh_arch(&opts.arch);
    let nsh_args: Vec<String> = plan["nshPackageArgs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let mut nsh_env = BTreeMap::new();
    if opts.target == "linux" {
        nsh_env.insert("APPIMAGE_EXTRACT_AND_RUN".into(), "1".into());
        nsh_env.insert("ARCH".into(), nsh_arch.into());
    }
    run_status("nsh", &nsh_args, repo_root, &nsh_env)?;

    let core_dest = opts
        .out_dir
        .join(plan["coreRelativeDest"].as_str().unwrap());
    let provenance = assemble_core_assets(repo_root, &core_dest, &meta, &opts)?;
    println!("[package] Assembled core assets: {}", provenance["assets"]);

    let mut artifacts: Vec<Value> = Vec::new();
    let empty_env = BTreeMap::new();

    match opts.target.as_str() {
        "macos" => {
            let app_bundle = opts.out_dir.join(format!("{}.app", meta.name));
            let helper_candidates = [
                repo_root
                    .join("build/managed-helpers")
                    .join(FREEFALL_DARWIN_HELPER_APP_NAME),
                repo_root
                    .join("plugins/freefall/runtime/darwin")
                    .join(&opts.arch)
                    .join(FREEFALL_DARWIN_HELPER_APP_NAME),
            ];
            if let Some(src) = helper_candidates.iter().find(|p| p.exists()) {
                let dst = app_bundle
                    .join("Contents/Helpers")
                    .join(FREEFALL_DARWIN_HELPER_APP_NAME);
                fs::create_dir_all(dst.parent().unwrap())?;
                run_status("ditto", &[src, &dst], repo_root, &empty_env)?;
            }
            if !opts.allow_missing_helpers {
                assert_assembled_computer_use_helper(
                    &core_dest,
                    &opts.target,
                    &opts.arch,
                    Some(&app_bundle),
                )?;
            }
            if let Some(sign_id) = &opts.sign_identity {
                sign_macos_inside_out(repo_root, &app_bundle, sign_id)?;
            }

            let zip_name = format!("{}-{}-mac-{}.zip", meta.name, meta.version, opts.arch);
            let zip_path = opts.out_dir.join(&zip_name);
            let _ = fs::remove_file(&zip_path);
            run_status(
                "ditto",
                &[
                    "-c",
                    "-k",
                    "--sequesterRsrc",
                    "--keepParent",
                    &app_bundle.to_string_lossy(),
                    &zip_path.to_string_lossy(),
                ],
                repo_root,
                &empty_env,
            )?;

            if opts.notarize
                && opts
                    .sign_identity
                    .as_deref()
                    .is_some_and(|s| !s.is_empty() && s != "-")
            {
                submit_notarization(repo_root, &zip_path)?;
                run_status(
                    "xcrun",
                    &["stapler", "staple", &app_bundle.to_string_lossy()],
                    repo_root,
                    &empty_env,
                )?;
                run_status(
                    "spctl",
                    &[
                        "--assess",
                        "--type",
                        "execute",
                        "-v",
                        &app_bundle.to_string_lossy(),
                    ],
                    repo_root,
                    &empty_env,
                )?;
                let _ = fs::remove_file(&zip_path);
                run_status(
                    "ditto",
                    &[
                        "-c",
                        "-k",
                        "--sequesterRsrc",
                        "--keepParent",
                        &app_bundle.to_string_lossy(),
                        &zip_path.to_string_lossy(),
                    ],
                    repo_root,
                    &empty_env,
                )?;
            }

            let zhash = hash_file_all(&zip_path)?;
            artifacts.push(json!({
                "role": "electron-updater-zip",
                "name": zip_name,
                "bytes": zhash.bytes,
                "sha256": zhash.sha256,
                "sha512": zhash.sha512_base64
            }));
            write_electron_updater_yaml(
                &opts.out_dir.join(format!("latest-mac-{}.yml", opts.arch)),
                &meta.version,
                &zip_name,
                &zhash.sha512_base64,
                zhash.bytes,
                Some(MINIMUM_DARWIN_VERSION),
            )?;

            let tar_name = format!("{}-{}-macos-{nsh_arch}.tar.gz", meta.name, meta.version);
            let tar_path = opts.out_dir.join(&tar_name);
            let _ = fs::remove_file(&tar_path);
            tar_gz_directory(&opts.out_dir, &format!("{}.app", meta.name), &tar_path)?;
            let thash = hash_file_all(&tar_path)?;
            artifacts.push(json!({
                "role": "nsh-update-archive",
                "name": tar_name,
                "bytes": thash.bytes,
                "sha256": thash.sha256,
                "sha512": thash.sha512_base64
            }));

            if !opts.skip_dmg && command_exists("hdiutil") {
                let dmg_name = format!("{}-{}-mac-{}.dmg", meta.name, meta.version, opts.arch);
                let dmg_path = opts.out_dir.join(&dmg_name);
                let staging = tempfile::Builder::new()
                    .prefix("deepchat-nsh-dmg-")
                    .tempdir()?;
                let staged_app = staging.path().join(format!("{}.app", meta.name));
                run_status("ditto", &[&app_bundle, &staged_app], repo_root, &empty_env)?;
                #[cfg(unix)]
                std::os::unix::fs::symlink("/Applications", staging.path().join("Applications"))?;
                let _ = fs::remove_file(&dmg_path);
                run_status(
                    "hdiutil",
                    &[
                        "create",
                        "-volname",
                        &format!("{} {}", meta.name, meta.version),
                        "-srcfolder",
                        &staging.path().to_string_lossy(),
                        "-ov",
                        "-format",
                        "UDZO",
                        &dmg_path.to_string_lossy(),
                    ],
                    repo_root,
                    &empty_env,
                )?;
                if let Some(sign_id) = opts.sign_identity.as_deref().filter(|s| *s != "-") {
                    run_status(
                        "codesign",
                        &[
                            "--force",
                            "--timestamp",
                            "--sign",
                            sign_id,
                            &dmg_path.to_string_lossy(),
                        ],
                        repo_root,
                        &empty_env,
                    )?;
                    if opts.notarize {
                        submit_notarization(repo_root, &dmg_path)?;
                        run_status(
                            "xcrun",
                            &["stapler", "staple", &dmg_path.to_string_lossy()],
                            repo_root,
                            &empty_env,
                        )?;
                    }
                }
                let dhash = hash_file_all(&dmg_path)?;
                artifacts.push(json!({
                    "role": "installer-dmg",
                    "name": dmg_name,
                    "bytes": dhash.bytes,
                    "sha256": dhash.sha256,
                    "sha512": dhash.sha512_base64
                }));
            }
        }
        "windows" => {
            if !opts.allow_missing_helpers {
                assert_assembled_computer_use_helper(&core_dest, &opts.target, &opts.arch, None)?;
            }
            let app_dir = opts.out_dir.join(&meta.name);
            let zip_name = format!("{}-{}-windows-{nsh_arch}.zip", meta.name, meta.version);
            let zip_path = opts.out_dir.join(&zip_name);
            let _ = fs::remove_file(&zip_path);
            zip_directory(&app_dir, &zip_path)?;
            let zhash = hash_file_all(&zip_path)?;
            artifacts.push(json!({
                "role": "nsh-update-archive",
                "name": zip_name,
                "bytes": zhash.bytes,
                "sha256": zhash.sha256,
                "sha512": zhash.sha512_base64
            }));

            let nsi_script = repo_root.join("build/nsis-nsh-installer.nsi");
            let exe_name = format!("{}-{}-windows-{}.exe", meta.name, meta.version, opts.arch);
            let exe_path = opts.out_dir.join(&exe_name);
            if command_exists("makensis") {
                run_status(
                    "makensis",
                    &[
                        format!("-DPRODUCT_NAME={}", meta.name),
                        format!("-DAPP_ID={}", meta.id),
                        format!("-DAPP_VERSION={}", meta.version),
                        format!("-DTARGET_ARCH={}", opts.arch),
                        format!("-DSOURCE_DIR={}", app_dir.display()),
                        format!("-DOUT_FILE={}", exe_path.display()),
                        nsi_script.to_string_lossy().into_owned(),
                    ],
                    repo_root,
                    &empty_env,
                )?;
                let ehash = hash_file_all(&exe_path)?;
                artifacts.push(json!({
                    "role": "electron-updater-exe",
                    "name": exe_name,
                    "bytes": ehash.bytes,
                    "sha256": ehash.sha256,
                    "sha512": ehash.sha512_base64
                }));
                write_electron_updater_yaml(
                    &opts.out_dir.join(format!("latest-win-{}.yml", opts.arch)),
                    &meta.version,
                    &exe_name,
                    &ehash.sha512_base64,
                    ehash.bytes,
                    None,
                )?;
            } else if opts.require_installer {
                bail!("makensis is required to build Windows NSIS transition installer");
            }
        }
        "linux" => {
            if !opts.allow_missing_helpers {
                assert_assembled_computer_use_helper(&core_dest, &opts.target, &opts.arch, None)?;
            }
            let tar_name = format!("{}-{}-linux-{nsh_arch}.tar.gz", meta.name, meta.version);
            let tar_path = opts.out_dir.join(&tar_name);
            let _ = fs::remove_file(&tar_path);
            tar_gz_directory(&opts.out_dir, &meta.name, &tar_path)?;
            let thash = hash_file_all(&tar_path)?;
            artifacts.push(json!({
                "role": "nsh-update-archive",
                "name": tar_name,
                "bytes": thash.bytes,
                "sha256": thash.sha256,
                "sha512": thash.sha512_base64
            }));

            let out_names: Vec<String> = fs::read_dir(&opts.out_dir)?
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            let raw_ai = out_names.iter().find(|n| n.ends_with(".AppImage"));
            let app_dir_name = out_names.iter().find(|n| n.ends_with(".AppDir"));
            if raw_ai.is_some()
                || app_dir_name.is_some()
                || opts.format.as_deref() == Some("appimage")
            {
                let target_ai_name = format!(
                    "{}-{}-linux-{}.AppImage",
                    meta.name, meta.version, opts.arch
                );
                let target_ai_path = opts.out_dir.join(&target_ai_name);
                let tool = std::env::var("NSH_APPIMAGETOOL")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .or_else(|| command_exists("appimagetool").then(|| "appimagetool".to_string()))
                    .ok_or_else(|| {
                        anyhow!("appimagetool is required to inject core/ into Linux AppImage")
                    })?;
                let staging = tempfile::Builder::new()
                    .prefix("deepchat-nsh-appimage-")
                    .tempdir()?;
                let work_appdir = if let Some(ad) = app_dir_name {
                    let dst = staging.path().join(ad);
                    copy_dir_recursive(&opts.out_dir.join(ad), &dst, &[])?;
                    dst
                } else if let Some(ai) = raw_ai {
                    let raw_p = opts.out_dir.join(ai);
                    set_executable(&raw_p)?;
                    let mut env = BTreeMap::new();
                    env.insert("APPIMAGE_EXTRACT_AND_RUN".into(), "1".into());
                    run_status(
                        &raw_p.to_string_lossy(),
                        &["--appimage-extract"],
                        staging.path(),
                        &env,
                    )?;
                    staging.path().join("squashfs-root")
                } else {
                    bail!("Failed to locate or extract Linux AppDir for core/ injection");
                };
                let bin_dir = work_appdir.join("usr/bin");
                let injected_core = if bin_dir.is_dir() {
                    bin_dir.join("core")
                } else {
                    work_appdir.join("core")
                };
                if injected_core.exists() {
                    fs::remove_dir_all(&injected_core)?;
                }
                copy_dir_recursive(&core_dest, &injected_core, &[])?;
                if let Some(ai) = raw_ai {
                    let _ = fs::remove_file(opts.out_dir.join(ai));
                }
                let _ = fs::remove_file(&target_ai_path);
                let mut ai_env = BTreeMap::new();
                ai_env.insert("APPIMAGE_EXTRACT_AND_RUN".into(), "1".into());
                ai_env.insert("ARCH".into(), nsh_arch.into());
                run_status(
                    &tool,
                    &[
                        "--no-appstream",
                        &work_appdir.to_string_lossy(),
                        &target_ai_path.to_string_lossy(),
                    ],
                    repo_root,
                    &ai_env,
                )?;
                set_executable(&target_ai_path)?;
                let ahash = hash_file_all(&target_ai_path)?;
                artifacts.push(json!({
                    "role": "electron-updater-appimage",
                    "name": target_ai_name,
                    "bytes": ahash.bytes,
                    "sha256": ahash.sha256,
                    "sha512": ahash.sha512_base64
                }));
                let yml_name = if opts.arch == "arm64" {
                    "latest-linux-arm64.yml"
                } else {
                    "latest-linux.yml"
                };
                write_electron_updater_yaml(
                    &opts.out_dir.join(yml_name),
                    &meta.version,
                    &target_ai_name,
                    &ahash.sha512_base64,
                    ahash.bytes,
                    None,
                )?;
            }
            if let Some(deb) = out_names.iter().find(|n| n.ends_with(".deb")) {
                let dhash = hash_file_all(&opts.out_dir.join(deb))?;
                artifacts.push(json!({
                    "role": "installer-deb",
                    "name": deb,
                    "bytes": dhash.bytes,
                    "sha256": dhash.sha256,
                    "sha512": dhash.sha512_base64
                }));
            }
        }
        other => bail!("Unsupported package target: {other}"),
    }

    let pkg_meta = json!({
        "schemaVersion": 1,
        "target": opts.target,
        "arch": opts.arch,
        "nshArch": nsh_arch,
        "version": meta.version,
        "bundleId": meta.id,
        "createdAt": Utc::now().to_rfc3339(),
        "artifacts": artifacts
    });
    let mut rendered = serde_json::to_string_pretty(&pkg_meta)?;
    rendered.push('\n');
    fs::write(opts.out_dir.join("nsh-package-meta.json"), rendered)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_recursive(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn resolves_required_helper_specs_and_skips_linux_arm64() {
        assert_eq!(
            get_required_computer_use_helper_spec("macos", "arm64")
                .unwrap()
                .plugin_name,
            "freefall"
        );
        assert_eq!(
            get_required_computer_use_helper_spec("macos", "x64")
                .unwrap()
                .plugin_name,
            "freefall"
        );
        assert_eq!(
            get_required_computer_use_helper_spec("windows", "x64")
                .unwrap()
                .plugin_name,
            "cua"
        );
        assert_eq!(
            get_required_computer_use_helper_spec("windows", "arm64")
                .unwrap()
                .plugin_name,
            "cua"
        );
        assert_eq!(
            get_required_computer_use_helper_spec("linux", "x64")
                .unwrap()
                .plugin_name,
            "cua"
        );
        assert!(get_required_computer_use_helper_spec("linux", "arm64").is_none());
    }

    #[test]
    fn fails_closed_when_helper_or_catalog_missing_or_empty() {
        let tmp = TempDir::new().unwrap();
        write_recursive(
            &tmp.path().join("plugins/freefall/plugin.json"),
            r#"{"id":"freefall"}"#,
        );
        let err = assert_computer_use_helper_ready("macos", "arm64", tmp.path())
            .unwrap_err()
            .to_string();
        assert!(err.contains("Missing computer-use helper binary"), "{err}");
        assert!(err.contains("Missing tool catalog"), "{err}");

        let bin = tmp.path().join(
            "plugins/freefall/runtime/darwin/arm64/DeepChat Freefall.app/Contents/MacOS/deepchat-freefall",
        );
        let cat = tmp
            .path()
            .join("plugins/freefall/runtime/darwin/arm64/tool-catalog.json");
        write_recursive(&bin, "stub");
        write_recursive(&cat, r#"{"version":"1.0.0","tools":[]}"#);
        assert!(
            assert_computer_use_helper_ready("macos", "arm64", tmp.path())
                .unwrap_err()
                .to_string()
                .contains("Invalid or empty tool catalog")
        );

        write_recursive(&cat, r#"{"version":"1.0.0","tools":[{"name":"click"}]}"#);
        assert!(
            assert_computer_use_helper_ready("macos", "arm64", tmp.path())
                .unwrap()
                .is_some()
        );
        assert!(
            assert_computer_use_helper_ready("linux", "arm64", tmp.path())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn verifies_assembled_macos_helper_bundle() {
        let tmp = TempDir::new().unwrap();
        let app_bundle = tmp.path().join("DeepChat.app");
        let core_dir = app_bundle.join("Contents/Resources/core");
        write_recursive(
            &core_dir.join(
                "plugins/freefall/runtime/darwin/arm64/DeepChat Freefall.app/Contents/MacOS/deepchat-freefall",
            ),
            "stub",
        );
        write_recursive(
            &core_dir.join("plugins/freefall/runtime/darwin/arm64/tool-catalog.json"),
            r#"{"version":"1.0.0","tools":[{"name":"click"}]}"#,
        );
        assert!(
            assert_assembled_computer_use_helper(&core_dir, "macos", "arm64", Some(&app_bundle))
                .is_err()
        );
        write_recursive(
            &app_bundle
                .join("Contents/Helpers/DeepChat Freefall.app/Contents/MacOS/deepchat-freefall"),
            "stub",
        );
        assert!(
            assert_assembled_computer_use_helper(&core_dir, "macos", "arm64", Some(&app_bundle))
                .unwrap()
                .is_some()
        );
    }
}
