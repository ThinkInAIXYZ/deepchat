import DeepChatHostProtocol
import Foundation

@MainActor
final class ChatStore: ObservableObject {
  @Published private(set) var sessions: [ChatSession] = []
  @Published private(set) var pinnedSessionIDs: Set<String>?
  @Published private(set) var agents: [ChatAgent] = []
  @Published private(set) var selectedAgentID: String?
  @Published var historyAgentID: String?
  @Published private(set) var providers: [ChatProvider] = []
  @Published var selectedSessionID: String?
  @Published private(set) var draft = ""
  @Published private var draftErrors: [String: String] = [:]
  @Published private var draftAttachments: [String: ChatAttachmentDraft] = [:]
  @Published private var newChatAttachments: [String: ChatAttachmentDraft] = [:]
  @Published private var newChatDrafts: [String: String] = [:]
  @Published private var newChatDraftErrors: [String: String] = [:]
  @Published private(set) var messages: [ChatMessage] = []
  @Published private(set) var tools: [AgentToolRow] = []
  @Published private(set) var toolActivityTruncated = false
  @Published private(set) var questions: [ChatPendingQuestion] = []
  private var questionRevision: UInt64 = 0
  @Published private(set) var approvals: [ChatPendingApproval] = []
  private var approvalRevision: UInt64 = 0
  @Published private(set) var queuedInputs: [ChatQueuedInput]?
  @Published private(set) var queueCapacity: Int?
  private var queueReceiptsSupported = false
  @Published private var queueEditingSupported = false
  @Published private var pendingQueueEdits: [String: PendingQueuedEdit] = [:]
  @Published private var unreadableQueueEdits: Set<String> = []
  @Published private(set) var checkingQueueEdit = false
  @Published private(set) var contextUsage: ChatContextUsage?
  @Published private var compactions: [String: Compaction] = [:]
  private var toolRows: [AgentToolRow.ID: AgentToolRow] = [:]
  @Published private(set) var ready = false
  @Published private(set) var busy = false
  @Published private(set) var submitting = false
  @Published private(set) var checkingReceipt = false
  @Published private var pendingSubmissions: [String: PendingChatSubmission] = [:]
  @Published private var unreadableSubmissions: Set<String> = []
  @Published private(set) var loadingHistory = true
  @Published private(set) var generating = false
  @Published private(set) var watchVersion = 0
  @Published private(set) var failure: String?
  @Published private(set) var liveText: String?
  @Published var error: String?

  let host = LocalHost()
  private(set) var historySessionID: String?
  private var pendingSends: [String: (baseline: UInt64, deadline: TimeInterval)] = [:]
  private var cursor: UInt64 = 0
  private var drafts: [String: String] = [:]

  init() {
    host.observeExit { [weak self] in
      Task { @MainActor in
        guard let self, !(await self.host.isRunning()) else { return }
        self.hostExited()
      }
    }
  }

  private func hostExited() {
    ready = false
    generating = false
    liveText = nil
    pendingSends.removeAll()
    questions = []
    approvals = []
    queuedInputs = nil
    queueCapacity = nil
    queueReceiptsSupported = false
    queueEditingSupported = false
    contextUsage = nil
    error = NSLocalizedString("The DeepChat host stopped. Reconnect to continue.", comment: "")
  }

  var selectedSession: ChatSession? { sessions.first { $0.id == selectedSessionID } }
  var selectedAgent: ChatAgent? { agents.first { $0.id == selectedAgentID && $0.isEnabled } }
  var newChatDraft: String { selectedAgentID.flatMap { newChatDrafts[$0] } ?? "" }
  var newChatAttachment: ChatAttachmentDraft? { selectedAgentID.flatMap { newChatAttachments[$0] } }

  func setNewChatAttachment(_ attachment: ChatAttachmentDraft?, agentID: String) {
    guard ready, !busy, selectedSessionID == nil, selectedAgentID == agentID else { return }
    newChatAttachments[agentID] = attachment
  }

  var newChatDraftError: String? { selectedAgentID.flatMap { newChatDraftErrors[$0] } }
  var newChatDraftIsTooLong: Bool { newChatDraft.utf8.count > NewAgentDrafts.maximumBytes }
  var newChatIsCompaction: Bool { Self.isCompactionCommand(newChatDraft) }
  var newChatIsSkillCommand: Bool {
    newChatAttachment == nil && ChatAttachmentDraft.captionBeforeSkillCommand(newChatDraft) != nil
  }

  func updateNewChatDraft(_ text: String) {
    guard ready, !busy, let id = selectedAgentID, text != newChatDraft else { return }
    saveNewChatDraft(text, for: id)
  }

  private func saveNewChatDraft(_ text: String, for id: String) {
    newChatDrafts[id] = text
    do {
      try NewAgentDrafts(profile: LocalHost.profileURL()).write(text, for: .agent(id))
      newChatDraftErrors[id] = nil
    } catch {
      newChatDraftErrors[id] = Self.describe(text.utf8.count > NewAgentDrafts.maximumBytes
        ? NewAgentDrafts.DraftError.tooLong : NewAgentDrafts.DraftError.unavailable)
    }
  }

