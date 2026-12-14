import DeepChatHostProtocol
import Foundation

struct LocalACPAgent: Codable, Equatable, Identifiable {
  let id: UUID
  let executable: SelectedACPExecutable
  var name: String { executable.url.lastPathComponent }
  var key: String { "acp-agent:" + id.uuidString.lowercased() }
}

@MainActor
final class ACPChatStore: ObservableObject {
  struct Conversation: Identifiable {
    let id: String
    let agentID: UUID
    let title: String
    var key: String { "acp-chat:" + id }
  }
  struct Turn { let id: UUID; let prompt: String }
  private struct Pending: Codable {
    let conversation: UUID
    let agent: UUID
    let turn: UUID
    let sourceKey: String
    let fingerprint: String
  }
  struct PendingPermission: Identifiable, Equatable {
    let id: String
    let turnID: String
    let toolCallID: String
    let title: String
    let kind: String
    let detail: String?
    let options: [LocalACPSession.PermissionOption]
  }
  struct State {
    var messages: [ChatMessage] = []
    var tools: [AgentToolRow] = []
    var toolRows: [AgentToolRow.ID: AgentToolRow] = [:]
    var notes: [String: String] = [:]
    var pending: Turn?
    var pendingPermission: PendingPermission?
    var autoApproveTools = false
    var live = ""
    var opening = false
    var stopping = false
    var notice: String?
    var loading = false
    var nextSequence: UInt64?
  }
  enum WarmStatus: Equatable {
    case idle
    case initializing(agentID: UUID, cwd: String)
    case ready(agentID: UUID, cwd: String, agentName: String?, agentVersion: String?)
    case failed(agentID: UUID, cwd: String, message: String)
  }
  private struct WarmSession {
    let agentID: UUID
    let cwd: String
    let conversationID: UUID
    let session: LocalACPSession
    var isReady = false
    var agentName: String? = nil
    var agentVersion: String? = nil
  }
  @Published private(set) var agents: [LocalACPAgent] = []
  @Published private(set) var conversations: [Conversation] = []
  @Published private(set) var states: [String: State] = [:]
  @Published private(set) var drafts: [String: String] = [:]
  @Published private(set) var available = false
  @Published private(set) var warmStatus: WarmStatus = .idle
  @Published var error: String?
  @Published var sender: UUID? {
    didSet {
      if sender == nil {
        discardWarmSession()
      } else if let warm, warm.agentID != sender {
        discardWarmSession()
      }
    }
  }
  @Published var selectedID: String?
  @Published private(set) var catalogBefore: UInt64?
  @Published private(set) var loadingCatalog = false
  private var configuredProfile: URL?
  private var sessions: [String: LocalACPSession] = [:]
  private var warm: WarmSession?
  @Published private var pendingReceipts: [Pending] = []
  private var loadID = UUID()
  var selected: Conversation? { conversations.first { $0.id == selectedID } }

  var selectableAgents: [ACPSelectableAgent] {
    var result = ACPRegistryStore.shared.enabledSelectableAgents
    let seen = Set(result.map(\.id))
    for legacy in agents where !seen.contains(legacy.id) {
      result.append(ACPSelectableAgent(
        id: legacy.id,
        rawAgentId: legacy.id.uuidString.lowercased(),
        name: legacy.name,
        iconAgentId: nil,
        subtitle: legacy.executable.url.path,
        isRegistry: false,
        legacyExecutable: legacy.executable
      ))
    }
    return result
  }

  var selectedSender: ACPSelectableAgent? {
    selectableAgents.first { $0.id == sender }
  }

  func agentName(_ id: UUID) -> String {
    if let selectable = selectableAgents.first(where: { $0.id == id }) {
      return selectable.name
    }
    if let entry = ACPRegistryStore.shared.catalog.first(where: {
      ACPRegistryStore.stableUUID(for: "registry:\($0.id)") == id
    }) {
      return entry.name
    }
    if let manual = ACPRegistryStore.shared.manualAgents.first(where: {
      ACPRegistryStore.stableUUID(for: "manual:\($0.id)") == id
    }) {
      return manual.name
    }
    if let legacy = agents.first(where: { $0.id == id }) {
      return legacy.name
    }
    return AppPreferences.localized("ACP Agent", zh: "ACP 智能体")
  }

  func agentIconID(_ id: UUID) -> String? {
    if let selectable = selectableAgents.first(where: { $0.id == id }) {
      return selectable.iconAgentId
    }
    if let entry = ACPRegistryStore.shared.catalog.first(where: {
      ACPRegistryStore.stableUUID(for: "registry:\($0.id)") == id
    }) {
      return entry.id
    }
    return nil
  }

