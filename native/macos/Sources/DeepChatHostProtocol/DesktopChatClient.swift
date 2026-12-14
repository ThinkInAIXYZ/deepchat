import Foundation

public struct ChatModel: Codable, Hashable, Sendable {
  public let providerId: String
  public let modelId: String

  public init(providerId: String, modelId: String) {
    self.providerId = providerId
    self.modelId = modelId
  }
}

public struct ChatProvider: Codable, Equatable, Sendable {
  public let id: String
  public let name: String
  public let driverKind: String?
  public let baseURL: String
  public let modelId: String
  public let supportsImageInput: Bool
  public let supportsToolCalling: Bool?
  public let contextWindow: UInt64?
  public var rowID: String { "\(id)/\(modelId)" }
  public var effectiveDriverKind: String { driverKind ?? "openai-compatible" }
  public var effectiveSupportsToolCalling: Bool { supportsToolCalling ?? false }
}

public struct ChatProviderDraft: Equatable, Sendable, CustomDebugStringConvertible {
  public let id: String?
  public let name: String
  public let driverKind: String?
  public let baseURL: String
  public let modelId: String
  public let apiKey: String?
  public let supportsImageInput: Bool?
  public let supportsToolCalling: Bool?
  public let contextWindow: UInt64?

  public init(
    id: String? = nil, name: String, driverKind: String? = nil, baseURL: String, modelId: String,
    apiKey: String? = nil, supportsImageInput: Bool? = nil, supportsToolCalling: Bool? = nil,
    contextWindow: UInt64? = nil
  ) {
    self.id = id
    self.name = name
    self.driverKind = driverKind
    self.baseURL = baseURL
    self.modelId = modelId
    self.apiKey = apiKey
    self.supportsImageInput = supportsImageInput
    self.supportsToolCalling = supportsToolCalling
    self.contextWindow = contextWindow
  }

  public var debugDescription: String { "ChatProviderDraft(<redacted>)" }
}

public struct ChatProbedModel: Codable, Equatable, Identifiable, Sendable {
  public let modelId: String
  public let displayName: String?
  public let supportsImageInput: Bool
  public let supportsToolCalling: Bool
  public let contextWindow: UInt64?
  public var id: String { modelId }
}

public struct ChatProbeResult: Codable, Equatable, Sendable {
  public let models: [ChatProbedModel]
}

public struct ChatCatalogModel: Codable, Equatable, Identifiable, Sendable {
  public let modelId: String
  public let displayName: String?
  public let enabled: Bool
  public let source: String
  public let supportsImageInput: Bool
  public let supportsToolCalling: Bool
  public let supportsReasoning: Bool
  public let contextWindow: UInt64?

  public var id: String { modelId }
  public var label: String {
    if let displayName, !displayName.isEmpty { return displayName }
    return modelId
  }
}

public struct ChatCatalogProvider: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let name: String
  public let source: String
  public let driverKind: String
  public let baseURL: String
  public let enabled: Bool
  public let credentialConfigured: Bool
  public let requiresApiKey: Bool
  public let models: [ChatCatalogModel]

  public var isCustom: Bool { source == "custom" }
  public var enabledModelCount: Int { models.filter(\.enabled).count }
}

public struct ChatProviderConfigPatch: Equatable, Sendable, CustomDebugStringConvertible {
  public var id: String
  public var name: String?
  public var baseURL: String?
  public var apiKey: String?
  public var clearApiKey: Bool
  public var enabled: Bool?

  public init(
    id: String,
    name: String? = nil,
    baseURL: String? = nil,
    apiKey: String? = nil,
    clearApiKey: Bool = false,
    enabled: Bool? = nil
  ) {
    self.id = id
    self.name = name
    self.baseURL = baseURL
    self.apiKey = apiKey
    self.clearApiKey = clearApiKey
    self.enabled = enabled
  }

  public var debugDescription: String { "ChatProviderConfigPatch(id: \(id), apiKey: <redacted>)" }
}

public struct ChatElectronImportReport: Codable, Equatable, Sendable {
  public let providersImported: UInt64
  public let modelsImported: UInt64
  public let mcpImported: UInt64
  public let agentsImported: UInt64
  public let sessionsImported: UInt64
  public let messagesImported: UInt64
  public let workspaces: [String]
  public let skippedNotes: [String]
}

public struct ChatSessionSettings: Codable, Equatable, Sendable {
  public var temperature: Double?
  public var topP: Double?
  public var maxTokens: UInt64?
  public var reasoningEffort: String?
  public var toolMode: String?
  public var permissionMode: String?

  public init(
    temperature: Double? = nil,
    topP: Double? = nil,
    maxTokens: UInt64? = nil,
    reasoningEffort: String? = nil,
    toolMode: String? = nil,
    permissionMode: String? = nil
  ) {
    self.temperature = temperature
    self.topP = topP
    self.maxTokens = maxTokens
    self.reasoningEffort = reasoningEffort
    self.toolMode = toolMode
    self.permissionMode = permissionMode
  }
}

public struct ChatSessionSettingsPatch: Equatable, Sendable {
  public var temperature: Double?
  public var topP: Double?
  public var maxTokens: UInt64?
  public var reasoningEffort: String?
  public var toolMode: String?
  public var permissionMode: String?
  public var replace: Bool

  public init(
    temperature: Double? = nil,
    topP: Double? = nil,
    maxTokens: UInt64? = nil,
    reasoningEffort: String? = nil,
    toolMode: String? = nil,
    permissionMode: String? = nil,
    replace: Bool = false
  ) {
    self.temperature = temperature
    self.topP = topP
    self.maxTokens = maxTokens
    self.reasoningEffort = reasoningEffort
    self.toolMode = toolMode
    self.permissionMode = permissionMode
    self.replace = replace
  }
}

public struct ChatAgent: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let name: String
  public let description: String
  public let isDefault: Bool
  public let isEnabled: Bool
  public let defaultModel: ChatModel?
}

public struct ChatAgentProfile: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  public let agent: ChatAgent
  public let systemPrompt: String

  public var debugDescription: String { "ChatAgentProfile(<redacted>)" }
}

