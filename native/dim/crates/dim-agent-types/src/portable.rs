use crate::{
    AgentEvent, ContentBlock, ContextCompactionResult, EventKind, ExecStatus, ExtensionEvent,
    ImageSource, ImageSourceType, InputMessageData, InputMode, InterruptScope, JS_MAX_SAFE_INTEGER,
    Message, MessageContent, MessagePart, ModelOutputOutcome, PromptChange, PromptScope,
    ROOT_BRANCH_ID, RequestMetadata, ToolContent, ToolContentBlock, ToolResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PORTABLE_ARCHIVE_VERSION: u32 = 1;
pub const MAX_PORTABLE_EVENT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PORTABLE_ARCHIVE_BYTES: usize = 12 * 1024 * 1024;

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(JS_MAX_SAFE_INTEGER)
        })
        .min(JS_MAX_SAFE_INTEGER)
}

const MAX_TITLE_CHARS: usize = 200;
const MAX_IDENTIFIER_BYTES: usize = 256;
const PORTABLE_IMPORT_SOURCE: &str = "portable-archive";
const PORTABLE_IMPORT_TAG: &str = "import:portable-archive";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortableSessionArchive {
    pub format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_branch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at_ms: Option<u64>,
    pub events: Vec<AgentEvent>,
}

impl PortableSessionArchive {
    pub fn to_json_string(&self) -> Result<String, PortableArchiveError> {
        serde_json::to_string(self)
            .map_err(|error| PortableArchiveError::Encoding(error.to_string()))
    }

    pub fn from_json_str(json: &str) -> Result<Self, PortableArchiveError> {
        serde_json::from_str(json)
            .map_err(|error| PortableArchiveError::Encoding(error.to_string()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortableExportMetadata {
    pub title: Option<String>,
    pub source_session_id: Option<String>,
    pub source_branch_id: Option<String>,
    pub cut_seq: Option<u64>,
    pub exported_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortableArchiveError {
    UnsupportedFormatVersion {
        found: u32,
    },
    InvalidMetadata {
        field: &'static str,
        reason: String,
    },
    NonContiguousSequence {
        index: usize,
        expected: u64,
        found: u64,
    },
    InvalidEvent {
        index: usize,
        reason: String,
    },
    DuplicateEventId {
        index: usize,
        event_id: String,
    },
    OversizedEvent {
        index: usize,
        bytes: usize,
        limit: usize,
    },
    ArchiveTooLarge {
        bytes: usize,
        limit: usize,
    },
    UnsupportedFileReference {
        index: usize,
        reason: String,
    },
    BrokenToolIntegrity {
        index: Option<usize>,
        reason: String,
    },
    ForbiddenAuthorityOverride {
        index: usize,
        kind: String,
    },
    ForbiddenRuntimeState {
        index: usize,
        reason: String,
    },
    IncompleteExecution {
        index: Option<usize>,
        reason: String,
    },
    Encoding(String),
}

impl PortableArchiveError {
    pub const fn is_authority_override(&self) -> bool {
        matches!(self, Self::ForbiddenAuthorityOverride { .. })
    }
}

impl fmt::Display for PortableArchiveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFormatVersion { found } => write!(
                formatter,
                "unsupported portable archive formatVersion {found}; expected {PORTABLE_ARCHIVE_VERSION}"
            ),
            Self::InvalidMetadata { field, reason } => {
                write!(formatter, "invalid portable archive {field}: {reason}")
            }
            Self::NonContiguousSequence {
                index,
                expected,
                found,
            } => write!(
                formatter,
                "portable archive event at index {index} has sequence {found}; expected contiguous sequence {expected}"
            ),
            Self::InvalidEvent { index, reason } => {
                write!(
                    formatter,
                    "invalid portable archive event at index {index}: {reason}"
                )
            }
            Self::DuplicateEventId { index, event_id } => write!(
                formatter,
                "portable archive event at index {index} reuses event id `{event_id}`"
            ),
            Self::OversizedEvent {
                index,
                bytes,
                limit,
            } => write!(
                formatter,
                "portable archive event at index {index} is {bytes} bytes, exceeding the {limit}-byte limit"
            ),
            Self::ArchiveTooLarge { bytes, limit } => write!(
                formatter,
                "portable archive is {bytes} bytes, exceeding the {limit}-byte transferable archive limit; narrow the export range with throughSeq"
            ),
            Self::UnsupportedFileReference { index, reason } => write!(
                formatter,
                "portable archive event at index {index} carries an unsupported source-local file reference: {reason}"
            ),
            Self::BrokenToolIntegrity {
                index: Some(index),
                reason,
            } => write!(
                formatter,
                "portable archive tool integrity violation at index {index}: {reason}"
            ),
            Self::BrokenToolIntegrity {
                index: None,
                reason,
            } => write!(
                formatter,
                "portable archive tool integrity violation: {reason}"
            ),
            Self::ForbiddenAuthorityOverride { index, kind } => write!(
                formatter,
                "portable archive event at index {index} carries forbidden host authority override `{kind}`"
            ),
            Self::ForbiddenRuntimeState { index, reason } => write!(
                formatter,
                "portable archive event at index {index} carries non-portable runtime state: {reason}"
            ),
            Self::IncompleteExecution {
                index: Some(index),
                reason,
            } => write!(
                formatter,
                "portable archive event at index {index} leaves execution open: {reason}"
            ),
            Self::IncompleteExecution {
                index: None,
                reason,
            } => write!(
                formatter,
                "portable archive is not at a silent rest point: {reason}"
            ),
            Self::Encoding(reason) => write!(formatter, "portable archive JSON error: {reason}"),
        }
    }
}

impl std::error::Error for PortableArchiveError {}

pub fn build_portable_archive(
    events: &[AgentEvent],
    metadata: PortableExportMetadata,
) -> PortableSessionArchive {
    let chain: Vec<(String, AgentEvent)> = events
        .iter()
        .cloned()
        .map(|event| (ROOT_BRANCH_ID.to_owned(), event))
        .collect();
    build_portable_archive_from_chain(&chain, metadata)
}

pub fn build_portable_archive_from_chain(
    chain: &[(String, AgentEvent)],
    metadata: PortableExportMetadata,
) -> PortableSessionArchive {
    let title = metadata
        .title
        .map(|text| text.trim().to_owned())
        .filter(|text| validate_title_str(text).is_ok());
    let events = sanitize_portable_chain(chain);
    PortableSessionArchive {
        format_version: PORTABLE_ARCHIVE_VERSION,
        title,
        source_session_id: metadata
            .source_session_id
            .filter(|id| !id.trim().is_empty()),
        source_branch_id: metadata.source_branch_id.filter(|id| !id.trim().is_empty()),
        cut_seq: metadata.cut_seq,
        exported_at_ms: metadata.exported_at_ms.or_else(|| Some(unix_millis())),
        events,
    }
}

pub fn sanitize_portable_events(events: &[AgentEvent]) -> Vec<AgentEvent> {
    let chain: Vec<(String, AgentEvent)> = events
        .iter()
        .cloned()
        .map(|event| (ROOT_BRANCH_ID.to_owned(), event))
        .collect();
    sanitize_portable_chain(&chain)
}

pub fn sanitize_portable_chain(chain: &[(String, AgentEvent)]) -> Vec<AgentEvent> {
    let mut cancelled_at: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, (_, event)) in chain.iter().enumerate() {
        if let EventKind::ApprovalCancelled(data) = &event.kind {
            cancelled_at.insert(data.approval_id.as_str(), idx);
        }
    }

    let mut kept_entries: Vec<(String, u64, AgentEvent)> = Vec::with_capacity(chain.len());
    let mut stripped_positions: BTreeMap<String, usize> = BTreeMap::new();
    let mut seq_maps: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    let mut branch_order: Vec<String> = Vec::new();
    let mut any_shifted = false;

    for (idx, (branch_id, event)) in chain.iter().enumerate() {
        if !branch_order.iter().any(|seen| seen == branch_id) {
            branch_order.push(branch_id.clone());
        }
        let superseded_approval_respond = matches!(
            &event.kind,
            EventKind::ApprovalRespond(data)
                if cancelled_at
                    .get(data.approval_id.as_str())
                    .is_some_and(|&cancel_idx| cancel_idx > idx)
        );
        if is_excluded_on_export(&event.kind) || superseded_approval_respond {
            stripped_positions.insert(event.id.clone(), kept_entries.len());
            any_shifted = true;
            continue;
        }
        let new_seq = (kept_entries.len() as u64) + 1;
        if event.sequence != new_seq || branch_id != ROOT_BRANCH_ID {
            any_shifted = true;
        }
        seq_maps
            .entry(branch_id.clone())
            .or_default()
            .push((event.sequence, new_seq));
        let mut sanitized = event.clone();
        sanitized.sequence = new_seq;
        kept_entries.push((branch_id.clone(), event.sequence, sanitized));
    }

    let kept_ids: Vec<String> = kept_entries
        .iter()
        .map(|(_, _, event)| event.id.clone())
        .collect();

    let mut result = Vec::with_capacity(kept_entries.len());
    for (branch_id, _, mut event) in kept_entries {
        sanitize_event_payload(
            &mut event,
            &branch_id,
            any_shifted,
            &branch_order,
            &seq_maps,
            &stripped_positions,
            &kept_ids,
        );
        result.push(event);
    }
    result
}

fn is_excluded_on_export(kind: &EventKind) -> bool {
    match kind {
        EventKind::PermissionChanged(_)
        | EventKind::BranchCreate(_)
        | EventKind::BranchCreateFailed(_)
        | EventKind::BranchStart(_)
        | EventKind::BranchResume(_)
        | EventKind::BranchEnd(_)
        | EventKind::BranchEnded(_)
        | EventKind::BranchDefault(_)
        | EventKind::CollaborationRequest(_)
        | EventKind::CollaborationCancel(_)
        | EventKind::CollaborationClose(_)
        | EventKind::CollaborationMessage(_)
        | EventKind::CollaborationDelivered(_)
        | EventKind::CollaborationResult(_) => true,
        EventKind::Extension(ext) => {
            is_forbidden_authority_extension(ext) || is_runtime_recovery_extension(ext)
        }
        _ => false,
    }
}

fn is_forbidden_authority_extension(ext: &ExtensionEvent) -> bool {
    ext.domain() == "host-config"
}

fn is_runtime_recovery_extension(ext: &ExtensionEvent) -> bool {
    matches!(
        ext.domain(),
        "prompt-state" | "context-usage" | "external_agent"
    )
}

fn sanitize_event_payload(
    event: &mut AgentEvent,
    branch_id: &str,
    any_shifted: bool,
    branch_order: &[String],
    seq_maps: &BTreeMap<String, Vec<(u64, u64)>>,
    stripped_positions: &BTreeMap<String, usize>,
    kept_ids: &[String],
) {
    let remap = PortableRemap {
        any_shifted,
        branch_order,
        seq_maps,
        stripped_positions,
        kept_ids,
    };
    remap_chain_event_references(&mut event.kind, branch_id, &remap);
    match &mut event.kind {
        EventKind::ContextConfigured(data) => {
            sanitize_request_metadata(&mut data.settings.metadata);
        }
        EventKind::ContextPrepare(data) => {
            let request = Arc::make_mut(&mut data.request);
            sanitize_request_metadata(&mut request.metadata);
        }
        EventKind::ModelCall(data) => {
            let request = Arc::make_mut(&mut data.request);
            sanitize_request_metadata(&mut request.metadata);
        }
        _ => {}
    }
}

pub trait ChainRemap {
    fn sequence(&self, branch_id: &str, old: u64) -> u64;
    fn retain_from(&self, stripped: &str) -> Option<String>;
}

struct PortableRemap<'a> {
    any_shifted: bool,
    branch_order: &'a [String],
    seq_maps: &'a BTreeMap<String, Vec<(u64, u64)>>,
    stripped_positions: &'a BTreeMap<String, usize>,
    kept_ids: &'a [String],
}