  func connected(_ id: String) -> Bool { available && sessions[id] != nil }

  func disconnect() {
    available = false
    loadID = UUID()
    discardWarmSession()
    for session in sessions.values { session.close() }
  }

  func shutdown(_ completion: @escaping @Sendable () -> Void) {
    let warmSession = warm?.session
    disconnect()
    var active = Array(sessions.values)
    if let warmSession { active.append(warmSession) }
    DispatchQueue.global(qos: .userInitiated).async {
      for session in active { session.closeAndWait() }
      completion()
    }
  }

  func discardWarmSession() {
    if let existing = warm {
      warm = nil
      existing.session.close()
    }
    if warmStatus != .idle {
      warmStatus = .idle
    }
  }

  static func resolvedWorkingDirectory(_ url: URL?) -> String {
    if let url {
      var isDir: ObjCBool = false
      if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue {
        return url.path
      }
    }
    return FileManager.default.homeDirectoryForCurrentUser.path
  }

  /// Automatically pre-initializes an ACP draft session when the user selects an ACP agent
  /// or changes its workspace on the New Chat page (matching Electron's ensureAcpDraftSession).
  func ensureWarmSession(
    for agent: ACPSelectableAgent,
    cwd: URL?,
    store: ChatStore,
    force: Bool = false
  ) {
    guard available, store.ready, store.selectedSessionID == nil, selectedID == nil,
      selectedSender == agent, let profile = configuredProfile
    else { return }

    let resolvedCwd = Self.resolvedWorkingDirectory(cwd)
    if !force {
      if let existing = warm, existing.agentID == agent.id, existing.cwd == resolvedCwd {
        return
      }
      if case .failed(let failedAgent, let failedCwd, _) = warmStatus,
        failedAgent == agent.id, failedCwd == resolvedCwd
      {
        return
      }
    }

    discardWarmSession()

    let launchSpec: ACPLaunchSpec?
    if let legacy = agent.legacyExecutable {
      do { try legacy.withExecutable { _ in } }
      catch {
        warmStatus = .failed(
          agentID: agent.id,
          cwd: resolvedCwd,
          message: AppPreferences.localized(
            "The executable changed or is unavailable. Check it in Settings → ACP Agents.",
            zh: "可执行文件已变更或不可用，请在「设置 → ACP 智能体」中重新检查。"
          )
        )
        return
      }
      launchSpec = nil
    } else {
      do {
        launchSpec = try ACPRegistryStore.shared.resolveLaunchSpec(for: agent, cwd: cwd)
      } catch {
        warmStatus = .failed(agentID: agent.id, cwd: resolvedCwd, message: error.localizedDescription)
        return
      }
    }

    let uuid = UUID()
    let id = uuid.uuidString.lowercased()
    let session = LocalACPSession()
    warm = WarmSession(agentID: agent.id, cwd: resolvedCwd, conversationID: uuid, session: session)
    warmStatus = .initializing(agentID: agent.id, cwd: resolvedCwd)

    if let spec = launchSpec {
      session.start(
        spec: spec,
        agentID: agent.id,
        conversationID: uuid,
        productHome: profile.appendingPathComponent("profile")
      ) { [weak self] event in
        DispatchQueue.main.async { self?.receiveSessionEvent(event, id: id, session: session) }
      }
    } else if let legacy = agent.legacyExecutable {
      session.start(
        agent: legacy,
        agentID: agent.id,
        conversationID: uuid,
        productHome: profile.appendingPathComponent("profile")
      ) { [weak self] event in
        DispatchQueue.main.async { self?.receiveSessionEvent(event, id: id, session: session) }
      }
    }
  }

