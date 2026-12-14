use serde::{Deserialize, Serialize};
use std::io;

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandshakeRequest {
    pub protocol_version: u16,
    pub product_version: String,
    pub nonce: String,
    pub capability_scope: Vec<String>,
    pub token: String,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Token(..)")
    }
}

/// One-time capability token handed to the host on stdin by its launcher.
pub struct Token([u8; 64]);

impl Token {
    pub fn parse(line: &[u8]) -> Option<Self> {
        let hex = line.strip_suffix(b"\n")?;
        if hex.len() != 64
            || !hex
                .iter()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        Some(Self(hex.try_into().ok()?))
    }

    /// Constant-time comparison so response timing does not leak the token.
    pub fn matches(&self, candidate: &str) -> bool {
        let candidate = candidate.as_bytes();
        candidate.len() == self.0.len()
            && self
                .0
                .iter()
                .zip(candidate)
                .fold(0u8, |diff, (left, right)| diff | (left ^ right))
                == 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandshakeResponse {
    pub protocol_version: u16,
    pub host_version: String,
    pub capabilities: Vec<String>,
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Request {
    Handshake(HandshakeRequest),
    Ping {
        request_id: String,
    },
    Cancel {
        cancellation_id: String,
    },
    Subscribe {
        request_id: String,
        session_id: String,
        branch_id: String,
        after_sequence: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
    },
    Unsubscribe {
        request_id: String,
        subscription_id: String,
    },
    Chat {
        request_id: String,
        action: ChatAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
    },
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ChatAction {
    AcpConversations {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
    },
    AcpTurns {
        conversation_id: String,
        after: u64,
    },
    ListMcpServers,
    SaveMcpServer {
        id: String,
        transport: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<std::collections::BTreeMap<String, String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        headers: Option<std::collections::BTreeMap<String, String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bearer_token: Option<String>,
        enabled: bool,
    },
    SetMcpServerEnabled {
        id: String,
        enabled: bool,
    },
    DeleteMcpServer {
        id: String,
    },
    ListProviders,
    SaveProvider {
        id: Option<String>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        driver_kind: Option<String>,
        base_url: String,
        model_id: String,
        api_key: Option<String>,
        supports_image_input: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        supports_tool_calling: Option<bool>,
        context_window: Option<u64>,
    },
    DeleteProvider {
        id: String,
    },
    DeleteProviderModel {
        provider_id: String,
        model_id: String,
    },
    ProbeProvider {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        driver_kind: Option<String>,
        base_url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<String>,
    },
    ListProviderCatalog,
    UpdateProviderConfig {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<String>,
        #[serde(default)]
        clear_api_key: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
    },
    SetProviderEnabledModels {
        provider_id: String,
        model_ids: Vec<String>,
    },
    RefreshProviderModels {
        provider_id: String,
    },
    ImportElectronData {
        source_dir: String,
        #[serde(default = "default_true")]
        include_providers: bool,
        #[serde(default = "default_true")]
        include_mcp: bool,
        #[serde(default = "default_true")]
        include_agents: bool,
        #[serde(default = "default_true")]
        include_sessions: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_sessions: Option<u32>,
    },
    ListAgents,
    AgentProfile {
        agent_id: String,
    },
    CreateAgent {
        name: String,
        description: String,
        system_prompt: String,
    },
    UpdateAgent {
        agent_id: String,
        name: String,
        description: String,
        system_prompt: String,
        // An omitted field preserves the existing preset; an explicit null clears it.
        #[serde(
            default,
            deserialize_with = "present_model",
            skip_serializing_if = "Option::is_none"
        )]
        default_model: Option<Option<ChatModel>>,
    },
    SetAgentEnabled {
        agent_id: String,
        enabled: bool,
    },
    ListSessions,
    RemoveWorkspaceProject { workspace_id: uuid::Uuid, path: String },
    RemovedWorkspaceProjects { workspace_ids: Vec<uuid::Uuid> },
    CreateSession {
        cwd: String,
        model: Option<ChatModel>,
        agent_id: Option<String>,
        #[serde(default)]
        allows_questions: bool,
        #[serde(default)]
        enable_agent_tools: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace_listing: Option<crate::desktop_workspace_tool::DirectoryIdentity>,
    },
    RenameSession {
        session_id: String,
        title: String,
    },
    SetSessionArchived {
        session_id: String,
        archived: bool,
    },
    SetSessionModel {
        session_id: String,
        model: ChatModel,
    },
    SessionSettings {
        session_id: String,
        branch_id: String,
    },
    ConfigureSession {
        session_id: String,
        branch_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        temperature: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        top_p: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<String>,
        #[serde(default)]
        replace: bool,
    },
    DeleteSession {
        session_id: String,
    },
    ForkForResend {
        session_id: String,
        message_id: String,
        expected_head: u64,
    },
    ForkForRetry {
        session_id: String,
        assistant_message_id: String,
        expected_head: u64,
    },
    BranchFromReply {
        session_id: String,
        message_id: String,
        expected_head: u64,
    },
    ReplaceHistory {
        session_id: String,
        operation_id: String,
        expected_head: u64,
        message_id: String,
        text: Option<String>,
    },
    HistoryReplacementStatus {
        session_id: String,
        operation_id: String,
    },
    SubmitHistoryReplacement {
        session_id: String,
        operation_id: String,
        text: Option<String>,
    },
    History {
        session_id: String,
        branch_id: String,
        after: u64,
    },
    ContextUsage {
        session_id: String,
        branch_id: String,
    },
    ListMemoryViews {
        session_id: String,
        branch_id: String,
        agent_id: String,
    },
    SubmissionReceipt {
        session_id: String,
        branch_id: String,
        submission_id: String,
        #[serde(default)]
        queued: bool,
    },
    BeginCompaction {
        session_id: String,
        branch_id: String,
    },
    CompactionStatus {
        session_id: String,
        branch_id: String,
        sequence: u64,
    },
    Submit {
        session_id: String,
        branch_id: String,
        text: String,
        attachment: Option<ChatImageAttachment>,
        document: Option<ChatDocumentAttachment>,
        #[serde(skip_serializing_if = "Option::is_none")]
        skill: Option<ChatSkillAttachment>,
    },
    QueueText {
        session_id: String,
        text: String,
        #[serde(default)]
        tracked: bool,
    },
    RemoveQueuedInput {
        session_id: String,
        input_id: String,
    },
    EditQueuedText {
        session_id: String,
        input_id: String,
        text: String,
    },
    QueuedEditStatus {
        session_id: String,
        input_id: String,
        operation_id: String,
    },
    MoveQueuedText {
        session_id: String,
        turn_id: String,
        expected_suffix: Vec<String>,
        order: Vec<String>,
    },
    QueuedMoveStatus {
        session_id: String,
        turn_id: String,
        expected_suffix: Vec<String>,
        order: Vec<String>,
        operation_id: String,
    },
    SteerQueuedText {
        session_id: String,
        turn_id: String,
        input_id: String,
    },
    QueuedSteerStatus {
        session_id: String,
        turn_id: String,
        input_id: String,
        operation_id: String,
    },
    Stop {
        session_id: String,
        branch_id: String,
    },
    RespondToQuestion {
        session_id: String,
        request_id: String,
        call_id: String,
        answers: Option<Vec<ChatQuestionAnswer>>,
    },
    ReviewWorkspaceApproval {
        session_id: String,
        branch_id: String,
        approval_id: String,
    },
    AllowWorkspaceApproval {
        session_id: String,
        branch_id: String,
        approval_id: String,
        review_id: String,
    },
    AllowApproval {
        session_id: String,
        branch_id: String,
        approval_id: String,
    },
    DenyApproval {
        session_id: String,
        branch_id: String,
        approval_id: String,
    },
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ChatImageAttachment {
    pub format: ChatImageFormat,
    pub data: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ChatDocumentAttachment {
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ChatSkillAttachment {
    pub text: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ChatImageFormat {
    Jpeg,
    Png,
}

impl std::fmt::Debug for ChatAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.result_kind().fmt(f)
    }
}

impl ChatAction {
    pub(crate) fn session_id_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::RenameSession { session_id, .. }
            | Self::SetSessionArchived { session_id, .. }
            | Self::SetSessionModel { session_id, .. }
            | Self::SessionSettings { session_id, .. }
            | Self::ConfigureSession { session_id, .. }
            | Self::DeleteSession { session_id }
            | Self::ForkForResend { session_id, .. }
            | Self::ForkForRetry { session_id, .. }
            | Self::BranchFromReply { session_id, .. }
            | Self::History { session_id, .. }
            | Self::ContextUsage { session_id, .. }
            | Self::ListMemoryViews { session_id, .. }
            | Self::SubmissionReceipt { session_id, .. }
            | Self::BeginCompaction { session_id, .. }
            | Self::CompactionStatus { session_id, .. }
            | Self::Submit { session_id, .. }
            | Self::QueueText { session_id, .. }
            | Self::RemoveQueuedInput { session_id, .. }
            | Self::EditQueuedText { session_id, .. }
            | Self::QueuedEditStatus { session_id, .. }
            | Self::MoveQueuedText { session_id, .. }
            | Self::QueuedMoveStatus { session_id, .. }
            | Self::SteerQueuedText { session_id, .. }
            | Self::QueuedSteerStatus { session_id, .. }
            | Self::Stop { session_id, .. }
            | Self::RespondToQuestion { session_id, .. }
            | Self::ReviewWorkspaceApproval { session_id, .. }
            | Self::AllowWorkspaceApproval { session_id, .. }
            | Self::AllowApproval { session_id, .. }
            | Self::DenyApproval { session_id, .. } => Some(session_id),
            Self::AcpConversations { .. }
            | Self::AcpTurns { .. }
            | Self::ListMcpServers
            | Self::SaveMcpServer { .. }
            | Self::SetMcpServerEnabled { .. }
            | Self::DeleteMcpServer { .. }
            | Self::ListProviders
            | Self::SaveProvider { .. }
            | Self::DeleteProvider { .. }
            | Self::DeleteProviderModel { .. }
            | Self::ProbeProvider { .. }
            | Self::ListProviderCatalog
            | Self::UpdateProviderConfig { .. }
            | Self::SetProviderEnabledModels { .. }
            | Self::RefreshProviderModels { .. }
            | Self::ImportElectronData { .. }
            | Self::ListAgents
            | Self::AgentProfile { .. }
            | Self::CreateAgent { .. }
            | Self::UpdateAgent { .. }
            | Self::SetAgentEnabled { .. }
            | Self::RemoveWorkspaceProject { .. }
            | Self::RemovedWorkspaceProjects { .. }
            | Self::ListSessions
            | Self::CreateSession { .. }
            | Self::ReplaceHistory { .. }
            | Self::HistoryReplacementStatus { .. }
            | Self::SubmitHistoryReplacement { .. } => None,
        }
    }

    pub fn result_kind(&self) -> ChatResultKind {
        match self {
            Self::AcpConversations { .. } => ChatResultKind::AcpConversations,
            Self::AcpTurns { .. } => ChatResultKind::AcpTurns,
            Self::ListMcpServers => ChatResultKind::ListMcpServers,
            Self::SaveMcpServer { .. } => ChatResultKind::SaveMcpServer,
            Self::SetMcpServerEnabled { .. } => ChatResultKind::SetMcpServerEnabled,
            Self::DeleteMcpServer { .. } => ChatResultKind::DeleteMcpServer,
            Self::ListProviders => ChatResultKind::ListProviders,
            Self::SaveProvider { .. } => ChatResultKind::SaveProvider,
            Self::DeleteProvider { .. } => ChatResultKind::DeleteProvider,
            Self::DeleteProviderModel { .. } => ChatResultKind::DeleteProviderModel,
            Self::ProbeProvider { .. } => ChatResultKind::ProbeProvider,
            Self::ListProviderCatalog => ChatResultKind::ListProviderCatalog,
            Self::UpdateProviderConfig { .. } => ChatResultKind::UpdateProviderConfig,
            Self::SetProviderEnabledModels { .. } => ChatResultKind::SetProviderEnabledModels,
            Self::RefreshProviderModels { .. } => ChatResultKind::RefreshProviderModels,
            Self::ImportElectronData { .. } => ChatResultKind::ImportElectronData,
            Self::ListAgents => ChatResultKind::ListAgents,
            Self::AgentProfile { .. } => ChatResultKind::AgentProfile,
            Self::CreateAgent { .. } => ChatResultKind::CreateAgent,
            Self::UpdateAgent { .. } => ChatResultKind::UpdateAgent,
            Self::SetAgentEnabled { .. } => ChatResultKind::SetAgentEnabled,
            Self::RemoveWorkspaceProject { .. } => ChatResultKind::RemoveWorkspaceProject,
            Self::RemovedWorkspaceProjects { .. } => ChatResultKind::RemovedWorkspaceProjects,
            Self::ListSessions => ChatResultKind::ListSessions,
            Self::CreateSession { .. } => ChatResultKind::CreateSession,
            Self::RenameSession { .. } => ChatResultKind::RenameSession,
            Self::SetSessionArchived { .. } => ChatResultKind::SetSessionArchived,
            Self::SetSessionModel { .. } => ChatResultKind::SetSessionModel,
            Self::SessionSettings { .. } => ChatResultKind::SessionSettings,
            Self::ConfigureSession { .. } => ChatResultKind::ConfigureSession,
            Self::DeleteSession { .. } => ChatResultKind::DeleteSession,
            Self::ForkForResend { .. } => ChatResultKind::ForkForResend,
            Self::ForkForRetry { .. } => ChatResultKind::ForkForRetry,
            Self::BranchFromReply { .. } => ChatResultKind::BranchFromReply,
            Self::ReplaceHistory { .. } => ChatResultKind::ReplaceHistory,
            Self::HistoryReplacementStatus { .. } => ChatResultKind::HistoryReplacementStatus,
            Self::SubmitHistoryReplacement { .. } => ChatResultKind::SubmitHistoryReplacement,
            Self::History { .. } => ChatResultKind::History,
            Self::ContextUsage { .. } => ChatResultKind::ContextUsage,
            Self::ListMemoryViews { .. } => ChatResultKind::ListMemoryViews,
            Self::SubmissionReceipt { .. } => ChatResultKind::SubmissionReceipt,
            Self::BeginCompaction { .. } => ChatResultKind::BeginCompaction,
            Self::CompactionStatus { .. } => ChatResultKind::CompactionStatus,
            Self::Submit { .. } => ChatResultKind::Submit,
            Self::QueueText { .. } => ChatResultKind::QueueText,
            Self::RemoveQueuedInput { .. } => ChatResultKind::RemoveQueuedInput,
            Self::EditQueuedText { .. } => ChatResultKind::EditQueuedText,
            Self::QueuedEditStatus { .. } => ChatResultKind::QueuedEditStatus,
            Self::MoveQueuedText { .. } => ChatResultKind::MoveQueuedText,
            Self::QueuedMoveStatus { .. } => ChatResultKind::QueuedMoveStatus,
            Self::SteerQueuedText { .. } => ChatResultKind::SteerQueuedText,
            Self::QueuedSteerStatus { .. } => ChatResultKind::QueuedSteerStatus,
            Self::Stop { .. } => ChatResultKind::Stop,
            Self::RespondToQuestion { .. } => ChatResultKind::RespondToQuestion,
            Self::ReviewWorkspaceApproval { .. } => ChatResultKind::ReviewWorkspaceApproval,
            Self::AllowWorkspaceApproval { .. } => ChatResultKind::AllowWorkspaceApproval,
            Self::AllowApproval { .. } => ChatResultKind::AllowApproval,
            Self::DenyApproval { .. } => ChatResultKind::DenyApproval,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatModel {
    pub provider_id: String,
    pub model_id: String,
}

fn default_true() -> bool {
    true
}

fn present_model<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<ChatModel>>, D::Error> {
    Option::<ChatModel>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatQuestionAnswer {
    pub question_id: String,
    pub selected: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChatResultKind {
    AcpConversations,
    AcpTurns,
    ListMcpServers,
    SaveMcpServer,
    SetMcpServerEnabled,
    DeleteMcpServer,
    ListProviders,
    SaveProvider,
    DeleteProvider,
    DeleteProviderModel,
    ProbeProvider,
    ListProviderCatalog,
    UpdateProviderConfig,
    SetProviderEnabledModels,
    RefreshProviderModels,
    ImportElectronData,
    ListAgents,
    AgentProfile,
    CreateAgent,
    UpdateAgent,
    SetAgentEnabled,
    ListSessions,
    RemoveWorkspaceProject,
    RemovedWorkspaceProjects,
    CreateSession,
    RenameSession,
    SetSessionArchived,
    SetSessionModel,
    SessionSettings,
    ConfigureSession,
    DeleteSession,
    ForkForResend,
    ForkForRetry,
    BranchFromReply,
    ReplaceHistory,
    HistoryReplacementStatus,
    SubmitHistoryReplacement,
    History,
    ContextUsage,
    ListMemoryViews,
    SubmissionReceipt,
    BeginCompaction,
    CompactionStatus,
    Submit,
    QueueText,
    RemoveQueuedInput,
    EditQueuedText,
    QueuedEditStatus,
    MoveQueuedText,
    QueuedMoveStatus,
    SteerQueuedText,
    QueuedSteerStatus,
    Stop,
    RespondToQuestion,
    ReviewWorkspaceApproval,
    AllowWorkspaceApproval,
    AllowApproval,
    DenyApproval,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Response {
    Handshake(HandshakeResponse),
    Pong {
        request_id: String,
    },
    Accepted {
        cancellation_id: String,
    },
    Subscribed {
        request_id: String,
        subscription_id: String,
        next_sequence: u64,
    },
    Unsubscribed {
        request_id: String,
        subscription_id: String,
    },
    Event {
        subscription_id: String,
        sequence: u64,
        event: serde_json::Value,
    },
    Gap {
        subscription_id: String,
        from_sequence: u64,
        to_sequence: u64,
    },
    ChatResult {
        request_id: String,
        result_kind: ChatResultKind,
        result: serde_json::Value,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidFrame,
    InvalidRequest,
    UnsupportedVersion,
    Unauthorized,
    ChatFailed,
}

pub fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    let length = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub fn check_length(length: u32) -> io::Result<usize> {
    let length = length as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    Ok(length)
}

pub fn decode_payload<T: for<'de> Deserialize<'de>>(payload: &[u8]) -> io::Result<T> {
    serde_json::from_slice(payload).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame: {error}"),
        )
    })
}

impl std::fmt::Debug for HandshakeRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HandshakeRequest")
            .field("protocol_version", &self.protocol_version)
            .field("product_version", &self.product_version)
            .field("nonce", &self.nonce)
            .field("capability_scope", &self.capability_scope)
            .finish_non_exhaustive()
    }
}

/// Connection state: requests other than a handshake are rejected until one succeeds.
pub struct Session<'a> {
    token: &'a Token,
    capabilities: Option<Vec<String>>,
    events_enabled: bool,
}

impl<'a> Session<'a> {
    pub fn new(token: &'a Token, events_enabled: bool) -> Self {
        Self {
            token,
            capabilities: None,
            events_enabled,
        }
    }

    fn granted(&self, capability: &str) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|grants| grants.iter().any(|grant| grant == capability))
    }

    pub fn can_subscribe(&self) -> bool {
        self.granted("events.subscribe")
    }

    pub fn can_chat(&self, action: &ChatAction, generation: Option<u64>) -> bool {
        if !self.granted("chat") {
            return false;
        }
        match action {
            ChatAction::RemoveWorkspaceProject { .. } | ChatAction::RemovedWorkspaceProjects { .. } => {
                generation.is_none() && self.granted("chat_workspace_projects")
            }
            ChatAction::AcpConversations { .. } | ChatAction::AcpTurns { .. } => {
                generation.is_none() && self.granted(ACP_HISTORY)
            }
            ChatAction::ListMemoryViews { .. } => generation.is_some() && self.granted(MEMORY_VIEWS),
            _ => true,
        }
    }

    pub fn reads_one_mcp_catalog(&self, action: &ChatAction) -> bool {
        matches!(action, ChatAction::ListMcpServers) && self.granted(MCP_CATALOG_READ_ONCE)
    }

    /// Returns the response and whether the connection must close after sending it.
    pub fn dispatch(&mut self, request: Request) -> (Response, bool) {
        match request {
            Request::Handshake(request) => {
                if self.capabilities.is_some() || !self.token.matches(&request.token) {
                    return (unauthorized(), true);
                }
                let response = handle_handshake(request, self.events_enabled);
                if let Response::Handshake(handshake) = &response {
                    self.capabilities = Some(handshake.capabilities.clone());
                }
                (response, self.capabilities.is_none())
            }
            _ if self.capabilities.is_none() => (unauthorized(), true),
            Request::Ping { request_id } => (Response::Pong { request_id }, false),
            Request::Cancel { cancellation_id } => (Response::Accepted { cancellation_id }, false),
            Request::Chat { .. } => (
                Response::Error {
                    code: ErrorCode::InvalidRequest,
                    message: "Desktop chat is unavailable on this connection".into(),
                },
                false,
            ),
            Request::Subscribe { .. } | Request::Unsubscribe { .. } => (
                Response::Error {
                    code: ErrorCode::InvalidRequest,
                    message: "Desktop event subscriptions are unavailable on this connection"
                        .into(),
                },
                false,
            ),
        }
    }
}

fn unauthorized() -> Response {
    Response::Error {
        code: ErrorCode::Unauthorized,
        message: "Desktop host authentication failed".into(),
    }
}

const MCP_CATALOG_READ_ONCE: &str = "mcp_catalog_read_once";
const ACP_HISTORY: &str = "acp_history";
const MEMORY_VIEWS: &str = "chat_memory_views";

fn handle_handshake(request: HandshakeRequest, events_enabled: bool) -> Response {
    if request.protocol_version != PROTOCOL_VERSION {
        return Response::Error {
            code: ErrorCode::UnsupportedVersion,
            message: "Unsupported desktop protocol version".into(),
        };
    }
    if request.nonce.is_empty() || request.product_version.is_empty() {
        return Response::Error {
            code: ErrorCode::InvalidRequest,
            message: "Invalid desktop handshake".into(),
        };
    }
    // Ping and cancel are the protocol v1 baseline. Feature flags report the
    // operations available within this connection's requested runtime scopes.
    let mut capabilities = vec!["ping".into(), "cancel".into()];
    let requested =
        |scope: &str| events_enabled && request.capability_scope.iter().any(|s| s == scope);
    if request.capability_scope.len() == 1 && requested(MCP_CATALOG_READ_ONCE) {
        capabilities.push(MCP_CATALOG_READ_ONCE.into());
    }
    let chat = requested("chat");
    let events = requested("events.subscribe");
    if events {
        capabilities.extend(["events.subscribe".into(), "events.unsubscribe".into()]);
    }
    if chat || events {
        capabilities.push("chat_generation".into());
    }
    if chat {
        #[cfg(target_os = "macos")]
        capabilities.extend(["chat_workspace_list_approval".into(), ACP_HISTORY.into()]);
        capabilities.extend([
            "chat".into(),
            "mcp_catalog".into(),
            MEMORY_VIEWS.into(),
            "chat_history_replacement".into(),
            "chat_queue_reorder".into(),
            "chat_queue_steer".into(),
            "chat_workspace_projects".into(),
        ]);
    }
    Response::Handshake(HandshakeResponse {
        protocol_version: PROTOCOL_VERSION,
        host_version: env!("CARGO_PKG_VERSION").into(),
        capabilities,
        nonce: request.nonce,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn token() -> Token {
        Token::parse(format!("{TOKEN}\n").as_bytes()).unwrap()
    }

    fn handshake(token: &str) -> Request {
        Request::Handshake(HandshakeRequest {
            protocol_version: PROTOCOL_VERSION,
            product_version: "1.2.0-beta.3".into(),
            nonce: "nonce".into(),
            capability_scope: vec!["ping".into()],
            token: token.into(),
        })
    }

    fn round_trip<T: Serialize + for<'de> Deserialize<'de>>(value: &T) -> T {
        let frame = encode(value).unwrap();
        let length = check_length(u32::from_be_bytes(frame[..4].try_into().unwrap())).unwrap();
        assert_eq!(length, frame.len() - 4);
        decode_payload(&frame[4..]).unwrap()
    }

    #[test]
    fn round_trips_event_subscription_frames() {
        let subscribe = Request::Subscribe {
            request_id: "r1".into(),
            session_id: "s1".into(),
            branch_id: "b1".into(),
            after_sequence: 41,
            generation: Some(3),
        };
        assert_eq!(round_trip(&subscribe), subscribe);
        let event = Response::Event {
            subscription_id: "sub1".into(),
            sequence: 42,
            event: serde_json::json!({"type":"message"}),
        };
        assert_eq!(round_trip(&event), event);
        let gap = Response::Gap {
            subscription_id: "sub1".into(),
            from_sequence: 43,
            to_sequence: 47,
        };
        assert_eq!(round_trip(&gap), gap);
    }

    #[test]
    fn accepts_only_flat_inline_attachments() {
        let submit = |key: &str, attachment: serde_json::Value| {
            serde_json::from_value::<ChatAction>(serde_json::json!({
                "type": "submit", "sessionId": "s1", "branchId": "main", "text": "",
                (key): attachment,
            }))
        };
        assert!(
            submit(
                "attachment",
                serde_json::json!({"format":"png", "data":"aW1hZ2U="})
            )
            .is_ok()
        );
        for invalid in [
            serde_json::json!({"format":"png", "path":"/tmp/fixture.png"}),
            serde_json::json!({"format":"png", "data":"aW1hZ2U=", "url":"https://example.test/fixture.png"}),
            serde_json::json!({"format":"webp", "data":"aW1hZ2U="}),
            serde_json::json!([{"format":"png", "data":"aW1hZ2U="}]),
        ] {
            assert!(submit("attachment", invalid).is_err());
        }
        for kind in ["document", "skill"] {
            assert!(submit(kind, serde_json::json!({"text":"Synthetic snapshot"})).is_ok());
            for invalid in [
                serde_json::json!({"path":"/tmp/private.txt"}),
                serde_json::json!({"text":"Synthetic snapshot", "url":"file:///tmp/private.txt"}),
                serde_json::json!({"text":"Synthetic snapshot", "name":"private.txt"}),
            ] {
                assert!(submit(kind, invalid).is_err());
            }
        }
    }

    #[test]
    fn requires_authentication_and_runtime_for_subscription() {
        let token = token();
        let subscribe = || Request::Subscribe {
            request_id: "r1".into(),
            session_id: "s1".into(),
            branch_id: "b1".into(),
            after_sequence: 0,
            generation: None,
        };
        let mut runtime = Session::new(&token, true);
        assert!(!runtime.can_subscribe());
        assert_eq!(runtime.dispatch(subscribe()), (unauthorized(), true));

        let mut probe = Session::new(&token, false);
        assert!(!probe.dispatch(handshake(TOKEN)).1);
        assert!(!probe.can_subscribe());
        assert!(matches!(
            probe.dispatch(subscribe()),
            (
                Response::Error {
                    code: ErrorCode::InvalidRequest,
                    ..
                },
                false
            )
        ));
    }

    #[test]
    fn acp_history_requires_a_runtime_chat_grant_and_no_generation() {
        let token = token();
        for (runtime, scope) in [
            (true, "chat"),
            (false, "chat"),
            (true, MCP_CATALOG_READ_ONCE),
            (true, "events.subscribe"),
            (true, ACP_HISTORY),
        ] {
            let mut session = Session::new(&token, runtime);
            let Request::Handshake(mut request) = handshake(TOKEN) else {
                unreachable!()
            };
            request.capability_scope = vec![scope.into()];
            let (Response::Handshake(reply), false) = session.dispatch(Request::Handshake(request))
            else {
                panic!("Expected authenticated handshake");
            };
            let allowed = cfg!(target_os = "macos") && runtime && scope == "chat";
            assert_eq!(reply.capabilities.iter().any(|c| c == ACP_HISTORY), allowed);
            for action in [
                ChatAction::AcpConversations { before: None },
                ChatAction::AcpTurns {
                    conversation_id: "fixture".into(),
                    after: 0,
                },
            ] {
                assert_eq!(session.can_chat(&action, None), allowed);
                assert!(!session.can_chat(&action, Some(0)));
                assert!(!session.reads_one_mcp_catalog(&action));
            }
        }
    }

    #[test]
    fn round_trips_handshake() {
        let token = token();
        let mut session = Session::new(&token, false);
        let (response, close) = session.dispatch(round_trip(&handshake(TOKEN)));
        assert!(!close);
        let response = round_trip(&response);
        assert_eq!(
            response,
            Response::Handshake(HandshakeResponse {
                protocol_version: PROTOCOL_VERSION,
                host_version: env!("CARGO_PKG_VERSION").into(),
                capabilities: vec!["ping".into(), "cancel".into()],
                nonce: "nonce".into(),
            })
        );
    }

    #[test]
    fn uses_camel_case_variant_fields() {
        let json = serde_json::to_value(Response::Pong {
            request_id: "r".into(),
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({"kind": "pong", "requestId": "r"}));
        let request: Request =
            serde_json::from_value(serde_json::json!({"kind": "cancel", "cancellationId": "c"}))
                .unwrap();
        assert_eq!(
            request,
            Request::Cancel {
                cancellation_id: "c".into()
            }
        );
    }

    #[test]
    fn requires_token_before_other_requests() {
        let token = token();
        let mut session = Session::new(&token, false);
        let (response, close) = session.dispatch(Request::Ping {
            request_id: "r".into(),
        });
        assert_eq!(response, unauthorized());
        assert!(close);

        let wrong = TOKEN.replace('0', "1");
        let (response, close) = Session::new(&token, false).dispatch(handshake(&wrong));
        assert_eq!(response, unauthorized());
        assert!(close);

        let mut session = Session::new(&token, false);
        assert!(!session.dispatch(handshake(TOKEN)).1);
        assert_eq!(
            session.dispatch(Request::Ping {
                request_id: "r".into()
            }),
            (
                Response::Pong {
                    request_id: "r".into()
                },
                false
            )
        );
    }

    #[test]
    fn parses_only_well_formed_tokens() {
        assert!(Token::parse(format!("{TOKEN}\n").as_bytes()).is_some());
        assert!(Token::parse(TOKEN.as_bytes()).is_none());
        assert!(Token::parse(format!("{}\n", TOKEN.to_uppercase()).as_bytes()).is_none());
        assert!(Token::parse(b"abc\n").is_none());
        assert!(!token().matches(&TOKEN[..63]));
        assert_eq!(format!("{:?}", token()), "Token(..)");
    }

    #[test]
    fn rejects_unsupported_version() {
        let response = handle_handshake(
            HandshakeRequest {
                protocol_version: PROTOCOL_VERSION + 1,
                product_version: "1".into(),
                nonce: "nonce".into(),
                capability_scope: vec![],
                token: TOKEN.into(),
            },
            false,
        );
        assert!(matches!(
            response,
            Response::Error {
                code: ErrorCode::UnsupportedVersion,
                ..
            }
        ));
    }

    #[test]
    fn rejects_oversized_frame() {
        assert!(check_length(MAX_FRAME_BYTES as u32 + 1).is_err());
        assert!(decode_payload::<Request>(b"{\"kind\":\"nope\"}").is_err());
    }

    #[test]
    fn mcp_read_once_scope_cannot_mutate_mcp_or_session_settings() {
        let token = token();
        let mut session = Session::new(&token, true);
        let (_, close) = session.dispatch(Request::Handshake(HandshakeRequest {
            protocol_version: PROTOCOL_VERSION,
            product_version: "1".into(),
            nonce: "nonce".into(),
            capability_scope: vec![MCP_CATALOG_READ_ONCE.into()],
            token: TOKEN.into(),
        }));
        assert!(!close);
        assert!(session.reads_one_mcp_catalog(&ChatAction::ListMcpServers));
        let write_mcp = ChatAction::SaveMcpServer {
            id: "demo".into(),
            transport: "stdio".into(),
            command: Some("echo".into()),
            args: None,
            env: None,
            cwd: None,
            url: None,
            headers: None,
            bearer_token: None,
            enabled: true,
        };
        assert!(!session.reads_one_mcp_catalog(&write_mcp));
        assert!(!session.can_chat(&write_mcp, None));
        assert!(!session.can_chat(
            &ChatAction::DeleteMcpServer { id: "demo".into() },
            None
        ));
        assert!(!session.can_chat(
            &ChatAction::ConfigureSession {
                session_id: "s".into(),
                branch_id: "main".into(),
                temperature: Some(0.5),
                top_p: None,
                max_tokens: None,
                reasoning_effort: Some("high".into()),
                tool_mode: None,
                permission_mode: None,
                replace: true,
            },
            None
        ));
    }
}
