import Foundation

enum ChatOperation: String, Codable {
  case acpConversations, acpTurns
  case listMcpServers, saveMcpServer, setMcpServerEnabled, deleteMcpServer
  case listProviders, saveProvider, deleteProvider, deleteProviderModel, probeProvider
  case listProviderCatalog, updateProviderConfig, setProviderEnabledModels, refreshProviderModels
  case importElectronData
  case listAgents, agentProfile, createAgent, updateAgent, setAgentEnabled
  case removeWorkspaceProject, removedWorkspaceProjects
  case listSessions, createSession, renameSession, setSessionArchived
  case setSessionModel, sessionSettings, configureSession, deleteSession, forkForResend, forkForRetry, branchFromReply, history, submit, stop, respondToQuestion
  case queueText, removeQueuedInput, editQueuedText, queuedEditStatus, moveQueuedText, queuedMoveStatus
  case steerQueuedText, queuedSteerStatus
  case contextUsage, listMemoryViews, submissionReceipt, beginCompaction, compactionStatus, allowApproval, denyApproval
  case reviewWorkspaceApproval, allowWorkspaceApproval
  case replaceHistory, historyReplacementStatus, submitHistoryReplacement
}

public enum ChatCompactionStatus: String, Codable, Equatable, Sendable {
  case pending, completed, skipped, failed, cancelled, unknown
}

public enum ChatAgentDefaultModelUpdate: Equatable, Sendable {
  case preserve
  case replace(ChatModel?)
}

public enum ChatAction: Equatable, Sendable, Codable, CustomDebugStringConvertible {
  case acpConversations(before: UInt64?)
  case acpTurns(conversationId: String, after: UInt64)
  case listMcpServers
  case saveMcpServer(ChatMCPServerDraft)
  case setMcpServerEnabled(id: String, enabled: Bool)
  case deleteMcpServer(id: String)
  case listProviders
  case saveProvider(ChatProviderDraft)
  case deleteProvider(id: String)
  case deleteProviderModel(providerId: String, modelId: String)
  case probeProvider(id: String?, driverKind: String?, baseURL: String, apiKey: String?)
  case listProviderCatalog
  case updateProviderConfig(ChatProviderConfigPatch)
  case setProviderEnabledModels(providerId: String, modelIds: [String])
  case refreshProviderModels(providerId: String)
  case importElectronData(
    sourceDir: String,
    includeProviders: Bool = true,
    includeMcp: Bool = true,
    includeAgents: Bool = true,
    includeSessions: Bool = true,
    maxSessions: UInt32? = 60
  )
  case listAgents
  case agentProfile(agentId: String)
  case createAgent(name: String, description: String, systemPrompt: String)
  case updateAgent(agentId: String, name: String, description: String, systemPrompt: String,
    defaultModel: ChatAgentDefaultModelUpdate = .preserve)
  case setAgentEnabled(agentId: String, enabled: Bool)
  case listSessions
  case removeWorkspaceProject(workspaceID: UUID, path: String)
  case removedWorkspaceProjects(workspaceIDs: [UUID])
  case createSession(cwd: String, model: ChatModel?, agentId: String? = nil, allowsQuestions: Bool = false,
    enableAgentTools: Bool = false, workspaceListing: ChatWorkspaceListingIdentity? = nil)
  case renameSession(sessionId: String, title: String)
  case setSessionArchived(sessionId: String, archived: Bool)
  case setSessionModel(sessionId: String, model: ChatModel)
  case sessionSettings(sessionId: String, branchId: String)
  case configureSession(sessionId: String, branchId: String, patch: ChatSessionSettingsPatch)
  case deleteSession(sessionId: String)
  case forkForResend(sessionId: String, messageId: String, expectedHead: UInt64)
  case forkForRetry(sessionId: String, assistantMessageId: String, expectedHead: UInt64)
  case branchFromReply(sessionId: String, messageId: String, expectedHead: UInt64)
  case replaceHistory(sessionId: String, operationID: UUID, expectedHead: UInt64, messageId: String, text: String?)
  case historyReplacementStatus(sessionId: String, operationID: UUID)
  case submitHistoryReplacement(sessionId: String, operationID: UUID, text: String?)
  case history(sessionId: String, branchId: String, after: UInt64)
  case contextUsage(sessionId: String, branchId: String)
  case listMemoryViews(agentId: String, sessionId: String, branchId: String)
  case beginCompaction(sessionId: String, branchId: String)
  case compactionStatus(sessionId: String, branchId: String, sequence: UInt64)
  case submissionReceipt(sessionId: String, branchId: String, submissionID: UUID, queued: Bool = false)
  case submit(sessionId: String, branchId: String, text: String,
    attachment: ChatImageAttachment? = nil, document: ChatDocumentAttachment? = nil,
    skill: ChatSkillAttachment? = nil)
  case queueText(sessionId: String, text: String, tracked: Bool = false)
  case removeQueuedInput(sessionId: String, inputId: String)
  case editQueuedText(sessionId: String, inputId: String, text: String)
  case queuedEditStatus(sessionId: String, inputId: String, operationID: UUID)
  case moveQueuedText(sessionId: String, move: ChatQueueMove)
  case queuedMoveStatus(sessionId: String, move: ChatQueueMove, operationID: UUID)
  case steerQueuedText(sessionId: String, target: ChatQueueSteer)
  case queuedSteerStatus(sessionId: String, target: ChatQueueSteer, operationID: UUID)
  case stop(sessionId: String, branchId: String)
  case allowApproval(sessionId: String, branchId: String, approvalId: String)
  case denyApproval(sessionId: String, branchId: String, approvalId: String)
  case reviewWorkspaceApproval(sessionId: String, branchId: String, approvalId: String)
  case allowWorkspaceApproval(sessionId: String, branchId: String, approvalId: String, reviewId: String)
  case respondToQuestion(sessionId: String, requestId: String, callId: String, answers: [ChatQuestionAnswer]?)

