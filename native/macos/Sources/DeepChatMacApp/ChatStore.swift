import DeepChatHostProtocol
import Foundation

@MainActor
final class ChatStore: ObservableObject {
  @Published private(set) var sessions: [ChatSession] = []
  @Published private(set) var pinnedSessionIDs: Set<String>?
  @Published private(set) var workspaces: [WorkspaceCatalog.Entry]?
  @Published private(set) var workspaceError: String?
  @Published private(set) var workspaceListingSupported = false
  @Published private(set) var workspaceRemovalSupported = false
  @Published private(set) var draftWorkspaceChoice: NewChatWorkspace?
  @Published private(set) var agents: [ChatAgent] = []
  @Published private(set) var selectedAgentID: String?
  @Published var historyAgentID: String?
  @Published private(set) var providers: [ChatProvider] = []
  @Published private(set) var providerCatalog: [ChatCatalogProvider] = []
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
  @Published private var queueReorderSupported = false
  @Published private var queueSteerSupported = false
  @Published private var queueSteerTurnID: String?
  @Published private var queueMoveTurnID: String?
  @Published private var pendingQueueChanges: [String: PendingQueueChange] = [:]
  @Published private var unreadableQueueChanges: Set<String> = []
  @Published private(set) var checkingQueueChange = false
  private var queueRevision: UInt64 = 0
  @Published private var refreshingQueue = false
  @Published private var pendingQueueEdits: [String: PendingQueuedEdit] = [:]
  @Published private var unreadableQueueEdits: Set<String> = []
  @Published private(set) var checkingQueueEdit = false
  @Published private(set) var contextUsage: ChatContextUsage?
  @Published private(set) var currentSessionSettings: ChatSessionSettings?
  @Published private var compactions: [String: Compaction] = [:]
  private var toolRows: [AgentToolRow.ID: AgentToolRow] = [:]
  @Published private(set) var ready = false
  @Published private(set) var busy = false
  @Published private(set) var submitting = false
  @Published private(set) var checkingReceipt = false
  @Published private var pendingSubmissions: [String: PendingChatSubmission] = [:]
  @Published private var unreadableSubmissions: Set<String> = []
  @Published private var pendingReplacements: [String: PendingHistoryReplacement] = [:]
  @Published private var replacementStatuses: [String: ChatHistoryReplacement] = [:]
  @Published private var unreadableReplacements: Set<String> = []
  @Published private(set) var checkingReplacement = false
  @Published private(set) var memoryViewsSupported = false
  @Published private(set) var historyReplacementSupported = false
  @Published private var historyIsComplete = false
  @Published private(set) var loadingHistory = true
  @Published private(set) var generating = false
  @Published private(set) var watchVersion = 0
  @Published private(set) var failure: String?
  @Published private(set) var liveText: String?
  @Published var error: String?

  let host = LocalHost()
  let acp = ACPChatStore()
  private(set) var acpHistorySupported = false
  struct SessionScope: Hashable, Sendable {
    let id: String
    let generation: UInt64

    init(_ session: ChatSession) {
      id = session.id
      generation = session.generation ?? 0
    }

    // Missing on legacy hosts; generation zero is also the current host's default.
    var wireGeneration: UInt64? { generation == 0 ? nil : generation }
  }