impl ChainRemap for PortableRemap<'_> {
    fn sequence(&self, branch_id: &str, old: u64) -> u64 {
        if !self.any_shifted {
            return old;
        }
        remap_sequence(branch_id, old, self.branch_order, self.seq_maps)
    }
    fn retain_from(&self, stripped: &str) -> Option<String> {
        if self.kept_ids.is_empty() {
            return None;
        }
        let position = *self.stripped_positions.get(stripped)?;
        self.kept_ids
            .get(position)
            .or_else(|| self.kept_ids.get(position.saturating_sub(1)))
            .cloned()
    }
}

pub fn remap_chain_event_references(
    kind: &mut EventKind,
    branch_id: &str,
    remap: &impl ChainRemap,
) {
    match kind {
        EventKind::PromptChanged(data) => {
            data.timeline = ROOT_BRANCH_ID.to_owned();
            if let Some(previous) = &mut data.previous {
                previous.timeline = ROOT_BRANCH_ID.to_owned();
            }
            for change in &mut data.changes {
                match change {
                    PromptChange::Set { entry } => normalize_prompt_scope(&mut entry.scope),
                    PromptChange::Revoke { scope, .. } => normalize_prompt_scope(scope),
                }
            }
        }
        EventKind::ContextScope(data) => {
            normalize_prompt_scope(&mut data.scope);
        }
        EventKind::ContextConfigured(data) => {
            data.timeline = ROOT_BRANCH_ID.to_owned();
            if let Some(previous) = &mut data.previous {
                previous.timeline = ROOT_BRANCH_ID.to_owned();
            }
            if let Some(prompt) = &mut data.prompt {
                prompt.timeline = ROOT_BRANCH_ID.to_owned();
            }
        }
        EventKind::ContextPrepare(data) => {
            if let Some(configuration) = &mut data.configuration {
                configuration.timeline = ROOT_BRANCH_ID.to_owned();
            }
            if let Some(prompt) = &mut data.prompt {
                prompt.timeline = ROOT_BRANCH_ID.to_owned();
            }
            data.through = remap.sequence(branch_id, data.through);
        }
        EventKind::ModelCall(data) => {
            if let Some(configuration) = &mut data.configuration {
                configuration.timeline = ROOT_BRANCH_ID.to_owned();
            }
            if let Some(prompt) = &mut data.prompt {
                prompt.timeline = ROOT_BRANCH_ID.to_owned();
            }
        }
        EventKind::ContextCompactionStart(data) => {
            data.through = remap.sequence(branch_id, data.through);
            if let Some(command) = &mut data.command {
                *command = remap.sequence(branch_id, *command);
            }
        }
        EventKind::ContextCompaction(data) => {
            data.through = remap.sequence(branch_id, data.through);
            if let Some(command) = &mut data.command {
                *command = remap.sequence(branch_id, *command);
            }
            if let Some(start) = &mut data.start {
                *start = remap.sequence(branch_id, *start);
            }
            if let ContextCompactionResult::Completed {
                retain_from,
                diagnostics,
                ..
            } = &mut data.outcome
                && let Some(replacement) = remap.retain_from(retain_from)
            {
                *retain_from = replacement.clone();
                if diagnostics.retain_from.is_some() {
                    diagnostics.retain_from = Some(replacement);
                }
            }
        }
        _ => {}
    }
}

fn normalize_prompt_scope(scope: &mut PromptScope) {
    match scope {
        PromptScope::Branch { timeline }
        | PromptScope::Turn { timeline, .. }
        | PromptScope::Task { timeline, .. } => {
            *timeline = ROOT_BRANCH_ID.to_owned();
        }
    }
}

fn remap_sequence(
    branch_id: &str,
    old_seq: u64,
    branch_order: &[String],
    seq_maps: &BTreeMap<String, Vec<(u64, u64)>>,
) -> u64 {
    if old_seq == 0 {
        return 0;
    }
    if let Some(entries) = seq_maps.get(branch_id) {
        let mut best = None;
        for &(old, new) in entries {
            if old <= old_seq {
                best = Some(new);
            } else {
                break;
            }
        }
        if let Some(mapped) = best {
            return mapped;
        }
    }
    if let Some(branch_pos) = branch_order.iter().position(|b| b == branch_id) {
        for ancestor in branch_order[..branch_pos].iter().rev() {
            if let Some(entries) = seq_maps.get(ancestor)
                && let Some(&(_, new)) = entries.last()
            {
                return new;
            }
        }
    }
    0
}

fn sanitize_request_metadata(metadata: &mut Option<RequestMetadata>) {
    let Some(meta) = metadata.as_mut() else {
        return;
    };
    meta.session_id = None;
    meta.run_id = None;
    meta.trace_id = None;
    meta.agent_id = None;
    if let Some(startup) = meta.startup.as_mut() {
        startup.connection = None;
        if startup.auto_compact_window.is_none() && !startup.auto_compact_window_explicit {
            meta.startup = None;
        }
    }
    meta.extensions
        .retain(|key, _| !is_sensitive_metadata_key(key));
    if *meta == RequestMetadata::default() {
        *metadata = None;
    }
}

fn is_sensitive_metadata_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let normalized: String = lower
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect();
    matches!(
        normalized.as_str(),
        "apikey"
            | "authtoken"
            | "authorization"
            | "proxyauthorization"
            | "bearer"
            | "bearertoken"
            | "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "credential"
            | "credentials"
            | "secret"
            | "secretkey"
            | "clientsecret"
            | "password"
            | "cookie"
            | "setcookie"
            | "headers"
            | "xapikey"
            | "xauthtoken"
            | "sessiontoken"
            | "privatekey"
    )
}

pub fn validate_title_str(title: &str) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("title must not be empty".into());
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(format!("title exceeds {MAX_TITLE_CHARS} characters"));
    }
    if title
        .chars()
        .any(|ch| matches!(ch, '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return Err("title must be a single line".into());
    }
    Ok(())
}

pub fn encoded_archive_len(
    archive: &PortableSessionArchive,
) -> Result<usize, PortableArchiveError> {
    json_encoded_len(archive)
}

fn json_encoded_len<T: Serialize>(value: &T) -> Result<usize, PortableArchiveError> {
    struct ByteCounter(usize);
    impl std::io::Write for ByteCounter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value)
        .map_err(|error| PortableArchiveError::Encoding(error.to_string()))?;
    Ok(counter.0)
}

#[derive(Default)]
struct ScopeToolState {
    open_prepares: BTreeMap<(String, String), usize>,
    open_model_calls: BTreeMap<(String, String), usize>,
    open_model: Option<(String, usize)>,
    request_started: BTreeMap<String, usize>,
    request_uses: BTreeMap<String, usize>,
    open_calls: BTreeMap<String, (usize, Option<String>)>,
    open_batches: BTreeMap<String, BTreeSet<String>>,
}