public struct ChatSession: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let title: String
  public let cwd: String
  public let projectDetached: Bool?
  public var projectPath: String? { projectDetached == true || cwd.isEmpty ? nil : cwd }
  public let isArchived: Bool
  public let model: ChatModel?
  public let agentId: String?
  public let allowsQuestions: Bool?
  /// Nil when the host does not report a generation for this conversation.
  public let generation: UInt64?

  public init(
    id: String,
    title: String,
    cwd: String,
    projectDetached: Bool?,
    isArchived: Bool,
    model: ChatModel?,
    agentId: String?,
    allowsQuestions: Bool?,
    generation: UInt64?
  ) {
    self.id = id
    self.title = title
    self.cwd = cwd
    self.projectDetached = projectDetached
    self.isArchived = isArchived
    self.model = model
    self.agentId = agentId
    self.allowsQuestions = allowsQuestions
    self.generation = generation
  }
}

public struct ChatResendDraft: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  public let session: ChatSession
  public let text: String
  /// False when the fork exists but re-adopting the source model could not be confirmed.
  public let modelPreserved: Bool

  public var debugDescription: String { "ChatResendDraft(<redacted>)" }
}

public struct ChatBranchedSession: Codable, Equatable, Sendable {
  public let session: ChatSession
  /// False when the fork exists but re-adopting the source model could not be confirmed.
  public let modelPreserved: Bool
}

public struct ChatImageAttachment: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  public enum Format: String, Codable, Sendable { case jpeg, png }

  public static let maximumBytes = 1024 * 1024
  public let data: Data
  public let format: Format

  public init(data: Data, format: Format) {
    self.data = data
    self.format = format
  }

  public var debugDescription: String { "ChatImageAttachment(<redacted>)" }
}

public struct ChatDocumentAttachment: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  public static let maximumBytes = 8 * 1024
  public let text: String

  public init(text: String) { self.text = text }

  public var debugDescription: String { "ChatDocumentAttachment(<redacted>)" }
}

/// User-selected skill text. No filename, path, resources, or tool permissions cross the wire.
public struct ChatSkillAttachment: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  public static let maximumBytes = 8 * 1024
  public let text: String

  public init(text: String) { self.text = text }

  public var debugDescription: String { "ChatSkillAttachment(<redacted>)" }
}

public struct ChatMessage: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let role: String
  public let text: String
  public let sequence: UInt64
  public let imageCount: Int?
  public var documentCount: Int? = nil
  public var skillCount: Int? = nil
  public var canForkForResend: Bool? = nil
  /// A hint for completed assistant replies; the host rechecks the entire turn before forking.
  public var canBranchFromReply: Bool? = nil
  public var isFailed: Bool? = nil
  public var failureReason: String? = nil
}

extension ChatMessage {
  public init(id: String, role: String, text: String, sequence: UInt64) {
    self.init(id: id, role: role, text: text, sequence: sequence, imageCount: nil)
  }
}

public struct ChatToolActivity: Codable, Equatable, Identifiable, Sendable {
  public enum Kind: String, Codable, Sendable { case requested, running, succeeded, failed }

  public let id: String
  public let sequence: UInt64
  public let requestId: String
  public let callId: String
  public let kind: Kind
  public let name: String?
  public var inputSummary: String? = nil
  public var outputSummary: String? = nil

  public init(
    id: String,
    sequence: UInt64,
    requestId: String,
    callId: String,
    kind: Kind,
    name: String?,
    inputSummary: String? = nil,
    outputSummary: String? = nil
  ) {
    self.id = id
    self.sequence = sequence
    self.requestId = requestId
    self.callId = callId
    self.kind = kind
    self.name = name
    self.inputSummary = inputSummary
    self.outputSummary = outputSummary
  }
}

public struct ChatPendingApproval: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let toolName: String
  public let reviewKind: String?

  public var canReviewWorkspaceListing: Bool { reviewKind == "workspaceList" && toolName == "list_workspace_names" }
}

public struct ChatPendingQuestion: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let requestId: String
  public let callId: String
  public let questions: [ChatQuestion]
}

public struct ChatQuestion: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let question: String
  public let header: String?
  public let options: [ChatQuestionOption]
  public let multiSelect: Bool
  public let allowCustom: Bool
}

public struct ChatQuestionOption: Codable, Equatable, Identifiable, Sendable {
  public let label: String
  public let description: String?
  public var id: String { label }
}

public struct ChatQuestionAnswer: Codable, Equatable, Sendable {
  public let questionId: String
  public let selected: [String]
  public let custom: String?

  public init(questionId: String, selected: [String], custom: String? = nil) {
    self.questionId = questionId
    self.selected = selected
    self.custom = custom
  }
}

public struct ChatHistory: Codable, Equatable, Sendable {
  public let messages: [ChatMessage]
  public let through: UInt64
  public let hasMore: Bool
  public let isRunning: Bool
  public let failure: String?
  public let liveText: String?
  public let toolActivity: [ChatToolActivity]?
  public let toolActivityTruncated: Bool?
  public let pendingQuestions: [ChatPendingQuestion]?
  public var pendingApprovals: [ChatPendingApproval]? = nil
  /// Nil for partial pages or hosts without a queue projection; empty when no text is queued.
  public var queuedInputs: [ChatQueuedInput]? = nil
  /// Admission limit from the same tail snapshot as queuedInputs.
  public var queueCapacity: Int? = nil
  /// Hosts with this tail-page capability accept a durable receipt key on queue admission.
  public var queueReceiptsSupported: Bool? = nil
  /// Hosts with this tail-page capability support atomic queue-tail replacement and cold status lookup.
  public var queueEditingSupported: Bool? = nil
  /// Running turn whose held text suffix can be reordered at this tail snapshot.
  public var queueMoveTurnId: String? = nil
  /// Target turn for held rows marked steerable on this tail snapshot.
  public var queueSteerTurnId: String? = nil
  /// A published manual command that is still active, only on the tail page.
  public var compactionSequence: UInt64? = nil
  /// Current durable session title reported on the tail page (e.g. from dim_session_title).
  public var sessionTitle: String? = nil
}

public struct ChatContextUsage: Codable, Equatable, Sendable {
  /// Published timeline position measured by Dim, not the history page cursor.
  public let through: UInt64
  public let estimatedInputTokens: UInt64
  public let contextWindow: UInt64
}

/// A durable admission receipt, not confirmation that a model started or replied.
public struct ChatSubmissionReceipt: Codable, Equatable, Sendable {
  public let inputId: String
  public let sequence: UInt64
}