  func configure(_ store: ChatStore) async {
    let revision = UUID()
    loadID = revision
    available = false
    guard store.ready, store.acpHistorySupported else {
      for session in sessions.values { session.close() }
      return
    }
    do {
      let profile = try LocalHost.profileURL()
      let files = NewAgentDrafts(profile: profile)
      let saved = try files.read(.localACPAgents)
      let agents = saved.isEmpty ? [] : try JSONDecoder().decode([LocalACPAgent].self, from: Data(saved.utf8))
      guard Set(agents.map(\.id)).count == agents.count else { throw ACPCheckError.failed }
      self.agents = agents
      let pendingFile = try files.read(.localACPPending)
      let pending = pendingFile.isEmpty ? [] : try JSONDecoder().decode([Pending].self, from: Data(pendingFile.utf8))
      guard Set(pending.map(\.conversation)).count == pending.count else { throw ACPCheckError.failed }
      let catalog = try await store.host.withClient { client, _ in try client.acpConversations() }
      guard !Task.isCancelled, revision == loadID, store.ready else { return }
      let rows = catalog.compactMap(Self.row)
      catalogBefore = catalog.count == 100 ? catalog.last?.sequence : nil
      let known = Set(rows.map(\.id))
      let active = conversations.filter { sessions[$0.id] != nil && !known.contains($0.id) }
      let newIDs = Set(active.map(\.id)).union(known)
      let missing = pending.compactMap { receipt -> Conversation? in
        let id = receipt.conversation.uuidString.lowercased()
        guard !newIDs.contains(id) else { return nil }
        return Conversation(id: id, agentID: receipt.agent, title: AppPreferences.localized("Unconfirmed ACP chat", zh: "未确认的 ACP 对话"))
      }
      conversations = active + missing + rows
      pendingReceipts = pending
      configuredProfile = profile
      available = true
      if let id = selectedID, sessions[id] == nil { await loadHistory(id, host: store.host) }
    } catch {
      guard !Task.isCancelled, revision == loadID else { return }
      self.error = AppPreferences.localized("ACP chats could not be opened.", zh: "无法加载 ACP 对话列表。")
    }
  }

  private static func row(_ summary: ACPConversationSummary) -> Conversation? {
    guard let agent = UUID(uuidString: summary.agentId) else { return nil }
    return Conversation(id: summary.id, agentID: agent, title: summary.title)
  }

  func loadMoreConversations(host: LocalHost) async {
    guard available, !loadingCatalog, let before = catalogBefore else { return }
    let revision = loadID
    loadingCatalog = true
    defer { loadingCatalog = false }
    do {
      let page = try await host.withClient { client, _ in try client.acpConversations(before: before) }
      guard available, loadID == revision, catalogBefore == before else { return }
      let rows = page.compactMap(Self.row)
      let received = Set(rows.map(\.id))
      conversations.removeAll { received.contains($0.id) }
      conversations += rows
      catalogBefore = page.count == 100 ? page.last?.sequence : nil
    } catch { if revision == loadID { self.error = AppPreferences.localized("Could not load more ACP chats.", zh: "无法加载更多 ACP 对话。") } }
  }

  func register(_ executable: SelectedACPExecutable) throws {
    guard available, let profile = configuredProfile else { throw ACPCheckError.failed }
    try executable.withExecutable { _ in }
    var next = agents
    if let index = next.firstIndex(where: { $0.executable.url == executable.url }) {
      next[index] = LocalACPAgent(id: next[index].id, executable: executable)
    } else { next.append(LocalACPAgent(id: UUID(), executable: executable)) }
    try NewAgentDrafts(profile: profile).write(String(decoding: try JSONEncoder().encode(next), as: UTF8.self), for: .localACPAgents)
    agents = next
  }

  func remove(_ agent: LocalACPAgent) throws {
    guard available, let profile = configuredProfile else { throw ACPCheckError.failed }
    let next = agents.filter { $0.id != agent.id }
    try NewAgentDrafts(profile: profile).write(String(decoding: try JSONEncoder().encode(next), as: UTF8.self), for: .localACPAgents)
    agents = next
    if sender == agent.id { sender = nil }
    for chat in conversations where chat.agentID == agent.id { sessions[chat.id]?.close() }
  }

  func selectSender(_ agent: LocalACPAgent) {
    sender = agent.id
    restoreDraft(agent.key)
  }

  func selectSender(_ agent: ACPSelectableAgent) {
    sender = agent.id
    restoreDraft(agent.key)
  }
  func updateDraft(_ text: String, key: String) {
    guard available, let profile = configuredProfile, !draftHeld(key) else { return }
    drafts[key] = text
    do { try NewAgentDrafts(profile: profile).write(text, for: .session(key)) }
    catch { self.error = ChatStore.describe(error) }
  }
  private func restoreDraft(_ key: String) {
    guard drafts[key] == nil, let profile = configuredProfile else { return }
    do { drafts[key] = try NewAgentDrafts(profile: profile).read(.session(key)) }
    catch { self.error = ChatStore.describe(error) }
  }

  func select(_ conversation: Conversation, host: LocalHost) {
    selectedID = conversation.id
    restoreDraft(conversation.key)
    if let receipt = pendingReceipts.first(where: { $0.conversation.uuidString.lowercased() == conversation.id }) {
      restoreDraft(receipt.sourceKey)
    }
    if sessions[conversation.id] == nil, states[conversation.id] == nil {
      Task { await self.loadHistory(conversation.id, host: host) }
    }
  }