struct OpenCompaction {
    start_seq: u64,
    command_seq: Option<u64>,
    index: usize,
}

pub fn validate_portable_archive(
    archive: &PortableSessionArchive,
) -> Result<(), PortableArchiveError> {
    if archive.format_version != PORTABLE_ARCHIVE_VERSION {
        return Err(PortableArchiveError::UnsupportedFormatVersion {
            found: archive.format_version,
        });
    }
    if let Some(title) = &archive.title {
        validate_title_str(title).map_err(|reason| PortableArchiveError::InvalidMetadata {
            field: "title",
            reason,
        })?;
    }
    for (field, value) in [
        ("sourceSessionId", archive.source_session_id.as_deref()),
        ("sourceBranchId", archive.source_branch_id.as_deref()),
    ] {
        if let Some(id) = value
            && (id.trim().is_empty() || id.len() > MAX_IDENTIFIER_BYTES)
        {
            return Err(PortableArchiveError::InvalidMetadata {
                field,
                reason: format!("{field} must be 1 to {MAX_IDENTIFIER_BYTES} UTF-8 bytes"),
            });
        }
    }
    for (field, value) in [
        ("cutSeq", archive.cut_seq),
        ("exportedAtMs", archive.exported_at_ms),
    ] {
        if let Some(number) = value
            && number > JS_MAX_SAFE_INTEGER
        {
            return Err(PortableArchiveError::InvalidMetadata {
                field,
                reason: format!("{field} exceeds JS safe integer range"),
            });
        }
    }

    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut seen_inputs: BTreeSet<String> = BTreeSet::new();
    let mut applied_inputs: BTreeSet<String> = BTreeSet::new();
    let mut settled_inputs: BTreeSet<String> = BTreeSet::new();
    let mut withdrawn_unapplied_inputs: BTreeMap<String, usize> = BTreeMap::new();
    let mut pending_driving_inputs: BTreeMap<String, usize> = BTreeMap::new();
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ApprovalValidationState {
        Open(usize),
        Responded,
        Cancelled,
    }

    let mut open_turn: Option<(String, usize)> = None;
    let mut approvals: BTreeMap<String, ApprovalValidationState> = BTreeMap::new();
    let mut open_execs: BTreeMap<String, usize> = BTreeMap::new();
    let mut unwoken_exec_ends: BTreeMap<String, usize> = BTreeMap::new();
    let mut branch_interrupted = false;
    let mut pending_compact_commands: BTreeMap<u64, usize> = BTreeMap::new();
    let mut open_compaction: Option<OpenCompaction> = None;
    let mut scopes: BTreeMap<Option<String>, ScopeToolState> = BTreeMap::new();
    let mut cumulative_event_bytes: usize = 0;

    for (index, event) in archive.events.iter().enumerate() {
        let expected_seq = (index as u64) + 1;
        if expected_seq > JS_MAX_SAFE_INTEGER {
            return Err(PortableArchiveError::InvalidEvent {
                index,
                reason: "event sequence exceeds JS safe integer range".into(),
            });
        }
        if event.sequence != expected_seq {
            return Err(PortableArchiveError::NonContiguousSequence {
                index,
                expected: expected_seq,
                found: event.sequence,
            });
        }
        if event.create_at > JS_MAX_SAFE_INTEGER {
            return Err(PortableArchiveError::InvalidEvent {
                index,
                reason: "create_at exceeds JS safe integer range".into(),
            });
        }
        if event.id.trim().is_empty() {
            return Err(PortableArchiveError::InvalidEvent {
                index,
                reason: "event id must not be empty".into(),
            });
        }
        if event
            .parent_call_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(PortableArchiveError::InvalidEvent {
                index,
                reason: "event parent_call_id must not be empty when present".into(),
            });
        }
        if !seen_ids.insert(event.id.clone()) {
            return Err(PortableArchiveError::DuplicateEventId {
                index,
                event_id: event.id.clone(),
            });
        }
        let encoded_bytes = json_encoded_len(event)?;
        if encoded_bytes > MAX_PORTABLE_EVENT_BYTES {
            return Err(PortableArchiveError::OversizedEvent {
                index,
                bytes: encoded_bytes,
                limit: MAX_PORTABLE_EVENT_BYTES,
            });
        }
        cumulative_event_bytes = cumulative_event_bytes.saturating_add(encoded_bytes);
        if cumulative_event_bytes > MAX_PORTABLE_ARCHIVE_BYTES {
            let total_bytes = encoded_archive_len(archive)?;
            return Err(PortableArchiveError::ArchiveTooLarge {
                bytes: total_bytes,
                limit: MAX_PORTABLE_ARCHIVE_BYTES,
            });
        }
        validate_event_file_references(index, &event.kind)?;

        let scope_key = event.parent_call_id.clone();

        match &event.kind {
            EventKind::PermissionChanged(_) => {
                return Err(PortableArchiveError::ForbiddenAuthorityOverride {
                    index,
                    kind: event.kind.key().to_owned(),
                });
            }
            EventKind::Extension(ext) if is_forbidden_authority_extension(ext) => {
                return Err(PortableArchiveError::ForbiddenAuthorityOverride {
                    index,
                    kind: ext.key().to_owned(),
                });
            }
            EventKind::Extension(ext) if is_runtime_recovery_extension(ext) => {
                return Err(PortableArchiveError::ForbiddenRuntimeState {
                    index,
                    reason: format!(
                        "internal recovery checkpoint `{}` is not permitted in a portable archive",
                        ext.key()
                    ),
                });
            }
            EventKind::BranchCreate(_)
            | EventKind::BranchCreateFailed(_)
            | EventKind::BranchStart(_)
            | EventKind::BranchResume(_)
            | EventKind::BranchEnd(_)
            | EventKind::BranchEnded(_)
            | EventKind::BranchDefault(_) => {
                return Err(PortableArchiveError::ForbiddenRuntimeState {
                    index,
                    reason: format!(
                        "branch orchestration event `{}` is not permitted in a portable archive",
                        event.kind.key()
                    ),
                });
            }
            EventKind::CollaborationRequest(_)
            | EventKind::CollaborationCancel(_)
            | EventKind::CollaborationClose(_)
            | EventKind::CollaborationMessage(_)
            | EventKind::CollaborationDelivered(_)
            | EventKind::CollaborationResult(_) => {
                return Err(PortableArchiveError::ForbiddenRuntimeState {
                    index,
                    reason: format!(
                        "collaboration handle event `{}` is not permitted in a portable archive",
                        event.kind.key()
                    ),
                });
            }
            EventKind::PromptChanged(data) => {
                validate_root_timeline(index, &data.timeline)?;
                if let Some(prev) = &data.previous {
                    validate_root_timeline(index, &prev.timeline)?;
                }
                for change in &data.changes {
                    let scope = match change {
                        PromptChange::Set { entry } => &entry.scope,
                        PromptChange::Revoke { scope, .. } => scope,
                    };
                    validate_root_scope(index, scope)?;
                }
            }
            EventKind::ContextScope(data) => {
                validate_root_scope(index, &data.scope)?;
            }
            EventKind::ContextConfigured(data) => {
                validate_root_timeline(index, &data.timeline)?;
                if let Some(prev) = &data.previous {
                    validate_root_timeline(index, &prev.timeline)?;
                }
                if let Some(prompt) = &data.prompt {
                    validate_root_timeline(index, &prompt.timeline)?;
                }
                validate_request_metadata(index, data.settings.metadata.as_ref())?;
            }
            EventKind::ContextPrepare(data) => {
                if data.turn_id.trim().is_empty() || data.request_id.trim().is_empty() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "context/prepare requires non-empty turn_id and request_id".into(),
                    });
                }
                if let Some(cfg) = &data.configuration {
                    validate_root_timeline(index, &cfg.timeline)?;
                }
                if let Some(prompt) = &data.prompt {
                    validate_root_timeline(index, &prompt.timeline)?;
                }
                if data.through > event.sequence {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "context/prepare through sequence {} exceeds event sequence {}",
                            data.through, event.sequence
                        ),
                    });
                }
                validate_request_metadata(index, data.request.metadata.as_ref())?;
                let scope = scopes.entry(scope_key).or_default();
                let key = (data.turn_id.clone(), data.request_id.clone());
                if scope.open_prepares.insert(key, index).is_some() {
                    return Err(PortableArchiveError::IncompleteExecution {
                        index: Some(index),
                        reason: format!(
                            "duplicate open context/prepare for turn `{}` request `{}`",
                            data.turn_id, data.request_id
                        ),
                    });
                }
            }
            EventKind::ModelCall(data) => {
                if data.turn_id.trim().is_empty() || data.request_id.trim().is_empty() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "model/call requires non-empty turn_id and request_id".into(),
                    });
                }
                if let Some(cfg) = &data.configuration {
                    validate_root_timeline(index, &cfg.timeline)?;
                }
                if let Some(prompt) = &data.prompt {
                    validate_root_timeline(index, &prompt.timeline)?;
                }
                validate_request_metadata(index, data.request.metadata.as_ref())?;
                let scope = scopes.entry(scope_key).or_default();
                let key = (data.turn_id.clone(), data.request_id.clone());
                scope.open_prepares.remove(&key);
                if scope.open_model_calls.insert(key, index).is_some() {
                    return Err(PortableArchiveError::IncompleteExecution {
                        index: Some(index),
                        reason: format!(
                            "duplicate open model/call for turn `{}` request `{}`",
                            data.turn_id, data.request_id
                        ),
                    });
                }
            }
            EventKind::InputMessage(data) => {
                if data.user.is_none() && data.blocks.is_empty() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "input/message must carry user content or blocks".into(),
                    });
                }
                seen_inputs.insert(event.id.clone());
                if let Some(tags) = &event.tags {
                    for tag in tags {
                        if let Some(ended_id) = tag.strip_prefix("exec-wake-result:") {
                            unwoken_exec_ends.remove(ended_id);
                        }
                    }
                }
                if data.effective_mode() != InputMode::Append || data.handover.is_some() {
                    pending_driving_inputs.insert(event.id.clone(), index);
                }
            }
            EventKind::InputApplied(data) => {
                if !seen_inputs.contains(&data.input_id) {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "input/applied references unknown input_id `{}`",
                            data.input_id
                        ),
                    });
                }
                withdrawn_unapplied_inputs.remove(&data.input_id);
                applied_inputs.insert(data.input_id.clone());
                let applied_mode = data.mode.unwrap_or_default();
                if applied_mode != InputMode::Append && !settled_inputs.contains(&data.input_id) {
                    pending_driving_inputs
                        .entry(data.input_id.clone())
                        .or_insert(index);
                }
            }
            EventKind::InputConsumed(data) => {
                if !seen_inputs.contains(&data.input_id) {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "input/consumed references unknown input_id `{}`",
                            data.input_id
                        ),
                    });
                }
                pending_driving_inputs.remove(&data.input_id);
                withdrawn_unapplied_inputs.remove(&data.input_id);
                settled_inputs.insert(data.input_id.clone());
            }
            EventKind::InputDeleted(data) => {
                if !seen_inputs.contains(&data.input_id) {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "input/deleted references unknown input_id `{}`",
                            data.input_id
                        ),
                    });
                }
                pending_driving_inputs.remove(&data.input_id);
                withdrawn_unapplied_inputs.remove(&data.input_id);
                settled_inputs.insert(data.input_id.clone());
            }
            EventKind::InputWithdraw(data) => {
                if !seen_inputs.contains(&data.input_id) {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "input/withdraw references unknown input_id `{}`",
                            data.input_id
                        ),
                    });
                }
                if !applied_inputs.contains(&data.input_id)
                    && !settled_inputs.contains(&data.input_id)
                {
                    withdrawn_unapplied_inputs
                        .entry(data.input_id.clone())
                        .or_insert(index);
                }
            }
            EventKind::StopInterrupt(data) => {
                if data.scope == InterruptScope::Branch {
                    branch_interrupted = true;
                }
            }
            EventKind::SessionForked(_) => {
                branch_interrupted = false;
            }
            EventKind::TurnStart(data) => {
                if data.turn_id.trim().is_empty() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "turn/start turn_id must not be empty".into(),
                    });
                }
                if let Some((existing, _)) = &open_turn {
                    return Err(PortableArchiveError::IncompleteExecution {
                        index: Some(index),
                        reason: format!(
                            "turn `{}` started before previous turn `{existing}` ended",
                            data.turn_id
                        ),
                    });
                }
                open_turn = Some((data.turn_id.clone(), index));
            }
            EventKind::TurnEnd(data) => {
                match open_turn.take() {
                    Some((existing, _)) if existing == data.turn_id => {}
                    Some((existing, _)) => {
                        return Err(PortableArchiveError::IncompleteExecution {
                            index: Some(index),
                            reason: format!(
                                "turn/end `{}` does not match open turn `{existing}`",
                                data.turn_id
                            ),
                        });
                    }
                    None => {
                        return Err(PortableArchiveError::IncompleteExecution {
                            index: Some(index),
                            reason: format!(
                                "turn/end `{}` has no matching turn/start",
                                data.turn_id
                            ),
                        });
                    }
                }
                for scope in scopes.values() {
                    if let Some(((turn_id, request_id), _)) = scope.open_prepares.iter().next() {
                        return Err(PortableArchiveError::IncompleteExecution {
                            index: Some(index),
                            reason: format!(
                                "turn ended while context/prepare for turn `{turn_id}` request `{request_id}` was still open"
                            ),
                        });
                    }
                    if let Some(((turn_id, request_id), _)) = scope.open_model_calls.iter().next() {
                        return Err(PortableArchiveError::IncompleteExecution {
                            index: Some(index),
                            reason: format!(
                                "turn ended while model/call for turn `{turn_id}` request `{request_id}` was still open"
                            ),
                        });
                    }
                    if let Some((request_id, _)) = &scope.open_model {
                        return Err(PortableArchiveError::IncompleteExecution {
                            index: Some(index),
                            reason: format!(
                                "turn ended while model request `{request_id}` was still open"
                            ),
                        });
                    }
                    if let Some((call_id, _)) = scope.open_calls.iter().next() {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: format!("turn ended with unfinished tool call `{call_id}`"),
                        });
                    }
                    if let Some((batch_id, _)) = scope.open_batches.iter().next() {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: format!(
                                "turn ended with unfinished tool call batch `{batch_id}`"
                            ),
                        });
                    }
                    if let Some((call_id, _)) = scope
                        .request_uses
                        .iter()
                        .chain(scope.request_started.iter())
                        .next()
                    {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: format!("turn ended with uncompleted tool use `{call_id}`"),
                        });
                    }
                }
            }
            EventKind::ModelStart(data) => {
                let scope = scopes.entry(scope_key).or_default();
                if let Some((call_id, _)) = scope.open_calls.iter().next() {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: format!("model/start began with unfinished tool call `{call_id}`"),
                    });
                }
                if let Some((existing, _)) = &scope.open_model {
                    return Err(PortableArchiveError::IncompleteExecution {
                        index: Some(index),
                        reason: format!(
                            "model/start `{}` began before previous model request `{existing}` ended",
                            data.request_id
                        ),
                    });
                }
                scope.open_model = Some((data.request_id.clone(), index));
                scope.request_started.clear();
                scope.request_uses.clear();
            }
            EventKind::ToolUseStart(data) => {
                if data.call_id.trim().is_empty() || data.name.trim().is_empty() {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: "step/tool-use-start requires non-empty call_id and name".into(),
                    });
                }
                let scope = scopes.entry(scope_key).or_default();
                if scope.open_calls.contains_key(&data.call_id)
                    || scope.request_started.contains_key(&data.call_id)
                {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: format!("duplicate open tool call id `{}`", data.call_id),
                    });
                }
                scope.request_started.insert(data.call_id.clone(), index);
            }
            EventKind::ToolUse(data) => {
                if data.call.id.trim().is_empty() || data.call.name.trim().is_empty() {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: "step/tool-use requires non-empty call id and name".into(),
                    });
                }
                let scope = scopes.entry(scope_key).or_default();
                if scope.open_calls.contains_key(&data.call.id)
                    || scope.request_uses.contains_key(&data.call.id)
                {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: format!("duplicate open tool call id `{}`", data.call.id),
                    });
                }
                scope.request_uses.insert(data.call.id.clone(), index);
            }
            EventKind::ModelContent(data) => {
                let scope = scopes.entry(scope_key).or_default();
                let mut content_tool_ids = BTreeSet::new();
                for part in &data.content {
                    if let MessagePart::ToolUse { id, name, .. } = part {
                        if id.trim().is_empty() || name.trim().is_empty() {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: "step/model-content tool_use part requires non-empty id and name"
                                    .into(),
                            });
                        }
                        if !content_tool_ids.insert(id.as_str()) {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: format!(
                                    "duplicate tool_use id `{id}` inside step/model-content"
                                ),
                            });
                        }
                        if scope.open_calls.contains_key(id) {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: format!("duplicate open tool call id `{id}`"),
                            });
                        }
                        scope.request_uses.entry(id.clone()).or_insert(index);
                    }
                }
            }
            EventKind::ModelOutputEnd(data) => {
                let scope = scopes.entry(scope_key).or_default();
                let key = (data.turn_id.clone(), data.request_id.clone());
                scope.open_prepares.remove(&key);
                scope.open_model_calls.remove(&key);
                if let Some((existing, _)) = scope.open_model.take()
                    && existing != data.request_id
                {
                    return Err(PortableArchiveError::IncompleteExecution {
                        index: Some(index),
                        reason: format!(
                            "step/model-output-end `{}` does not match open model request `{existing}`",
                            data.request_id
                        ),
                    });
                }
                match &data.outcome {
                    ModelOutputOutcome::Completed { .. } => {
                        for (started_id, &started_at) in &scope.request_started {
                            if !scope.request_uses.contains_key(started_id) {
                                return Err(PortableArchiveError::BrokenToolIntegrity {
                                    index: Some(started_at),
                                    reason: format!(
                                        "step/tool-use-start `{started_id}` completed without matching step/tool-use"
                                    ),
                                });
                            }
                        }
                        let uses = std::mem::take(&mut scope.request_uses);
                        scope.request_started.clear();
                        for (call_id, use_index) in uses {
                            if scope
                                .open_calls
                                .insert(call_id.clone(), (use_index, None))
                                .is_some()
                            {
                                return Err(PortableArchiveError::BrokenToolIntegrity {
                                    index: Some(use_index),
                                    reason: format!("duplicate open tool call id `{call_id}`"),
                                });
                            }
                        }
                    }
                    ModelOutputOutcome::Failed { .. } | ModelOutputOutcome::Cancelled { .. } => {
                        scope.request_started.clear();
                        scope.request_uses.clear();
                    }
                }
            }
            EventKind::ToolCall(data) => {
                if data.calls.is_empty() {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: "step/tool-call must contain at least one tool call".into(),
                    });
                }
                let scope = scopes.entry(scope_key).or_default();
                let mut batch_ids = BTreeSet::new();
                for call in &data.calls {
                    if call.id.trim().is_empty() || call.name.trim().is_empty() {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: "step/tool-call entry requires non-empty id and name".into(),
                        });
                    }
                    if !batch_ids.insert(call.id.clone()) {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: format!(
                                "duplicate call id `{}` inside step/tool-call",
                                call.id
                            ),
                        });
                    }
                    if scope.request_uses.contains_key(&call.id)
                        || scope.request_started.contains_key(&call.id)
                    {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: format!(
                                "step/tool-call references call_id `{}` before model output ended",
                                call.id
                            ),
                        });
                    }
                    match scope.open_calls.get_mut(&call.id) {
                        Some((_, Some(existing_batch))) => {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: format!(
                                    "duplicate open tool call id `{}` across batches `{existing_batch}` and `{}`",
                                    call.id, event.id
                                ),
                            });
                        }
                        Some((_, owner @ None)) => {
                            *owner = Some(event.id.clone());
                        }
                        None => {
                            scope
                                .open_calls
                                .insert(call.id.clone(), (index, Some(event.id.clone())));
                        }
                    }
                }
                scope.open_batches.insert(event.id.clone(), batch_ids);
            }
            EventKind::ToolStart(data) => {
                let scope = scopes.entry(scope_key).or_default();
                validate_tool_batch_member(
                    scope,
                    index,
                    "step/tool-start",
                    &data.call_event_id,
                    &data.call_id,
                )?;
            }
            EventKind::ToolCompleted(data) => {
                let scope = scopes.entry(scope_key).or_default();
                validate_tool_batch_member(
                    scope,
                    index,
                    "step/tool-completed",
                    &data.call_event_id,
                    &data.call_id,
                )?;
            }
            EventKind::ToolResult(data) => {
                if data.results.is_empty() {
                    return Err(PortableArchiveError::BrokenToolIntegrity {
                        index: Some(index),
                        reason: "step/tool-result must contain at least one result".into(),
                    });
                }
                let scope = scopes.entry(scope_key).or_default();
                if let Some(call_event_id) = &data.call_event_id {
                    let Some(batch) = scope.open_batches.get_mut(call_event_id) else {
                        return Err(PortableArchiveError::BrokenToolIntegrity {
                            index: Some(index),
                            reason: format!(
                                "step/tool-result references unknown or settled call_event_id `{call_event_id}`"
                            ),
                        });
                    };
                    for item in &data.results {
                        if !batch.remove(&item.call_id) {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: format!(
                                    "step/tool-result call_id `{}` does not belong to open call_event_id `{call_event_id}`",
                                    item.call_id
                                ),
                            });
                        }
                        match scope.open_calls.remove(&item.call_id) {
                            Some((_, Some(owner))) if owner == *call_event_id => {}
                            _ => {
                                return Err(PortableArchiveError::BrokenToolIntegrity {
                                    index: Some(index),
                                    reason: format!(
                                        "unpaired step/tool-result for call_id `{}`",
                                        item.call_id
                                    ),
                                });
                            }
                        }
                    }
                    if batch.is_empty() {
                        scope.open_batches.remove(call_event_id);
                    }
                } else {
                    for item in &data.results {
                        let Some((_, owner_batch)) = scope.open_calls.remove(&item.call_id) else {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: format!(
                                    "unpaired step/tool-result for call_id `{}`",
                                    item.call_id
                                ),
                            });
                        };
                        if let Some(batch_id) = owner_batch {
                            return Err(PortableArchiveError::BrokenToolIntegrity {
                                index: Some(index),
                                reason: format!(
                                    "step/tool-result without call_event_id cannot settle step/tool-call batch `{batch_id}`"
                                ),
                            });
                        }
                    }
                }
            }
            EventKind::ApprovalRequest(data) => {
                if data.approval_id.trim().is_empty() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "approval/request approval_id must not be empty".into(),
                    });
                }
                if matches!(&data.source, crate::ApprovalSource::Turn { turn_id } if turn_id.trim().is_empty())
                {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "approval/request turn_id must not be empty".into(),
                    });
                }
                if approvals.contains_key(&data.approval_id) {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!("duplicate approval_id `{}`", data.approval_id),
                    });
                }
                approvals.insert(
                    data.approval_id.clone(),
                    ApprovalValidationState::Open(index),
                );
            }
            EventKind::ApprovalRespond(data) => {
                if let Some(reason) = &data.reason {
                    match crate::ApprovalRespondData::normalize_reason(
                        data.decision,
                        Some(reason.clone()),
                    ) {
                        Ok(Some(normalized)) if normalized == *reason => {}
                        Ok(_) => {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: "approval/respond reason must be trimmed, non-empty, and only present on deny decisions".into(),
                            });
                        }
                        Err(err) => {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: format!("approval/respond {err}"),
                            });
                        }
                    }
                }
                match approvals.get_mut(&data.approval_id) {
                    Some(state @ ApprovalValidationState::Open(_)) => {
                        *state = ApprovalValidationState::Responded;
                    }
                    _ => {
                        return Err(PortableArchiveError::InvalidEvent {
                            index,
                            reason: format!(
                                "approval/respond references unknown or already-resolved approval_id `{}`",
                                data.approval_id
                            ),
                        });
                    }
                }
            }
            EventKind::ApprovalCancelled(data) => match approvals.get_mut(&data.approval_id) {
                Some(
                    state @ (ApprovalValidationState::Open(_) | ApprovalValidationState::Responded),
                ) => {
                    *state = ApprovalValidationState::Cancelled;
                }
                _ => {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "approval/cancelled references unknown or already-resolved approval_id `{}`",
                            data.approval_id
                        ),
                    });
                }
            },
            EventKind::ExecStarted(data) => {
                if data.task_id.trim().is_empty() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: "exec/started task_id must not be empty".into(),
                    });
                }
                if open_execs.insert(data.task_id.clone(), index).is_some() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!("duplicate open exec task_id `{}`", data.task_id),
                    });
                }
            }
            EventKind::ExecEnded(data) => {
                if open_execs.remove(&data.task_id).is_none() {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "exec/ended references unknown or already-ended task_id `{}`",
                            data.task_id
                        ),
                    });
                }
                if data.status != ExecStatus::Cancelled && !branch_interrupted {
                    unwoken_exec_ends.insert(event.id.clone(), index);
                }
            }
            EventKind::ContextCompact(_) => {
                pending_compact_commands.insert(event.sequence, index);
            }
            EventKind::ContextCompactionStart(data) => {
                if data.through > event.sequence {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "context/compaction-start through {} exceeds event sequence {}",
                            data.through, event.sequence
                        ),
                    });
                }
                if let Some(existing) = &open_compaction {
                    return Err(PortableArchiveError::IncompleteExecution {
                        index: Some(index),
                        reason: format!(
                            "context/compaction-start overlapped open compaction started at sequence {}",
                            existing.start_seq
                        ),
                    });
                }
                if let Some(command_seq) = data.command
                    && (command_seq >= event.sequence
                        || pending_compact_commands.remove(&command_seq).is_none())
                {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "context/compaction-start references unknown or already-settled context/compact command {command_seq}"
                        ),
                    });
                }
                open_compaction = Some(OpenCompaction {
                    start_seq: event.sequence,
                    command_seq: data.command,
                    index,
                });
            }
            EventKind::ContextCompaction(data) => {
                if data.through > event.sequence {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "context/compaction through {} exceeds event sequence {}",
                            data.through, event.sequence
                        ),
                    });
                }
                match data.start {
                    Some(start_seq) => {
                        let Some(open) = open_compaction.take() else {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: format!(
                                    "context/compaction references start sequence {start_seq} with no open context/compaction-start"
                                ),
                            });
                        };
                        if start_seq != open.start_seq {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: format!(
                                    "context/compaction start {:?} does not match open context/compaction-start at sequence {}",
                                    data.start, open.start_seq
                                ),
                            });
                        }
                        if data.command != open.command_seq {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: format!(
                                    "context/compaction command {:?} does not match open context/compaction-start command {:?}",
                                    data.command, open.command_seq
                                ),
                            });
                        }
                    }
                    None => {
                        let Some(command_seq) = data.command else {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: if let Some(open) = &open_compaction {
                                    format!(
                                        "context/compaction start None does not match open context/compaction-start at sequence {}",
                                        open.start_seq
                                    )
                                } else {
                                    "context/compaction without open start must settle a pending context/compact command"
                                        .into()
                                },
                            });
                        };
                        if let Some(open) = &open_compaction
                            && open.command_seq == Some(command_seq)
                        {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: format!(
                                    "context/compaction start None does not match open context/compaction-start at sequence {}",
                                    open.start_seq
                                ),
                            });
                        }
                        if command_seq >= event.sequence
                            || pending_compact_commands.remove(&command_seq).is_none()
                        {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: format!(
                                    "context/compaction references unknown or already-settled context/compact command {command_seq}"
                                ),
                            });
                        }
                        if matches!(data.outcome, ContextCompactionResult::Completed { .. }) {
                            return Err(PortableArchiveError::InvalidEvent {
                                index,
                                reason: "completed context/compaction requires a matching context/compaction-start"
                                    .into(),
                            });
                        }
                    }
                }
                if let ContextCompactionResult::Completed { retain_from, .. } = &data.outcome
                    && !seen_ids.contains(retain_from)
                {
                    return Err(PortableArchiveError::InvalidEvent {
                        index,
                        reason: format!(
                            "context/compaction retain_from `{retain_from}` does not match any event id in the archive"
                        ),
                    });
                }
            }
            _ => {}
        }
    }

    let total_bytes = encoded_archive_len(archive)?;
    if total_bytes > MAX_PORTABLE_ARCHIVE_BYTES {
        return Err(PortableArchiveError::ArchiveTooLarge {
            bytes: total_bytes,
            limit: MAX_PORTABLE_ARCHIVE_BYTES,
        });
    }

    for scope in scopes.values() {
        if let Some((call_id, &(call_index, _))) = scope.open_calls.iter().next() {
            return Err(PortableArchiveError::BrokenToolIntegrity {
                index: Some(call_index),
                reason: format!("unfinished tool call `{call_id}` has no matching tool result"),
            });
        }
        if let Some((batch_id, _)) = scope.open_batches.iter().next() {
            return Err(PortableArchiveError::BrokenToolIntegrity {
                index: None,
                reason: format!("unfinished tool call batch `{batch_id}` has unsettled calls"),
            });
        }
        if let Some((call_id, &use_index)) = scope
            .request_uses
            .iter()
            .chain(scope.request_started.iter())
            .next()
        {
            return Err(PortableArchiveError::BrokenToolIntegrity {
                index: Some(use_index),
                reason: format!("unfinished tool use `{call_id}` has no matching tool result"),
            });
        }
        if let Some(((turn_id, request_id), &prep_index)) = scope.open_prepares.iter().next() {
            return Err(PortableArchiveError::IncompleteExecution {
                index: Some(prep_index),
                reason: format!(
                    "context/prepare for turn `{turn_id}` request `{request_id}` has no matching model/call or step/model-output-end"
                ),
            });
        }
        if let Some(((turn_id, request_id), &call_index)) = scope.open_model_calls.iter().next() {
            return Err(PortableArchiveError::IncompleteExecution {
                index: Some(call_index),
                reason: format!(
                    "model/call for turn `{turn_id}` request `{request_id}` has no matching step/model-output-end"
                ),
            });
        }
        if let Some((request_id, start_index)) = &scope.open_model {
            return Err(PortableArchiveError::IncompleteExecution {
                index: Some(*start_index),
                reason: format!("model request `{request_id}` has no matching model-output-end"),
            });
        }
    }
    if let Some((turn_id, start_index)) = open_turn {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(start_index),
            reason: format!("turn `{turn_id}` has no matching turn/end"),
        });
    }
    if let Some((approval_id, req_index)) =
        approvals.into_iter().find_map(|(id, state)| match state {
            ApprovalValidationState::Open(req_index) => Some((id, req_index)),
            ApprovalValidationState::Responded | ApprovalValidationState::Cancelled => None,
        })
    {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(req_index),
            reason: format!("approval request `{approval_id}` is unresolved"),
        });
    }
    if let Some((task_id, start_index)) = open_execs.into_iter().next() {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(start_index),
            reason: format!("background execution task `{task_id}` has no matching exec/ended"),
        });
    }
    if let Some((ended_id, end_index)) = unwoken_exec_ends.into_iter().next() {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(end_index),
            reason: format!("background execution `{ended_id}` ended without a settled wake input"),
        });
    }
    if let Some(open) = open_compaction {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(open.index),
            reason: "context compaction started without a matching context/compaction result"
                .into(),
        });
    }
    if let Some((command_seq, command_index)) = pending_compact_commands.into_iter().next() {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(command_index),
            reason: format!(
                "context/compact command at sequence {command_seq} has no matching compaction settlement"
            ),
        });
    }
    if let Some((input_id, input_index)) = pending_driving_inputs.into_iter().next() {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(input_index),
            reason: format!(
                "driving input `{input_id}` was not consumed or deleted and would trigger automatic execution"
            ),
        });
    }
    if let Some((input_id, withdraw_index)) = withdrawn_unapplied_inputs.into_iter().next() {
        return Err(PortableArchiveError::IncompleteExecution {
            index: Some(withdraw_index),
            reason: format!(
                "input/withdraw for unapplied input `{input_id}` has no matching input/deleted"
            ),
        });
    }
    Ok(())
}

