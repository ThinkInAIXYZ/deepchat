import Foundation

enum ChatOperation: String, Codable {
  case acpConversations, acpTurns
  case listMcpServers, listProviders, saveProvider, listAgents, agentProfile, createAgent, updateAgent, setAgentEnabled
  case listSessions, createSession, renameSession, setSessionArchived
  case setSessionModel, deleteSession, forkForResend, forkForRetry, branchFromReply, history, submit, stop, respondToQuestion
  case queueText, removeQueuedInput, editQueuedText, queuedEditStatus, moveQueuedText, queuedMoveStatus
  case steerQueuedText, queuedSteerStatus
  case contextUsage, submissionReceipt, beginCompaction, compactionStatus, denyApproval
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
  case listProviders
  case saveProvider(ChatProviderDraft)
  case listAgents
  case agentProfile(agentId: String)
  case createAgent(name: String, description: String, systemPrompt: String)
  case updateAgent(agentId: String, name: String, description: String, systemPrompt: String,
    defaultModel: ChatAgentDefaultModelUpdate = .preserve)
  case setAgentEnabled(agentId: String, enabled: Bool)
  case listSessions
  case createSession(cwd: String, model: ChatModel?, agentId: String? = nil, allowsQuestions: Bool = false,
    workspaceListing: ChatWorkspaceListingIdentity? = nil)
  case renameSession(sessionId: String, title: String)
  case setSessionArchived(sessionId: String, archived: Bool)
  case setSessionModel(sessionId: String, model: ChatModel)
  case deleteSession(sessionId: String)
  case forkForResend(sessionId: String, messageId: String, expectedHead: UInt64)
  case forkForRetry(sessionId: String, assistantMessageId: String, expectedHead: UInt64)
  case branchFromReply(sessionId: String, messageId: String, expectedHead: UInt64)
  case replaceHistory(sessionId: String, operationID: UUID, expectedHead: UInt64, messageId: String, text: String?)
  case historyReplacementStatus(sessionId: String, operationID: UUID)
  case submitHistoryReplacement(sessionId: String, operationID: UUID, text: String?)
  case history(sessionId: String, branchId: String, after: UInt64)
  case contextUsage(sessionId: String, branchId: String)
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
  case denyApproval(sessionId: String, branchId: String, approvalId: String)
  case reviewWorkspaceApproval(sessionId: String, branchId: String, approvalId: String)
  case allowWorkspaceApproval(sessionId: String, branchId: String, approvalId: String, reviewId: String)
  case respondToQuestion(sessionId: String, requestId: String, callId: String, answers: [ChatQuestionAnswer]?)

  var kind: ChatOperation {
    switch self {
    case .acpConversations: return .acpConversations
    case .acpTurns: return .acpTurns
    case .listMcpServers: return .listMcpServers
    case .listProviders: return .listProviders
    case .saveProvider: return .saveProvider
    case .listAgents: return .listAgents
    case .agentProfile: return .agentProfile
    case .createAgent: return .createAgent
    case .updateAgent: return .updateAgent
    case .setAgentEnabled: return .setAgentEnabled
    case .listSessions: return .listSessions
    case .createSession: return .createSession
    case .renameSession: return .renameSession
    case .setSessionArchived: return .setSessionArchived
    case .setSessionModel: return .setSessionModel
    case .deleteSession: return .deleteSession
    case .forkForResend: return .forkForResend
    case .forkForRetry: return .forkForRetry
    case .branchFromReply: return .branchFromReply
    case .replaceHistory: return .replaceHistory
    case .historyReplacementStatus: return .historyReplacementStatus
    case .submitHistoryReplacement: return .submitHistoryReplacement
    case .history: return .history
    case .contextUsage: return .contextUsage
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
    case .replaceHistory, .submitHistoryReplacement, .moveQueuedText, .queuedMoveStatus,
      .steerQueuedText, .queuedSteerStatus: return generation != nil
    case .reviewWorkspaceApproval, .allowWorkspaceApproval: return generation != nil
    case .historyReplacementStatus, .acpConversations, .acpTurns, .listMcpServers: return generation == nil
    default: return true
    }
  }