  var kind: ChatOperation {
    switch self {
    case .acpConversations: return .acpConversations
    case .acpTurns: return .acpTurns
    case .listMcpServers: return .listMcpServers
    case .saveMcpServer: return .saveMcpServer
    case .setMcpServerEnabled: return .setMcpServerEnabled
    case .deleteMcpServer: return .deleteMcpServer
    case .listProviders: return .listProviders
    case .saveProvider: return .saveProvider
    case .deleteProvider: return .deleteProvider
    case .deleteProviderModel: return .deleteProviderModel
    case .probeProvider: return .probeProvider
    case .listProviderCatalog: return .listProviderCatalog
    case .updateProviderConfig: return .updateProviderConfig
    case .setProviderEnabledModels: return .setProviderEnabledModels
    case .refreshProviderModels: return .refreshProviderModels
    case .importElectronData: return .importElectronData
    case .listAgents: return .listAgents
    case .agentProfile: return .agentProfile
    case .createAgent: return .createAgent
    case .updateAgent: return .updateAgent
    case .setAgentEnabled: return .setAgentEnabled
    case .removeWorkspaceProject: return .removeWorkspaceProject
    case .removedWorkspaceProjects: return .removedWorkspaceProjects
    case .listSessions: return .listSessions
    case .createSession: return .createSession
    case .renameSession: return .renameSession
    case .setSessionArchived: return .setSessionArchived
    case .setSessionModel: return .setSessionModel
    case .sessionSettings: return .sessionSettings
    case .configureSession: return .configureSession
    case .deleteSession: return .deleteSession
    case .forkForResend: return .forkForResend
    case .forkForRetry: return .forkForRetry
    case .branchFromReply: return .branchFromReply
    case .replaceHistory: return .replaceHistory
    case .historyReplacementStatus: return .historyReplacementStatus
    case .submitHistoryReplacement: return .submitHistoryReplacement
    case .history: return .history
    case .contextUsage: return .contextUsage
    case .listMemoryViews: return .listMemoryViews
    case .beginCompaction: return .beginCompaction
    case .compactionStatus: return .compactionStatus
    case .submissionReceipt: return .submissionReceipt
    case .submit: return .submit
    case .queueText: return .queueText
    case .removeQueuedInput: return .removeQueuedInput
    case .editQueuedText: return .editQueuedText
    case .queuedEditStatus: return .queuedEditStatus
    case .moveQueuedText: return .moveQueuedText
    case .queuedMoveStatus: return .queuedMoveStatus
    case .steerQueuedText: return .steerQueuedText
    case .queuedSteerStatus: return .queuedSteerStatus
    case .stop: return .stop
    case .allowApproval: return .allowApproval
    case .denyApproval: return .denyApproval
    case .reviewWorkspaceApproval: return .reviewWorkspaceApproval
    case .allowWorkspaceApproval: return .allowWorkspaceApproval
    case .respondToQuestion: return .respondToQuestion
    }
  }

  var needsHistoryReplacementCapability: Bool {
    switch kind {
    case .replaceHistory, .historyReplacementStatus, .submitHistoryReplacement: return true
    default: return false
    }
  }

  func allowsGeneration(_ generation: UInt64?) -> Bool {
    switch kind {
    case .removeWorkspaceProject, .removedWorkspaceProjects: return generation == nil
    case .replaceHistory, .submitHistoryReplacement, .moveQueuedText, .queuedMoveStatus,
      .steerQueuedText, .queuedSteerStatus: return generation != nil
    case .reviewWorkspaceApproval, .allowWorkspaceApproval, .listMemoryViews: return generation != nil
    case .historyReplacementStatus, .acpConversations, .acpTurns, .listMcpServers,
      .saveMcpServer, .setMcpServerEnabled, .deleteMcpServer, .deleteProvider,
      .deleteProviderModel, .probeProvider, .listProviderCatalog, .updateProviderConfig,
      .setProviderEnabledModels, .refreshProviderModels, .importElectronData: return generation == nil
    default: return true
    }
  }

  public var debugDescription: String { "ChatAction(\(kind.rawValue))" }

  private enum Key: String, CodingKey {
    case type, id, name, description, systemPrompt, driverKind, baseUrl, providerId, modelId, modelIds, apiKey, clearApiKey, cwd, model, agentId, enabled
    case transport, command, args, env, url, headers, bearerToken
    case temperature, topP, maxTokens, reasoningEffort, toolMode, permissionMode, replace
    case sessionId, title, archived, branchId, after, text, allowsQuestions, enableAgentTools, requestId, callId, answers
    case workspaceId, workspaceIds, path
    case before, conversationId
    case messageId, assistantMessageId, expectedHead, supportsImageInput, supportsToolCalling, contextWindow, attachment, document, inputId
    case submissionId, defaultModel, sequence, approvalId, queued, tracked, skill, operationId, workspaceListing, reviewId
    case sourceDir, includeProviders, includeMcp, includeAgents, includeSessions, maxSessions
  }