fn validate_tool_batch_member(
    scope: &ScopeToolState,
    index: usize,
    kind: &str,
    call_event_id: &str,
    call_id: &str,
) -> Result<(), PortableArchiveError> {
    let Some((_, owner)) = scope.open_calls.get(call_id) else {
        return Err(PortableArchiveError::BrokenToolIntegrity {
            index: Some(index),
            reason: format!("{kind} references unknown or already-closed call_id `{call_id}`"),
        });
    };
    let Some(batch) = scope.open_batches.get(call_event_id) else {
        return Err(PortableArchiveError::BrokenToolIntegrity {
            index: Some(index),
            reason: format!("{kind} references unknown call_event_id `{call_event_id}`"),
        });
    };
    if owner.as_deref() != Some(call_event_id) || !batch.contains(call_id) {
        return Err(PortableArchiveError::BrokenToolIntegrity {
            index: Some(index),
            reason: format!(
                "{kind} call_id `{call_id}` does not belong to call_event_id `{call_event_id}`"
            ),
        });
    }
    Ok(())
}

fn validate_event_file_references(
    index: usize,
    kind: &EventKind,
) -> Result<(), PortableArchiveError> {
    match kind {
        EventKind::InputMessage(data) => {
            validate_input_message_file_references(index, data)?;
        }
        EventKind::InputWithdraw(data) => {
            if let Some(steer) = &data.steer {
                validate_input_message_file_references(index, steer)?;
            }
        }
        EventKind::ExecStarted(data) => {
            if !data.output_path.trim().is_empty() {
                return Err(PortableArchiveError::UnsupportedFileReference {
                    index,
                    reason: format!(
                        "exec/started task `{}` references source-local output_path",
                        data.task_id
                    ),
                });
            }
            if data.env.is_some() {
                return Err(PortableArchiveError::UnsupportedFileReference {
                    index,
                    reason: format!(
                        "exec/started task `{}` references source-local execution environment",
                        data.task_id
                    ),
                });
            }
        }
        EventKind::ExecEnded(data) => {
            validate_tool_result(index, &data.result)?;
        }
        EventKind::ModelContent(data) => {
            for part in &data.content {
                validate_message_part(index, part)?;
            }
        }
        EventKind::ContextPrepare(data) => {
            for message in &data.request.messages {
                validate_message(index, message)?;
            }
        }
        EventKind::ModelCall(data) => {
            for message in &data.request.messages {
                validate_message(index, message)?;
            }
        }
        EventKind::ToolCompleted(data) => {
            validate_tool_result(index, &data.result)?;
        }
        EventKind::ToolResult(data) => {
            for item in &data.results {
                validate_tool_result(index, &item.result)?;
            }
        }
        EventKind::ContextCompaction(data) => {
            if let ContextCompactionResult::Completed {
                replacement,
                context_baseline,
                ..
            } = &data.outcome
            {
                for message in replacement {
                    validate_message(index, message)?;
                }
                for entry in context_baseline {
                    validate_message(index, &entry.message)?;
                }
            }
        }
        EventKind::Extension(ext) if ext.domain() == "attachments" => {
            return Err(PortableArchiveError::UnsupportedFileReference {
                index,
                reason: format!("{} carries source-local session file references", ext.key()),
            });
        }
        EventKind::InputApplied(_)
        | EventKind::InputConsumed(_)
        | EventKind::InputDeleted(_)
        | EventKind::StopInterrupt(_)
        | EventKind::ApprovalRequest(_)
        | EventKind::ApprovalRespond(_)
        | EventKind::ApprovalCancelled(_)
        | EventKind::PermissionChanged(_)
        | EventKind::TurnStart(_)
        | EventKind::TurnEnd(_)
        | EventKind::PromptChanged(_)
        | EventKind::PromptConfigureRequest(_)
        | EventKind::PromptConfigureResult(_)
        | EventKind::ContextConfigured(_)
        | EventKind::ContextScope(_)
        | EventKind::ContextCompact(_)
        | EventKind::ContextCompactionStart(_)
        | EventKind::ContextBudget(_)
        | EventKind::ModelUsage(_)
        | EventKind::ModelStart(_)
        | EventKind::Thinking(_)
        | EventKind::Text(_)
        | EventKind::ToolUseStart(_)
        | EventKind::ToolUse(_)
        | EventKind::ModelOutputEnd(_)
        | EventKind::ProviderTool(_)
        | EventKind::Source(_)
        | EventKind::ToolCall(_)
        | EventKind::ToolStart(_)
        | EventKind::BranchCreate(_)
        | EventKind::BranchStart(_)
        | EventKind::BranchResume(_)
        | EventKind::BranchCreateFailed(_)
        | EventKind::BranchEnd(_)
        | EventKind::BranchEnded(_)
        | EventKind::BranchDefault(_)
        | EventKind::CollaborationRequest(_)
        | EventKind::CollaborationCancel(_)
        | EventKind::CollaborationClose(_)
        | EventKind::CollaborationMessage(_)
        | EventKind::CollaborationDelivered(_)
        | EventKind::CollaborationResult(_)
        | EventKind::SessionForked(_)
        | EventKind::Extension(_) => {}
    }
    Ok(())
}