/// The durable result of preparing and publishing a replacement, independent of sending it.
public struct ChatHistoryReplacement: Codable, Equatable, Sendable {
  public enum Status: String, Codable, Equatable, Sendable {
    case unknown, preparing, abandoned, published
  }

  public let operationID: UUID
  public let status: Status
  public let generation: UInt64?
  public let messageId: String?
  public let submissionId: String?
  /// Available only if this generation is still current and its input was admitted.
  public let submissionReceipt: ChatSubmissionReceipt?
  /// True once the host claimed this operation for durable submission.
  public let submissionStarted: Bool?

  private enum CodingKeys: String, CodingKey {
    case operationId, status, generation, messageId, submissionId, submissionReceipt, submissionStarted
  }

  public init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: CodingKeys.self)
    let rawID = try wire.decode(String.self, forKey: .operationId)
    guard let id = UUID(uuidString: rawID), id.uuidString.lowercased() == rawID else {
      throw DecodingError.dataCorruptedError(forKey: .operationId, in: wire,
        debugDescription: "Invalid history replacement identity")
    }
    operationID = id
    status = try wire.decode(Status.self, forKey: .status)
    generation = try wire.decodeIfPresent(UInt64.self, forKey: .generation)
    messageId = try wire.decodeIfPresent(String.self, forKey: .messageId)
    submissionId = try wire.decodeIfPresent(String.self, forKey: .submissionId)
    submissionReceipt = try wire.decodeIfPresent(ChatSubmissionReceipt.self, forKey: .submissionReceipt)
    submissionStarted = try wire.decodeIfPresent(Bool.self, forKey: .submissionStarted)
    if status == .published {
      guard let generation, generation > 0, let messageId,
        UUID(uuidString: messageId)?.uuidString.lowercased() == messageId,
        let submissionId, !submissionId.isEmpty, submissionId.utf8.count <= 128,
        UUID(uuidString: submissionId) != UUID(uuidString: messageId),
        submissionReceipt.map({ !$0.inputId.isEmpty && $0.sequence > 0 }) ?? true
      else {
        throw DecodingError.dataCorruptedError(forKey: .status, in: wire,
          debugDescription: "Incomplete published history replacement")
      }
    } else if generation != nil || messageId != nil || submissionId != nil || submissionReceipt != nil
      || submissionStarted != nil {
      throw DecodingError.dataCorruptedError(forKey: .status, in: wire,
        debugDescription: "Unexpected unpublished history replacement metadata")
    }
  }

  public func encode(to encoder: Encoder) throws {
    var wire = encoder.container(keyedBy: CodingKeys.self)
    try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
    try wire.encode(status, forKey: .status)
    try wire.encodeIfPresent(generation, forKey: .generation)
    try wire.encodeIfPresent(messageId, forKey: .messageId)
    try wire.encodeIfPresent(submissionId, forKey: .submissionId)
    try wire.encodeIfPresent(submissionReceipt, forKey: .submissionReceipt)
    try wire.encodeIfPresent(submissionStarted, forKey: .submissionStarted)
  }
}

/// A replacement may have published. Look up its status without replaying it.
public struct ChatHistoryReplacementOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm the history replacement. Check its status before trying again.", comment: "")
  }
}

/// A conversation may have been created. Refresh the session list rather than replaying the request.
public struct ChatBranchOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm the new chat. Check the conversation list before branching again.", comment: "")
  }
}

/// A tracked submission may have reached the host. Check its receipt; do not replay it.
public struct ChatSubmissionOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm that the message was accepted. Check its status before sending again.",
      comment: "")
  }
}

/// A queue edit may have reached the host. Check its status; do not replay it.
public struct ChatQueuedMoveOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm the queue order. Check the move status.", comment: "")
  }
}

public struct ChatQueuedSteerOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm the insertion into the current turn. Check its status.", comment: "")
  }
}

public struct ChatQueuedEditOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm the queue edit. Check its status before editing again.", comment: "")
  }
}

/// A skill submission may have reached the host, but does not support receipt lookup.
public struct ChatSkillSubmissionOutcomeUnknown: LocalizedError, Sendable {
  public var errorDescription: String? {
    NSLocalizedString("Could not confirm that the message with the skill was accepted. Review the conversation before sending again.",
      comment: "")
  }
}

/// Scoped operations; the client never connects to app-server's internal endpoint.
public final class DesktopChatClient {
  private let launcher: HostLauncher
  private let timeout: TimeInterval

  public init(launcher: HostLauncher, timeout: TimeInterval = 23) {
    self.launcher = launcher
    self.timeout = timeout
  }

  /// Up to 100 conversations, newest first. Pass the last sequence to read the next page.
  public func acpConversations(before: UInt64? = nil) throws -> [ACPConversationSummary] {
    guard case .acpConversations(let rows) = try? call(.acpConversations(before: before)),
      rows.count <= 100 else { throw Self.acpHistoryError }
    var cursor = before
    for row in rows {
      guard row.sequence > 0, cursor.map({ row.sequence < $0 }) ?? true else { throw Self.acpHistoryError }
      cursor = row.sequence
    }
    return rows
  }

  /// Up to four turns in ascending sequence order, strictly after the supplied cursor.
  public func acpTurns(conversationId: String, after: UInt64 = 0) throws -> [ACPHistoryTurn] {
    guard case .acpTurns(let rows) = try? call(.acpTurns(conversationId: conversationId, after: after)),
      rows.count <= 4 else { throw Self.acpHistoryError }
    var cursor = after
    for row in rows {
      guard row.sequence > cursor else { throw Self.acpHistoryError }
      cursor = row.sequence
    }
    return rows
  }

  private static let acpHistoryError = HostLauncherError("Could not read ACP history.")

  /// The ten most recent recorded manifests on this generation's main branch, newest first.
  public func memoryViews(agentId: String, sessionId: String, generation: UInt64) throws -> [ChatMemoryView] {
    guard case .listMemoryViews(let views) = try call(
      .listMemoryViews(agentId: agentId, sessionId: sessionId, branchId: "main"), generation: generation),
      views.count <= 10, views.allSatisfy({ $0.sequence > 0 }),
      zip(views, views.dropFirst()).allSatisfy({ $0.sequence > $1.sequence }) else { throw unexpected() }
    return views
  }

