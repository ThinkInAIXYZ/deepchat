use crate::util::normalize_line_endings;
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

fn named_param_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{([\p{L}_$][\p{L}\p{N}_$-]*)\}").unwrap())
}

fn list_param_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{(\d+)\}").unwrap())
}

fn default_export_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)export\s+default\s*\{(.*?)\}\s*$").unwrap())
}

fn others_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)const\s+others\s*=\s*(\{.*?\n\})").unwrap())
}

fn others_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*([A-Za-z0-9_]+)\s*:\s*(.*)$").unwrap())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageContract {
    pub named_parameters: Vec<String>,
    pub list_parameters: Vec<String>,
    pub literal_values: Vec<String>,
    pub invalid_literal_quotes: Vec<char>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum I18nValidationIssue {
    MissingIndex {
        locale: String,
    },
    MissingDefaultExport {
        locale: String,
    },
    MissingImport {
        locale: String,
        namespace: String,
    },
    MissingExport {
        locale: String,
        namespace: String,
    },
    MissingBaselineLocale {
        locale: String,
    },
    MissingMessage {
        locale: String,
        key: String,
    },
    ExtraMessage {
        locale: String,
        key: String,
    },
    InvalidLiteralInterpolation {
        locale: String,
        key: String,
    },
    MessageContractMismatch {
        locale: String,
        key: String,
        expected: MessageContractSummary,
        actual: MessageContractSummary,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageContractSummary {
    pub named_parameters: Vec<String>,
    pub list_parameters: Vec<String>,
    pub literal_values: Vec<String>,
}

impl I18nValidationIssue {
    pub fn format(&self) -> String {
        match self {
            Self::MissingIndex { locale } => format!("{locale}: missing index.ts"),
            Self::MissingDefaultExport { locale } => {
                format!("{locale}: index.ts is missing a default object export")
            }
            Self::MissingImport { locale, namespace } => {
                format!("{locale}: {namespace}.json is not imported")
            }
            Self::MissingExport { locale, namespace } => {
                format!("{locale}: {namespace}.json is imported but not exported")
            }
            Self::MissingBaselineLocale { locale } => {
                format!("baseline locale {locale} does not exist")
            }
            Self::MissingMessage { locale, key } => format!("{locale}: {key} is missing"),
            Self::ExtraMessage { locale, key } => {
                format!("{locale}: {key} does not exist in the baseline locale")
            }
            Self::InvalidLiteralInterpolation { locale, key } => {
                format!("{locale}: {key} uses double quotes in a literal interpolation")
            }
            Self::MessageContractMismatch {
                locale,
                key,
                expected,
                actual,
            } => format!(
                "{locale}: {key} has a different message contract (expected {:?}, got {:?})",
                expected, actual
            ),
        }
    }
}

pub struct NamespaceValidationResult {
    pub issues: Vec<I18nValidationIssue>,
    pub locale_count: usize,
    pub namespace_registration_count: usize,
}

pub struct MessageValidationResult {
    pub issues: Vec<I18nValidationIssue>,
    pub message_count: usize,
}

pub fn discover_source_locales(i18n_root: &Path) -> Result<Vec<String>> {
    let mut locales = Vec::new();
    for entry in fs::read_dir(i18n_root)
        .with_context(|| format!("failed to read i18n root {}", i18n_root.display()))?
    {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            locales.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    locales.sort();
    Ok(locales)
}

fn list_json_namespaces(locale_dir: &Path) -> Result<Vec<String>> {
    let mut namespaces = Vec::new();
    for entry in fs::read_dir(locale_dir)
        .with_context(|| format!("failed to read locale dir {}", locale_dir.display()))?
    {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".json")
            && entry.file_type()?.is_file()
        {
            namespaces.push(stem.to_string());
        }
    }
    namespaces.sort();
    Ok(namespaces)
}

fn flatten_messages(value: &Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    match value {
        Value::String(s) => {
            out.insert(prefix.to_string(), s.clone());
        }
        Value::Object(map) => {
            for (k, v) in map {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_messages(v, &next, out);
            }
        }
        _ => {}
    }
}

fn read_locale_messages(i18n_root: &Path, locale: &str) -> Result<BTreeMap<String, String>> {
    let locale_dir = i18n_root.join(locale);
    let mut messages = BTreeMap::new();
    for ns in list_json_namespaces(&locale_dir)? {
        let path = locale_dir.join(format!("{ns}.json"));
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;
        flatten_messages(&parsed, &ns, &mut messages);
    }
    Ok(messages)
}

/// Parses Vue-i18n message interpolation contract matching `scripts/lib/i18n-validation.mjs`.
pub fn parse_message_contract(message: &str) -> MessageContract {
    let mut invalid_literal_quotes = Vec::new();
    let mut literal_values = Vec::new();
    let mut message_without_literals = String::with_capacity(message.len());

    // Scan `{ '...' }` or `{ "..." }` literal interpolations (lazy match up to matching quote + `}`)
    let bytes = message.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && i + 1 < bytes.len()
            && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"')
        {
            let quote = bytes[i + 1];
            let content_start = i + 2;
            let mut j = content_start;
            let mut found = None;
            while j + 1 < bytes.len() {
                if bytes[j] == quote && bytes[j + 1] == b'}' {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end_quote) = found {
                let value = &message[content_start..end_quote];
                literal_values.push(value.to_string());
                if quote != b'\'' {
                    invalid_literal_quotes.push(quote as char);
                }
                let span_len = (end_quote + 2) - i;
                for _ in 0..span_len {
                    message_without_literals.push(' ');
                }
                i = end_quote + 2;
                continue;
            }
        }
        let ch = message[i..].chars().next().unwrap();
        message_without_literals.push(ch);
        i += ch.len_utf8();
    }

    let named_re = named_param_re();
    let list_re = list_param_re();

    let mut named: BTreeSet<String> = BTreeSet::new();
    for cap in named_re.captures_iter(&message_without_literals) {
        named.insert(cap[1].to_string());
    }
    let mut list: BTreeSet<String> = BTreeSet::new();
    for cap in list_re.captures_iter(&message_without_literals) {
        list.insert(cap[1].to_string());
    }
    literal_values.sort();

    MessageContract {
        named_parameters: named.into_iter().collect(),
        list_parameters: list.into_iter().collect(),
        literal_values,
        invalid_literal_quotes,
    }
}

impl MessageContract {
    fn summary(&self) -> MessageContractSummary {
        MessageContractSummary {
            named_parameters: self.named_parameters.clone(),
            list_parameters: self.list_parameters.clone(),
            literal_values: self.literal_values.clone(),
        }
    }
}

fn find_default_import(source: &str, namespace: &str) -> Option<String> {
    let escaped = regex::escape(namespace);
    let pat =
        format!(r#"(?m)^\s*import\s+([A-Za-z_$][\w$]*)\s+from\s+['"]\./{escaped}\.json['"]\s*$"#);
    let re = Regex::new(&pat).ok()?;
    re.captures(source).map(|c| c[1].to_string())
}

fn has_shorthand_export(export_body: &str, identifier: &str) -> bool {
    let escaped = regex::escape(identifier);
    let pat = format!(r"(?m)(?:^|,|\n)\s*{escaped}\s*(?:,|\n|$)");
    Regex::new(&pat)
        .map(|re| re.is_match(export_body))
        .unwrap_or(false)
}

pub fn validate_locale_namespace_registrations(
    i18n_root: &Path,
) -> Result<NamespaceValidationResult> {
    let mut issues = Vec::new();
    let mut namespace_registration_count = 0usize;
    let locales = discover_source_locales(i18n_root)?;
    let export_re = default_export_re();

    for locale in &locales {
        let locale_dir = i18n_root.join(locale);
        let namespaces = list_json_namespaces(&locale_dir)?;
        namespace_registration_count += namespaces.len();
        let index_path = locale_dir.join("index.ts");
        if !index_path.is_file() {
            issues.push(I18nValidationIssue::MissingIndex {
                locale: locale.clone(),
            });
            continue;
        }
        let source = normalize_line_endings(&fs::read_to_string(&index_path)?);
        let Some(export_body) = export_re.captures(&source).map(|c| c[1].to_string()) else {
            issues.push(I18nValidationIssue::MissingDefaultExport {
                locale: locale.clone(),
            });
            continue;
        };

        for ns in namespaces {
            let Some(identifier) = find_default_import(&source, &ns) else {
                issues.push(I18nValidationIssue::MissingImport {
                    locale: locale.clone(),
                    namespace: ns,
                });
                continue;
            };
            if !has_shorthand_export(&export_body, &identifier) {
                issues.push(I18nValidationIssue::MissingExport {
                    locale: locale.clone(),
                    namespace: ns,
                });
            }
        }
    }

    Ok(NamespaceValidationResult {
        issues,
        locale_count: locales.len(),
        namespace_registration_count,
    })
}

pub fn validate_locale_message_contracts(
    i18n_root: &Path,
    baseline_locale: &str,
) -> Result<MessageValidationResult> {
    let mut issues = Vec::new();
    let locales = discover_source_locales(i18n_root)?;
    if !locales.iter().any(|l| l == baseline_locale) {
        return Ok(MessageValidationResult {
            issues: vec![I18nValidationIssue::MissingBaselineLocale {
                locale: baseline_locale.to_string(),
            }],
            message_count: 0,
        });
    }

    let baseline_messages = read_locale_messages(i18n_root, baseline_locale)?;
    let baseline_contracts: BTreeMap<String, MessageContract> = baseline_messages
        .iter()
        .map(|(k, v)| (k.clone(), parse_message_contract(v)))
        .collect();

    for locale in &locales {
        let messages = read_locale_messages(i18n_root, locale)?;

        if locale != baseline_locale {
            for key in baseline_messages.keys() {
                if !messages.contains_key(key) {
                    issues.push(I18nValidationIssue::MissingMessage {
                        locale: locale.clone(),
                        key: key.clone(),
                    });
                }
            }
            for key in messages.keys() {
                if !baseline_messages.contains_key(key) {
                    issues.push(I18nValidationIssue::ExtraMessage {
                        locale: locale.clone(),
                        key: key.clone(),
                    });
                }
            }
        }

        for (key, msg) in &messages {
            let actual = parse_message_contract(msg);
            if !actual.invalid_literal_quotes.is_empty() {
                issues.push(I18nValidationIssue::InvalidLiteralInterpolation {
                    locale: locale.clone(),
                    key: key.clone(),
                });
            }
            if locale == baseline_locale {
                continue;
            }
            if let Some(expected) = baseline_contracts.get(key)
                && expected.summary() != actual.summary()
            {
                issues.push(I18nValidationIssue::MessageContractMismatch {
                    locale: locale.clone(),
                    key: key.clone(),
                    expected: expected.summary(),
                    actual: actual.summary(),
                });
            }
        }
    }

    Ok(MessageValidationResult {
        issues,
        message_count: baseline_messages.len(),
    })
}

/// Converts vue-i18n `{name}` placeholders to rust-i18n `%{name}`.
/// Preserves literal escaped braces (`'{'`, `'}'`), doubled `{{...}}`,
/// already-converted `%{...}`, and JSON-like objects (e.g. `{"a": 1}`).
pub fn convert_vue_i18n_to_rust_i18n(input: &str) -> String {
    // 1. Protect vue-i18n literal single-quoted braces `'{'` / `'}'`
    let mut literals: Vec<char> = Vec::new();
    let mut protected = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 < bytes.len()
            && bytes[i] == b'\''
            && (bytes[i + 1] == b'{' || bytes[i + 1] == b'}')
            && bytes[i + 2] == b'\''
        {
            let idx = literals.len();
            literals.push(bytes[i + 1] as char);
            protected.push_str(&format!("\0BRACE_{idx}\0"));
            i += 3;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        protected.push(ch);
        i += ch.len_utf8();
    }

    // 2. Replace `(^|[^%{])\{([A-Za-z0-9_]+)\}(?!\})` with `${prefix}%{${name}}`
    // Match exact JS regex semantics: the prefix char `[^%{]` is consumed as part of the match,
    // so an immediately adjacent `{b}` after `{a}` (where `pos == last_match_end && pos > 0`)
    // has no unconsumed prefix char and is left untouched.
    let mut converted = String::with_capacity(protected.len() + 8);
    let pbytes = protected.as_bytes();
    let mut pos = 0;
    let mut last_match_end = 0;
    while pos < pbytes.len() {
        if pbytes[pos] == b'{' {
            let allowed_prev = if pos == 0 {
                true
            } else {
                pos > last_match_end && !matches!(pbytes[pos - 1], b'%' | b'{')
            };
            if allowed_prev {
                let mut end = pos + 1;
                while end < pbytes.len()
                    && (pbytes[end].is_ascii_alphanumeric() || pbytes[end] == b'_')
                {
                    end += 1;
                }
                if end > pos + 1
                    && end < pbytes.len()
                    && pbytes[end] == b'}'
                    && pbytes.get(end + 1) != Some(&b'}')
                {
                    converted.push_str("%{");
                    converted.push_str(&protected[pos + 1..end]);
                    converted.push('}');
                    pos = end + 1;
                    last_match_end = pos;
                    continue;
                }
            }
        }
        let ch = protected[pos..].chars().next().unwrap();
        converted.push(ch);
        pos += ch.len_utf8();
    }

    // 3. Restore literal braces
    let mut out = String::with_capacity(converted.len());
    let mut rest = converted.as_str();
    while let Some(start) = rest.find("\0BRACE_") {
        out.push_str(&rest[..start]);
        let after_prefix = &rest[start + 7..];
        if let Some(end_null) = after_prefix.find('\0')
            && let Ok(idx) = after_prefix[..end_null].parse::<usize>()
            && let Some(&brace) = literals.get(idx)
        {
            out.push(brace);
            rest = &after_prefix[end_null + 1..];
            continue;
        }
        out.push_str("\0BRACE_");
        rest = after_prefix;
    }
    out.push_str(rest);
    out
}

#[derive(Default)]
struct ConvertStats {
    string_count: usize,
    plural_like_count: usize,
}

fn convert_node(value: &Value, stats: &mut ConvertStats) -> Value {
    match value {
        Value::String(s) => {
            if s.contains(" | ") {
                stats.plural_like_count += 1;
            }
            stats.string_count += 1;
            Value::String(convert_vue_i18n_to_rust_i18n(s))
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|v| convert_node(v, stats)).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), convert_node(&map[k], stats));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Extracts `const others = { ... }` string entries from `<locale>/index.ts` matching
/// `scripts/generate-nsh-locales.mjs`.
pub fn extract_others_from_index_ts(index_ts_path: &Path) -> Result<BTreeMap<String, String>> {
    if !index_ts_path.is_file() {
        return Ok(BTreeMap::new());
    }
    let source = normalize_line_endings(&fs::read_to_string(index_ts_path)?);
    let block_re = others_block_re();
    let Some(cap) = block_re.captures(&source) else {
        return Ok(BTreeMap::new());
    };
    let block = &cap[1];

    let mut out = BTreeMap::new();
    let key_re = others_key_re();
    let lines: Vec<&str> = block.lines().collect();
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        if let Some(kc) = key_re.captures(line) {
            let key = kc[1].to_string();
            let mut rhs = kc[2].trim();
            if rhs.is_empty() && idx + 1 < lines.len() {
                idx += 1;
                rhs = lines[idx].trim();
            }
            if let Some(val) = parse_js_string_literal(rhs) {
                out.insert(key, val);
            }
        }
        idx += 1;
    }
    Ok(out)
}

fn parse_js_string_literal(rhs: &str) -> Option<String> {
    let trimmed = rhs.trim_end_matches(',').trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if (quote != b'\'' && quote != b'"') || *bytes.last()? != quote {
        return None;
    }
    let raw = &trimmed[1..trimmed.len() - 1];
    let json_str = if quote == b'"' {
        format!("\"{raw}\"")
    } else {
        // Convert JS single-quoted string to valid JSON double-quoted string
        let mut escaped = String::with_capacity(raw.len() + 2);
        escaped.push('"');
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '\\' && i + 1 < chars.len() {
                if chars[i + 1] == '\'' {
                    escaped.push('\'');
                } else {
                    escaped.push('\\');
                    escaped.push(chars[i + 1]);
                }
                i += 2;
            } else if chars[i] == '"' {
                escaped.push_str("\\\"");
                i += 1;
            } else {
                escaped.push(chars[i]);
                i += 1;
            }
        }
        escaped.push('"');
        escaped
    };
    serde_json::from_str::<String>(&json_str)
        .ok()
        .or_else(|| Some(raw.to_string()))
}

fn build_locale_bundle(
    locale_dir: &Path,
    canonical_others: Option<&BTreeMap<String, String>>,
) -> Result<(Value, ConvertStats)> {
    let mut stats = ConvertStats::default();
    let mut merged = Map::new();

    for ns in list_json_namespaces(locale_dir)? {
        let path = locale_dir.join(format!("{ns}.json"));
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;
        merged.insert(ns, convert_node(&parsed, &mut stats));
    }

    let others = extract_others_from_index_ts(&locale_dir.join("index.ts"))?;
    let target_keys: Vec<String> = match canonical_others {
        Some(canon) => canon.keys().cloned().collect(),
        None => others.keys().cloned().collect(),
    };
    for key in target_keys {
        let value = others
            .get(&key)
            .or_else(|| canonical_others.and_then(|c| c.get(&key)));
        if let Some(val) = value {
            merged.insert(key, convert_node(&Value::String(val.clone()), &mut stats));
        }
    }

    Ok((Value::Object(merged), stats))
}

#[derive(Debug)]
pub struct LocalesSummary {
    pub locale_count: usize,
    pub file_count: usize,
    pub total_strings: usize,
    pub total_plural_like: usize,
}

pub fn generate_nsh_locales(
    i18n_root: &Path,
    out_root: &Path,
    check: bool,
) -> Result<LocalesSummary> {
    let locales = discover_source_locales(i18n_root)?;
    let canonical_others = extract_others_from_index_ts(&i18n_root.join("en-US/index.ts"))?;
    let canonical_opt = if canonical_others.is_empty() {
        None
    } else {
        Some(&canonical_others)
    };

    let mut expected_files: BTreeMap<String, String> = BTreeMap::new();
    let mut total_strings = 0usize;
    let mut total_plural_like = 0usize;

    for locale in &locales {
        let (bundle, stats) = build_locale_bundle(&i18n_root.join(locale), canonical_opt)?;
        let mut serialized = serde_json::to_string_pretty(&bundle)?;
        serialized.push('\n');
        total_strings += stats.string_count;
        total_plural_like += stats.plural_like_count;
        if locale == "en-US" {
            expected_files.insert("en.json".to_string(), serialized.clone());
        }
        expected_files.insert(format!("{locale}.json"), serialized);
    }

    if check {
        let mut diffs = Vec::new();
        if !out_root.is_dir() {
            diffs.push(format!("Missing output directory: {}", out_root.display()));
        } else {
            let mut existing = Vec::new();
            for entry in fs::read_dir(out_root)? {
                let name = entry?.file_name().to_string_lossy().into_owned();
                if name.ends_with(".json") {
                    existing.push(name);
                }
            }
            existing.sort();
            for file in &existing {
                if !expected_files.contains_key(file) {
                    diffs.push(format!("Unexpected stale locale file: {file}"));
                }
            }
            for (file, expected) in &expected_files {
                let full_path = out_root.join(file);
                if !full_path.is_file() {
                    diffs.push(format!("Missing locale file: {file}"));
                } else {
                    let actual = fs::read_to_string(&full_path)?;
                    if normalize_line_endings(&actual) != normalize_line_endings(expected) {
                        diffs.push(format!("Out-of-date locale file: {file}"));
                    }
                }
            }
        }

        if !diffs.is_empty() {
            bail!(
                "NSH locale files are out of sync with apps/desktop-nsh/i18n/:\n{}\nRun: cargo xtask locales",
                diffs
                    .iter()
                    .map(|d| format!("  - {d}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }

        return Ok(LocalesSummary {
            locale_count: locales.len(),
            file_count: expected_files.len(),
            total_strings,
            total_plural_like,
        });
    }

    fs::create_dir_all(out_root)?;
    for entry in fs::read_dir(out_root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") && !expected_files.contains_key(&name) {
            fs::remove_file(entry.path())?;
        }
    }
    for (file, content) in &expected_files {
        fs::write(out_root.join(file), content)?;
    }

    Ok(LocalesSummary {
        locale_count: locales.len(),
        file_count: expected_files.len(),
        total_strings,
        total_plural_like,
    })
}

pub fn run(repo_root: &Path, check: bool, skip_validate: bool) -> Result<()> {
    let i18n_root = repo_root.join("apps/desktop-nsh/i18n");
    let out_root = repo_root.join("apps/desktop-nsh/locales");

    if !skip_validate {
        let ns_res = validate_locale_namespace_registrations(&i18n_root)?;
        let msg_res = validate_locale_message_contracts(&i18n_root, "en-US")?;
        let mut issues = ns_res.issues;
        issues.extend(msg_res.issues);
        if !issues.is_empty() {
            let formatted = issues
                .iter()
                .map(|i| format!("- {}", i.format()))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("i18n validation failed:\n{formatted}");
        }
        println!(
            "i18n validation passed: {} locales, {} namespace registrations, {} source message contracts",
            ns_res.locale_count, ns_res.namespace_registration_count, msg_res.message_count
        );
    }

    let summary = generate_nsh_locales(&i18n_root, &out_root, check)?;
    println!(
        "NSH locales {}: {} source locales -> {} files ({} entries, {} pipe-separated strings preserved).",
        if check { "check passed" } else { "generated" },
        summary.locale_count,
        summary.file_count,
        summary.total_strings,
        summary.total_plural_like
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn converts_vue_i18n_placeholders_preserving_escaped_braces_and_json() {
        assert_eq!(
            convert_vue_i18n_to_rust_i18n("Hello {name}, {count} items"),
            "Hello %{name}, %{count} items"
        );
        assert_eq!(
            convert_vue_i18n_to_rust_i18n("Already %{name}"),
            "Already %{name}"
        );
        assert_eq!(
            convert_vue_i18n_to_rust_i18n("Literal '{' and '}' braces"),
            "Literal { and } braces"
        );
        assert_eq!(
            convert_vue_i18n_to_rust_i18n("Double {{raw}} preserved"),
            "Double {{raw}} preserved"
        );
        assert_eq!(
            convert_vue_i18n_to_rust_i18n(r#"Example: {"key": "value"}"#),
            r#"Example: {"key": "value"}"#
        );
        assert_eq!(
            convert_vue_i18n_to_rust_i18n("like {openBrace}{openBrace}v{closeBrace}{closeBrace}"),
            "like %{openBrace}{openBrace}v%{closeBrace}{closeBrace}"
        );
    }

    #[test]
    fn generates_and_checks_synthetic_multi_locale_tree() {
        let tmp = TempDir::new().unwrap();
        let src_root = tmp.path().join("src");
        let out_root = tmp.path().join("out");
        fs::create_dir_all(src_root.join("en-US")).unwrap();
        fs::create_dir_all(src_root.join("zh-CN")).unwrap();
        fs::write(
            src_root.join("en-US/common.json"),
            r#"{"greeting":"Hi {user}"}"#,
        )
        .unwrap();
        fs::write(
            src_root.join("zh-CN/common.json"),
            r#"{"greeting":"你好 {user}"}"#,
        )
        .unwrap();

        let generated = generate_nsh_locales(&src_root, &out_root, false).unwrap();
        assert_eq!(generated.locale_count, 2);
        assert_eq!(generated.file_count, 3);

        let zh: Value =
            serde_json::from_str(&fs::read_to_string(out_root.join("zh-CN.json")).unwrap())
                .unwrap();
        assert_eq!(zh["common"]["greeting"], "你好 %{user}");

        generate_nsh_locales(&src_root, &out_root, true).unwrap();
    }

    #[test]
    fn passes_check_with_windows_crlf_and_detects_real_drift() {
        let tmp = TempDir::new().unwrap();
        let src_root = tmp.path().join("src");
        let out_root = tmp.path().join("out");
        fs::create_dir_all(src_root.join("en-US")).unwrap();
        fs::write(
            src_root.join("en-US/common.json"),
            "{\r\n  \"greeting\": \"Hi {user}\"\r\n}\r\n",
        )
        .unwrap();
        fs::write(
            src_root.join("en-US/index.ts"),
            "const others = {\r\n  appName: 'DeepChat'\r\n}\r\n",
        )
        .unwrap();

        generate_nsh_locales(&src_root, &out_root, false).unwrap();

        for entry in fs::read_dir(&out_root).unwrap() {
            let p = entry.unwrap().path();
            let crlf = fs::read_to_string(&p).unwrap().replace('\n', "\r\n");
            fs::write(&p, crlf).unwrap();
        }
        generate_nsh_locales(&src_root, &out_root, true).unwrap();

        let en_path = out_root.join("en-US.json");
        let drifted = fs::read_to_string(&en_path)
            .unwrap()
            .replace("Hi %{user}", "Drifted %{user}");
        fs::write(&en_path, drifted).unwrap();
        let err = generate_nsh_locales(&src_root, &out_root, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Out-of-date locale file: en-US.json"), "{err}");
    }

    #[test]
    fn validates_namespace_imports_and_exports_independently() {
        let tmp = TempDir::new().unwrap();
        let en = tmp.path().join("en-US");
        fs::create_dir_all(&en).unwrap();
        fs::write(en.join("common.json"), "{}").unwrap();
        fs::write(en.join("traceDialog.json"), "{}").unwrap();
        fs::write(en.join("orphan.json"), "{}").unwrap();
        fs::write(
            en.join("index.ts"),
            [
                "import common from './common.json'",
                "import traceDialog from './traceDialog.json'",
                "",
                "export default {",
                "  common",
                "}",
            ]
            .join("\n"),
        )
        .unwrap();

        let res = validate_locale_namespace_registrations(tmp.path()).unwrap();
        assert_eq!(
            res.issues,
            vec![
                I18nValidationIssue::MissingImport {
                    locale: "en-US".into(),
                    namespace: "orphan".into()
                },
                I18nValidationIssue::MissingExport {
                    locale: "en-US".into(),
                    namespace: "traceDialog".into()
                }
            ]
        );
    }

    #[test]
    fn validates_missing_extra_and_message_contracts() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("en-US")).unwrap();
        fs::create_dir_all(tmp.path().join("fr-FR")).unwrap();
        fs::write(
            tmp.path().join("en-US/common.json"),
            r#"{"present":"Present","missing":"Missing"}"#,
        )
        .unwrap();
        fs::write(
            tmp.path().join("fr-FR/common.json"),
            r#"{"present":"Présent","extra":"En trop"}"#,
        )
        .unwrap();
        let res = validate_locale_message_contracts(tmp.path(), "en-US").unwrap();
        assert_eq!(
            res.issues,
            vec![
                I18nValidationIssue::MissingMessage {
                    locale: "fr-FR".into(),
                    key: "common.missing".into()
                },
                I18nValidationIssue::ExtraMessage {
                    locale: "fr-FR".into(),
                    key: "common.extra".into()
                }
            ]
        );

        let tmp2 = TempDir::new().unwrap();
        for loc in ["en-US", "es-ES", "zh-HK"] {
            fs::create_dir_all(tmp2.path().join(loc)).unwrap();
        }
        fs::write(
            tmp2.path().join("en-US/common.json"),
            r#"{"message":"Use {'{'}query{'}'}"}"#,
        )
        .unwrap();
        fs::write(
            tmp2.path().join("es-ES/common.json"),
            r#"{"message":"Usa {query}"}"#,
        )
        .unwrap();
        fs::write(
            tmp2.path().join("zh-HK/common.json"),
            r#"{"message":"使用 {\"{\"}query{\"}\"}"}"#,
        )
        .unwrap();
        let res2 = validate_locale_message_contracts(tmp2.path(), "en-US").unwrap();
        assert_eq!(
            res2.issues,
            vec![
                I18nValidationIssue::MessageContractMismatch {
                    locale: "es-ES".into(),
                    key: "common.message".into(),
                    expected: MessageContractSummary {
                        named_parameters: vec![],
                        list_parameters: vec![],
                        literal_values: vec!["{".into(), "}".into()],
                    },
                    actual: MessageContractSummary {
                        named_parameters: vec!["query".into()],
                        list_parameters: vec![],
                        literal_values: vec![],
                    },
                },
                I18nValidationIssue::InvalidLiteralInterpolation {
                    locale: "zh-HK".into(),
                    key: "common.message".into(),
                }
            ]
        );
    }
}