fn validate_input_message_file_references(
    index: usize,
    data: &InputMessageData,
) -> Result<(), PortableArchiveError> {
    if let Some(user) = &data.user {
        for block in &user.content {
            match block {
                ContentBlock::Attachment { file_id, name, .. } => {
                    return Err(PortableArchiveError::UnsupportedFileReference {
                        index,
                        reason: format!(
                            "attachment `{name}` references source-local fileId `{file_id}`"
                        ),
                    });
                }
                ContentBlock::Image { source } => {
                    validate_image_source(index, source)?;
                }
                ContentBlock::Text { .. } => {}
            }
        }
    }
    Ok(())
}

fn validate_message(index: usize, message: &Message) -> Result<(), PortableArchiveError> {
    if let MessageContent::Parts(parts) = &message.content {
        for part in parts {
            validate_message_part(index, part)?;
        }
    }
    Ok(())
}

fn validate_message_part(index: usize, part: &MessagePart) -> Result<(), PortableArchiveError> {
    match part {
        MessagePart::Image { source } => validate_image_source(index, source)?,
        MessagePart::ToolResult { content, .. } => validate_tool_content(index, content)?,
        MessagePart::Text { .. } | MessagePart::ToolUse { .. } | MessagePart::Thinking { .. } => {}
    }
    Ok(())
}