  func loadHistory(_ id: String, host: LocalHost, after: UInt64 = 0) async {
    guard available, selectedID == id, sessions[id] == nil, states[id]?.loading != true else { return }
    let revision = loadID
    states[id, default: State()].loading = true
    defer { states[id]?.loading = false }
    do {
      let turns = try await host.withClient { client, _ in try client.acpTurns(conversationId: id, after: after) }
      guard available, revision == loadID, selectedID == id, sessions[id] == nil else { return }
      var history = after == 0 ? State() : (states[id] ?? State())
      history.nextSequence = turns.count == 4 ? turns.last?.sequence : nil
      history.notice = nil
      for turn in turns {
        Self.append(turn.prompt, role: "user", turn: turn.id, to: &history)
        if let text = turn.reply, turn.status == "completed" { Self.append(text, role: "assistant", turn: turn.id, to: &history) }
        if turn.status == "cancelled" { history.notes[turn.id] = Self.stopped }
        if turn.status == "unknown" { history.notes[turn.id] = Self.unknown }
      }
      if let receipt = pendingReceipts.first(where: { $0.conversation.uuidString.lowercased() == id }) {
        if turns.contains(where: { $0.id == receipt.turn.uuidString.lowercased() }) {
          finishTracking(receipt.turn, accepted: true)
        } else if history.nextSequence == nil { history.notice = Self.unknown }
      }
      states[id] = history
    } catch {
      guard revision == loadID, selectedID == id else { return }
      states[id]?.notice = AppPreferences.localized("The saved conversation could not be read.", zh: "无法读取已保存的对话记录。")
    }
  }

  private func saveTracking(_ next: [Pending]) throws {
    guard let profile = configuredProfile else { throw ACPCheckError.failed }
    let data = try JSONEncoder().encode(next)
    try NewAgentDrafts(profile: profile).write(String(decoding: data, as: UTF8.self), for: .localACPPending)
    pendingReceipts = next
  }

  func draftHeld(_ key: String) -> Bool { pendingReceipts.contains { $0.sourceKey == key } }

  func savedDraft(for id: String) -> String? {
    let source = pendingReceipts.first { $0.conversation.uuidString.lowercased() == id }?.sourceKey ?? ("acp-chat:" + id)
    guard let text = drafts[source], !text.isEmpty else { return nil }
    return text
  }

  func canForget(_ id: String) -> Bool {
    sessions[id] == nil && pendingReceipts.contains { $0.conversation.uuidString.lowercased() == id }
  }

  func forgetUnconfirmed(_ id: String) {
    guard canForget(id), let receipt = pendingReceipts.first(where: { $0.conversation.uuidString.lowercased() == id }) else { return }
    finishTracking(receipt.turn, accepted: false)
  }

  private func finishTracking(_ id: UUID, accepted: Bool) {
    guard let profile = configuredProfile, let receipt = pendingReceipts.first(where: { $0.turn == id }) else { return }
    do {
      if accepted {
        let files = NewAgentDrafts(profile: profile)
        let saved = try files.read(.session(receipt.sourceKey))
        if NewAgentDrafts.fingerprint(saved) == receipt.fingerprint,
          drafts[receipt.sourceKey].map({ $0 == saved }) ?? true {
          try files.write("", for: .session(receipt.sourceKey))
          drafts[receipt.sourceKey] = ""
        }
      }
      try saveTracking(pendingReceipts.filter { $0.turn != id })
    } catch { self.error = AppPreferences.localized("Could not clear this turn’s saved tracking information.", zh: "无法清理本轮保存的追踪状态。") }
  }

  private func clearDraft(for key: String, profile: URL) {
    drafts[key] = ""
    try? NewAgentDrafts(profile: profile).write("", for: .session(key))
  }

  /// Exposed for tests & explicit reset when clearing an agent's new-chat draft.
  func resetDraft(for key: String) {
    drafts[key] = ""
    if let profile = configuredProfile {
      try? NewAgentDrafts(profile: profile).write("", for: .session(key))
    }
  }

