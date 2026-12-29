use crate::util::run_capture;
use anyhow::{Result, bail};
use regex::Regex;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

pub const HEADER_MAX_LEN: usize = 100;
pub const SUBJECT_MAX_LEN: usize = 50;

pub const ALLOWED_COMMIT_TYPES: &[&str] = &[
    "feat", "fix", "docs", "dx", "style", "refactor", "perf", "test", "workflow", "build", "ci",
    "chore", "types", "wip", "release", "revert",
];

fn agent_name_patterns() -> &'static [Regex] {
    static PATS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATS.get_or_init(|| {
        vec![
            Regex::new(r"(?i)^claude (?:code|(?:opus|sonnet|haiku)(?: [\d.]+)?)$").unwrap(),
            Regex::new(
                r"(?i)^(?:(?:openai )?codex|chatgpt|(?:github )?copilot(?:\[bot\])?|cursor(?: agent)?)$",
            )
            .unwrap(),
            Regex::new(r"(?i)^(?:gemini cli|devin ai|aider)$").unwrap(),
        ]
    })
}

fn agent_email_patterns() -> &'static [Regex] {
    static PATS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATS.get_or_init(|| {
        vec![
            Regex::new(
                r"(?i)^(?:noreply@anthropic\.com|(?:codex|noreply)@openai\.com|cursoragent@cursor\.com)$",
            )
            .unwrap(),
            Regex::new(
                r"(?i)^(?:\d+\+)?(?:copilot(?:-swe-agent)?|claude|cursoragent|gemini-code-assist|devin-ai-integration)\[bot\]@users\.noreply\.github\.com$",
            )
            .unwrap(),
        ]
    })
}

fn autosquash_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:(?:amend|fixup|squash)!\s*)+").unwrap())
}

fn conventional_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([a-z]+)(?:\(([^)]+)\))?(!)?: (.+)$").unwrap())
}

fn type_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\w+(?:\([^)]*\))?!?: ").unwrap())
}

fn coauthor_trailer_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^Co-authored-by:\s*([^<>]*?)(?:\s*<([^<>]+)>)?\s*$").unwrap()
    })
}

/// Strips Git comment lines and scissors (`# ------------------------ >8 ------------------------`).
pub fn strip_git_comments(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let mut lines = Vec::new();
    for line in normalized.lines() {
        if line.starts_with("# ------------------------ >8 ------------------------") {
            break;
        }
        if line.starts_with('#') {
            continue;
        }
        lines.push(line);
    }
    lines.join("\n").trim().to_string()
}

fn is_default_ignored_header(header: &str) -> bool {
    header.starts_with("Merge ")
        || header.starts_with("Revert ")
        || header.starts_with("Initial commit")
}

/// Validates a single commit message against Conventional Commits + `commitlint.config.js`
/// + `scripts/check-commit-metadata.mjs` rules.
pub fn validate_commit_message(raw_message: &str) -> Vec<String> {
    let cleaned = strip_git_comments(raw_message);
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut errors = Vec::new();

    let Some(&header) = lines.first() else {
        errors.push("Commit message header must not be empty".to_string());
        return errors;
    };

    let autosquash_re = autosquash_re();
    let conv_re = conventional_re();
    let type_prefix_re = type_prefix_re();

    if autosquash_re.is_match(header) {
        let mut target = header;
        if header.starts_with("amend!")
            && let Some(sep) = lines.iter().position(|l| l.trim().is_empty())
            && let Some(&replacement) = lines[sep + 1..].iter().find(|l| !l.trim().is_empty())
        {
            target = replacement;
        }
        let stripped = autosquash_re.replace(target, "");
        let subject = type_prefix_re.replace(&stripped, "");
        if subject.chars().count() > SUBJECT_MAX_LEN {
            errors.push(format!(
                "Autosquash subject must be at most {SUBJECT_MAX_LEN} characters (got {}): {subject}",
                subject.chars().count()
            ));
        }
    } else if !is_default_ignored_header(header) {
        if header.chars().count() > HEADER_MAX_LEN {
            errors.push(format!(
                "Commit header must be at most {HEADER_MAX_LEN} characters (got {}): {header}",
                header.chars().count()
            ));
        }
        match conv_re.captures(header) {
            None => {
                errors.push(format!(
                    "Commit header must follow Conventional Commits (`type(scope): subject`): {header}"
                ));
            }
            Some(cap) => {
                let commit_type = &cap[1];
                let subject = cap[4].trim();
                if !ALLOWED_COMMIT_TYPES.contains(&commit_type) {
                    errors.push(format!(
                        "Unsupported commit type `{commit_type}` (allowed: {})",
                        ALLOWED_COMMIT_TYPES.join(", ")
                    ));
                }
                if subject.is_empty() {
                    errors.push("Commit subject must not be empty".to_string());
                } else if subject.chars().count() > SUBJECT_MAX_LEN {
                    errors.push(format!(
                        "Commit subject must be at most {SUBJECT_MAX_LEN} characters (got {}): {subject}",
                        subject.chars().count()
                    ));
                }
            }
        }
    }

    // Check trailers for AI co-authors across all lines
    let trailer_re = coauthor_trailer_re();
    let names = agent_name_patterns();
    let emails = agent_email_patterns();
    for line in &lines {
        if let Some(cap) = trailer_re.captures(line) {
            let name = cap.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            let email = cap.get(2).map(|m| m.as_str().trim()).unwrap_or("");
            if names.iter().any(|p| p.is_match(name)) || emails.iter().any(|p| p.is_match(email)) {
                errors.push(format!("Remove the AI co-author trailer: {line}"));
            }
        }
    }

    errors
}