fn validate_tool_result(index: usize, result: &ToolResult) -> Result<(), PortableArchiveError> {
    validate_tool_content(index, &result.content)?;
    if let Some(blob_refs) = &result.blob_refs
        && !blob_refs.is_empty()
    {
        return Err(PortableArchiveError::UnsupportedFileReference {
            index,
            reason: format!(
                "tool result carries {} source-local blob_refs",
                blob_refs.len()
            ),
        });
    }
    if let Some(task) = &result.background_task
        && task
            .output_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
    {
        return Err(PortableArchiveError::UnsupportedFileReference {
            index,
            reason: format!(
                "tool result backgroundTask `{}` references source-local outputPath",
                task.task_id
            ),
        });
    }
    if let Some(messages) = &result.context_messages {
        for message in messages {
            validate_message(index, message)?;
        }
    }
    Ok(())
}

fn validate_tool_content(index: usize, content: &ToolContent) -> Result<(), PortableArchiveError> {
    if let ToolContent::Blocks(blocks) = content {
        for block in blocks {
            if let ToolContentBlock::Image { source } = block {
                validate_image_source(index, source)?;
            }
        }
    }
    Ok(())
}

fn validate_image_source(index: usize, source: &ImageSource) -> Result<(), PortableArchiveError> {
    if source.source_type == ImageSourceType::File || source.file_id.is_some() {
        return Err(PortableArchiveError::UnsupportedFileReference {
            index,
            reason: "file-backed image references are source-local and not portable".into(),
        });
    }
    Ok(())
}