  public var debugDescription: String { "ChatAction(\(kind.rawValue))" }

  private enum Key: String, CodingKey {
    case type, id, name, description, systemPrompt, baseUrl, modelId, apiKey, cwd, model, agentId, enabled
    case sessionId, title, archived, branchId, after, text, allowsQuestions, requestId, callId, answers
    case before, conversationId
    case messageId, assistantMessageId, expectedHead, supportsImageInput, contextWindow, attachment, document, inputId
    case submissionId, defaultModel, sequence, approvalId, queued, tracked, skill, operationId, workspaceListing, reviewId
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
    case .listProviders: self = .listProviders
    case .listAgents: self = .listAgents
    case .listSessions: self = .listSessions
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
        baseURL: try wire.decode(String.self, forKey: .baseUrl),
        modelId: try wire.decode(String.self, forKey: .modelId),
        apiKey: try wire.decodeIfPresent(String.self, forKey: .apiKey),
        supportsImageInput: try wire.decodeIfPresent(Bool.self, forKey: .supportsImageInput),
        contextWindow: try wire.decodeIfPresent(UInt64.self, forKey: .contextWindow)))
    case .createSession:
      self = .createSession(
        cwd: try wire.decode(String.self, forKey: .cwd),
        model: try wire.decodeIfPresent(ChatModel.self, forKey: .model),
        agentId: try wire.decodeIfPresent(String.self, forKey: .agentId),
        allowsQuestions: try wire.decodeIfPresent(Bool.self, forKey: .allowsQuestions) ?? false,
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
    case .listMcpServers, .listProviders, .listAgents, .listSessions: break
    case .saveProvider(let draft):
      try wire.encodeIfPresent(draft.id, forKey: .id)
      try wire.encode(draft.name, forKey: .name)
      try wire.encode(draft.baseURL, forKey: .baseUrl)
      try wire.encode(draft.modelId, forKey: .modelId)
      try wire.encodeIfPresent(draft.apiKey, forKey: .apiKey)
      try wire.encodeIfPresent(draft.supportsImageInput, forKey: .supportsImageInput)
      try wire.encodeIfPresent(draft.contextWindow, forKey: .contextWindow)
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
    case .createSession(let cwd, let model, let agentId, let allowsQuestions, let workspaceListing):
      try wire.encodeIfPresent(workspaceListing, forKey: .workspaceListing)
      try wire.encode(cwd, forKey: .cwd)
      try wire.encodeIfPresent(model, forKey: .model)
      try wire.encodeIfPresent(agentId, forKey: .agentId)
      if allowsQuestions { try wire.encode(true, forKey: .allowsQuestions) }
    case .renameSession(let sessionId, let title):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(title, forKey: .title)
    case .setSessionArchived(let sessionId, let archived):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(archived, forKey: .archived)
    case .setSessionModel(let sessionId, let model):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(model, forKey: .model)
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
  case listProviders([ChatProvider])
  case saveProvider(ChatProvider)
  case listAgents([ChatAgent])
  case agentProfile(ChatAgentProfile)
  case createAgent(ChatAgent)
  case updateAgent(ChatAgent)
  case setAgentEnabled(ChatAgent)
  case listSessions([ChatSession])
  case createSession(ChatSession)
  case renameSession(ChatSession)
  case setSessionArchived(ChatSession)
  case setSessionModel(ChatSession)
  case deleteSession
  case forkForResend(ChatResendDraft)
  case forkForRetry(ChatResendDraft)
  case branchFromReply(ChatBranchedSession)
  case replaceHistory(ChatHistoryReplacement)
  case historyReplacementStatus(ChatHistoryReplacement)
  case submitHistoryReplacement
  case history(ChatHistory)
  case contextUsage(ChatContextUsage?)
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
  case denyApproval
  case reviewWorkspaceApproval(ChatWorkspaceApprovalReview)
  case allowWorkspaceApproval
  case respondToQuestion

  var kind: ChatOperation {
    switch self {
    case .acpConversations: return .acpConversations
    case .acpTurns: return .acpTurns
    case .listMcpServers: return .listMcpServers
    case .listProviders: return .listProviders
    case .saveProvider: return .saveProvider
    case .listAgents: return .listAgents
    case .agentProfile: return .agentProfile
    case .createAgent: return .createAgent
    case .updateAgent: return .updateAgent
    case .setAgentEnabled: return .setAgentEnabled
    case .listSessions: return .listSessions
    case .createSession: return .createSession
    case .renameSession: return .renameSession
    case .setSessionArchived: return .setSessionArchived
    case .setSessionModel: return .setSessionModel
    case .deleteSession: return .deleteSession
    case .forkForResend: return .forkForResend
    case .forkForRetry: return .forkForRetry
    case .branchFromReply: return .branchFromReply
    case .replaceHistory: return .replaceHistory
    case .historyReplacementStatus: return .historyReplacementStatus
    case .submitHistoryReplacement: return .submitHistoryReplacement
    case .history: return .history
    case .contextUsage: return .contextUsage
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
    case .listProviders: self = .listProviders(try value.decode([ChatProvider].self))
    case .saveProvider: self = .saveProvider(try value.decode(ChatProvider.self))
    case .listAgents: self = .listAgents(try value.decode([ChatAgent].self))
    case .agentProfile: self = .agentProfile(try value.decode(ChatAgentProfile.self))
    case .createAgent: self = .createAgent(try value.decode(ChatAgent.self))
    case .updateAgent: self = .updateAgent(try value.decode(ChatAgent.self))
    case .setAgentEnabled: self = .setAgentEnabled(try value.decode(ChatAgent.self))
    case .listSessions: self = .listSessions(try value.decode([ChatSession].self))
    case .createSession: self = .createSession(try value.decode(ChatSession.self))
    case .renameSession: self = .renameSession(try value.decode(ChatSession.self))
    case .setSessionArchived: self = .setSessionArchived(try value.decode(ChatSession.self))
    case .setSessionModel: self = .setSessionModel(try value.decode(ChatSession.self))
    case .forkForResend: self = .forkForResend(try value.decode(ChatResendDraft.self))
    case .forkForRetry: self = .forkForRetry(try value.decode(ChatResendDraft.self))
    case .branchFromReply: self = .branchFromReply(try value.decode(ChatBranchedSession.self))
    case .replaceHistory: self = .replaceHistory(try value.decode(ChatHistoryReplacement.self))
    case .historyReplacementStatus: self = .historyReplacementStatus(try value.decode(ChatHistoryReplacement.self))
    case .history: self = .history(try value.decode(ChatHistory.self))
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
    case .deleteSession, .submit, .submitHistoryReplacement, .removeQueuedInput, .stop, .denyApproval,
      .allowWorkspaceApproval, .respondToQuestion:
      guard value.decodeNil() else {
        throw DecodingError.dataCorruptedError(in: value, debugDescription: "Expected null result")
      }
      switch kind {
      case .deleteSession: self = .deleteSession
      case .submit: self = .submit
      case .submitHistoryReplacement: self = .submitHistoryReplacement
      case .removeQueuedInput: self = .removeQueuedInput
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
    case .listProviders(let providers): try value.encode(providers)
    case .saveProvider(let provider): try value.encode(provider)
    case .listAgents(let agents): try value.encode(agents)
    case .agentProfile(let profile): try value.encode(profile)
    case .createAgent(let agent), .updateAgent(let agent), .setAgentEnabled(let agent):
      try value.encode(agent)
    case .listSessions(let sessions): try value.encode(sessions)
    case .createSession(let session), .renameSession(let session), .setSessionArchived(let session),
      .setSessionModel(let session):
      try value.encode(session)
    case .forkForResend(let draft), .forkForRetry(let draft): try value.encode(draft)
    case .branchFromReply(let branch): try value.encode(branch)
    case .replaceHistory(let replacement), .historyReplacementStatus(let replacement):
      try value.encode(replacement)
    case .history(let history): try value.encode(history)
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
    case .deleteSession, .submit, .submitHistoryReplacement, .queueText, .removeQueuedInput, .stop, .denyApproval,
      .allowWorkspaceApproval, .respondToQuestion: try value.encodeNil()
    case .reviewWorkspaceApproval(let review): try value.encode(review)
    }
  }
}
