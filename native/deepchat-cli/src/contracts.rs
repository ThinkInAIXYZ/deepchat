use crate::artifacts::ArtifactMetadata;
use crate::protocol::{
    LOCAL_CONTROL_PROTOCOL_VERSION, LOCAL_CONTROL_SURFACE_VERSION, MAX_SAFE_INTEGER_U64,
    is_valid_event_cursor, is_valid_method_name, is_valid_request_id, is_valid_sha256_hex,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use url::Url;

pub const AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES: u64 = 25 * 1024 * 1024;
pub const AUDIO_TRANSCRIPTION_MAX_TEXT_CHARACTERS: usize = 1_000_000;
pub const OCR_EXTRACTION_MAX_INPUT_BYTES: u64 = 50 * 1024 * 1024;
pub const SKILL_ARCHIVE_MAX_INPUT_BYTES: u64 = 200 * 1024 * 1024;
pub const ATTACHMENT_PDF_OCR_MAX_TOKENS: u64 = 16_000;
pub const ATTACHMENT_PDF_OCR_MAX_PAGE_SPANS: usize = 100;
pub const ATTACHMENT_OCR_MAX_TEXT_CHARACTERS: usize = 128_000;
pub const PDF_PAGE_COUNT_SANITY_LIMIT: u64 = 1_000_000;
pub const PROVIDER_CREDENTIAL_MAX_BYTES: usize = 64 * 1024;
pub const PUBLIC_MCP_CONFIG_MAX_BYTES: usize = 768 * 1024;
pub const PUBLIC_MCP_DESCRIPTION_MAX_CHARACTERS: usize = 16 * 1024;
pub const PUBLIC_MCP_ICON_MAX_CHARACTERS: usize = 128;
pub const PUBLIC_MCP_LIST_MAX_ITEMS: usize = 512;
pub const PUBLIC_SKILL_LIST_MAX_ITEMS: usize = 512;
pub const RUN_PROMPT_MAX_CHARACTERS: usize = 256 * 1024;
pub const RUN_SYSTEM_PROMPT_MAX_CHARACTERS: usize = 256 * 1024;
pub const RUN_MESSAGE_MAX_TEXT_BYTES: usize = 128 * 1024;
pub const RUN_MAX_MESSAGE_PAGE_SIZE: u64 = 100;
pub const MODEL_INVOKE_MAX_TOTAL_INPUT_CHARACTERS: usize = 4 * 1024 * 1024;
pub const MODEL_INVOKE_MAX_OUTPUT_CHARACTERS: usize = 3 * 1024 * 1024;
pub const PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS: u64 = 32;
pub const PROGRAMMATIC_TOOL_BATCH_MAX_STEPS: usize = 64;
pub const PROGRAMMATIC_TOOL_QUERY_MAX_CHARACTERS: usize = 4_096;
pub const PROGRAMMATIC_TOOL_NAME_MAX_CHARACTERS: usize = 512;
pub const PROGRAMMATIC_TOOL_DESCRIPTION_MAX_CHARACTERS: usize = 2_048;
pub const PROGRAMMATIC_TOOL_SIGNATURE_MAX_CHARACTERS: usize = 16 * 1024;
pub const PROGRAMMATIC_TOOL_EXAMPLE_MAX_CHARACTERS: usize = 32 * 1024;
pub const PROGRAMMATIC_TOOL_ERROR_MAX_CHARACTERS: usize = 4_096;
const PROGRAMMATIC_TOOL_BINDINGS_PER_STEP: usize = 64;
const PROGRAMMATIC_TOOL_POINTER_MAX_BYTES: usize = 4_096;
const PROGRAMMATIC_TOOL_POINTER_MAX_SEGMENTS: usize = 64;
const MAX_DATE_TIMESTAMP_MS: u64 = 8_640_000_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliCommandTimeoutClass {
    Standard,
    LongRunning,
    ApprovedMutation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CliContract {
    CliStatus,
    CliVersion,
    CliCapabilities,
    CliDoctor,
    ArtifactsDescribe,
    ArtifactsRead,
    ArtifactsDelete,
    ModelsInvoke,
    ImagesGenerate,
    VideosGenerate,
    SpeechGenerate,
    AudioTranscribeUpload,
    AudioTranscribeArtifact,
    OcrGetRuntimeStatus,
    OcrExtractUpload,
    OcrExtractArtifact,
    OcrClearCache,
    ProvidersListPublic,
    ProvidersTestPublicConnection,
    ProvidersAddPublic,
    ProvidersUpdatePublic,
    ProvidersSetCredential,
    ProvidersRemove,
    ModelsListRuntime,
    ModelsGetPublicConfig,
    ModelsSetStatus,
    ModelsSetPublicConfig,
    ModelsResetConfig,
    SettingsGetPublic,
    SettingsUpdatePublic,
    SkillsListPublic,
    SkillsInstallPublicUrl,
    SkillsInstallUpload,
    SkillsSetPublicStatus,
    SkillsUninstallPublic,
    McpListPublic,
    McpAddPublic,
    McpUpdatePublic,
    McpRemovePublic,
    McpSetPublicStatus,
    McpStartPublic,
    McpStopPublic,
    SessionsRunDetached,
    RunsGet,
    RunsCancel,
    EventsSubscribe,
    ToolSearch,
    ToolDescribe,
    ToolCall,
    ToolBatch,
}

impl CliContract {
    pub const fn name(self) -> &'static str {
        match self {
            Self::CliStatus => "cli.status",
            Self::CliVersion => "cli.version",
            Self::CliCapabilities => "cli.capabilities",
            Self::CliDoctor => "cli.doctor",
            Self::ArtifactsDescribe => "artifacts.describe",
            Self::ArtifactsRead => "artifacts.read",
            Self::ArtifactsDelete => "artifacts.delete",
            Self::ModelsInvoke => "models.invoke",
            Self::ImagesGenerate => "images.generate",
            Self::VideosGenerate => "videos.generate",
            Self::SpeechGenerate => "speech.generate",
            Self::AudioTranscribeUpload => "audio.transcribeUpload",
            Self::AudioTranscribeArtifact => "audio.transcribeArtifact",
            Self::OcrGetRuntimeStatus => "ocr.getRuntimeStatus",
            Self::OcrExtractUpload => "ocr.extractUpload",
            Self::OcrExtractArtifact => "ocr.extractArtifact",
            Self::OcrClearCache => "ocr.clearCache",
            Self::ProvidersListPublic => "providers.listPublic",
            Self::ProvidersTestPublicConnection => "providers.testPublicConnection",
            Self::ProvidersAddPublic => "providers.addPublic",
            Self::ProvidersUpdatePublic => "providers.updatePublic",
            Self::ProvidersSetCredential => "providers.setCredential",
            Self::ProvidersRemove => "providers.remove",
            Self::ModelsListRuntime => "models.listRuntime",
            Self::ModelsGetPublicConfig => "models.getPublicConfig",
            Self::ModelsSetStatus => "models.setStatus",
            Self::ModelsSetPublicConfig => "models.setPublicConfig",
            Self::ModelsResetConfig => "models.resetConfig",
            Self::SettingsGetPublic => "settings.getPublic",
            Self::SettingsUpdatePublic => "settings.updatePublic",
            Self::SkillsListPublic => "skills.listPublic",
            Self::SkillsInstallPublicUrl => "skills.installPublicUrl",
            Self::SkillsInstallUpload => "skills.installUpload",
            Self::SkillsSetPublicStatus => "skills.setPublicStatus",
            Self::SkillsUninstallPublic => "skills.uninstallPublic",
            Self::McpListPublic => "mcp.listPublic",
            Self::McpAddPublic => "mcp.addPublic",
            Self::McpUpdatePublic => "mcp.updatePublic",
            Self::McpRemovePublic => "mcp.removePublic",
            Self::McpSetPublicStatus => "mcp.setPublicStatus",
            Self::McpStartPublic => "mcp.startPublic",
            Self::McpStopPublic => "mcp.stopPublic",
            Self::SessionsRunDetached => "sessions.runDetached",
            Self::RunsGet => "runs.get",
            Self::RunsCancel => "runs.cancel",
            Self::EventsSubscribe => "events.subscribe",
            Self::ToolSearch => "tool.search",
            Self::ToolDescribe => "tool.describe",
            Self::ToolCall => "tool.call",
            Self::ToolBatch => "tool.batch",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CliCommandDefinition {
    pub domain: &'static str,
    pub verb: &'static str,
    pub contract: CliContract,
    pub timeout_class: CliCommandTimeoutClass,
}

const STANDARD: CliCommandTimeoutClass = CliCommandTimeoutClass::Standard;
const LONG_RUNNING: CliCommandTimeoutClass = CliCommandTimeoutClass::LongRunning;
const APPROVED_MUTATION: CliCommandTimeoutClass = CliCommandTimeoutClass::ApprovedMutation;

pub const CLI_COMMAND_DEFINITIONS: &[CliCommandDefinition] = &[
    CliCommandDefinition {
        domain: "system",
        verb: "status",
        contract: CliContract::CliStatus,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "system",
        verb: "version",
        contract: CliContract::CliVersion,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "system",
        verb: "capabilities",
        contract: CliContract::CliCapabilities,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "system",
        verb: "doctor",
        contract: CliContract::CliDoctor,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "artifact",
        verb: "describe",
        contract: CliContract::ArtifactsDescribe,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "artifact",
        verb: "get",
        contract: CliContract::ArtifactsRead,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "artifact",
        verb: "delete",
        contract: CliContract::ArtifactsDelete,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "invoke",
        contract: CliContract::ModelsInvoke,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "image",
        verb: "generate",
        contract: CliContract::ImagesGenerate,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "video",
        verb: "generate",
        contract: CliContract::VideosGenerate,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "audio",
        verb: "speak",
        contract: CliContract::SpeechGenerate,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "audio",
        verb: "transcribe",
        contract: CliContract::AudioTranscribeUpload,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "ocr",
        verb: "status",
        contract: CliContract::OcrGetRuntimeStatus,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "ocr",
        verb: "extract",
        contract: CliContract::OcrExtractUpload,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "ocr",
        verb: "clear-cache",
        contract: CliContract::OcrClearCache,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "list",
        contract: CliContract::ProvidersListPublic,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "test",
        contract: CliContract::ProvidersTestPublicConnection,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "add",
        contract: CliContract::ProvidersAddPublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "update",
        contract: CliContract::ProvidersUpdatePublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "set-credential",
        contract: CliContract::ProvidersSetCredential,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "clear-credential",
        contract: CliContract::ProvidersSetCredential,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "provider",
        verb: "remove",
        contract: CliContract::ProvidersRemove,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "list",
        contract: CliContract::ModelsListRuntime,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "config-get",
        contract: CliContract::ModelsGetPublicConfig,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "enable",
        contract: CliContract::ModelsSetStatus,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "disable",
        contract: CliContract::ModelsSetStatus,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "config-set",
        contract: CliContract::ModelsSetPublicConfig,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "model",
        verb: "config-reset",
        contract: CliContract::ModelsResetConfig,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "settings",
        verb: "get",
        contract: CliContract::SettingsGetPublic,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "settings",
        verb: "set",
        contract: CliContract::SettingsUpdatePublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "skill",
        verb: "list",
        contract: CliContract::SkillsListPublic,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "skill",
        verb: "install",
        contract: CliContract::SkillsInstallPublicUrl,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "skill",
        verb: "enable",
        contract: CliContract::SkillsSetPublicStatus,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "skill",
        verb: "disable",
        contract: CliContract::SkillsSetPublicStatus,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "skill",
        verb: "remove",
        contract: CliContract::SkillsUninstallPublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "list",
        contract: CliContract::McpListPublic,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "add",
        contract: CliContract::McpAddPublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "update",
        contract: CliContract::McpUpdatePublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "enable",
        contract: CliContract::McpSetPublicStatus,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "disable",
        contract: CliContract::McpSetPublicStatus,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "start",
        contract: CliContract::McpStartPublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "stop",
        contract: CliContract::McpStopPublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "mcp",
        verb: "remove",
        contract: CliContract::McpRemovePublic,
        timeout_class: APPROVED_MUTATION,
    },
    CliCommandDefinition {
        domain: "agent",
        verb: "run",
        contract: CliContract::SessionsRunDetached,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "run",
        verb: "get",
        contract: CliContract::RunsGet,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "run",
        verb: "watch",
        contract: CliContract::EventsSubscribe,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "run",
        verb: "cancel",
        contract: CliContract::RunsCancel,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "tool",
        verb: "search",
        contract: CliContract::ToolSearch,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "tool",
        verb: "describe",
        contract: CliContract::ToolDescribe,
        timeout_class: STANDARD,
    },
    CliCommandDefinition {
        domain: "tool",
        verb: "call",
        contract: CliContract::ToolCall,
        timeout_class: LONG_RUNNING,
    },
    CliCommandDefinition {
        domain: "tool",
        verb: "batch",
        contract: CliContract::ToolBatch,
        timeout_class: LONG_RUNNING,
    },
];

pub fn get_cli_command_definition(
    domain: &str,
    verb: &str,
) -> Option<&'static CliCommandDefinition> {
    CLI_COMMAND_DEFINITIONS
        .iter()
        .find(|def| def.domain == domain && def.verb == verb)
}

pub fn is_valid_artifact_id(value: &str) -> bool {
    let len = value.len();
    (16..=128).contains(&len)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_valid_run_id(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 128
}

pub fn is_valid_message_page_cursor(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let Some(order_seq) = obj.get("orderSeq") else {
        return false;
    };
    let Some(id) = obj.get("id").and_then(Value::as_str) else {
        return false;
    };
    is_json_int(order_seq) && !id.is_empty()
}

pub fn is_valid_public_skill_agent_id(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 255 || trimmed.contains("..") {
        return false;
    }
    let mut bytes = trimmed.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_valid_public_skill_name(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return false;
    }
    let mut bytes = trimmed.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub fn is_safe_display_text(value: &str) -> bool {
    value.chars().all(|ch| {
        let cp = ch as u32;
        !(cp <= 0x1f
            || (0x7f..=0x9f).contains(&cp)
            || cp == 0x061c
            || cp == 0x200e
            || cp == 0x200f
            || (0x202a..=0x202e).contains(&cp)
            || (0x2066..=0x2069).contains(&cp))
    })
}

fn has_programmatic_tool_control_char(value: &str) -> bool {
    value.chars().any(|ch| {
        let cp = ch as u32;
        ch.is_control()
            || matches!(
                cp,
                0x00ad
                    | 0x0600..=0x0605
                    | 0x061c
                    | 0x06dd
                    | 0x070f
                    | 0x0890..=0x0891
                    | 0x08e2
                    | 0x180e
                    | 0x200b..=0x200f
                    | 0x202a..=0x202e
                    | 0x2060..=0x2064
                    | 0x2066..=0x206f
                    | 0xfeff
                    | 0xfff9..=0xfffb
                    | 0x110bd
                    | 0x110cd
                    | 0x13430..=0x1343f
                    | 0x1bca0..=0x1bca3
                    | 0x1d173..=0x1d17a
                    | 0xe0001
                    | 0xe0020..=0xe007f
            )
    })
}

fn is_valid_programmatic_tool_name(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= PROGRAMMATIC_TOOL_NAME_MAX_CHARACTERS
        && value == value.trim()
        && !has_programmatic_tool_control_char(value)
}

fn is_valid_programmatic_property_name(value: &str) -> bool {
    value.chars().count() <= PROGRAMMATIC_TOOL_NAME_MAX_CHARACTERS
        && !has_programmatic_tool_control_char(value)
}

fn is_json_int(value: &Value) -> bool {
    if value.is_i64() || value.is_u64() {
        return true;
    }
    value.as_f64().is_some_and(|n| {
        n.is_finite() && n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER_U64 as f64
    })
}

fn as_u64_int(value: &Value) -> Option<u64> {
    if let Some(v) = value.as_u64() {
        return Some(v);
    }
    if let Some(v) = value.as_i64() {
        return u64::try_from(v).ok();
    }
    value.as_f64().and_then(|n| {
        if n.is_finite() && n.fract() == 0.0 && n >= 0.0 && n <= MAX_SAFE_INTEGER_U64 as f64 {
            Some(n as u64)
        } else {
            None
        }
    })
}

fn as_i64_int(value: &Value) -> Option<i64> {
    if let Some(v) = value.as_i64() {
        return Some(v);
    }
    if let Some(v) = value.as_u64() {
        return i64::try_from(v).ok();
    }
    value.as_f64().and_then(|n| {
        if n.is_finite() && n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER_U64 as f64 {
            Some(n as i64)
        } else {
            None
        }
    })
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("Unexpected field: {key}"));
        }
    }
    Ok(())
}

fn is_valid_mime_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                )
        })
}