  public init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: Key.self)
    let operation = try wire.decode(ChatOperation.self, forKey: .type)
    switch operation {
    case .acpConversations: self = .acpConversations(before: try wire.decodeIfPresent(UInt64.self, forKey: .before))
    case .acpTurns:
      self = .acpTurns(conversationId: try wire.decode(String.self, forKey: .conversationId),
        after: try wire.decode(UInt64.self, forKey: .after))
    case .listMcpServers: self = .listMcpServers
    case .saveMcpServer:
      self = .saveMcpServer(ChatMCPServerDraft(
        id: try wire.decode(String.self, forKey: .id),
        transport: try wire.decode(ChatMCPServer.Transport.self, forKey: .transport),
        command: try wire.decodeIfPresent(String.self, forKey: .command),
        args: try wire.decodeIfPresent([String].self, forKey: .args),
        env: try wire.decodeIfPresent([String: String].self, forKey: .env),
        cwd: try wire.decodeIfPresent(String.self, forKey: .cwd),
        url: try wire.decodeIfPresent(String.self, forKey: .url),
        headers: try wire.decodeIfPresent([String: String].self, forKey: .headers),
        bearerToken: try wire.decodeIfPresent(String.self, forKey: .bearerToken),
        enabled: try wire.decode(Bool.self, forKey: .enabled)))
    case .setMcpServerEnabled:
      self = .setMcpServerEnabled(
        id: try wire.decode(String.self, forKey: .id),
        enabled: try wire.decode(Bool.self, forKey: .enabled))
    case .deleteMcpServer:
      self = .deleteMcpServer(id: try wire.decode(String.self, forKey: .id))
    case .listProviders: self = .listProviders
    case .deleteProvider:
      self = .deleteProvider(id: try wire.decode(String.self, forKey: .id))
    case .deleteProviderModel:
      self = .deleteProviderModel(
        providerId: try wire.decode(String.self, forKey: .providerId),
        modelId: try wire.decode(String.self, forKey: .modelId))
    case .probeProvider:
      self = .probeProvider(
        id: try wire.decodeIfPresent(String.self, forKey: .id),
        driverKind: try wire.decodeIfPresent(String.self, forKey: .driverKind),
        baseURL: try wire.decode(String.self, forKey: .baseUrl),
        apiKey: try wire.decodeIfPresent(String.self, forKey: .apiKey))
    case .listProviderCatalog: self = .listProviderCatalog
    case .updateProviderConfig:
      self = .updateProviderConfig(ChatProviderConfigPatch(
        id: try wire.decode(String.self, forKey: .id),
        name: try wire.decodeIfPresent(String.self, forKey: .name),
        baseURL: try wire.decodeIfPresent(String.self, forKey: .baseUrl),
        apiKey: try wire.decodeIfPresent(String.self, forKey: .apiKey),
        clearApiKey: try wire.decodeIfPresent(Bool.self, forKey: .clearApiKey) ?? false,
        enabled: try wire.decodeIfPresent(Bool.self, forKey: .enabled)))
    case .setProviderEnabledModels:
      self = .setProviderEnabledModels(
        providerId: try wire.decode(String.self, forKey: .providerId),
        modelIds: try wire.decode([String].self, forKey: .modelIds))
    case .refreshProviderModels:
      self = .refreshProviderModels(providerId: try wire.decode(String.self, forKey: .providerId))
    case .importElectronData:
      self = .importElectronData(
        sourceDir: try wire.decode(String.self, forKey: .sourceDir),
        includeProviders: try wire.decodeIfPresent(Bool.self, forKey: .includeProviders) ?? true,
        includeMcp: try wire.decodeIfPresent(Bool.self, forKey: .includeMcp) ?? true,
        includeAgents: try wire.decodeIfPresent(Bool.self, forKey: .includeAgents) ?? true,
        includeSessions: try wire.decodeIfPresent(Bool.self, forKey: .includeSessions) ?? true,
        maxSessions: try wire.decodeIfPresent(UInt32.self, forKey: .maxSessions))
    case .listAgents: self = .listAgents
    case .listSessions: self = .listSessions
    case .removeWorkspaceProject:
      self = .removeWorkspaceProject(workspaceID: try wire.decode(UUID.self, forKey: .workspaceId),
        path: try wire.decode(String.self, forKey: .path))
    case .removedWorkspaceProjects:
      self = .removedWorkspaceProjects(workspaceIDs: try wire.decode([UUID].self, forKey: .workspaceIds))
    case .agentProfile: self = .agentProfile(agentId: try wire.decode(String.self, forKey: .agentId))
    case .updateAgent:
      self = .updateAgent(
        agentId: try wire.decode(String.self, forKey: .agentId),
        name: try wire.decode(String.self, forKey: .name),
        description: try wire.decode(String.self, forKey: .description),
        systemPrompt: try wire.decode(String.self, forKey: .systemPrompt),
        defaultModel: wire.contains(.defaultModel)
          ? .replace(try wire.decodeIfPresent(ChatModel.self, forKey: .defaultModel)) : .preserve)
    case .setAgentEnabled:
      self = .setAgentEnabled(
        agentId: try wire.decode(String.self, forKey: .agentId),
        enabled: try wire.decode(Bool.self, forKey: .enabled))
    case .createAgent:
      self = .createAgent(
        name: try wire.decode(String.self, forKey: .name),
        description: try wire.decode(String.self, forKey: .description),
        systemPrompt: try wire.decode(String.self, forKey: .systemPrompt))
    case .saveProvider:
      self = .saveProvider(ChatProviderDraft(
        id: try wire.decodeIfPresent(String.self, forKey: .id),
        name: try wire.decode(String.self, forKey: .name),
        driverKind: try wire.decodeIfPresent(String.self, forKey: .driverKind),
        baseURL: try wire.decode(String.self, forKey: .baseUrl),
        modelId: try wire.decode(String.self, forKey: .modelId),
        apiKey: try wire.decodeIfPresent(String.self, forKey: .apiKey),
        supportsImageInput: try wire.decodeIfPresent(Bool.self, forKey: .supportsImageInput),
        supportsToolCalling: try wire.decodeIfPresent(Bool.self, forKey: .supportsToolCalling),
        contextWindow: try wire.decodeIfPresent(UInt64.self, forKey: .contextWindow)))
    case .createSession:
      self = .createSession(
        cwd: try wire.decode(String.self, forKey: .cwd),
        model: try wire.decodeIfPresent(ChatModel.self, forKey: .model),
        agentId: try wire.decodeIfPresent(String.self, forKey: .agentId),
        allowsQuestions: try wire.decodeIfPresent(Bool.self, forKey: .allowsQuestions) ?? false,
        enableAgentTools: try wire.decodeIfPresent(Bool.self, forKey: .enableAgentTools) ?? false,
        workspaceListing: try wire.decodeIfPresent(ChatWorkspaceListingIdentity.self, forKey: .workspaceListing))
    case .renameSession:
      self = .renameSession(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        title: try wire.decode(String.self, forKey: .title))
    case .setSessionArchived:
      self = .setSessionArchived(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        archived: try wire.decode(Bool.self, forKey: .archived))
    case .setSessionModel:
      self = .setSessionModel(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        model: try wire.decode(ChatModel.self, forKey: .model))
    case .sessionSettings:
      self = .sessionSettings(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId))
    case .configureSession:
      self = .configureSession(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        patch: ChatSessionSettingsPatch(
          temperature: try wire.decodeIfPresent(Double.self, forKey: .temperature),
          topP: try wire.decodeIfPresent(Double.self, forKey: .topP),
          maxTokens: try wire.decodeIfPresent(UInt64.self, forKey: .maxTokens),
          reasoningEffort: try wire.decodeIfPresent(String.self, forKey: .reasoningEffort),
          toolMode: try wire.decodeIfPresent(String.self, forKey: .toolMode),
          permissionMode: try wire.decodeIfPresent(String.self, forKey: .permissionMode),
          replace: try wire.decodeIfPresent(Bool.self, forKey: .replace) ?? false))
    case .deleteSession:
      self = .deleteSession(sessionId: try wire.decode(String.self, forKey: .sessionId))
    case .forkForResend:
      self = .forkForResend(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        messageId: try wire.decode(String.self, forKey: .messageId),
        expectedHead: try wire.decode(UInt64.self, forKey: .expectedHead))
    case .forkForRetry:
      self = .forkForRetry(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        assistantMessageId: try wire.decode(String.self, forKey: .assistantMessageId),
        expectedHead: try wire.decode(UInt64.self, forKey: .expectedHead))
    case .branchFromReply:
      self = .branchFromReply(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        messageId: try wire.decode(String.self, forKey: .messageId),
        expectedHead: try wire.decode(UInt64.self, forKey: .expectedHead))
    case .replaceHistory, .historyReplacementStatus, .submitHistoryReplacement:
      let sessionId = try wire.decode(String.self, forKey: .sessionId)
      let rawID = try wire.decode(String.self, forKey: .operationId)
      guard let operationID = UUID(uuidString: rawID), operationID.uuidString.lowercased() == rawID else {
        throw DecodingError.dataCorruptedError(forKey: .operationId, in: wire,
          debugDescription: "Invalid history replacement identity")
      }
      switch operation {
      case .replaceHistory:
        self = .replaceHistory(sessionId: sessionId, operationID: operationID,
          expectedHead: try wire.decode(UInt64.self, forKey: .expectedHead),
          messageId: try wire.decode(String.self, forKey: .messageId),
          text: try wire.decodeIfPresent(String.self, forKey: .text))
      case .submitHistoryReplacement:
        self = .submitHistoryReplacement(sessionId: sessionId, operationID: operationID,
          text: try wire.decodeIfPresent(String.self, forKey: .text))
      default:
        self = .historyReplacementStatus(sessionId: sessionId, operationID: operationID)
      }
    case .history:
      self = .history(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        after: try wire.decode(UInt64.self, forKey: .after))
    case .listMemoryViews:
      self = .listMemoryViews(agentId: try wire.decode(String.self, forKey: .agentId),
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId))
    case .contextUsage:
      self = .contextUsage(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId))
    case .beginCompaction:
      self = .beginCompaction(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId))
    case .compactionStatus:
      self = .compactionStatus(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        sequence: try wire.decode(UInt64.self, forKey: .sequence))
    case .submissionReceipt:
      let rawID = try wire.decode(String.self, forKey: .submissionId)
      guard let id = UUID(uuidString: rawID), id.uuidString.lowercased() == rawID else {
        throw DecodingError.dataCorruptedError(forKey: .submissionId, in: wire,
          debugDescription: "Invalid submission identity")
      }
      self = .submissionReceipt(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId), submissionID: id,
        queued: try wire.decodeIfPresent(Bool.self, forKey: .queued) ?? false)
    case .submit:
      self = .submit(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        text: try wire.decode(String.self, forKey: .text),
        attachment: try wire.decodeIfPresent(ChatImageAttachment.self, forKey: .attachment),
        document: try wire.decodeIfPresent(ChatDocumentAttachment.self, forKey: .document),
        skill: try wire.decodeIfPresent(ChatSkillAttachment.self, forKey: .skill))
    case .queueText:
      self = .queueText(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        text: try wire.decode(String.self, forKey: .text),
        tracked: try wire.decodeIfPresent(Bool.self, forKey: .tracked) ?? false)
    case .removeQueuedInput:
      self = .removeQueuedInput(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        inputId: try wire.decode(String.self, forKey: .inputId))
    case .editQueuedText:
      self = .editQueuedText(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        inputId: try wire.decode(String.self, forKey: .inputId),
        text: try wire.decode(String.self, forKey: .text))
    case .moveQueuedText:
      self = .moveQueuedText(sessionId: try wire.decode(String.self, forKey: .sessionId),
        move: try ChatQueueMove(from: decoder))
    case .steerQueuedText:
      self = .steerQueuedText(sessionId: try wire.decode(String.self, forKey: .sessionId),
        target: try ChatQueueSteer(from: decoder))
    case .queuedMoveStatus, .queuedSteerStatus:
      let rawID = try wire.decode(String.self, forKey: .operationId)
      guard let id = UUID(uuidString: rawID), id.uuidString.lowercased() == rawID else {
        throw DecodingError.dataCorruptedError(forKey: .operationId, in: wire,
          debugDescription: "Invalid queue operation identity")
      }
      let sessionId = try wire.decode(String.self, forKey: .sessionId)
      if operation == .queuedMoveStatus {
        self = .queuedMoveStatus(sessionId: sessionId, move: try ChatQueueMove(from: decoder), operationID: id)
      } else {
        self = .queuedSteerStatus(sessionId: sessionId, target: try ChatQueueSteer(from: decoder), operationID: id)
      }
    case .queuedEditStatus:
      let rawID = try wire.decode(String.self, forKey: .operationId)
      guard let id = UUID(uuidString: rawID), id.uuidString.lowercased() == rawID else {
        throw DecodingError.dataCorruptedError(forKey: .operationId, in: wire,
          debugDescription: "Invalid queue edit identity")
      }
      self = .queuedEditStatus(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        inputId: try wire.decode(String.self, forKey: .inputId), operationID: id)
    case .stop:
      self = .stop(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId))
    case .reviewWorkspaceApproval:
      self = .reviewWorkspaceApproval(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId), approvalId: try wire.decode(String.self, forKey: .approvalId))
    case .allowWorkspaceApproval:
      self = .allowWorkspaceApproval(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId), approvalId: try wire.decode(String.self, forKey: .approvalId),
        reviewId: try wire.decode(String.self, forKey: .reviewId))
    case .allowApproval:
      self = .allowApproval(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        approvalId: try wire.decode(String.self, forKey: .approvalId))
    case .denyApproval:
      self = .denyApproval(sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        approvalId: try wire.decode(String.self, forKey: .approvalId))
    case .respondToQuestion:
      self = .respondToQuestion(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        requestId: try wire.decode(String.self, forKey: .requestId),
        callId: try wire.decode(String.self, forKey: .callId),
        answers: try wire.decodeIfPresent([ChatQuestionAnswer].self, forKey: .answers))
    }
  }

  public func encode(to encoder: Encoder) throws {
    var wire = encoder.container(keyedBy: Key.self)
    try wire.encode(kind, forKey: .type)
    switch self {
    case .acpConversations(let before): try wire.encodeIfPresent(before, forKey: .before)
    case .acpTurns(let conversationId, let after):
      try wire.encode(conversationId, forKey: .conversationId)
      try wire.encode(after, forKey: .after)
    case .listMcpServers, .listProviders, .listProviderCatalog, .listAgents, .listSessions: break
    case .removeWorkspaceProject(let id, let path):
      try wire.encode(id.uuidString.lowercased(), forKey: .workspaceId)
      try wire.encode(path, forKey: .path)
    case .removedWorkspaceProjects(let ids):
      try wire.encode(ids.map { $0.uuidString.lowercased() }, forKey: .workspaceIds)
    case .saveMcpServer(let draft):
      try wire.encode(draft.id, forKey: .id)
      try wire.encode(draft.transport, forKey: .transport)
      try wire.encodeIfPresent(draft.command, forKey: .command)
      try wire.encodeIfPresent(draft.args, forKey: .args)
      try wire.encodeIfPresent(draft.env, forKey: .env)
      try wire.encodeIfPresent(draft.cwd, forKey: .cwd)
      try wire.encodeIfPresent(draft.url, forKey: .url)
      try wire.encodeIfPresent(draft.headers, forKey: .headers)
      try wire.encodeIfPresent(draft.bearerToken, forKey: .bearerToken)
      try wire.encode(draft.enabled, forKey: .enabled)
    case .setMcpServerEnabled(let id, let enabled):
      try wire.encode(id, forKey: .id)
      try wire.encode(enabled, forKey: .enabled)
    case .deleteMcpServer(let id):
      try wire.encode(id, forKey: .id)
    case .saveProvider(let draft):
      try wire.encodeIfPresent(draft.id, forKey: .id)
      try wire.encode(draft.name, forKey: .name)
      try wire.encodeIfPresent(draft.driverKind, forKey: .driverKind)
      try wire.encode(draft.baseURL, forKey: .baseUrl)
      try wire.encode(draft.modelId, forKey: .modelId)
      try wire.encodeIfPresent(draft.apiKey, forKey: .apiKey)
      try wire.encodeIfPresent(draft.supportsImageInput, forKey: .supportsImageInput)
      try wire.encodeIfPresent(draft.supportsToolCalling, forKey: .supportsToolCalling)
      try wire.encodeIfPresent(draft.contextWindow, forKey: .contextWindow)
    case .deleteProvider(let id):
      try wire.encode(id, forKey: .id)
    case .deleteProviderModel(let providerId, let modelId):
      try wire.encode(providerId, forKey: .providerId)
      try wire.encode(modelId, forKey: .modelId)
    case .probeProvider(let id, let driverKind, let baseURL, let apiKey):
      try wire.encodeIfPresent(id, forKey: .id)
      try wire.encodeIfPresent(driverKind, forKey: .driverKind)
      try wire.encode(baseURL, forKey: .baseUrl)
      try wire.encodeIfPresent(apiKey, forKey: .apiKey)
    case .updateProviderConfig(let patch):
      try wire.encode(patch.id, forKey: .id)
      try wire.encodeIfPresent(patch.name, forKey: .name)
      try wire.encodeIfPresent(patch.baseURL, forKey: .baseUrl)
      try wire.encodeIfPresent(patch.apiKey, forKey: .apiKey)
      if patch.clearApiKey { try wire.encode(true, forKey: .clearApiKey) }
      try wire.encodeIfPresent(patch.enabled, forKey: .enabled)
    case .setProviderEnabledModels(let providerId, let modelIds):
      try wire.encode(providerId, forKey: .providerId)
      try wire.encode(modelIds, forKey: .modelIds)
    case .refreshProviderModels(let providerId):
      try wire.encode(providerId, forKey: .providerId)
    case .importElectronData(let sourceDir, let includeProviders, let includeMcp, let includeAgents, let includeSessions, let maxSessions):
      try wire.encode(sourceDir, forKey: .sourceDir)
      try wire.encode(includeProviders, forKey: .includeProviders)
      try wire.encode(includeMcp, forKey: .includeMcp)
      try wire.encode(includeAgents, forKey: .includeAgents)
      try wire.encode(includeSessions, forKey: .includeSessions)
      try wire.encodeIfPresent(maxSessions, forKey: .maxSessions)
    case .agentProfile(let agentId):
      try wire.encode(agentId, forKey: .agentId)
    case .updateAgent(let agentId, let name, let description, let systemPrompt, let defaultModel):
      try wire.encode(agentId, forKey: .agentId)
      try wire.encode(name, forKey: .name)
      try wire.encode(description, forKey: .description)
      try wire.encode(systemPrompt, forKey: .systemPrompt)
      if case .replace(let model) = defaultModel { try wire.encode(model, forKey: .defaultModel) }
    case .setAgentEnabled(let agentId, let enabled):
      try wire.encode(agentId, forKey: .agentId)
      try wire.encode(enabled, forKey: .enabled)
    case .createAgent(let name, let description, let systemPrompt):
      try wire.encode(name, forKey: .name)
      try wire.encode(description, forKey: .description)
      try wire.encode(systemPrompt, forKey: .systemPrompt)
    case .createSession(let cwd, let model, let agentId, let allowsQuestions, let enableAgentTools, let workspaceListing):
      try wire.encodeIfPresent(workspaceListing, forKey: .workspaceListing)
      try wire.encode(cwd, forKey: .cwd)
      try wire.encodeIfPresent(model, forKey: .model)
      try wire.encodeIfPresent(agentId, forKey: .agentId)
      if allowsQuestions { try wire.encode(true, forKey: .allowsQuestions) }
      if enableAgentTools { try wire.encode(true, forKey: .enableAgentTools) }
    case .renameSession(let sessionId, let title):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(title, forKey: .title)
    case .setSessionArchived(let sessionId, let archived):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(archived, forKey: .archived)
    case .setSessionModel(let sessionId, let model):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(model, forKey: .model)
    case .sessionSettings(let sessionId, let branchId):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
    case .configureSession(let sessionId, let branchId, let patch):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encodeIfPresent(patch.temperature, forKey: .temperature)
      try wire.encodeIfPresent(patch.topP, forKey: .topP)
      try wire.encodeIfPresent(patch.maxTokens, forKey: .maxTokens)
      try wire.encodeIfPresent(patch.reasoningEffort, forKey: .reasoningEffort)
      try wire.encodeIfPresent(patch.toolMode, forKey: .toolMode)
      try wire.encodeIfPresent(patch.permissionMode, forKey: .permissionMode)
      if patch.replace { try wire.encode(true, forKey: .replace) }
    case .deleteSession(let sessionId):
      try wire.encode(sessionId, forKey: .sessionId)
    case .forkForResend(let sessionId, let messageId, let expectedHead),
      .branchFromReply(let sessionId, let messageId, let expectedHead):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(messageId, forKey: .messageId)
      try wire.encode(expectedHead, forKey: .expectedHead)
    case .forkForRetry(let sessionId, let assistantMessageId, let expectedHead):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(assistantMessageId, forKey: .assistantMessageId)
      try wire.encode(expectedHead, forKey: .expectedHead)
    case .replaceHistory(let sessionId, let operationID, let expectedHead, let messageId, let text):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
      try wire.encode(expectedHead, forKey: .expectedHead)
      try wire.encode(messageId, forKey: .messageId)
      try wire.encodeIfPresent(text, forKey: .text)
    case .historyReplacementStatus(let sessionId, let operationID):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
    case .submitHistoryReplacement(let sessionId, let operationID, let text):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
      try wire.encodeIfPresent(text, forKey: .text)
    case .history(let sessionId, let branchId, let after):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(after, forKey: .after)
    case .listMemoryViews(let agentId, let sessionId, let branchId):
      try wire.encode(agentId, forKey: .agentId)
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
    case .contextUsage(let sessionId, let branchId), .beginCompaction(let sessionId, let branchId):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
    case .compactionStatus(let sessionId, let branchId, let sequence):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(sequence, forKey: .sequence)
    case .submissionReceipt(let sessionId, let branchId, let submissionID, let queued):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(submissionID.uuidString.lowercased(), forKey: .submissionId)
      if queued { try wire.encode(true, forKey: .queued) }
    case .submit(let sessionId, let branchId, let text, let attachment, let document, let skill):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(text, forKey: .text)
      try wire.encodeIfPresent(attachment, forKey: .attachment)
      try wire.encodeIfPresent(document, forKey: .document)
      try wire.encodeIfPresent(skill, forKey: .skill)
    case .queueText(let sessionId, let text, let tracked):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(text, forKey: .text)
      if tracked { try wire.encode(true, forKey: .tracked) }
    case .removeQueuedInput(let sessionId, let inputId):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(inputId, forKey: .inputId)
    case .editQueuedText(let sessionId, let inputId, let text):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(inputId, forKey: .inputId)
      try wire.encode(text, forKey: .text)
    case .moveQueuedText(let sessionId, let move), .queuedMoveStatus(let sessionId, let move, _):
      try wire.encode(sessionId, forKey: .sessionId)
      try move.encode(to: encoder)
      if case .queuedMoveStatus(_, _, let operationID) = self {
        try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
      }
    case .steerQueuedText(let sessionId, let target), .queuedSteerStatus(let sessionId, let target, _):
      try wire.encode(sessionId, forKey: .sessionId)
      try target.encode(to: encoder)
      if case .queuedSteerStatus(_, _, let operationID) = self {
        try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
      }
    case .queuedEditStatus(let sessionId, let inputId, let operationID):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(inputId, forKey: .inputId)
      try wire.encode(operationID.uuidString.lowercased(), forKey: .operationId)
    case .stop(let sessionId, let branchId):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
    case .reviewWorkspaceApproval(let sessionId, let branchId, let approvalId),
      .allowWorkspaceApproval(let sessionId, let branchId, let approvalId, _),
      .allowApproval(let sessionId, let branchId, let approvalId),
      .denyApproval(let sessionId, let branchId, let approvalId):
      if case .allowWorkspaceApproval(_, _, _, let reviewId) = self { try wire.encode(reviewId, forKey: .reviewId) }
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(approvalId, forKey: .approvalId)
    case .respondToQuestion(let sessionId, let requestId, let callId, let answers):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(requestId, forKey: .requestId)
      try wire.encode(callId, forKey: .callId)
      try wire.encodeIfPresent(answers, forKey: .answers)
    }
  }
}

