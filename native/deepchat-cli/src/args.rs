use crate::contracts::{
    ATTACHMENT_PDF_OCR_MAX_TOKENS, AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES, CliCommandTimeoutClass,
    CliContract, OCR_EXTRACTION_MAX_INPUT_BYTES, PDF_PAGE_COUNT_SANITY_LIMIT,
    PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS, RUN_MAX_MESSAGE_PAGE_SIZE, SKILL_ARCHIVE_MAX_INPUT_BYTES,
    get_cli_command_definition, is_valid_artifact_id, is_valid_message_page_cursor,
    is_valid_run_id,
};
use crate::errors::CliUsageError;
use crate::protocol::{
    LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS, MAX_SAFE_INTEGER_U64, is_valid_event_cursor,
};
use serde_json::{Map, Number, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const CLI_OUTPUT_ENV: &str = "DEEPCHAT_CLI_OUTPUT";
pub const CLI_TIMEOUT_ENV: &str = "DEEPCHAT_CLI_TIMEOUT_MS";
pub const DEFAULT_CLI_TIMEOUT_MS: u64 = 30_000;
pub const MAX_CLI_TIMEOUT_MS: u64 = LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS;
pub const DEFAULT_COMPUTE_TIMEOUT_MS: u64 = MAX_CLI_TIMEOUT_MS;
pub const DEFAULT_MUTATION_TIMEOUT_MS: u64 = 10 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliOutputMode {
    Text,
    Json,
    Jsonl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliCommandOperation {
    Rpc,
    Stream,
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCliArguments {
    pub domain: String,
    pub verb: String,
    pub contract: Option<CliContract>,
    pub output_mode: CliOutputMode,
    pub timeout_ms: u64,
    pub help_requested: bool,
    pub operation: CliCommandOperation,
    pub params: Value,
    pub input_path: Option<String>,
    pub upload_max_bytes: Option<u64>,
    pub output_path: Option<String>,
    pub user_data_dir: Option<String>,
    pub overwrite: bool,
    pub read_stdin: bool,
}

fn parse_boolean(value: &str, source: &str) -> Result<Value, CliUsageError> {
    match value {
        "true" => Ok(Value::Bool(true)),
        "false" => Ok(Value::Bool(false)),
        _ => Err(CliUsageError::new(format!(
            "{source} must be true or false"
        ))),
    }
}

fn canonical_json_number(parsed: f64) -> Option<Value> {
    if !parsed.is_finite() {
        return None;
    }
    if parsed.fract() == 0.0 && parsed.abs() <= MAX_SAFE_INTEGER_U64 as f64 {
        if parsed >= 0.0 {
            return Some(Value::Number(Number::from(parsed as u64)));
        }
        return Some(Value::Number(Number::from(parsed as i64)));
    }
    Number::from_f64(parsed).map(Value::Number)
}

fn parse_number_in_range(
    value: &str,
    source: &str,
    minimum: f64,
    maximum: f64,
    integer: bool,
) -> Result<Value, CliUsageError> {
    let trimmed = value.trim();
    let parsed: f64 = if trimmed.is_empty() {
        f64::NAN
    } else {
        trimmed.parse().unwrap_or(f64::NAN)
    };
    let is_safe_int =
        parsed.is_finite() && parsed.fract() == 0.0 && parsed.abs() <= MAX_SAFE_INTEGER_U64 as f64;
    if !parsed.is_finite() || (integer && !is_safe_int) || parsed < minimum || parsed > maximum {
        let qualifier = if integer { "an integer" } else { "a number" };
        let min_str = format_bound(minimum);
        let max_str = format_bound(maximum);
        return Err(CliUsageError::new(format!(
            "{source} must be {qualifier} between {min_str} and {max_str}"
        )));
    }
    canonical_json_number(parsed)
        .ok_or_else(|| CliUsageError::new(format!("{source} must be a finite number")))
}

fn format_bound(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn looks_like_json_number(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if bytes[i] == b'-' {
        i += 1;
        if i >= bytes.len() {
            return false;
        }
    }
    if bytes[i] == b'0' {
        i += 1;
    } else if bytes[i].is_ascii_digit() {
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    } else {
        return false;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == bytes.len()
}

fn parse_setting_value_option(value: &str) -> Result<Value, CliUsageError> {
    let candidate = if value == "true"
        || value == "false"
        || value == "null"
        || looks_like_json_number(value)
        || value.starts_with('"')
    {
        let parsed: Value = serde_json::from_str(value)
            .map_err(|_| CliUsageError::new("--value contains invalid JSON"))?;
        match parsed {
            Value::Number(ref n) => n
                .as_f64()
                .and_then(canonical_json_number)
                .ok_or_else(|| CliUsageError::new("--value must be a JSON scalar"))?,
            other => other,
        }
    } else {
        Value::String(value.to_string())
    };
    if matches!(candidate, Value::Object(_) | Value::Array(_)) {
        return Err(CliUsageError::new("--value must be a JSON scalar"));
    }
    Ok(candidate)
}

fn parse_domain_option_value(name: &str, value: &str) -> Result<Option<Value>, CliUsageError> {
    let parsed = match name {
        "id" => {
            if !is_valid_artifact_id(value) {
                return Err(CliUsageError::new(
                    "--id is not a valid artifact identifier",
                ));
            }
            Value::String(value.to_string())
        }
        "artifact" => {
            if !is_valid_artifact_id(value) {
                return Err(CliUsageError::new(
                    "--artifact is not a valid artifact identifier",
                ));
            }
            Value::String(value.to_string())
        }
        "run" => {
            if !is_valid_run_id(value) {
                return Err(CliUsageError::new("--run is not a valid run identifier"));
            }
            Value::String(value.to_string())
        }
        "cursor" => {
            if value.chars().count() > 4_096 {
                return Err(CliUsageError::new("--cursor exceeds its character limit"));
            }
            Value::String(value.to_string())
        }
        "mime" => {
            let normalized = value.trim().to_ascii_lowercase();
            if normalized.is_empty() {
                return Err(CliUsageError::new("--mime must not be empty"));
            }
            Value::String(normalized)
        }
        "max-turns" => parse_number_in_range(value, "--max-turns", 1.0, 100.0, true)?,
        "limit" => parse_number_in_range(
            value,
            "--limit",
            1.0,
            RUN_MAX_MESSAGE_PAGE_SIZE as f64,
            true,
        )?,
        "temperature" => parse_number_in_range(value, "--temperature", 0.0, 2.0, false)?,
        "max-tokens" => parse_number_in_range(value, "--max-tokens", 1.0, 1_000_000.0, true)?,
        "compression" => parse_number_in_range(value, "--compression", 0.0, 100.0, true)?,
        "duration" => parse_number_in_range(value, "--duration", -1.0, 3_600.0, true)?,
        "watermark" => parse_boolean(value, "--watermark")?,
        "audio" => parse_boolean(value, "--audio")?,
        "speed" => parse_number_in_range(value, "--speed", 0.25, 4.0, false)?,
        "enabled" => parse_boolean(value, "--enabled")?,
        "value" => parse_setting_value_option(value)?,
        "page-count" => parse_number_in_range(
            value,
            "--page-count",
            1.0,
            PDF_PAGE_COUNT_SANITY_LIMIT as f64,
            true,
        )?,
        "out" | "file" | "provider" | "model" | "prompt" | "text" | "system" | "title"
        | "project-dir" | "skills" | "disable-tools" | "size" | "quality" | "format"
        | "background" | "moderation" | "seconds" | "ratio" | "resolution" | "voice"
        | "instructions" | "agent" | "url" | "name" | "api-type" | "base-url" | "key" | "keys"
        | "backend" | "query" | "target" => Value::String(value.to_string()),
        _ => return Ok(None),
    };
    Ok(Some(parsed))
}

fn is_flag_domain_option(name: &str) -> bool {
    matches!(name, "overwrite" | "stdin" | "enabled-only")
}

fn parameter_alias(name: &str) -> &str {
    match name {
        "provider" => "providerId",
        "model" => "modelId",
        "agent" => "agentId",
        "run" => "runId",
        "artifact" => "artifactId",
        "system" => "systemPrompt",
        "project-dir" => "projectDir",
        "api-type" => "apiType",
        "base-url" => "baseUrl",
        "max-turns" => "maxTurns",
        "max-tokens" => "maxTokens",
        "page-count" => "sourcePageCountHint",
        other => other,
    }
}

fn media_option_aliases(command_key: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match command_key {
        "image generate" => Some(&[
            ("size", "size"),
            ("quality", "quality"),
            ("format", "outputFormat"),
            ("compression", "outputCompression"),
            ("background", "background"),
            ("moderation", "moderation"),
        ]),
        "video generate" => Some(&[
            ("seconds", "seconds"),
            ("size", "size"),
            ("ratio", "ratio"),
            ("duration", "duration"),
            ("resolution", "resolution"),
            ("watermark", "watermark"),
            ("audio", "generateAudio"),
        ]),
        "audio speak" => Some(&[
            ("voice", "voice"),
            ("format", "responseFormat"),
            ("speed", "speed"),
            ("instructions", "instructions"),
        ]),
        _ => None,
    }
}

struct RpcInputSpec {
    required: &'static [&'static str],
    fields: Option<&'static [&'static str]>,
    aliases: &'static [(&'static str, &'static str)],
    constants: &'static [(&'static str, &'static str)],
    bool_constants: &'static [(&'static str, bool)],
    stdin: bool,
}

fn rpc_input_spec(command_key: &str) -> Option<RpcInputSpec> {
    const PROVIDER: &[&str] = &["provider"];
    const MODEL: &[&str] = &["provider", "model"];
    const SKILL_REQ: &[&str] = &["name"];
    const SKILL_FIELDS: &[&str] = &["agent", "name"];
    const SERVER_REQ: &[&str] = &["name"];
    const SERVER_ALIAS: &[(&str, &str)] = &[("name", "serverName")];

    Some(match command_key {
        "provider test" => RpcInputSpec {
            required: PROVIDER,
            fields: Some(MODEL),
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        "provider remove" | "model list" => RpcInputSpec {
            required: PROVIDER,
            fields: None,
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        "provider set-credential" => RpcInputSpec {
            required: PROVIDER,
            fields: None,
            aliases: &[],
            constants: &[("action", "set"), ("kind", "api-key")],
            bool_constants: &[],
            stdin: true,
        },
        "provider clear-credential" => RpcInputSpec {
            required: PROVIDER,
            fields: None,
            aliases: &[],
            constants: &[("action", "clear"), ("kind", "api-key")],
            bool_constants: &[],
            stdin: false,
        },
        "model config-get" | "model config-reset" => RpcInputSpec {
            required: MODEL,
            fields: None,
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        "model config-set" => RpcInputSpec {
            required: MODEL,
            fields: None,
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: true,
        },
        "model enable" => RpcInputSpec {
            required: MODEL,
            fields: None,
            aliases: &[],
            constants: &[],
            bool_constants: &[("enabled", true)],
            stdin: false,
        },
        "model disable" => RpcInputSpec {
            required: MODEL,
            fields: None,
            aliases: &[],
            constants: &[],
            bool_constants: &[("enabled", false)],
            stdin: false,
        },
        "skill list" => RpcInputSpec {
            required: &[],
            fields: Some(&["agent"]),
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        "skill enable" => RpcInputSpec {
            required: SKILL_REQ,
            fields: Some(SKILL_FIELDS),
            aliases: &[],
            constants: &[],
            bool_constants: &[("enabled", true)],
            stdin: false,
        },
        "skill disable" => RpcInputSpec {
            required: SKILL_REQ,
            fields: Some(SKILL_FIELDS),
            aliases: &[],
            constants: &[],
            bool_constants: &[("enabled", false)],
            stdin: false,
        },
        "skill remove" => RpcInputSpec {
            required: SKILL_REQ,
            fields: Some(SKILL_FIELDS),
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        "mcp add" | "mcp update" => RpcInputSpec {
            required: SERVER_REQ,
            fields: None,
            aliases: SERVER_ALIAS,
            constants: &[],
            bool_constants: &[],
            stdin: true,
        },
        "mcp enable" => RpcInputSpec {
            required: SERVER_REQ,
            fields: None,
            aliases: SERVER_ALIAS,
            constants: &[],
            bool_constants: &[("enabled", true)],
            stdin: false,
        },
        "mcp disable" => RpcInputSpec {
            required: SERVER_REQ,
            fields: None,
            aliases: SERVER_ALIAS,
            constants: &[],
            bool_constants: &[("enabled", false)],
            stdin: false,
        },
        "mcp start" | "mcp stop" | "mcp remove" => RpcInputSpec {
            required: SERVER_REQ,
            fields: None,
            aliases: SERVER_ALIAS,
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        "tool describe" => RpcInputSpec {
            required: &["target"],
            fields: None,
            aliases: &[],
            constants: &[],
            bool_constants: &[],
            stdin: false,
        },
        _ => return None,
    })
}

const PROVIDER_UPDATE_FIELDS: &[&str] = &["name", "api-type", "base-url", "enabled"];

fn command_domain_options(command_key: &str) -> &'static [&'static str] {
    match command_key {
        "artifact describe" | "artifact delete" => &["id"],
        "artifact get" => &["id", "out", "overwrite"],
        "model invoke" => &[
            "provider",
            "model",
            "prompt",
            "system",
            "temperature",
            "max-tokens",
            "stdin",
        ],
        "image generate" => &[
            "provider",
            "model",
            "prompt",
            "stdin",
            "size",
            "quality",
            "format",
            "compression",
            "background",
            "moderation",
        ],
        "video generate" => &[
            "provider",
            "model",
            "prompt",
            "stdin",
            "seconds",
            "size",
            "ratio",
            "duration",
            "resolution",
            "watermark",
            "audio",
        ],
        "audio speak" => &[
            "provider",
            "model",
            "text",
            "stdin",
            "voice",
            "format",
            "speed",
            "instructions",
        ],
        "audio transcribe" => &["provider", "model", "file", "artifact", "mime"],
        "ocr extract" => &[
            "file",
            "artifact",
            "mime",
            "backend",
            "page-count",
            "max-tokens",
        ],
        "provider list" => &["enabled-only"],
        "provider add" => PROVIDER_UPDATE_FIELDS,
        "provider update" => &["provider", "name", "api-type", "base-url", "enabled"],
        "settings get" => &["keys"],
        "settings set" => &["key", "value"],
        "skill install" => &["agent", "file", "url", "overwrite"],
        "agent run" => &[
            "prompt",
            "stdin",
            "agent",
            "provider",
            "model",
            "system",
            "title",
            "project-dir",
            "skills",
            "disable-tools",
            "max-turns",
        ],
        "run get" | "run watch" => &["run", "cursor", "limit"],
        "run cancel" => &["run"],
        "tool search" => &["query", "limit"],
        _ => &[],
    }
}

fn infer_audio_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "aac" => Some("audio/aac"),
        "amr" => Some("audio/amr"),
        "flac" => Some("audio/flac"),
        "m4a" | "mp4" => Some("audio/mp4"),
        "mp3" => Some("audio/mpeg"),
        "ogg" | "opus" => Some("audio/ogg"),
        "wav" => Some("audio/wav"),
        "webm" => Some("audio/webm"),
        _ => None,
    }
}

fn infer_ocr_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "bmp" => Some("image/bmp"),
        "gif" => Some("image/gif"),
        "jpeg" | "jpg" => Some("image/jpeg"),
        "pdf" => Some("application/pdf"),
        "png" => Some("image/png"),
        "tif" | "tiff" => Some("image/tiff"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn resolve_input_mime_type(
    file_path: &str,
    explicit_mime: Option<&str>,
    is_audio: bool,
) -> Result<String, CliUsageError> {
    if let Some(m) = explicit_mime {
        return Ok(m.to_string());
    }
    let ext = Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let inferred = if is_audio {
        infer_audio_mime(&ext)
    } else {
        infer_ocr_mime(&ext)
    };
    inferred
        .map(String::from)
        .ok_or_else(|| CliUsageError::new("Cannot infer input MIME type; provide --mime <type>"))
}

fn parse_output_mode(value: Option<&str>) -> Result<CliOutputMode, CliUsageError> {
    let Some(raw) = value else {
        return Ok(CliOutputMode::Text);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(CliOutputMode::Text);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "text" => Ok(CliOutputMode::Text),
        "json" => Ok(CliOutputMode::Json),
        "jsonl" => Ok(CliOutputMode::Jsonl),
        _ => Err(CliUsageError::new(format!(
            "{CLI_OUTPUT_ENV} must be text, json, or jsonl"
        ))),
    }
}

pub fn infer_cli_output_mode(argv: &[String], env: &BTreeMap<String, String>) -> CliOutputMode {
    let (Some(a0), Some(a1)) = (argv.first(), argv.get(1)) else {
        return CliOutputMode::Text;
    };
    if a0.starts_with('-') || a1.starts_with('-') {
        return CliOutputMode::Text;
    }
    for arg in &argv[2..] {
        if arg == "--json" {
            return CliOutputMode::Json;
        }
        if arg == "--jsonl" {
            return CliOutputMode::Jsonl;
        }
    }
    parse_output_mode(env.get(CLI_OUTPUT_ENV).map(String::as_str)).unwrap_or(CliOutputMode::Text)
}

fn parse_timeout(value: &str, source: &str) -> Result<u64, CliUsageError> {
    if value.is_empty()
        || !value.starts_with(|c: char| ('1'..='9').contains(&c))
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(CliUsageError::new(format!(
            "{source} must be a positive integer in milliseconds"
        )));
    }
    let timeout_ms: u64 = value.parse().map_err(|_| {
        CliUsageError::new(format!("{source} must not exceed {MAX_CLI_TIMEOUT_MS}"))
    })?;
    if timeout_ms > MAX_CLI_TIMEOUT_MS {
        return Err(CliUsageError::new(format!(
            "{source} must not exceed {MAX_CLI_TIMEOUT_MS}"
        )));
    }
    Ok(timeout_ms)
}

fn parse_identifier_list(value: &str, source: &str) -> Result<Vec<String>, CliUsageError> {
    let items: Vec<String> = value
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return Err(CliUsageError::new(format!(
            "{source} must contain at least one identifier"
        )));
    }
    if items.len() > 128 {
        return Err(CliUsageError::new(format!(
            "{source} accepts at most 128 identifiers"
        )));
    }
    let unique: BTreeSet<&str> = items.iter().map(String::as_str).collect();
    if unique.len() != items.len() {
        return Err(CliUsageError::new(format!(
            "{source} must not contain duplicate identifiers"
        )));
    }
    Ok(items)
}

fn parse_message_page_cursor(value: &str) -> Result<Value, CliUsageError> {
    let candidate: Value = serde_json::from_str(value)
        .map_err(|_| CliUsageError::new("--cursor must be a JSON message cursor"))?;
    if !is_valid_message_page_cursor(&candidate) {
        return Err(CliUsageError::new("--cursor must be a JSON message cursor"));
    }
    Ok(candidate)
}

fn path_basename(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let idx = trimmed.rfind(['/', '\\']);
    match idx {
        Some(pos) => trimmed[pos + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

pub fn parse_cli_arguments(
    argv: &[String],
    env: &BTreeMap<String, String>,
) -> Result<ParsedCliArguments, CliUsageError> {
    if argv.first().map(String::as_str) == Some("help") {
        if argv.len() != 1 {
            return Err(CliUsageError::new("Expected: deepchat help"));
        }
        return Ok(ParsedCliArguments {
            domain: "help".to_string(),
            verb: String::new(),
            contract: None,
            output_mode: parse_output_mode(env.get(CLI_OUTPUT_ENV).map(String::as_str))?,
            timeout_ms: DEFAULT_CLI_TIMEOUT_MS,
            help_requested: true,
            operation: CliCommandOperation::Rpc,
            params: json!({}),
            input_path: None,
            upload_max_bytes: None,
            output_path: None,
            user_data_dir: None,
            overwrite: false,
            read_stdin: false,
        });
    }

    let (Some(domain), Some(verb)) = (argv.first(), argv.get(1)) else {
        return Err(CliUsageError::new(
            "Expected: deepchat <domain> <verb> [options]",
        ));
    };
    if domain.is_empty() || verb.is_empty() || domain.starts_with('-') || verb.starts_with('-') {
        return Err(CliUsageError::new(
            "Expected: deepchat <domain> <verb> [options]",
        ));
    }

    let command_key = format!("{domain} {verb}");
    let command_def = get_cli_command_definition(domain, verb)
        .ok_or_else(|| CliUsageError::new(format!("Unknown command: deepchat {domain} {verb}")))?;
    let mut contract = command_def.contract;

    let mut output_mode = parse_output_mode(env.get(CLI_OUTPUT_ENV).map(String::as_str))?;
    let mut explicit_output_mode: Option<CliOutputMode> = None;
    let mut timeout_ms =
        if let Some(env_timeout) = env.get(CLI_TIMEOUT_ENV).filter(|s| !s.is_empty()) {
            parse_timeout(env_timeout, CLI_TIMEOUT_ENV)?
        } else {
            match command_def.timeout_class {
                CliCommandTimeoutClass::LongRunning => DEFAULT_COMPUTE_TIMEOUT_MS,
                CliCommandTimeoutClass::ApprovedMutation => DEFAULT_MUTATION_TIMEOUT_MS,
                CliCommandTimeoutClass::Standard => DEFAULT_CLI_TIMEOUT_MS,
            }
        };
    let mut timeout_seen = false;
    let mut user_data_dir: Option<String> = None;
    let mut help_requested = false;
    let mut domain_values: BTreeMap<String, Value> = BTreeMap::new();

    let read_option_value =
        |argument: &str, index: usize| -> Result<(String, usize), CliUsageError> {
            if let Some(eq) = argument.find('=') {
                let value = &argument[eq + 1..];
                if value.is_empty() {
                    return Err(CliUsageError::new(format!(
                        "Missing value for {}",
                        &argument[..eq]
                    )));
                }
                return Ok((value.to_string(), index));
            }
            let Some(value) = argv.get(index + 1) else {
                return Err(CliUsageError::new(format!("Missing value for {argument}")));
            };
            if value.is_empty() || value.starts_with("--") {
                return Err(CliUsageError::new(format!("Missing value for {argument}")));
            }
            Ok((value.clone(), index + 1))
        };

    let mut index = 2usize;
    while index < argv.len() {
        let argument = &argv[index];
        if argument == "--json" || argument == "--jsonl" {
            let next_mode = if argument == "--json" {
                CliOutputMode::Json
            } else {
                CliOutputMode::Jsonl
            };
            if let Some(prev) = explicit_output_mode
                && prev != next_mode
            {
                return Err(CliUsageError::new(
                    "--json and --jsonl are mutually exclusive",
                ));
            }
            explicit_output_mode = Some(next_mode);
            output_mode = next_mode;
            index += 1;
            continue;
        }
        if argument == "--help" {
            if help_requested {
                return Err(CliUsageError::new("--help may be specified only once"));
            }
            help_requested = true;
            index += 1;
            continue;
        }
        if argument == "--timeout" {
            if timeout_seen {
                return Err(CliUsageError::new("--timeout may be specified only once"));
            }
            let Some(val) = argv.get(index + 1) else {
                return Err(CliUsageError::new("Missing value for --timeout"));
            };
            if val.is_empty() || val.starts_with("--") {
                return Err(CliUsageError::new("Missing value for --timeout"));
            }
            timeout_ms = parse_timeout(val, "--timeout")?;
            timeout_seen = true;
            index += 2;
            continue;
        }
        if let Some(raw_timeout) = argument.strip_prefix("--timeout=") {
            if timeout_seen {
                return Err(CliUsageError::new("--timeout may be specified only once"));
            }
            timeout_ms = parse_timeout(raw_timeout, "--timeout")?;
            timeout_seen = true;
            index += 1;
            continue;
        }
        if argument == "--user-data-dir" || argument.starts_with("--user-data-dir=") {
            if user_data_dir.is_some() {
                return Err(CliUsageError::new(
                    "--user-data-dir may be specified only once",
                ));
            }
            let (val, next_idx) = read_option_value(argument, index)?;
            if val.trim().is_empty() || val.contains('\0') {
                return Err(CliUsageError::new("--user-data-dir must be a valid path"));
            }
            user_data_dir = Some(val);
            index = next_idx + 1;
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--") {
            let eq_idx = rest.find('=');
            let option_name = match eq_idx {
                Some(eq) => &rest[..eq],
                None => rest,
            };
            if is_flag_domain_option(option_name) && eq_idx.is_none() {
                if domain_values.contains_key(option_name) {
                    return Err(CliUsageError::new(format!(
                        "--{option_name} may be specified only once"
                    )));
                }
                domain_values.insert(option_name.to_string(), Value::Bool(true));
                index += 1;
                continue;
            }
            let is_known_value_opt = matches!(
                option_name,
                "id" | "out"
                    | "file"
                    | "artifact"
                    | "run"
                    | "cursor"
                    | "mime"
                    | "provider"
                    | "model"
                    | "prompt"
                    | "text"
                    | "system"
                    | "title"
                    | "project-dir"
                    | "skills"
                    | "disable-tools"
                    | "max-turns"
                    | "limit"
                    | "temperature"
                    | "max-tokens"
                    | "size"
                    | "quality"
                    | "format"
                    | "compression"
                    | "background"
                    | "moderation"
                    | "seconds"
                    | "ratio"
                    | "duration"
                    | "resolution"
                    | "watermark"
                    | "audio"
                    | "voice"
                    | "speed"
                    | "instructions"
                    | "agent"
                    | "url"
                    | "name"
                    | "api-type"
                    | "base-url"
                    | "enabled"
                    | "key"
                    | "keys"
                    | "value"
                    | "backend"
                    | "query"
                    | "target"
                    | "page-count"
            );
            if is_known_value_opt {
                if domain_values.contains_key(option_name) {
                    return Err(CliUsageError::new(format!(
                        "--{option_name} may be specified only once"
                    )));
                }
                let (val_str, next_idx) = read_option_value(argument, index)?;
                if let Some(parsed_val) = parse_domain_option_value(option_name, &val_str)? {
                    domain_values.insert(option_name.to_string(), parsed_val);
                    index = next_idx + 1;
                    continue;
                }
            }
        }
        return Err(CliUsageError::new(format!(
            "Unknown option after {domain} {verb}: {argument}"
        )));
    }

    let get_string =
        |name: &str| -> Option<&str> { domain_values.get(name).and_then(Value::as_str) };
    let input_path = get_string("file").map(String::from);
    let output_path = get_string("out").map(String::from);
    let overwrite = domain_values.contains_key("overwrite");
    let read_stdin = domain_values.contains_key("stdin")
        || command_key == "tool call"
        || command_key == "tool batch";

    let requires = |valid: bool, requirement: &str| -> Result<bool, CliUsageError> {
        if !valid && !help_requested {
            return Err(CliUsageError::new(format!(
                "deepchat {command_key} requires {requirement}"
            )));
        }
        Ok(valid)
    };
    let require_all = |names: &[&str]| -> Result<bool, CliUsageError> {
        let valid = names.iter().all(|name| domain_values.contains_key(*name));
        let req = names
            .iter()
            .map(|name| format!("--{name}"))
            .collect::<Vec<_>>()
            .join(" and ");
        requires(valid, &req)
    };
    let require_one = |left: &str, right: &str| -> Result<bool, CliUsageError> {
        let valid = domain_values.contains_key(left) != domain_values.contains_key(right);
        requires(valid, &format!("exactly one of --{left} or --{right}"))
    };
    let project_with = |names: &[&str], custom_aliases: &[(&str, &str)]| -> Map<String, Value> {
        let mut selected = Map::new();
        for name in names {
            if let Some(val) = domain_values.get(*name) {
                let target_key = custom_aliases
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| *v)
                    .unwrap_or_else(|| {
                        if custom_aliases.is_empty() {
                            parameter_alias(name)
                        } else {
                            *name
                        }
                    });
                selected.insert(target_key.to_string(), val.clone());
            }
        }
        selected
    };
    let fields = |names: &[&str]| -> Map<String, Value> { project_with(names, &[]) };

    if domain == "artifact" {
        requires(domain_values.contains_key("id"), "--id <artifact-id>")?;
        if verb == "get" {
            requires(output_path.is_some(), "--out <path>")?;
        }
    } else if domain_values.contains_key("id") || output_path.is_some() {
        return Err(CliUsageError::new(format!(
            "Artifact options are not valid for deepchat {command_key}"
        )));
    }
    if overwrite && command_key != "artifact get" && command_key != "skill install" {
        return Err(CliUsageError::new(format!(
            "--overwrite is not valid for deepchat {command_key}"
        )));
    }
    if domain == "artifact" && verb != "get" && (output_path.is_some() || overwrite) {
        return Err(CliUsageError::new(
            "--out and --overwrite are only valid for deepchat artifact get",
        ));
    }

    let rpc_spec = rpc_input_spec(&command_key);
    let allowed: &[&str] = match &rpc_spec {
        Some(spec) => spec.fields.unwrap_or(spec.required),
        None => command_domain_options(&command_key),
    };
    let accepts_stdin_flag = rpc_spec.as_ref().is_some_and(|spec| spec.stdin);
    for name in domain_values.keys() {
        if !allowed.contains(&name.as_str()) && !(name == "stdin" && accepts_stdin_flag) {
            return Err(CliUsageError::new(format!(
                "--{name} is not valid for deepchat {command_key}"
            )));
        }
    }

    let mut operation = CliCommandOperation::Rpc;
    let mut upload_max_bytes: Option<u64> = None;
    let mut params = Map::new();

    match command_key.as_str() {
        "artifact get" => {
            operation = CliCommandOperation::Download;
            params = fields(&["id"]);
        }
        "artifact describe" | "artifact delete" => {
            params = fields(&["id"]);
        }
        "provider list" => {
            params.insert(
                "enabledOnly".to_string(),
                Value::Bool(domain_values.contains_key("enabled-only")),
            );
        }
        "provider add" => {
            if requires(
                ["name", "api-type", "base-url"]
                    .iter()
                    .all(|k| domain_values.contains_key(*k)),
                "--name, --api-type, and --base-url",
            )? {
                params = fields(PROVIDER_UPDATE_FIELDS);
            }
        }
        "provider update" => {
            let updates = fields(PROVIDER_UPDATE_FIELDS);
            requires(
                domain_values.contains_key("provider") && !updates.is_empty(),
                "--provider and at least one update",
            )?;
            if domain_values.contains_key("provider") {
                params = fields(&["provider"]);
                params.insert("updates".to_string(), Value::Object(updates));
            }
        }
        "settings get" => {
            if let Some(raw_keys) = get_string("keys") {
                let keys: Vec<Value> = raw_keys
                    .split(',')
                    .map(|k| k.trim())
                    .filter(|k| !k.is_empty())
                    .map(|k| Value::String(k.to_string()))
                    .collect();
                if !help_requested && keys.is_empty() {
                    return Err(CliUsageError::new(
                        "--keys must contain at least one setting key",
                    ));
                }
                params.insert("keys".to_string(), Value::Array(keys));
            }
        }
        "settings set" => {
            if require_all(&["key", "value"])? {
                params.insert(
                    "changes".to_string(),
                    Value::Array(vec![Value::Object(fields(&["key", "value"]))]),
                );
            }
        }
        "skill install" => {
            require_one("file", "url")?;
            if let Some(ref file) = input_path {
                contract = CliContract::SkillsInstallUpload;
                operation = CliCommandOperation::Upload;
                upload_max_bytes = Some(SKILL_ARCHIVE_MAX_INPUT_BYTES);
                params = fields(&["agent"]);
                params.insert("filename".to_string(), json!(path_basename(file)));
                params.insert("overwrite".to_string(), Value::Bool(overwrite));
            } else if domain_values.contains_key("url") {
                contract = CliContract::SkillsInstallPublicUrl;
                params = fields(&["agent", "url"]);
                params.insert("overwrite".to_string(), Value::Bool(overwrite));
            }
        }
        "agent run" => {
            require_one("prompt", "stdin")?;
            params = fields(&[
                "prompt",
                "agent",
                "title",
                "project-dir",
                "provider",
                "model",
                "system",
            ]);
            for (opt, key) in [
                ("skills", "activeSkills"),
                ("disable-tools", "disabledAgentTools"),
            ] {
                if let Some(raw) = get_string(opt) {
                    let list = parse_identifier_list(raw, &format!("--{opt}"))?;
                    params.insert(
                        key.to_string(),
                        Value::Array(list.into_iter().map(Value::String).collect()),
                    );
                }
            }
            params.extend(fields(&["max-turns"]));
        }
        "run get" | "run watch" | "run cancel" => {
            let watch = verb == "watch";
            if watch {
                operation = CliCommandOperation::Stream;
            }
            let has_run = requires(domain_values.contains_key("run"), "--run <run-id>")?;
            params = fields(&["run"]);
            if let Some(cursor) = get_string("cursor") {
                if watch {
                    if !is_valid_event_cursor(cursor) {
                        return Err(CliUsageError::new("--cursor is not a valid event cursor"));
                    }
                    params.insert("cursor".to_string(), Value::String(cursor.to_string()));
                } else {
                    params.insert("cursor".to_string(), parse_message_page_cursor(cursor)?);
                }
            }
            if let Some(limit) = domain_values.get("limit") {
                params.insert(
                    if watch { "messageLimit" } else { "limit" }.to_string(),
                    limit.clone(),
                );
            }
            if !has_run {
                params.clear();
            }
        }
        "tool search" => {
            let has_query = require_all(&["query"])?;
            if !help_requested
                && let Some(limit) = domain_values.get("limit").and_then(Value::as_u64)
                && limit > PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS
            {
                return Err(CliUsageError::new(format!(
                    "deepchat tool search --limit must not exceed {PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS}"
                )));
            }
            if has_query {
                params = fields(&["query", "limit"]);
            }
        }
        "model invoke" | "image generate" | "video generate" | "audio speak" => {
            operation = CliCommandOperation::Stream;
            let has_model = require_all(&["provider", "model"])?;
            let prompt_flag = if verb == "speak" { "text" } else { "prompt" };
            require_one(prompt_flag, "stdin")?;
            if has_model {
                if command_key == "model invoke" {
                    params = fields(&["provider", "model"]);
                    let mut messages = Vec::new();
                    if let Some(sys) = get_string("system") {
                        messages.push(json!({ "role": "system", "content": sys }));
                    }
                    if let Some(prompt) = get_string("prompt") {
                        messages.push(json!({ "role": "user", "content": prompt }));
                    }
                    params.insert("messages".to_string(), Value::Array(messages));
                    params.extend(fields(&["temperature", "max-tokens"]));
                } else {
                    params = fields(&["provider", "model", prompt_flag]);
                    if let Some(aliases) = media_option_aliases(&command_key) {
                        let option_names: Vec<&str> = aliases.iter().map(|(k, _)| *k).collect();
                        let opts = project_with(&option_names, aliases);
                        if !opts.is_empty() {
                            params.insert("options".to_string(), Value::Object(opts));
                        }
                    }
                }
            }
        }
        "audio transcribe" | "ocr extract" => {
            let is_audio = domain == "audio";
            let has_model = !is_audio || require_all(&["provider", "model"])?;
            require_one("file", "artifact")?;
            let mime_opt = get_string("mime");
            if !help_requested && mime_opt.is_some() && domain_values.contains_key("artifact") {
                return Err(CliUsageError::new(
                    "--mime is only valid together with --file",
                ));
            }
            if let Some(backend) = get_string("backend")
                && backend != "auto"
                && backend != "cpu"
            {
                return Err(CliUsageError::new("--backend must be auto or cpu"));
            }
            if let Some(max_tokens) = domain_values.get("max-tokens").and_then(Value::as_u64)
                && max_tokens > ATTACHMENT_PDF_OCR_MAX_TOKENS
            {
                return Err(CliUsageError::new(format!(
                    "--max-tokens must not exceed {ATTACHMENT_PDF_OCR_MAX_TOKENS}"
                )));
            }
            if input_path.is_some() {
                operation = CliCommandOperation::Upload;
                upload_max_bytes = Some(if is_audio {
                    AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES
                } else {
                    OCR_EXTRACTION_MAX_INPUT_BYTES
                });
            }
            if has_model && (input_path.is_some() || domain_values.contains_key("artifact")) {
                params = if is_audio {
                    fields(&["provider", "model"])
                } else {
                    fields(&["backend", "page-count"])
                };
                if let Some(max_tokens) = domain_values.get("max-tokens") {
                    params.insert("generationTokenLimit".to_string(), max_tokens.clone());
                }
                if let Some(ref file) = input_path {
                    contract = if is_audio {
                        CliContract::AudioTranscribeUpload
                    } else {
                        CliContract::OcrExtractUpload
                    };
                    let mime = resolve_input_mime_type(file, mime_opt, is_audio)?;
                    if !is_audio
                        && mime != "application/pdf"
                        && (domain_values.contains_key("page-count")
                            || domain_values.contains_key("max-tokens"))
                    {
                        return Err(CliUsageError::new(
                            "--page-count and --max-tokens are only valid for PDF input",
                        ));
                    }
                    params.insert("mimeType".to_string(), Value::String(mime));
                    if is_audio {
                        params.insert("filename".to_string(), json!(path_basename(file)));
                    }
                } else {
                    contract = if is_audio {
                        CliContract::AudioTranscribeArtifact
                    } else {
                        CliContract::OcrExtractArtifact
                    };
                    params.extend(fields(&["artifact"]));
                }
            }
        }
        _ => {
            if let Some(spec) = rpc_spec {
                if require_all(spec.required)? {
                    let mut projected = Map::new();
                    for name in allowed {
                        if let Some(val) = domain_values.get(*name) {
                            let target = spec
                                .aliases
                                .iter()
                                .find(|(k, _)| k == name)
                                .map(|(_, v)| *v)
                                .unwrap_or_else(|| parameter_alias(name));
                            projected.insert(target.to_string(), val.clone());
                        }
                    }
                    for (k, v) in spec.constants {
                        projected.insert((*k).to_string(), Value::String((*v).to_string()));
                    }
                    for (k, v) in spec.bool_constants {
                        projected.insert((*k).to_string(), Value::Bool(*v));
                    }
                    params = projected;
                }
                if spec.stdin {
                    require_all(&["stdin"])?;
                }
            }
        }
    }

    Ok(ParsedCliArguments {
        domain: domain.clone(),
        verb: verb.clone(),
        contract: Some(contract),
        output_mode,
        timeout_ms,
        help_requested,
        operation,
        params: Value::Object(params),
        input_path,
        upload_max_bytes,
        output_path,
        user_data_dir,
        overwrite,
        read_stdin,
    })
}

fn domain_usage(domain: &str) -> &'static str {
    match domain {
        "artifact" => " --id <artifact-id>",
        "model" => " --provider <id> --model <id>",
        "image" => " --provider <id> --model <id> (--prompt <text>|--stdin)",
        "video" => " --provider <id> --model <id> (--prompt <text>|--stdin)",
        "audio" => " --provider <id> --model <id> (--file <path>|--artifact <id>)",
        "provider" => " --provider <id>",
        "settings" => " --key <key> --value <json-scalar>",
        "skill" => " --name <name> [--agent <id>]",
        "mcp" => " --name <name>",
        "agent" => " (--prompt <text>|--stdin) [--agent <id>] [--provider <id>] [--model <id>]",
        "run" => " --run <run-id>",
        "tool" => " <request JSON on stdin>",
        _ => "",
    }
}

fn command_usage(command_key: &str) -> Option<&'static str> {
    Some(match command_key {
        "artifact get" => " --id <artifact-id> --out <path> [--overwrite]",
        "model invoke" => " --provider <id> --model <id> (--prompt <text>|--stdin)",
        "audio speak" => " --provider <id> --model <id> (--text <text>|--stdin)",
        "ocr extract" => " (--file <path>|--artifact <id>)",
        "provider list" => " [--enabled-only]",
        "provider test" => " --provider <id> [--model <id>]",
        "provider add" => " --name <name> --api-type <type> --base-url <url> [--enabled <bool>]",
        "provider update" => {
            " --provider <id> [--name <name>] [--api-type <type>] [--base-url <url>] [--enabled <bool>]"
        }
        "provider set-credential" => " --provider <id> --stdin",
        "model list" => " --provider <id>",
        "model config-set" => " --provider <id> --model <id> --stdin",
        "settings get" => " [--keys <key,key>]",
        "skill list" => " [--agent <id>]",
        "skill install" => " (--file <archive>|--url <https-url>) [--agent <id>] [--overwrite]",
        "mcp list" => "",
        "mcp add" => " --name <name> --stdin",
        "mcp update" => " --name <name> --stdin",
        "run get" => " --run <run-id> [--cursor <json>] [--limit <n>]",
        "run watch" => " --run <run-id> [--cursor <event-cursor>] [--limit <n>]",
        "tool search" => " --query <text> [--limit <n>]",
        "tool describe" => " --target <name>",
        _ => return None,
    })
}

fn command_help_lines(command_key: &str) -> &'static [&'static str] {
    match command_key {
        "model invoke" => &[
            "  --system <text>       Add a system message",
            "  --temperature <n>     Set sampling temperature (0..2)",
            "  --max-tokens <n>      Set the output-token limit",
        ],
        "image generate" => &[
            "  --size <value>       Set output dimensions",
            "  --quality <value>    Set low, medium, high, or auto quality",
            "  --format <value>     Set png, jpeg, or webp output",
            "  --compression <n>    Set jpeg/webp compression (0..100)",
            "  --background <value> Set auto or opaque background",
            "  --moderation <value> Set auto or low moderation",
        ],
        "video generate" => &[
            "  --seconds <value>    Set provider-specific clip seconds",
            "  --size <value>       Set provider-specific dimensions",
            "  --ratio <value>      Set aspect ratio",
            "  --duration <n>       Set duration (-1..3600)",
            "  --resolution <value> Set output resolution",
            "  --watermark <bool>   Enable or disable watermarking",
            "  --audio <bool>       Enable or disable generated audio",
        ],
        "audio speak" => &[
            "  --voice <value>      Select a voice",
            "  --format <value>     Set mp3, opus, aac, flac, wav, or pcm",
            "  --speed <n>          Set playback speed (0.25..4)",
            "  --instructions <text> Add provider-supported speech guidance",
        ],
        "audio transcribe" => {
            &["  --mime <type>        Override the MIME type inferred from --file"]
        }
        "ocr extract" => &[
            "  --mime <type>        Override the MIME type inferred from --file",
            "  --backend <value>    Select auto or cpu",
            "  --page-count <n>     Provide a PDF page-count hint",
            "  --max-tokens <n>     Limit PDF OCR output tokens",
        ],
        "agent run" => &[
            "  --system <text>         Override the Agent system prompt",
            "  --title <text>          Set the durable session title",
            "  --project-dir <path>    Set the Agent working directory",
            "  --skills <id,id>        Activate selected Skills",
            "  --disable-tools <id,id> Disable selected Agent tools",
            "  --max-turns <n>         Limit provider rounds (1..100)",
        ],
        "run get" => &["  --cursor <json>        Read the next older message page"],
        "run watch" => &["  --cursor <value>       Resume after an event cursor"],
        _ => &[],
    }
}

pub fn format_cli_help(command: Option<(&str, &str)>) -> String {
    if let Some((domain, verb)) = command
        && domain != "help"
    {
        let key = format!("{domain} {verb}");
        let opts = command_usage(&key).unwrap_or_else(|| domain_usage(domain));
        let option_lines = command_help_lines(&key);
        let mut lines = vec![
            format!("Usage: deepchat {domain} {verb}{opts} [--json|--jsonl] [--timeout <ms>]"),
            String::new(),
            "Global flags must follow the domain and verb.".to_string(),
        ];
        if !option_lines.is_empty() {
            lines.push(String::new());
            lines.push("Command options:".to_string());
            lines.extend(option_lines.iter().map(|s| (*s).to_string()));
        }
        return lines.join("\n");
    }

    [
        "Usage: deepchat <domain> <verb> [options]",
        "",
        "Commands:",
        "  system status        Show local control-plane status",
        "  system version       Show app and protocol versions",
        "  system capabilities  List the exposed CLI surface",
        "  system doctor        Run local transport diagnostics",
        "  artifact describe    Show owned artifact metadata",
        "  artifact get         Download an owned artifact",
        "  artifact delete      Delete an owned artifact",
        "  model invoke         Stream a raw text-model invocation",
        "  image generate       Generate image artifacts",
        "  video generate       Generate video artifacts",
        "  audio speak          Generate a speech artifact",
        "  audio transcribe     Transcribe an audio file or owned artifact",
        "  ocr status           Show offline OCR runtime and cache status",
        "  ocr extract          Extract text from an image or PDF",
        "  ocr clear-cache      Clear derived OCR cache entries",
        "  provider list        List redacted providers and models",
        "  provider test        Test a provider connection",
        "  provider add         Add a credential-free custom provider",
        "  provider update      Update allowlisted provider fields",
        "  provider set-credential  Read and store an API key from stdin",
        "  provider clear-credential  Clear a stored API key",
        "  provider remove      Remove a custom provider",
        "  model list           List runtime models for a provider",
        "  model enable         Enable one model",
        "  model disable        Disable one model",
        "  model config-get     Read effective model configuration",
        "  model config-set     Read full model configuration JSON from stdin",
        "  model config-reset   Reset user model configuration",
        "  settings get         Read allowlisted public settings",
        "  settings set         Update one allowlisted public setting",
        "  skill list           List redacted Skills for one Agent",
        "  skill install        Install a Skill from a ZIP file or HTTPS URL",
        "  skill enable         Enable one Skill",
        "  skill disable        Disable one Skill",
        "  skill remove         Remove one mutable Skill",
        "  mcp list             List redacted MCP server summaries",
        "  mcp add              Read a new MCP server configuration from stdin",
        "  mcp update           Read an MCP server update from stdin",
        "  mcp enable           Enable and start one MCP server",
        "  mcp disable          Disable and stop one MCP server",
        "  mcp start            Start one configured MCP server",
        "  mcp stop             Stop one configured MCP server",
        "  mcp remove           Remove one MCP server",
        "  agent run           Start a durable detached Agent run",
        "  run get             Read an owned run snapshot and messages",
        "  run watch           Stream targeted run events with a resume cursor",
        "  run cancel          Idempotently cancel an owned active run",
        "  help                 Show this help",
        "",
        "Options (after domain and verb):",
        "  --json               Emit one JSON result envelope",
        "  --jsonl              Emit JSONL records",
        "  --timeout <ms>       Set request timeout",
        "  --user-data-dir <path> Override DeepChat user data directory",
        "  --help               Show command usage and options",
        "",
        "Run deepchat <domain> <verb> --help for command-specific options.",
    ]
    .join("\n")
}