fn is_valid_mime_type(value: &str) -> bool {
    if value.len() < 3 || value.len() > 255 {
        return false;
    }
    let mut parts = value.split(';');
    let Some(main) = parts.next() else {
        return false;
    };
    let Some((t, sub)) = main.split_once('/') else {
        return false;
    };
    if !is_valid_mime_token(t) || !is_valid_mime_token(sub) {
        return false;
    }
    for param in parts {
        let trimmed = param.trim_start();
        let Some((k, v)) = trimmed.split_once('=') else {
            return false;
        };
        if !is_valid_mime_token(k) || !is_valid_mime_token(v) {
            return false;
        }
    }
    true
}

fn is_valid_audio_mime_type(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    lower.len() >= 7
        && lower.len() <= 255
        && lower.starts_with("audio/")
        && is_valid_mime_type(&lower)
}

fn validate_http_or_https_url_no_creds_query_hash(
    value: &str,
    max_len: usize,
) -> Result<(), String> {
    if value.len() > max_len {
        return Err("URL exceeds maximum length".into());
    }
    let parsed = Url::parse(value).map_err(|_| "Invalid URL".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("URL must use HTTP or HTTPS".into());
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("URL must not contain credentials, query parameters, or a fragment".into());
    }
    Ok(())
}

fn validate_public_mcp_secure_url(value: &str) -> Result<(), String> {
    if value.len() > 8192 {
        return Err("MCP URL exceeds maximum length".into());
    }
    let parsed = Url::parse(value).map_err(|_| "MCP URL is invalid".to_string())?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1");
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
        return Err("MCP URL must use HTTPS or loopback HTTP".into());
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("MCP URL must not contain credentials, query parameters, or a fragment".into());
    }
    Ok(())
}

fn validate_public_skill_url(value: &str) -> Result<(), String> {
    if value.len() > 8192 {
        return Err("Skill URL exceeds maximum length".into());
    }
    let parsed = Url::parse(value).map_err(|_| "Skill URL is invalid".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Skill URL must use HTTPS".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return Err("Skill URL must not contain credentials or a fragment".into());
    }
    Ok(())
}

pub const PROVIDER_CUSTOM_API_TYPES: &[&str] = &[
    "openai-completions",
    "openai",
    "openai-responses",
    "anthropic",
    "gemini",
    "ollama",
    "mistral",
    "jev",
    "workers-ai",
];

pub const SETTINGS_KEYS: &[&str] = &[
    "fontSizeLevel",
    "fontFamily",
    "codeFontFamily",
    "autoScrollEnabled",
    "autoCompactionEnabled",
    "autoCompactionTriggerThreshold",
    "autoCompactionRetainRecentPairs",
    "contentProtectionEnabled",
    "privacyModeEnabled",
    "notificationsEnabled",
    "launchAtLoginEnabled",
    "traceDebugEnabled",
    "copyWithCotEnabled",
    "loggingEnabled",
    "ocrAutoExtractForNonVisionModels",
    "ocrBackend",
];

const IMAGE_QUALITY_VALUES: &[&str] = &["low", "medium", "high", "auto"];
const IMAGE_FORMAT_VALUES: &[&str] = &["png", "jpeg", "webp"];
const IMAGE_BACKGROUND_VALUES: &[&str] = &["auto", "opaque"];
const IMAGE_MODERATION_VALUES: &[&str] = &["auto", "low"];
const TTS_FORMAT_VALUES: &[&str] = &["mp3", "opus", "aac", "flac", "wav", "pcm"];
const OCR_MIME_TYPES: &[&str] = &[
    "application/pdf",
    "image/bmp",
    "image/gif",
    "image/jpeg",
    "image/png",
    "image/tiff",
    "image/webp",
];

fn validate_public_mcp_server_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.chars().count() > 256
        || name != name.trim()
        || !is_safe_display_text(name)
        || matches!(
            name,
            "prototype"
                | "constructor"
                | "hasOwnProperty"
                | "isPrototypeOf"
                | "propertyIsEnumerable"
                | "toLocaleString"
                | "toString"
                | "valueOf"
                | "__proto__"
                | "__defineGetter__"
                | "__defineSetter__"
                | "__lookupGetter__"
                | "__lookupSetter__"
        )
    {
        return Err("Invalid MCP server name".into());
    }
    Ok(())
}

fn validate_mcp_environment(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or("MCP environment must be an object")?;
    if obj.len() > 256 {
        return Err("MCP environment has too many entries".into());
    }
    let mut lower_seen = BTreeSet::new();
    for (k, v) in obj {
        if k.is_empty() || k.len() > 256 {
            return Err("Invalid MCP environment key".into());
        }
        let mut bytes = k.bytes();
        let first = bytes.next().ok_or("Invalid MCP environment key")?;
        if !(first.is_ascii_alphabetic() || first == b'_')
            || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err("Invalid MCP environment key".into());
        }
        let s = v.as_str().ok_or("MCP environment value must be a string")?;
        if s.chars().count() > 64 * 1024 || s.contains('\0') {
            return Err("Invalid MCP environment value".into());
        }
        if !lower_seen.insert(k.to_ascii_lowercase()) {
            return Err("MCP environment contains case-insensitive duplicate names".into());
        }
    }
    Ok(())
}

fn validate_mcp_headers(value: &Value) -> Result<(), String> {
    let obj = value.as_object().ok_or("MCP headers must be an object")?;
    if obj.len() > 256 {
        return Err("MCP headers have too many entries".into());
    }
    let mut lower_seen = BTreeSet::new();
    for (k, v) in obj {
        if k.is_empty()
            || k.len() > 128
            || !k.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'!' | b'#'
                            | b'$'
                            | b'%'
                            | b'&'
                            | b'\''
                            | b'*'
                            | b'+'
                            | b'-'
                            | b'.'
                            | b'^'
                            | b'_'
                            | b'`'
                            | b'|'
                            | b'~'
                    )
            })
        {
            return Err("Invalid MCP header name".into());
        }
        let s = v.as_str().ok_or("MCP header value must be a string")?;
        if s.chars().count() > 64 * 1024 || s.contains('\0') || s.contains('\r') || s.contains('\n')
        {
            return Err("Invalid MCP header value".into());
        }
        if !lower_seen.insert(k.to_ascii_lowercase()) {
            return Err("MCP headers contain case-insensitive duplicate names".into());
        }
    }
    Ok(())
}

fn validate_mcp_authorization(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or("MCP authorization must be an object")?;
    check_allowed_keys(
        obj,
        &[
            "mode",
            "protectedResourceUrl",
            "authorizationServerIssuer",
            "clientMetadataUrl",
            "clientId",
            "scopes",
            "identityProfileId",
            "keyAlgorithm",
        ],
    )?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("Invalid MCP auth mode")?;
    if !matches!(
        mode,
        "none" | "interactive" | "client_credentials" | "private_key_jwt" | "cross_app_access"
    ) {
        return Err("Invalid MCP auth mode".into());
    }
    for url_field in [
        "protectedResourceUrl",
        "authorizationServerIssuer",
        "clientMetadataUrl",
    ] {
        if let Some(v) = obj.get(url_field) {
            let s = v.as_str().ok_or("Auth URL must be string")?;
            validate_public_mcp_secure_url(s)?;
        }
    }
    if let Some(v) = obj.get("clientId") {
        let s = v.as_str().ok_or("clientId must be string")?;
        if s.is_empty() || s.chars().count() > 2048 || !is_safe_display_text(s) {
            return Err("Invalid clientId".into());
        }
    }
    if let Some(v) = obj.get("scopes") {
        let arr = v.as_array().ok_or("scopes must be array")?;
        if arr.len() > 128 {
            return Err("Too many scopes".into());
        }
        for item in arr {
            let s = item.as_str().ok_or("scope must be string")?;
            if s.is_empty()
                || s.len() > 512
                || !s
                    .bytes()
                    .all(|b| b == 0x21 || (0x23..=0x5b).contains(&b) || (0x5d..=0x7e).contains(&b))
            {
                return Err("Invalid scope".into());
            }
        }
    }
    if let Some(v) = obj.get("identityProfileId") {
        let s = v.as_str().ok_or("identityProfileId must be string")?;
        if s.is_empty() || s.chars().count() > 512 || !is_safe_display_text(s) {
            return Err("Invalid identityProfileId".into());
        }
    }
    if let Some(v) = obj.get("keyAlgorithm") {
        let s = v.as_str().ok_or("keyAlgorithm must be string")?;
        if !matches!(s, "RS256" | "ES256") {
            return Err("Invalid keyAlgorithm".into());
        }
    }
    if matches!(
        mode,
        "client_credentials" | "private_key_jwt" | "cross_app_access"
    ) {
        for field in [
            "protectedResourceUrl",
            "authorizationServerIssuer",
            "clientId",
        ] {
            if !obj.contains_key(field) {
                return Err(format!("{field} is required for machine authorization"));
            }
        }
        if mode == "private_key_jwt" && !obj.contains_key("keyAlgorithm") {
            return Err("keyAlgorithm is required for private_key_jwt".into());
        }
        if mode == "cross_app_access" && !obj.contains_key("identityProfileId") {
            return Err("identityProfileId is required for cross_app_access".into());
        }
    }
    Ok(())
}