  private func setSelectedAgent(_ id: String?) {
    if let id, newChatDrafts[id] == nil {
      do {
        newChatDrafts[id] = try NewAgentDrafts(profile: LocalHost.profileURL()).read(.agent(id))
      } catch {
        newChatDraftErrors[id] = Self.describe(NewAgentDrafts.DraftError.unavailable)
      }
    }
    selectedAgentID = id
  }
  var visibleSessions: [ChatSession] {
    guard let historyAgentID else { return sessions }
    return sessions.filter { owner(of: $0) == historyAgentID }
  }

  func isPinned(_ id: String) -> Bool { pinnedSessionIDs?.contains(id) == true }

  func togglePin(_ id: String) {
    guard ready, !busy, sessions.contains(where: { $0.id == id && !$0.isArchived }),
      var ids = pinnedSessionIDs else { return }
    if ids.remove(id) == nil { ids.insert(id) }
    saveSidebarPins(ids)
  }

  private func saveSidebarPins(_ ids: Set<String>) {
    do {
      try NewAgentDrafts(profile: LocalHost.profileURL()).writeSidebarPins(ids)
      pinnedSessionIDs = ids
    } catch {
      self.error = NSLocalizedString("Conversation pins could not be saved.", comment: "")
    }
  }

  func owner(of session: ChatSession) -> String? {
    session.agentId ?? agents.first(where: \.isDefault)?.id
  }

  func selectAgent(_ id: String) {
    guard agents.contains(where: { $0.id == id && $0.isEnabled }), id != selectedAgentID else { return }
    setSelectedAgent(id)
  }

  func selectSession(_ session: ChatSession) {
    selectedSessionID = session.id
  }
  var draftError: String? { selectedSessionID.flatMap { draftErrors[$0] } }
  private var draftIsTooLong: Bool { draft.utf8.count > NewAgentDrafts.maximumBytes }

  var hasUnconfirmedSubmission: Bool {
    guard let id = selectedSessionID else { return false }
    return pendingSubmissions[id] != nil || unreadableSubmissions.contains(id)
  }

  func updateDraft(_ text: String, sessionID: String) {
    guard ready, !busy, !loadingHistory, !hasUnconfirmedSubmission, selectedSessionID == sessionID,
      historySessionID == sessionID, selectedSession?.isArchived == false, text != draft else { return }
    saveDraft(text, for: sessionID)
  }

  private func saveDraft(_ text: String, for id: String) {
    drafts[id] = text
    if historySessionID == id { draft = text }
    do {
      try NewAgentDrafts(profile: LocalHost.profileURL()).write(text, for: .session(id))
      draftErrors[id] = nil
    } catch {
      draftErrors[id] = Self.describe(text.utf8.count > NewAgentDrafts.maximumBytes
        ? NewAgentDrafts.DraftError.tooLong : NewAgentDrafts.DraftError.unavailable)
    }
  }

  var draftAttachment: ChatAttachmentDraft? { selectedSessionID.flatMap { draftAttachments[$0] } }

  private struct Compaction: Equatable {
    let sequence: UInt64
    var status: ChatCompactionStatus = .pending
  }

  static func isCompactionCommand(_ text: String) -> Bool {
    text.trimmingCharacters(in: .whitespacesAndNewlines) == "/compact"
  }

  var compactionStatus: ChatCompactionStatus? { selectedSessionID.flatMap { compactions[$0]?.status } }
  var compacting: Bool { compactionStatus == .pending }
  var draftIsCompaction: Bool { Self.isCompactionCommand(draft) }
  var draftIsSkillCommand: Bool {
    draftAttachment == nil && ChatAttachmentDraft.captionBeforeSkillCommand(draft) != nil
  }
  var compactionBlockedByWork: Bool { generating || queuedInputs?.isEmpty == false }

  var canAttachDocument: Bool {
    ready && !busy && !hasUnconfirmedSubmission && !loadingHistory && !generating && !compacting
      && selectedSession?.isArchived == false && historySessionID == selectedSessionID && selectedSession?.model != nil
  }

  var canAttachImage: Bool { canAttachDocument && currentModelSupportsImages }

  var currentModelSupportsImages: Bool {
    guard let model = selectedSession?.model else { return false }
    return providers.contains {
      $0.id == model.providerId && $0.modelId == model.modelId && $0.supportsImageInput
    }
  }

  func setDraftAttachment(_ attachment: ChatAttachmentDraft?, sessionID: String) {
    guard selectedSessionID == sessionID, !busy,
      attachment == nil || (canAttachDocument && (attachment?.image == nil || canAttachImage))
    else { return }
    draftAttachments[sessionID] = attachment
  }