  public func mcpServers() throws -> [ChatMCPServer] {
    guard case .listMcpServers(let servers) = try call(.listMcpServers) else { throw unexpected() }
    return servers
  }

  public func saveMcpServer(_ draft: ChatMCPServerDraft) throws -> ChatMCPServer {
    guard case .saveMcpServer(let server) = try call(.saveMcpServer(draft)) else { throw unexpected() }
    return server
  }

  public func setMcpServerEnabled(id: String, enabled: Bool) throws -> ChatMCPServer {
    guard case .setMcpServerEnabled(let server) = try call(.setMcpServerEnabled(id: id, enabled: enabled)) else {
      throw unexpected()
    }
    return server
  }

  public func deleteMcpServer(id: String) throws {
    guard case .deleteMcpServer = try call(.deleteMcpServer(id: id)) else { throw unexpected() }
  }

  public func providers() throws -> [ChatProvider] {
    guard case .listProviders(let providers) = try call(.listProviders) else { throw unexpected() }
    return providers
  }

  public func saveProvider(_ draft: ChatProviderDraft) throws -> ChatProvider {
    guard case .saveProvider(let provider) = try call(.saveProvider(draft)) else { throw unexpected() }
    return provider
  }

  public func deleteProvider(id: String) throws {
    guard case .deleteProvider = try call(.deleteProvider(id: id)) else { throw unexpected() }
  }

  public func deleteProviderModel(providerId: String, modelId: String) throws {
    guard case .deleteProviderModel = try call(.deleteProviderModel(providerId: providerId, modelId: modelId)) else {
      throw unexpected()
    }
  }

  public func probeProvider(
    id: String? = nil, driverKind: String? = nil, baseURL: String, apiKey: String? = nil
  ) throws -> ChatProbeResult {
    guard case .probeProvider(let result) = try call(
      .probeProvider(id: id, driverKind: driverKind, baseURL: baseURL, apiKey: apiKey)
    ) else { throw unexpected() }
    return result
  }

  public func providerCatalog() throws -> [ChatCatalogProvider] {
    guard case .listProviderCatalog(let items) = try call(.listProviderCatalog) else {
      throw unexpected()
    }
    return items
  }

  public func updateProviderConfig(_ patch: ChatProviderConfigPatch) throws -> ChatCatalogProvider {
    guard case .updateProviderConfig(let item) = try call(.updateProviderConfig(patch)) else {
      throw unexpected()
    }
    return item
  }

  public func setProviderEnabledModels(providerId: String, modelIds: [String]) throws -> ChatCatalogProvider {
    guard case .setProviderEnabledModels(let item) = try call(
      .setProviderEnabledModels(providerId: providerId, modelIds: modelIds)
    ) else { throw unexpected() }
    return item
  }

  public func refreshProviderModels(providerId: String) throws -> ChatCatalogProvider {
    guard case .refreshProviderModels(let item) = try call(
      .refreshProviderModels(providerId: providerId)
    ) else { throw unexpected() }
    return item
  }

  public func importElectronData(
    sourceDir: String,
    includeProviders: Bool = true,
    includeMcp: Bool = true,
    includeAgents: Bool = true,
    includeSessions: Bool = true,
    maxSessions: UInt32? = 60
  ) throws -> ChatElectronImportReport {
    guard case .importElectronData(let report) = try call(
      .importElectronData(
        sourceDir: sourceDir,
        includeProviders: includeProviders,
        includeMcp: includeMcp,
        includeAgents: includeAgents,
        includeSessions: includeSessions,
        maxSessions: maxSessions
      ),
      timeBudget: 120,
      allowExtendedBudget: true
    ) else { throw unexpected() }
    return report
  }

  public func agents() throws -> [ChatAgent] {
    guard case .listAgents(let agents) = try call(.listAgents) else { throw unexpected() }
    return agents
  }

  public func agentProfile(agentId: String) throws -> ChatAgentProfile {
    guard case .agentProfile(let profile) = try call(.agentProfile(agentId: agentId)),
      profile.agent.id == agentId else { throw unexpected() }
    return profile
  }

  public func createAgent(name: String, description: String, systemPrompt: String) throws -> ChatAgent {
    guard case .createAgent(let agent) = try call(.createAgent(
      name: name, description: description, systemPrompt: systemPrompt)), !agent.isDefault, agent.isEnabled
    else { throw unexpected() }
    return agent
  }

  public func updateAgent(
    agentId: String, name: String, description: String, systemPrompt: String
  ) throws -> ChatAgent {
    try updateAgent(agentId: agentId, name: name, description: description, systemPrompt: systemPrompt,
      modelUpdate: .preserve)
  }

  /// Replace the Agent's New Chat preset, or clear it with nil; existing sessions are unchanged.
  public func updateAgent(
    agentId: String, name: String, description: String, systemPrompt: String, defaultModel: ChatModel?
  ) throws -> ChatAgent {
    try updateAgent(agentId: agentId, name: name, description: description, systemPrompt: systemPrompt,
      modelUpdate: .replace(defaultModel))
  }

  private func updateAgent(
    agentId: String, name: String, description: String, systemPrompt: String, modelUpdate: ChatAgentDefaultModelUpdate
  ) throws -> ChatAgent {
    guard case .updateAgent(let agent) = try call(.updateAgent(
      agentId: agentId, name: name, description: description, systemPrompt: systemPrompt, defaultModel: modelUpdate)),
      agent.id == agentId, !agent.isDefault else { throw unexpected() }
    if case .replace(let model) = modelUpdate, agent.defaultModel != model { throw unexpected() }
    return agent
  }

  public func setAgentEnabled(agentId: String, enabled: Bool) throws -> ChatAgent {
    guard case .setAgentEnabled(let agent) = try call(.setAgentEnabled(agentId: agentId, enabled: enabled)),
      agent.id == agentId, !agent.isDefault, agent.isEnabled == enabled else { throw unexpected() }
    return agent
  }

  public func removeWorkspaceProject(id: UUID, path: String) throws {
    guard case .removeWorkspaceProject = try call(.removeWorkspaceProject(workspaceID: id, path: path)) else {
      throw unexpected()
    }
  }

  public func removedWorkspaceProjects(ids: [UUID]) throws -> Set<UUID> {
    guard case .removedWorkspaceProjects(let removed) = try call(.removedWorkspaceProjects(workspaceIDs: ids)),
      Set(removed).isSubset(of: Set(ids)), Set(removed).count == removed.count else { throw unexpected() }
    return Set(removed)
  }