  func startChat(_ agent: ACPSelectableAgent, cwd: URL? = nil, store: ChatStore) {
    guard available, store.ready, store.selectedSessionID == nil, selectedID == nil, selectedSender == agent,
      let profile = configuredProfile,
      !draftHeld(agent.key), !conversations.contains(where: { $0.agentID == agent.id && states[$0.id]?.opening == true }),
      let text = drafts[agent.key], Self.canSend(text, isSpec: agent.legacyExecutable == nil) else { return }

    let resolvedCwd = Self.resolvedWorkingDirectory(cwd)
    let adoptedWarm: WarmSession?
    if let existingWarm = warm, existingWarm.agentID == agent.id, existingWarm.cwd == resolvedCwd {
      warm = nil
      warmStatus = .idle
      adoptedWarm = existingWarm
    } else {
      adoptedWarm = nil
    }

    let launchSpec: ACPLaunchSpec?
    if adoptedWarm != nil {
      launchSpec = nil
    } else if let legacy = agent.legacyExecutable {
      do { try legacy.withExecutable { _ in } }
      catch {
        self.error = AppPreferences.localized(
          "The executable changed or is unavailable. Check it in Settings → ACP Agents.",
          zh: "可执行文件已变更或不可用，请在「设置 → ACP 智能体」中重新检查。"
        )
        return
      }
      launchSpec = nil
    } else {
      do {
        launchSpec = try ACPRegistryStore.shared.resolveLaunchSpec(for: agent, cwd: cwd)
      } catch {
        self.error = error.localizedDescription
        return
      }
    }

    // Clear the New Chat composer draft immediately on send so creating another chat starts clean.
    clearDraft(for: agent.key, profile: profile)

    let uuid = adoptedWarm?.conversationID ?? UUID()
    let id = uuid.uuidString.lowercased()
    let conversation = Conversation(id: id, agentID: agent.id, title: String(text.trimmingCharacters(in: .whitespacesAndNewlines).prefix(72)))
    let turn = Turn(id: UUID(), prompt: text)
    let session = adoptedWarm?.session ?? LocalACPSession()
    conversations.insert(conversation, at: 0)
    selectedID = id
    sessions[id] = session

    if let existingWarm = adoptedWarm {
      if existingWarm.isReady {
        states[id] = State(pending: turn, opening: false)
        submit(turn, to: id, key: conversation.key, session: session)
      } else {
        states[id] = State(pending: turn, opening: true)
      }
      return
    }

    discardWarmSession()
    states[id] = State(pending: turn, opening: true)

    if let spec = launchSpec {
      session.start(spec: spec, agentID: agent.id, conversationID: uuid, productHome: profile.appendingPathComponent("profile")) { [weak self] event in
        DispatchQueue.main.async { self?.receiveSessionEvent(event, id: id, session: session) }
      }
    } else if let legacy = agent.legacyExecutable {
      session.start(agent: legacy, agentID: agent.id, conversationID: uuid, productHome: profile.appendingPathComponent("profile")) { [weak self] event in
        DispatchQueue.main.async { self?.receiveSessionEvent(event, id: id, session: session) }
      }
    }
  }

  func send(_ conversation: Conversation) {
    let id = conversation.id
    let isLegacy = selectableAgents.first(where: { $0.id == conversation.agentID })?.legacyExecutable != nil
    guard selectedID == id, connected(id), states[id]?.pending == nil, states[id]?.opening != true,
      let session = sessions[id],
      !draftHeld(conversation.key), let text = drafts[conversation.key],
      Self.canSend(text, isSpec: !isLegacy) else { return }
    let turn = Turn(id: UUID(), prompt: text)
    states[id]?.pending = turn
    submit(turn, to: id, key: conversation.key, session: session)
  }

  /// Reconnects an ended/historical ACP conversation in-place using `openSpec` + `AcpHistory::open_or_create`.
  func reconnect(_ conversation: Conversation, cwd: URL? = nil, store: ChatStore) {
    let id = conversation.id
    guard available, store.ready, sessions[id] == nil,
      let uuid = UUID(uuidString: id),
      let profile = configuredProfile,
      let agent = selectableAgents.first(where: { $0.id == conversation.agentID })
    else { return }

    let launchSpec: ACPLaunchSpec?
    if let legacy = agent.legacyExecutable {
      do { try legacy.withExecutable { _ in } }
      catch {
        states[id, default: State()].notice = AppPreferences.localized(
          "The executable changed or is unavailable. Check it in Settings → ACP Agents.",
          zh: "可执行文件已变更或不可用，请在「设置 → ACP 智能体」中重新检查。"
        )
        return
      }
      launchSpec = nil
    } else {
      do {
        launchSpec = try ACPRegistryStore.shared.resolveLaunchSpec(for: agent, cwd: cwd)
      } catch {
        states[id, default: State()].notice = error.localizedDescription
        return
      }
    }

    var state = states[id] ?? State()
    state.opening = true
    state.stopping = false
    state.notice = nil
    state.pendingPermission = nil
    states[id] = state

    let session = LocalACPSession()
    sessions[id] = session
    if let spec = launchSpec {
      session.start(spec: spec, agentID: agent.id, conversationID: uuid, productHome: profile.appendingPathComponent("profile")) { [weak self] event in
        DispatchQueue.main.async { self?.receiveSessionEvent(event, id: id, session: session) }
      }
    } else if let legacy = agent.legacyExecutable {
      session.start(agent: legacy, agentID: agent.id, conversationID: uuid, productHome: profile.appendingPathComponent("profile")) { [weak self] event in
        DispatchQueue.main.async { self?.receiveSessionEvent(event, id: id, session: session) }
      }
    }
  }