public enum ChatResult: Equatable, Sendable {
  case acpConversations([ACPConversationSummary])
  case acpTurns([ACPHistoryTurn])
  case listMcpServers([ChatMCPServer])
  case saveMcpServer(ChatMCPServer)
  case setMcpServerEnabled(ChatMCPServer)
  case deleteMcpServer
  case listProviders([ChatProvider])
  case saveProvider(ChatProvider)
  case deleteProvider
  case deleteProviderModel
  case probeProvider(ChatProbeResult)
  case listProviderCatalog([ChatCatalogProvider])
  case updateProviderConfig(ChatCatalogProvider)
  case setProviderEnabledModels(ChatCatalogProvider)
  case refreshProviderModels(ChatCatalogProvider)
  case importElectronData(ChatElectronImportReport)
  case listAgents([ChatAgent])
  case agentProfile(ChatAgentProfile)
  case createAgent(ChatAgent)
  case updateAgent(ChatAgent)
  case setAgentEnabled(ChatAgent)
  case listSessions([ChatSession])
  case removeWorkspaceProject
  case removedWorkspaceProjects([UUID])
  case createSession(ChatSession)
  case renameSession(ChatSession)
  case setSessionArchived(ChatSession)
  case setSessionModel(ChatSession)
  case sessionSettings(ChatSessionSettings)
  case configureSession(ChatSessionSettings)
  case deleteSession
  case forkForResend(ChatResendDraft)
  case forkForRetry(ChatResendDraft)
  case branchFromReply(ChatBranchedSession)
  case replaceHistory(ChatHistoryReplacement)
  case historyReplacementStatus(ChatHistoryReplacement)
  case submitHistoryReplacement
  case history(ChatHistory)
  case contextUsage(ChatContextUsage?)
  case listMemoryViews([ChatMemoryView])
  case beginCompaction(UInt64)
  case compactionStatus(ChatCompactionStatus)
  case submissionReceipt(ChatSubmissionReceipt?)
  case submit
  case queueText
  case queueTextRejected(String)
  case removeQueuedInput
  case editQueuedText(ChatQueuedEditStatus)
  case queuedEditStatus(ChatQueuedEditStatus)
  case moveQueuedText(ChatQueuedMoveResult)
  case queuedMoveStatus(ChatQueuedMoveStatus)
  case steerQueuedText(ChatQueuedSteerResult)
  case queuedSteerStatus(ChatQueuedSteerStatus)
  case stop
  case allowApproval
  case denyApproval
  case reviewWorkspaceApproval(ChatWorkspaceApprovalReview)
  case allowWorkspaceApproval
  case respondToQuestion