  public func sessions() throws -> [ChatSession] {
    guard case .listSessions(let sessions) = try call(.listSessions) else { throw unexpected() }
    return sessions
  }

  public func createSession(
    cwd: String, model: ChatModel? = nil, agentId: String? = nil, allowsQuestions: Bool = false,
    enableAgentTools: Bool = false, workspaceListing: ChatWorkspaceListingIdentity? = nil
  ) throws -> ChatSession {
    guard case .createSession(let session) = try call(.createSession(
      cwd: cwd, model: model, agentId: agentId, allowsQuestions: allowsQuestions,
      enableAgentTools: enableAgentTools, workspaceListing: workspaceListing)),
      (workspaceListing == nil || session.cwd.utf8.elementsEqual(cwd.utf8)),
      (agentId == nil || session.agentId == agentId),
      (session.allowsQuestions ?? false) == allowsQuestions else {
      throw unexpected()
    }
    return session
  }

  public func renameSession(sessionId: String, title: String, generation: UInt64? = nil) throws -> ChatSession {
    guard case .renameSession(let session) = try call(
      .renameSession(sessionId: sessionId, title: title), generation: generation),
      session.id == sessionId, generation == nil || (session.generation ?? 0) == generation else { throw unexpected() }
    return session
  }

  public func setSessionArchived(sessionId: String, archived: Bool, generation: UInt64? = nil) throws -> ChatSession {
    guard case .setSessionArchived(let session) = try call(
      .setSessionArchived(sessionId: sessionId, archived: archived), generation: generation),
      session.id == sessionId, session.isArchived == archived,
      generation == nil || (session.generation ?? 0) == generation else { throw unexpected() }
    return session
  }

  public func setSessionModel(sessionId: String, model: ChatModel, generation: UInt64? = nil) throws -> ChatSession {
    guard case .setSessionModel(let session) = try call(
      .setSessionModel(sessionId: sessionId, model: model), generation: generation),
      session.id == sessionId, session.model == model, !session.isArchived,
      generation == nil || (session.generation ?? 0) == generation else { throw unexpected() }
    return session
  }

  public func sessionSettings(
    sessionId: String, branchId: String = "main", generation: UInt64? = nil
  ) throws -> ChatSessionSettings {
    guard case .sessionSettings(let settings) = try call(
      .sessionSettings(sessionId: sessionId, branchId: branchId), timeBudget: 3, generation: generation
    ) else { throw unexpected() }
    return settings
  }

  public func configureSession(
    sessionId: String, branchId: String = "main", patch: ChatSessionSettingsPatch, generation: UInt64? = nil
  ) throws -> ChatSessionSettings {
    guard case .configureSession(let settings) = try call(
      .configureSession(sessionId: sessionId, branchId: branchId, patch: patch), generation: generation
    ) else { throw unexpected() }
    return settings
  }

  public func deleteSession(sessionId: String, generation: UInt64? = nil) throws {
    guard case .deleteSession = try call(.deleteSession(sessionId: sessionId), generation: generation) else {
      throw unexpected()
    }
  }

  /// Creates a separate chat before the selected user message, without sending it.
  /// This is not idempotent. If confirmation is lost, refresh the session list rather than retrying.
  public func forkForResend(
    sessionId: String, messageId: String, expectedHead: UInt64, generation: UInt64? = nil
  ) throws -> ChatResendDraft {
    guard case .forkForResend(let draft) = try call(.forkForResend(
      sessionId: sessionId, messageId: messageId, expectedHead: expectedHead), generation: generation),
      draft.session.id != sessionId, !draft.session.isArchived,
      !draft.text.isEmpty, draft.text.utf8.count <= 256 * 1024
    else { throw unexpected() }
    return draft
  }

  /// Opens a separate draft with the original prompt for a completed reply, without sending it.
  /// This is not idempotent. If confirmation is lost, refresh the session list rather than retrying.
  public func forkForRetry(
    sessionId: String, assistantMessageId: String, expectedHead: UInt64, generation: UInt64? = nil
  ) throws -> ChatResendDraft {
    guard case .forkForRetry(let draft) = try call(.forkForRetry(
      sessionId: sessionId, assistantMessageId: assistantMessageId, expectedHead: expectedHead), generation: generation),
      draft.session.id != sessionId, !draft.session.isArchived,
      !draft.text.isEmpty, draft.text.utf8.count <= 256 * 1024
    else { throw unexpected() }
    return draft
  }

  /// Creates a separate conversation through the selected completed reply without sending a message.
  /// This is not idempotent. If confirmation is lost, refresh the session list rather than retrying.
  public func branchFromReply(
    sessionId: String, assistantMessageId: String, expectedHead: UInt64, generation: UInt64? = nil
  ) throws -> ChatBranchedSession {
    guard case .branchFromReply(let branch) = try call(.branchFromReply(
      sessionId: sessionId, messageId: assistantMessageId, expectedHead: expectedHead), generation: generation),
      !branch.session.id.isEmpty, branch.session.id != sessionId, !branch.session.isArchived
    else { throw ChatBranchOutcomeUnknown() }
    return branch
  }

  /// Publish a replacement without calling a model. Pass nil text to retry an assistant reply later.
  /// If confirmation is lost, check this operation ID rather than repeating the request.
  public func replaceHistory(
    sessionId: String, operationID: UUID, expectedHead: UInt64, messageId: String, text: String?,
    generation: UInt64
  ) throws -> ChatHistoryReplacement {
    guard expectedHead > 0, generation < UInt64.max,
      UUID(uuidString: messageId)?.uuidString.lowercased() == messageId else {
      throw HostLauncherError("Select a message from the current conversation history.")
    }
    try validateReplacementText(text)
    guard case .replaceHistory(let replacement) = try call(.replaceHistory(
      sessionId: sessionId, operationID: operationID, expectedHead: expectedHead, messageId: messageId, text: text),
      generation: generation), replacement.operationID == operationID,
      replacement.status != .published || (replacement.generation == generation + 1
        && (text == nil || replacement.messageId == messageId))
    else { throw ChatHistoryReplacementOutcomeUnknown() }
    return replacement
  }

