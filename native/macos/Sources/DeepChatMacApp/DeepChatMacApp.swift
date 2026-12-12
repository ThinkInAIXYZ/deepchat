import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI
import UniformTypeIdentifiers

@main
struct DeepChatMacApp: App {
  @NSApplicationDelegateAdaptor private var delegate: PreviewDelegate
  @StateObject private var store = ChatStore()
  @State private var showsImportedTranscripts = false

  var body: some Scene {
    WindowGroup("DeepChat Native Preview") {
      ChatWindow(store: store)
        .frame(minWidth: 700, minHeight: 460)
        .sheet(isPresented: $showsImportedTranscripts) {
          ImportedTranscriptsSheet(profile: Result { try LocalHost.profileURL() })
        }
        .task {
          delegate.host = store.host
          await store.open()
        }
    }
    .commands {
      CommandGroup(replacing: .newItem) {
        Button("Imported Transcripts…") { showsImportedTranscripts = true }
      }
      ChatCommands()
    }
  }
}

private struct ChatWindowActions {
  let newChat: (() -> Void)?
  let search: (() -> Void)?
  let find: (() -> Void)?
}

private struct ChatWindowActionsKey: FocusedValueKey {
  typealias Value = ChatWindowActions
}

private extension FocusedValues {
  var chatWindowActions: ChatWindowActions? {
    get { self[ChatWindowActionsKey.self] }
    set { self[ChatWindowActionsKey.self] = newValue }
  }
}

private struct ChatCommands: Commands {
  @FocusedValue(\.chatWindowActions) private var actions

  var body: some Commands {
    CommandMenu("Chat") {
      Button("New Chat") { actions?.newChat?() }
        .keyboardShortcut("n")
        .disabled(actions?.newChat == nil)
      Button("Search Conversations") { actions?.search?() }
        .keyboardShortcut("k")
        .disabled(actions?.search == nil)
      Button("Find in Conversation") { actions?.find?() }
        .keyboardShortcut("f")
        .disabled(actions?.find == nil)
    }
  }
}

private final class PreviewDelegate: NSObject, NSApplicationDelegate {
  var host: LocalHost?

  func applicationDidFinishLaunching(_ notification: Notification) {
    NSApp.setActivationPolicy(.regular)
    NSApp.activate(ignoringOtherApps: true)
  }

  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

  func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
    guard let host else { return .terminateNow }
    host.shutdown {
      DispatchQueue.main.async { NSApp.reply(toApplicationShouldTerminate: true) }
    }
    return .terminateLater
  }
}

private struct QuestionIdentity: Hashable {
  let sessionID: String
  let requestID: String
}

private struct ForkMessage {
  let session: ChatSession
  let messageID: String
  let retry: Bool
  let expectedHead: UInt64
}

private struct ChatWindow: View {
  @ObservedObject var store: ChatStore
  @State private var showsProviders = false
  @State private var showsAgents = false
  @State private var showsMCPServers = false
  @State private var newChatModel: ChatModel?
  @State private var showsWorkspaces = false
  @State private var newChatAllowsQuestions = false
  @State private var workspaceListing: ChatStore.WorkspaceListingChoice?
  @State private var forkingMessage: ForkMessage?
  private struct HistoryReview: Identifiable {
    let id = UUID()
    let source: PendingHistoryReplacement.Source
    let text: String
  }
  private struct StopTrackingReplacement {
    let sessionID: String
    let operationID: UUID?
  }
  @State private var reviewingHistory: HistoryReview?
  @State private var stoppingTracking: StopTrackingReplacement?
  private enum AttachmentTarget: Equatable {
    case agent(String), session(String)
  }
  private struct SkillReview: Identifiable {
    let id = UUID()
    let target: AttachmentTarget
    let commandDraft: String
    let attachment: ChatAttachmentDraft
  }
  @State private var readingAttachment: AttachmentTarget?
  @State private var skillReview: SkillReview?
  @State private var renaming: ChatSession?
  @State private var newTitle = ""
  @State private var deleting: ChatSession?
  @State private var releasingDraftFor: ChatSession?
  @State private var discardingQueueEditFor: ChatSession?
  @State private var showsConversationSearch = false
  @State private var showsFind = false
  @State private var findFocusRequest: UInt64 = 0
  @State private var showsWorkspaceFiles = false