  var kind: ChatOperation {
    switch self {
    case .acpConversations: return .acpConversations
    case .acpTurns: return .acpTurns
    case .listMcpServers: return .listMcpServers
    case .saveMcpServer: return .saveMcpServer
    case .setMcpServerEnabled: return .setMcpServerEnabled
    case .deleteMcpServer: return .deleteMcpServer
    case .listProviders: return .listProviders
    case .saveProvider: return .saveProvider
    case .deleteProvider: return .deleteProvider
    case .deleteProviderModel: return .deleteProviderModel
    case .probeProvider: return .probeProvider
    case .listProviderCatalog: return .listProviderCatalog
    case .updateProviderConfig: return .updateProviderConfig
    case .setProviderEnabledModels: return .setProviderEnabledModels
    case .refreshProviderModels: return .refreshProviderModels
    case .importElectronData: return .importElectronData
    case .listAgents: return .listAgents
    case .agentProfile: return .agentProfile
    case .createAgent: return .createAgent
    case .updateAgent: return .updateAgent
    case .setAgentEnabled: return .setAgentEnabled
    case .removeWorkspaceProject: return .removeWorkspaceProject
    case .removedWorkspaceProjects: return .removedWorkspaceProjects
    case .listSessions: return .listSessions
    case .createSession: return .createSession
    case .renameSession: return .renameSession
    case .setSessionArchived: return .setSessionArchived
    case .setSessionModel: return .setSessionModel
    case .sessionSettings: return .sessionSettings
    case .configureSession: return .configureSession
    case .deleteSession: return .deleteSession
    case .forkForResend: return .forkForResend
    case .forkForRetry: return .forkForRetry
    case .branchFromReply: return .branchFromReply
    case .replaceHistory: return .replaceHistory
    case .historyReplacementStatus: return .historyReplacementStatus
    case .submitHistoryReplacement: return .submitHistoryReplacement
    case .history: return .history
    case .contextUsage: return .contextUsage
    case .listMemoryViews: return .listMemoryViews
    case .beginCompaction: return .beginCompaction
    case .compactionStatus: return .compactionStatus
    case .submissionReceipt: return .submissionReceipt
    case .submit: return .submit
    case .queueText, .queueTextRejected: return .queueText
    case .removeQueuedInput: return .removeQueuedInput
    case .editQueuedText: return .editQueuedText
    case .queuedEditStatus: return .queuedEditStatus
    case .moveQueuedText: return .moveQueuedText
    case .queuedMoveStatus: return .queuedMoveStatus
    case .steerQueuedText: return .steerQueuedText
    case .queuedSteerStatus: return .queuedSteerStatus
    case .stop: return .stop
    case .allowApproval: return .allowApproval
    case .denyApproval: return .denyApproval
    case .reviewWorkspaceApproval: return .reviewWorkspaceApproval
    case .allowWorkspaceApproval: return .allowWorkspaceApproval
    case .respondToQuestion: return .respondToQuestion
    }
  }