  /// Look up a replacement and its possible send receipt without binding to the old generation or replaying either request.
  public func historyReplacementStatus(sessionId: String, operationID: UUID) throws -> ChatHistoryReplacement {
    guard case .historyReplacementStatus(let replacement) = try call(.historyReplacementStatus(
      sessionId: sessionId, operationID: operationID), timeBudget: 3), replacement.operationID == operationID
    else { throw unexpected() }
    return replacement
  }

  /// Explicitly send into the published generation. Pass the same text for an edit, or nil for a retry.
  /// Read the status of the original operation if the outcome is uncertain; never resend automatically.
  public func submitHistoryReplacement(
    sessionId: String, operationID: UUID, text: String?, generation: UInt64
  ) throws {
    guard generation > 0 else { throw HostLauncherError("Publish the history replacement before sending.") }
    try validateReplacementText(text)
    guard case .submitHistoryReplacement = try call(.submitHistoryReplacement(
      sessionId: sessionId, operationID: operationID, text: text), generation: generation)
    else { throw ChatSubmissionOutcomeUnknown() }
  }

  private func validateReplacementText(_ text: String?) throws {
    guard let text else { return }
    let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty, trimmed != "/compact", text.utf8.count <= 256 * 1024 else {
      throw HostLauncherError("Enter a non-empty message up to 256 KB, not a compaction command.")
    }
  }

  public func history(
    sessionId: String, branchId: String = "main", after: UInt64 = 0, generation: UInt64? = nil
  ) throws -> ChatHistory {
    guard case .history(let page) = try call(
      .history(sessionId: sessionId, branchId: branchId, after: after), generation: generation) else {
      throw unexpected()
    }
    let approvals = page.pendingApprovals ?? []
    let queued = page.queuedInputs ?? []
    guard page.through >= after, !page.hasMore || page.through > after,
      approvals.count <= 16, Set(approvals.map(\.id)).count == approvals.count,
      approvals.isEmpty || (!page.hasMore && page.isRunning),
      page.messages.allSatisfy({ $0.sequence > after && $0.sequence <= page.through
        && ($0.canBranchFromReply != true || ($0.role == "assistant" && !$0.text.isEmpty)) }),
      (page.toolActivity ?? []).allSatisfy({ $0.sequence > after && $0.sequence <= page.through }),
      !page.hasMore || ((page.pendingQuestions ?? []).isEmpty && page.queuedInputs == nil && page.compactionSequence == nil),
      page.compactionSequence.map({ $0 > 0 && $0 <= page.through }) ?? true,
      page.queueCapacity.map({ $0 > 0 && !page.hasMore && page.queuedInputs != nil }) ?? true,
      page.queueReceiptsSupported != true || (!page.hasMore && page.queuedInputs != nil),
      page.queueEditingSupported != true || (!page.hasMore && page.queuedInputs != nil),
      page.queueMoveTurnId.map({ ChatQueueMove.validIdentifier($0) && page.isRunning && !page.hasMore
        && queued.count >= 2 && queued.suffix(2).allSatisfy(\.isRemovable)
        && Set(queued.map(\.id)).count == queued.count }) ?? true,
      page.queueSteerTurnId.map({ ChatQueueMove.validIdentifier($0) && page.isRunning && !page.hasMore
        && Set(queued.map(\.id)).count == queued.count }) ?? true,
      queued.allSatisfy({ row in
        row.sequence <= page.through && (row.isSteerable != true || (page.queueSteerTurnId != nil
          && row.isRemovable && ChatQueueMove.validIdentifier(row.id)))
      }),
      !queued.dropLast().contains(where: { $0.isEditable == true }),
      queued.last.map({ row in
        row.isEditable != true || (page.queueEditingSupported == true && row.isRemovable
          && !row.text.isEmpty && row.text.utf8.count <= ChatQueuedInput.maximumEditableTextBytes)
      }) ?? true
    else { throw unexpected() }
    return page
  }

  /// Returns nil when usage is not configured or the conversation is not loaded.
  public func contextUsage(
    sessionId: String, branchId: String = "main", generation: UInt64? = nil
  ) throws -> ChatContextUsage? {
    guard case .contextUsage(let usage) = try call(
      .contextUsage(sessionId: sessionId, branchId: branchId), timeBudget: 1, generation: generation),
      usage?.contextWindow != 0 else { throw unexpected() }
    return usage
  }

  /// Returns the durable command position without waiting for the model to compact the context.
  public func beginCompaction(sessionId: String, branchId: String = "main", generation: UInt64? = nil) throws -> UInt64 {
    guard case .beginCompaction(let sequence) = try call(
      .beginCompaction(sessionId: sessionId, branchId: branchId), timeBudget: 5, generation: generation), sequence > 0
    else { throw unexpected() }
    return sequence
  }

  /// Reads the status of a specific command without resuming a cold conversation.
  public func compactionStatus(
    sessionId: String, branchId: String = "main", sequence: UInt64, generation: UInt64? = nil
  ) throws -> ChatCompactionStatus {
    guard case .compactionStatus(let status) = try call(
      .compactionStatus(sessionId: sessionId, branchId: branchId, sequence: sequence), timeBudget: 1, generation: generation)
    else { throw unexpected() }
    return status
  }

  /// A missing receipt only means the input was not found at the current durable head.
  public func submissionReceipt(
    sessionId: String, branchId: String = "main", submissionID: UUID, queued: Bool = false,
    generation: UInt64? = nil
  ) throws -> ChatSubmissionReceipt? {
    guard case .submissionReceipt(let receipt) = try call(.submissionReceipt(
      sessionId: sessionId, branchId: branchId, submissionID: submissionID, queued: queued),
      timeBudget: 1, generation: generation),
      receipt?.inputId.isEmpty != true, receipt?.sequence != 0 else { throw unexpected() }
    return receipt
  }