  func respondPermission(conversationID: String, optionID: String?) {
    guard let session = sessions[conversationID], var state = states[conversationID],
      let permission = state.pendingPermission else { return }
    if let optionID, let chosen = permission.options.first(where: { $0.optionId == optionID }),
      chosen.kind == "allow_always"
    {
      state.autoApproveTools = true
    }
    state.pendingPermission = nil
    states[conversationID] = state
    session.respondPermission(requestID: permission.id, optionID: optionID)
  }

  func toggleAutoApproveTools(_ conversationID: String) {
    guard var state = states[conversationID] else { return }
    state.autoApproveTools.toggle()
    states[conversationID] = state
    if state.autoApproveTools, let permission = state.pendingPermission {
      let preferred = permission.options.first(where: { $0.kind == "allow_always" })
        ?? permission.options.first(where: { $0.kind == "allow_once" })
        ?? permission.options.first
      respondPermission(conversationID: conversationID, optionID: preferred?.optionId)
    }
  }

  private func submit(_ turn: Turn, to id: String, key: String, session: LocalACPSession) {
    guard var state = states[id], let conversation = conversations.first(where: { $0.id == id }),
      let uuid = UUID(uuidString: id) else { return }
    do {
      guard let profile = configuredProfile, !draftHeld(key), !pendingReceipts.contains(where: { $0.conversation == uuid }) else { throw ACPCheckError.failed }
      // Persist the in-flight prompt under this conversation's key for crash recovery,
      // while clearing the active in-memory composer immediately.
      try NewAgentDrafts(profile: profile).write(turn.prompt, for: .session(key))
      let receipt = Pending(conversation: uuid, agent: conversation.agentID, turn: turn.id,
        sourceKey: key, fingerprint: NewAgentDrafts.fingerprint(turn.prompt))
      try saveTracking(pendingReceipts + [receipt])
      drafts[key] = ""
    } catch {
      state.pending = nil
      state.opening = false
      state.notice = AppPreferences.localized("Could not save this turn’s tracking information. The prompt is still a draft.", zh: "无法保存本轮追踪信息，输入内容仍保留在草稿中。")
      states[id] = state
      session.close()
      return
    }
    Self.append(turn.prompt, role: "user", turn: turn.id.uuidString.lowercased(), to: &state)
    state.opening = false
    state.notice = nil
    states[id] = state
    session.prompt(turn.prompt, turnID: turn.id)
  }

  func stop(_ id: String) {
    guard let session = sessions[id], let state = states[id], let pending = state.pending, !state.stopping else { return }
    states[id]?.stopping = true
    if state.opening { session.close() } else { session.cancel(pending.id) }
  }
  func close(_ id: String) { sessions[id]?.close() }

  private func receiveSessionEvent(_ event: LocalACPSession.Event, id: String, session: LocalACPSession) {
    if var w = warm, w.session === session, w.conversationID.uuidString.lowercased() == id {
      switch event {
      case .ready(let name, let version):
        w.isReady = true
        w.agentName = name
        w.agentVersion = version
        warm = w
        warmStatus = .ready(agentID: w.agentID, cwd: w.cwd, agentName: name, agentVersion: version)
      case .setupTimedOut:
        warm = nil
        warmStatus = .failed(
          agentID: w.agentID,
          cwd: w.cwd,
          message: AppPreferences.localized(
            "ACP initialization timed out. Click Retry to try again.",
            zh: "ACP 初始化超时，请点击重试。"
          )
        )
      case .setupFailed(let detail):
        warm = nil
        let msg = detail?.trimmingCharacters(in: .whitespacesAndNewlines)
        warmStatus = .failed(
          agentID: w.agentID,
          cwd: w.cwd,
          message: (msg?.isEmpty == false ? msg! : nil) ?? AppPreferences.localized(
            "Could not initialize this ACP agent. Check Settings → ACP Agents.",
            zh: "无法初始化该 ACP 智能体，请在「设置 → ACP 智能体」中检查环境。"
          )
        )
      case .disconnected:
        warm = nil
        switch warmStatus {
        case .initializing(let aid, let cwd) where aid == w.agentID && cwd == w.cwd,
          .ready(let aid, let cwd, _, _) where aid == w.agentID && cwd == w.cwd:
          warmStatus = .failed(
            agentID: w.agentID,
            cwd: w.cwd,
            message: AppPreferences.localized(
              "ACP agent process exited unexpectedly.",
              zh: "ACP 智能体进程已意外退出。"
            )
          )
        default:
          break
        }
      default:
        break
      }
      return
    }
    receive(event, id: id, sourceKey: "acp-chat:" + id, session: session)
  }