  private enum ReceiptKey: String, CodingKey { case status, inputId, sequence, message }
  private enum ReceiptStatus: String, Codable { case accepted, unknown }

  init(kind: ChatOperation, from decoder: Decoder) throws {
    let value = try decoder.singleValueContainer()
    switch kind {
    case .acpConversations: self = .acpConversations(try value.decode([ACPConversationSummary].self))
    case .acpTurns: self = .acpTurns(try value.decode([ACPHistoryTurn].self))
    case .listMcpServers: self = .listMcpServers(try value.decode([ChatMCPServer].self))
    case .saveMcpServer: self = .saveMcpServer(try value.decode(ChatMCPServer.self))
    case .setMcpServerEnabled: self = .setMcpServerEnabled(try value.decode(ChatMCPServer.self))
    case .listProviders: self = .listProviders(try value.decode([ChatProvider].self))
    case .saveProvider: self = .saveProvider(try value.decode(ChatProvider.self))
    case .probeProvider: self = .probeProvider(try value.decode(ChatProbeResult.self))
    case .listProviderCatalog: self = .listProviderCatalog(try value.decode([ChatCatalogProvider].self))
    case .updateProviderConfig: self = .updateProviderConfig(try value.decode(ChatCatalogProvider.self))
    case .setProviderEnabledModels: self = .setProviderEnabledModels(try value.decode(ChatCatalogProvider.self))
    case .refreshProviderModels: self = .refreshProviderModels(try value.decode(ChatCatalogProvider.self))
    case .importElectronData: self = .importElectronData(try value.decode(ChatElectronImportReport.self))
    case .listAgents: self = .listAgents(try value.decode([ChatAgent].self))
    case .agentProfile: self = .agentProfile(try value.decode(ChatAgentProfile.self))
    case .createAgent: self = .createAgent(try value.decode(ChatAgent.self))
    case .updateAgent: self = .updateAgent(try value.decode(ChatAgent.self))
    case .setAgentEnabled: self = .setAgentEnabled(try value.decode(ChatAgent.self))
    case .listSessions: self = .listSessions(try value.decode([ChatSession].self))
    case .removedWorkspaceProjects: self = .removedWorkspaceProjects(try value.decode([UUID].self))
    case .createSession: self = .createSession(try value.decode(ChatSession.self))
    case .renameSession: self = .renameSession(try value.decode(ChatSession.self))
    case .setSessionArchived: self = .setSessionArchived(try value.decode(ChatSession.self))
    case .setSessionModel: self = .setSessionModel(try value.decode(ChatSession.self))
    case .sessionSettings: self = .sessionSettings(try value.decode(ChatSessionSettings.self))
    case .configureSession: self = .configureSession(try value.decode(ChatSessionSettings.self))
    case .forkForResend: self = .forkForResend(try value.decode(ChatResendDraft.self))
    case .forkForRetry: self = .forkForRetry(try value.decode(ChatResendDraft.self))
    case .branchFromReply: self = .branchFromReply(try value.decode(ChatBranchedSession.self))
    case .replaceHistory: self = .replaceHistory(try value.decode(ChatHistoryReplacement.self))
    case .historyReplacementStatus: self = .historyReplacementStatus(try value.decode(ChatHistoryReplacement.self))
    case .history: self = .history(try value.decode(ChatHistory.self))
    case .listMemoryViews: self = .listMemoryViews(try value.decode([ChatMemoryView].self))
    case .contextUsage: self = .contextUsage(value.decodeNil() ? nil : try value.decode(ChatContextUsage.self))
    case .beginCompaction:
      self = .beginCompaction(try decoder.container(keyedBy: ReceiptKey.self).decode(UInt64.self, forKey: .sequence))
    case .compactionStatus:
      self = .compactionStatus(try decoder.container(keyedBy: ReceiptKey.self).decode(ChatCompactionStatus.self, forKey: .status))
    case .submissionReceipt:
      let receipt = try decoder.container(keyedBy: ReceiptKey.self)
      switch try receipt.decode(ReceiptStatus.self, forKey: .status) {
      case .unknown: self = .submissionReceipt(nil)
      case .accepted:
        self = .submissionReceipt(ChatSubmissionReceipt(inputId: try receipt.decode(String.self, forKey: .inputId),
          sequence: try receipt.decode(UInt64.self, forKey: .sequence)))
      }
    case .queueText:
      if value.decodeNil() {
        self = .queueText
      } else {
        let reply = try decoder.container(keyedBy: ReceiptKey.self)
        guard try reply.decode(String.self, forKey: .status) == "rejected" else {
          throw DecodingError.dataCorruptedError(forKey: .status, in: reply, debugDescription: "Invalid queue result")
        }
        let message = try reply.decode(String.self, forKey: .message)
        guard !message.isEmpty, message.utf8.count <= 512 else {
          throw DecodingError.dataCorruptedError(forKey: .message, in: reply, debugDescription: "Invalid rejection message")
        }
        self = .queueTextRejected(message)
      }
    case .moveQueuedText:
      let reply = try decoder.container(keyedBy: ReceiptKey.self)
      self = .moveQueuedText(try reply.decode(ChatQueuedMoveResult.self, forKey: .status))
    case .queuedMoveStatus:
      let reply = try decoder.container(keyedBy: ReceiptKey.self)
      self = .queuedMoveStatus(try reply.decode(ChatQueuedMoveStatus.self, forKey: .status))
    case .steerQueuedText:
      let reply = try decoder.container(keyedBy: ReceiptKey.self)
      self = .steerQueuedText(try reply.decode(ChatQueuedSteerResult.self, forKey: .status))
    case .queuedSteerStatus:
      let reply = try decoder.container(keyedBy: ReceiptKey.self)
      self = .queuedSteerStatus(try reply.decode(ChatQueuedSteerStatus.self, forKey: .status))
    case .editQueuedText, .queuedEditStatus:
      let reply = try decoder.container(keyedBy: ReceiptKey.self)
      let status = try reply.decode(ChatQueuedEditStatus.self, forKey: .status)
      if kind == .queuedEditStatus, status == .conflicted {
        throw DecodingError.dataCorruptedError(forKey: .status, in: reply, debugDescription: "Invalid queue edit status")
      }
      self = kind == .editQueuedText ? .editQueuedText(status) : .queuedEditStatus(status)
    case .reviewWorkspaceApproval:
      self = .reviewWorkspaceApproval(try value.decode(ChatWorkspaceApprovalReview.self))
    case .removeWorkspaceProject, .deleteMcpServer, .deleteProvider, .deleteProviderModel,
      .deleteSession, .submit, .submitHistoryReplacement, .removeQueuedInput, .stop, .allowApproval, .denyApproval,
      .allowWorkspaceApproval, .respondToQuestion:
      guard value.decodeNil() else {
        throw DecodingError.dataCorruptedError(in: value, debugDescription: "Expected null result")
      }
      switch kind {
      case .removeWorkspaceProject: self = .removeWorkspaceProject
      case .deleteMcpServer: self = .deleteMcpServer
      case .deleteProvider: self = .deleteProvider
      case .deleteProviderModel: self = .deleteProviderModel
      case .deleteSession: self = .deleteSession
      case .submit: self = .submit
      case .submitHistoryReplacement: self = .submitHistoryReplacement
      case .removeQueuedInput: self = .removeQueuedInput
      case .allowApproval: self = .allowApproval
      case .denyApproval: self = .denyApproval
      case .allowWorkspaceApproval: self = .allowWorkspaceApproval
      case .respondToQuestion: self = .respondToQuestion
      default: self = .stop
      }
    }
  }