fn validate_mcp_add_config(value: &mut Value) -> Result<(), String> {
    let serialized_len = serde_json::to_vec(value).map_err(|_| "Invalid JSON")?.len();
    if serialized_len > PUBLIC_MCP_CONFIG_MAX_BYTES {
        return Err("Public MCP server configuration exceeds its byte limit".into());
    }
    let obj = value
        .as_object_mut()
        .ok_or("MCP config must be an object")?;
    let server_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("MCP config missing type")?
        .to_string();

    if let Some(desc) = obj.get("description") {
        let s = desc.as_str().ok_or("description must be string")?;
        if s.chars().count() > PUBLIC_MCP_DESCRIPTION_MAX_CHARACTERS {
            return Err("description too long".into());
        }
    } else {
        obj.insert("description".into(), json!(""));
    }
    if let Some(icon) = obj.get("icon") {
        let s = icon.as_str().ok_or("icon must be string")?;
        if s.chars().count() > PUBLIC_MCP_ICON_MAX_CHARACTERS || !is_safe_display_text(s) {
            return Err("invalid icon".into());
        }
    } else {
        obj.insert("icon".into(), json!(""));
    }

    match server_type.as_str() {
        "stdio" => {
            check_allowed_keys(
                obj,
                &[
                    "type",
                    "description",
                    "icon",
                    "command",
                    "args",
                    "environment",
                    "inheritEnv",
                    "customNpmRegistry",
                ],
            )?;
            let cmd = obj
                .get("command")
                .and_then(Value::as_str)
                .ok_or("stdio MCP requires command")?
                .trim()
                .to_string();
            if cmd.is_empty() || cmd.chars().count() > 4096 || cmd.contains('\0') {
                return Err("Invalid MCP command".into());
            }
            obj.insert("command".into(), json!(cmd));
            if let Some(args) = obj.get("args") {
                let arr = args.as_array().ok_or("args must be array")?;
                if arr.len() > 256 {
                    return Err("Too many MCP args".into());
                }
                for a in arr {
                    let s = a.as_str().ok_or("arg must be string")?;
                    if s.chars().count() > 8192 || s.contains('\0') {
                        return Err("Invalid MCP arg".into());
                    }
                }
            } else {
                obj.insert("args".into(), json!([]));
            }
            if let Some(env_val) = obj.get("environment") {
                validate_mcp_environment(env_val)?;
            } else {
                obj.insert("environment".into(), json!({}));
            }
            if let Some(ie) = obj.get("inheritEnv") {
                let s = ie.as_str().ok_or("inheritEnv must be string")?;
                if !matches!(s, "legacy" | "minimal") {
                    return Err("Invalid inheritEnv".into());
                }
            } else {
                obj.insert("inheritEnv".into(), json!("minimal"));
            }
            if let Some(reg) = obj.get("customNpmRegistry") {
                let s = reg.as_str().ok_or("customNpmRegistry must be string")?;
                validate_public_mcp_secure_url(s)?;
            }
        }
        "sse" => {
            check_allowed_keys(obj, &["type", "description", "icon", "baseUrl", "headers"])?;
            let url = obj
                .get("baseUrl")
                .and_then(Value::as_str)
                .ok_or("sse MCP requires baseUrl")?;
            validate_public_mcp_secure_url(url)?;
            if let Some(hdrs) = obj.get("headers") {
                validate_mcp_headers(hdrs)?;
            } else {
                obj.insert("headers".into(), json!({}));
            }
        }
        "http" => {
            check_allowed_keys(
                obj,
                &[
                    "type",
                    "description",
                    "icon",
                    "baseUrl",
                    "headers",
                    "authorization",
                ],
            )?;
            let url = obj
                .get("baseUrl")
                .and_then(Value::as_str)
                .ok_or("http MCP requires baseUrl")?;
            validate_public_mcp_secure_url(url)?;
            if let Some(hdrs) = obj.get("headers") {
                validate_mcp_headers(hdrs)?;
            } else {
                obj.insert("headers".into(), json!({}));
            }
            if let Some(auth) = obj.get("authorization") {
                validate_mcp_authorization(auth)?;
            }
        }
        _ => return Err("Invalid MCP server type".into()),
    }
    Ok(())
}

fn validate_mcp_update(value: &mut Value) -> Result<(), String> {
    let serialized_len = serde_json::to_vec(value).map_err(|_| "Invalid JSON")?.len();
    if serialized_len > PUBLIC_MCP_CONFIG_MAX_BYTES {
        return Err("Public MCP server update exceeds its byte limit".into());
    }
    let obj = value
        .as_object_mut()
        .ok_or("MCP update must be an object")?;
    if obj.is_empty() {
        return Err("At least one MCP server update is required".into());
    }
    check_allowed_keys(
        obj,
        &[
            "type",
            "description",
            "icon",
            "command",
            "args",
            "environment",
            "inheritEnv",
            "baseUrl",
            "headers",
            "authorization",
            "customNpmRegistry",
        ],
    )?;
    let update_type = match obj.get("type") {
        Some(v) => {
            let s = v.as_str().ok_or("type must be string")?;
            if !matches!(s, "stdio" | "sse" | "http") {
                return Err("Invalid MCP type".into());
            }
            Some(s.to_string())
        }
        None => None,
    };
    let has_stdio = [
        "command",
        "args",
        "environment",
        "inheritEnv",
        "customNpmRegistry",
    ]
    .iter()
    .any(|k| obj.contains_key(*k));
    let has_remote = ["baseUrl", "headers", "authorization"]
        .iter()
        .any(|k| obj.contains_key(*k));
    if has_stdio && has_remote {
        return Err("MCP update cannot mix stdio and remote transport fields".into());
    }
    if update_type.as_deref() == Some("stdio") && has_remote {
        return Err("Remote transport fields are not valid for stdio MCP servers".into());
    }
    if update_type.is_some() && update_type.as_deref() != Some("stdio") && has_stdio {
        return Err("Stdio transport fields are not valid for remote MCP servers".into());
    }
    if update_type.as_deref() == Some("sse") && obj.contains_key("authorization") {
        return Err("Authorization settings are only valid for HTTP MCP servers".into());
    }

    if let Some(desc) = obj.get("description") {
        let s = desc.as_str().ok_or("description must be string")?;
        if s.chars().count() > PUBLIC_MCP_DESCRIPTION_MAX_CHARACTERS {
            return Err("description too long".into());
        }
    }
    if let Some(icon) = obj.get("icon") {
        let s = icon.as_str().ok_or("icon must be string")?;
        if s.chars().count() > PUBLIC_MCP_ICON_MAX_CHARACTERS || !is_safe_display_text(s) {
            return Err("invalid icon".into());
        }
    }
    if let Some(cmd_val) = obj.get("command") {
        let cmd = cmd_val
            .as_str()
            .ok_or("command must be string")?
            .trim()
            .to_string();
        if cmd.is_empty() || cmd.chars().count() > 4096 || cmd.contains('\0') {
            return Err("Invalid MCP command".into());
        }
        obj.insert("command".into(), json!(cmd));
    }
    if let Some(args) = obj.get("args") {
        let arr = args.as_array().ok_or("args must be array")?;
        if arr.len() > 256 {
            return Err("Too many MCP args".into());
        }
        for a in arr {
            let s = a.as_str().ok_or("arg must be string")?;
            if s.chars().count() > 8192 || s.contains('\0') {
                return Err("Invalid MCP arg".into());
            }
        }
    }
    if let Some(env_val) = obj.get("environment") {
        validate_mcp_environment(env_val)?;
    }
    if let Some(ie) = obj.get("inheritEnv") {
        let s = ie.as_str().ok_or("inheritEnv must be string")?;
        if !matches!(s, "legacy" | "minimal") {
            return Err("Invalid inheritEnv".into());
        }
    }
    if let Some(url) = obj.get("baseUrl") {
        let s = url.as_str().ok_or("baseUrl must be string")?;
        validate_public_mcp_secure_url(s)?;
    }
    if let Some(hdrs) = obj.get("headers") {
        validate_mcp_headers(hdrs)?;
    }
    if let Some(auth) = obj.get("authorization")
        && !auth.is_null()
    {
        validate_mcp_authorization(auth)?;
    }
    if let Some(reg) = obj.get("customNpmRegistry")
        && !reg.is_null()
    {
        let s = reg.as_str().ok_or("customNpmRegistry must be string")?;
        validate_public_mcp_secure_url(s)?;
    }
    Ok(())
}

fn is_bounded_json_pointer(value: &str) -> bool {
    if !value.starts_with('/') || value.len() > PROGRAMMATIC_TOOL_POINTER_MAX_BYTES {
        return false;
    }
    let segments: Vec<&str> = value[1..].split('/').collect();
    if segments.len() > PROGRAMMATIC_TOOL_POINTER_MAX_SEGMENTS {
        return false;
    }
    segments.iter().all(|seg| {
        let bytes = seg.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'~' {
                if i + 1 >= bytes.len() || (bytes[i + 1] != b'0' && bytes[i + 1] != b'1') {
                    return false;
                }
                i += 2;
            } else {
                i += 1;
            }
        }
        true
    })
}