  var canSend: Bool {
    guard ready, !busy, !hasUnconfirmedSubmission, !loadingHistory, !generating, !compacting,
      !draftIsTooLong, !draftIsSkillCommand,
      selectedSession?.isArchived == false, historySessionID == selectedSessionID, selectedSessionID != nil
    else { return false }
    if draftIsCompaction {
      return draftAttachment == nil && !compactionBlockedByWork
    }
    return draftAttachment.map { $0.image == nil ? canAttachDocument : canAttachImage }
      ?? !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  var canQueueText: Bool {
    ready && !busy && !hasUnconfirmedSubmission && !loadingHistory && generating && !compacting
      && questions.isEmpty && approvals.isEmpty && !draftIsTooLong && !draftIsCompaction && !draftIsSkillCommand
      && selectedSession?.isArchived == false
      && historySessionID == selectedSessionID && queuedInputs != nil && draftAttachment == nil
      && (queueCapacity.map { (queuedInputs?.count ?? 0) < $0 } ?? true)
      && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  func queueText() async {
    guard canQueueText, let id = selectedSessionID else { return }
    let text = draft
    busy = true
    error = nil
    defer { busy = false }
    if queueReceiptsSupported {
      await submitTrackedText(text, sessionID: id, baseline: nil)
      return
    }
    do {
      try await host.withClient { client, _ in try client.queueText(sessionId: id, text: text) }
      if (drafts[id] ?? "") == text { saveDraft("", for: id) }
    } catch {
      // Legacy hosts have no receipt. Keep the draft and let the watch refresh.
      self.error = Self.describe(error)
    }
  }

  var pendingQueueEdit: PendingQueuedEdit? { selectedSessionID.flatMap { pendingQueueEdits[$0] } }
  var queueEditUnavailable: Bool { selectedSessionID.map { unreadableQueueEdits.contains($0) } ?? false }
  var queueEditConflicted: Bool { pendingQueueEdit?.conflicted == true }
  var canCheckQueuedEdit: Bool { queueEditingSupported && pendingQueueEdit != nil && !queueEditConflicted }

  var canChangeQueuedInputs: Bool {
    ready && !busy && !loadingHistory && !compacting && selectedSession?.isArchived == false
      && historySessionID == selectedSessionID && pendingQueueEdit == nil && !queueEditUnavailable
  }

  var editableQueuedInputID: String? {
    guard canChangeQueuedInputs, generating, queueEditingSupported, let input = queuedInputs?.last,
      input.isRemovable, input.isEditable == true, PendingQueuedEdit.canEdit(to: input.text) else { return nil }
    return input.id
  }

  func editQueuedInput(_ inputID: String, text: String, sessionID: String) async -> Bool {
    guard selectedSessionID == sessionID, editableQueuedInputID == inputID,
      let old = queuedInputs?.last, !old.text.utf8.elementsEqual(text.utf8) else { return false }
    let edit = PendingQueuedEdit(operationID: UUID(), inputID: inputID, text: text)
    guard edit.isValid else { return false }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try edit.write(to: NewAgentDrafts(profile: LocalHost.profileURL()), sessionID: sessionID)
      pendingQueueEdits[sessionID] = edit
    } catch {
      self.error = Self.describe(error)
      return false
    }
    do {
      let status = try await host.withClient { client, _ in
        try client.editQueuedText(sessionId: sessionID, inputId: inputID, text: text, operationID: edit.operationID)
      }
      switch status {
      case .applied: try removePendingQueueEdit(sessionID)
      case .conflicted:
        var conflicted = edit
        conflicted.markConflicted()
        pendingQueueEdits[sessionID] = conflicted
        try conflicted.write(to: NewAgentDrafts(profile: LocalHost.profileURL()), sessionID: sessionID)
      case .unknown: break
      }
    } catch {
      // Keep the exact edited text and operation key. Checking never resends it.
      self.error = Self.describe(error)
    }
    return true
  }

  func checkQueuedEdit(sessionID: String) async {
    guard ready, !busy, !checkingQueueEdit, selectedSessionID == sessionID, canCheckQueuedEdit,
      let edit = pendingQueueEdits[sessionID]
    else { return }
    checkingQueueEdit = true
    defer { checkingQueueEdit = false }
    do {
      let status = try await host.withClient { client, _ in
        try client.queuedEditStatus(sessionId: sessionID, inputId: edit.inputID, operationID: edit.operationID)
      }
      if status == .applied, pendingQueueEdits[sessionID] == edit { try removePendingQueueEdit(sessionID) }
    } catch {
      if selectedSessionID == sessionID && !Task.isCancelled { self.error = Self.describe(error) }
    }
  }

  func discardQueuedEdit(sessionID: String) {
    guard ready, !busy, !checkingQueueEdit, selectedSessionID == sessionID,
      pendingQueueEdit != nil || queueEditUnavailable else { return }
    do { try removePendingQueueEdit(sessionID) }
    catch { self.error = Self.describe(error) }
  }

  private func loadQueuedEdit(_ id: String) {
    guard pendingQueueEdits[id] == nil else { return }
    do {
      pendingQueueEdits[id] = try PendingQueuedEdit.read(from: NewAgentDrafts(profile: LocalHost.profileURL()), sessionID: id)
      unreadableQueueEdits.remove(id)
    } catch {
      unreadableQueueEdits.insert(id)
    }
  }

  private func removePendingQueueEdit(_ id: String) throws {
    try NewAgentDrafts(profile: LocalHost.profileURL()).write("", for: .queuedEdit(id))
    pendingQueueEdits[id] = nil
    unreadableQueueEdits.remove(id)
  }

  func removeQueuedInput(_ inputID: String, sessionID: String) async {
    guard selectedSessionID == sessionID, canChangeQueuedInputs,
      queuedInputs?.contains(where: { $0.id == inputID && $0.isRemovable }) == true
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in
        try client.removeQueuedInput(sessionId: sessionID, inputId: inputID)
      }
    } catch {
      self.error = Self.describe(error)
    }
  }

  func open() async {
    guard !ready, !busy else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.start()
      let (agents, sessions, providers) = try await host.withClient { client, _ in
        (try client.agents(), try client.sessions(), try client.providers())
      }
      self.agents = agents
      self.sessions = sessions
      self.providers = providers
      do {
        pinnedSessionIDs = try NewAgentDrafts(profile: LocalHost.profileURL()).readSidebarPins()
      } catch {
        pinnedSessionIDs = nil
        self.error = NSLocalizedString("Conversation pins could not be restored.", comment: "")
      }
      if let historyAgentID, !agents.contains(where: { $0.id == historyAgentID && $0.isEnabled }) {
        self.historyAgentID = nil
      }
      if selectedAgent == nil {
        setSelectedAgent(agents.first(where: { $0.isDefault && $0.isEnabled })?.id
          ?? agents.first(where: \.isEnabled)?.id)
      }
      if selectedSession == nil, watchVersion == 0 || selectedSessionID != nil {
        selectedSessionID = visibleSessions.first(where: { !$0.isArchived })?.id
      }
      ready = true
      watchVersion += 1
    } catch {
      self.error = Self.describe(error)
    }
  }

  func reconnect() async {
    guard !busy else { return }
    ready = false
    await open()
  }

  func createAgent(name: String, description: String, systemPrompt: String) async throws {
    guard ready, !busy else { throw AgentCreationError.unavailable }
    busy = true
    defer { busy = false }
    let agent = try await host.withClient { client, _ in
      try client.createAgent(name: name, description: description, systemPrompt: systemPrompt)
    }
    if !agents.contains(where: { $0.id == agent.id }) { agents.append(agent) }
    selectAgent(agent.id)
  }

  func agentProfile(_ id: String) async throws -> ChatAgentProfile {
    guard ready, !busy else { throw AgentCreationError.unavailable }
    return try await host.withClient { client, _ in try client.agentProfile(agentId: id) }
  }

  func updateAgent(_ id: String, name: String, description: String, systemPrompt: String,
    defaultModel: ChatModel?
  ) async throws {
    let previous = agents.first(where: { $0.id == id })?.defaultModel
    try await changeAgent { client in
      if previous == defaultModel {
        return try client.updateAgent(agentId: id, name: name, description: description, systemPrompt: systemPrompt)
      }
      return try client.updateAgent(agentId: id, name: name, description: description,
        systemPrompt: systemPrompt, defaultModel: defaultModel)
    }
  }

  func setAgentEnabled(_ id: String, enabled: Bool) async throws {
    try await changeAgent { client in try client.setAgentEnabled(agentId: id, enabled: enabled) }
  }

  private func changeAgent(
    _ operation: @escaping @Sendable (DesktopChatClient) throws -> ChatAgent
  ) async throws {
    guard ready, !busy else { throw AgentCreationError.unavailable }
    busy = true
    defer { busy = false }
    let updated = try await host.withClient { client, _ in try operation(client) }
    if let index = agents.firstIndex(where: { $0.id == updated.id }) { agents[index] = updated }
    if historyAgentID == updated.id, !updated.isEnabled { historyAgentID = nil }
    if selectedAgent == nil { setSelectedAgent(agents.first(where: \.isEnabled)?.id) }
  }

  func createSession(provider: ChatProvider, agentID: String, workspace selectedWorkspace: URL?,
    allowsQuestions: Bool
  ) async {
    let text = newChatDraft
    let attachment = newChatAttachment
    guard ready, !busy, selectedSessionID == nil, selectedAgentID == agentID, providers.contains(provider),
      !newChatDraftIsTooLong, !newChatIsCompaction, !newChatIsSkillCommand,
      attachment.map({ $0.image == nil || provider.supportsImageInput })
        ?? !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
      let agent = selectedAgent else { return }
    busy = true
    submitting = true
    error = nil
    defer {
      submitting = false
      busy = false
    }
    do {
      // If creation never returns an exact session ID, no message is sent and
      // the Agent's draft is still available, even after relaunch.
      if attachment == nil {
        try NewAgentDrafts(profile: LocalHost.profileURL()).write(text, for: .agent(agent.id))
        newChatDraftErrors[agent.id] = nil
      }
      let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
      let session = try await host.withClient { client, workspace in
        try client.createSession(cwd: selectedWorkspace?.path ?? workspace, model: model,
          agentId: agent.id, allowsQuestions: allowsQuestions)
      }
      sessions.insert(session, at: 0)
      defer { if selectedSessionID == nil { selectSession(session) } }
      if attachment == nil {
        await submitTrackedText(text, sessionID: session.id, baseline: 0, movingDraftFrom: agent.id)
        return
      }
      if attachment?.skill != nil {
        // Once creation returns an exact ID, keep the selected skill with that
        // conversation, including when the first submission cannot be confirmed.
        if !text.isEmpty {
          let files = try NewAgentDrafts(profile: LocalHost.profileURL())
          try files.write(text, for: .agent(agent.id))
          try files.moveToNewSession(agentID: agent.id, sessionID: session.id)
        }
        drafts[session.id] = text
        draftAttachments[session.id] = attachment
        newChatAttachments[agent.id] = nil
        newChatDrafts[agent.id] = ""
        newChatDraftErrors[agent.id] = nil
      }
      try await host.withClient { client, _ in
        try client.submit(sessionId: session.id, text: text, attachment: attachment?.image,
          document: attachment?.document, skill: attachment?.skill)
      }
      recordAcceptedSend(session.id, baseline: 0)
      if attachment?.skill != nil {
        draftAttachments[session.id] = nil
        saveDraft("", for: session.id)
        error = draftErrors[session.id]
      } else {
        newChatAttachments[agent.id] = nil
        saveNewChatDraft("", for: agent.id)
        error = newChatDraftErrors[agent.id]
      }
    } catch {
      // If creation or the local transfer fails, nothing is sent. A confirmed
      // new session owns the skill draft before any submission happens.
      self.error = Self.describe(error)
    }
  }

  var canForkForResend: Bool {
    guard ready, !busy, !loadingHistory, !generating, !compacting, queuedInputs?.isEmpty != false, cursor != 0,
      let session = selectedSession, historySessionID == session.id, !session.isArchived
    else { return false }
    return agents.contains { $0.id == owner(of: session) && $0.isEnabled }
  }

  var forkHead: UInt64? { canForkForResend ? cursor : nil }

  func forkDraft(sessionID: String, messageID: String, retry: Bool, expectedHead: UInt64) async {
    let role = retry ? "assistant" : "user"
    guard selectedSessionID == sessionID else { return }
    guard forkHead == expectedHead,
      messages.contains(where: { $0.id == messageID && $0.role == role })
    else {
      error = NSLocalizedString("The conversation has changed. Open the action again using the latest history.", comment: "")
      return
    }
    busy = true
    error = nil
    defer { busy = false }
    do {
      let fork = try await host.withClient { client, _ in
        if retry {
          return try client.forkForRetry(sessionId: sessionID, assistantMessageId: messageID,
            expectedHead: expectedHead)
        }
        return try client.forkForResend(sessionId: sessionID, messageId: messageID,
          expectedHead: expectedHead)
      }
      sessions.removeAll { $0.id == fork.session.id }
      sessions.insert(fork.session, at: 0)
      saveDraft(fork.text, for: fork.session.id)
      selectSession(fork.session)
      if !fork.modelPreserved {
        error = NSLocalizedString("The chat was created, but its model could not be confirmed. Check the model before sending.", comment: "")
      }
    } catch {
      // Fork creation is not idempotent; refresh if its acknowledgment was lost, never retry it.
      if let refreshed = try? await host.withClient({ client, _ in try client.sessions() }) {
        sessions = refreshed
      }
      self.error = Self.describe(error)
    }
  }

  func branchFromReply(sessionID: String, messageID: String, expectedHead: UInt64) async {
    guard selectedSessionID == sessionID else { return }
    guard forkHead == expectedHead,
      messages.contains(where: { $0.id == messageID && $0.role == "assistant" && $0.canBranchFromReply == true })
    else {
      error = NSLocalizedString("The conversation has changed. Open the action again using the latest history.", comment: "")
      return
    }
    busy = true
    error = nil
    defer { busy = false }
    do {
      let branch = try await host.withClient { client, _ in
        try client.branchFromReply(sessionId: sessionID, assistantMessageId: messageID,
          expectedHead: expectedHead)
      }
      sessions.removeAll { $0.id == branch.session.id }
      sessions.insert(branch.session, at: 0)
      if selectedSessionID == sessionID { selectSession(branch.session) }
      if !branch.modelPreserved {
        error = NSLocalizedString("The chat was created, but its model could not be confirmed. Check the model before sending.", comment: "")
      }
    } catch {
      // A lost acknowledgment may leave a new chat. Refresh, but never replay the action.
      if let refreshed = try? await host.withClient({ client, _ in try client.sessions() }) {
        sessions = refreshed
      }
      self.error = Self.describe(error)
    }
  }

  func renameSession(_ id: String, title: String) async throws {
    try await updateSession(id) { try $0.renameSession(sessionId: id, title: title) }
  }

  func setSessionArchived(_ id: String, archived: Bool) async throws {
    try await updateSession(id) { try $0.setSessionArchived(sessionId: id, archived: archived) }
  }

  func setSessionModel(_ id: String, model: ChatModel) async throws {
    try await updateSession(id) { try $0.setSessionModel(sessionId: id, model: model) }
  }

  func deleteSession(_ id: String) async throws {
    guard ready, !busy else { return }
    busy = true
    error = nil
    defer { busy = false }
    try await host.withClient { client, _ in try client.deleteSession(sessionId: id) }
    sessions.removeAll { $0.id == id }
    saveDraft("", for: id)
    if let cleanupError = draftErrors.removeValue(forKey: id) { error = cleanupError }
    do { try removeSubmission(for: id) } catch { self.error = Self.describe(error) }
    do { try removePendingQueueEdit(id) } catch { self.error = Self.describe(error) }
    if var ids = pinnedSessionIDs, ids.remove(id) != nil { saveSidebarPins(ids) }
    drafts[id] = nil
    draftAttachments[id] = nil
    pendingSends[id] = nil
    compactions[id] = nil
    if historySessionID == id {
      historySessionID = nil
      draft = ""
    }
    if selectedSessionID == id { selectedSessionID = visibleSessions.first(where: { !$0.isArchived })?.id }
  }

  private func updateSession(
    _ id: String, operation: @escaping @Sendable (DesktopChatClient) throws -> ChatSession
  ) async throws {
    guard ready, !busy else { return }
    busy = true
    error = nil
    defer { busy = false }
    let updated = try await host.withClient { client, _ in try operation(client) }
    if let index = sessions.firstIndex(where: { $0.id == id }) { sessions[index] = updated }
  }

  func saveProvider(_ draft: ChatProviderDraft) async throws {
    let provider: ChatProvider
    do {
      provider = try await host.withClient { client, _ in try client.saveProvider(draft) }
    } catch {
      // Connection details may already have been saved before a model edit fails.
      if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
        providers = refreshed
      }
      throw error
    }
    // The write can succeed even if a follow-up read fails. Don't make the sheet
    // offer to retry a completed creation in that case.
    if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshed
    } else {
      providers.removeAll { $0.rowID == provider.rowID }
      providers.append(provider)
    }
  }

  func send() async {
    guard canSend, let id = selectedSessionID else { return }
    let text = draft
    if draftIsCompaction {
      await beginCompaction(sessionID: id, text: text)
      return
    }
    compactions[id] = nil
    let attachment = draftAttachment
    let baseline = cursor
    busy = true
    submitting = true
    error = nil
    failure = nil
    defer {
      submitting = false
      busy = false
    }
    guard let attachment else {
      await submitTrackedText(text, sessionID: id, baseline: baseline)
      return
    }
    do {
      try await host.withClient { client, _ in
        try client.submit(sessionId: id, text: text, attachment: attachment.image,
          document: attachment.document, skill: attachment.skill)
      }
    } catch {
      self.error = Self.describe(error)
      return
    }
    if draftAttachments[id] == attachment { draftAttachments[id] = nil }
    recordAcceptedSend(id, baseline: baseline)
    if (drafts[id] ?? "") == text { saveDraft("", for: id) }
  }

  private func submitTrackedText(
    _ text: String, sessionID id: String, baseline: UInt64?, movingDraftFrom agentID: String? = nil
  ) async {
    // A queued input does not start a turn immediately, so it has no send baseline.
    let intent = PendingChatSubmission(id: UUID(), text: text, queued: baseline == nil)
    do {
      let files = try NewAgentDrafts(profile: LocalHost.profileURL())
      // Preserve the exact draft and receipt key before putting anything on the wire.
      if let agentID {
        try files.moveToNewSession(agentID: agentID, sessionID: id)
        drafts[id] = text
        newChatDrafts[agentID] = ""
      } else {
        try files.write(text, for: .session(id))
      }
      draftErrors[id] = nil
      try intent.write(to: files, sessionID: id)
      pendingSubmissions[id] = intent
    } catch {
      self.error = Self.describe(error)
      return
    }
    do {
      try await host.withClient { client, _ in
        if intent.isQueued {
          try client.queueText(sessionId: id, text: text, submissionID: intent.id)
        } else {
          try client.submit(sessionId: id, text: text, submissionID: intent.id)
        }
      }
    } catch is ChatSubmissionOutcomeUnknown {
      await checkSubmission(intent, sessionID: id)
      return
    } catch {
      do { try removeSubmission(for: id) }
      catch { self.error = Self.describe(error); return }
      self.error = Self.describe(error)
      return
    }
    if let baseline { recordAcceptedSend(id, baseline: baseline) }
    do { try settleSubmission(intent, sessionID: id) }
    catch { self.error = Self.describe(error) }
  }

  private func beginCompaction(sessionID id: String, text: String) async {
    busy = true
    submitting = true
    error = nil
    compactions[id] = nil
    defer {
      submitting = false
      busy = false
    }
    do {
      let sequence = try await host.withClient { client, _ in try client.beginCompaction(sessionId: id) }
      compactions[id] = Compaction(sequence: sequence)
      if (drafts[id] ?? "") == text { saveDraft("", for: id) }
    } catch {
      // No receipt: leave the command in the draft. Observing an active command later
      // lets the user stop it but does not prove this request was accepted.
      if selectedSessionID == id { self.error = Self.describe(error) }
    }
  }

  func recheckSubmission(sessionID: String) async {
    guard ready, !busy, !checkingReceipt, selectedSessionID == sessionID else { return }
    if let intent = pendingSubmissions[sessionID] {
      await checkSubmission(intent, sessionID: sessionID)
    } else if unreadableSubmissions.contains(sessionID) {
      loadSubmission(for: sessionID)
      if let intent = pendingSubmissions[sessionID] { await checkSubmission(intent, sessionID: sessionID) }
    }
  }

  func releaseUnconfirmedDraft(sessionID: String) {
    guard ready, !busy, !checkingReceipt, selectedSessionID == sessionID, hasUnconfirmedSubmission else { return }
    do { try removeSubmission(for: sessionID) }
    catch { self.error = Self.describe(error) }
  }

  private func loadSubmission(for id: String) {
    do {
      let files = try NewAgentDrafts(profile: LocalHost.profileURL())
      pendingSubmissions[id] = try PendingChatSubmission.read(from: files, sessionID: id)
      unreadableSubmissions.remove(id)
    } catch {
      unreadableSubmissions.insert(id)
    }
  }

  private func checkSubmission(_ intent: PendingChatSubmission, sessionID id: String) async {
    guard ready, !checkingReceipt else { return }
    checkingReceipt = true
    defer { checkingReceipt = false }
    let receipt = try? await host.withClient { client, _ in
      try client.submissionReceipt(sessionId: id, submissionID: intent.id, queued: intent.isQueued)
    }
    // An unavailable read says nothing about the mutation. Never submit again here.
    guard receipt != nil else { return }
    do { try settleSubmission(intent, sessionID: id) }
    catch { if selectedSessionID == id { self.error = Self.describe(error) } }
  }

  private func settleSubmission(_ intent: PendingChatSubmission, sessionID id: String) throws {
    guard pendingSubmissions[id] == intent else { return }
    let files = try NewAgentDrafts(profile: LocalHost.profileURL())
    // Clear the draft first. A crash before removing the intent can be settled again.
    if try intent.clearMatchingDraft(in: files, sessionID: id, currentText: drafts[id]) {
      drafts[id] = ""
      if historySessionID == id { draft = "" }
      draftErrors[id] = nil
    }
    try removeSubmission(for: id)
  }

  private func removeSubmission(for id: String) throws {
    try NewAgentDrafts(profile: LocalHost.profileURL()).write("", for: .submission(id))
    pendingSubmissions[id] = nil
    unreadableSubmissions.remove(id)
  }

  private func recordAcceptedSend(_ id: String, baseline: UInt64) {
    // A submit acknowledgment can precede the runtime registering a running turn.
    pendingSends[id] = (baseline, ProcessInfo.processInfo.systemUptime + 10)
    if historySessionID == id { generating = true }
  }

  func stop() async {
    guard ready, !busy, historySessionID == selectedSessionID,
      let id = selectedSessionID, generating || compacting
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in try client.stop(sessionId: id) }
      pendingSends[id] = nil
      approvalRevision &+= 1
      questionRevision &+= 1
      if historySessionID == id {
        approvals = []
        questions = []
      }
    } catch {
      self.error = Self.describe(error)
    }
  }

  func denyApproval(sessionID: String, approvalID: String) async {
    guard ready, !busy, generating, selectedSessionID == sessionID, historySessionID == sessionID,
      selectedSession?.isArchived == false, approvals.contains(where: { $0.id == approvalID })
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in
        try client.denyApproval(sessionId: sessionID, approvalId: approvalID)
      }
      approvalRevision &+= 1
      if historySessionID == sessionID { approvals.removeAll { $0.id == approvalID } }
    } catch {
      if selectedSessionID == sessionID { self.error = Self.describe(error) }
    }
  }

  func answerQuestion(sessionID: String, pending: ChatPendingQuestion,
    answers: [ChatQuestionAnswer]) async throws
  {
    guard ready, !busy, generating, selectedSessionID == sessionID, historySessionID == sessionID,
      selectedSession?.isArchived == false, questions.contains(pending)
    else { throw AgentCreationError.questionUnavailable }
    busy = true
    defer { busy = false }
    try await host.withClient { client, _ in
      try client.respondToQuestion(sessionId: sessionID, requestId: pending.requestId,
        callId: pending.callId, answers: answers)
    }
    questionRevision &+= 1
    if historySessionID == sessionID { questions.removeAll { $0.id == pending.id } }
  }

  private struct UsageRevision: Equatable {
    let model: ChatModel?
    let lastMessageID: String?
    let isRunning: Bool
  }

  /// History is durable, paged and authoritative. Poll faster during generation;
  /// selecting another session cancels the old watcher and loads its own history.
  func watch(_ id: String?) async {
    guard !Task.isCancelled, selectedSessionID == id else { return }
    if let id, ready, drafts[id] == nil {
      do {
        drafts[id] = try NewAgentDrafts(profile: LocalHost.profileURL()).read(.session(id))
        draftErrors[id] = nil
      } catch {
        draftErrors[id] = Self.describe(NewAgentDrafts.DraftError.unavailable)
      }
    }
    draft = id.flatMap { drafts[$0] } ?? ""
    historySessionID = id
    messages = []
    tools = []
    toolRows.removeAll()
    toolActivityTruncated = false
    questions = []
    approvals = []
    queuedInputs = nil
    queueCapacity = nil
    queueReceiptsSupported = false
    queueEditingSupported = false
    contextUsage = nil
    cursor = 0
    failure = nil
    liveText = nil
    generating = id.flatMap { pendingSends[$0] } != nil
    loadingHistory = id != nil
    guard let id, ready else { return }
    loadSubmission(for: id)
    loadQueuedEdit(id)
    var checkedReceipt = false
    var checkedQueueEdit = false
    var measuredRevision: UsageRevision?
    do {
      while !Task.isCancelled && selectedSessionID == id {
        let after = cursor
        let approvalSnapshot = approvalRevision
        let questionSnapshot = questionRevision
        let page = try await host.withClient { client, _ in
          try client.history(sessionId: id, after: after)
        }
        try Task.checkCancellation()
        guard selectedSessionID == id else { return }
        if !page.messages.isEmpty {
          var indexed = Dictionary(uniqueKeysWithValues: messages.map { ($0.id, $0) })
          for message in page.messages { indexed[message.id] = message }
          messages = indexed.values.sorted {
            $0.sequence == $1.sequence ? $0.id < $1.id : $0.sequence < $1.sequence
          }
        }
        if let activity = page.toolActivity, !activity.isEmpty {
          for event in activity {
            let key = AgentToolRow.ID(request: event.requestId, call: event.callId)
            var row = toolRows[key] ?? AgentToolRow(id: key, sequence: event.sequence)
            row.apply(event)
            toolRows[key] = row
          }
          tools = toolRows.values.sorted(by: AgentToolRow.precedes)
        }
        if page.toolActivityTruncated == true { toolActivityTruncated = true }
        cursor = page.through
        if let pageFailure = page.failure { failure = pageFailure }
        liveText = page.hasMore ? nil : page.liveText
        if questionSnapshot == questionRevision {
          let currentQuestions = page.hasMore || !page.isRunning ? [] : (page.pendingQuestions ?? [])
          if currentQuestions != questions { questions = currentQuestions }
        }
        if approvalSnapshot == approvalRevision {
          let currentApprovals = page.isRunning ? (page.pendingApprovals ?? []) : []
          if currentApprovals != approvals { approvals = currentApprovals }
        }
        if !page.hasMore {
          if page.queuedInputs != queuedInputs { queuedInputs = page.queuedInputs }
          if page.queueCapacity != queueCapacity { queueCapacity = page.queueCapacity }
          queueReceiptsSupported = page.queueReceiptsSupported == true
          if queueEditingSupported != (page.queueEditingSupported == true) {
            queueEditingSupported = page.queueEditingSupported == true
          }
        }
        if let pending = pendingSends[id],
          page.isRunning || page.failure != nil
            || page.messages.contains(where: { $0.role == "assistant" && $0.sequence > pending.baseline })
            || ProcessInfo.processInfo.systemUptime >= pending.deadline
        {
          pendingSends[id] = nil
        }
        generating = page.isRunning || pendingSends[id] != nil
        if !page.hasMore {
          if let sequence = page.compactionSequence {
            if sequence > (compactions[id]?.sequence ?? 0) { compactions[id] = Compaction(sequence: sequence) }
            measuredRevision = nil
          } else if let current = compactions[id], current.status == .pending {
            let status = try? await host.withClient { client, _ in
              try client.compactionStatus(sessionId: id, sequence: current.sequence)
            }
            try Task.checkCancellation()
            guard ready, selectedSessionID == id else { return }
            if let status, compactions[id] == current {
              compactions[id]?.status = status
              measuredRevision = nil
            }
          }
          loadingHistory = false
          if !checkedReceipt, !busy, !checkingReceipt {
            checkedReceipt = true
            if let intent = pendingSubmissions[id] {
              await checkSubmission(intent, sessionID: id)
              try Task.checkCancellation()
              guard ready, selectedSessionID == id else { return }
            }
          }
          if !checkedQueueEdit, !busy, !checkingQueueEdit, queueEditingSupported {
            checkedQueueEdit = true
            if pendingQueueEdits[id] != nil {
              await checkQueuedEdit(sessionID: id)
              try Task.checkCancellation()
              guard ready, selectedSessionID == id else { return }
            }
          }
          // Statistics may advance the event cursor themselves. Only remeasure when
          // visible content, the model, or the running state changes.
          let revision = UsageRevision(model: selectedSession?.model,
            lastMessageID: messages.last?.id, isRunning: generating || compacting)
          if measuredRevision?.model != revision.model { contextUsage = nil }
          if revision != measuredRevision, !busy {
            measuredRevision = revision
            // Don't delay a live stream for an estimate. A stats timeout is
            // independent of the chat connection and is not a send failure.
            if !revision.isRunning {
              let usage = try? await host.withClient { client, _ in try client.contextUsage(sessionId: id) }
              try Task.checkCancellation()
              guard ready, selectedSessionID == id else { return }
              if selectedSession?.model == revision.model, !generating, !compacting {
                contextUsage = usage
              } else {
                measuredRevision = nil
              }
            }
          }
          try await Task.sleep(nanoseconds: generating || compacting ? 220_000_000 : 1_200_000_000)
        }
      }
    } catch is CancellationError {
      // Switching sessions or reconnecting cancels the old watcher.
    } catch {
      guard !Task.isCancelled, selectedSessionID == id else { return }
      questions = []
      approvals = []
      queuedInputs = nil
      queueCapacity = nil
      contextUsage = nil
      self.error = Self.describe(error)
      ready = false
    }
  }

  private enum AgentCreationError: LocalizedError {
    case unavailable, questionUnavailable
    var errorDescription: String? {
      switch self {
      case .unavailable:
        return NSLocalizedString("Connect to the host and wait for the current operation before managing agents.", comment: "")
      case .questionUnavailable:
        return NSLocalizedString("This question is no longer available. Check the conversation for the current request.", comment: "")
      }
    }
  }

  static func describe(_ error: Error) -> String {
    if let localized = error as? LocalizedError, let description = localized.errorDescription {
      return description
    }
    return String(describing: error)
  }
}