  /// Supply a fresh submission ID for tracked plain text. Use the ID only to check its receipt.
  public func submit(
    sessionId: String, branchId: String = "main", text: String, attachment: ChatImageAttachment? = nil,
    document: ChatDocumentAttachment? = nil, skill: ChatSkillAttachment? = nil, submissionID: UUID? = nil,
    generation: UInt64? = nil
  ) throws {
    if submissionID != nil {
      guard attachment == nil, document == nil, skill == nil else {
        throw HostLauncherError("A send receipt is only supported for plain text.")
      }
      guard text.utf8.count <= 256 * 1024, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
        throw HostLauncherError("Enter a non-empty message under 256 KB.")
      }
    }
    if (attachment != nil && document != nil) || (skill != nil && (attachment != nil || document != nil)) {
      throw HostLauncherError("Send one attachment at a time.")
    }
    if let attachment, attachment.data.isEmpty || attachment.data.count > ChatImageAttachment.maximumBytes {
      throw HostLauncherError("Choose a JPEG or PNG image no larger than 1 MiB.")
    }
    if let document, document.text.utf8.count > ChatDocumentAttachment.maximumBytes
      || document.text.utf8.contains(0) || document.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    {
      throw HostLauncherError("Choose a non-empty UTF-8 text document no larger than 8 KiB.")
    }
    if let skill, skill.text.utf8.count > ChatSkillAttachment.maximumBytes
      || skill.text.utf8.contains(0) || skill.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    {
      throw HostLauncherError("Choose a non-empty UTF-8 skill no larger than 8 KiB.")
    }
    guard case .submit = try call(.submit(sessionId: sessionId, branchId: branchId, text: text,
      attachment: attachment, document: document, skill: skill), requestID: submissionID, generation: generation) else {
      if skill != nil { throw ChatSkillSubmissionOutcomeUnknown() }
      if submissionID != nil { throw ChatSubmissionOutcomeUnknown() }
      throw unexpected()
    }
  }

  /// Supply a fresh submission ID only when History advertises queue receipt support.
  public func queueText(sessionId: String, text: String, submissionID: UUID? = nil, generation: UInt64? = nil) throws {
    switch try call(.queueText(sessionId: sessionId, text: text, tracked: submissionID != nil),
      requestID: submissionID, generation: generation) {
    case .queueText: return
    case .queueTextRejected(let message): throw HostLauncherError(message)
    default:
      if submissionID != nil { throw ChatSubmissionOutcomeUnknown() }
      throw unexpected()
    }
  }

  /// Supply a fresh ID only when History advertises queue editing. Do not resubmit after an uncertain result.
  public func editQueuedText(
    sessionId: String, inputId: String, text: String, operationID: UUID, generation: UInt64? = nil
  ) throws -> ChatQueuedEditStatus {
    let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !inputId.isEmpty, inputId.utf8.count <= 128 else {
      throw HostLauncherError("Invalid queued message identity.")
    }
    guard !trimmed.isEmpty, trimmed != "/compact", text.utf8.count <= ChatQueuedInput.maximumEditableTextBytes else {
      throw HostLauncherError("Enter a non-empty queued message up to 32 KB, not a compaction command.")
    }
    guard case .editQueuedText(let status) = try call(
      .editQueuedText(sessionId: sessionId, inputId: inputId, text: text),
      requestID: operationID, generation: generation)
    else { throw ChatQueuedEditOutcomeUnknown() }
    return status
  }

  /// Looks up only this replacement without loading a conversation or retrying the edit.
  public func queuedEditStatus(
    sessionId: String, inputId: String, operationID: UUID, generation: UInt64? = nil
  ) throws -> ChatQueuedEditStatus {
    guard case .queuedEditStatus(let status) = try call(
      .queuedEditStatus(sessionId: sessionId, inputId: inputId, operationID: operationID),
      timeBudget: 1, generation: generation)
    else { throw unexpected() }
    return status
  }

  public func moveQueuedText(
    sessionId: String, turnId: String, expectedSuffix: [String], order: [String], operationID: UUID, generation: UInt64
  ) throws -> ChatQueuedMoveResult {
    let move = try ChatQueueMove(turnId: turnId, expectedSuffix: expectedSuffix, order: order)
    guard case .moveQueuedText(let result) = try call(.moveQueuedText(sessionId: sessionId, move: move),
      requestID: operationID, generation: generation) else { throw ChatQueuedMoveOutcomeUnknown() }
    return result
  }

  public func queuedMoveStatus(
    sessionId: String, turnId: String, expectedSuffix: [String], order: [String], operationID: UUID, generation: UInt64
  ) throws -> ChatQueuedMoveStatus {
    let move = try ChatQueueMove(turnId: turnId, expectedSuffix: expectedSuffix, order: order)
    guard case .queuedMoveStatus(let status) = try call(
      .queuedMoveStatus(sessionId: sessionId, move: move, operationID: operationID),
      timeBudget: 1, generation: generation) else { throw unexpected() }
    return status
  }

  public func steerQueuedText(
    sessionId: String, turnId: String, inputId: String, operationID: UUID, generation: UInt64
  ) throws -> ChatQueuedSteerResult {
    let target = try ChatQueueSteer(turnId: turnId, inputId: inputId)
    guard case .steerQueuedText(let result) = try call(.steerQueuedText(sessionId: sessionId, target: target),
      requestID: operationID, generation: generation) else { throw ChatQueuedSteerOutcomeUnknown() }
    return result
  }

  public func queuedSteerStatus(
    sessionId: String, turnId: String, inputId: String, operationID: UUID, generation: UInt64
  ) throws -> ChatQueuedSteerStatus {
    let target = try ChatQueueSteer(turnId: turnId, inputId: inputId)
    guard case .queuedSteerStatus(let status) = try call(
      .queuedSteerStatus(sessionId: sessionId, target: target, operationID: operationID),
      timeBudget: 1, generation: generation) else { throw unexpected() }
    return status
  }

  public func removeQueuedInput(sessionId: String, inputId: String, generation: UInt64? = nil) throws {
    guard case .removeQueuedInput = try call(
      .removeQueuedInput(sessionId: sessionId, inputId: inputId), generation: generation) else {
      throw unexpected()
    }
  }

  public func stop(sessionId: String, branchId: String = "main", generation: UInt64? = nil) throws {
    guard case .stop = try call(.stop(sessionId: sessionId, branchId: branchId), generation: generation) else {
      throw unexpected()
    }
  }

  public func reviewWorkspaceApproval(
    sessionId: String, branchId: String = "main", approvalId: String, generation: UInt64
  ) throws -> ChatWorkspaceApprovalReview {
    guard case .reviewWorkspaceApproval(let review) = try call(.reviewWorkspaceApproval(
      sessionId: sessionId, branchId: branchId, approvalId: approvalId), timeBudget: 3, generation: generation),
      !review.reviewId.isEmpty, review.reviewId.utf8.count <= 256,
      review.workspacePath.hasPrefix("/"), review.workspacePath.utf8.count <= 4096,
      review.workspacePath.rangeOfCharacter(from: .controlCharacters.union(.newlines)) == nil
    else { throw unexpected() }
    return review
  }

  public func allowWorkspaceApproval(
    sessionId: String, branchId: String = "main", approvalId: String, reviewId: String, generation: UInt64
  ) throws {
    guard case .allowWorkspaceApproval = try call(.allowWorkspaceApproval(
      sessionId: sessionId, branchId: branchId, approvalId: approvalId, reviewId: reviewId),
      timeBudget: 3, generation: generation) else { throw unexpected() }
  }

  /// Allow one live tool request in this conversation.
  public func allowApproval(
    sessionId: String, branchId: String = "main", approvalId: String, generation: UInt64? = nil
  ) throws {
    guard case .allowApproval = try call(
      .allowApproval(sessionId: sessionId, branchId: branchId, approvalId: approvalId),
      timeBudget: 3, generation: generation)
    else { throw unexpected() }
  }

  /// Decline one live tool request in this conversation. Does not change tool policy.
  public func denyApproval(
    sessionId: String, branchId: String = "main", approvalId: String, generation: UInt64? = nil
  ) throws {
    guard case .denyApproval = try call(
      .denyApproval(sessionId: sessionId, branchId: branchId, approvalId: approvalId),
      timeBudget: 3, generation: generation)
    else { throw unexpected() }
  }

  /// Pass nil answers to decline without sending an answer to the model.
  public func respondToQuestion(
    sessionId: String, requestId: String, callId: String, answers: [ChatQuestionAnswer]?, generation: UInt64? = nil
  ) throws {
    guard case .respondToQuestion = try call(.respondToQuestion(
      sessionId: sessionId, requestId: requestId, callId: callId, answers: answers), generation: generation) else {
      throw unexpected()
    }
  }

  // A failed or timed-out mutation may already have committed. Never replay it implicitly.
  private func call(
    _ action: ChatAction, timeBudget: TimeInterval? = nil, allowExtendedBudget: Bool = false,
    requestID: UUID? = nil, generation: UInt64? = nil
  ) throws -> ChatResult {
    guard launcher.isRunning else { throw HostLauncherError("Host is not running") }
    let start = DispatchTime.now().uptimeNanoseconds
    func remaining() throws -> TimeInterval {
      guard let timeBudget else { return timeout }
      let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000_000
      let limit = allowExtendedBudget ? max(timeout, timeBudget) : min(timeout, timeBudget)
      let remaining = limit - elapsed
      guard remaining > 0 else { throw HostConnectionError.timedOut }
      return remaining
    }
    let connection = try HostConnection(socketPath: launcher.socketPath, connectTimeout: remaining())
    defer { connection.close() }
    let handshake = try launcher.handshake(connection, capabilityScope: ["chat"], timeout: remaining())
    guard handshake.capabilities.contains("chat") else {
      throw HostLauncherError("This host does not support desktop chat")
    }
    guard handshake.supportsChatAction(action, generation: generation) else {
      throw HostLauncherError("This host does not support the requested conversation history operation. Update DeepChat to continue.")
    }
    let sendsSkill: Bool
    if case .submit(_, _, _, _, _, let skill) = action { sendsSkill = skill != nil }
    else { sendsSkill = false }
    let branchesChat = action.kind == .branchFromReply
    let editsQueue = action.kind == .editQueuedText
    let replacesHistory = action.kind == .replaceHistory
    let tracksSubmission = action.kind == .submitHistoryReplacement
      || (requestID != nil && (action.kind == .submit || action.kind == .queueText))
    // The host derives the durable identity from the tracked request's envelope UUID.
    let requestId = (requestID ?? UUID()).uuidString.lowercased()
    let replyTimeout = try remaining()
    let response: HostResponse
    do {
      response = try connection.send(.chat(requestId: requestId, action: action, generation: generation),
        timeout: replyTimeout)
    } catch {
      // A write or read error can occur after the host received the request.
      if sendsSkill { throw ChatSkillSubmissionOutcomeUnknown() }
      if branchesChat { throw ChatBranchOutcomeUnknown() }
      if editsQueue { throw ChatQueuedEditOutcomeUnknown() }
      if action.kind == .moveQueuedText { throw ChatQueuedMoveOutcomeUnknown() }
      if action.kind == .steerQueuedText { throw ChatQueuedSteerOutcomeUnknown() }
      if replacesHistory { throw ChatHistoryReplacementOutcomeUnknown() }
      if tracksSubmission { throw ChatSubmissionOutcomeUnknown() }
      if action.kind == .beginCompaction {
        throw HostLauncherError("Could not confirm that context compaction started.")
      }
      throw error
    }
    switch response {
    case .chatResult(let id, let result) where id == requestId: return result
    case .error(let code, let message):
      if sendsSkill, code == .chatFailed { throw ChatSkillSubmissionOutcomeUnknown() }
      if editsQueue, code == .chatFailed { throw ChatQueuedEditOutcomeUnknown() }
      if action.kind == .moveQueuedText, code == .chatFailed { throw ChatQueuedMoveOutcomeUnknown() }
      if action.kind == .steerQueuedText, code == .chatFailed { throw ChatQueuedSteerOutcomeUnknown() }
      if tracksSubmission, code == .chatFailed { throw ChatSubmissionOutcomeUnknown() }
      throw HostLauncherError(message)
    default:
      if sendsSkill { throw ChatSkillSubmissionOutcomeUnknown() }
      if branchesChat { throw ChatBranchOutcomeUnknown() }
      if editsQueue { throw ChatQueuedEditOutcomeUnknown() }
      if action.kind == .moveQueuedText { throw ChatQueuedMoveOutcomeUnknown() }
      if action.kind == .steerQueuedText { throw ChatQueuedSteerOutcomeUnknown() }
      if replacesHistory { throw ChatHistoryReplacementOutcomeUnknown() }
      if tracksSubmission { throw ChatSubmissionOutcomeUnknown() }
      if action.kind == .beginCompaction {
        throw HostLauncherError("Could not confirm that context compaction started.")
      }
      throw unexpected()
    }
  }

  private func unexpected() -> HostLauncherError { HostLauncherError("Unexpected desktop chat response") }
}