fn decode_json_pointer(value: &str) -> Vec<String> {
    value[1..]
        .split('/')
        .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn parse_binding_source(value: &str) -> Option<(usize, &str)> {
    let rest = value.strip_prefix("$steps/")?;
    let slash = rest.find('/')?;
    let idx_str = &rest[..slash];
    let after = rest[slash..].strip_prefix("/result")?;
    if !crate::protocol::is_canonical_nonneg_int(idx_str) {
        return None;
    }
    let idx: usize = idx_str.parse().ok()?;
    Some((idx, after))
}

fn json_pointer_targets_existing(value: &Value, pointer: &str) -> bool {
    let mut current = value;
    for segment in decode_json_pointer(pointer) {
        match current {
            Value::Array(arr) => {
                if !crate::protocol::is_canonical_nonneg_int(&segment) {
                    return false;
                }
                let Ok(idx) = segment.parse::<usize>() else {
                    return false;
                };
                let Some(next) = arr.get(idx) else {
                    return false;
                };
                current = next;
            }
            Value::Object(map) => {
                let Some(next) = map.get(&segment) else {
                    return false;
                };
                current = next;
            }
            _ => return false,
        }
    }
    true
}

fn json_pointer_paths_overlap(left: &str, right: &str) -> bool {
    let l = decode_json_pointer(left);
    let r = decode_json_pointer(right);
    let shared = l.len().min(r.len());
    l[..shared] == r[..shared]
}

fn validate_programmatic_tool_json_object(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or("Programmatic tool arguments must be a JSON object")?;
    for key in obj.keys() {
        if !is_valid_programmatic_property_name(key) {
            return Err(
                "Programmatic Tool property name must not contain control characters".into(),
            );
        }
    }
    Ok(())
}

fn validate_settings_change(change: &Value) -> Result<(), String> {
    let obj = change
        .as_object()
        .ok_or("Setting change must be an object")?;
    let key = obj
        .get("key")
        .and_then(Value::as_str)
        .ok_or("Missing key")?;
    let val = obj.get("value").ok_or("Missing value")?;
    match key {
        "fontSizeLevel" => {
            let n = as_i64_int(val).ok_or("fontSizeLevel must be an integer")?;
            if !(0..=4).contains(&n) {
                return Err("fontSizeLevel out of range".into());
            }
        }
        "fontFamily" | "codeFontFamily" => {
            if !val.is_string() {
                return Err("Setting must be a string".into());
            }
        }
        "autoScrollEnabled"
        | "autoCompactionEnabled"
        | "contentProtectionEnabled"
        | "privacyModeEnabled"
        | "notificationsEnabled"
        | "launchAtLoginEnabled"
        | "traceDebugEnabled"
        | "copyWithCotEnabled"
        | "loggingEnabled"
        | "ocrAutoExtractForNonVisionModels" => {
            if !val.is_boolean() {
                return Err("Setting must be a boolean".into());
            }
        }
        "autoCompactionTriggerThreshold" => {
            let n = val.as_f64().ok_or("Threshold must be a number")?;
            if !n.is_finite() || !(5.0..=95.0).contains(&n) {
                return Err("autoCompactionTriggerThreshold out of range".into());
            }
        }
        "autoCompactionRetainRecentPairs" => {
            let n = as_i64_int(val).ok_or("Retain recent pairs must be an integer")?;
            if !(1..=10).contains(&n) {
                return Err("autoCompactionRetainRecentPairs out of range".into());
            }
        }
        "ocrBackend" => {
            let s = val.as_str().ok_or("ocrBackend must be a string")?;
            if !matches!(s, "auto" | "cpu") {
                return Err("ocrBackend must be auto or cpu".into());
            }
        }
        _ => return Err(format!("Unsupported setting key: {key}")),
    }
    Ok(())
}

fn validate_public_model_config(value: &Value, allow_is_user_defined: bool) -> Result<(), String> {
    let obj = value.as_object().ok_or("Model config must be an object")?;
    if !allow_is_user_defined {
        const ALLOWED: &[&str] = &[
            "maxTokens",
            "contextLength",
            "temperature",
            "topP",
            "vision",
            "speechRecognition",
            "functionCall",
            "reasoning",
            "type",
            "thinkingBudget",
            "reasoningEffort",
            "reasoningVisibility",
            "verbosity",
            "maxCompletionTokens",
            "apiEndpoint",
            "endpointType",
            "enableSearch",
            "forcedSearch",
            "searchStrategy",
            "imageGeneration",
            "videoGeneration",
            "tts",
        ];
        check_allowed_keys(obj, ALLOWED)?;
    }
    let max_tokens = obj
        .get("maxTokens")
        .and_then(as_u64_int)
        .ok_or("maxTokens must be positive int")?;
    let context_length = obj
        .get("contextLength")
        .and_then(as_u64_int)
        .ok_or("contextLength must be positive int")?;
    if max_tokens == 0
        || max_tokens > MAX_SAFE_INTEGER_U64
        || context_length == 0
        || context_length > MAX_SAFE_INTEGER_U64
    {
        return Err("maxTokens/contextLength out of range".into());
    }
    for bool_key in ["vision", "functionCall", "reasoning"] {
        if !obj.get(bool_key).is_some_and(Value::is_boolean) {
            return Err(format!("{bool_key} must be boolean"));
        }
    }
    let model_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("type must be string")?;
    if !matches!(
        model_type,
        "chat"
            | "embedding"
            | "rerank"
            | "imageGeneration"
            | "videoGeneration"
            | "tts"
            | "judgment"
    ) {
        return Err("Invalid model type".into());
    }
    if let Some(mct) = obj.get("maxCompletionTokens") {
        let n = as_u64_int(mct).ok_or("maxCompletionTokens must be positive int")?;
        if n == 0 || n > MAX_SAFE_INTEGER_U64 {
            return Err("maxCompletionTokens out of range".into());
        }
    }
    if let Some(top_p) = obj.get("topP") {
        let n = top_p.as_f64().ok_or("topP must be number")?;
        if !n.is_finite() || !(0.1..=1.0).contains(&n) {
            return Err("topP out of range".into());
        }
    }
    Ok(())
}

/// Validates and canonicalizes CLI command input (applying Zod-equivalent defaults/trims).
pub fn validate_contract_input(contract: CliContract, mut params: Value) -> Result<Value, String> {
    match contract {
        CliContract::CliStatus
        | CliContract::CliVersion
        | CliContract::CliCapabilities
        | CliContract::CliDoctor
        | CliContract::OcrGetRuntimeStatus
        | CliContract::OcrClearCache => {
            if params.is_null() {
                return Ok(json!({}));
            }
            params.as_object().ok_or("Expected JSON object")?;
            Ok(params)
        }
        CliContract::McpListPublic => {
            if params.is_null() {
                return Ok(json!({}));
            }
            let obj = params.as_object().ok_or("Expected JSON object")?;
            check_allowed_keys(obj, &[])?;
            Ok(params)
        }
        CliContract::ArtifactsDescribe
        | CliContract::ArtifactsRead
        | CliContract::ArtifactsDelete => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["id"])?;
            let id = obj.get("id").and_then(Value::as_str).ok_or("Missing id")?;
            if !is_valid_artifact_id(id) {
                return Err("Invalid artifact ID".into());
            }
            Ok(params)
        }
        CliContract::ModelsInvoke => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(
                obj,
                &[
                    "providerId",
                    "modelId",
                    "messages",
                    "temperature",
                    "maxTokens",
                ],
            )?;
            let pid = obj
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or("Missing providerId")?;
            let mid = obj
                .get("modelId")
                .and_then(Value::as_str)
                .ok_or("Missing modelId")?;
            if pid.is_empty()
                || pid.chars().count() > 128
                || mid.is_empty()
                || mid.chars().count() > 256
            {
                return Err("Invalid providerId or modelId".into());
            }
            let msgs = obj
                .get("messages")
                .and_then(Value::as_array)
                .ok_or("Missing messages")?;
            if msgs.is_empty() || msgs.len() > 128 {
                return Err("messages count out of range".into());
            }
            let mut total_chars = 0usize;
            for m in msgs {
                let mobj = m.as_object().ok_or("Message must be object")?;
                check_allowed_keys(mobj, &["role", "content"])?;
                let role = mobj
                    .get("role")
                    .and_then(Value::as_str)
                    .ok_or("Missing role")?;
                if !matches!(role, "system" | "user" | "assistant") {
                    return Err("Invalid message role".into());
                }
                let content = mobj
                    .get("content")
                    .and_then(Value::as_str)
                    .ok_or("Missing content")?;
                let chars = content.chars().count();
                if chars == 0 || chars > 1024 * 1024 {
                    return Err("Message content length out of range".into());
                }
                total_chars = total_chars.saturating_add(chars);
            }
            if total_chars > MODEL_INVOKE_MAX_TOTAL_INPUT_CHARACTERS {
                return Err("Model invocation input exceeds total character limit".into());
            }
            if let Some(t) = obj.get("temperature") {
                let n = t.as_f64().ok_or("Invalid temperature")?;
                if !n.is_finite() || !(0.0..=2.0).contains(&n) {
                    return Err("temperature out of range".into());
                }
            }
            if let Some(mt) = obj.get("maxTokens") {
                let n = as_u64_int(mt).ok_or("Invalid maxTokens")?;
                if !(1..=1_000_000).contains(&n) {
                    return Err("maxTokens out of range".into());
                }
            }
            Ok(params)
        }
        CliContract::ImagesGenerate => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId", "prompt", "options"])?;
            validate_media_target(obj, "prompt")?;
            if let Some(opts) = obj.get("options") {
                let o = opts.as_object().ok_or("options must be object")?;
                check_allowed_keys(
                    o,
                    &[
                        "size",
                        "quality",
                        "outputFormat",
                        "outputCompression",
                        "background",
                        "moderation",
                    ],
                )?;
                if let Some(s) = o.get("size").and_then(Value::as_str) {
                    if s.is_empty() || s.chars().count() > 32 {
                        return Err("Invalid size".into());
                    }
                } else if o.contains_key("size") {
                    return Err("Invalid size".into());
                }
                check_opt_enum(o, "quality", IMAGE_QUALITY_VALUES)?;
                check_opt_enum(o, "outputFormat", IMAGE_FORMAT_VALUES)?;
                check_opt_enum(o, "background", IMAGE_BACKGROUND_VALUES)?;
                check_opt_enum(o, "moderation", IMAGE_MODERATION_VALUES)?;
                if let Some(c) = o.get("outputCompression") {
                    let n = as_u64_int(c).ok_or("Invalid outputCompression")?;
                    if n > 100 {
                        return Err("outputCompression out of range".into());
                    }
                }
            }
            Ok(params)
        }
        CliContract::VideosGenerate => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId", "prompt", "options"])?;
            validate_media_target(obj, "prompt")?;
            if let Some(opts) = obj.get("options") {
                let o = opts.as_object().ok_or("options must be object")?;
                check_allowed_keys(
                    o,
                    &[
                        "seconds",
                        "size",
                        "ratio",
                        "duration",
                        "resolution",
                        "watermark",
                        "generateAudio",
                    ],
                )?;
                for k in ["seconds", "size", "ratio", "resolution"] {
                    if let Some(v) = o.get(k) {
                        let s = v.as_str().ok_or("Expected string")?;
                        if s.is_empty() || s.chars().count() > 32 {
                            return Err(format!("Invalid {k}"));
                        }
                    }
                }
                if let Some(d) = o.get("duration") {
                    let n = as_i64_int(d).ok_or("Invalid duration")?;
                    if !(-1..=3_600).contains(&n) {
                        return Err("duration out of range".into());
                    }
                }
                for b in ["watermark", "generateAudio"] {
                    if let Some(v) = o.get(b)
                        && !v.is_boolean()
                    {
                        return Err(format!("Invalid {b}"));
                    }
                }
            }
            Ok(params)
        }
        CliContract::SpeechGenerate => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId", "text", "options"])?;
            validate_media_target(obj, "text")?;
            if let Some(opts) = obj.get("options") {
                let o = opts.as_object().ok_or("options must be object")?;
                check_allowed_keys(o, &["voice", "responseFormat", "speed", "instructions"])?;
                if let Some(v) = o.get("voice") {
                    let s = v.as_str().ok_or("voice must be string")?;
                    if s.is_empty() || s.chars().count() > 128 {
                        return Err("Invalid voice".into());
                    }
                }
                check_opt_enum(o, "responseFormat", TTS_FORMAT_VALUES)?;
                if let Some(sp) = o.get("speed") {
                    let n = sp.as_f64().ok_or("speed must be number")?;
                    if !n.is_finite() || !(0.25..=4.0).contains(&n) {
                        return Err("speed out of range".into());
                    }
                }
                if let Some(inst) = o.get("instructions") {
                    let s = inst.as_str().ok_or("instructions must be string")?;
                    if s.is_empty() || s.chars().count() > 16 * 1024 {
                        return Err("Invalid instructions".into());
                    }
                }
            }
            Ok(params)
        }
        CliContract::AudioTranscribeUpload => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId", "mimeType", "filename"])?;
            validate_provider_and_model_ids(obj, true)?;
            let mime = obj
                .get("mimeType")
                .and_then(Value::as_str)
                .ok_or("Missing mimeType")?
                .trim()
                .to_ascii_lowercase();
            if !is_valid_audio_mime_type(&mime) {
                return Err("Invalid audio MIME type".into());
            }
            obj.insert("mimeType".into(), json!(mime));
            if let Some(fn_val) = obj.get("filename") {
                let name = fn_val
                    .as_str()
                    .ok_or("filename must be string")?
                    .trim()
                    .to_string();
                if name.is_empty()
                    || name.chars().count() > 255
                    || name == "."
                    || name == ".."
                    || name.contains('/')
                    || name.contains('\\')
                    || name.chars().any(char::is_control)
                {
                    return Err("Invalid audio input filename".into());
                }
                obj.insert("filename".into(), json!(name));
            }
            Ok(params)
        }
        CliContract::AudioTranscribeArtifact => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId", "artifactId"])?;
            validate_provider_and_model_ids(obj, true)?;
            let aid = obj
                .get("artifactId")
                .and_then(Value::as_str)
                .ok_or("Missing artifactId")?;
            if !is_valid_artifact_id(aid) {
                return Err("Invalid artifactId".into());
            }
            Ok(params)
        }
        CliContract::OcrExtractUpload => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(
                obj,
                &[
                    "backend",
                    "sourcePageCountHint",
                    "generationTokenLimit",
                    "mimeType",
                ],
            )?;
            validate_ocr_options(obj)?;
            let mime = obj
                .get("mimeType")
                .and_then(Value::as_str)
                .ok_or("Missing mimeType")?;
            if !OCR_MIME_TYPES.contains(&mime) {
                return Err("Invalid OCR MIME type".into());
            }
            Ok(params)
        }
        CliContract::OcrExtractArtifact => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(
                obj,
                &[
                    "backend",
                    "sourcePageCountHint",
                    "generationTokenLimit",
                    "artifactId",
                ],
            )?;
            validate_ocr_options(obj)?;
            let aid = obj
                .get("artifactId")
                .and_then(Value::as_str)
                .ok_or("Missing artifactId")?;
            if !is_valid_artifact_id(aid) {
                return Err("Invalid artifactId".into());
            }
            Ok(params)
        }
        CliContract::ProvidersListPublic => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["enabledOnly"])?;
            if let Some(v) = obj.get("enabledOnly")
                && !v.is_boolean()
            {
                return Err("enabledOnly must be boolean".into());
            }
            Ok(params)
        }
        CliContract::ProvidersTestPublicConnection => {
            let obj = params.as_object().ok_or("Expected object")?;
            let pid = obj
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or("Missing providerId")?;
            if pid.is_empty() {
                return Err("providerId must not be empty".into());
            }
            if let Some(m) = obj.get("modelId")
                && m.as_str().is_none_or(str::is_empty)
            {
                return Err("modelId must not be empty".into());
            }
            Ok(params)
        }
        CliContract::ProvidersAddPublic => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["name", "apiType", "baseUrl", "enabled"])?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .ok_or("Missing name")?
                .trim()
                .to_string();
            if name.is_empty() || name.chars().count() > 256 {
                return Err("Invalid provider name".into());
            }
            obj.insert("name".into(), json!(name));
            let api_type = obj
                .get("apiType")
                .and_then(Value::as_str)
                .ok_or("Missing apiType")?;
            if !PROVIDER_CUSTOM_API_TYPES.contains(&api_type) {
                return Err("Invalid provider apiType".into());
            }
            let base_url = obj
                .get("baseUrl")
                .and_then(Value::as_str)
                .ok_or("Missing baseUrl")?;
            validate_http_or_https_url_no_creds_query_hash(base_url, 4096)?;
            if let Some(en) = obj.get("enabled") {
                if !en.is_boolean() {
                    return Err("enabled must be boolean".into());
                }
            } else {
                obj.insert("enabled".into(), json!(true));
            }
            Ok(params)
        }
        CliContract::ProvidersUpdatePublic => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "updates"])?;
            let pid = obj
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or("Missing providerId")?;
            if pid.is_empty() || pid.chars().count() > 128 {
                return Err("Invalid providerId".into());
            }
            let updates = obj
                .get_mut("updates")
                .and_then(Value::as_object_mut)
                .ok_or("Missing updates")?;
            if updates.is_empty() {
                return Err("At least one update is required".into());
            }
            check_allowed_keys(updates, &["name", "apiType", "baseUrl", "enabled"])?;
            if let Some(name_v) = updates.get("name") {
                let name = name_v
                    .as_str()
                    .ok_or("name must be string")?
                    .trim()
                    .to_string();
                if name.is_empty() || name.chars().count() > 256 {
                    return Err("Invalid provider name".into());
                }
                updates.insert("name".into(), json!(name));
            }
            if let Some(at) = updates.get("apiType") {
                let s = at.as_str().ok_or("apiType must be string")?;
                if !PROVIDER_CUSTOM_API_TYPES.contains(&s) {
                    return Err("Invalid apiType".into());
                }
            }
            if let Some(bu) = updates.get("baseUrl") {
                let s = bu.as_str().ok_or("baseUrl must be string")?;
                validate_http_or_https_url_no_creds_query_hash(s, 4096)?;
            }
            if let Some(en) = updates.get("enabled")
                && !en.is_boolean()
            {
                return Err("enabled must be boolean".into());
            }
            Ok(params)
        }
        CliContract::ProvidersSetCredential => {
            let obj = params.as_object().ok_or("Expected object")?;
            let pid = obj
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or("Missing providerId")?;
            if pid.is_empty() || pid.chars().count() > 128 {
                return Err("Invalid providerId".into());
            }
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("Missing kind")?;
            if kind != "api-key" {
                return Err("Invalid credential kind".into());
            }
            match obj.get("action").and_then(Value::as_str) {
                Some("set") => {
                    check_allowed_keys(obj, &["providerId", "action", "kind", "value"])?;
                    let val = obj
                        .get("value")
                        .and_then(Value::as_str)
                        .ok_or("Missing credential value")?;
                    if val.trim().is_empty() || val.len() > PROVIDER_CREDENTIAL_MAX_BYTES {
                        return Err("Invalid credential value".into());
                    }
                }
                Some("clear") => {
                    check_allowed_keys(obj, &["providerId", "action", "kind"])?;
                }
                _ => return Err("Invalid credential action".into()),
            }
            Ok(params)
        }
        CliContract::ProvidersRemove | CliContract::ModelsListRuntime => {
            let obj = params.as_object().ok_or("Expected object")?;
            let pid = obj
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or("Missing providerId")?;
            if pid.is_empty() {
                return Err("Invalid providerId".into());
            }
            Ok(params)
        }
        CliContract::ModelsGetPublicConfig => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId"])?;
            validate_provider_and_model_ids(obj, false)?;
            Ok(params)
        }
        CliContract::ModelsSetStatus => {
            let obj = params.as_object().ok_or("Expected object")?;
            validate_provider_and_model_ids(obj, false)?;
            if !obj.get("enabled").is_some_and(Value::is_boolean) {
                return Err("enabled must be boolean".into());
            }
            Ok(params)
        }
        CliContract::ModelsSetPublicConfig => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["providerId", "modelId", "config"])?;
            validate_provider_and_model_ids(obj, false)?;
            let cfg = obj.get("config").ok_or("Missing config")?;
            validate_public_model_config(cfg, false)?;
            Ok(params)
        }
        CliContract::ModelsResetConfig => {
            let obj = params.as_object().ok_or("Expected object")?;
            validate_provider_and_model_ids(obj, false)?;
            Ok(params)
        }
        CliContract::SettingsGetPublic => {
            let obj = params.as_object().ok_or("Expected object")?;
            if let Some(keys) = obj.get("keys") {
                let arr = keys.as_array().ok_or("keys must be array")?;
                for k in arr {
                    let s = k.as_str().ok_or("key must be string")?;
                    if !SETTINGS_KEYS.contains(&s) {
                        return Err(format!("Unsupported setting key: {s}"));
                    }
                }
            }
            Ok(params)
        }
        CliContract::SettingsUpdatePublic => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["changes"])?;
            let changes = obj
                .get("changes")
                .and_then(Value::as_array)
                .ok_or("Missing changes")?;
            if changes.len() != 1 {
                return Err("settings.updatePublic expects exactly one change".into());
            }
            validate_settings_change(&changes[0])?;
            Ok(params)
        }
        CliContract::SkillsListPublic => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["agentId"])?;
            normalize_skill_agent_id(obj)?;
            Ok(params)
        }
        CliContract::SkillsInstallPublicUrl => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["agentId", "url", "overwrite"])?;
            normalize_skill_agent_id(obj)?;
            let url = obj
                .get("url")
                .and_then(Value::as_str)
                .ok_or("Missing url")?;
            validate_public_skill_url(url)?;
            if let Some(ow) = obj.get("overwrite") {
                if !ow.is_boolean() {
                    return Err("overwrite must be boolean".into());
                }
            } else {
                obj.insert("overwrite".into(), json!(false));
            }
            Ok(params)
        }
        CliContract::SkillsInstallUpload => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["agentId", "filename", "overwrite"])?;
            normalize_skill_agent_id(obj)?;
            let filename = obj
                .get("filename")
                .and_then(Value::as_str)
                .ok_or("Missing filename")?
                .trim()
                .to_string();
            if filename.is_empty()
                || filename.chars().count() > 255
                || filename == "."
                || filename == ".."
                || filename.contains('/')
                || filename.contains('\\')
                || !is_safe_display_text(&filename)
            {
                return Err("Invalid archive filename".into());
            }
            obj.insert("filename".into(), json!(filename));
            if let Some(ow) = obj.get("overwrite") {
                if !ow.is_boolean() {
                    return Err("overwrite must be boolean".into());
                }
            } else {
                obj.insert("overwrite".into(), json!(false));
            }
            Ok(params)
        }
        CliContract::SkillsSetPublicStatus => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["agentId", "name", "enabled"])?;
            normalize_skill_agent_id(obj)?;
            normalize_skill_name(obj)?;
            if !obj.get("enabled").is_some_and(Value::is_boolean) {
                return Err("enabled must be boolean".into());
            }
            Ok(params)
        }
        CliContract::SkillsUninstallPublic => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["agentId", "name"])?;
            normalize_skill_agent_id(obj)?;
            normalize_skill_name(obj)?;
            Ok(params)
        }
        CliContract::McpAddPublic => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["serverName", "config"])?;
            let sn = obj
                .get("serverName")
                .and_then(Value::as_str)
                .ok_or("Missing serverName")?;
            validate_public_mcp_server_name(sn)?;
            let cfg = obj.get_mut("config").ok_or("Missing config")?;
            validate_mcp_add_config(cfg)?;
            Ok(params)
        }
        CliContract::McpUpdatePublic => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(obj, &["serverName", "updates"])?;
            let sn = obj
                .get("serverName")
                .and_then(Value::as_str)
                .ok_or("Missing serverName")?;
            validate_public_mcp_server_name(sn)?;
            let updates = obj.get_mut("updates").ok_or("Missing updates")?;
            validate_mcp_update(updates)?;
            Ok(params)
        }
        CliContract::McpSetPublicStatus => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["serverName", "enabled"])?;
            let sn = obj
                .get("serverName")
                .and_then(Value::as_str)
                .ok_or("Missing serverName")?;
            validate_public_mcp_server_name(sn)?;
            if !obj.get("enabled").is_some_and(Value::is_boolean) {
                return Err("enabled must be boolean".into());
            }
            Ok(params)
        }
        CliContract::McpStartPublic | CliContract::McpStopPublic | CliContract::McpRemovePublic => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["serverName"])?;
            let sn = obj
                .get("serverName")
                .and_then(Value::as_str)
                .ok_or("Missing serverName")?;
            validate_public_mcp_server_name(sn)?;
            Ok(params)
        }
        CliContract::SessionsRunDetached => {
            let obj = params.as_object_mut().ok_or("Expected object")?;
            check_allowed_keys(
                obj,
                &[
                    "prompt",
                    "agentId",
                    "title",
                    "projectDir",
                    "providerId",
                    "modelId",
                    "systemPrompt",
                    "activeSkills",
                    "disabledAgentTools",
                    "maxTurns",
                ],
            )?;
            let prompt = obj
                .get("prompt")
                .and_then(Value::as_str)
                .ok_or("Missing prompt")?;
            if prompt.trim().is_empty() || prompt.chars().count() > RUN_PROMPT_MAX_CHARACTERS {
                return Err("Invalid prompt".into());
            }
            for key in ["agentId", "providerId", "modelId"] {
                if let Some(v) = obj.get(key) {
                    let s = v.as_str().ok_or("Expected string")?.trim().to_string();
                    if s.is_empty() || s.chars().count() > 256 {
                        return Err(format!("Invalid {key}"));
                    }
                    obj.insert(key.into(), json!(s));
                }
            }
            if let Some(v) = obj.get("title") {
                let s = v.as_str().ok_or("title must be string")?.trim().to_string();
                if s.is_empty() || s.chars().count() > 512 {
                    return Err("Invalid title".into());
                }
                obj.insert("title".into(), json!(s));
            }
            if let Some(v) = obj.get("projectDir") {
                let s = v
                    .as_str()
                    .ok_or("projectDir must be string")?
                    .trim()
                    .to_string();
                if s.is_empty() || s.chars().count() > 4096 || s.contains('\0') {
                    return Err("Invalid projectDir".into());
                }
                obj.insert("projectDir".into(), json!(s));
            }
            if let Some(v) = obj.get("systemPrompt") {
                let s = v.as_str().ok_or("systemPrompt must be string")?;
                if s.chars().count() > RUN_SYSTEM_PROMPT_MAX_CHARACTERS {
                    return Err("systemPrompt too long".into());
                }
            }
            for key in ["activeSkills", "disabledAgentTools"] {
                if let Some(v) = obj.get(key) {
                    let arr = v.as_array().ok_or("Expected identifier array")?;
                    if arr.len() > 128 {
                        return Err("Too many identifiers".into());
                    }
                    let mut seen = BTreeSet::new();
                    let mut cleaned = Vec::with_capacity(arr.len());
                    for item in arr {
                        let s = item
                            .as_str()
                            .ok_or("Identifier must be string")?
                            .trim()
                            .to_string();
                        if s.is_empty() || s.chars().count() > 256 || !seen.insert(s.clone()) {
                            return Err(format!("Invalid {key}"));
                        }
                        cleaned.push(json!(s));
                    }
                    obj.insert(key.into(), Value::Array(cleaned));
                }
            }
            if let Some(mt) = obj.get("maxTurns") {
                let n = as_u64_int(mt).ok_or("maxTurns must be int")?;
                if !(1..=100).contains(&n) {
                    return Err("maxTurns out of range".into());
                }
            }
            Ok(params)
        }
        CliContract::RunsGet => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["runId", "cursor", "limit"])?;
            let rid = obj
                .get("runId")
                .and_then(Value::as_str)
                .ok_or("Missing runId")?;
            if !is_valid_run_id(rid) {
                return Err("Invalid runId".into());
            }
            if let Some(c) = obj.get("cursor")
                && !c.is_null()
                && !is_valid_message_page_cursor(c)
            {
                return Err("Invalid message cursor".into());
            }
            if let Some(l) = obj.get("limit") {
                let n = as_u64_int(l).ok_or("Invalid limit")?;
                if !(1..=RUN_MAX_MESSAGE_PAGE_SIZE).contains(&n) {
                    return Err("limit out of range".into());
                }
            }
            Ok(params)
        }
        CliContract::RunsCancel => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["runId"])?;
            let rid = obj
                .get("runId")
                .and_then(Value::as_str)
                .ok_or("Missing runId")?;
            if !is_valid_run_id(rid) {
                return Err("Invalid runId".into());
            }
            Ok(params)
        }
        CliContract::EventsSubscribe => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["runId", "cursor", "messageLimit"])?;
            let rid = obj
                .get("runId")
                .and_then(Value::as_str)
                .ok_or("Missing runId")?;
            if !is_valid_run_id(rid) {
                return Err("Invalid runId".into());
            }
            if let Some(c) = obj.get("cursor") {
                let s = c.as_str().ok_or("cursor must be string")?;
                if !is_valid_event_cursor(s) {
                    return Err("Invalid event cursor".into());
                }
            }
            if let Some(l) = obj.get("messageLimit") {
                let n = as_u64_int(l).ok_or("Invalid messageLimit")?;
                if !(1..=RUN_MAX_MESSAGE_PAGE_SIZE).contains(&n) {
                    return Err("messageLimit out of range".into());
                }
            }
            Ok(params)
        }
        CliContract::ToolSearch => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["query", "limit"])?;
            let q = obj
                .get("query")
                .and_then(Value::as_str)
                .ok_or("Missing query")?;
            if q.is_empty()
                || q.chars().count() > PROGRAMMATIC_TOOL_QUERY_MAX_CHARACTERS
                || q != q.trim()
                || q.contains('\0')
            {
                return Err("Invalid tool search query".into());
            }
            if let Some(l) = obj.get("limit") {
                let n = as_u64_int(l).ok_or("Invalid limit")?;
                if !(1..=PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS).contains(&n) {
                    return Err("limit out of range".into());
                }
            }
            Ok(params)
        }
        CliContract::ToolDescribe => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["target"])?;
            let t = obj
                .get("target")
                .and_then(Value::as_str)
                .ok_or("Missing target")?;
            if !is_valid_programmatic_tool_name(t) {
                return Err("Invalid target".into());
            }
            Ok(params)
        }
        CliContract::ToolCall => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["target", "arguments"])?;
            let t = obj
                .get("target")
                .and_then(Value::as_str)
                .ok_or("Missing target")?;
            if !is_valid_programmatic_tool_name(t) {
                return Err("Invalid target".into());
            }
            let args = obj.get("arguments").ok_or("Missing arguments")?;
            validate_programmatic_tool_json_object(args)?;
            Ok(params)
        }
        CliContract::ToolBatch => {
            let obj = params.as_object().ok_or("Expected object")?;
            check_allowed_keys(obj, &["steps"])?;
            let steps = obj
                .get("steps")
                .and_then(Value::as_array)
                .ok_or("Missing steps")?;
            if steps.is_empty() || steps.len() > PROGRAMMATIC_TOOL_BATCH_MAX_STEPS {
                return Err("steps count out of range".into());
            }
            for (step_idx, step) in steps.iter().enumerate() {
                let sobj = step.as_object().ok_or("Step must be object")?;
                check_allowed_keys(sobj, &["target", "arguments", "bindings"])?;
                let target = sobj
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or("Missing step target")?;
                if !is_valid_programmatic_tool_name(target) {
                    return Err("Invalid step target".into());
                }
                let args = sobj.get("arguments").ok_or("Missing step arguments")?;
                validate_programmatic_tool_json_object(args)?;
                if let Some(bindings_val) = sobj.get("bindings") {
                    let bindings = bindings_val.as_array().ok_or("bindings must be array")?;
                    if bindings.len() > PROGRAMMATIC_TOOL_BINDINGS_PER_STEP {
                        return Err("Too many step bindings".into());
                    }
                    let mut prior_tos: Vec<&str> = Vec::with_capacity(bindings.len());
                    for binding in bindings {
                        let bobj = binding.as_object().ok_or("Binding must be object")?;
                        check_allowed_keys(bobj, &["to", "from"])?;
                        let to = bobj
                            .get("to")
                            .and_then(Value::as_str)
                            .ok_or("Missing binding.to")?;
                        let from = bobj
                            .get("from")
                            .and_then(Value::as_str)
                            .ok_or("Missing binding.from")?;
                        if !is_bounded_json_pointer(to) || !json_pointer_targets_existing(args, to)
                        {
                            return Err("Invalid binding.to pointer".into());
                        }
                        if prior_tos
                            .iter()
                            .any(|other| json_pointer_paths_overlap(other, to))
                        {
                            return Err("Overlapping binding destinations".into());
                        }
                        prior_tos.push(to);
                        if from.len() > PROGRAMMATIC_TOOL_POINTER_MAX_BYTES {
                            return Err("binding.from too long".into());
                        }
                        let Some((src_step, result_ptr)) = parse_binding_source(from) else {
                            return Err("Invalid binding.from source".into());
                        };
                        if src_step >= step_idx
                            || (!result_ptr.is_empty() && !is_bounded_json_pointer(result_ptr))
                        {
                            return Err("Invalid binding.from reference".into());
                        }
                    }
                }
            }
            Ok(params)
        }
    }
}