  private func restoreConversationDraftIfEmpty(_ prompt: String, conversationKey: String) {
    guard (drafts[conversationKey] ?? "").isEmpty else { return }
    drafts[conversationKey] = prompt
    if let profile = configuredProfile {
      try? NewAgentDrafts(profile: profile).write(prompt, for: .session(conversationKey))
    }
  }

  private func receive(_ event: LocalACPSession.Event, id: String, sourceKey: String, session: LocalACPSession) {
    guard sessions[id] === session, var state = states[id] else { return }
    switch event {
    case .ready:
      guard available, !state.stopping else { session.close(); return }
      if let pending = state.pending {
        submit(pending, to: id, key: sourceKey, session: session)
        return
      }
      state.opening = false
      state.notice = nil
    case .setupTimedOut:
      if let pending = state.pending { restoreConversationDraftIfEmpty(pending.prompt, conversationKey: sourceKey) }
      state.notice = AppPreferences.localized("The Agent did not connect in time. Your draft is saved.", zh: "智能体连接超时，草稿已为你保留。")
    case .setupFailed(let detail):
      if let pending = state.pending { restoreConversationDraftIfEmpty(pending.prompt, conversationKey: sourceKey) }
      let cleaned = detail?.trimmingCharacters(in: .whitespacesAndNewlines)
      state.notice = (cleaned?.isEmpty == false ? cleaned! : nil) ?? AppPreferences.localized(
        "Could not open this Agent. Check Settings → ACP Agents or run Check Connection.",
        zh: "无法启动该 ACP 智能体，请在「设置 → ACP 智能体」中检查环境或运行连接检测。"
      )
    case .delta(let turn, let chunk):
      guard turn == state.pending?.id.uuidString.lowercased() else { return }
      if let pending = state.pending { finishTracking(pending.id, accepted: true) }
      state.live += chunk
    case .toolActivity(let turn, let callID, let title, let kind, let status, let detail):
      guard turn == state.pending?.id.uuidString.lowercased() else { return }
      if let pending = state.pending { finishTracking(pending.id, accepted: true) }
      let mapped: ChatToolActivity.Kind
      switch status {
      case "succeeded": mapped = .succeeded
      case "failed": mapped = .failed
      case "requested": mapped = .requested
      default: mapped = .running
      }
      let key = AgentToolRow.ID(request: turn, call: callID)
      var row = state.toolRows[key] ?? AgentToolRow(id: key, sequence: UInt64(state.messages.count + 1))
      row.applyACP(title: title, kind: kind, status: mapped, detail: detail)
      state.toolRows[key] = row
      state.tools = state.toolRows.values.sorted(by: AgentToolRow.precedes)
    case .permissionRequest(let requestID, let turn, let toolCallID, let title, let kind, let detail, let options):
      guard turn == state.pending?.id.uuidString.lowercased() else { return }
      if let pending = state.pending { finishTracking(pending.id, accepted: true) }
      if state.autoApproveTools {
        let preferred = options.first(where: { $0.kind == "allow_always" })
          ?? options.first(where: { $0.kind == "allow_once" })
          ?? options.first
        session.respondPermission(requestID: requestID, optionID: preferred?.optionId)
        return
      }
      state.pendingPermission = PendingPermission(
        id: requestID,
        turnID: turn,
        toolCallID: toolCallID,
        title: title,
        kind: kind,
        detail: detail,
        options: options
      )
    case .completed(let turn, let text, let reason):
      guard turn == state.pending?.id.uuidString.lowercased() else { return }
      Self.append(text, role: "assistant", turn: turn, to: &state)
      if reason != "end_turn" { state.notes[turn] = AppPreferences.localized("Agent stopped the turn", zh: "智能体中止了本轮输出") + " (\(reason))" }
      if let pending = state.pending { finishTracking(pending.id, accepted: true) }
      state.pending = nil
      state.pendingPermission = nil
      state.live = ""
      state.stopping = false
    case .failed(let turn, let detail):
      guard turn == state.pending?.id.uuidString.lowercased() else { return }
      if let pending = state.pending { restoreConversationDraftIfEmpty(pending.prompt, conversationKey: sourceKey) }
      let cleaned = detail?.trimmingCharacters(in: .whitespacesAndNewlines)
      state.notes[turn] = (cleaned?.isEmpty == false ? cleaned! : nil)
        ?? AppPreferences.localized("The prompt was not delivered. Your draft is saved.", zh: "消息未能送达，草稿已保留。")
      if let pending = state.pending { finishTracking(pending.id, accepted: false) }
      state.pending = nil
      state.pendingPermission = nil
      state.live = ""
      state.stopping = false
    case .cancelled(let turn):
      guard turn == state.pending?.id.uuidString.lowercased() else { return }
      state.notes[turn] = Self.stopped
      if let pending = state.pending { finishTracking(pending.id, accepted: true) }
      state.pending = nil
      state.pendingPermission = nil
      state.live = ""
      state.stopping = false
    case .disconnected:
      sessions[id] = nil
      if state.opening {
        if let pending = state.pending { restoreConversationDraftIfEmpty(pending.prompt, conversationKey: sourceKey) }
        if state.notice == nil {
          state.notice = state.stopping
            ? AppPreferences.localized("Connection cancelled. Your draft is saved.", zh: "连接已取消，草稿已保留。")
            : AppPreferences.localized("Could not open this Agent. Check Settings → ACP Agents or run Check Connection.", zh: "无法启动该 ACP 智能体，请在「设置 → ACP 智能体」中检查环境或运行连接检测。")
        }
      } else if let pending = state.pending { state.notes[pending.id.uuidString.lowercased()] = Self.unknown }
      state.opening = false
      state.stopping = false
      state.pending = nil
      state.pendingPermission = nil
      state.live = ""
    }
    states[id] = state
  }