  var body: some View {
    let watch = WatchIdentity(session: store.selectedSessionID, revision: store.watchVersion, ready: store.ready)
    HSplitView {
      sidebar.frame(minWidth: 202, idealWidth: ChatMetrics.sidebarWidth, maxWidth: 260)
      VStack(spacing: 0) {
        if let error = store.error { errorBanner(error) }
        if !store.ready {
          if store.busy { ProgressView("Starting DeepChat…").frame(maxWidth: .infinity, maxHeight: .infinity) }
          else { emptyState("DeepChat is not connected", icon: "bolt.slash") }
        } else if let session = store.selectedSession {
          chat(session)
        } else {
          newChatPage
        }
      }
      .frame(minWidth: 475, idealWidth: 770)
      .background(ChatPalette.canvas)
      if store.ready, showsWorkspaceFiles, let id = workspaceContextID {
        let target = store.selectedSessionID.map(AttachmentTarget.session)
          ?? store.selectedAgentID.map(AttachmentTarget.agent)
        WorkspaceFilesView(contextID: id, suggestedDirectory: suggestedWorkspaceDirectory,
          canAttach: readingAttachment == nil && (store.selectedSessionID == nil
            ? selectedProvider != nil && !store.busy && store.newChatAttachment == nil
            : store.canAttachDocument && store.draftAttachment == nil),
          onAttach: { contextID, attachment in
            guard showsWorkspaceFiles, workspaceContextID == contextID, let target,
              isCurrentAttachmentTarget(target), readingAttachment == nil else { return }
            setAttachment(attachment, target: target)
          }, onClose: { showsWorkspaceFiles = false })
          .id(id)
          .frame(minWidth: 220, idealWidth: 270, maxWidth: 340)
      }
    }
    .focusedSceneValue(\.chatWindowActions, ChatWindowActions(
      newChat: store.ready && !store.busy ? { beginNewChat() } : nil,
      search: store.ready ? { showsConversationSearch = true } : nil,
      find: canFind ? { openFind() } : nil))
    .task(id: watch) {
      await store.watch(watch.session, revision: watch.revision)
    }
    .sheet(isPresented: $showsProviders) { ProviderSheet(store: store) }
    .sheet(isPresented: $showsAgents) { AgentSheet(store: store) }
    .sheet(isPresented: $showsMCPServers) { MCPServersSheet(host: store.host) }
    .sheet(isPresented: $showsWorkspaces) { WorkspaceCatalogSheet(store: store) }
    .sheet(item: $skillReview) { review in reviewSkill(review) }
    .sheet(item: $reviewingHistory) { review in
      HistoryReplacementReview(source: review.source, store: store,
        close: { reviewingHistory = nil }, text: review.text)
    }
    .sheet(isPresented: $showsConversationSearch) {
      ConversationSearchSheet(sessions: store.sessions) { session in
        store.selectSession(session)
        showsConversationSearch = false
      }
    }
    .onChange(of: store.draftWorkspaceChoice) { _ in workspaceListing = nil }
    .onChange(of: store.ready) { _ in workspaceListing = nil }
    .onChange(of: store.selectedAgentID) { _ in
      workspaceListing = nil
      newChatModel = nil
      if let review = skillReview, !isCurrentAttachmentTarget(review.target) { skillReview = nil }
    }
    .onChange(of: store.selectedSessionID) { _ in
      workspaceListing = nil
      showsFind = false
      forkingMessage = nil
      releasingDraftFor = nil
      discardingQueueEditFor = nil
      reviewingHistory = nil
      stoppingTracking = nil
      skillReview = nil
    }
    .onChange(of: store.selectedSession?.generation ?? 0) { _ in
      showsFind = false
      forkingMessage = nil
      releasingDraftFor = nil
      discardingQueueEditFor = nil
      reviewingHistory = nil
      stoppingTracking = nil
    }
    .confirmationDialog(forkingMessage?.retry == true ? Text("Retry in a New Chat?") : Text("Edit in a New Chat?"), isPresented: Binding(
      get: { forkingMessage != nil }, set: { if !$0 { forkingMessage = nil } }
    ), titleVisibility: .visible, presenting: forkingMessage) { target in
      Button("Create Draft") {
        Task {
          await store.forkDraft(target.session, messageID: target.messageID,
            retry: target.retry, expectedHead: target.expectedHead)
        }
      }
      Button("Cancel", role: .cancel) {}
    } message: { target in
      if target.retry {
        Text("The new chat opens with the original prompt as a draft. Send it to get another reply. The original chat is not changed.")
      } else {
        Text("The new chat keeps the earlier messages and opens with an editable draft. The original chat is not changed.")
      }
    }
    .alert("Delete Chat?", isPresented: Binding(
      get: { deleting != nil }, set: { if !$0 { deleting = nil } }
    ), presenting: deleting) { session in
      Button("Cancel", role: .cancel) {}
      Button("Delete Chat", role: .destructive) {
        Task {
          do { try await store.deleteSession(session) }
          catch { store.error = ChatStore.describe(error) }
        }
      }
    } message: { session in
      Text("“\(session.displayTitle)” and its messages will be permanently deleted.")
    }
    .confirmationDialog("Unlock This Draft?", isPresented: Binding(
      get: { releasingDraftFor != nil }, set: { if !$0 { releasingDraftFor = nil } }
    ), titleVisibility: .visible, presenting: releasingDraftFor) { session in
      Button("Unlock Draft") { store.releaseUnconfirmedDraft(session) }
      Button("Cancel", role: .cancel) {}
    } message: { _ in
      Text("The original message may already have been received. Unlocking does not send it again. Check the conversation before sending.")
    }
    .confirmationDialog("Discard Saved Queue Edit?", isPresented: Binding(
      get: { discardingQueueEditFor != nil }, set: { if !$0 { discardingQueueEditFor = nil } }
    ), titleVisibility: .visible, presenting: discardingQueueEditFor) { session in
      Button("Discard Saved Edit", role: .destructive) { store.discardQueuedEdit(session) }
      Button("Cancel", role: .cancel) {}
    } message: { _ in
      Text("This only discards the local copy. It does not change the queue or undo an edit already accepted by the host.")
    }
    .confirmationDialog("Stop Tracking This Replacement?", isPresented: Binding(
      get: { stoppingTracking != nil }, set: { if !$0 { stoppingTracking = nil } }
    ), titleVisibility: .visible, presenting: stoppingTracking) { tracking in
      Button("Stop Tracking", role: .destructive) {
        store.discardHistoryReplacement(sessionID: tracking.sessionID, operationID: tracking.operationID)
      }
      Button("Cancel", role: .cancel) {}
    } message: { _ in
      Text("This discards the saved replacement and unlocks the ordinary draft. It does not restore removed messages or undo a request the host already received.")
    }
    .sheet(item: $renaming) { session in
      VStack(alignment: .leading, spacing: 16) {
        Text("Rename Chat").font(.headline)
        TextField("Chat Name", text: $newTitle)
        HStack {
          Spacer()
          Button("Cancel") { renaming = nil }.keyboardShortcut(.cancelAction)
          Button("Save") {
            let title = newTitle
            renaming = nil
            Task {
              do { try await store.renameSession(session, title: title) }
              catch { store.error = ChatStore.describe(error) }
            }
          }
          .keyboardShortcut(.defaultAction)
          .disabled(newTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
      }
      .padding(20)
      .frame(width: 360)
    }
  }

  private var canFind: Bool {
    store.ready && store.historySessionID == store.selectedSessionID
      && !store.loadingHistory && !store.messages.isEmpty
  }

  private var sidebar: some View {
    ChatSidebar(agent: allAgentsTitle, groups: sidebarGroups,
      selection: Binding(
        get: { store.visibleSessions.contains(where: { $0.id == store.selectedSessionID })
          ? store.selectedSessionID : nil },
        set: { if let id = $0 { store.selectedSessionID = id } }
      ),
      onNewChat: { beginNewChat() },
      onSearch: store.ready ? { showsConversationSearch = true } : nil,
      settingsMenu: store.ready ? AnyView(sidebarSettingsMenu) : nil,
      agentMenu: store.ready ? AnyView(sidebarAgentMenu) : nil,
      canCreate: store.ready && !store.busy && store.selectedAgent != nil,
      onNewWorkspaceChat: { beginNewChat(workspacePath: $0) },
      rowActions: { id in AnyView(actionsForRow(id)) })
  }

  private var allAgentsTitle: String { NSLocalizedString("All Agents", comment: "Sidebar Agent filter") }

  private var sidebarAgentMenu: some View {
    let filter = store.agents.first { $0.id == store.historyAgentID }
    return Menu {
      Button { store.historyAgentID = nil } label: {
        Label("All Agents", systemImage: filter == nil ? "checkmark" : "square.stack")
      }
      Divider()
      ForEach(store.agents.filter(\.isEnabled)) { agent in
        Button { store.historyAgentID = agent.id } label: {
          Label(agent.displayName, systemImage: agent.id == filter?.id ? "checkmark" : "sparkle")
        }
      }
    } label: {
      HStack(spacing: 9) {
        Image(systemName: filter == nil ? "square.stack" : "sparkle")
          .foregroundStyle(ChatPalette.secondaryText).accessibilityHidden(true)
        Text(verbatim: filter?.displayName ?? allAgentsTitle).lineLimit(1)
        Spacer(minLength: 0)
        Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
          .foregroundStyle(ChatPalette.secondaryText).accessibilityHidden(true)
      }
      .font(.system(size: 13, weight: .semibold))
      .padding(.horizontal, 8)
      .contentShape(Rectangle())
    }
    .menuStyle(.borderlessButton)
    .menuIndicator(.hidden)
    .accessibilityLabel("Filter Conversations by Agent")
  }

  private var sidebarSettingsMenu: some View {
    Menu {
      Button("Model Providers…") { showsProviders = true }
      Button("Manage Agents…") { showsAgents = true }
      Button("MCP Servers…") { showsMCPServers = true }
      Button("Manage Workspaces…") { showsWorkspaces = true }
    } label: {
      Label("Settings", systemImage: "gearshape")
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 8)
    }
    .menuStyle(.borderlessButton)
    .menuIndicator(.hidden)
  }

  private var sidebarGroups: [ChatSidebar.Group] {
    let active = store.visibleSessions.filter { !$0.isArchived }
    let archived = store.visibleSessions.filter(\.isArchived)
    let pinned = active.filter { store.isPinned($0.id) }.sorted { left, right in
      let order = left.displayTitle.localizedStandardCompare(right.displayTitle)
      return order == .orderedSame ? left.id < right.id : order == .orderedAscending
    }
    var groups: [ChatSidebar.Group] = []
    if !pinned.isEmpty {
      groups.append(.init(id: "pinned", title: NSLocalizedString("Pinned", comment: "Sidebar group"),
        icon: "pin", rows: pinned.map(sidebarRow)))
    }
    let privateWorkspace = (try? LocalHost.profileURL())?.appendingPathComponent("workspace").path
    let byWorkspace = Dictionary(grouping: active) { session in
      session.cwd == privateWorkspace ? "" : session.cwd
    }
    let saved = store.workspaces ?? []
    let savedPaths = saved.filter { !$0.isArchived }.map(\.path)
    let recentPaths = Set(byWorkspace.keys).subtracting(savedPaths).subtracting([""])
      .sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    let privateGroup = byWorkspace[""] == nil ? [] : [""]
    for path in privateGroup + savedPaths + recentPaths {
      let rows = (byWorkspace[path] ?? []).filter { !store.isPinned($0.id) }.map(sidebarRow)
      let workspacePath = path.hasPrefix("/") && store.workspaces != nil
        && !saved.contains(where: { $0.path == path && $0.isArchived }) ? path : nil
      // Keep the workspace's New Chat action even if every conversation is pinned.
      guard !rows.isEmpty || workspacePath != nil else { continue }
      let title = path.isEmpty ? NSLocalizedString("Chats", comment: "") : workspaceName(path)
      groups.append(.init(id: "workspace:\(path)", title: title,
        icon: path.isEmpty ? nil : "folder", rows: rows, workspacePath: workspacePath))
    }
    if !archived.isEmpty {
      groups.append(.init(id: "archived", title: NSLocalizedString("Archived", comment: ""),
        icon: "archivebox", rows: archived.map(sidebarRow)))
    }
    return groups
  }

  private func sidebarRow(_ session: ChatSession) -> ChatSidebar.Row {
    let current = store.historySessionID == session.id && store.selectedSessionID == session.id
    return .init(id: session.id, title: session.displayTitle,
      status: current && (store.generating || store.compacting) ? .working : current && store.failure != nil ? .failed : .idle)
  }

  private func beginNewChat(workspacePath: String? = nil) {
    guard store.ready, !store.busy, store.selectedAgent != nil else { return }
    if let path = workspacePath, !selectWorkspace(path) { return }
    newChatModel = nil
    workspaceListing = nil
    if store.selectedSessionID != nil { newChatAllowsQuestions = false }
    store.selectedSessionID = nil
  }

  private var preferredNewChatModel: ChatModel? { newChatModel ?? store.selectedAgent?.defaultModel }

  private var selectedProvider: ChatProvider? {
    guard let model = preferredNewChatModel else { return store.providers.first }
    return store.providers.first { $0.id == model.providerId && $0.modelId == model.modelId }
  }

  private var newChatPage: some View {
    let draftAgentID = store.selectedAgentID
    let skillSuggestion = draftAgentID.flatMap { skillSuggestionAction(.agent($0)) }
    return VStack(spacing: 0) {
      Spacer(minLength: 18)
      newChatMark
        .frame(width: 36, height: 36)
        .accessibilityHidden(true)
        .padding(.bottom, 14)
      Text("Build and explore")
        .font(.title.weight(.semibold))
        .accessibilityAddTraits(.isHeader)
        .padding(.bottom, 22)
      VStack(alignment: .leading, spacing: 8) {
        skillSuggestionRow(skillSuggestion)
        ChatComposer(text: Binding(
            get: { store.selectedAgentID == draftAgentID ? store.newChatDraft : "" },
            set: { if store.selectedAgentID == draftAgentID { store.updateNewChatDraft($0) } }
          ),
          state: store.submitting ? .sending : .ready,
          modelMenu: AnyView(newChatModelMenu), focusOnAppear: true, returnSends: true,
          allowsEditing: !store.busy && draftAgentID != nil,
          hasAttachment: store.newChatAttachment != nil,
          allowsSend: !store.busy && selectedProvider != nil && !store.newChatDraftIsTooLong
            && !store.newChatIsCompaction && !store.newChatIsSkillCommand
            && (store.newChatAttachment?.image == nil || selectedProvider?.supportsImageInput == true)
            && draftAgentID.map { readingAttachment != .agent($0) } == true,
          attachmentShelf: draftAgentID.map { id in
            AnyView(attachmentShelf(store.newChatAttachment, target: .agent(id),
              supportsImages: selectedProvider?.supportsImageInput == true) {
                store.setNewChatAttachment(nil, agentID: id)
              })
          },
          allowsAttachment: readingAttachment == nil && selectedProvider != nil
            && draftAgentID != nil && store.newChatAttachment == nil,
          onAttach: {
            if let id = draftAgentID {
              chooseAttachment(.agent(id), supportsImages: selectedProvider?.supportsImageInput == true)
            }
          }, onAcceptSuggestion: skillSuggestion, onSend: sendNewChat, onDropFile: { url in
            guard let id = draftAgentID else { return false }
            return prepareAttachment(url, target: .agent(id))
          })
          .id(draftAgentID)
        HStack(spacing: 8) {
          Menu {
            Button("Use Default Workspace") { store.chooseWorkspaceForDraft(nil) }
              .disabled(store.workspaces == nil)
            Button("Use Private Workspace") { store.chooseWorkspaceForDraft(.privateWorkspace) }
            Divider()
            ForEach(newChatWorkspacePaths, id: \.self) { path in
              Button(workspaceName(path)) { _ = selectWorkspace(path) }.help(path)
            }
            Button("Choose Folder…", action: chooseWorkspace).disabled(store.workspaces == nil)
            Button("Manage Workspaces…") { showsWorkspaces = true }
          } label: {
            Label { newChatWorkspaceLabel.lineLimit(1) } icon: { Image(systemName: "folder") }
          }
          .accessibilityLabel("Workspace for new chats")
          .accessibilityValue(newChatWorkspaceLabel)
          .help(store.newChatWorkspace.path ?? NSLocalizedString("Choose a workspace", comment: ""))
          Menu {
            Picker("Agent", selection: Binding(
              get: { store.selectedAgentID ?? "" }, set: { id in
                if id != store.selectedAgentID { newChatModel = nil }
                store.selectAgent(id)
              }
            )) {
              ForEach(store.agents.filter(\.isEnabled)) { agent in
                Text(verbatim: agent.displayName).tag(agent.id)
              }
            }
          } label: {
            Label(store.selectedAgent?.displayName ?? "DeepChat", systemImage: "sparkle").lineLimit(1)
          }
          .accessibilityLabel("Agent for new chats")
          Menu {
            Toggle("Allow Agent to Ask Questions", isOn: $newChatAllowsQuestions)
            if store.workspaceListingSupported {
              Toggle("Review Requests to List Workspace Names", isOn: Binding(
                get: { workspaceListing != nil },
                set: { enabled in
                  if enabled {
                    do { workspaceListing = try store.workspaceListingChoice() }
                    catch { store.error = ChatStore.describe(error) }
                  } else {
                    workspaceListing = nil
                  }
                }))
                .disabled(store.draftWorkspaceChoice?.path == nil)
                .help("Choose a workspace folder to enable this tool for the new chat.")
            }
          } label: {
            Label("Options", systemImage: "ellipsis").labelStyle(.iconOnly)
          }
          .accessibilityLabel("New chat options")
          .help("Agent options for this chat")
        }
        .font(.caption)
        .menuStyle(.borderlessButton)
        .disabled(store.busy)
        if let model = preferredNewChatModel, selectedProvider == nil {
          Text("\(model.modelId) is unavailable. Choose a model before sending.")
            .font(.caption).foregroundStyle(.secondary)
        }
        if store.newChatIsCompaction {
          Text("Use /compact in an existing conversation.").font(.caption).foregroundStyle(.secondary)
        }
        if let error = store.newChatDraftError {
          Text(verbatim: error).font(.caption).foregroundStyle(.secondary)
        }
      }
      .frame(maxWidth: ChatMetrics.contentWidth)
      Spacer(minLength: 40)
    }
    .padding(.horizontal, 24)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .overlay(alignment: .topTrailing) {
      workspaceToggle.padding(.top, 10).padding(.trailing, 14)
    }
  }

  private var newChatWorkspaceLabel: Text {
    let workspace = store.newChatWorkspace
    if workspace == .unavailable { return Text("Choose a Workspace") }
    let name = workspace.path.map(workspaceName) ?? NSLocalizedString("Private Workspace", comment: "")
    return store.draftWorkspaceChoice == nil ? Text("Default · \(name)") : Text(verbatim: name)
  }

  private var workspaceContextID: String? {
    if let session = store.selectedSession { return "session:\(session.id)" }
    return store.selectedAgentID.map { "new:\($0):\(store.newChatWorkspace.contextID)" }
  }

  private var suggestedWorkspaceDirectory: URL? {
    guard let session = store.selectedSession else {
      // A saved location is a suggestion only. WorkspaceFilesView still requires Open Folder.
      return store.newChatWorkspace.path.map { URL(fileURLWithPath: $0, isDirectory: true) }
    }
    let privateWorkspace = (try? LocalHost.profileURL())?.appendingPathComponent("workspace").path
    guard !session.cwd.isEmpty, session.cwd != privateWorkspace else { return nil }
    return URL(fileURLWithPath: session.cwd, isDirectory: true)
  }

  private var workspaceToggle: some View {
    Button {
      showsWorkspaceFiles.toggle()
    } label: {
      Label(showsWorkspaceFiles ? "Hide Workspace Files" : "Show Workspace Files",
        systemImage: "sidebar.right").labelStyle(.iconOnly)
    }
    .buttonStyle(.borderless)
    .help(showsWorkspaceFiles ? "Hide Workspace Files" : "Show Workspace Files")
    .disabled(workspaceContextID == nil)
  }

  @ViewBuilder private var newChatMark: some View {
    if let url = Bundle.main.url(forResource: "chat-logo", withExtension: "png"),
      let logo = NSImage(contentsOf: url) {
      Image(nsImage: logo).resizable().scaledToFit()
    } else {
      Image(systemName: "bubble.left.and.bubble.right").font(.system(size: 26))
    }
  }

  private var newChatWorkspacePaths: [String] {
    guard let saved = store.workspaces else { return [] }
    let privateWorkspace = (try? LocalHost.profileURL())?.appendingPathComponent("workspace").path
    var seen = Set(saved.map(\.path))
    let recent = store.sessions.lazy.filter { !$0.isArchived }.map(\.cwd)
      .filter { $0.hasPrefix("/") && $0 != privateWorkspace && seen.insert($0).inserted }.prefix(8)
    return saved.filter { !$0.isArchived }.map(\.path) + recent
  }

  @discardableResult
  private func selectWorkspace(_ path: String) -> Bool {
    guard let workspaces = store.workspaces else { return false }
    if let entry = workspaces.first(where: { $0.path.utf8.elementsEqual(path.utf8) }) {
      return store.chooseWorkspaceForDraft(.saved(entry.id, path: entry.path))
    }
    do {
      guard store.sessions.contains(where: { !$0.isArchived && $0.cwd.utf8.elementsEqual(path.utf8) })
      else { throw WorkspaceCatalog.CatalogError.missing }
      let url = URL(fileURLWithPath: path, isDirectory: true)
      let folder = try WorkspaceCatalog.selectedFolder(url)
      return store.chooseWorkspaceForDraft(.history(url, folder: folder))
    } catch {
      store.error = ChatStore.describe(error)
      return false
    }
  }

  private var newChatModelMenu: some View {
    Menu {
      Picker("Model", selection: Binding(
        get: { selectedProvider.map { ChatModel(providerId: $0.id, modelId: $0.modelId) } },
        set: { newChatModel = $0 }
      )) {
        if selectedProvider == nil { Text("Choose a Model").tag(nil as ChatModel?) }
        ForEach(store.providers, id: \.rowID) { provider in
          Text(verbatim: "\(provider.name) — \(provider.modelId)")
            .tag(Optional(ChatModel(providerId: provider.id, modelId: provider.modelId)))
        }
      }
      Button("Manage Model Providers…") { showsProviders = true }
    } label: {
      Text(verbatim: selectedProvider?.modelId ?? NSLocalizedString("Choose a Model", comment: ""))
        .lineLimit(1)
        .frame(maxWidth: 160)
    }
    .font(.caption)
    .menuStyle(.borderlessButton)
    .fixedSize(horizontal: true, vertical: false)
    .accessibilityLabel("Model for new chats")
    .disabled(store.busy)
  }

  private func sendNewChat() {
    guard let provider = selectedProvider, let agentID = store.selectedAgentID else { return }
    let workspace = store.newChatWorkspace
    let allowsQuestions = newChatAllowsQuestions
    let listing = workspaceListing
    workspaceListing = nil
    Task { await store.createSession(provider: provider, agentID: agentID, workspace: workspace,
      allowsQuestions: allowsQuestions, workspaceListing: listing) }
  }

  @ViewBuilder private func actionsForRow(_ id: String) -> some View {
    if let session = store.sessions.first(where: { $0.id == id }) { sessionActions(session) }
  }

  private func openFind() {
    guard canFind else { return }
    findFocusRequest &+= 1
    showsFind = true
  }

  @ViewBuilder private func sessionActions(_ session: ChatSession) -> some View {
    if store.selectedSessionID == session.id {
      Button("Find in Conversation") { openFind() }
        .disabled(!canFind)
      Divider()
    }
    Button("Rename…") {
      newTitle = session.title
      renaming = session
    }
    .disabled(!store.ready || store.busy)
    if !session.isArchived {
      let pinned = store.isPinned(session.id)
      Button { store.togglePin(session.id) } label: {
        Label(pinned ? "Unpin Chat" : "Pin Chat", systemImage: pinned ? "pin.slash" : "pin")
      }
      .disabled(!store.ready || store.busy || store.pinnedSessionIDs == nil)
    }
    Button(session.isArchived ? "Restore Chat" : "Archive Chat") {
      Task {
        do { try await store.setSessionArchived(session, archived: !session.isArchived) }
        catch { store.error = ChatStore.describe(error) }
      }
    }
    .disabled(!canChangeSession(session))
    Divider()
    Button("Delete Chat…", role: .destructive) { deleting = session }
      .disabled(!canChangeSession(session))
  }

  private func canChangeSession(_ session: ChatSession) -> Bool {
    store.ready && !store.busy && (store.historySessionID != session.id
      || (!store.generating && !store.submitting && !store.compacting))
  }

  private func modelMenu(_ session: ChatSession) -> some View {
    let current = session.model
    let provider = store.providers.first {
      $0.id == current?.providerId && $0.modelId == current?.modelId
    }
    return Menu {
      ForEach(store.providers, id: \.rowID) { provider in
        let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
        Button {
          Task {
            do { try await store.setSessionModel(session, model: model) }
            catch { store.error = ChatStore.describe(error) }
          }
        } label: {
          if current == model {
            Label("\(provider.name) — \(provider.modelId)", systemImage: "checkmark")
          } else {
            Text("\(provider.name) — \(provider.modelId)")
          }
        }
        .disabled(current == model && !provider.supportsImageInput)
      }
    } label: {
      Text(verbatim: provider?.modelId ?? current?.modelId ?? NSLocalizedString("Model", comment: ""))
        .lineLimit(1)
        .frame(maxWidth: 160)
    }
    .disabled(session.isArchived || !canChangeSession(session) || store.providers.isEmpty
      || store.loadingHistory || store.historySessionID != session.id)
    .accessibilityLabel("Chat Model")
    .help(provider?.name ?? NSLocalizedString("Choose a model for this chat", comment: ""))
  }

  private func chooseWorkspace() {
    let picker = NSOpenPanel()
    picker.title = NSLocalizedString("Choose a Workspace for New Chats", comment: "")
    picker.prompt = NSLocalizedString("Choose", comment: "")
    picker.canChooseFiles = false
    picker.canChooseDirectories = true
    picker.allowsMultipleSelection = false
    picker.directoryURL = store.newChatWorkspace.path.map { URL(fileURLWithPath: $0, isDirectory: true) }
    guard picker.runModal() == .OK, let url = picker.url else { return }
    if let entry = store.registerWorkspace(url) {
      _ = selectWorkspace(entry.path)
    } else if let error = store.workspaceError {
      store.error = error
    }
  }

  private func chat(_ session: ChatSession) -> some View {
    let identity = ChatStore.SessionScope(session)
    let workspace = session.cwd.isEmpty ? nil : workspaceName(session.cwd)
    let agent = store.agents.first { $0.id == store.owner(of: session) }
    let isLoading = store.loadingHistory || store.historySessionID != session.id
    return VStack(spacing: 0) {
      ConversationHeader(title: session.displayTitle, workspace: workspace,
        workspaceHelp: session.cwd.isEmpty ? nil : (session.cwd as NSString).abbreviatingWithTildeInPath) {
        HStack(spacing: 10) {
          if let agent {
            Text(verbatim: agent.displayName).font(.caption).foregroundStyle(.secondary)
              .lineLimit(1).help("Agent for this conversation")
          }
          modelMenu(session)
          workspaceToggle
          transcriptExportMenu(session)
          Menu { sessionActions(session) } label: {
            Label("Chat Actions", systemImage: "ellipsis").labelStyle(.iconOnly)
          }
          .menuStyle(.borderlessButton)
          .help("Chat Actions")
        }
      }
      Divider()
      ZStack {
        if isLoading {
          ProgressView("Loading chat…").frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if store.messages.isEmpty && store.tools.isEmpty && store.failure == nil && !store.generating {
          if session.isArchived {
            emptyState("This chat is archived", icon: "archivebox")
          } else {
            emptyState("Send a message", icon: "bubble.left")
          }
        } else {
          ChatTranscriptView(messages: store.messages, tools: store.tools,
            toolActivityTruncated: store.toolActivityTruncated, liveText: store.liveText,
            generating: store.generating, failure: store.failure,
            onFork: store.forkHead != nil ? { message in
              guard let head = store.forkHead else { return }
              forkingMessage = ForkMessage(session: session, messageID: message.id,
                retry: message.role == "assistant", expectedHead: head)
            } : nil, onBranch: store.forkHead != nil ? { message in
              guard let head = store.forkHead else { return }
              Task { await store.branchFromReply(session, messageID: message.id,
                expectedHead: head) }
            } : nil, onReplaceHistory: store.historyReplacementHead != nil ? { message in
              guard let source = store.historyReplacementSource(for: message, session: session) else { return }
              reviewingHistory = HistoryReview(source: source, text: source.retry ? "" : message.text)
            } : nil, showsFind: $showsFind, findFocusRequest: findFocusRequest)
            .id(identity)
        }
      }
      .safeAreaInset(edge: .bottom, spacing: 0) {
        VStack(spacing: 8) {
          if let approval = store.approvals.first, !isLoading, !session.isArchived {
            ToolApprovalDock(approval: approval, enabled: !store.busy && store.generating,
              canReview: store.workspaceListingSupported && approval.canReviewWorkspaceListing,
              onReview: { await store.reviewWorkspaceApproval(approval, session: session) },
              onAllow: { review in await store.allowWorkspaceApproval(review, approval: approval, session: session) },
              onDeny: { Task { await store.denyApproval(session: session, approvalID: approval.id) } })
            .id(WorkspaceApprovalDockID(sessionID: session.id, generation: session.generation ?? 0, approvalID: approval.id))
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
          }
          if let pending = store.questions.first, !isLoading, !session.isArchived {
            AgentQuestionDock(pending: pending, canAnswer: !store.busy && store.generating) { answers in
              try await store.answerQuestion(session: session, pending: pending, answers: answers)
            }
            .id(QuestionIdentity(sessionID: session.id, requestID: pending.id))
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
          }
          if !isLoading {
            ChatQueueView(inputs: store.queuedInputs ?? [], capacity: store.queueCapacity,
              canChange: store.canChangeQueuedInputs, editableInputID: store.editableQueuedInputID,
              movableTurnID: store.movableQueueTurnID, steerableTurnID: store.steerableQueueTurnID,
              changeQueue: { change in Task { await store.changeQueuedText(change, session: session) } },
              remove: { inputID in Task { await store.removeQueuedInput(inputID, session: session) } },
              save: { inputID, text in await store.editQueuedInput(inputID, text: text, session: session) })
            .id(identity)
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
            if store.pendingQueueEdit != nil || store.queueEditUnavailable { queuedEditNotice(session) }
            if store.hasSavedQueueChange {
              QueueChangeNotice(store: store, session: session)
                .id(store.pendingQueueChange?.operationID)
                .frame(maxWidth: ChatMetrics.contentWidth)
                .padding(.horizontal, 26)
            }
          }
          if !isLoading {
            compactionNotice
              .font(.caption).foregroundStyle(.secondary)
              .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
              .padding(.horizontal, 26)
          }
          if let draftError = store.draftError, !isLoading {
            Text(verbatim: draftError)
              .font(.caption).foregroundStyle(.secondary)
              .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
              .padding(.horizontal, 26)
          }
          if store.hasUnconfirmedSubmission, !isLoading {
            VStack(alignment: .leading, spacing: 6) {
              Label(store.submissionFromEarlierGeneration
                ? "The saved draft belongs to earlier history. Its submission could not be confirmed."
                : "Message not confirmed. The draft is saved.", systemImage: "exclamationmark.circle")
              HStack {
                if !store.submissionFromEarlierGeneration {
                  Button(store.checkingReceipt ? "Checking…" : "Check Status") {
                    Task { await store.recheckSubmission(session) }
                  }
                }
                if !session.isArchived {
                  Button("Unlock Draft…") { releasingDraftFor = session }
                }
              }
              .disabled(store.busy || store.checkingReceipt)
            }
            .font(.caption)
            .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
            .padding(.horizontal, 26)
          }
          if store.hasSavedHistoryReplacement, !isLoading {
            HistoryReplacementNotice(store: store, sessionID: session.id) { operationID in
              stoppingTracking = StopTrackingReplacement(sessionID: session.id, operationID: operationID)
            }
            .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
            .padding(.horizontal, 26)
          }
          let skillSuggestion = isLoading ? nil : skillSuggestionAction(.session(session.id))
          skillSuggestionRow(skillSuggestion)
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
          ChatComposer(text: Binding(
              get: { store.historySessionID == session.id ? store.draft : "" },
              set: { text in
                guard store.selectedSession.map(ChatStore.SessionScope.init) == identity else { return }
                store.updateDraft(text, sessionID: session.id)
              }
            ),
            placeholder: session.isArchived ? "This chat is archived" : "Message DeepChat",
            state: composerState(session, isLoading: isLoading), returnSends: true, workspaceName: workspace,
            allowsEditing: !isLoading && !session.isArchived && !store.hasUnconfirmedSubmission,
            hasAttachment: store.draftAttachment != nil,
            allowsSend: store.canSend && readingAttachment != .session(session.id),
            attachmentShelf: isLoading ? nil : AnyView(attachmentShelf(store.draftAttachment,
              target: .session(session.id), supportsImages: store.currentModelSupportsImages) {
                store.setDraftAttachment(nil, sessionID: session.id)
              }),
            allowsAttachment: store.canAttachDocument && readingAttachment == nil && store.draftAttachment == nil,
            onAttach: { chooseAttachment(.session(session.id), supportsImages: store.currentModelSupportsImages) },
            queuesWhileStreaming: store.generating && !store.compacting,
            onQueue: store.canQueueText ? { Task { await store.queueText(session) } } : nil,
            onAcceptSuggestion: skillSuggestion,
            onSend: { Task { await store.send(session) } }, onStop: { Task { await store.stop(session) } },
            onDropFile: { prepareAttachment($0, target: .session(session.id)) })
            .id(session.id)
            .disabled(store.busy)
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
            .frame(maxWidth: .infinity)
          if !isLoading, let usage = store.contextUsage {
            ContextUsageIndicator(usage: usage, isUpdating: store.generating || store.compacting)
              .frame(maxWidth: ChatMetrics.contentWidth, alignment: .trailing)
              .padding(.horizontal, 30)
              .frame(maxWidth: .infinity)
          }
        }
        .padding(.bottom, 18)
      }
    }
  }

  @ViewBuilder private var compactionNotice: some View {
    if store.compacting {
      ProgressView("Compacting context…").controlSize(.small)
    } else if store.draftIsCompaction, store.draftAttachment != nil {
      Text("Remove the attachment before using /compact.")
    } else if store.draftIsCompaction, store.compactionBlockedByWork {
      Text("Wait for the current response and queued messages before using /compact.")
    } else {
      switch store.compactionStatus {
      case .completed: Text("Context compacted.")
      case .skipped: Text("There is no context to compact yet.")
      case .failed: Text("Could not compact context.")
      case .cancelled: Text("Context compaction stopped.")
      case .unknown: Text("The result of context compaction could not be confirmed.")
      case .pending, nil: EmptyView()
      }
    }
  }

  @ViewBuilder private func attachmentShelf(_ attachment: ChatAttachmentDraft?, target: AttachmentTarget,
    supportsImages: Bool, remove: @escaping () -> Void
  ) -> some View {
    if readingAttachment == target {
      ProgressView("Preparing attachment…").controlSize(.small)
        .frame(maxWidth: .infinity, alignment: .leading)
    } else if let attachment {
      AttachmentDraftRow(attachment: attachment, supportsImages: supportsImages,
        busy: store.busy, remove: remove)
        .id(attachment.name)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private func skillSuggestionAction(_ target: AttachmentTarget) -> (() -> Void)? {
    guard readingAttachment == nil, canPrepareAttachment(target), skillCommandDraft(target) != nil else { return nil }
    return { chooseSkill(target) }
  }

  @ViewBuilder private func skillSuggestionRow(_ action: (() -> Void)?) -> some View {
    if let action {
      Button(action: action) {
        Label("Attach Skill…", systemImage: "sparkle")
      }
      .help("Choose a local SKILL.md to review (Return in editor)")
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private func skillCommandDraft(_ target: AttachmentTarget) -> String? {
    switch target {
    case .agent: return store.newChatIsSkillCommand ? store.newChatDraft : nil
    case .session: return store.draftIsSkillCommand ? store.draft : nil
    }
  }

  private func chooseSkill(_ target: AttachmentTarget) {
    guard readingAttachment == nil, canPrepareAttachment(target),
      let commandDraft = skillCommandDraft(target) else { return }
    let panel = NSOpenPanel()
    panel.title = NSLocalizedString("Choose a Skill", comment: "Skill snapshot picker")
    panel.allowedContentTypes = [.plainText] + (UTType(filenameExtension: "md").map { [$0] } ?? [])
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    guard panel.runModal() == .OK, let url = panel.url,
      readingAttachment == nil, canPrepareAttachment(target), skillCommandDraft(target) == commandDraft else { return }
    store.error = nil
    readingAttachment = target
    Task {
      defer { readingAttachment = nil }
      do {
        let attachment = try await Task.detached(priority: .userInitiated) {
          try ChatAttachmentDraft.loadSkill(url)
        }.value
        guard canPrepareAttachment(target), skillCommandDraft(target) == commandDraft else { return }
        skillReview = SkillReview(target: target, commandDraft: commandDraft, attachment: attachment)
      } catch {
        if isCurrentAttachmentTarget(target) { store.error = ChatStore.describe(error) }
      }
    }
  }

  private func reviewSkill(_ review: SkillReview) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("Review Skill").font(.headline)
      Text("Sending will share this text with the selected model and keep it in the chat’s context. No tools or scripts are enabled.")
      AttachmentTextPreview(text: review.attachment.textSnapshot ?? "")
        .frame(height: 220)
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
      HStack {
        Spacer()
        Button("Cancel") { skillReview = nil }.keyboardShortcut(.cancelAction)
        Button("Attach Skill") {
          guard canPrepareAttachment(review.target), skillCommandDraft(review.target) == review.commandDraft,
            let caption = ChatAttachmentDraft.captionBeforeSkillCommand(review.commandDraft) else {
            skillReview = nil
            return
          }
          setAttachment(review.attachment, target: review.target)
          switch review.target {
          case .agent: store.updateNewChatDraft(caption)
          case .session(let id): store.updateDraft(caption, sessionID: id)
          }
          skillReview = nil
        }.keyboardShortcut(.defaultAction)
      }
    }
    .padding(20)
    .frame(width: 460)
  }

  private func chooseAttachment(_ target: AttachmentTarget, supportsImages: Bool) {
    guard readingAttachment == nil, canPrepareAttachment(target) else { return }
    let panel = NSOpenPanel()
    panel.title = NSLocalizedString("Attach File", comment: "Chat attachment picker")
    let textTypes: [UTType] = [.plainText] + (UTType(filenameExtension: "md").map { [$0] } ?? [])
    panel.allowedContentTypes = textTypes + (supportsImages ? [.jpeg, .png] : [])
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    _ = prepareAttachment(url, target: target)
  }

  private func prepareAttachment(_ url: URL, target: AttachmentTarget) -> Bool {
    guard readingAttachment == nil, canPrepareAttachment(target) else { return false }
    let supportsImages: Bool
    switch target {
    case .agent: supportsImages = selectedProvider?.supportsImageInput == true
    case .session: supportsImages = store.currentModelSupportsImages
    }
    let fileExtension = url.pathExtension.lowercased()
    let image = ["jpg", "jpeg", "png"].contains(fileExtension)
    let text = ["md", "markdown"].contains(fileExtension)
      || UTType(filenameExtension: fileExtension)?.conforms(to: .plainText) == true
    guard image ? supportsImages : text else {
      store.error = NSLocalizedString(supportsImages ? "Choose a text, Markdown, JPEG, or PNG file."
        : "Choose a text or Markdown file for this model.", comment: "Unsupported chat attachment")
      return false
    }
    store.error = nil
    readingAttachment = target
    Task {
      defer { readingAttachment = nil }
      do {
        let attachment = try await Task.detached(priority: .userInitiated) {
          try image ? ChatAttachmentDraft.loadImage(url) : ChatAttachmentDraft.loadDocument(url)
        }.value
        guard canPrepareAttachment(target) else { return }
        setAttachment(attachment, target: target)
      } catch {
        if isCurrentAttachmentTarget(target) { store.error = ChatStore.describe(error) }
      }
    }
    return true
  }

  private func canPrepareAttachment(_ target: AttachmentTarget) -> Bool {
    guard store.ready, !store.busy, isCurrentAttachmentTarget(target) else { return false }
    switch target {
    case .agent: return selectedProvider != nil && store.newChatAttachment == nil
    case .session: return store.canAttachDocument && store.draftAttachment == nil
    }
  }

  private func setAttachment(_ attachment: ChatAttachmentDraft, target: AttachmentTarget) {
    switch target {
    case .agent(let id):
      guard store.newChatAttachment == nil, selectedProvider != nil,
        attachment.image == nil || selectedProvider?.supportsImageInput == true else { return }
      store.setNewChatAttachment(attachment, agentID: id)
    case .session(let id):
      guard store.draftAttachment == nil else { return }
      store.setDraftAttachment(attachment, sessionID: id)
    }
  }

  private func isCurrentAttachmentTarget(_ target: AttachmentTarget) -> Bool {
    switch target {
    case .agent(let id): return store.selectedSessionID == nil && store.selectedAgentID == id
    case .session(let id): return store.selectedSessionID == id
    }
  }

  private func workspaceName(_ path: String) -> String {
    let name = URL(fileURLWithPath: path).lastPathComponent
    return name.isEmpty ? path : name
  }

  private func canExportTranscript(_ session: ChatSession) -> Bool {
    store.selectedSession.map(ChatStore.SessionScope.init) == ChatStore.SessionScope(session)
      && store.historySessionID == session.id && !store.loadingHistory && !store.messages.isEmpty
  }

  private func transcriptExportMenu(_ session: ChatSession) -> some View {
    Menu {
      Button("Markdown (.md)") { exportTranscript(session, as: .markdown) }
      Button("Plain Text (.txt)") { exportTranscript(session, as: .text) }
      Button("HTML (.html)") { exportTranscript(session, as: .html) }
    } label: {
      Label("Share Conversation", systemImage: "square.and.arrow.up").labelStyle(.iconOnly)
    }
    .menuStyle(.borderlessButton)
    .help("Export Transcript")
    .disabled(!canExportTranscript(session))
  }

  private func exportTranscript(_ session: ChatSession, as format: TranscriptFormat) {
    guard canExportTranscript(session) else { return }
    let messages = store.messages
    let panel = NSSavePanel()
    panel.title = NSLocalizedString("Export Transcript", comment: "")
    panel.message = NSLocalizedString("Save the text of the currently loaded messages.", comment: "")
    panel.nameFieldStringValue = "DeepChat Transcript.\(format.rawValue)"
    panel.allowedContentTypes = [format.contentType]
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do {
      try format.render(title: session.displayTitle, messages: messages)
        .write(to: url, atomically: true, encoding: .utf8)
    } catch {
      store.error = NSLocalizedString("Couldn’t save the transcript to the chosen location.", comment: "")
    }
  }

  private func queuedEditNotice(_ session: ChatSession) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      if let edit = store.pendingQueueEdit {
        if store.queueEditFromEarlierGeneration {
          Label("The saved edit belongs to earlier history. Its status could not be confirmed.",
            systemImage: "exclamationmark.circle")
        } else {
          Label(store.queueEditConflicted ? "Queue changed. The edit was not applied." : "Queue edit not confirmed.",
            systemImage: "exclamationmark.circle")
        }
        DisclosureGroup("Saved Edit") {
          ScrollView {
            Text(verbatim: edit.text)
              .textSelection(.enabled)
              .frame(maxWidth: .infinity, alignment: .leading)
          }
          .frame(maxHeight: 80)
          .fixedSize(horizontal: false, vertical: true)
        }
      } else {
        Label("The saved queue edit could not be read.", systemImage: "exclamationmark.circle")
      }
      HStack {
        if store.canCheckQueuedEdit {
          Button(store.checkingQueueEdit ? "Checking…" : "Check Edit Status") {
            Task { await store.checkQueuedEdit(session) }
          }
        }
        Button("Discard Saved Edit…") { discardingQueueEditFor = session }
      }
      .disabled(store.busy || store.checkingQueueEdit)
    }
    .font(.caption)
    .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
    .padding(.horizontal, 26)
  }

  private func composerState(_ session: ChatSession, isLoading: Bool) -> ChatComposer.State {
    if isLoading { return .disabled }
    if store.generating || store.compacting { return .streaming }
    if session.isArchived { return .disabled }
    return store.submitting ? .sending : .ready
  }

  private func emptyState(_ title: LocalizedStringKey, icon: String) -> some View {
    VStack(spacing: 12) {
      Image(systemName: icon).font(.largeTitle).accessibilityHidden(true)
      Text(title).font(.headline)
      if store.ready, store.providers.isEmpty {
        Button("Model Providers…") { showsProviders = true }
      } else if !store.ready {
        Button("Reconnect") { Task { await store.reconnect() } }
      }
    }
    .foregroundStyle(.secondary)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private func errorBanner(_ error: String) -> some View {
    HStack {
      Image(systemName: "exclamationmark.triangle").accessibilityHidden(true)
      Text(verbatim: error).textSelection(.enabled)
      Spacer()
      Button { store.error = nil } label: { Image(systemName: "xmark") }
        .buttonStyle(.borderless)
        .accessibilityLabel("Dismiss error")
    }
    .padding(10)
    .background(.quaternary)
  }
}

private struct WatchIdentity: Equatable {
  let session: String?
  let revision: Int
  let ready: Bool
}