fn validate_provider_and_model_ids(obj: &Map<String, Value>, bounded: bool) -> Result<(), String> {
    let pid = obj
        .get("providerId")
        .and_then(Value::as_str)
        .ok_or("Missing providerId")?;
    let mid = obj
        .get("modelId")
        .and_then(Value::as_str)
        .ok_or("Missing modelId")?;
    if pid.is_empty() || mid.is_empty() {
        return Err("providerId and modelId must not be empty".into());
    }
    if bounded && (pid.chars().count() > 128 || mid.chars().count() > 256) {
        return Err("providerId or modelId exceeds character limit".into());
    }
    Ok(())
}

fn validate_media_target(obj: &Map<String, Value>, text_field: &str) -> Result<(), String> {
    validate_provider_and_model_ids(obj, true)?;
    let text = obj
        .get(text_field)
        .and_then(Value::as_str)
        .ok_or("Missing media text")?;
    if text.trim().is_empty() || text.chars().count() > 64 * 1024 {
        return Err("Invalid media input text".into());
    }
    Ok(())
}

fn check_opt_enum(obj: &Map<String, Value>, key: &str, allowed: &[&str]) -> Result<(), String> {
    if let Some(v) = obj.get(key) {
        let s = v.as_str().ok_or("Expected string")?;
        if !allowed.contains(&s) {
            return Err(format!("Invalid {key}"));
        }
    }
    Ok(())
}

