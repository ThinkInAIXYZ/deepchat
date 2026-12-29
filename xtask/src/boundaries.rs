use crate::util::{normalize_line_endings, read_app_version};
use anyhow::{Result, bail};
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use walkdir::WalkDir;

fn import_specifier_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?ms)(?:^|\n)\s*(?:import|export)\s+[^;\n]*?\bfrom\s+['"]([^'"]+)['"]|(?:^|\n)\s*import\s+['"]([^'"]+)['"]|\bimport\(\s*['"]([^'"]+)['"]\s*\)|\brequire\(\s*['"]([^'"]+)['"]\s*\)"#,
        )
        .unwrap()
    })
}

const FORBIDDEN_PACKAGES: &[&str] = &[
    "electron",
    "electron-store",
    "@electron-toolkit/utils",
    "electron-updater",
    "electron-window-state",
    "vue",
    "vue-i18n",
    "vue-router",
    "pinia",
];

fn walk_ts_files(root: &Path, out: &mut Vec<PathBuf>) {
    if !root.is_dir() {
        return;
    }
    for entry in WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(name.as_ref(), "node_modules" | "target" | ".nsh" | "dist")
        })
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if (name.ends_with(".ts") || name.ends_with(".tsx")) && !name.ends_with(".d.ts") {
            out.push(entry.into_path());
        }
    }
}

pub fn extract_import_specifiers(source: &str) -> Vec<String> {
    let re = import_specifier_re();
    let mut specs = Vec::new();
    for cap in re.captures_iter(source) {
        if let Some(m) = cap.get(1).or(cap.get(2)).or(cap.get(3)).or(cap.get(4)) {
            specs.push(m.as_str().to_string());
        }
    }
    specs
}

pub fn is_forbidden_package(spec: &str) -> bool {
    FORBIDDEN_PACKAGES.contains(&spec) || spec.starts_with("electron/")
}

pub fn check_no_electron_in_roots(repo_root: &Path, scan_roots: &[PathBuf]) -> Result<usize> {
    let mut files = Vec::new();
    for root in scan_roots {
        walk_ts_files(root, &mut files);
    }
    files.sort();

    let mut violations = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(repo_root)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let source = fs::read_to_string(file)?;
        for spec in extract_import_specifiers(&source) {
            if is_forbidden_package(&spec) {
                violations.push(format!(
                    "Forbidden legacy Electron/Vue import in {rel}: \"{spec}\""
                ));
            }
        }
    }

    if !violations.is_empty() {
        bail!(
            "Zero-Electron/Vue dependency guard FAILED:\n{}",
            violations
                .iter()
                .map(|v| format!("  - {v}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    Ok(files.len())
}

pub fn check_version_in_changelog(repo_root: &Path) -> Result<String> {
    let version = read_app_version(repo_root)?;
    let changelog_path = repo_root.join("CHANGELOG.md");
    let raw = fs::read_to_string(&changelog_path)?;
    let normalized = normalize_line_endings(&raw)
        .replace('（', "(")
        .replace('）', ")");
    let escaped = regex::escape(&version);
    let header_re = Regex::new(&format!(
        r"(?m)^##\s+v{escaped}\s*\(\d{{4}}-\d{{2}}-\d{{2}}\)\s*$"
    ))
    .unwrap();
    let count = header_re.find_iter(&normalized).count();
    if count == 0 {
        bail!("CHANGELOG.md is missing a dated v{version} section");
    }
    if count > 1 {
        bail!("CHANGELOG.md contains duplicate v{version} sections");
    }
    Ok(version)
}

pub fn run(repo_root: &Path, check_changelog: bool) -> Result<()> {
    let scan_roots = vec![
        repo_root.join("apps/desktop-nsh/src"),
        repo_root.join("src/shared"),
        repo_root.join("src/cli"),
    ];
    let verified = check_no_electron_in_roots(repo_root, &scan_roots)?;
    println!(
        "Zero-Electron/Vue dependency guard PASSED ({verified} source files verified across NSH and shared)."
    );

    if check_changelog {
        let version = check_version_in_changelog(repo_root)?;
        println!(
            "Version parity PASSED: apps/desktop-nsh/nsh.json & CHANGELOG.md match v{version}."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn detects_forbidden_electron_and_vue_imports() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("apps/desktop-nsh/src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(src_dir.join("good.ts"), "import { mount } from 'nsh'\n").unwrap();
        assert_eq!(
            check_no_electron_in_roots(tmp.path(), std::slice::from_ref(&src_dir)).unwrap(),
            1
        );

        fs::write(
            src_dir.join("bad.ts"),
            "import { app } from 'electron'\nimport { ref } from 'vue'\n",
        )
        .unwrap();
        let err = check_no_electron_in_roots(tmp.path(), std::slice::from_ref(&src_dir))
            .unwrap_err()
            .to_string();
        assert!(err.contains("electron"), "{err}");
        assert!(err.contains("vue"), "{err}");
    }

    #[test]
    fn checks_nsh_version_against_changelog() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("apps/desktop-nsh")).unwrap();
        fs::write(
            tmp.path().join("apps/desktop-nsh/nsh.json"),
            r#"{"version":"1.3.0-beta.0"}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("CHANGELOG.md"),
            "## v1.3.0-beta.0 (2026-12-29)\n- Initial beta\n",
        )
        .unwrap();
        assert_eq!(
            check_version_in_changelog(tmp.path()).unwrap(),
            "1.3.0-beta.0"
        );
    }
}
