import DeepChatHostProtocol
import Foundation

@MainActor
final class ChatStore: ObservableObject {
  @Published private(set) var sessions: [ChatSession] = []
  @Published private(set) var providers: [ChatProvider] = []
  @Published var selectedSessionID: String?
  @Published var draft = ""
  @Published private(set) var messages: [ChatMessage] = []
  @Published private(set) var ready = false
  @Published private(set) var busy = false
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

  var selectedSession: ChatSession? { sessions.first { $0.id == selectedSessionID } }
  var canSend: Bool {
    ready && !busy && !loadingHistory && !generating && historySessionID == selectedSessionID
      && selectedSessionID != nil && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  func open() async {
    guard !ready, !busy else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.start()
      let (sessions, providers) = try await host.withClient { client, _ in
        (try client.sessions(), try client.providers())
      }
      self.sessions = sessions
      self.providers = providers
      if !sessions.contains(where: { $0.id == selectedSessionID }) {
        selectedSessionID = sessions.first?.id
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

  func createSession(provider: ChatProvider, workspace selectedWorkspace: URL?) async {
    guard ready, !busy else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
      let session = try await host.withClient { client, workspace in
        try client.createSession(cwd: selectedWorkspace?.path ?? workspace, model: model)
      }
      sessions.insert(session, at: 0)
      selectedSessionID = session.id
    } catch {
      self.error = Self.describe(error)
    }
  }

  func saveProvider(_ draft: ChatProviderDraft) async throws {
    let provider = try await host.withClient { client, _ in try client.saveProvider(draft) }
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
    let baseline = cursor
    busy = true
    error = nil
    failure = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in try client.submit(sessionId: id, text: text) }
      // A submit acknowledgment can precede the runtime registering a running turn.
      pendingSends[id] = (baseline, ProcessInfo.processInfo.systemUptime + 10)
      if historySessionID == id {
        generating = true
        if draft == text { draft = "" }
      } else if drafts[id] == text {
        drafts[id] = nil
      }
    } catch {
      self.error = Self.describe(error)
    }
  }

  func stop() async {
    guard ready, !busy, historySessionID == selectedSessionID,
      let id = selectedSessionID, generating
    else { return }
    busy = true
    error = nil
    defer { busy = false }
    do {
      try await host.withClient { client, _ in try client.stop(sessionId: id) }
      pendingSends[id] = nil
    } catch {
      self.error = Self.describe(error)
    }
  }

  /// History is durable, paged and authoritative. Poll faster during generation;
  /// selecting another session cancels the old watcher and loads its own history.
  func watch(_ id: String?) async {
    guard !Task.isCancelled, selectedSessionID == id else { return }
    if historySessionID != id {
      if let previous = historySessionID { drafts[previous] = draft }
      draft = id.flatMap { drafts[$0] } ?? ""
    }
    historySessionID = id
    messages = []
    cursor = 0
    failure = nil
    liveText = nil
    generating = id.flatMap { pendingSends[$0] } != nil
    loadingHistory = id != nil
    guard let id, ready else { return }
    do {
      while !Task.isCancelled && selectedSessionID == id {
        let after = cursor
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
        cursor = page.through
        if let pageFailure = page.failure { failure = pageFailure }
        liveText = page.hasMore ? nil : page.liveText
        if let pending = pendingSends[id],
          page.isRunning || page.failure != nil
            || page.messages.contains(where: { $0.role == "assistant" && $0.sequence > pending.baseline })
            || ProcessInfo.processInfo.systemUptime >= pending.deadline
        {
          pendingSends[id] = nil
        }
        generating = page.isRunning || pendingSends[id] != nil
        if !page.hasMore { loadingHistory = false }
        if !page.hasMore {
          try await Task.sleep(nanoseconds: generating ? 220_000_000 : 1_200_000_000)
        }
      }
    } catch is CancellationError {
      // Switching sessions or reconnecting cancels the old watcher.
    } catch {
      guard !Task.isCancelled, selectedSessionID == id else { return }
      self.error = Self.describe(error)
      ready = false
    }
  }

  static func describe(_ error: Error) -> String {
    if let localized = error as? LocalizedError, let description = localized.errorDescription {
      return description
    }
    return String(describing: error)
  }
}