pub fn check_commit_file(path: &Path) -> Result<()> {
    let raw = fs::read_to_string(path)?;
    let errors = validate_commit_message(&raw);
    if !errors.is_empty() {
        bail!("Commit message check failed:\n{}", errors.join("\n"));
    }
    println!("Commit message check passed: {}", path.display());
    Ok(())
}

pub fn check_commit_range(repo_root: &Path, base: &str, head: &str) -> Result<()> {
    let range = format!("{base}..{head}");
    let out = run_capture(
        "git",
        &[
            "log",
            "--format=%x1e%H%x1f%B",
            "--end-of-options",
            &range,
            "--",
        ],
        repo_root,
        &BTreeMap::new(),
    )?;
    if !out.status.success() {
        bail!(
            "git log failed for range {range}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut checked = 0usize;
    let mut all_errors = Vec::new();
    for record in stdout.split('\x1e') {
        let trimmed = record.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((sha, message)) = trimmed.split_once('\x1f') else {
            continue;
        };
        checked += 1;
        let errs = validate_commit_message(message);
        for err in errs {
            all_errors.push(format!("{}: {err}", &sha[..sha.len().min(12)]));
        }
    }

    if !all_errors.is_empty() {
        bail!(
            "Commit range check failed ({} violation(s) across {checked} commit(s)):\n{}",
            all_errors.len(),
            all_errors.join("\n")
        );
    }
    println!("Commit range check passed: {checked} commit(s) verified in {range}.");
    Ok(())
}

pub fn hooks_install(repo_root: &Path) -> Result<()> {
    let out = run_capture(
        "git",
        &["config", "core.hooksPath", ".githooks"],
        repo_root,
        &BTreeMap::new(),
    )?;
    if !out.status.success() {
        bail!(
            "git config core.hooksPath failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    println!("Configured git core.hooksPath = .githooks");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_conventional_commits() {
        assert!(validate_commit_message("feat(xtask): add cross-platform tooling").is_empty());
        assert!(validate_commit_message("fix!: breaking change fix").is_empty());
        assert!(validate_commit_message("Merge pull request #123 from org/branch").is_empty());
        assert!(validate_commit_message("fixup! feat(xtask): short subject").is_empty());
    }

    #[test]
    fn rejects_invalid_type_or_overlong_subject() {
        let bad_type = validate_commit_message("unknown(core): do something");
        assert!(
            bad_type
                .iter()
                .any(|e| e.contains("Unsupported commit type"))
        );

        let long_subj = format!("feat(core): {}", "a".repeat(51));
        let errs = validate_commit_message(&long_subj);
        assert!(errs.iter().any(|e| e.contains("at most 50 characters")));

        let amend_long = format!("amend! feat(core): ok\n\nfeat(core): {}", "b".repeat(51));
        let errs2 = validate_commit_message(&amend_long);
        assert!(errs2.iter().any(|e| e.contains("Autosquash subject")));
    }

    #[test]
    fn blocks_ai_coauthor_trailers_and_allows_human_coauthors() {
        let ai_msg =
            "feat(core): add feature\n\nCo-authored-by: Claude Opus 4 <noreply@anthropic.com>\n";
        let errs = validate_commit_message(ai_msg);
        assert!(errs.iter().any(|e| e.contains("AI co-author trailer")));

        let bot_msg = "fix(ci): update step\n\nCo-authored-by: Some Name <123+copilot-swe-agent[bot]@users.noreply.github.com>\n";
        let errs2 = validate_commit_message(bot_msg);
        assert!(errs2.iter().any(|e| e.contains("AI co-author trailer")));

        let human_msg = "feat(core): pair change\n\nCo-authored-by: Alice <alice@example.com>\n";
        assert!(validate_commit_message(human_msg).is_empty());
    }
}