fn validate_root_timeline(index: usize, timeline: &str) -> Result<(), PortableArchiveError> {
    if timeline != ROOT_BRANCH_ID {
        return Err(PortableArchiveError::ForbiddenRuntimeState {
            index,
            reason: format!(
                "timeline reference `{timeline}` must be normalized to `{ROOT_BRANCH_ID}`"
            ),
        });
    }
    Ok(())
}

fn validate_root_scope(index: usize, scope: &PromptScope) -> Result<(), PortableArchiveError> {
    let timeline = match scope {
        PromptScope::Branch { timeline }
        | PromptScope::Turn { timeline, .. }
        | PromptScope::Task { timeline, .. } => timeline,
    };
    validate_root_timeline(index, timeline)
}

fn validate_request_metadata(
    index: usize,
    metadata: Option<&RequestMetadata>,
) -> Result<(), PortableArchiveError> {
    let Some(meta) = metadata else {
        return Ok(());
    };
    if meta.session_id.is_some()
        || meta.run_id.is_some()
        || meta.trace_id.is_some()
        || meta.agent_id.is_some()
    {
        return Err(PortableArchiveError::ForbiddenRuntimeState {
            index,
            reason: "request metadata must not carry ephemeral runtime handles (sessionId, runId, traceId, agentId)".into(),
        });
    }
    if meta
        .startup
        .as_ref()
        .is_some_and(|startup| startup.connection.is_some())
    {
        return Err(PortableArchiveError::ForbiddenRuntimeState {
            index,
            reason: "request metadata must not carry startup connection handles".into(),
        });
    }
    for key in meta.extensions.keys() {
        if is_sensitive_metadata_key(key) {
            return Err(PortableArchiveError::ForbiddenRuntimeState {
                index,
                reason: format!("request metadata must not carry credential field `{key}`"),
            });
        }
    }
    Ok(())
}