fn validate_ocr_options(obj: &mut Map<String, Value>) -> Result<(), String> {
    if let Some(b) = obj.get("backend") {
        let s = b.as_str().ok_or("backend must be string")?;
        if !matches!(s, "auto" | "cpu") {
            return Err("Invalid backend".into());
        }
    } else {
        obj.insert("backend".into(), json!("auto"));
    }
    if let Some(p) = obj.get("sourcePageCountHint") {
        let n = as_u64_int(p).ok_or("Invalid sourcePageCountHint")?;
        if !(1..=PDF_PAGE_COUNT_SANITY_LIMIT).contains(&n) {
            return Err("sourcePageCountHint out of range".into());
        }
    }
    if let Some(t) = obj.get("generationTokenLimit") {
        let n = as_u64_int(t).ok_or("Invalid generationTokenLimit")?;
        if !(1..=ATTACHMENT_PDF_OCR_MAX_TOKENS).contains(&n) {
            return Err("generationTokenLimit out of range".into());
        }
    }
    Ok(())
}

fn normalize_skill_agent_id(obj: &mut Map<String, Value>) -> Result<(), String> {
    if let Some(v) = obj.get("agentId") {
        let s = v
            .as_str()
            .ok_or("agentId must be string")?
            .trim()
            .to_string();
        if !is_valid_public_skill_agent_id(&s) {
            return Err("Invalid agentId".into());
        }
        obj.insert("agentId".into(), json!(s));
    } else {
        obj.insert("agentId".into(), json!("deepchat"));
    }
    Ok(())
}

fn normalize_skill_name(obj: &mut Map<String, Value>) -> Result<(), String> {
    let s = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or("Missing name")?
        .trim()
        .to_string();
    if !is_valid_public_skill_name(&s) {
        return Err("Invalid skill name".into());
    }
    obj.insert("name".into(), json!(s));
    Ok(())
}

pub fn parse_artifact_metadata(value: &Value) -> Result<ArtifactMetadata, String> {
    let meta: ArtifactMetadata =
        serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    if !is_valid_artifact_id(&meta.id)
        || !is_valid_request_id(&meta.request_id)
        || !matches!(meta.owner.as_str(), "human" | "agent")
        || !is_valid_mime_type(&meta.mime_type)
        || meta.size > MAX_SAFE_INTEGER_U64
        || !is_valid_sha256_hex(&meta.sha256)
        || meta.filename.is_empty()
        || meta.filename.chars().count() > 255
        || meta.created_at > MAX_DATE_TIMESTAMP_MS
        || meta.expires_at > MAX_DATE_TIMESTAMP_MS
        || meta.expires_at <= meta.created_at
    {
        return Err("Invalid artifact metadata".into());
    }
    Ok(meta)
}