  private static var stopped: String { AppPreferences.localized("Stopped", zh: "已停止") }
  private static var unknown: String { AppPreferences.localized("Delivery or completion could not be confirmed.", zh: "未能确认消息是否送达或完成。") }
  static func canSend(_ text: String, isSpec: Bool = true) -> Bool {
    let limit = isSpec ? LocalACPSession.maximumSpecPromptBytes : LocalACPSession.maximumPromptBytes
    return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && text.utf8.count <= limit
  }
  private static func append(_ text: String, role: String, turn: String, to state: inout State) {
    state.messages.append(ChatMessage(id: role == "user" ? turn : turn + "-reply", role: role, text: text, sequence: UInt64(state.messages.count + 1)))
  }
}

enum NewChatAgentTarget: Equatable {
  case deepChat(agentID: String)
  case acp(ACPSelectableAgent)
}

enum NewChatAgentBinding {
  static func resolve(
    historyAgentID: String?,
    selectedDeepChatAgentID: String?,
    currentACPSender: ACPSelectableAgent?,
    currentACPConversationAgentID: UUID?,
    enabledDeepChatAgents: [ChatAgent],
    enabledACPAgents: [ACPSelectableAgent]
  ) -> NewChatAgentTarget? {
    if let filter = historyAgentID {
      if let acpAgent = enabledACPAgents.first(where: { $0.key == filter }) {
        return .acp(acpAgent)
      }
      if let dcAgent = enabledDeepChatAgents.first(where: { $0.id == filter }) {
        return .deepChat(agentID: dcAgent.id)
      }
    }
    if let convAgentID = currentACPConversationAgentID,
      let acpAgent = enabledACPAgents.first(where: { $0.id == convAgentID })
    {
      return .acp(acpAgent)
    }
    if let sender = currentACPSender,
      enabledACPAgents.contains(where: { $0.id == sender.id })
    {
      return .acp(sender)
    }
    if let selectedID = selectedDeepChatAgentID,
      enabledDeepChatAgents.contains(where: { $0.id == selectedID })
    {
      return .deepChat(agentID: selectedID)
    }
    if let fallback = enabledDeepChatAgents.first(where: \.isDefault) ?? enabledDeepChatAgents.first {
      return .deepChat(agentID: fallback.id)
    }
    if let fallbackACP = enabledACPAgents.first {
      return .acp(fallbackACP)
    }
    return nil
  }
}