  func encode(to encoder: Encoder) throws {
    var value = encoder.singleValueContainer()
    switch self {
    case .acpConversations(let conversations): try value.encode(conversations)
    case .acpTurns(let turns): try value.encode(turns)
    case .listMcpServers(let servers): try value.encode(servers)
    case .saveMcpServer(let server), .setMcpServerEnabled(let server): try value.encode(server)
    case .listProviders(let providers): try value.encode(providers)
    case .saveProvider(let provider): try value.encode(provider)
    case .probeProvider(let result): try value.encode(result)
    case .listProviderCatalog(let items): try value.encode(items)
    case .updateProviderConfig(let item), .setProviderEnabledModels(let item),
      .refreshProviderModels(let item):
      try value.encode(item)
    case .importElectronData(let report):
      try value.encode(report)
    case .listAgents(let agents): try value.encode(agents)
    case .agentProfile(let profile): try value.encode(profile)
    case .createAgent(let agent), .updateAgent(let agent), .setAgentEnabled(let agent):
      try value.encode(agent)
    case .listSessions(let sessions): try value.encode(sessions)
    case .removedWorkspaceProjects(let ids): try value.encode(ids)
    case .createSession(let session), .renameSession(let session), .setSessionArchived(let session),
      .setSessionModel(let session):
      try value.encode(session)
    case .sessionSettings(let settings), .configureSession(let settings):
      try value.encode(settings)
    case .forkForResend(let draft), .forkForRetry(let draft): try value.encode(draft)
    case .branchFromReply(let branch): try value.encode(branch)
    case .replaceHistory(let replacement), .historyReplacementStatus(let replacement):
      try value.encode(replacement)
    case .history(let history): try value.encode(history)
    case .listMemoryViews(let views): try value.encode(views)
    case .contextUsage(let usage):
      if let usage { try value.encode(usage) } else { try value.encodeNil() }
    case .beginCompaction(let sequence):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(sequence, forKey: .sequence)
    case .compactionStatus(let status):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(status, forKey: .status)
    case .submissionReceipt(let receipt):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(receipt == nil ? ReceiptStatus.unknown : .accepted, forKey: .status)
      if let receipt {
        try wire.encode(receipt.inputId, forKey: .inputId)
        try wire.encode(receipt.sequence, forKey: .sequence)
      }
    case .moveQueuedText(let status):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(status, forKey: .status)
    case .queuedMoveStatus(let status):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(status, forKey: .status)
    case .steerQueuedText(let status):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(status, forKey: .status)
    case .queuedSteerStatus(let status):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(status, forKey: .status)
    case .editQueuedText(let status), .queuedEditStatus(let status):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode(status, forKey: .status)
    case .queueTextRejected(let message):
      var wire = encoder.container(keyedBy: ReceiptKey.self)
      try wire.encode("rejected", forKey: .status)
      try wire.encode(message, forKey: .message)
    case .removeWorkspaceProject, .deleteMcpServer, .deleteProvider, .deleteProviderModel,
      .deleteSession, .submit, .submitHistoryReplacement, .queueText, .removeQueuedInput, .stop, .allowApproval, .denyApproval,
      .allowWorkspaceApproval, .respondToQuestion: try value.encodeNil()
    case .reviewWorkspaceApproval(let review): try value.encode(review)
    }
  }
}