/// Validates server response result against the command's output schema.
pub fn validate_contract_output(contract: CliContract, value: &Value) -> Result<(), String> {
    let obj = value.as_object().ok_or("Result must be a JSON object")?;
    match contract {
        CliContract::CliStatus => {
            require_bool(obj, "running")?;
            if require_u64(obj, "pid")? == 0 {
                return Err("pid must be positive".into());
            }
            require_u64(obj, "startedAt")?;
            require_u64(obj, "uptimeMs")?;
            let kind = require_str(obj, "endpointKind")?;
            if !matches!(kind, "unix" | "pipe") {
                return Err("Invalid endpointKind".into());
            }
            require_u64(obj, "activeConnections")?;
            require_u64(obj, "pendingRequests")?;
        }
        CliContract::CliVersion => {
            if require_str(obj, "appVersion")?.is_empty() {
                return Err("Empty appVersion".into());
            }
            if require_u64(obj, "protocolVersion")? != u64::from(LOCAL_CONTROL_PROTOCOL_VERSION)
                || require_u64(obj, "surfaceVersion")? != u64::from(LOCAL_CONTROL_SURFACE_VERSION)
            {
                return Err("Version mismatch".into());
            }
        }
        CliContract::CliCapabilities => {
            if require_u64(obj, "protocolVersion")? != u64::from(LOCAL_CONTROL_PROTOCOL_VERSION)
                || require_u64(obj, "surfaceVersion")? != u64::from(LOCAL_CONTROL_SURFACE_VERSION)
            {
                return Err("Version mismatch".into());
            }
            let caps = obj
                .get("capabilities")
                .and_then(Value::as_array)
                .ok_or("Missing capabilities")?;
            for cap in caps {
                let c = cap.as_object().ok_or("Capability must be object")?;
                check_allowed_keys(
                    c,
                    &[
                        "method",
                        "possibleEffects",
                        "callers",
                        "scopes",
                        "transport",
                        "approval",
                        "maxBodyBytes",
                        "timeoutMs",
                    ],
                )?;
                if !is_valid_method_name(require_str(c, "method")?) {
                    return Err("Invalid capability method".into());
                }
                let effects = c
                    .get("possibleEffects")
                    .and_then(Value::as_array)
                    .ok_or("Missing effects")?;
                if effects.is_empty() {
                    return Err("Empty effects".into());
                }
                let callers = c
                    .get("callers")
                    .and_then(Value::as_array)
                    .ok_or("Missing callers")?;
                if callers.is_empty() || callers.len() > 2 {
                    return Err("Invalid callers".into());
                }
                let scopes = c
                    .get("scopes")
                    .and_then(Value::as_array)
                    .ok_or("Missing scopes")?;
                if scopes.is_empty() {
                    return Err("Empty scopes".into());
                }
                if !matches!(
                    require_str(c, "transport")?,
                    "rpc" | "stream" | "upload" | "download"
                ) {
                    return Err("Invalid transport".into());
                }
                if !matches!(require_str(c, "approval")?, "never" | "policy") {
                    return Err("Invalid approval".into());
                }
                if require_u64(c, "maxBodyBytes")? == 0 || require_u64(c, "timeoutMs")? == 0 {
                    return Err("Invalid capability limits".into());
                }
            }
        }
        CliContract::CliDoctor => {
            require_bool(obj, "healthy")?;
            let checks = obj
                .get("checks")
                .and_then(Value::as_array)
                .ok_or("Missing checks")?;
            for chk in checks {
                let c = chk.as_object().ok_or("Check must be object")?;
                check_allowed_keys(c, &["id", "status", "message"])?;
                if !matches!(
                    require_str(c, "id")?,
                    "transport" | "descriptor" | "surface" | "renderer"
                ) {
                    return Err("Invalid check id".into());
                }
                if !matches!(require_str(c, "status")?, "ok" | "warning" | "error") {
                    return Err("Invalid check status".into());
                }
                let msg = require_str(c, "message")?;
                if msg.is_empty() || msg.chars().count() > 1024 {
                    return Err("Invalid check message".into());
                }
            }
        }
        CliContract::ArtifactsDescribe | CliContract::ArtifactsRead => {
            check_allowed_keys(obj, &["artifact"])?;
            parse_artifact_metadata(obj.get("artifact").ok_or("Missing artifact")?)?;
        }
        CliContract::ArtifactsDelete => {
            check_allowed_keys(obj, &["deleted"])?;
            if obj.get("deleted").and_then(Value::as_bool) != Some(true) {
                return Err("Expected deleted: true".into());
            }
        }
        CliContract::ModelsInvoke => {
            check_allowed_keys(
                obj,
                &[
                    "providerId",
                    "modelId",
                    "text",
                    "reasoning",
                    "usage",
                    "finishReason",
                    "latency",
                ],
            )?;
            validate_provider_and_model_ids(obj, true)?;
            let text = require_str(obj, "text")?;
            let reasoning = obj.get("reasoning").and_then(Value::as_str);
            if obj.contains_key("reasoning") && reasoning.is_none() {
                return Err("Invalid reasoning".into());
            }
            if text.chars().count() + reasoning.map_or(0, |r| r.chars().count())
                > MODEL_INVOKE_MAX_OUTPUT_CHARACTERS
            {
                return Err("Model output exceeds character limit".into());
            }
            if !matches!(
                require_str(obj, "finishReason")?,
                "tool_use" | "max_tokens" | "max_turn_requests" | "error" | "complete"
            ) {
                return Err("Invalid finishReason".into());
            }
            let lat = obj
                .get("latency")
                .and_then(Value::as_object)
                .ok_or("Missing latency")?;
            check_allowed_keys(lat, &["queueMs", "firstEventMs", "firstTextMs", "totalMs"])?;
            require_u64(lat, "queueMs")?;
            require_u64(lat, "totalMs")?;
        }
        CliContract::ImagesGenerate | CliContract::VideosGenerate | CliContract::SpeechGenerate => {
            check_allowed_keys(
                obj,
                &[
                    "providerId",
                    "modelId",
                    "artifacts",
                    "requestedOptions",
                    "durationMs",
                ],
            )?;
            validate_provider_and_model_ids(obj, true)?;
            let arts = obj
                .get("artifacts")
                .and_then(Value::as_array)
                .ok_or("Missing artifacts")?;
            let max_arts = match contract {
                CliContract::ImagesGenerate => 8,
                CliContract::VideosGenerate => 4,
                _ => 1,
            };
            if arts.is_empty() || arts.len() > max_arts {
                return Err("Invalid artifact count".into());
            }
            for a in arts {
                parse_artifact_metadata(a)?;
            }
            require_u64(obj, "durationMs")?;
        }
        CliContract::AudioTranscribeUpload | CliContract::AudioTranscribeArtifact => {
            check_allowed_keys(
                obj,
                &[
                    "providerId",
                    "modelId",
                    "text",
                    "truncated",
                    "inputBytes",
                    "mimeType",
                    "durationMs",
                ],
            )?;
            validate_provider_and_model_ids(obj, true)?;
            let text = require_str(obj, "text")?;
            if text.chars().count() > AUDIO_TRANSCRIPTION_MAX_TEXT_CHARACTERS {
                return Err("Transcription text too long".into());
            }
            require_bool(obj, "truncated")?;
            let bytes = require_u64(obj, "inputBytes")?;
            if bytes == 0 || bytes > AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES {
                return Err("Invalid inputBytes".into());
            }
            if !is_valid_audio_mime_type(require_str(obj, "mimeType")?) {
                return Err("Invalid audio mimeType".into());
            }
            let dur = obj
                .get("durationMs")
                .and_then(Value::as_f64)
                .ok_or("Invalid durationMs")?;
            if !dur.is_finite() || !(0.0..=(24.0 * 60.0 * 60_000.0)).contains(&dur) {
                return Err("durationMs out of range".into());
            }
        }
        CliContract::OcrGetRuntimeStatus => {
            require_str(obj, "platform")?;
            require_str(obj, "arch")?;
            let avail = obj
                .get("availability")
                .and_then(Value::as_object)
                .ok_or("Missing availability")?;
            match require_str(avail, "status")? {
                "available" => {
                    require_str(avail, "lightOcrVersion")?;
                    require_str(avail, "bundleId")?;
                }
                "unavailable" => {
                    require_str(avail, "reason")?;
                    require_str(avail, "lightOcrVersion")?;
                    require_str(avail, "bundleId")?;
                }
                _ => return Err("Invalid availability status".into()),
            }
            if let Some(p) = obj.get("process")
                && !p.is_null()
            {
                let po = p.as_object().ok_or("Invalid process")?;
                require_str(po, "state")?;
            }
            if let Some(c) = obj.get("cache")
                && !c.is_null()
            {
                validate_ocr_cache(c)?;
            }
        }
        CliContract::OcrClearCache => {
            validate_ocr_cache(obj.get("cache").ok_or("Missing cache")?)?;
        }
        CliContract::OcrExtractUpload | CliContract::OcrExtractArtifact => {
            let text = require_str(obj, "text")?;
            if text.chars().count() > ATTACHMENT_OCR_MAX_TEXT_CHARACTERS {
                return Err("OCR text exceeds limit".into());
            }
            require_u64(obj, "tokenCount")?;
            require_bool(obj, "truncated")?;
            let cache_hit = require_bool(obj, "cacheHit")?;
            let bench = obj
                .get("benchmark")
                .and_then(Value::as_object)
                .ok_or("Missing benchmark")?;
            let state = require_str(bench, "state")?;
            if cache_hit != (state == "hit") {
                return Err("OCR cacheHit disagrees with benchmark state".into());
            }
            if !matches!(require_str(obj, "kind")?, "image" | "document") {
                return Err("Invalid OCR kind".into());
            }
        }
        CliContract::ProvidersListPublic => {
            check_allowed_keys(obj, &["providers"])?;
            let list = obj
                .get("providers")
                .and_then(Value::as_array)
                .ok_or("Missing providers")?;
            if list.len() > 1_000 {
                return Err("Too many providers".into());
            }
            for p in list {
                let po = p.as_object().ok_or("Provider must be object")?;
                require_str(po, "id")?;
                require_str(po, "name")?;
                require_str(po, "apiType")?;
                require_bool(po, "enabled")?;
                require_bool(po, "custom")?;
                require_bool(po, "storedCredentialConfigured")?;
                po.get("models")
                    .and_then(Value::as_array)
                    .ok_or("Missing provider models")?;
            }
        }
        CliContract::ProvidersTestPublicConnection => {
            require_bool(obj, "isOk")?;
            let err = obj.get("errorMsg").ok_or("Missing errorMsg")?;
            if !err.is_null() && !err.is_string() {
                return Err("Invalid errorMsg".into());
            }
        }
        CliContract::ProvidersAddPublic => {
            check_allowed_keys(obj, &["provider"])?;
            validate_public_provider_summary(obj.get("provider").ok_or("Missing provider")?)?;
        }
        CliContract::ProvidersUpdatePublic => {
            check_allowed_keys(obj, &["provider", "requiresRebuild"])?;
            validate_public_provider_summary(obj.get("provider").ok_or("Missing provider")?)?;
            require_bool(obj, "requiresRebuild")?;
        }
        CliContract::ProvidersSetCredential => {
            check_allowed_keys(
                obj,
                &["providerId", "action", "kind", "storedApiKeyConfigured"],
            )?;
            require_str(obj, "providerId")?;
            if !matches!(require_str(obj, "action")?, "set" | "clear") {
                return Err("Invalid action".into());
            }
            if require_str(obj, "kind")? != "api-key" {
                return Err("Invalid kind".into());
            }
            require_bool(obj, "storedApiKeyConfigured")?;
        }
        CliContract::ProvidersRemove => {
            require_bool(obj, "removed")?;
        }
        CliContract::ModelsListRuntime => {
            let models = obj
                .get("models")
                .and_then(Value::as_array)
                .ok_or("Missing models")?;
            for m in models {
                let mo = m.as_object().ok_or("Model must be object")?;
                require_str(mo, "id")?;
                require_str(mo, "name")?;
            }
        }
        CliContract::ModelsGetPublicConfig | CliContract::ModelsSetPublicConfig => {
            check_allowed_keys(obj, &["config"])?;
            validate_public_model_config(obj.get("config").ok_or("Missing config")?, true)?;
        }
        CliContract::ModelsSetStatus => {
            require_str(obj, "providerId")?;
            require_str(obj, "modelId")?;
            require_bool(obj, "enabled")?;
        }
        CliContract::ModelsResetConfig => {
            require_bool(obj, "reset")?;
        }
        CliContract::SettingsGetPublic => {
            require_u64(obj, "version")?;
            obj.get("values")
                .and_then(Value::as_object)
                .ok_or("Missing values")?;
        }
        CliContract::SettingsUpdatePublic => {
            require_u64(obj, "version")?;
            let changed = obj
                .get("changedKeys")
                .and_then(Value::as_array)
                .ok_or("Missing changedKeys")?;
            if changed.is_empty() {
                return Err("Empty changedKeys".into());
            }
            obj.get("values")
                .and_then(Value::as_object)
                .ok_or("Missing values")?;
        }
        CliContract::SkillsListPublic => {
            check_allowed_keys(obj, &["skills", "truncated"])?;
            let skills = obj
                .get("skills")
                .and_then(Value::as_array)
                .ok_or("Missing skills")?;
            if skills.len() > PUBLIC_SKILL_LIST_MAX_ITEMS {
                return Err("Too many skills".into());
            }
            require_bool(obj, "truncated")?;
            for s in skills {
                let so = s.as_object().ok_or("Skill must be object")?;
                require_str(so, "name")?;
                require_bool(so, "enabled")?;
                require_str(so, "managedBy")?;
                require_str(so, "sourceType")?;
                require_bool(so, "metadataTruncated")?;
                require_str(so, "description")?;
            }
        }
        CliContract::SkillsInstallPublicUrl | CliContract::SkillsInstallUpload => {
            check_allowed_keys(obj, &["agentId", "name", "installed"])?;
            require_str(obj, "agentId")?;
            require_str(obj, "name")?;
            if obj.get("installed").and_then(Value::as_bool) != Some(true) {
                return Err("Expected installed: true".into());
            }
        }
        CliContract::SkillsSetPublicStatus => {
            check_allowed_keys(obj, &["agentId", "name", "enabled"])?;
            require_str(obj, "agentId")?;
            require_str(obj, "name")?;
            require_bool(obj, "enabled")?;
        }
        CliContract::SkillsUninstallPublic => {
            check_allowed_keys(obj, &["agentId", "name", "removed"])?;
            require_str(obj, "agentId")?;
            require_str(obj, "name")?;
            if obj.get("removed").and_then(Value::as_bool) != Some(true) {
                return Err("Expected removed: true".into());
            }
        }
        CliContract::McpListPublic => {
            check_allowed_keys(obj, &["servers", "truncated"])?;
            let servers = obj
                .get("servers")
                .and_then(Value::as_array)
                .ok_or("Missing servers")?;
            if servers.len() > PUBLIC_MCP_LIST_MAX_ITEMS {
                return Err("Too many MCP servers".into());
            }
            require_bool(obj, "truncated")?;
            for s in servers {
                validate_public_mcp_server(s)?;
            }
        }
        CliContract::McpAddPublic
        | CliContract::McpUpdatePublic
        | CliContract::McpSetPublicStatus
        | CliContract::McpStartPublic
        | CliContract::McpStopPublic => {
            check_allowed_keys(obj, &["server"])?;
            validate_public_mcp_server(obj.get("server").ok_or("Missing server")?)?;
        }
        CliContract::McpRemovePublic => {
            check_allowed_keys(obj, &["serverName", "removed"])?;
            require_str(obj, "serverName")?;
            if obj.get("removed").and_then(Value::as_bool) != Some(true) {
                return Err("Expected removed: true".into());
            }
        }
        CliContract::SessionsRunDetached => {
            check_allowed_keys(
                obj,
                &[
                    "runId",
                    "sessionId",
                    "status",
                    "requestId",
                    "messageId",
                    "createdAt",
                ],
            )?;
            require_str(obj, "runId")?;
            require_str(obj, "sessionId")?;
            if !matches!(require_str(obj, "status")?, "idle" | "generating" | "error") {
                return Err("Invalid session status".into());
            }
            require_u64(obj, "createdAt")?;
        }
        CliContract::RunsGet => {
            validate_public_run_snapshot(value)?;
        }
        CliContract::RunsCancel => {
            check_allowed_keys(obj, &["runId", "cancelRequested", "status"])?;
            require_str(obj, "runId")?;
            require_bool(obj, "cancelRequested")?;
            if !matches!(require_str(obj, "status")?, "idle" | "generating" | "error") {
                return Err("Invalid status".into());
            }
        }
        CliContract::EventsSubscribe => {
            check_allowed_keys(obj, &["runId", "lastCursor"])?;
            require_str(obj, "runId")?;
            if !is_valid_event_cursor(require_str(obj, "lastCursor")?) {
                return Err("Invalid lastCursor".into());
            }
        }
        CliContract::ToolSearch => {
            check_allowed_keys(obj, &["tools", "truncated"])?;
            let tools = obj
                .get("tools")
                .and_then(Value::as_array)
                .ok_or("Missing tools")?;
            if tools.len() > PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS as usize {
                return Err("Too many tools".into());
            }
            require_bool(obj, "truncated")?;
        }
        CliContract::ToolDescribe => {
            check_allowed_keys(obj, &["tool"])?;
            let t = obj
                .get("tool")
                .and_then(Value::as_object)
                .ok_or("Missing tool")?;
            require_str(t, "name")?;
            t.get("inputSchema")
                .and_then(Value::as_object)
                .ok_or("Missing inputSchema")?;
        }
        CliContract::ToolCall => {
            check_allowed_keys(obj, &["step"])?;
            let s = obj
                .get("step")
                .and_then(Value::as_object)
                .ok_or("Missing step")?;
            if require_u64(s, "childOrdinal")? != 0 {
                return Err("tool.call childOrdinal must be 0".into());
            }
            if !matches!(require_str(s, "status")?, "success" | "error") {
                return Err("Invalid tool.call step status".into());
            }
        }
        CliContract::ToolBatch => {
            check_allowed_keys(obj, &["steps"])?;
            let steps = obj
                .get("steps")
                .and_then(Value::as_array)
                .ok_or("Missing steps")?;
            if steps.is_empty() || steps.len() > PROGRAMMATIC_TOOL_BATCH_MAX_STEPS {
                return Err("Invalid batch steps".into());
            }
            let mut stopped = false;
            for (idx, step) in steps.iter().enumerate() {
                let s = step.as_object().ok_or("Step must be object")?;
                if require_u64(s, "childOrdinal")? != idx as u64 {
                    return Err("Non-contiguous childOrdinal".into());
                }
                let st = require_str(s, "status")?;
                if !stopped && st == "not_started" {
                    return Err("Batch cannot stop without failure".into());
                }
                if stopped && st != "not_started" {
                    return Err("Batch must remain stopped after failure".into());
                }
                if st != "success" {
                    stopped = true;
                }
            }
        }
    }
    Ok(())
}