  private var selectedScope: SessionScope? { selectedSession.map(SessionScope.init) }
  @Published private var historyScope: SessionScope?
  var historySessionID: String? { historyScope == selectedScope ? historyScope?.id : nil }
  private var pendingSends: [String: (baseline: UInt64, deadline: TimeInterval)] = [:]
  @Published private var cursor: UInt64 = 0
  private var sessionRefreshRevision: UInt64 = 0
  private var appliedSessionRefresh: UInt64 = 0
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
    acp.disconnect()
    acpHistorySupported = false
    workspaceListingSupported = false
    workspaceRemovalSupported = false
    memoryViewsSupported = false
    historyReplacementSupported = false
    queueReorderSupported = false
    queueSteerSupported = false
    generating = false
    liveText = nil
    pendingSends.removeAll()
    questions = []
    approvals = []
    queuedInputs = nil
    queueCapacity = nil
    queueReceiptsSupported = false
    queueEditingSupported = false
    queueMoveTurnID = nil
    queueSteerTurnID = nil
    contextUsage = nil
    currentSessionSettings = nil
    providerCatalog = []
    error = AppPreferences.localized("The DeepChat host stopped. Reconnect to continue.", zh: "DeepChat 本地宿主已停止，请重新连接以继续。")
  }

  var selectedSession: ChatSession? { sessions.first { $0.id == selectedSessionID } }

  private func scope(for id: String) -> SessionScope? {
    sessions.first { $0.id == id }.map(SessionScope.init)
  }

  private func isCurrent(_ scope: SessionScope) -> Bool { self.scope(for: scope.id) == scope }

  private func isWatching(_ scope: SessionScope) -> Bool {
    ready && selectedScope == scope && historyScope == scope
  }

  private func replaceSessions(_ values: [ChatSession]) {
    let previousSelection = selectedScope
    let previous = Dictionary(sessions.map { ($0.id, SessionScope($0)) }, uniquingKeysWith: { first, _ in first })
    sessions = values
    for session in values where previous[session.id] != SessionScope(session) {
      pendingSends[session.id] = nil
      compactions[session.id] = nil
    }
    if previousSelection != selectedScope {
      invalidateHistory()
      watchVersion += 1
    }
  }

  /// Refresh the public identity and reopen history when the selected generation changes.
  /// Never uses a failed mutation as a reason to repeat that mutation.
  func refreshSessions() async throws {
    sessionRefreshRevision &+= 1
    let revision = sessionRefreshRevision
    let refreshed = try await host.withClient { client, _ in try client.sessions() }
    try Task.checkCancellation()
    guard revision > appliedSessionRefresh, ready else { return }
    appliedSessionRefresh = revision
    replaceSessions(refreshed)
    if selectedSessionID != nil, selectedSession == nil {
      selectedSessionID = visibleSessions.first(where: { !$0.isArchived })?.id
    }
  }

  private func invalidateHistory() {
    historyScope = nil
    historyIsComplete = false
    loadingHistory = selectedSessionID != nil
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
    queueMoveTurnID = nil
    queueSteerTurnID = nil
    contextUsage = nil
    currentSessionSettings = nil
    cursor = 0
    failure = nil
    liveText = nil
    generating = false
  }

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
    do {
      draftWorkspaceChoice = try id.flatMap {
        try NewAgentDrafts(profile: LocalHost.profileURL()).readWorkspaceChoice(for: $0)
      }
    } catch { draftWorkspaceChoice = .unavailable }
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
      self.error = AppPreferences.localized("Conversation pins could not be saved.", zh: "无法保存置顶对话状态。")
    }
  }

  @discardableResult
  func registerWorkspace(_ url: URL) -> WorkspaceCatalog.Entry? {
    guard ready, !busy, workspaces != nil else { return nil }
    do {
      let result = try workspaceCatalog().register(url)
      workspaces = result.entries
      workspaceError = nil
      return result.entry
    } catch {
      workspaceError = Self.workspaceFailure(error)
      return nil
    }
  }

  var newChatWorkspace: NewChatWorkspace {
    draftWorkspaceChoice ?? .preferred(in: workspaces)
  }

  struct WorkspaceListingChoice: Equatable {
    let agentID: String
    let workspace: NewChatWorkspace
    let path: String
    let identity: ChatWorkspaceListingIdentity
  }

  func workspaceListingChoice() throws -> WorkspaceListingChoice {
    guard ready, workspaceListingSupported, selectedSessionID == nil, let agentID = selectedAgentID,
      let choice = draftWorkspaceChoice, let checked = try choice.checkedDirectory(in: workspaces, isRecent: isRecentWorkspace)
    else { throw WorkspaceCatalog.CatalogError.missing }
    return WorkspaceListingChoice(agentID: agentID, workspace: choice, path: checked.canonicalPath, identity: checked.listingIdentity)
  }

  func directory(for workspace: NewChatWorkspace) throws -> URL? {
    try workspace.directory(in: workspaces, isRecent: isRecentWorkspace)
  }

  private func isRecentWorkspace(_ path: String) -> Bool {
    sessions.contains { !$0.isArchived && $0.projectPath?.utf8.elementsEqual(path.utf8) == true }
  }

  @discardableResult
  func chooseWorkspaceForDraft(_ choice: NewChatWorkspace?) -> Bool {
    guard ready, !busy, let id = selectedAgentID else { return false }
    do {
      _ = try directory(for: choice ?? .preferred(in: workspaces))
      try saveWorkspaceChoice(choice, for: id)
      return true
    } catch {
      self.error = Self.describe(error)
      return false
    }
  }

  private func saveWorkspaceChoice(_ choice: NewChatWorkspace?, for agentID: String) throws {
    try NewAgentDrafts(profile: LocalHost.profileURL()).writeWorkspaceChoice(choice, for: agentID)
    if selectedAgentID == agentID { draftWorkspaceChoice = choice }
  }

  func setDefaultWorkspace(_ id: UUID?) {
    updateWorkspaces { try $0.setDefault(id) }
  }

  func moveWorkspace(_ id: UUID, up: Bool) {
    updateWorkspaces { try $0.moveActive(id, up: up) }
  }

  func setWorkspaceArchived(_ archived: Bool, id: UUID) {
    updateWorkspaces { try $0.setArchived(archived, id: id) }
  }

  func forgetWorkspace(_ id: UUID) {
    updateWorkspaces { try $0.remove(id: id) }
  }

  func removeWorkspaceProject(_ entry: WorkspaceCatalog.Entry) async {
    guard ready, !busy, workspaceRemovalSupported, workspaces?.contains(where: { $0.id == entry.id }) == true else { return }
    busy = true
    defer { busy = false }
    do {
      do {
        try await host.withClient { client, _ in try client.removeWorkspaceProject(id: entry.id, path: entry.path) }
      } catch {
        let removed = try await host.withClient { client, _ in try client.removedWorkspaceProjects(ids: [entry.id]) }
        guard removed.contains(entry.id) else { throw error }
      }
      workspaces = try workspaceCatalog().applyProjectRemovals([entry.id])
      try await refreshSessions()
      workspaceError = nil
    } catch { workspaceError = Self.describe(error) }
  }

  private func updateWorkspaces(_ update: (WorkspaceCatalog) throws -> [WorkspaceCatalog.Entry]) {
    guard ready, !busy, workspaces != nil else { return }
    do {
      workspaces = try update(workspaceCatalog())
      workspaceError = nil
    } catch { workspaceError = Self.workspaceFailure(error) }
  }

  private static func workspaceFailure(_ error: Error) -> String {
    (error as? WorkspaceCatalog.CatalogError)?.errorDescription
      ?? AppPreferences.localized("The saved workspace list is unavailable.", zh: "已保存的工作区列表不可用。")
  }

  private func workspaceCatalog() throws -> WorkspaceCatalog {
    WorkspaceCatalog(files: NewAgentDrafts(profile: try LocalHost.profileURL()))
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

  var submissionFromEarlierGeneration: Bool {
    guard let scope = selectedScope, let intent = pendingSubmissions[scope.id] else { return false }
    return !intent.belongs(to: scope.wireGeneration)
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
    guard ready, !busy, !hasUnconfirmedSubmission, !hasSavedHistoryReplacement, !loadingHistory, !generating, !compacting,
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
    ready && !busy && !hasUnconfirmedSubmission && !hasSavedHistoryReplacement && !loadingHistory && generating && !compacting
      && questions.isEmpty && approvals.isEmpty && !draftIsTooLong && !draftIsCompaction && !draftIsSkillCommand
      && selectedSession?.isArchived == false
      && historySessionID == selectedSessionID && queuedInputs != nil && draftAttachment == nil
      && (queueCapacity.map { (queuedInputs?.count ?? 0) < $0 } ?? true)
      && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  func queueText(_ session: ChatSession) async {
    let scope = SessionScope(session)
    guard canQueueText, selectedScope == scope else { return }
    let id = scope.id
    let text = draft
    busy = true
    error = nil
    defer { busy = false }
    if queueReceiptsSupported {
      await submitTrackedText(text, scope: scope, baseline: nil)
      return
    }
    do {
      try await host.withClient { client, _ in
        try client.queueText(sessionId: id, text: text, generation: scope.wireGeneration)
      }
      guard isCurrent(scope) else { return }
      if (drafts[id] ?? "") == text { saveDraft("", for: id) }
    } catch {
      // Legacy hosts have no receipt. Keep the draft and let the watch refresh.
      self.error = Self.describe(error)
    }
  }

  var pendingQueueEdit: PendingQueuedEdit? { selectedSessionID.flatMap { pendingQueueEdits[$0] } }
  var queueEditUnavailable: Bool { selectedSessionID.map { unreadableQueueEdits.contains($0) } ?? false }
  var queueEditConflicted: Bool { pendingQueueEdit?.conflicted == true }
  var queueEditFromEarlierGeneration: Bool {
    guard let edit = pendingQueueEdit else { return false }
    return !edit.belongs(to: selectedScope?.wireGeneration)
  }
  var canCheckQueuedEdit: Bool {
    queueEditingSupported && pendingQueueEdit != nil && !queueEditConflicted && !queueEditFromEarlierGeneration
  }

  var canChangeQueuedInputs: Bool {
    ready && !busy && !loadingHistory && !compacting && selectedSession?.isArchived == false
      && historySessionID == selectedSessionID && pendingQueueEdit == nil && !queueEditUnavailable
      && !hasSavedQueueChange && !refreshingQueue
  }

  var editableQueuedInputID: String? {
    guard canChangeQueuedInputs, generating, queueEditingSupported, let input = queuedInputs?.last,
      input.isRemovable, input.isEditable == true, PendingQueuedEdit.canEdit(to: input.text) else { return nil }
    return input.id
  }

  func editQueuedInput(_ inputID: String, text: String, session: ChatSession) async -> Bool {
    let scope = SessionScope(session)
    let sessionID = scope.id
    guard selectedScope == scope, editableQueuedInputID == inputID, let old = queuedInputs?.last,
      !old.text.utf8.elementsEqual(text.utf8) else { return false }
    let edit = PendingQueuedEdit(operationID: UUID(), inputID: inputID, text: text,
      generation: scope.wireGeneration)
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
        try client.editQueuedText(sessionId: sessionID, inputId: inputID, text: text,
          operationID: edit.operationID, generation: scope.wireGeneration)
      }
      guard isCurrent(scope), pendingQueueEdits[sessionID] == edit else { return true }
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

  func checkQueuedEdit(_ session: ChatSession) async {
    await checkQueuedEdit(scope: SessionScope(session))
  }

  private func checkQueuedEdit(scope: SessionScope) async {
    let sessionID = scope.id
    guard !busy, !checkingQueueEdit, isWatching(scope), canCheckQueuedEdit,
      let edit = pendingQueueEdits[sessionID], edit.belongs(to: scope.wireGeneration)
    else { return }
    checkingQueueEdit = true
    defer { checkingQueueEdit = false }
    do {
      let status = try await host.withClient { client, _ in
        try client.queuedEditStatus(sessionId: sessionID, inputId: edit.inputID,
          operationID: edit.operationID, generation: scope.wireGeneration)
      }
      guard !Task.isCancelled, isCurrent(scope) else { return }
      if status == .applied, pendingQueueEdits[sessionID] == edit { try removePendingQueueEdit(sessionID) }
    } catch {
      if isWatching(scope) && !Task.isCancelled { self.error = Self.describe(error) }
    }
  }

  func discardQueuedEdit(_ session: ChatSession) {
    let scope = SessionScope(session)
    guard ready, !busy, !checkingQueueEdit, selectedScope == scope,
      pendingQueueEdit != nil || queueEditUnavailable else { return }
    do { try removePendingQueueEdit(scope.id) }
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

  var pendingQueueChange: PendingQueueChange? { selectedSessionID.flatMap { pendingQueueChanges[$0] } }
  var hasSavedQueueChange: Bool {
    pendingQueueChange != nil || selectedSessionID.map(unreadableQueueChanges.contains) == true
  }
  var canCheckQueueChange: Bool {
    guard let pendingQueueChange, pendingQueueChange.generation == selectedScope?.generation else { return false }
    switch pendingQueueChange.change {
    case .move: return queueReorderSupported
    case .steer: return queueSteerSupported
    }
  }
  var movableQueueTurnID: String? {
    canChangeQueuedInputs && historyIsComplete && queueReorderSupported && generating ? queueMoveTurnID : nil
  }

  var steerableQueueTurnID: String? {
    canChangeQueuedInputs && historyIsComplete && queueSteerSupported && generating ? queueSteerTurnID : nil
  }

  func changeQueuedText(_ change: PendingQueueChange.Change, session: ChatSession) async {
    let scope = SessionScope(session)
    guard isWatching(scope), let rows = queuedInputs else { return }
    switch change {
    case .move(let move):
      let suffix = rows.suffix(move.expectedSuffix.count)
      guard movableQueueTurnID == move.turnId, suffix.allSatisfy(\.isRemovable),
        suffix.map(\.id) == move.expectedSuffix else { return }
    case .steer(let target):
      guard steerableQueueTurnID == target.turnId,
        rows.contains(where: { $0.id == target.inputId && $0.isRemovable && $0.isSteerable == true }) else { return }
    }
    busy = true
    error = nil
    defer { busy = false }
    let intent = PendingQueueChange(sessionID: scope.id, generation: scope.generation, operationID: UUID(), change: change)
    do {
      try intent.save(in: NewAgentDrafts(profile: LocalHost.profileURL()))
      pendingQueueChanges[scope.id] = intent
    } catch {
      loadQueueChange(scope.id)
      self.error = Self.describe(error)
      return
    }
    do {
      let accepted = try await host.withClient { client, _ in try intent.submit(using: client) }
      guard isCurrent(scope), pendingQueueChanges[scope.id] == intent else { return }
      if isWatching(scope) {
        invalidateQueueActions()
        if !accepted {
          switch change {
          case .move: self.error = AppPreferences.localized("The queue changed before the move. Check the updated order.", zh: "移动前队列已变更，请查看最新顺序。")
          case .steer: self.error = AppPreferences.localized("The message could no longer be inserted into that turn.", zh: "该消息已无法插入当前轮次。")
          }
        }
      }
      try removePendingQueueChange(scope.id)
    } catch is ChatQueuedMoveOutcomeUnknown, is ChatQueuedSteerOutcomeUnknown {
      // The saved request already shows its own recovery controls.
    } catch {
      if isWatching(scope) { self.error = Self.describe(error) }
    }
  }

  func checkQueueChange(_ session: ChatSession) async {
    let scope = SessionScope(session)
    guard !busy, !checkingQueueChange, isWatching(scope), canCheckQueueChange, let intent = pendingQueueChange else { return }
    checkingQueueChange = true
    defer { checkingQueueChange = false }
    do {
      let confirmed = try await host.withClient { client, _ in try intent.isConfirmed(by: client) }
      guard !Task.isCancelled, isCurrent(scope), pendingQueueChanges[scope.id] == intent else { return }
      if confirmed {
        if isWatching(scope) { invalidateQueueActions() }
        try removePendingQueueChange(scope.id)
      }
    } catch {
      if !Task.isCancelled && isWatching(scope) { self.error = Self.describe(error) }
    }
  }

  private func invalidateQueueActions() {
    queueRevision &+= 1
    refreshingQueue = true
    queueMoveTurnID = nil
    queueSteerTurnID = nil
  }

  func discardQueueChange(_ session: ChatSession) {
    guard ready, !busy, !checkingQueueChange, selectedScope == SessionScope(session), hasSavedQueueChange else { return }
    do {
      try removePendingQueueChange(session.id)
      invalidateQueueActions()
    }
    catch { self.error = Self.describe(error) }
  }

  private func loadQueueChange(_ id: String) {
    guard pendingQueueChanges[id] == nil else { return }
    do {
      pendingQueueChanges[id] = try PendingQueueChange.read(from: NewAgentDrafts(profile: LocalHost.profileURL()), sessionID: id)
      unreadableQueueChanges.remove(id)
    } catch { unreadableQueueChanges.insert(id) }
  }

  private func removePendingQueueChange(_ id: String) throws {
    try NewAgentDrafts(profile: LocalHost.profileURL()).write("", for: .queueChange(id))
    pendingQueueChanges[id] = nil
    unreadableQueueChanges.remove(id)
  }

  func removeQueuedInput(_ inputID: String, session: ChatSession) async {
    let scope = SessionScope(session)
    let sessionID = scope.id
    guard selectedScope == scope, canChangeQueuedInputs,
      queuedInputs?.contains(where: { $0.id == inputID && $0.isRemovable }) == true
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in
        try client.removeQueuedInput(sessionId: sessionID, inputId: inputID, generation: scope.wireGeneration)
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
      let capabilities = try await host.start()
      let (agents, sessions, providers) = try await host.withClient { client, _ in
        (try client.agents(), try client.sessions(), try client.providers())
      }
      self.agents = agents
      appliedSessionRefresh = sessionRefreshRevision
      replaceSessions(sessions)
      self.providers = providers
      do {
        pinnedSessionIDs = try NewAgentDrafts(profile: LocalHost.profileURL()).readSidebarPins()
      } catch {
        pinnedSessionIDs = nil
        self.error = AppPreferences.localized("Conversation pins could not be restored.", zh: "无法恢复置顶对话状态。")
      }
      do {
        let catalog = try workspaceCatalog()
        let entries = try catalog.load()
        if capabilities.contains("chat_workspace_projects"), !entries.isEmpty {
          let ids = entries.map(\.id)
          let removed = try await host.withClient { client, _ in try client.removedWorkspaceProjects(ids: ids) }
          workspaces = removed.isEmpty ? entries : try catalog.applyProjectRemovals(removed)
        } else { workspaces = entries }
        workspaceError = nil
      } catch {
        workspaces = nil
        workspaceError = Self.workspaceFailure(error)
      }
      if let historyAgentID,
        !historyAgentID.hasPrefix("acp-agent:"),
        !agents.contains(where: { $0.id == historyAgentID && $0.isEnabled })
      {
        self.historyAgentID = nil
      }
      if selectedAgent == nil {
        setSelectedAgent(agents.first(where: { $0.isDefault && $0.isEnabled })?.id
          ?? agents.first(where: \.isEnabled)?.id)
      }
      if selectedSession == nil, watchVersion == 0 || selectedSessionID != nil {
        selectedSessionID = visibleSessions.first(where: { !$0.isArchived })?.id
      }
      acpHistorySupported = capabilities.contains("acp_history")
      workspaceRemovalSupported = capabilities.contains("chat_workspace_projects")
      workspaceListingSupported = HostProtocol.supportsWorkspaceListing(capabilities)
      memoryViewsSupported = HostProtocol.supportsMemoryViews(capabilities)
      historyReplacementSupported = capabilities.contains("chat_history_replacement")
      queueReorderSupported = HostProtocol.supportsQueueReordering(capabilities)
      queueSteerSupported = HostProtocol.supportsQueueSteering(capabilities)
      ready = true
      watchVersion += 1
      await acp.configure(self)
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

  func createSession(provider: ChatProvider, agentID: String, workspace: NewChatWorkspace,
    allowsQuestions: Bool = false, workspaceListing: WorkspaceListingChoice? = nil
  ) async {
    let text = newChatDraft
    let attachment = newChatAttachment
    guard ready, !busy, selectedSessionID == nil, selectedAgentID == agentID, newChatWorkspace == workspace,
      providers.contains(provider),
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
      let path: String?
      if let workspaceListing {
        guard try workspaceListingChoice() == workspaceListing else { throw WorkspaceCatalog.CatalogError.changed }
        path = workspaceListing.path
      } else {
        path = try directory(for: workspace)?.path
      }
      let hadWorkspaceChoice = draftWorkspaceChoice != nil
      let useAgentTools = workspaceListing == nil
      let effectiveAllowsQuestions = allowsQuestions || useAgentTools
      let created = try await host.withClient { client, privateDirectory in
        try client.createSession(cwd: path ?? privateDirectory, model: model,
          agentId: agent.id, allowsQuestions: effectiveAllowsQuestions,
          enableAgentTools: useAgentTools, workspaceListing: workspaceListing?.identity)
      }
      let initialSnippet = Self.fallbackTitle(from: text)
      let session: ChatSession
      if created.title == "New Chat", let initialSnippet {
        session = ChatSession(
          id: created.id, title: initialSnippet, cwd: created.cwd,
          projectDetached: created.projectDetached, isArchived: created.isArchived,
          model: created.model, agentId: created.agentId,
          allowsQuestions: created.allowsQuestions, generation: created.generation
        )
      } else {
        session = created
      }
      appliedSessionRefresh = sessionRefreshRevision
      sessions.insert(session, at: 0)
      let scope = SessionScope(session)
      defer {
        if hadWorkspaceChoice, newChatDrafts[agent.id]?.isEmpty == true, newChatAttachments[agent.id] == nil {
          do { try saveWorkspaceChoice(nil, for: agent.id) }
          catch { self.error = Self.describe(error) }
        }
        if selectedSessionID == nil { selectSession(session) }
      }
      if attachment == nil {
        await submitTrackedText(text, scope: scope, baseline: 0, movingDraftFrom: agent.id)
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
          document: attachment?.document, skill: attachment?.skill, generation: scope.wireGeneration)
      }
      guard isCurrent(scope) else { return }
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

  func forkDraft(_ session: ChatSession, messageID: String, retry: Bool, expectedHead: UInt64) async {
    let scope = SessionScope(session)
    let sessionID = scope.id
    let role = retry ? "assistant" : "user"
    guard selectedScope == scope else { return }
    guard forkHead == expectedHead,
      messages.contains(where: { $0.id == messageID && $0.role == role })
    else {
      error = AppPreferences.localized("The conversation has changed. Open the action again using the latest history.", zh: "对话内容已变更，请基于最新历史重新操作。")
      return
    }
    busy = true
    error = nil
    defer { busy = false }
    do {
      let fork = try await host.withClient { client, _ in
        if retry {
          return try client.forkForRetry(sessionId: sessionID, assistantMessageId: messageID,
            expectedHead: expectedHead, generation: scope.wireGeneration)
        }
        return try client.forkForResend(sessionId: sessionID, messageId: messageID,
          expectedHead: expectedHead, generation: scope.wireGeneration)
      }
      appliedSessionRefresh = sessionRefreshRevision
      sessions.removeAll { $0.id == fork.session.id }
      sessions.insert(fork.session, at: 0)
      saveDraft(fork.text, for: fork.session.id)
      if selectedScope == scope { selectSession(fork.session) }
      if !fork.modelPreserved {
        error = AppPreferences.localized("The chat was created, but its model could not be confirmed. Check the model before sending.", zh: "新对话已创建，但未能确认其模型，请在发送前检查模型。")
      }
    } catch {
      // Fork creation is not idempotent; refresh if its acknowledgment was lost, never retry it.
      try? await refreshSessions()
      self.error = Self.describe(error)
    }
  }

  func branchFromReply(_ session: ChatSession, messageID: String, expectedHead: UInt64) async {
    let scope = SessionScope(session)
    let sessionID = scope.id
    guard selectedScope == scope else { return }
    guard forkHead == expectedHead,
      messages.contains(where: { $0.id == messageID && $0.role == "assistant" && $0.canBranchFromReply == true })
    else {
      error = AppPreferences.localized("The conversation has changed. Open the action again using the latest history.", zh: "对话内容已变更，请基于最新历史重新操作。")
      return
    }
    busy = true
    error = nil
    defer { busy = false }
    do {
      let branch = try await host.withClient { client, _ in
        try client.branchFromReply(sessionId: sessionID, assistantMessageId: messageID,
          expectedHead: expectedHead, generation: scope.wireGeneration)
      }
      appliedSessionRefresh = sessionRefreshRevision
      sessions.removeAll { $0.id == branch.session.id }
      sessions.insert(branch.session, at: 0)
      if selectedScope == scope { selectSession(branch.session) }
      if !branch.modelPreserved {
        error = AppPreferences.localized("The chat was created, but its model could not be confirmed. Check the model before sending.", zh: "新对话已创建，但未能确认其模型，请在发送前检查模型。")
      }
    } catch {
      // A lost acknowledgment may leave a new chat. Refresh, but never replay the action.
      try? await refreshSessions()
      self.error = Self.describe(error)
    }
  }

  var pendingHistoryReplacement: PendingHistoryReplacement? {
    selectedSessionID.flatMap { pendingReplacements[$0] }
  }

  var historyReplacementStatus: ChatHistoryReplacement? {
    selectedSessionID.flatMap { replacementStatuses[$0] }
  }

  var historyReplacementUnavailable: Bool {
    selectedSessionID.map { unreadableReplacements.contains($0) } ?? false
  }

  var hasSavedHistoryReplacement: Bool { pendingHistoryReplacement != nil || historyReplacementUnavailable }

  var historyReplacementHead: UInt64? {
    guard historyReplacementSupported, canForkForResend, replacementIsIdle,
      !hasSavedHistoryReplacement, !checkingReplacement else { return nil }
    return cursor
  }

  private var replacementIsIdle: Bool {
    ready && !busy && !submitting && !loadingHistory && historyIsComplete && !generating && !compacting
      && queuedInputs?.isEmpty == true && questions.isEmpty && approvals.isEmpty
      && !hasUnconfirmedSubmission && pendingQueueEdit == nil && !queueEditUnavailable && !hasSavedQueueChange
      && selectedSession?.isArchived == false && historySessionID == selectedSessionID
  }

  func historyReplacementSource(for message: ChatMessage, session: ChatSession) -> PendingHistoryReplacement.Source? {
    guard selectedScope == SessionScope(session), let head = historyReplacementHead,
      messages.contains(message), PendingHistoryReplacement.Source.permits(message)
    else { return nil }
    return .init(sessionID: session.id, generation: session.generation ?? 0, head: head,
      messageID: message.id, retry: message.role == "assistant")
  }

  func canPublishHistoryReplacement(_ source: PendingHistoryReplacement.Source) -> Bool {
    guard let session = selectedSession, source.matches(session, head: cursor),
      let message = messages.first(where: { $0.id == source.messageID }) else { return false }
    return historyReplacementSource(for: message, session: session) == source
  }

  /// One-step inline edit / regenerate: atomically replaces history at `source`
  /// and immediately submits the edited or retried turn without leaving an intermediate banner.
  func replaceAndSendHistory(_ source: PendingHistoryReplacement.Source, text: String?) async {
    guard canPublishHistoryReplacement(source) else {
      error = Self.describe(AgentCreationError.conversationChanged)
      return
    }
    let sessionID = source.sessionID
    let targetIndex = messages.firstIndex(where: { $0.id == source.messageID })
    let baseline: UInt64 = {
      guard let idx = targetIndex else { return 0 }
      if source.retry {
        return messages[..<idx].last(where: { $0.role == "user" })?.sequence ?? 0
      }
      return messages[idx].sequence
    }()
    let pending = PendingHistoryReplacement(operationID: UUID(), source: source, text: text)
    busy = true
    submitting = true
    error = nil
    failure = nil
    defer {
      submitting = false
      busy = false
    }
    do { try saveHistoryReplacement(pending) }
    catch { self.error = Self.describe(error); return }

    let publishedStatus: ChatHistoryReplacement
    do {
      let status = try await host.withClient { client, _ in
        try client.replaceHistory(
          sessionId: sessionID,
          operationID: pending.operationID,
          expectedHead: source.head,
          messageId: source.messageID,
          text: text,
          generation: source.generation
        )
      }
      if status.status != .published {
        try? applyHistoryReplacementStatus(status, to: pending)
        try? await refreshSessions()
        return
      }
      replacementStatuses[sessionID] = status
      publishedStatus = status
    } catch let hostError as HostLauncherError {
      // Explicit host rejection before publication: keep the conversation clean and unlocked.
      try? removeHistoryReplacement(sessionID)
      self.error = Self.describe(hostError)
      try? await refreshSessions()
      return
    } catch {
      try? await refreshSessions()
      if let checked = try? await host.withClient({ client, _ in
        try client.historyReplacementStatus(sessionId: sessionID, operationID: pending.operationID)
      }) {
        try? applyHistoryReplacementStatus(checked, to: pending)
      }
      if pendingReplacements[sessionID] != nil {
        self.error = AppPreferences.localized(
          "Could not finish editing this message. Retry or dismiss below.",
          zh: "未能完成编辑操作，可在下方重试或关闭。"
        )
      }
      return
    }

    guard let newGeneration = publishedStatus.generation else {
      try? await refreshSessions()
      return
    }

    var submitted = pending
    submitted.markSendAttempted()
    do { try saveHistoryReplacement(submitted) }
    catch {
      self.error = Self.describe(error)
      try? await refreshSessions()
      return
    }
    let submittedOpID = submitted.operationID
    let submittedText = submitted.text

    do {
      try await host.withClient { client, _ in
        try client.submitHistoryReplacement(
          sessionId: sessionID,
          operationID: submittedOpID,
          text: submittedText,
          generation: newGeneration
        )
      }
    } catch {
      // Verify durable host state immediately so synchronous rejections never trap the user.
      if let checked = try? await host.withClient({ client, _ in
        try client.historyReplacementStatus(sessionId: sessionID, operationID: submittedOpID)
      }) {
        if checked.submissionReceipt != nil {
          try? removeHistoryReplacement(sessionID)
          recordAcceptedSend(sessionID, baseline: baseline)
          try? await refreshSessions()
          return
        }
        try? applyHistoryReplacementStatus(checked, to: submitted)
      }
      if let hostError = error as? HostLauncherError {
        self.error = Self.describe(hostError)
      } else {
        self.error = AppPreferences.localized(
          "Could not send the edited message. You can retry or move it to the input box.",
          zh: "未能发出编辑后的消息，你可以重试发送或移至输入框。"
        )
      }
      try? await refreshSessions()
      return
    }

    try? removeHistoryReplacement(sessionID)
    recordAcceptedSend(sessionID, baseline: baseline)
    try? await refreshSessions()
  }

  func publishHistoryReplacement(_ source: PendingHistoryReplacement.Source, text: String?) async {
    await replaceAndSendHistory(source, text: text)
  }

  var canSendHistoryReplacement: Bool {
    guard historyReplacementSupported, replacementIsIdle, !checkingReplacement,
      let pending = pendingHistoryReplacement, !pending.sendAttempted,
      let status = historyReplacementStatus, pending.accepts(status), status.status == .published,
      status.generation == selectedScope?.generation, status.submissionReceipt == nil
    else { return false }
    return true
  }

  func sendHistoryReplacement(_ sessionID: String, operationID: UUID) async {
    guard canSendHistoryReplacement, let scope = selectedScope, scope.id == sessionID,
      var pending = pendingHistoryReplacement, pending.operationID == operationID
    else { return }
    busy = true
    submitting = true
    error = nil
    failure = nil
    defer { submitting = false; busy = false }
    let baseline = cursor
    pending.markSendAttempted()
    do { try saveHistoryReplacement(pending) }
    catch { self.error = Self.describe(error); return }
    let submitted = pending
    do {
      try await host.withClient { client, _ in
        try client.submitHistoryReplacement(sessionId: sessionID, operationID: submitted.operationID,
          text: submitted.text, generation: scope.generation)
      }
    } catch {
      if let checked = try? await host.withClient({ client, _ in
        try client.historyReplacementStatus(sessionId: sessionID, operationID: submitted.operationID)
      }) {
        if checked.submissionReceipt != nil {
          try? removeHistoryReplacement(sessionID)
          if isCurrent(scope) { recordAcceptedSend(sessionID, baseline: baseline) }
          return
        }
        try? applyHistoryReplacementStatus(checked, to: pending)
      } else if error is HostLauncherError {
        pending = PendingHistoryReplacement(operationID: pending.operationID, source: pending.source, text: pending.text)
        try? saveHistoryReplacement(pending)
      }
      self.error = (error as? HostLauncherError).map(Self.describe) ?? AppPreferences.localized(
        "Could not send the edited message. You can retry or move it to the input box.",
        zh: "未能发出编辑后的消息，你可以重试发送或移至输入框。"
      )
      return
    }
    // The host only acknowledges after the input is durable.
    if isCurrent(scope) { recordAcceptedSend(sessionID, baseline: baseline) }
    do { try removeHistoryReplacement(sessionID) }
    catch {
      self.error = AppPreferences.localized("The replacement message was accepted, but its saved copy could not be cleared.", zh: "替换消息已被接收，但本地暂存副本未能清理。")
    }
  }

  func recheckHistoryReplacement(_ sessionID: String, showErrors: Bool = true) async {
    guard ready, historyReplacementSupported, !busy, !checkingReplacement, selectedSessionID == sessionID,
      let pending = pendingReplacements[sessionID] else { return }
    checkingReplacement = true
    if showErrors { error = nil }
    defer { checkingReplacement = false }
    do {
      let status = try await host.withClient { client, _ in
        try client.historyReplacementStatus(sessionId: sessionID, operationID: pending.operationID)
      }
      try Task.checkCancellation()
      try applyHistoryReplacementStatus(status, to: pending)
      if let generation = status.generation, generation != scope(for: sessionID)?.generation {
        try await refreshSessions()
      }
    } catch is CancellationError {
      // A new watch may own the selected generation now.
    } catch {
      if showErrors { self.error = Self.describe(error) }
    }
  }

  func discardHistoryReplacement(sessionID: String, operationID: UUID?) {
    guard !busy, !checkingReplacement, selectedSessionID == sessionID,
      pendingReplacements[sessionID]?.operationID == operationID, hasSavedHistoryReplacement
    else { return }
    do { try removeHistoryReplacement(sessionID); error = nil }
    catch { self.error = Self.describe(error) }
  }

  func moveHistoryReplacementToDraft(sessionID: String, operationID: UUID?) {
    guard !busy, !checkingReplacement, selectedSessionID == sessionID,
      pendingReplacements[sessionID]?.operationID == operationID
    else { return }
    let text = pendingReplacements[sessionID]?.text
    do {
      try removeHistoryReplacement(sessionID)
      error = nil
      if let text, !text.isEmpty {
        saveDraft(text, for: sessionID)
      }
    } catch {
      self.error = Self.describe(error)
    }
  }

  private func loadHistoryReplacement(_ id: String) {
    do {
      let pending = try PendingHistoryReplacement.read(from: NewAgentDrafts(profile: LocalHost.profileURL()), sessionID: id)
      if pendingReplacements[id]?.operationID != pending?.operationID { replacementStatuses[id] = nil }
      pendingReplacements[id] = pending
      unreadableReplacements.remove(id)
    } catch {
      pendingReplacements[id] = nil
      replacementStatuses[id] = nil
      unreadableReplacements.insert(id)
    }
  }

  private func saveHistoryReplacement(_ pending: PendingHistoryReplacement) throws {
    do {
      try pending.write(to: NewAgentDrafts(profile: LocalHost.profileURL()))
      pendingReplacements[pending.source.sessionID] = pending
    } catch {
      // A failed filesystem write can still rename the journal. Use the file's
      // conservatively recovered state, and do not make the RPC.
      loadHistoryReplacement(pending.source.sessionID)
      throw error
    }
  }

  private func applyHistoryReplacementStatus(_ status: ChatHistoryReplacement, to pending: PendingHistoryReplacement) throws {
    let id = pending.source.sessionID
    guard pendingReplacements[id] == pending else { return }
    guard pending.accepts(status) else { throw AgentCreationError.conversationChanged }
    replacementStatuses[id] = status
    if status.submissionReceipt != nil {
      try removeHistoryReplacement(id)
      return
    }
    if status.status == .abandoned {
      try removeHistoryReplacement(id)
      return
    }
    let currentGen = scope(for: id)?.generation
    // Auto-clear superseded or already-settled replacement trackers so stale banners never stick across restarts.
    if status.status == .published, let publishedGen = status.generation, let currentGen, currentGen > publishedGen {
      try removeHistoryReplacement(id)
      return
    }
    if status.status == .unknown, let currentGen, currentGen > pending.source.generation {
      try removeHistoryReplacement(id)
      return
    }
    if status.status == .unknown, !pending.sendAttempted, historySessionID == id, cursor > pending.source.head {
      try removeHistoryReplacement(id)
      return
    }
    // If the host confirms submission was never claimed (e.g. rejected before dispatch),
    // unlock sendAttempted so the user can cleanly retry or dismiss instead of being trapped.
    if status.status == .published, status.submissionStarted == false, pending.sendAttempted {
      let unlocked = PendingHistoryReplacement(
        operationID: pending.operationID,
        source: pending.source,
        text: pending.text
      )
      try saveHistoryReplacement(unlocked)
      return
    }
    if status.status == .published, pending.sendAttempted,
      status.generation == currentGen, historySessionID == id,
      messages.contains(where: {
        $0.id == pending.source.messageID && $0.role == "user"
          && (pending.text == nil || $0.text == pending.text)
      })
    {
      try removeHistoryReplacement(id)
    }
  }

  private func removeHistoryReplacement(_ id: String) throws {
    try NewAgentDrafts(profile: LocalHost.profileURL()).write("", for: .historyReplacement(id))
    pendingReplacements[id] = nil
    replacementStatuses[id] = nil
    unreadableReplacements.remove(id)
  }

  func renameSession(_ session: ChatSession, title: String) async throws {
    try await updateSession(session) { try $0.renameSession(sessionId: session.id, title: title, generation: $1) }
  }

  func setSessionArchived(_ session: ChatSession, archived: Bool) async throws {
    try await updateSession(session) { try $0.setSessionArchived(sessionId: session.id, archived: archived, generation: $1) }
  }

  func setSessionModel(_ session: ChatSession, model: ChatModel) async throws {
    try await updateSession(session) { try $0.setSessionModel(sessionId: session.id, model: model, generation: $1) }
    if let updated = sessions.first(where: { $0.id == session.id }), selectedSessionID == session.id {
      _ = await loadSessionSettings(updated)
    }
  }

  func deleteSession(_ session: ChatSession) async throws {
    let scope = SessionScope(session)
    let id = scope.id
    guard ready, !busy else { return }
    guard isCurrent(scope) else { throw AgentCreationError.conversationChanged }
    busy = true
    error = nil
    defer { busy = false }
    try await host.withClient { client, _ in try client.deleteSession(sessionId: id, generation: scope.wireGeneration) }
    guard isCurrent(scope) else { return }
    if historyScope == scope {
      invalidateHistory()
      draft = ""
    }
    appliedSessionRefresh = sessionRefreshRevision
    sessions.removeAll { $0.id == id }
    saveDraft("", for: id)
    if let cleanupError = draftErrors.removeValue(forKey: id) { error = cleanupError }
    do { try removeSubmission(for: id) } catch { self.error = Self.describe(error) }
    do { try removePendingQueueEdit(id) } catch { self.error = Self.describe(error) }
    do { try removePendingQueueChange(id) } catch { self.error = Self.describe(error) }
    do { try removeHistoryReplacement(id) } catch { self.error = Self.describe(error) }
    if var ids = pinnedSessionIDs, ids.remove(id) != nil { saveSidebarPins(ids) }
    drafts[id] = nil
    draftAttachments[id] = nil
    pendingSends[id] = nil
    compactions[id] = nil
    if selectedSessionID == id { selectedSessionID = visibleSessions.first(where: { !$0.isArchived })?.id }
  }

  private func updateSession(
    _ session: ChatSession, operation: @escaping @Sendable (DesktopChatClient, UInt64?) throws -> ChatSession
  ) async throws {
    let scope = SessionScope(session)
    let id = scope.id
    guard ready, !busy else { return }
    guard isCurrent(scope) else { throw AgentCreationError.conversationChanged }
    busy = true
    error = nil
    defer { busy = false }
    let updated = try await host.withClient { client, _ in try operation(client, scope.wireGeneration) }
    guard isCurrent(scope), SessionScope(updated) == scope else { return }
    if let index = sessions.firstIndex(where: { $0.id == id }) {
      appliedSessionRefresh = sessionRefreshRevision
      sessions[index] = updated
    }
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
    if let catalog = try? await host.withClient({ client, _ in try client.providerCatalog() }) {
      providerCatalog = catalog
    }
  }

  func deleteProvider(id: String) async throws {
    guard ready else { throw AgentCreationError.unavailable }
    try await host.withClient { client, _ in try client.deleteProvider(id: id) }
    if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshed
    } else {
      providers.removeAll { $0.id == id }
    }
    providerCatalog.removeAll { $0.id == id }
  }

  func deleteProviderModel(providerId: String, modelId: String) async throws {
    guard ready else { throw AgentCreationError.unavailable }
    try await host.withClient { client, _ in
      try client.deleteProviderModel(providerId: providerId, modelId: modelId)
    }
    if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshed
    } else {
      providers.removeAll { $0.id == providerId && $0.modelId == modelId }
    }
    if let catalog = try? await host.withClient({ client, _ in try client.providerCatalog() }) {
      providerCatalog = catalog
    }
  }

  func probeProvider(
    id: String? = nil, driverKind: String? = nil, baseURL: String, apiKey: String? = nil
  ) async throws -> ChatProbeResult {
    guard ready else { throw AgentCreationError.unavailable }
    return try await host.withClient { client, _ in
      try client.probeProvider(id: id, driverKind: driverKind, baseURL: baseURL, apiKey: apiKey)
    }
  }

  func loadProviderCatalog() async throws -> [ChatCatalogProvider] {
    guard ready else { throw AgentCreationError.unavailable }
    let catalog = try await host.withClient { client, _ in try client.providerCatalog() }
    providerCatalog = catalog
    return catalog
  }

  func updateProviderConfig(_ patch: ChatProviderConfigPatch) async throws -> ChatCatalogProvider {
    guard ready else { throw AgentCreationError.unavailable }
    let updated = try await host.withClient { client, _ in try client.updateProviderConfig(patch) }
    replaceCatalogItem(updated)
    if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshed
    }
    return updated
  }

  func setProviderEnabledModels(providerId: String, modelIds: [String]) async throws -> ChatCatalogProvider {
    guard ready else { throw AgentCreationError.unavailable }
    let updated = try await host.withClient { client, _ in
      try client.setProviderEnabledModels(providerId: providerId, modelIds: modelIds)
    }
    replaceCatalogItem(updated)
    if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshed
    }
    return updated
  }

  func refreshProviderModels(providerId: String) async throws -> ChatCatalogProvider {
    guard ready else { throw AgentCreationError.unavailable }
    let updated = try await host.withClient { client, _ in
      try client.refreshProviderModels(providerId: providerId)
    }
    replaceCatalogItem(updated)
    if let refreshed = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshed
    }
    return updated
  }

  private func replaceCatalogItem(_ updated: ChatCatalogProvider) {
    if let idx = providerCatalog.firstIndex(where: { $0.id == updated.id }) {
      providerCatalog[idx] = updated
    } else {
      providerCatalog.insert(updated, at: 0)
    }
  }

  struct ElectronImportSummary: Equatable, Sendable {
    let report: ChatElectronImportReport
    let skillsImported: Int
    let workspacesRegistered: Int
  }

  func importElectronData(
    sourceDir: URL,
    skillsDir: URL? = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".deepchat/skills", isDirectory: true),
    maxSessions: UInt32 = 60
  ) async throws -> ElectronImportSummary {
    guard ready else { throw AgentCreationError.unavailable }
    let report = try await host.withClient { client, _ in
      try client.importElectronData(
        sourceDir: sourceDir.path,
        includeProviders: true,
        includeMcp: true,
        includeAgents: true,
        includeSessions: true,
        maxSessions: maxSessions
      )
    }

    var workspacesRegistered = 0
    if let catalog = try? workspaceCatalog() {
      var latestEntries = (try? catalog.load()) ?? []
      for path in report.workspaces {
        let dir = URL(fileURLWithPath: path, isDirectory: true)
        if !latestEntries.contains(where: { $0.path == path }),
          let result = try? catalog.register(dir) {
          latestEntries = result.entries
          workspacesRegistered += 1
        }
      }
      workspaces = latestEntries
      workspaceError = nil
    }

    var skillsImported = 0
    if let skillsDir, FileManager.default.fileExists(atPath: skillsDir.path) {
      let fm = FileManager.default
      let existingIDs = Set(SkillLibraryStore.shared.skills.map(\.id))
      if let entries = try? fm.contentsOfDirectory(
        at: skillsDir,
        includingPropertiesForKeys: [.isDirectoryKey],
        options: [.skipsHiddenFiles]
      ) {
        for folder in entries {
          let isDir = (try? folder.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) ?? false
          guard isDir else { continue }
          let skillFile = folder.appendingPathComponent("SKILL.md")
          guard fm.fileExists(atPath: skillFile.path) else { continue }
          let slug = SkillLibraryStore.sanitizeSlug(folder.lastPathComponent)
          guard !slug.isEmpty, !existingIDs.contains(slug) else { continue }
          if let data = try? Data(contentsOf: skillFile),
            data.count <= ChatSkillAttachment.maximumBytes,
            let content = String(data: data, encoding: .utf8),
            !content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            let (title, _) = SkillLibraryStore.parseMetadata(content, fallbackTitle: folder.lastPathComponent)
            if (try? SkillLibraryStore.shared.save(id: slug, title: title, content: content)) != nil {
              skillsImported += 1
            }
          }
        }
      }
      SkillLibraryStore.shared.reload()
    }

    if let refreshedProviders = try? await host.withClient({ client, _ in try client.providers() }) {
      providers = refreshedProviders
    }
    if let refreshedAgents = try? await host.withClient({ client, _ in try client.agents() }) {
      agents = refreshedAgents
    }
    _ = try? await loadProviderCatalog()
    try? await refreshSessions()

    return ElectronImportSummary(
      report: report,
      skillsImported: skillsImported,
      workspacesRegistered: workspacesRegistered
    )
  }

  func saveMcpServer(_ draft: ChatMCPServerDraft) async throws -> ChatMCPServer {
    guard ready else { throw AgentCreationError.unavailable }
    return try await host.withClient { client, _ in try client.saveMcpServer(draft) }
  }

  func setMcpServerEnabled(id: String, enabled: Bool) async throws -> ChatMCPServer {
    guard ready else { throw AgentCreationError.unavailable }
    return try await host.withClient { client, _ in try client.setMcpServerEnabled(id: id, enabled: enabled) }
  }

  func deleteMcpServer(id: String) async throws {
    guard ready else { throw AgentCreationError.unavailable }
    try await host.withClient { client, _ in try client.deleteMcpServer(id: id) }
  }

  func loadSessionSettings(_ session: ChatSession) async -> ChatSessionSettings? {
    let scope = SessionScope(session)
    guard ready, selectedScope == scope else { return nil }
    do {
      let settings = try await host.withClient { client, _ in
        try client.sessionSettings(sessionId: scope.id, generation: scope.wireGeneration)
      }
      if selectedScope == scope { currentSessionSettings = settings }
      return settings
    } catch {
      return nil
    }
  }

  func configureSession(_ session: ChatSession, patch: ChatSessionSettingsPatch) async throws -> ChatSessionSettings {
    let scope = SessionScope(session)
    guard ready, selectedScope == scope else { throw AgentCreationError.conversationChanged }
    let updated = try await host.withClient { client, _ in
      try client.configureSession(sessionId: scope.id, patch: patch, generation: scope.wireGeneration)
    }
    if selectedScope == scope { currentSessionSettings = updated }
    return updated
  }

  func send(_ session: ChatSession) async {
    let scope = SessionScope(session)
    guard canSend, selectedScope == scope else { return }
    let id = scope.id
    let text = draft
    if draftIsCompaction {
      await beginCompaction(scope: scope, text: text)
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
      await submitTrackedText(text, scope: scope, baseline: baseline)
      return
    }
    do {
      try await host.withClient { client, _ in
        try client.submit(sessionId: id, text: text, attachment: attachment.image,
          document: attachment.document, skill: attachment.skill, generation: scope.wireGeneration)
      }
    } catch {
      self.error = Self.describe(error)
      return
    }
    guard isCurrent(scope) else { return }
    if draftAttachments[id] == attachment { draftAttachments[id] = nil }
    recordAcceptedSend(id, baseline: baseline)
    if (drafts[id] ?? "") == text { saveDraft("", for: id) }
  }

  private func submitTrackedText(
    _ text: String, scope: SessionScope, baseline: UInt64?, movingDraftFrom agentID: String? = nil
  ) async {
    let id = scope.id
    // A queued input does not start a turn immediately, so it has no send baseline.
    let intent = PendingChatSubmission(id: UUID(), text: text, queued: baseline == nil,
      generation: scope.wireGeneration)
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
          try client.queueText(sessionId: id, text: text, submissionID: intent.id, generation: scope.wireGeneration)
        } else {
          try client.submit(sessionId: id, text: text, submissionID: intent.id, generation: scope.wireGeneration)
        }
      }
    } catch is ChatSubmissionOutcomeUnknown {
      await checkSubmission(intent, scope: scope)
      return
    } catch {
      guard isCurrent(scope), pendingSubmissions[id] == intent else { return }
      do { try removeSubmission(for: id) }
      catch { self.error = Self.describe(error); return }
      self.error = Self.describe(error)
      return
    }
    guard isCurrent(scope) else { return }
    if let baseline { recordAcceptedSend(id, baseline: baseline) }
    do { try settleSubmission(intent, scope: scope) }
    catch { self.error = Self.describe(error) }
  }

  private func beginCompaction(scope: SessionScope, text: String) async {
    let id = scope.id
    busy = true
    submitting = true
    error = nil
    compactions[id] = nil
    defer {
      submitting = false
      busy = false
    }
    do {
      let sequence = try await host.withClient { client, _ in
        try client.beginCompaction(sessionId: id, generation: scope.wireGeneration)
      }
      guard isCurrent(scope) else { return }
      compactions[id] = Compaction(sequence: sequence)
      if (drafts[id] ?? "") == text { saveDraft("", for: id) }
    } catch {
      // No receipt: leave the command in the draft. Observing an active command later
      // lets the user stop it but does not prove this request was accepted.
      if isWatching(scope) { self.error = Self.describe(error) }
    }
  }

  func recheckSubmission(_ session: ChatSession) async {
    let scope = SessionScope(session)
    guard ready, !busy, !checkingReceipt, selectedScope == scope else { return }
    if unreadableSubmissions.contains(scope.id) { loadSubmission(for: scope.id) }
    if let intent = pendingSubmissions[scope.id] { await checkSubmission(intent, scope: scope) }
  }

  func releaseUnconfirmedDraft(_ session: ChatSession) {
    let scope = SessionScope(session)
    guard ready, !busy, !checkingReceipt, selectedScope == scope, hasUnconfirmedSubmission else { return }
    do { try removeSubmission(for: scope.id) }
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

  private func checkSubmission(_ intent: PendingChatSubmission, scope: SessionScope) async {
    guard ready, !checkingReceipt, isCurrent(scope), intent.belongs(to: scope.wireGeneration) else { return }
    checkingReceipt = true
    defer { checkingReceipt = false }
    let receipt = try? await host.withClient { client, _ in
      try client.submissionReceipt(sessionId: scope.id, submissionID: intent.id, queued: intent.isQueued,
        generation: scope.wireGeneration)
    }
    // An unavailable read says nothing about the mutation. Never submit again here.
    guard receipt != nil, !Task.isCancelled else { return }
    do { try settleSubmission(intent, scope: scope) }
    catch { if isWatching(scope) { self.error = Self.describe(error) } }
  }

  private func settleSubmission(_ intent: PendingChatSubmission, scope: SessionScope) throws {
    let id = scope.id
    guard isCurrent(scope), intent.belongs(to: scope.wireGeneration), pendingSubmissions[id] == intent else { return }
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

  func stop(_ session: ChatSession) async {
    let scope = SessionScope(session)
    guard !busy, isWatching(scope), generating || compacting else { return }
    let id = scope.id
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in try client.stop(sessionId: id, generation: scope.wireGeneration) }
      guard isCurrent(scope) else { return }
      pendingSends[id] = nil
      if isWatching(scope) {
        approvalRevision &+= 1
        questionRevision &+= 1
        approvals = []
        questions = []
      }
    } catch {
      self.error = Self.describe(error)
    }
  }

  private func canReviewWorkspaceApproval(_ approval: ChatPendingApproval, in scope: SessionScope) -> Bool {
    workspaceListingSupported && approval.canReviewWorkspaceListing && generating && isWatching(scope)
      && selectedSession?.isArchived == false && approvals.contains(approval)
  }

  func reviewWorkspaceApproval(_ approval: ChatPendingApproval, session: ChatSession) async -> ChatWorkspaceApprovalReview? {
    let scope = SessionScope(session)
    guard !busy, canReviewWorkspaceApproval(approval, in: scope) else { return nil }
    busy = true
    defer { busy = false }
    do {
      let review = try await host.withClient { client, _ in
        try client.reviewWorkspaceApproval(sessionId: scope.id, approvalId: approval.id, generation: scope.generation)
      }
      guard canReviewWorkspaceApproval(approval, in: scope), review.workspacePath.utf8.elementsEqual(session.cwd.utf8)
      else { return nil }
      return review
    } catch { if isWatching(scope) { self.error = Self.describe(error) }; return nil }
  }

  func allowWorkspaceApproval(_ review: ChatWorkspaceApprovalReview, approval: ChatPendingApproval, session: ChatSession) async {
    let scope = SessionScope(session)
    guard !busy, canReviewWorkspaceApproval(approval, in: scope), review.workspacePath.utf8.elementsEqual(session.cwd.utf8)
    else { return }
    busy = true
    defer { busy = false }
    do {
      try await host.withClient { client, _ in
        try client.allowWorkspaceApproval(sessionId: scope.id, approvalId: approval.id, reviewId: review.reviewId,
          generation: scope.generation)
      }
      if isWatching(scope) {
        approvalRevision &+= 1
        approvals.removeAll { $0.id == approval.id }
      }
    } catch { if isWatching(scope) { self.error = Self.describe(error) } }
  }

  func allowApproval(session: ChatSession, approvalID: String) async {
    let scope = SessionScope(session)
    let sessionID = scope.id
    guard !busy, generating, isWatching(scope),
      selectedSession?.isArchived == false, approvals.contains(where: { $0.id == approvalID })
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in
        try client.allowApproval(sessionId: sessionID, approvalId: approvalID, generation: scope.wireGeneration)
      }
      if isWatching(scope) {
        approvalRevision &+= 1
        approvals.removeAll { $0.id == approvalID }
      }
    } catch {
      if isWatching(scope) { self.error = Self.describe(error) }
    }
  }

  func denyApproval(session: ChatSession, approvalID: String) async {
    let scope = SessionScope(session)
    let sessionID = scope.id
    guard !busy, generating, isWatching(scope),
      selectedSession?.isArchived == false, approvals.contains(where: { $0.id == approvalID })
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in
        try client.denyApproval(sessionId: sessionID, approvalId: approvalID, generation: scope.wireGeneration)
      }
      if isWatching(scope) {
        approvalRevision &+= 1
        approvals.removeAll { $0.id == approvalID }
      }
    } catch {
      if isWatching(scope) { self.error = Self.describe(error) }
    }
  }

  func answerQuestion(session: ChatSession, pending: ChatPendingQuestion,
    answers: [ChatQuestionAnswer]) async throws
  {
    let scope = SessionScope(session)
    let sessionID = scope.id
    guard !busy, generating, isWatching(scope),
      selectedSession?.isArchived == false, questions.contains(pending)
    else { throw AgentCreationError.questionUnavailable }
    busy = true
    defer { busy = false }
    try await host.withClient { client, _ in
      try client.respondToQuestion(sessionId: sessionID, requestId: pending.requestId,
        callId: pending.callId, answers: answers, generation: scope.wireGeneration)
    }
    if isWatching(scope) {
      questionRevision &+= 1
      questions.removeAll { $0.id == pending.id }
    }
  }

  private struct UsageRevision: Equatable {
    let model: ChatModel?
    let lastMessageID: String?
    let isRunning: Bool
  }

  /// History is durable, paged and authoritative. Every watcher owns one
  /// product generation, including its cursor, tools, and receipt lookups.
  func watch(_ id: String?, revision: Int) async {
    guard !Task.isCancelled, selectedSessionID == id, watchVersion == revision else { return }
    let scope = selectedScope
    if let id, ready, drafts[id] == nil {
      do {
        drafts[id] = try NewAgentDrafts(profile: LocalHost.profileURL()).read(.session(id))
        draftErrors[id] = nil
      } catch {
        draftErrors[id] = Self.describe(NewAgentDrafts.DraftError.unavailable)
      }
    }
    invalidateHistory()
    draft = id.flatMap { drafts[$0] } ?? ""
    historyScope = scope
    generating = id.flatMap { pendingSends[$0] } != nil
    guard let id, let scope, isWatching(scope) else { return }
    func watchIsCurrent() -> Bool { !Task.isCancelled && watchVersion == revision && isWatching(scope) }
    loadSubmission(for: id)
    loadQueuedEdit(id)
    loadQueueChange(id)
    loadHistoryReplacement(id)
    var checkedReplacement = false
    var checkedReceipt = false
    var checkedQueueEdit = false
    var checkedQueueOperationID: UUID?
    var measuredRevision: UsageRevision?
    do {
      while watchIsCurrent() {
        let after = cursor
        let queueSnapshot = queueRevision
        let approvalSnapshot = approvalRevision
        let questionSnapshot = questionRevision
        let page = try await host.withClient { client, _ in
          try client.history(sessionId: id, after: after, generation: scope.wireGeneration)
        }
        guard watchIsCurrent() else { return }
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
        if cursor != page.through { cursor = page.through }
        let complete = !page.hasMore
        if historyIsComplete != complete { historyIsComplete = complete }
        if page.isRunning {
          if failure != nil { failure = nil }
        } else if page.through > after {
          failure = page.failure
        } else if let pageFailure = page.failure {
          failure = pageFailure
        }
        liveText = page.hasMore ? nil : page.liveText
        if let liveTitle = page.sessionTitle, !liveTitle.isEmpty {
          updateSessionTitleLocally(id, title: liveTitle)
        } else if !page.hasMore,
          let existing = sessions.first(where: { $0.id == id }),
          existing.title == "New Chat",
          let firstUser = messages.first(where: { $0.role == "user" }),
          let snippet = Self.fallbackTitle(from: firstUser.text)
        {
          updateSessionTitleLocally(id, title: snippet)
        }
        if questionSnapshot == questionRevision {
          let currentQuestions = page.hasMore || !page.isRunning ? [] : (page.pendingQuestions ?? [])
          if currentQuestions != questions { questions = currentQuestions }
        }
        if approvalSnapshot == approvalRevision {
          let currentApprovals = page.isRunning ? (page.pendingApprovals ?? []) : []
          if currentApprovals != approvals { approvals = currentApprovals }
        }
        if !page.hasMore, queueSnapshot == queueRevision {
          if refreshingQueue { refreshingQueue = false }
          if page.queueMoveTurnId != queueMoveTurnID { queueMoveTurnID = page.queueMoveTurnId }
          if page.queueSteerTurnId != queueSteerTurnID { queueSteerTurnID = page.queueSteerTurnId }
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
              try client.compactionStatus(sessionId: id, sequence: current.sequence, generation: scope.wireGeneration)
            }
            guard watchIsCurrent() else { return }
            if let status, compactions[id] == current {
              compactions[id]?.status = status
              measuredRevision = nil
            }
          }
          loadingHistory = false
          if !checkedReplacement, !busy, !checkingReplacement {
            checkedReplacement = true
            if pendingReplacements[id] != nil {
              await recheckHistoryReplacement(scope.id, showErrors: false)
              guard watchIsCurrent() else { return }
            }
          }
          if !checkedReceipt, !busy, !checkingReceipt {
            checkedReceipt = true
            if let intent = pendingSubmissions[id] {
              await checkSubmission(intent, scope: scope)
              guard watchIsCurrent() else { return }
            }
          }
          if !checkedQueueEdit, !busy, !checkingQueueEdit, queueEditingSupported {
            checkedQueueEdit = true
            if pendingQueueEdits[id] != nil {
              await checkQueuedEdit(scope: scope)
              guard watchIsCurrent() else { return }
            }
          }
          if !busy, !checkingQueueChange, canCheckQueueChange, let operationID = pendingQueueChange?.operationID,
            checkedQueueOperationID != operationID, let session = selectedSession {
            checkedQueueOperationID = operationID
            await checkQueueChange(session)
            guard watchIsCurrent() else { return }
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
              let usage = try? await host.withClient { client, _ in
                try client.contextUsage(sessionId: id, generation: scope.wireGeneration)
              }
              guard watchIsCurrent() else { return }
              if selectedSession?.model == revision.model, !generating, !compacting {
                contextUsage = usage
              } else {
                measuredRevision = nil
              }
            }
          }
          try await Task.sleep(nanoseconds: generating || compacting ? 32_000_000 : 1_200_000_000)
        }
      }
    } catch is CancellationError {
      // Switching sessions or reconnecting cancels the old watcher.
    } catch {
      guard watchIsCurrent() else { return }
      // A stale-generation failure can arrive without an event from the old
      // physical timeline. Resolve the public row once; never reuse its old cursor.
      try? await refreshSessions()
      guard watchIsCurrent() else { return }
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
    case unavailable, questionUnavailable, conversationChanged
    var errorDescription: String? {
      switch self {
      case .unavailable:
        return AppPreferences.localized("Connect to the host and wait for the current operation before managing agents.", zh: "请先连接本地宿主并等待当前操作完成后再管理智能体。")
      case .conversationChanged:
        return AppPreferences.localized("The conversation has changed. Open the action again using the latest history.", zh: "对话内容已变更，请基于最新历史重新操作。")
      case .questionUnavailable:
        return AppPreferences.localized("This question is no longer available. Check the conversation for the current request.", zh: "该提问请求已失效，请在对话中查看最新请求。")
      }
    }
  }

  private func updateSessionTitleLocally(_ sessionID: String, title: String) {
    guard let idx = sessions.firstIndex(where: { $0.id == sessionID }), sessions[idx].title != title else { return }
    let s = sessions[idx]
    sessions[idx] = ChatSession(
      id: s.id, title: title, cwd: s.cwd, projectDetached: s.projectDetached,
      isArchived: s.isArchived, model: s.model, agentId: s.agentId,
      allowsQuestions: s.allowsQuestions, generation: s.generation
    )
  }

  private static func fallbackTitle(from prompt: String) -> String? {
    let firstLine = prompt
      .components(separatedBy: .newlines)
      .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
      .first { !$0.isEmpty } ?? ""
    let collapsed = firstLine.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    guard !collapsed.isEmpty else { return nil }
    if collapsed.count <= 48 { return collapsed }
    return String(collapsed.prefix(47)) + "…"
  }

  static func describe(_ error: Error) -> String {
    if let localized = error as? LocalizedError, let description = localized.errorDescription {
      return description
    }
    return String(describing: error)
  }
}