pub fn portable_provenance_event(
    archive: &PortableSessionArchive,
    id: String,
    now: u64,
) -> Result<AgentEvent, PortableArchiveError> {
    let imported_count = archive.events.len() as u64;
    let provenance_seq = imported_count
        .checked_add(1)
        .filter(|&seq| seq <= JS_MAX_SAFE_INTEGER)
        .ok_or_else(|| PortableArchiveError::InvalidEvent {
            index: archive.events.len(),
            reason: "provenance sequence exceeds JS safe integer range".into(),
        })?;
    let mut data = Map::new();
    data.insert("formatVersion".into(), json!(archive.format_version));
    data.insert("source".into(), json!(PORTABLE_IMPORT_SOURCE));
    data.insert("importedEventCount".into(), json!(imported_count));
    data.insert(
        "meaning".into(),
        json!("Imported portable session archive; historical execution is not resumed"),
    );
    if let Some(source_session_id) = &archive.source_session_id {
        data.insert("sourceSessionId".into(), json!(source_session_id));
    }
    if let Some(source_branch_id) = &archive.source_branch_id {
        data.insert("sourceBranchId".into(), json!(source_branch_id));
    }
    if let Some(cut_seq) = archive.cut_seq {
        data.insert("cutSeq".into(), json!(cut_seq));
    }
    if let Some(exported_at_ms) = archive.exported_at_ms {
        data.insert("exportedAtMs".into(), json!(exported_at_ms));
    }
    let provenance = ExtensionEvent::new("import", "imported", Value::Object(data))
        .map_err(PortableArchiveError::Encoding)?;
    let provenance_event = AgentEvent {
        id,
        sequence: provenance_seq,
        create_at: now.min(JS_MAX_SAFE_INTEGER),
        tags: Some(vec![PORTABLE_IMPORT_TAG.to_owned()]),
        parent_call_id: None,
        kind: EventKind::Extension(provenance),
    };
    let bytes = json_encoded_len(&provenance_event)?;
    if bytes > MAX_PORTABLE_EVENT_BYTES {
        return Err(PortableArchiveError::OversizedEvent {
            index: archive.events.len(),
            bytes,
            limit: MAX_PORTABLE_EVENT_BYTES,
        });
    }
    Ok(provenance_event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InputMessageData, InputMode};

    #[test]
    fn export_excludes_and_import_rejects_external_agent_cursor_recovery_state() {
        let cursor = ExtensionEvent::new(
            "external_agent",
            "cursor",
            json!({
                "dimSessionId": "src-session",
                "dimBranchId": "main",
                "externalSessionId": "ext-sess-1",
                "resumeToken": "opaque-tok-1"
            }),
        )
        .unwrap();
        let raw = vec![
            (
                ROOT_BRANCH_ID.to_owned(),
                AgentEvent {
                    id: "in-1".into(),
                    sequence: 1,
                    create_at: 1_700_000_000_001,
                    tags: None,
                    parent_call_id: None,
                    kind: EventKind::InputMessage(InputMessageData::text(
                        "hello",
                        Some(InputMode::Append),
                    )),
                },
            ),
            (
                ROOT_BRANCH_ID.to_owned(),
                AgentEvent {
                    id: "cur-1".into(),
                    sequence: 2,
                    create_at: 1_700_000_000_002,
                    tags: None,
                    parent_call_id: None,
                    kind: EventKind::Extension(cursor.clone()),
                },
            ),
            (
                ROOT_BRANCH_ID.to_owned(),
                AgentEvent {
                    id: "in-2".into(),
                    sequence: 3,
                    create_at: 1_700_000_000_003,
                    tags: None,
                    parent_call_id: None,
                    kind: EventKind::InputMessage(InputMessageData::text(
                        "world",
                        Some(InputMode::Append),
                    )),
                },
            ),
        ];

        let sanitized = sanitize_portable_chain(&raw);
        assert_eq!(sanitized.len(), 2);
        assert_eq!(sanitized[0].id, "in-1");
        assert_eq!(sanitized[0].sequence, 1);
        assert_eq!(sanitized[1].id, "in-2");
        assert_eq!(sanitized[1].sequence, 2);
        assert!(
            sanitized
                .iter()
                .all(|ev| ev.kind.key() != "external_agent/cursor")
        );

        let clean_archive = PortableSessionArchive {
            format_version: PORTABLE_ARCHIVE_VERSION,
            title: None,
            source_session_id: Some("src-session".into()),
            source_branch_id: Some(ROOT_BRANCH_ID.to_owned()),
            cut_seq: Some(3),
            exported_at_ms: Some(1_700_000_000_010),
            events: sanitized,
        };
        validate_portable_archive(&clean_archive).unwrap();

        let poisoned_archive = PortableSessionArchive {
            format_version: PORTABLE_ARCHIVE_VERSION,
            title: None,
            source_session_id: None,
            source_branch_id: None,
            cut_seq: None,
            exported_at_ms: None,
            events: vec![AgentEvent {
                id: "cur-injected".into(),
                sequence: 1,
                create_at: 1_700_000_000_001,
                tags: None,
                parent_call_id: None,
                kind: EventKind::Extension(cursor),
            }],
        };
        assert!(matches!(
            validate_portable_archive(&poisoned_archive),
            Err(PortableArchiveError::ForbiddenRuntimeState { index: 0, .. })
        ));
    }

    #[test]
    fn approval_respond_reason_validation_matches_event_contract() {
        let make_archive =
            |decision: crate::ApprovalDecision, reason: Option<String>| PortableSessionArchive {
                format_version: PORTABLE_ARCHIVE_VERSION,
                title: None,
                source_session_id: None,
                source_branch_id: None,
                cut_seq: None,
                exported_at_ms: None,
                events: vec![
                    AgentEvent {
                        id: "req-1".into(),
                        sequence: 1,
                        create_at: 1_700_000_000_001,
                        tags: None,
                        parent_call_id: None,
                        kind: EventKind::ApprovalRequest(crate::ApprovalRequestData {
                            approval_id: "ap-1".into(),
                            source: crate::ApprovalSource::User {
                                operation_id: "op-1".into(),
                            },
                            call: crate::ApprovalCallData {
                                name: "shell".into(),
                                input: crate::JsonObject::new(),
                            },
                            reason: "confirm".into(),
                            env: None,
                        }),
                    },
                    AgentEvent {
                        id: "res-1".into(),
                        sequence: 2,
                        create_at: 1_700_000_000_002,
                        tags: None,
                        parent_call_id: None,
                        kind: EventKind::ApprovalRespond(crate::ApprovalRespondData {
                            approval_id: "ap-1".into(),
                            decision,
                            reason,
                        }),
                    },
                ],
            };

        validate_portable_archive(&make_archive(
            crate::ApprovalDecision::Deny,
            Some("use staging instead".into()),
        ))
        .unwrap();
        validate_portable_archive(&make_archive(crate::ApprovalDecision::Allow, None)).unwrap();

        let mut archive = make_archive(crate::ApprovalDecision::Allow, None);
        for turn_id in ["t1", " ", ""] {
            let EventKind::ApprovalRequest(request) = &mut archive.events[0].kind else {
                unreachable!()
            };
            request.source = crate::ApprovalSource::Turn {
                turn_id: turn_id.into(),
            };
            let decoded =
                PortableSessionArchive::from_json_str(&archive.to_json_string().unwrap()).unwrap();
            assert_eq!(archive, decoded);
            if turn_id == "t1" {
                validate_portable_archive(&decoded).unwrap();
            } else {
                assert!(matches!(
                    validate_portable_archive(&decoded),
                    Err(PortableArchiveError::InvalidEvent { index: 0, .. })
                ));
            }
        }

        assert!(matches!(
            validate_portable_archive(&make_archive(
                crate::ApprovalDecision::Allow,
                Some("unexpected".into()),
            )),
            Err(PortableArchiveError::InvalidEvent { index: 1, .. })
        ));
        assert!(matches!(
            validate_portable_archive(&make_archive(
                crate::ApprovalDecision::Deny,
                Some("  padded  ".into()),
            )),
            Err(PortableArchiveError::InvalidEvent { index: 1, .. })
        ));
        assert!(matches!(
            validate_portable_archive(&make_archive(
                crate::ApprovalDecision::Deny,
                Some("x".repeat(crate::ApprovalRespondData::MAX_REASON_BYTES + 1)),
            )),
            Err(PortableArchiveError::InvalidEvent { index: 1, .. })
        ));
    }

    #[test]
    fn settled_respond_then_cancelled_approval_strips_on_export_and_validates_both_forms() {
        let req = |id: &str, seq: u64, approval_id: &str| AgentEvent {
            id: id.into(),
            sequence: seq,
            create_at: 1_700_000_000_000 + seq,
            tags: None,
            parent_call_id: None,
            kind: EventKind::ApprovalRequest(crate::ApprovalRequestData {
                approval_id: approval_id.into(),
                source: crate::ApprovalSource::User {
                    operation_id: format!("op-{approval_id}"),
                },
                call: crate::ApprovalCallData {
                    name: "shell".into(),
                    input: crate::JsonObject::new(),
                },
                reason: "confirm".into(),
                env: None,
            }),
        };
        let respond = |id: &str, seq: u64, approval_id: &str, reason: Option<&str>| AgentEvent {
            id: id.into(),
            sequence: seq,
            create_at: 1_700_000_000_000 + seq,
            tags: None,
            parent_call_id: None,
            kind: EventKind::ApprovalRespond(crate::ApprovalRespondData {
                approval_id: approval_id.into(),
                decision: crate::ApprovalDecision::Deny,
                reason: reason.map(str::to_owned),
            }),
        };
        let cancel = |id: &str, seq: u64, approval_id: &str| AgentEvent {
            id: id.into(),
            sequence: seq,
            create_at: 1_700_000_000_000 + seq,
            tags: None,
            parent_call_id: None,
            kind: EventKind::ApprovalCancelled(crate::ApprovalCancelledData {
                approval_id: approval_id.into(),
                reason: "Tool execution cancelled".into(),
            }),
        };
        let wrap = |events: Vec<AgentEvent>| PortableSessionArchive {
            format_version: PORTABLE_ARCHIVE_VERSION,
            title: None,
            source_session_id: None,
            source_branch_id: None,
            cut_seq: None,
            exported_at_ms: None,
            events,
        };

        // Raw native history: a1 stopped/cancelled after committed response, a2 accepted denial.
        let raw_events = vec![
            req("req-1", 1, "ap-stopped"),
            respond("res-1", 2, "ap-stopped", Some("rejected after stop")),
            cancel("can-1", 3, "ap-stopped"),
            req("req-2", 4, "ap-accepted"),
            respond("res-2", 5, "ap-accepted", Some("accepted reason")),
        ];

        // 1. Direct validation accepts an unstripped settled response-then-cancellation history.
        validate_portable_archive(&wrap(raw_events.clone())).unwrap();

        // 2. Export strips the superseded response (omitting rejected feedback) while keeping
        //    cancellation and the accepted denial reason.
        let exported = build_portable_archive(&raw_events, PortableExportMetadata::default());
        validate_portable_archive(&exported).unwrap();
        let exported_json = serde_json::to_string(&exported).unwrap();
        assert!(!exported_json.contains("rejected after stop"));
        assert!(exported_json.contains("accepted reason"));
        assert_eq!(exported.events.len(), 4);
        assert!(matches!(
            &exported.events[1].kind,
            EventKind::ApprovalCancelled(data) if data.approval_id == "ap-stopped"
        ));
        assert!(matches!(
            &exported.events[3].kind,
            EventKind::ApprovalRespond(data)
                if data.approval_id == "ap-accepted"
                    && data.reason.as_deref() == Some("accepted reason")
        ));

        // 3. Unresolved cuts and invalid transitions remain rejected.
        assert!(matches!(
            validate_portable_archive(&wrap(vec![req("req-open", 1, "ap-open")])),
            Err(PortableArchiveError::IncompleteExecution { index: Some(0), .. })
        ));
        assert!(matches!(
            validate_portable_archive(&wrap(vec![
                req("req-dup", 1, "ap-dup"),
                respond("res-dup-1", 2, "ap-dup", None),
                respond("res-dup-2", 3, "ap-dup", None),
            ])),
            Err(PortableArchiveError::InvalidEvent { index: 2, .. })
        ));
        assert!(matches!(
            validate_portable_archive(&wrap(vec![
                req("req-after-can", 1, "ap-after-can"),
                cancel("can-first", 2, "ap-after-can"),
                respond("res-late", 3, "ap-after-can", None),
            ])),
            Err(PortableArchiveError::InvalidEvent { index: 2, .. })
        ));
        assert!(matches!(
            validate_portable_archive(&wrap(vec![
                req("req-can2", 1, "ap-can2"),
                cancel("can-1", 2, "ap-can2"),
                cancel("can-2", 3, "ap-can2"),
            ])),
            Err(PortableArchiveError::InvalidEvent { index: 2, .. })
        ));
        assert!(matches!(
            validate_portable_archive(&wrap(vec![
                req("req-reused-1", 1, "ap-reuse"),
                cancel("can-reused-1", 2, "ap-reuse"),
                req("req-reused-2", 3, "ap-reuse"),
                cancel("can-reused-2", 4, "ap-reuse"),
            ])),
            Err(PortableArchiveError::InvalidEvent { index: 2, .. })
        ));
    }
}