fn validate_ocr_cache(value: &Value) -> Result<(), String> {
    let c = value.as_object().ok_or("Cache must be object")?;
    if !matches!(require_str(c, "mode")?, "memory" | "persistent") {
        return Err("Invalid cache mode".into());
    }
    require_u64(c, "entryCount")?;
    require_u64(c, "logicalBytes")?;
    if require_u64(c, "maxBytes")? == 0 {
        return Err("maxBytes must be positive".into());
    }
    Ok(())
}

fn validate_public_provider_summary(value: &Value) -> Result<(), String> {
    let p = value.as_object().ok_or("Provider must be object")?;
    require_str(p, "id")?;
    require_str(p, "name")?;
    require_str(p, "apiType")?;
    require_bool(p, "enabled")?;
    require_bool(p, "custom")?;
    require_bool(p, "storedCredentialConfigured")?;
    Ok(())
}

fn validate_public_mcp_server(value: &Value) -> Result<(), String> {
    let s = value.as_object().ok_or("MCP server must be object")?;
    require_str(s, "name")?;
    if !matches!(
        require_str(s, "type")?,
        "sse" | "stdio" | "inmemory" | "http"
    ) {
        return Err("Invalid MCP server type".into());
    }
    require_bool(s, "enabled")?;
    let running = s.get("running").ok_or("Missing running")?;
    if !running.is_null() && !running.is_boolean() {
        return Err("Invalid running".into());
    }
    require_str(s, "managedBy")?;
    require_bool(s, "metadataTruncated")?;
    require_str(s, "description")?;
    Ok(())
}

fn validate_public_run_snapshot(value: &Value) -> Result<(), String> {
    let obj = value.as_object().ok_or("Run snapshot must be object")?;
    check_allowed_keys(
        obj,
        &[
            "runId",
            "sessionId",
            "agentId",
            "title",
            "status",
            "phase",
            "providerId",
            "modelId",
            "createdAt",
            "updatedAt",
            "messages",
            "nextCursor",
            "hasMore",
        ],
    )?;
    require_str(obj, "runId")?;
    require_str(obj, "sessionId")?;
    require_str(obj, "agentId")?;
    require_str(obj, "title")?;
    if !matches!(require_str(obj, "status")?, "idle" | "generating" | "error") {
        return Err("Invalid status".into());
    }
    if !matches!(
        require_str(obj, "phase")?,
        "running" | "awaiting_interaction" | "terminal"
    ) {
        return Err("Invalid phase".into());
    }
    require_str(obj, "providerId")?;
    require_str(obj, "modelId")?;
    require_u64(obj, "createdAt")?;
    require_u64(obj, "updatedAt")?;
    let msgs = obj
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("Missing messages")?;
    if msgs.len() > RUN_MAX_MESSAGE_PAGE_SIZE as usize {
        return Err("Too many messages".into());
    }
    for m in msgs {
        let mo = m.as_object().ok_or("Message must be object")?;
        require_str(mo, "id")?;
        if !matches!(require_str(mo, "role")?, "user" | "assistant") {
            return Err("Invalid role".into());
        }
        if !matches!(require_str(mo, "status")?, "pending" | "sent" | "error") {
            return Err("Invalid status".into());
        }
        let text = require_str(mo, "text")?;
        if text.len() > RUN_MESSAGE_MAX_TEXT_BYTES {
            return Err("Run message text exceeds byte limit".into());
        }
        require_bool(mo, "textTruncated")?;
        require_u64(mo, "createdAt")?;
        require_u64(mo, "updatedAt")?;
    }
    if let Some(nc) = obj.get("nextCursor")
        && !nc.is_null()
        && !is_valid_message_page_cursor(nc)
    {
        return Err("Invalid nextCursor".into());
    }
    require_bool(obj, "hasMore")?;
    Ok(())
}

pub const RUN_STREAM_EVENT_NAMES: &[&str] = &[
    "runs.created",
    "runs.turn.accepted",
    "runs.turn.failed",
    "runs.cancel.requested",
    "runs.snapshot",
    "chat.stream.updated",
    "chat.stream.completed",
    "chat.stream.failed",
    "sessions.status.changed",
    "sessions.compaction.changed",
    "sessions.acp.modes.ready",
    "sessions.acp.commands.ready",
    "sessions.acp.configOptions.ready",
];

pub fn validate_stream_event_data(
    method: &str,
    event: &crate::protocol::LocalControlEventEnvelope,
    expected_run_id: Option<&str>,
) -> Result<(), String> {
    if method == "events.subscribe" {
        if event.run_id.as_deref() != expected_run_id || event.cursor.is_none() {
            return Err("Run stream event missing target runId or cursor".into());
        }
        if !RUN_STREAM_EVENT_NAMES.contains(&event.event.as_str()) {
            return Err("Unsupported run stream event name".into());
        }
        let data = event
            .data
            .as_object()
            .ok_or("Event payload must be object")?;
        if event.event.starts_with("runs.") {
            if event.event == "runs.snapshot" {
                check_allowed_keys(data, &["cursor", "recoveryReason", "run"])?;
                let cur = require_str(data, "cursor")?;
                let run = data.get("run").ok_or("Missing run")?;
                validate_public_run_snapshot(run)?;
                let run_id = run.get("runId").and_then(Value::as_str);
                if Some(cur) != event.cursor.as_deref() || run_id != expected_run_id {
                    return Err("DeepChat emitted an event for another run".into());
                }
            } else {
                let run_id = data.get("runId").and_then(Value::as_str);
                if run_id != expected_run_id {
                    return Err("DeepChat emitted an event for another run".into());
                }
            }
        }
        return Ok(());
    }

    if event.event != method {
        return Err("Stream event name does not match method".into());
    }
    let data = event
        .data
        .as_object()
        .ok_or("Event payload must be object")?;
    match method {
        "models.invoke" => {
            let kind = require_str(data, "type")?;
            match kind {
                "text_delta" | "reasoning_delta" => {
                    check_allowed_keys(data, &["type", "text"])?;
                    let text = require_str(data, "text")?;
                    if text.chars().count() > 1024 * 1024 {
                        return Err("Stream delta too large".into());
                    }
                }
                "usage" => {
                    check_allowed_keys(data, &["type", "usage"])?;
                    let u = data
                        .get("usage")
                        .and_then(Value::as_object)
                        .ok_or("Invalid usage")?;
                    require_u64(u, "promptTokens")?;
                    require_u64(u, "completionTokens")?;
                    require_u64(u, "totalTokens")?;
                }
                "rate_limit" => {
                    check_allowed_keys(
                        data,
                        &[
                            "type",
                            "providerId",
                            "qpsLimit",
                            "currentQps",
                            "queueLength",
                            "estimatedWaitTimeMs",
                        ],
                    )?;
                    require_str(data, "providerId")?;
                    require_u64(data, "queueLength")?;
                }
                "stop" => {
                    check_allowed_keys(data, &["type", "reason"])?;
                    if !matches!(
                        require_str(data, "reason")?,
                        "tool_use" | "max_tokens" | "max_turn_requests" | "error" | "complete"
                    ) {
                        return Err("Invalid stop reason".into());
                    }
                }
                _ => return Err("Invalid models.invoke event type".into()),
            }
            Ok(())
        }
        "images.generate" | "videos.generate" | "speech.generate" => {
            let kind = require_str(data, "type")?;
            match kind {
                "started" => {
                    check_allowed_keys(data, &["type", "providerId", "modelId"])?;
                    validate_provider_and_model_ids(data, true)?;
                }
                "artifact" => {
                    check_allowed_keys(data, &["type", "index", "artifact"])?;
                    require_u64(data, "index")?;
                    parse_artifact_metadata(data.get("artifact").ok_or("Missing artifact")?)?;
                }
                _ => return Err("Invalid media generation event type".into()),
            }
            Ok(())
        }
        _ => Err("Method does not support stream events".into()),
    }
}

fn require_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Missing or invalid string field: {key}"))
}

fn require_bool(obj: &Map<String, Value>, key: &str) -> Result<bool, String> {
    obj.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("Missing or invalid boolean field: {key}"))
}

fn require_u64(obj: &Map<String, Value>, key: &str) -> Result<u64, String> {
    obj.get(key)
        .and_then(as_u64_int)
        .ok_or_else(|| format!("Missing or invalid integer field: {key}"))
}
