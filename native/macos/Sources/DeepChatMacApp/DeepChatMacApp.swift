import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI
import UniformTypeIdentifiers

@main
struct DeepChatMacApp: App {
  @NSApplicationDelegateAdaptor private var delegate: PreviewDelegate
  @StateObject private var store = ChatStore()
  @ObservedObject private var prefs = AppPreferences.shared
  @ObservedObject private var settingsRouter = SettingsRouter.shared
  @State private var showsImportedTranscripts = false

  var body: some Scene {
    WindowGroup("DeepChat") {
      ChatWindow(store: store, acp: store.acp, prefs: prefs, settingsRouter: settingsRouter)
        .frame(minWidth: 740, idealWidth: 1120, minHeight: 500, idealHeight: 740)
        .preferredColorScheme(prefs.appearance.colorScheme)
        .chatAllowsGlass(prefs.useLiquidGlass)
        .chatFontScale(prefs.fontScale.multiplier)
        .chatFontFamilies(body: prefs.fontFamily, code: prefs.codeFontFamily)
        .chatIsChinese(prefs.isChinese)
        .background(MacWindowConfigurator(autosaveName: "DeepChatMainWindow", appearance: prefs.appearance))
        .onAppear { prefs.applyContentProtectionToAllWindows() }
        .sheet(isPresented: $showsImportedTranscripts) {
          ImportedTranscriptsSheet(profile: Result { try LocalHost.profileURL() })
        }
        .task {
          delegate.host = store.host
          delegate.acp = store.acp
          delegate.menuBar.attach(store: store, prefs: prefs)
          DesktopNotificationCenter.shared.activateIfPossible()
          let chatStore = store
          DesktopNotificationCenter.shared.onSelectSession = { [weak chatStore] sessionID in
            if let session = chatStore?.sessions.first(where: { $0.id == sessionID }) {
              chatStore?.selectSession(session)
            }
          }
          await store.open()
        }
    }
    .windowStyle(.hiddenTitleBar)
    .commands {
      CommandGroup(replacing: .appSettings) {
        Button(prefs.text("Settings…", zh: "设置…")) {
          if settingsRouter.isPresented {
            settingsRouter.close()
          } else {
            settingsRouter.open(settingsRouter.selectedPane)
          }
        }
        .keyboardShortcut(",", modifiers: .command)
      }
      CommandGroup(replacing: .newItem) {
        Button(prefs.text("Imported Transcripts…", zh: "导入的只读记录…")) {
          showsImportedTranscripts = true
        }
      }
      ChatCommands(prefs: prefs)
    }

    Settings {
      SettingsWindowView(store: store, prefs: prefs, router: settingsRouter)
        .preferredColorScheme(prefs.appearance.colorScheme)
        .chatAllowsGlass(prefs.useLiquidGlass)
        .chatFontScale(prefs.fontScale.multiplier)
        .chatFontFamilies(body: prefs.fontFamily, code: prefs.codeFontFamily)
        .chatIsChinese(prefs.isChinese)
    }
  }
}

private struct ChatWindowActions {
  let newChat: (() -> Void)?
  let search: (() -> Void)?
  let find: (() -> Void)?
  let toggleSidebar: (() -> Void)?
  let toggleInspector: (() -> Void)?
  let openTerminal: (() -> Void)?
  let selectQuickSession: ((Int) -> Void)?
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
  @ObservedObject var prefs: AppPreferences

  var body: some Commands {
    CommandMenu(prefs.text("Chat", zh: "对话")) {
      Button(prefs.text("New Chat", zh: "新建对话")) { actions?.newChat?() }
        .keyboardShortcut("n")
        .disabled(actions?.newChat == nil)
      Button(prefs.text("Command Palette…", zh: "命令面板 / 搜索对话…")) { actions?.search?() }
        .keyboardShortcut("k")
        .disabled(actions?.search == nil)
      Button(prefs.text("Find in Conversation", zh: "在当前对话中查找")) { actions?.find?() }
        .keyboardShortcut("f")
        .disabled(actions?.find == nil)
      Divider()
      ForEach(1...9, id: \.self) { index in
        Button(prefs.text("Jump to Chat \(index)", zh: "切换到第 \(index) 个对话")) {
          actions?.selectQuickSession?(index - 1)
        }
        .keyboardShortcut(KeyEquivalent(Character("\(index)")), modifiers: .command)
        .disabled(actions?.selectQuickSession == nil)
      }
    }

    CommandMenu(prefs.text("View", zh: "视图")) {
      Button(prefs.text("Toggle Sidebar", zh: "展开 / 收起侧栏")) { actions?.toggleSidebar?() }
        .keyboardShortcut("s", modifiers: [.command, .option])
        .disabled(actions?.toggleSidebar == nil)
      Button(prefs.text("Toggle Workspace Inspector", zh: "展开 / 收起工作区面板")) { actions?.toggleInspector?() }
        .keyboardShortcut("b", modifiers: [.command, .option])
        .disabled(actions?.toggleInspector == nil)
      Button(prefs.text("Toggle Workspace Terminal", zh: "打开 / 切换工作区终端")) { actions?.openTerminal?() }
        .keyboardShortcut("t", modifiers: [.command, .option])
        .disabled(actions?.openTerminal == nil)
      Divider()
      Button(prefs.text("Increase Font Size", zh: "放大字体")) { prefs.zoomIn() }
        .keyboardShortcut("+", modifiers: .command)
      Button(prefs.text("Decrease Font Size", zh: "缩小字体")) { prefs.zoomOut() }
        .keyboardShortcut("-", modifiers: .command)
      Button(prefs.text("Actual Font Size", zh: "重置字体大小")) { prefs.resetZoom() }
        .keyboardShortcut("0", modifiers: .command)
    }
  }
}

@MainActor
private final class PreviewDelegate: NSObject, NSApplicationDelegate {
  var host: LocalHost?
  weak var acp: ACPChatStore?
  let menuBar = MenuBarController()

  func applicationDidFinishLaunching(_ notification: Notification) {
    NSApp.setActivationPolicy(.regular)
    NSApp.activate(ignoringOtherApps: true)
  }

  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    !AppPreferences.shared.showMenuBarExtra
  }

  func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
    if !flag {
      for window in NSApp.windows where window.canBecomeMain {
        window.makeKeyAndOrderFront(nil)
      }
    }
    return true
  }

  func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
    guard let host else { return .terminateNow }
    let finish: @Sendable () -> Void = {
      host.shutdown { DispatchQueue.main.async { NSApp.reply(toApplicationShouldTerminate: true) } }
    }
    if let acp { acp.shutdown(finish) } else { finish() }
    return .terminateLater
  }
}

private struct QuestionIdentity: Hashable {
  let sessionID: String
  let requestID: String
}

struct ChatWindow: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var acp: ACPChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject var settingsRouter: SettingsRouter
  @ObservedObject private var skillLibrary = SkillLibraryStore.shared
  @ObservedObject private var acpRegistry = ACPRegistryStore.shared
  @StateObject private var mentionController = ComposerMentionController()
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  @State private var showsSidebar = true
  @State private var showsWorkspaceFiles = false
  @State private var inspectorTab: WorkspaceFilesView.InspectorTab = .files
  @State private var previewArtifact: ChatArtifactPreview?
  @State private var inspectorWidth: CGFloat = 340
  @State private var inspectorExpanded = false
  @State private var floatingChatOpen = false
  @State private var floatingChatOffset: CGSize = .zero
  @GestureState private var floatingChatDrag: CGSize = .zero
  @State private var showsCommandPalette = false
  @State private var newChatModel: ChatModel?
  @State private var newChatAllowsQuestions = false
  @State private var workspaceListing: ChatStore.WorkspaceListingChoice?
  @State private var memoryUsageSession: ChatSession?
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
  @State private var showsFind = false
  @State private var findFocusRequest: UInt64 = 0

  var body: some View {
    let watch = WatchIdentity(session: store.selectedSessionID, revision: store.watchVersion, ready: store.ready)
    ZStack {
      if settingsRouter.isPresented {
        SettingsWindowView(
          store: store,
          prefs: prefs,
          router: settingsRouter,
          onReturnToChat: { settingsRouter.close() },
          topSafeInset: 38
        )
        .ignoresSafeArea(.container, edges: .top)
        .transition(.opacity)
      } else {
        mainChatWorkspace
      }

      if showsCommandPalette {
        CommandPaletteOverlay(
          sessions: store.sessions,
          pinnedIDs: store.pinnedSessionIDs ?? [],
          actions: commandPaletteActions,
          onSelectSession: {
            settingsRouter.close()
            store.selectSession($0)
          },
          onDismiss: { showsCommandPalette = false }
        )
        .transition(.opacity)
        .zIndex(50)
      }
    }
    .animation(reduceMotion ? nil : ChatMotion.hover, value: settingsRouter.isPresented)
    .animation(reduceMotion ? nil : ChatMotion.hover, value: showsCommandPalette)
    .focusedSceneValue(\.chatWindowActions, ChatWindowActions(
      newChat: store.ready && !store.busy ? { beginNewChat() } : nil,
      search: store.ready ? { showsCommandPalette.toggle() } : nil,
      find: canFind ? { openFind() } : nil,
      toggleSidebar: {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsSidebar.toggle() }
      },
      toggleInspector: workspaceContextID != nil ? {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsWorkspaceFiles.toggle() }
      } : nil,
      openTerminal: workspaceContextID != nil ? { toggleWorkspaceTerminal() } : nil,
      selectQuickSession: store.ready ? { idx in
        let list = quickJumpSessions
        if list.indices.contains(idx) {
          settingsRouter.closePluginsHub()
          store.selectSession(list[idx])
        }
      } : nil
    ))
    .task(id: watch) {
      await store.watch(watch.session, revision: watch.revision)
    }
    .sheet(item: $skillReview) { review in reviewSkill(review) }
    .sheet(item: $memoryUsageSession) { session in
      if store.ready, let agentID = session.agentId,
        store.selectedSession.map(ChatStore.SessionScope.init) == ChatStore.SessionScope(session),
        store.selectedSession?.agentId == agentID {
        MemoryUsageSheet(host: store.host, prefs: prefs, agentID: agentID, session: session)
      }
    }
    .onChange(of: store.ready) { if !$0 { memoryUsageSession = nil } }
    .onChange(of: store.generating) { isGenerating in
      if !isGenerating, let session = store.selectedSession, !store.messages.isEmpty {
        if let failure = store.failure, !failure.isEmpty {
          NotificationHookStore.shared.dispatch(
            event: .turnFailed,
            title: session.displayTitle,
            sessionId: session.id,
            status: failure
          )
        } else {
          DesktopNotificationCenter.shared.notifyIfInactive(
            title: session.displayTitle,
            body: prefs.text("Response is ready.", zh: "回复已生成完成。"),
            sessionID: session.id
          )
          NotificationHookStore.shared.dispatch(
            event: .turnCompleted,
            title: session.displayTitle,
            sessionId: session.id,
            status: "ok"
          )
        }
      }
    }
    .onChange(of: store.questions.first?.id) { id in
      if id != nil, let session = store.selectedSession {
        DesktopNotificationCenter.shared.notifyIfInactive(
          title: session.displayTitle,
          body: prefs.text("Agent asked a question.", zh: "智能体发起了提问，等待你的确认。"),
          sessionID: session.id
        )
      }
    }
    .onChange(of: store.approvals.first?.id) { id in
      if id != nil, let session = store.selectedSession {
        DesktopNotificationCenter.shared.notifyIfInactive(
          title: session.displayTitle,
          body: prefs.text("A tool call requires your approval.", zh: "有工具调用请求需要你的审批。"),
          sessionID: session.id
        )
        NotificationHookStore.shared.dispatch(
          event: .approvalRequested,
          title: session.displayTitle,
          sessionId: session.id,
          status: "approval_required"
        )
      }
    }
    .onChange(of: store.draftWorkspaceChoice) { _ in
      workspaceListing = nil
      mentionController.resetForContextChange()
    }
    .onChange(of: store.ready) { ready in
      workspaceListing = nil
      mentionController.invalidateMCPCache()
      if ready {
        ScheduledTaskStore.shared.startScheduler(with: store)
      }
    }
    .onAppear {
      if store.ready {
        ScheduledTaskStore.shared.startScheduler(with: store)
      }
    }
    .onChange(of: store.selectedAgentID) { _ in
      workspaceListing = nil
      newChatModel = nil
      mentionController.resetForContextChange()
      if let review = skillReview, !isCurrentAttachmentTarget(review.target) { skillReview = nil }
    }
    .onChange(of: store.selectedSessionID) { id in
      if id != nil { acp.selectedID = nil }
      workspaceListing = nil
      mentionController.resetForContextChange()
      showsFind = false
      releasingDraftFor = nil
      discardingQueueEditFor = nil
      memoryUsageSession = nil
      skillReview = nil
      previewArtifact = nil
      inspectorExpanded = false
      floatingChatOpen = false
      floatingChatOffset = .zero
      if inspectorTab == .preview { inspectorTab = .files }
    }
    .onChange(of: showsWorkspaceFiles) { isOpen in
      if !isOpen {
        inspectorExpanded = false
        floatingChatOpen = false
        floatingChatOffset = .zero
      }
    }
    .onChange(of: store.selectedSession?.generation ?? 0) { _ in
      showsFind = false
      releasingDraftFor = nil
      discardingQueueEditFor = nil
      memoryUsageSession = nil
    }
    .alert(
      prefs.text("Delete Chat?", zh: "删除此对话？"),
      isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
      presenting: deleting
    ) { session in
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
      Button(prefs.text("Delete Chat", zh: "删除"), role: .destructive) {
        Task {
          do { try await store.deleteSession(session) }
          catch { store.error = ChatStore.describe(error) }
        }
      }
    } message: { session in
      Text(verbatim: prefs.text(
        "“\(session.displayTitle)” and its messages will be permanently deleted.",
        zh: "“\(session.displayTitle)”及其所有消息将被永久删除。"
      ))
    }
    .confirmationDialog(
      prefs.text("Unlock This Draft?", zh: "解锁此草稿？"),
      isPresented: Binding(get: { releasingDraftFor != nil }, set: { if !$0 { releasingDraftFor = nil } }),
      titleVisibility: .visible,
      presenting: releasingDraftFor
    ) { session in
      Button(prefs.text("Unlock Draft", zh: "解锁草稿")) { store.releaseUnconfirmedDraft(session) }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: { _ in
      Text(verbatim: prefs.text(
        "The original message may already have been received. Unlocking does not send it again. Check the conversation before sending.",
        zh: "原消息可能已被宿主接收。解锁不会重发消息，请先确认对话历史后再发送。"
      ))
    }
    .confirmationDialog(
      prefs.text("Discard Saved Queue Edit?", zh: "丢弃保存的队列编辑？"),
      isPresented: Binding(get: { discardingQueueEditFor != nil }, set: { if !$0 { discardingQueueEditFor = nil } }),
      titleVisibility: .visible,
      presenting: discardingQueueEditFor
    ) { session in
      Button(prefs.text("Discard Saved Edit", zh: "丢弃副本"), role: .destructive) { store.discardQueuedEdit(session) }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: { _ in
      Text(verbatim: prefs.text(
        "This only discards the local copy. It does not change the queue or undo an edit already accepted by the host.",
        zh: "仅丢弃本地副本，不会改变宿主队列或撤销已接受的编辑。"
      ))
    }
    .sheet(item: $renaming) { session in
      VStack(alignment: .leading, spacing: 16) {
        Text(verbatim: prefs.text("Rename Chat", zh: "重命名对话")).font(.headline)
        TextField(prefs.text("Chat Name", zh: "对话标题"), text: $newTitle)
          .textFieldStyle(.roundedBorder)
        HStack {
          Spacer()
          Button(prefs.text("Cancel", zh: "取消")) { renaming = nil }.keyboardShortcut(.cancelAction)
          Button(prefs.text("Save", zh: "保存")) {
            let title = newTitle
            renaming = nil
            Task {
              do { try await store.renameSession(session, title: title) }
              catch { store.error = ChatStore.describe(error) }
            }
          }
          .buttonStyle(.borderedProminent)
          .keyboardShortcut(.defaultAction)
          .disabled(newTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
      }
      .padding(20)
      .frame(width: 380)
    }
  }

  private var inspectorFloatingBottomClearance: CGFloat {
    switch inspectorTab {
    case .terminal: return 42
    case .files: return 54
    case .preview, .info: return 16
    }
  }

  private func toggleInspectorExpanded() {
    withAnimation(reduceMotion ? nil : ChatMotion.transition) {
      inspectorExpanded.toggle()
      floatingChatOpen = false
      floatingChatOffset = .zero
    }
  }

  private func restoreSplitFromExpanded() {
    withAnimation(reduceMotion ? nil : ChatMotion.transition) {
      inspectorExpanded = false
      floatingChatOpen = false
      floatingChatOffset = .zero
    }
  }

  private var mainChatWorkspace: some View {
    HStack(spacing: 0) {
      if showsSidebar {
        sidebar
          .frame(width: ChatMetrics.sidebarWidth)
          .transition(.move(edge: .leading))
      }

      let panelShape = RoundedRectangle(cornerRadius: 12, style: .continuous)
      let inspectorOpen = store.ready && showsWorkspaceFiles && workspaceContextID != nil

      Group {
        if let activeHubTab = settingsRouter.activePluginsHubTab {
          PluginsHubView(
            store: store,
            prefs: prefs,
            activeTab: Binding(
              get: { settingsRouter.activePluginsHubTab ?? activeHubTab },
              set: { settingsRouter.activePluginsHubTab = $0 }
            ),
            leadingInset: showsSidebar ? 0 : 124,
            onOpenACPSettings: { settingsRouter.open(.acp) },
            onReturnToChat: { settingsRouter.closePluginsHub() }
          )
          .overlay(alignment: .topLeading) {
            if !showsSidebar {
              collapsedSidebarControls
                .padding(.leading, 72)
                .frame(height: ChatMetrics.headerHeight)
            }
          }
        } else {
          GeometryReader { geo in
            let liveOffset = CGSize(
              width: floatingChatOffset.width + floatingChatDrag.width,
              height: floatingChatOffset.height + floatingChatDrag.height
            )
            let layout = InspectorPanelLayout.compute(
              containerSize: geo.size,
              inspectorOpen: inspectorOpen,
              inspectorExpanded: inspectorExpanded,
              preferredInspectorWidth: inspectorWidth,
              headerHeight: ChatMetrics.headerHeight,
              bottomClearance: inspectorFloatingBottomClearance,
              floatingOffset: liveOffset
            )
            let isFullscreen = layout.isFullscreen
            let floatingCardShape = RoundedRectangle(cornerRadius: 14, style: .continuous)

            ZStack(alignment: .topLeading) {
              // Single Chat layer instance: docked left in split mode; floating draggable card over expanded workspace.
              VStack(spacing: 0) {
                if isFullscreen {
                  floatingChatHeader(containerSize: geo.size)
                  Divider().opacity(0.6)
                }
                if let error = store.error ?? acp.error, store.ready { errorBanner(error) }
                if !store.ready {
                  if store.busy {
                    VStack(spacing: 12) {
                      ProgressView()
                      Text(verbatim: prefs.text("Starting DeepChat engine…", zh: "正在启动 DeepChat 本地引擎…"))
                        .font(.callout)
                        .foregroundStyle(ChatPalette.secondaryText)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                  } else {
                    disconnectedState
                  }
                } else if let session = store.selectedSession {
                  chat(session, isFloating: isFullscreen)
                } else if acp.selected != nil || acp.selectedSender != nil {
                  ACPChatView(
                    chats: acp,
                    store: store,
                    prefs: prefs,
                    conversation: acp.selected,
                    workspaceURL: store.newChatWorkspace.path.map(URL.init(fileURLWithPath:)),
                    showsSidebar: showsSidebar,
                    showsFind: $showsFind,
                    findFocusRequest: findFocusRequest,
                    collapsedLeading: { collapsedSidebarControls },
                    senderMenu: { newChatAgentMenu },
                    workspaceMenu: { newChatWorkspaceMenu }
                  )
                } else {
                  newChatPage(isFloating: isFullscreen)
                }
              }
              .frame(
                width: isFullscreen ? layout.floatingCardSize.width : layout.splitChatWidth,
                height: isFullscreen ? layout.floatingCardSize.height : geo.size.height
              )
              .background(ChatPalette.canvas)
              .clipShape(RoundedRectangle(cornerRadius: isFullscreen ? 14 : 0, style: .continuous))
              .overlay {
                if isFullscreen && floatingChatOpen {
                  floatingCardShape
                    .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                    .allowsHitTesting(false)
                }
              }
              .shadow(
                color: (isFullscreen && floatingChatOpen) ? ChatPalette.ambientShadow.opacity(1.6) : .clear,
                radius: (isFullscreen && floatingChatOpen) ? 22 : 0,
                y: (isFullscreen && floatingChatOpen) ? 10 : 0
              )
              .shadow(
                color: (isFullscreen && floatingChatOpen) ? ChatPalette.subtleShadow : .clear,
                radius: (isFullscreen && floatingChatOpen) ? 4 : 0,
                y: (isFullscreen && floatingChatOpen) ? 2 : 0
              )
              .offset(
                x: isFullscreen ? layout.floatingCardOrigin.x : 0,
                y: isFullscreen ? layout.floatingCardOrigin.y : 0
              )
              .scaleEffect(isFullscreen && !floatingChatOpen ? 0.94 : 1, anchor: .bottomTrailing)
              .opacity(isFullscreen && !floatingChatOpen ? 0 : 1)
              .allowsHitTesting(!isFullscreen || floatingChatOpen)
              .zIndex(isFullscreen && floatingChatOpen ? 2 : 0)

              // Single Inspector instance: docked right in split mode; expands to 100% canvas when fullscreen.
              if inspectorOpen, let id = workspaceContextID {
                let target = store.selectedSessionID.map(AttachmentTarget.session)
                  ?? store.selectedAgentID.map(AttachmentTarget.agent)
                WorkspaceFilesView(
                  contextID: id,
                  suggestedDirectory: suggestedWorkspaceDirectory,
                  sessionInfo: currentInspectorInfo,
                  activeTab: $inspectorTab,
                  artifact: $previewArtifact,
                  isExpanded: isFullscreen,
                  leadingInset: (isFullscreen && !showsSidebar) ? 124 : 0,
                  onToggleExpand: { toggleInspectorExpanded() },
                  onOpenMemoryUsage: (store.memoryViewsSupported && store.selectedSession?.agentId != nil)
                    ? { memoryUsageSession = store.selectedSession } : nil,
                  onInsertToChat: { snippet in insertSnippetIntoDraft(snippet) },
                  canAttach: readingAttachment == nil && (store.selectedSessionID == nil
                    ? selectedProvider != nil && !store.busy && store.newChatAttachment == nil
                    : store.canAttachDocument && store.draftAttachment == nil),
                  onAttach: { contextID, attachment in
                    guard showsWorkspaceFiles, workspaceContextID == contextID, let target,
                      isCurrentAttachmentTarget(target), readingAttachment == nil else { return }
                    setAttachment(attachment, target: target)
                    if inspectorExpanded && !floatingChatOpen {
                      withAnimation(reduceMotion ? nil : ChatMotion.transition) {
                        floatingChatOpen = true
                      }
                    }
                  },
                  onClose: {
                    withAnimation(reduceMotion ? nil : ChatMotion.control) {
                      showsWorkspaceFiles = false
                      inspectorExpanded = false
                      floatingChatOpen = false
                      floatingChatOffset = .zero
                    }
                  }
                )
                .id(id)
                .frame(width: layout.splitInspectorWidth, height: geo.size.height)
                .overlay(alignment: .leading) {
                  if !isFullscreen {
                    ZStack(alignment: .leading) {
                      Rectangle()
                        .fill(ChatPalette.separator.opacity(0.6))
                        .frame(width: 1)
                        .allowsHitTesting(false)
                      InspectorResizeHandle(
                        width: $inspectorWidth,
                        minWidth: layout.minInspectorWidth,
                        maxWidth: layout.maxInspectorWidth
                      )
                      .offset(x: -3)
                    }
                  }
                }
                .offset(x: isFullscreen ? 0 : layout.splitChatWidth, y: 0)
                .zIndex(1)
                .transition(.move(edge: .trailing))
              }

              // Compact Floating Chat Pill shown over expanded workspace when floating chat card is minimized.
              if isFullscreen && !floatingChatOpen {
                floatingChatPill
                  .padding(.trailing, 16)
                  .padding(.bottom, inspectorFloatingBottomClearance)
                  .frame(width: geo.size.width, height: geo.size.height, alignment: .bottomTrailing)
                  .zIndex(3)
                  .transition(.opacity.combined(with: .scale(scale: 0.92, anchor: .bottomTrailing)))
              }
            }
            .overlay(alignment: .topLeading) {
              if isFullscreen && !showsSidebar {
                collapsedSidebarControls
                  .padding(.leading, 72)
                  .frame(height: ChatMetrics.headerHeight)
              }
            }
          }
        }
      }
      .frame(minWidth: 440, maxWidth: .infinity, maxHeight: .infinity)
      .background(ChatPalette.canvas)
      .clipShape(panelShape)
      .overlay {
        panelShape
          .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          .allowsHitTesting(false)
      }
      .shadow(color: ChatPalette.subtleShadow, radius: 3, y: 1)
      .padding(.top, 6)
      .padding(.trailing, 6)
      .padding(.bottom, 6)
      .padding(.leading, showsSidebar ? 0 : 6)
    }
    .background(ChatPalette.sidebarSurface)
    .ignoresSafeArea(.container, edges: .top)
    .animation(reduceMotion ? nil : ChatMotion.transition, value: showsSidebar)
    .animation(reduceMotion ? nil : ChatMotion.transition, value: showsWorkspaceFiles)
    .animation(reduceMotion ? nil : ChatMotion.transition, value: inspectorExpanded)
    .animation(reduceMotion ? nil : ChatMotion.transition, value: floatingChatOpen)
  }

  private var floatingChatTitle: String {
    if let session = store.selectedSession {
      return session.displayTitle
    }
    return prefs.text("New Chat", zh: "新建对话")
  }

  private var floatingChatNeedsAttention: Bool {
    !store.approvals.isEmpty || !store.questions.isEmpty
  }

  private var floatingChatPill: some View {
    HStack(spacing: 0) {
      Button {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) {
          floatingChatOpen = true
        }
      } label: {
        HStack(spacing: 8) {
          if floatingChatNeedsAttention {
            Image(systemName: "exclamationmark.circle.fill")
              .font(.system(size: 13, weight: .semibold))
              .foregroundStyle(ChatPalette.warning)
          } else if store.generating {
            ProgressView()
              .controlSize(.small)
              .scaleEffect(0.72)
              .frame(width: 14, height: 14)
          } else {
            Image(systemName: "bubble.left.and.bubble.right.fill")
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(Color.accentColor)
          }

          VStack(alignment: .leading, spacing: 1) {
            Text(verbatim: floatingChatTitle)
              .font(.system(size: 12, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
              .lineLimit(1)
              .truncationMode(.tail)
            Text(verbatim: floatingChatNeedsAttention
              ? prefs.text("Action needed · Tap to open chat", zh: "等待确认 · 点击展开悬浮对话")
              : (store.generating
                ? prefs.text("Responding… · Tap to open chat", zh: "正在回复… · 点击展开悬浮对话")
                : prefs.text("Floating Chat", zh: "悬浮对话")))
              .font(.system(size: 10))
              .foregroundStyle(floatingChatNeedsAttention ? ChatPalette.warning : ChatPalette.secondaryText)
              .lineLimit(1)
          }
          .frame(maxWidth: 180, alignment: .leading)

          Image(systemName: "chevron.up")
            .font(.system(size: 10, weight: .semibold))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        .padding(.leading, 12)
        .padding(.trailing, 10)
        .padding(.vertical, 7)
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .help(prefs.text("Open Floating Chat", zh: "展开悬浮对话窗口"))

      Rectangle()
        .fill(ChatPalette.separator.opacity(0.6))
        .frame(width: 1, height: 22)

      Button {
        restoreSplitFromExpanded()
      } label: {
        Image(systemName: "rectangle.split.2x1")
          .font(.system(size: 12, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 34, height: 36)
          .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .help(prefs.text("Restore Split View", zh: "还原分屏视图"))
    }
    .background(.regularMaterial, in: Capsule())
    .background(ChatPalette.elevatedSurface.opacity(0.86), in: Capsule())
    .overlay {
      Capsule()
        .strokeBorder(
          floatingChatNeedsAttention ? ChatPalette.warning.opacity(0.45) : ChatPalette.subtleBorder,
          lineWidth: 1
        )
        .allowsHitTesting(false)
    }
    .shadow(color: ChatPalette.ambientShadow.opacity(1.5), radius: 14, y: 6)
    .shadow(color: ChatPalette.subtleShadow, radius: 3, y: 1)
  }

  private func floatingChatHeader(containerSize: CGSize) -> some View {
    HStack(spacing: 8) {
      HStack(spacing: 7) {
        if floatingChatNeedsAttention {
          Image(systemName: "exclamationmark.circle.fill")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(ChatPalette.warning)
        } else if store.generating {
          ProgressView()
            .controlSize(.small)
            .scaleEffect(0.7)
            .frame(width: 13, height: 13)
        } else {
          Image(systemName: "bubble.left.and.bubble.right.fill")
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(Color.accentColor)
        }

        Text(verbatim: floatingChatTitle)
          .font(.system(size: 12.5, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
          .truncationMode(.tail)

        Spacer(minLength: 4)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
      .contentShape(Rectangle())
      .gesture(
        DragGesture(minimumDistance: 2)
          .updating($floatingChatDrag) { value, state, _ in
            state = value.translation
          }
          .onEnded { value in
            let proposed = CGSize(
              width: floatingChatOffset.width + value.translation.width,
              height: floatingChatOffset.height + value.translation.height
            )
            let clamped = InspectorPanelLayout.compute(
              containerSize: containerSize,
              inspectorOpen: true,
              inspectorExpanded: true,
              preferredInspectorWidth: inspectorWidth,
              headerHeight: ChatMetrics.headerHeight,
              bottomClearance: inspectorFloatingBottomClearance,
              floatingOffset: proposed
            ).clampedFloatingOffset
            floatingChatOffset = clamped
          }
      )

      if canFind {
        HeaderIconButton(
          systemImage: "magnifyingglass",
          isActive: showsFind,
          help: prefs.text("Find in Conversation (⌘F)", zh: "在对话中查找 (⌘F)")
        ) {
          if showsFind { showsFind = false } else { openFind() }
        }
      }
      HeaderIconButton(
        systemImage: "rectangle.split.2x1",
        help: prefs.text("Restore Split View", zh: "还原分屏视图")
      ) {
        restoreSplitFromExpanded()
      }
      HeaderIconButton(
        systemImage: "chevron.down",
        help: prefs.text("Minimize Floating Chat", zh: "收起悬浮对话")
      ) {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) {
          floatingChatOpen = false
        }
      }
    }
    .padding(.horizontal, 12)
    .frame(height: 38)
    .background(ChatPalette.sidebarSurface)
  }

  private var disconnectedState: some View {
    VStack(spacing: 16) {
      ZStack {
        Circle().fill(ChatPalette.mutedSurface).frame(width: 56, height: 56)
        Image(systemName: "bolt.slash")
          .font(.system(size: 22, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
      }
      VStack(spacing: 6) {
        Text(verbatim: prefs.text("DeepChat host is not connected", zh: "DeepChat 本地宿主未连接"))
          .font(.system(size: 16, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        if let err = store.error, !err.isEmpty {
          Text(verbatim: err)
            .font(.system(size: 12.5))
            .foregroundStyle(ChatPalette.danger)
            .multilineTextAlignment(.center)
            .frame(maxWidth: 420)
            .textSelection(.enabled)
        }
      }
      HStack(spacing: 10) {
        DCPrimaryButton(title: prefs.text("Reconnect", zh: "重新连接"), icon: "arrow.clockwise") {
          Task { await store.reconnect() }
        }
        DCOutlineButton(title: prefs.text("Open Settings", zh: "打开设置"), icon: "gearshape") {
          settingsRouter.open(.about)
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .padding(24)
  }

  private var commandPaletteActions: [CommandPaletteOverlay.QuickAction] {
    var actions: [CommandPaletteOverlay.QuickAction] = [
      .init(id: "new-chat", title: prefs.text("New Chat", zh: "新建对话"), subtitle: prefs.text("Start a fresh conversation", zh: "开启一段新对话"), icon: "square.and.pencil", shortcut: "⌘N", keywords: "new chat create 新建 对话") {
        beginNewChat()
      },
      .init(id: "toggle-sidebar", title: showsSidebar ? prefs.text("Hide Sidebar", zh: "收起侧栏") : prefs.text("Show Sidebar", zh: "展开侧栏"), subtitle: nil, icon: "sidebar.left", shortcut: "⌥⌘S", keywords: "sidebar focus 侧栏") {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsSidebar.toggle() }
      },
      .init(id: "toggle-inspector", title: showsWorkspaceFiles ? prefs.text("Hide Workspace Inspector", zh: "关闭工作区面板") : prefs.text("Show Workspace Inspector", zh: "打开工作区面板"), subtitle: nil, icon: "sidebar.right", shortcut: "⌥⌘B", keywords: "workspace files inspector 工作区 文件") {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsWorkspaceFiles.toggle() }
      },
    ]
    if workspaceContextID != nil {
      actions.append(.init(
        id: "open-terminal",
        title: prefs.text("Open Workspace Terminal", zh: "打开工作区终端"),
        subtitle: prefs.text("Run commands in the active workspace folder", zh: "在当前工作区目录运行终端命令"),
        icon: "terminal",
        shortcut: "⌥⌘T",
        keywords: "terminal shell command bash zsh 终端 命令"
      ) {
        toggleWorkspaceTerminal()
      })
      actions.append(.init(
        id: "open-preview",
        title: prefs.text("Open Artifact Preview", zh: "打开交互预览面板"),
        subtitle: prefs.text("Preview HTML, SVG, and Mermaid code blocks", zh: "在独立沙箱中预览 HTML、SVG 与 Mermaid 图表"),
        icon: "play.rectangle",
        shortcut: nil,
        keywords: "preview artifact html svg mermaid 预览 图表"
      ) {
        inspectorTab = .preview
        withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsWorkspaceFiles = true }
      })
    }
    if let session = store.selectedSession, !session.isArchived,
      !store.compactionBlockedByWork, store.draftAttachment == nil, store.historySessionID == session.id {
      actions.append(.init(
        id: "compact-context",
        title: prefs.text("Compact Conversation Context", zh: "压缩当前对话上下文 (/compact)"),
        subtitle: prefs.text("Summarize earlier turns to free context tokens", zh: "总结历史消息以释放上下文窗口"),
        icon: "arrow.down.right.and.arrow.up.left",
        shortcut: nil,
        keywords: "compact context token summarize 压缩 上下文"
      ) {
        store.updateDraft("/compact", sessionID: session.id)
        Task { await store.send(session) }
      })
    }
    actions.append(contentsOf: [
      .init(id: "settings-providers", title: prefs.text("Model Providers…", zh: "管理模型服务商…"), subtitle: prefs.text("Configure OpenAI, Anthropic, Gemini, DeepSeek, Ollama, or custom APIs", zh: "配置 OpenAI、Anthropic、Gemini、DeepSeek、Ollama 或自定义接口"), icon: "cpu", shortcut: nil, keywords: "provider model api key anthropic gemini 模型 服务商") {
        settingsRouter.open(.providers)
      },
      .init(id: "settings-agents", title: prefs.text("Manage Agents & ACP…", zh: "管理智能体与 ACP…"), subtitle: nil, icon: "sparkles", shortcut: nil, keywords: "agent prompt acp 智能体") {
        settingsRouter.open(.agents)
      },
      .init(id: "settings-scheduled-tasks", title: prefs.text("Scheduled Tasks…", zh: "定时任务…"), subtitle: prefs.text("Manage recurring cron tasks and view run history", zh: "管理 Cron 定时任务并查看后台执行记录"), icon: "calendar.badge.clock", shortcut: nil, keywords: "schedule cron task timer automation 定时 任务 计划 调度") {
        settingsRouter.open(.scheduledTasks)
      },
      .init(id: "hub-plugins", title: prefs.text("Plugins Hub", zh: "插件中心（插件 / 技能 / MCP）"), subtitle: prefs.text("Manage capabilities, Skills library, and MCP servers in main window", zh: "在主窗口管理插件能力、技能库与 MCP 工具服务"), icon: "puzzlepiece.extension", shortcut: nil, keywords: "plugin plugins hub extension skills mcp 插件 技能") {
        settingsRouter.openPluginsHub(.plugins)
      },
      .init(id: "settings-skills", title: prefs.text("Skills Library", zh: "技能库管理"), subtitle: prefs.text("Create and organize reusable /skill Markdown prompts", zh: "创建与管理可复用的 /skill Markdown 技能"), icon: "wand.and.stars", shortcut: nil, keywords: "skills prompt markdown slash 技能") {
        settingsRouter.openPluginsHub(.skills)
      },
      .init(id: "settings-mcp", title: prefs.text("MCP Servers", zh: "MCP 工具服务"), subtitle: prefs.text("Add, toggle, or remove stdio & remote MCP servers", zh: "添加、启停或管理本地 stdio 与远程 MCP 服务"), icon: "server.rack", shortcut: nil, keywords: "mcp server tools stdio sse http 服务") {
        settingsRouter.openPluginsHub(.mcp)
      },
      .init(id: "settings-workspaces", title: prefs.text("Manage Workspaces…", zh: "管理工作区目录…"), subtitle: nil, icon: "folder", shortcut: nil, keywords: "workspace folder 目录 工作区") {
        settingsRouter.open(.workspaces)
      },
      .init(id: "settings-prompts", title: prefs.text("Prompts & Templates…", zh: "提示词与模板管理…"), subtitle: prefs.text("Edit system prompt presets and custom / templates", zh: "管理系统提示词预设与自定义 / 提示词模板"), icon: "text.book.closed", shortcut: nil, keywords: "prompt template system 提示词 模板") {
        settingsRouter.open(.prompts)
      },
      .init(id: "settings-memory", title: prefs.text("Agent Memory…", zh: "智能体记忆管理…"), subtitle: prefs.text("Manage agent memories, directives, and recall audits", zh: "管理智能体长期记忆、核心准则与记忆召回诊断"), icon: "brain", shortcut: nil, keywords: "memory directive recall 记忆 准则 诊断") {
        settingsRouter.open(.memory)
      },
      .init(id: "settings-toolchains", title: prefs.text("Toolchains & Runtimes…", zh: "开发工具链检测…"), subtitle: prefs.text("Inspect Node.js, uv, Python, Git, and shell paths", zh: "检测 Node.js、uv、Python、Git 与终端 Shell 路径"), icon: "wrench.and.screwdriver", shortcut: nil, keywords: "toolchain node uv python git runtime 工具链 环境") {
        settingsRouter.open(.toolchains)
      },
      .init(id: "settings-hooks", title: prefs.text("Notifications & Hooks…", zh: "通知与回调钩子…"), subtitle: prefs.text("Configure command hooks triggered by agent events", zh: "配置任务完成或审批时自动执行的回调命令"), icon: "bell.badge", shortcut: nil, keywords: "notification hook webhook callback 通知 钩子 回调") {
        settingsRouter.open(.notificationsHooks)
      },
      .init(id: "settings-data", title: prefs.text("Data & Privacy…", zh: "数据与隐私…"), subtitle: prefs.text("Backups, Electron migration, imported history, and storage", zh: "本地配置备份、Electron 迁移、历史归档与存储占用"), icon: "externaldrive", shortcut: nil, keywords: "data backup privacy storage import 数据 备份 隐私 导入") {
        settingsRouter.open(.data)
      },
      .init(id: "settings-general", title: prefs.text("Open Settings…", zh: "打开设置中心…"), subtitle: nil, icon: "gearshape", shortcut: "⌘,", keywords: "settings preferences 设置 偏好") {
        settingsRouter.open(.overview)
      },
      .init(id: "theme-cycle", title: prefs.text("Switch Theme Appearance", zh: "切换浅色 / 深色 / 跟随系统"), subtitle: prefs.appearance.rawValue.capitalized, icon: "circle.lefthalf.filled", shortcut: nil, keywords: "theme dark light appearance 主题 深色 浅色") {
        let all = AppAppearanceMode.allCases
        if let idx = all.firstIndex(of: prefs.appearance) {
          prefs.appearance = all[(idx + 1) % all.count]
        }
      },
    ])
    return actions
  }

  private var quickJumpSessions: [ChatSession] {
    let active = store.visibleSessions.filter { !$0.isArchived }
    let pinned = active.filter { store.isPinned($0.id) }.sorted { left, right in
      let order = left.displayTitle.localizedStandardCompare(right.displayTitle)
      return order == .orderedSame ? left.id < right.id : order == .orderedAscending
    }
    let others = active.filter { !store.isPinned($0.id) }
    return Array((pinned + others).prefix(9))
  }

  private var quickJumpIndexMap: [String: Int] {
    Dictionary(uniqueKeysWithValues: quickJumpSessions.enumerated().map { ($1.id, $0 + 1) })
  }

  private var currentInspectorInfo: WorkspaceFilesView.SessionInspectorInfo? {
    guard let session = store.selectedSession else { return nil }
    let agentName = store.agents.first { $0.id == store.owner(of: session) }?.displayName ?? "DeepChat"
    let modelName = session.model?.modelId ?? prefs.text("Not selected", zh: "未选择")
    return WorkspaceFilesView.SessionInspectorInfo(
      title: session.displayTitle,
      agentName: agentName,
      modelName: modelName,
      workspacePath: session.projectPath,
      messageCount: store.messages.count,
      contextUsage: store.contextUsage,
      isArchived: session.isArchived
    )
  }

  private var canFind: Bool {
    if let chat = acp.selected, store.selectedSession == nil { return !(acp.states[chat.id]?.messages.isEmpty ?? true) }
    return store.ready && store.historySessionID == store.selectedSessionID
      && !store.loadingHistory && !store.messages.isEmpty
  }

  private var hostStatus: ChatSidebar.HostStatus {
    if store.ready {
      return .connected(prefs.text("Ready", zh: "就绪"))
    }
    if store.busy {
      return .connecting(prefs.text("Starting", zh: "启动中"))
    }
    return .disconnected(prefs.text("Offline", zh: "未连接"))
  }

  private var sidebar: some View {
    ChatSidebar(
      agent: allAgentsTitle,
      groups: sidebarGroups,
      selection: Binding(
        get: {
          if settingsRouter.activePluginsHubTab != nil { return nil }
          return acp.selected?.key ?? (store.visibleSessions.contains(where: { $0.id == store.selectedSessionID })
            ? store.selectedSessionID : nil)
        },
        set: { key in
          guard let key else { return }
          settingsRouter.closePluginsHub()
          if let chat = acp.conversations.first(where: { $0.key == key }) {
            store.selectedSessionID = nil
            acp.select(chat, host: store.host)
          } else { acp.selectedID = nil; store.selectedSessionID = key }
        }
      ),
      onNewChat: { beginNewChat() },
      onSearch: store.ready ? { showsCommandPalette = true } : nil,
      navigationFooter: AnyView(sidebarNavigationFooter),
      settingsMenu: AnyView(VStack(alignment: .leading, spacing: 4) {
        if store.ready, acp.catalogBefore != nil, store.historyAgentID == nil || store.historyAgentID?.hasPrefix("acp-agent:") == true {
          Button(prefs.text("Load More Local ACP Chats", zh: "载入更多本地 ACP 对话")) {
            Task { await acp.loadMoreConversations(host: store.host) }
          }.disabled(acp.loadingCatalog)
        }
        sidebarSettingsFooter
      }),
      agentMenu: store.ready ? AnyView(sidebarAgentMenu) : nil,
      canCreate: store.ready && !store.busy && store.selectedAgent != nil,
      onNewWorkspaceChat: { beginNewChat(workspacePath: $0) },
      rowActions: { id in AnyView(actionsForRow(id)) },
      onTogglePin: { id in store.togglePin(id) },
      onQuickRename: { id in
        if let session = store.sessions.first(where: { $0.id == id }) {
          newTitle = session.title
          renaming = session
        }
      },
      onQuickDelete: { id in
        if let session = store.sessions.first(where: { $0.id == id }), canChangeSession(session) {
          deleting = session
        }
      },
      topSafeInset: 38,
      hostStatus: .hidden,
      newChatTitle: prefs.text("New Chat", zh: "新建对话"),
      searchTitle: prefs.text("Search & Commands", zh: "搜索与命令"),
      emptyTitle: prefs.text("No conversations yet", zh: "还没有对话"),
      emptyDescription: prefs.text("Start a new chat to see it here.", zh: "发起新对话后会显示在这里。")
    )
  }

  private var allAgentsTitle: String { prefs.text("All Agents", zh: "全部智能体") }

  private var sidebarAgentMenu: some View {
    let filter = store.agents.first { $0.id == store.historyAgentID }
    let local = acp.selectableAgents.first { $0.key == store.historyAgentID }
    return HStack(spacing: 4) {
      Menu {
        Button { store.historyAgentID = nil } label: {
          Label(allAgentsTitle, systemImage: store.historyAgentID == nil ? "checkmark" : "square.stack.3d.up")
        }
        Divider()
        ForEach(store.agents.filter(\.isEnabled)) { agent in
          Button {
            store.historyAgentID = agent.id
            acp.sender = nil
            store.selectAgent(agent.id)
          } label: {
            Label(agent.displayName, systemImage: agent.id == filter?.id ? "checkmark" : "sparkles")
          }
        }
        if !acp.selectableAgents.isEmpty {
          Divider()
          ForEach(acp.selectableAgents) { agent in
            Button {
              store.historyAgentID = agent.key
              acp.selectSender(agent)
            } label: {
              Label(agent.name, systemImage: agent.id == local?.id ? "checkmark" : "bolt.horizontal.circle")
            }
          }
        }
      } label: {
        HStack(spacing: 8) {
          if let local {
            ACPAgentIconView(agentId: local.iconAgentId, fallbackName: local.name, size: 15, framed: false)
              .frame(width: 16, height: 16)
              .accessibilityHidden(true)
          } else {
            Image(systemName: filter == nil ? "square.stack.3d.up" : "sparkles")
              .font(.system(size: 13, weight: .semibold))
              .foregroundStyle(filter == nil ? ChatPalette.secondaryText : Color.accentColor)
              .frame(width: 16)
              .accessibilityHidden(true)
          }
          Text(verbatim: local?.name ?? filter?.displayName ?? allAgentsTitle)
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          Spacer(minLength: 0)
          Image(systemName: "chevron.up.chevron.down")
            .font(.system(size: 9, weight: .semibold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .accessibilityHidden(true)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .contentShape(Rectangle())
      }
      .menuStyle(.borderlessButton)
      .menuIndicator(.hidden)
      .accessibilityLabel(prefs.text("Filter Conversations by Agent", zh: "按智能体筛选对话"))

      HeaderIconButton(
        systemImage: "sidebar.left",
        help: prefs.text("Hide Sidebar (⌥⌘S)", zh: "收起侧栏 (⌥⌘S)")
      ) {
        withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsSidebar = false }
      }
    }
  }

  private var sidebarThemeIcon: String {
    switch prefs.appearance {
    case .system: return "circle.lefthalf.filled"
    case .light: return "sun.max"
    case .dark: return "moon"
    }
  }

  private var sidebarThemeLabel: String {
    switch prefs.appearance {
    case .system: return prefs.text("System", zh: "跟随系统")
    case .light: return prefs.text("Light", zh: "浅色")
    case .dark: return prefs.text("Dark", zh: "深色")
    }
  }

  private var sidebarNavigationFooter: some View {
    let pluginsActive = settingsRouter.activePluginsHubTab != nil
    return VStack(spacing: 3) {
      Button {
        if pluginsActive {
          settingsRouter.closePluginsHub()
        } else {
          settingsRouter.openPluginsHub(.plugins)
        }
      } label: {
        HStack(spacing: 8) {
          Image(systemName: "puzzlepiece.extension")
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(pluginsActive ? Color.accentColor : ChatPalette.secondaryText)
            .frame(width: 16)
          Text(verbatim: prefs.text("Plugins", zh: "插件"))
            .font(.system(size: 13, weight: pluginsActive ? .semibold : .regular))
            .foregroundStyle(pluginsActive ? ChatPalette.text : ChatPalette.secondaryText)
          Spacer(minLength: 4)
          if !skillLibrary.skills.isEmpty {
            Text(verbatim: "\(skillLibrary.skills.count)")
              .font(.system(size: 10.5).monospacedDigit())
              .foregroundStyle(ChatPalette.tertiaryText)
          }
        }
        .padding(.horizontal, 8)
        .frame(height: 30)
        .background(
          pluginsActive ? ChatPalette.canvas : .clear,
          in: RoundedRectangle(cornerRadius: 7, style: .continuous)
        )
        .overlay {
          if pluginsActive {
            RoundedRectangle(cornerRadius: 7, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder.opacity(0.85), lineWidth: 0.75)
          }
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .help(prefs.text("Plugins, Skills & MCP Hub", zh: "打开插件、技能库与 MCP 中心"))

      Button {
        let all = AppAppearanceMode.allCases
        if let idx = all.firstIndex(of: prefs.appearance) {
          prefs.appearance = all[(idx + 1) % all.count]
        }
      } label: {
        HStack(spacing: 8) {
          Image(systemName: sidebarThemeIcon)
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
            .frame(width: 16)
          Text(verbatim: prefs.text("Theme", zh: "主题"))
            .font(.system(size: 13, weight: .regular))
            .foregroundStyle(ChatPalette.secondaryText)
          Spacer(minLength: 4)
          Text(verbatim: sidebarThemeLabel)
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        .padding(.horizontal, 8)
        .frame(height: 30)
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .help(prefs.text("Switch theme mode", zh: "切换浅色 / 深色 / 跟随系统主题"))
    }
  }

  private var sidebarSettingsFooter: some View {
    Button {
      settingsRouter.open(.overview)
    } label: {
      HStack(spacing: 8) {
        Image(systemName: "gearshape")
          .font(.system(size: 13, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 16)
        Text(verbatim: prefs.text("Settings", zh: "设置"))
          .font(.system(size: 13, weight: .regular))
          .foregroundStyle(ChatPalette.secondaryText)
        Spacer(minLength: 4)
        ShortcutCap("⌘,")
      }
      .padding(.horizontal, 8)
      .frame(height: 30)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .help(prefs.text("Open Settings (⌘,)", zh: "打开设置中心 (⌘,)"))
  }

  private var sidebarGroups: [ChatSidebar.Group] {
    let active = store.visibleSessions.filter { !$0.isArchived }
    let archived = store.visibleSessions.filter(\.isArchived)
    let shortcuts = quickJumpIndexMap
    let pinned = active.filter { store.isPinned($0.id) }.sorted { left, right in
      let order = left.displayTitle.localizedStandardCompare(right.displayTitle)
      return order == .orderedSame ? left.id < right.id : order == .orderedAscending
    }
    var groups: [ChatSidebar.Group] = []
    if !pinned.isEmpty {
      groups.append(.init(
        id: "pinned",
        title: prefs.text("Pinned", zh: "已置顶"),
        icon: "pin.fill",
        rows: pinned.map { sidebarRow($0, shortcuts: shortcuts) }
      ))
    }
    let privateWorkspace = (try? LocalHost.profileURL())?.appendingPathComponent("workspace").path
    let byWorkspace = Dictionary(grouping: active) { session in
      session.projectPath == privateWorkspace ? "" : (session.projectPath ?? "")
    }
    let saved = store.workspaces ?? []
    let savedPaths = saved.filter { !$0.isArchived }.map(\.path)
    let recentPaths = Set(byWorkspace.keys).subtracting(savedPaths).subtracting([""])
      .sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    let privateGroup = byWorkspace[""] == nil ? [] : [""]
    for path in privateGroup + savedPaths + recentPaths {
      let rows = (byWorkspace[path] ?? [])
        .filter { !store.isPinned($0.id) }
        .map { sidebarRow($0, shortcuts: shortcuts) }
      let workspacePath = path.hasPrefix("/") && store.workspaces != nil
        && !saved.contains(where: { $0.path == path && $0.isArchived }) ? path : nil
      guard !rows.isEmpty || workspacePath != nil else { continue }
      let title = path.isEmpty ? prefs.text("Chats", zh: "对话") : workspaceName(path)
      groups.append(.init(
        id: "workspace:\(path)",
        title: title,
        icon: path.isEmpty ? "bubble.left.and.bubble.right" : "folder",
        rows: rows,
        workspacePath: workspacePath
      ))
    }
    let localRows = acp.conversations.filter { chat in
      store.historyAgentID == nil || store.historyAgentID == "acp-agent:" + chat.agentID.uuidString.lowercased()
    }.map { chat in
      ChatSidebar.Row(id: chat.key, title: chat.title,
        status: acp.states[chat.id]?.pending == nil ? .idle : .working, allowsActions: false)
    }
    if !localRows.isEmpty { groups.append(.init(id: "local-acp", title: prefs.text("Local ACP Chats", zh: "本地 ACP 对话"), icon: "terminal", rows: localRows)) }
    if !archived.isEmpty {
      groups.append(.init(
        id: "archived",
        title: prefs.text("Archived", zh: "已归档"),
        icon: "archivebox",
        rows: archived.map { sidebarRow($0, shortcuts: [:]) }
      ))
    }
    return groups
  }

  private func sidebarRow(_ session: ChatSession, shortcuts: [String: Int]) -> ChatSidebar.Row {
    let current = store.historySessionID == session.id && store.selectedSessionID == session.id
    let hint = shortcuts[session.id].map { "⌘\($0)" }
    return .init(
      id: session.id,
      title: session.displayTitle,
      status: current && (store.generating || store.compacting) ? .working : current && store.failure != nil ? .failed : .idle,
      isPinned: store.isPinned(session.id),
      isArchived: session.isArchived,
      shortcutHint: hint
    )
  }

  private func beginNewChat(workspacePath: String? = nil) {
    settingsRouter.close()
    settingsRouter.closePluginsHub()
    guard store.ready, !store.busy else { return }

    let target = NewChatAgentBinding.resolve(
      historyAgentID: store.historyAgentID,
      selectedDeepChatAgentID: store.selectedAgentID,
      currentACPSender: acp.selectedSender,
      currentACPConversationAgentID: acp.selected?.agentID,
      enabledDeepChatAgents: store.agents.filter(\.isEnabled),
      enabledACPAgents: acp.selectableAgents
    )
    guard let target else { return }

    switch target {
    case .acp(let acpAgent):
      acp.selectSender(acpAgent)
    case .deepChat(let agentID):
      acp.sender = nil
      store.selectAgent(agentID)
    }

    if let path = workspacePath {
      guard selectWorkspace(path) else { return }
    }

    acp.selectedID = nil
    newChatModel = nil
    workspaceListing = nil
    inspectorExpanded = false
    floatingChatOpen = false
    floatingChatOffset = .zero
    if store.selectedSessionID != nil { newChatAllowsQuestions = false }
    store.selectedSessionID = nil
  }

  private var newChatAgentMenu: some View {
    let selectedACP = acp.selectedSender
    return Menu {
      Picker(prefs.text("Agent", zh: "智能体"), selection: Binding(get: { selectedACP?.key ?? store.selectedAgentID ?? "" }, set: { id in
        if let agent = acp.selectableAgents.first(where: { $0.key == id }) { acp.selectSender(agent) }
        else { acp.sender = nil; store.selectAgent(id) }
      })) {
        ForEach(store.agents.filter(\.isEnabled)) { agent in Text(verbatim: agent.displayName).tag(agent.id) }
        ForEach(acp.selectableAgents) { agent in Text(verbatim: "\(agent.name) (ACP)").tag(agent.key) }
      }
      Divider()
      Button(prefs.text("Manage Agents…", zh: "管理智能体…")) { settingsRouter.open(.agents) }
      Button(prefs.text("ACP Agent Store & Settings…", zh: "ACP 智能体商店与设置…")) { settingsRouter.open(.acp) }
    } label: {
      if let selectedACP {
        HStack(spacing: 5) {
          ACPAgentIconView(agentId: selectedACP.iconAgentId, fallbackName: selectedACP.name, size: 14, framed: false)
          Text(verbatim: selectedACP.name)
            .font(.system(size: 12, weight: .medium))
            .lineLimit(1)
          Image(systemName: "chevron.down")
            .font(.system(size: 8.5, weight: .semibold))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        .foregroundStyle(ChatPalette.text)
        .padding(.horizontal, 10)
        .frame(height: 28)
        .background(ChatPalette.accentSoft, in: Capsule())
        .overlay { Capsule().strokeBorder(Color.accentColor.opacity(0.28), lineWidth: 1) }
      } else {
        contextChip(icon: "sparkles", label: store.selectedAgent?.displayName ?? "DeepChat")
      }
    }
    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
    .accessibilityLabel(prefs.text("Agent for new chats", zh: "新对话使用的智能体"))
  }

  private var preferredNewChatModel: ChatModel? { newChatModel ?? store.selectedAgent?.defaultModel }

  private var selectedProvider: ChatProvider? {
    guard let model = preferredNewChatModel else { return store.providers.first }
    return store.providers.first { $0.id == model.providerId && $0.modelId == model.modelId }
  }

  private func newChatPage(isFloating: Bool = false) -> some View {
    let draftAgentID = store.selectedAgentID
    let newChatDraftText = store.selectedAgentID == draftAgentID ? store.newChatDraft : ""
    let mentionTarget = draftAgentID.map(AttachmentTarget.agent)
    let activeTrigger = mentionTarget != nil ? mentionController.activeTrigger(in: newChatDraftText) : nil
    let mentionItems: [ComposerMentionItem] = activeTrigger.map { trigger in
      mentionController.items(
        for: trigger,
        workspaceURL: suggestedWorkspaceDirectory,
        sessions: store.sessions,
        currentSessionID: nil,
        skills: skillLibrary.skills,
        canAttachSkill: readingAttachment == nil && draftAgentID != nil && store.newChatAttachment == nil && selectedProvider != nil,
        canCompact: false,
        prefs: prefs
      )
    } ?? []
    let skillSuggestion = draftAgentID.flatMap { skillSuggestionAction(.agent($0)) }
    return VStack(spacing: 0) {
      if !isFloating {
        HStack(spacing: 6) {
          if !showsSidebar {
            Color.clear.frame(width: 58, height: 1)
            collapsedSidebarControls
          }
          Spacer()
          workspaceToggle
        }
        .padding(.horizontal, 14)
        .frame(height: ChatMetrics.headerHeight)
        .background(WindowDragArea())
      }

      GeometryReader { geo in
        ScrollView {
          VStack(spacing: 0) {
            Spacer(minLength: 24)

            newChatMark
              .accessibilityHidden(true)
              .padding(.bottom, 16)

            Text(verbatim: prefs.text("What shall we build today?", zh: "今天想一起探索什么？"))
              .font(.system(size: 24, weight: .semibold))
              .tracking(-0.35)
              .foregroundStyle(ChatPalette.text)
              .multilineTextAlignment(.center)
              .accessibilityAddTraits(.isHeader)
              .padding(.bottom, 24)

            VStack(alignment: .leading, spacing: 10) {
              if let activeTrigger, let mentionTarget {
                ComposerMentionPopover(
                  trigger: activeTrigger,
                  items: mentionItems,
                  searchingFiles: mentionController.searchingFiles,
                  hasWorkspace: suggestedWorkspaceDirectory != nil,
                  selectedIndex: $mentionController.selectedIndex,
                  prefs: prefs,
                  onSelect: { item in
                    applyMentionSelection(
                      item,
                      trigger: activeTrigger,
                      target: mentionTarget,
                      draft: newChatDraftText,
                      session: nil
                    )
                  },
                  onManagePluginsHub: { tab in
                    settingsRouter.openPluginsHub(tab)
                  }
                )
              }

              ChatComposer(
                text: Binding(
                  get: { store.selectedAgentID == draftAgentID ? store.newChatDraft : "" },
                  set: { updated in
                    if store.selectedAgentID == draftAgentID {
                      store.updateNewChatDraft(updated)
                      syncMentions(for: updated)
                    }
                  }
                ),
                placeholder: LocalizedStringKey(prefs.text("Ask DeepChat anything… (@ to reference, / for skills)", zh: "输入你想问的内容…（输入 @ 引用文件/对话，/ 调用技能）")),
                state: store.submitting ? .sending : .ready,
                modelMenu: AnyView(newChatModelPicker),
                focusOnAppear: true,
                returnSends: prefs.returnSends,
                allowsEditing: !store.busy && draftAgentID != nil,
                hasAttachment: store.newChatAttachment != nil,
                allowsSend: !store.busy && selectedProvider != nil && !store.newChatDraftIsTooLong
                  && !store.newChatIsCompaction && !store.newChatIsSkillCommand
                  && (store.newChatAttachment?.image == nil || selectedProvider?.supportsImageInput == true)
                  && draftAgentID.map { readingAttachment != .agent($0) } == true,
                attachmentShelf: draftAgentID.map { id in
                  AnyView(attachmentShelf(
                    store.newChatAttachment,
                    target: .agent(id),
                    supportsImages: selectedProvider?.supportsImageInput == true
                  ) {
                    store.setNewChatAttachment(nil, agentID: id)
                  })
                },
                allowsAttachment: readingAttachment == nil && selectedProvider != nil
                  && draftAgentID != nil && store.newChatAttachment == nil,
                onAttach: {
                  if let id = draftAgentID {
                    chooseAttachment(.agent(id), supportsImages: selectedProvider?.supportsImageInput == true)
                  }
                },
                onAcceptSuggestion: activeTrigger == nil ? skillSuggestion : nil,
                onSuggestionKey: (activeTrigger != nil && mentionTarget != nil) ? { key in
                  guard let activeTrigger, let mentionTarget else { return false }
                  return mentionController.handleKey(key, draft: newChatDraftText, items: mentionItems) { item in
                    applyMentionSelection(
                      item,
                      trigger: activeTrigger,
                      target: mentionTarget,
                      draft: newChatDraftText,
                      session: nil
                    )
                  }
                } : nil,
                onSend: sendNewChat,
                onDropFile: { url in
                  guard let id = draftAgentID else { return false }
                  return prepareAttachment(url, target: .agent(id))
                },
                onPasteImage: { image in
                  guard let id = draftAgentID else { return false }
                  return preparePastedImage(image, target: .agent(id))
                }
              )
              .id(draftAgentID)

              HStack(spacing: 8) {
                newChatWorkspaceMenu

                newChatAgentMenu

                Menu {
                  Toggle(prefs.text("Allow Agent to Ask Questions", zh: "允许智能体向我提问"), isOn: $newChatAllowsQuestions)
                  if store.workspaceListingSupported {
                    Toggle(
                      prefs.text("Review Requests to List Workspace Names", zh: "允许审批查看工作区目录列表"),
                      isOn: Binding(
                        get: { workspaceListing != nil },
                        set: { enabled in
                          if enabled {
                            do { workspaceListing = try store.workspaceListingChoice() }
                            catch { store.error = ChatStore.describe(error) }
                          } else {
                            workspaceListing = nil
                          }
                        }
                      )
                    )
                    .disabled(store.draftWorkspaceChoice?.path == nil)
                    .help(prefs.text(
                      "Choose a workspace folder to enable this tool for the new chat.",
                      zh: "请先为新对话选择一个本地工作区目录以启用此能力。"
                    ))
                  }
                } label: {
                  contextChip(
                    icon: "slider.horizontal.3",
                    label: (newChatAllowsQuestions || workspaceListing != nil)
                      ? prefs.text("Options · Active", zh: "选项 · 已开启")
                      : prefs.text("Options", zh: "对话选项"),
                    highlighted: newChatAllowsQuestions || workspaceListing != nil
                  )
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel(prefs.text("New chat options", zh: "新对话选项"))

                Spacer()
              }
              .disabled(store.busy)

              if store.providers.isEmpty {
                HStack(spacing: 12) {
                  Image(systemName: "cpu")
                    .font(.system(size: 14, weight: .medium))
                    .foregroundStyle(ChatPalette.secondaryText)
                  VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: prefs.text("No model enabled yet", zh: "尚未启用任何模型服务商"))
                      .font(.system(size: 12.5, weight: .semibold))
                      .foregroundStyle(ChatPalette.text)
                    Text(verbatim: prefs.text(
                      "Enable OpenAI, Anthropic, DeepSeek, Gemini, or local Ollama in Settings.",
                      zh: "在设置中启用 OpenAI、Anthropic、DeepSeek、Gemini 或本地 Ollama 即可开始对话。"
                    ))
                    .font(.caption)
                    .foregroundStyle(ChatPalette.secondaryText)
                  }
                  Spacer()
                  DCPrimaryButton(title: prefs.text("Configure Models →", zh: "去配置模型 →")) {
                    settingsRouter.open(.providers)
                  }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 11)
                .background(ChatPalette.mutedSurface.opacity(0.75), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .overlay {
                  RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                }
                .padding(.top, 4)
              } else if let model = preferredNewChatModel, selectedProvider == nil {
                Text(verbatim: prefs.text(
                  "\(model.modelId) is unavailable. Choose a model before sending.",
                  zh: "预设模型 \(model.modelId) 不可用，请在发送前重新选择模型。"
                ))
                .font(.caption)
                .foregroundStyle(ChatPalette.warning)
              }
              if store.newChatIsCompaction {
                Text(verbatim: prefs.text(
                  "Use /compact inside an existing conversation.",
                  zh: "请在已有对话中使用 /compact 压缩上下文。"
                ))
                .font(.caption)
                .foregroundStyle(ChatPalette.secondaryText)
              }
              if let error = store.newChatDraftError {
                Text(verbatim: error).font(.caption).foregroundStyle(ChatPalette.danger)
              }
            }
            .frame(maxWidth: 680)

            Spacer(minLength: isFloating ? 24 : 52)
          }
          .padding(.horizontal, isFloating ? 14 : 28)
          .frame(maxWidth: .infinity, minHeight: geo.size.height)
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private func contextChip(icon: String, label: String, highlighted: Bool = false) -> some View {
    HStack(spacing: 5) {
      Image(systemName: icon)
        .font(.system(size: 11.5, weight: .medium))
      Text(verbatim: label)
        .lineLimit(1)
      Image(systemName: "chevron.down")
        .font(.system(size: 8.5, weight: .semibold))
        .opacity(0.65)
    }
    .font(.system(size: 12, weight: .medium))
    .foregroundStyle(highlighted ? Color.accentColor : ChatPalette.secondaryText)
    .padding(.horizontal, 9)
    .frame(height: 28)
    .background(
      highlighted ? ChatPalette.accentSoft : .clear,
      in: RoundedRectangle(cornerRadius: 7, style: .continuous)
    )
    .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
  }

  private var newChatWorkspaceLabelText: String {
    let workspace = store.newChatWorkspace
    if workspace == .unavailable { return prefs.text("Choose a Workspace", zh: "选择工作区") }
    let name = workspace.path.map(workspaceName) ?? prefs.text("Private Workspace", zh: "私有工作区")
    return store.draftWorkspaceChoice == nil
      ? prefs.text("Default · \(name)", zh: "默认 · \(name)")
      : name
  }

  private var workspaceContextID: String? {
    if store.selectedSession == nil, acp.selected != nil || acp.sender != nil { return nil }
    if let session = store.selectedSession { return "session:\(session.id)" }
    return store.selectedAgentID.map { "new:\($0):\(store.newChatWorkspace.contextID)" }
  }

  private var suggestedWorkspaceDirectory: URL? {
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: store.selectedSession,
      newChatWorkspace: store.newChatWorkspace,
      privateWorkspaceURL: (try? LocalHost.profileURL())?.appendingPathComponent("workspace", isDirectory: true)
    )
  }

  private var collapsedSidebarControls: some View {
    HStack(spacing: 4) {
      sidebarExpandButton
      HeaderIconButton(
        systemImage: "square.and.pencil",
        help: prefs.text("New Chat (⌘N)", zh: "新建对话 (⌘N)"),
        disabled: !store.ready || store.busy || store.selectedAgent == nil
      ) {
        beginNewChat()
      }
    }
  }

  private var sidebarExpandButton: some View {
    HeaderIconButton(
      systemImage: "sidebar.left",
      help: prefs.text("Show Sidebar (⌥⌘S)", zh: "展开侧栏 (⌥⌘S)")
    ) {
      withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsSidebar = true }
    }
  }

  private var workspaceToggle: some View {
    HeaderIconButton(
      systemImage: "sidebar.right",
      isActive: showsWorkspaceFiles,
      help: showsWorkspaceFiles
        ? prefs.text("Hide Workspace Inspector (⌥⌘B)", zh: "关闭右侧面板 (⌥⌘B)")
        : prefs.text("Show Workspace Inspector (⌥⌘B)", zh: "打开右侧面板 (⌥⌘B)"),
      disabled: workspaceContextID == nil
    ) {
      withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsWorkspaceFiles.toggle() }
    }
  }

  @ViewBuilder private var newChatMark: some View {
    DeepChatLogoView(size: 46)
      .shadow(color: ChatPalette.ambientShadow, radius: 10, y: 4)
  }

  private var newChatWorkspacePaths: [String] {
    guard let saved = store.workspaces else { return [] }
    let privateWorkspace = (try? LocalHost.profileURL())?.appendingPathComponent("workspace").path
    var seen = Set(saved.map(\.path))
    let recent = store.sessions.lazy.filter { !$0.isArchived }.compactMap(\.projectPath)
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
      guard store.sessions.contains(where: { !$0.isArchived && $0.projectPath?.utf8.elementsEqual(path.utf8) == true })
      else { throw WorkspaceCatalog.CatalogError.missing }
      let url = URL(fileURLWithPath: path, isDirectory: true)
      let folder = try WorkspaceCatalog.selectedFolder(url)
      return store.chooseWorkspaceForDraft(.history(url, folder: folder))
    } catch {
      store.error = ChatStore.describe(error)
      return false
    }
  }

  private var newChatWorkspaceMenu: some View {
    Menu {
      Button(prefs.text("Use Default Workspace", zh: "使用默认工作区")) { store.chooseWorkspaceForDraft(nil) }
        .disabled(store.workspaces == nil)
      Button(prefs.text("Use Private Workspace", zh: "使用私有工作区")) { store.chooseWorkspaceForDraft(.privateWorkspace) }
      Divider()
      ForEach(newChatWorkspacePaths, id: \.self) { path in
        Button(workspaceName(path)) { _ = selectWorkspace(path) }.help(path)
      }
      Divider()
      Button(prefs.text("Choose Folder…", zh: "选择本地目录…"), action: chooseWorkspace)
        .disabled(store.workspaces == nil)
      Button(prefs.text("Manage Workspaces…", zh: "管理工作区…")) { settingsRouter.open(.workspaces) }
    } label: {
      contextChip(icon: "folder", label: newChatWorkspaceLabelText)
    }
    .menuStyle(.borderlessButton)
    .menuIndicator(.hidden)
    .fixedSize()
    .accessibilityLabel(prefs.text("Workspace for new chats", zh: "新对话的工作区"))
    .help(store.newChatWorkspace.path ?? prefs.text("Choose a workspace", zh: "选择工作区"))
  }

  private var newChatModelPicker: some View {
    ModelPickerButton(
      providers: store.providers,
      selectedModel: selectedProvider.map { ChatModel(providerId: $0.id, modelId: $0.modelId) } ?? preferredNewChatModel,
      disabled: store.busy,
      onSelect: { provider in
        newChatModel = ChatModel(providerId: provider.id, modelId: provider.modelId)
      },
      onManageProviders: { settingsRouter.open(.providers) }
    )
  }

  private func sendNewChat() {
    guard let provider = selectedProvider, let agentID = store.selectedAgentID else { return }
    let workspace = store.newChatWorkspace
    let allowsQuestions = newChatAllowsQuestions
    let listing = workspaceListing
    workspaceListing = nil
    Task {
      await store.createSession(
        provider: provider,
        agentID: agentID,
        workspace: workspace,
        allowsQuestions: allowsQuestions,
        workspaceListing: listing
      )
    }
  }

  @ViewBuilder private func actionsForRow(_ id: String) -> some View {
    if let session = store.sessions.first(where: { $0.id == id }) { sessionActions(session) }
  }

  private func openFind() {
    guard canFind else { return }
    if inspectorExpanded && showsWorkspaceFiles && !floatingChatOpen {
      withAnimation(reduceMotion ? nil : ChatMotion.transition) { floatingChatOpen = true }
    }
    findFocusRequest &+= 1
    showsFind = true
  }

  @ViewBuilder private func sessionActions(_ session: ChatSession) -> some View {
    if store.selectedSessionID == session.id {
      Button(prefs.text("Find in Conversation", zh: "在对话中查找")) { openFind() }
        .disabled(!canFind)
      if store.memoryViewsSupported, session.agentId != nil {
        Button(prefs.text("Memory Usage…", zh: "记忆使用记录…")) { memoryUsageSession = session }
      }
      Divider()
    }
    Button(prefs.text("Rename…", zh: "重命名…")) {
      newTitle = session.title
      renaming = session
    }
    .disabled(!store.ready || store.busy)
    if !session.isArchived {
      let pinned = store.isPinned(session.id)
      Button { store.togglePin(session.id) } label: {
        Label(
          pinned ? prefs.text("Unpin Chat", zh: "取消置顶") : prefs.text("Pin Chat", zh: "置顶对话"),
          systemImage: pinned ? "pin.slash" : "pin"
        )
      }
      .disabled(!store.ready || store.busy || store.pinnedSessionIDs == nil)
    }
    Button(session.isArchived
      ? prefs.text("Restore Chat", zh: "恢复对话")
      : prefs.text("Archive Chat", zh: "归档对话")) {
      Task {
        do { try await store.setSessionArchived(session, archived: !session.isArchived) }
        catch { store.error = ChatStore.describe(error) }
      }
    }
    .disabled(!canChangeSession(session))
    Divider()
    Button(prefs.text("Delete Chat…", zh: "删除对话…"), role: .destructive) { deleting = session }
      .disabled(!canChangeSession(session))
  }

  private func canChangeSession(_ session: ChatSession) -> Bool {
    store.ready && !store.busy && (store.historySessionID != session.id
      || (!store.generating && !store.submitting && !store.compacting))
  }

  private func sessionModelPicker(_ session: ChatSession) -> some View {
    let disabled = session.isArchived || !canChangeSession(session)
      || store.loadingHistory || store.historySessionID != session.id
    return ModelPickerButton(
      providers: store.providers,
      selectedModel: session.model,
      disabled: disabled,
      onSelect: { provider in
        let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
        guard session.model != model || provider.supportsImageInput else { return }
        Task {
          do { try await store.setSessionModel(session, model: model) }
          catch { store.error = ChatStore.describe(error) }
        }
      },
      onManageProviders: { settingsRouter.open(.providers) }
    )
  }

  private func chooseWorkspace() {
    let picker = NSOpenPanel()
    picker.title = prefs.text("Choose a Workspace for New Chats", zh: "为新对话选择工作区目录")
    picker.prompt = prefs.text("Choose", zh: "选择")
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

  private func chat(_ session: ChatSession, isFloating: Bool = false) -> some View {
    let identity = ChatStore.SessionScope(session)
    let workspace = session.projectPath.map(workspaceName)
    let agent = store.agents.first { $0.id == store.owner(of: session) }
    let isLoading = store.loadingHistory || store.historySessionID != session.id
    let horizontalInset: CGFloat = isFloating ? 12 : 28

    return VStack(spacing: 0) {
      if !isFloating {
        ConversationHeader(
          title: session.displayTitle,
          workspace: workspace,
          workspaceHelp: session.projectPath.map { ($0 as NSString).abbreviatingWithTildeInPath },
          leadingInset: showsSidebar ? 0 : 124,
          onRename: session.isArchived ? nil : { updatedTitle in
            Task {
              do { try await store.renameSession(session, title: updatedTitle) }
              catch { store.error = ChatStore.describe(error) }
            }
          },
          onWorkspaceTap: {
            inspectorTab = .files
            withAnimation(reduceMotion ? nil : ChatMotion.transition) {
              showsWorkspaceFiles = true
            }
          }
        ) {
          HStack(spacing: 4) {
            if let agent, !agent.isDefault {
              HStack(spacing: 4) {
                Image(systemName: "sparkles")
                  .font(.system(size: 10, weight: .semibold))
                Text(verbatim: agent.displayName).lineLimit(1)
              }
              .font(.system(size: 11, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .padding(.horizontal, 8)
              .padding(.vertical, 4)
              .background(ChatPalette.mutedSurface, in: Capsule())
              .overlay { Capsule().strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75) }
              .help(prefs.text("Agent for this conversation", zh: "当前对话所属智能体"))
              .padding(.trailing, 4)
            }
            if store.memoryViewsSupported, session.agentId != nil {
              HeaderIconButton(
                systemImage: "brain",
                help: prefs.text("Memory Usage…", zh: "记忆使用记录…")
              ) {
                memoryUsageSession = session
              }
            }
            HeaderIconButton(
              systemImage: "magnifyingglass",
              isActive: showsFind,
              help: prefs.text("Find in Conversation (⌘F)", zh: "在对话中查找 (⌘F)"),
              disabled: !canFind
            ) {
              if showsFind { showsFind = false } else { openFind() }
            }
            workspaceToggle
            transcriptExportMenu(session)
            Menu { sessionActions(session) } label: {
              Image(systemName: "ellipsis")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(ChatPalette.secondaryText)
                .frame(width: 28, height: 28)
                .contentShape(Rectangle())
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help(prefs.text("Chat Actions", zh: "对话操作"))
          }
        }
        .background(WindowDragArea())
        .overlay(alignment: .leading) {
          if !showsSidebar {
            collapsedSidebarControls
              .padding(.leading, 72)
          }
        }

        Divider().opacity(0.6)
      }

      ZStack {
        if isLoading {
          VStack(spacing: 10) {
            ProgressView()
            Text(verbatim: prefs.text("Loading conversation…", zh: "正在加载对话…"))
              .font(.callout)
              .foregroundStyle(ChatPalette.secondaryText)
          }
          .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if store.messages.isEmpty && store.tools.isEmpty && store.failure == nil && !store.generating {
          if session.isArchived {
            emptyState(prefs.text("This chat is archived", zh: "此对话已归档"), icon: "archivebox")
          } else {
            emptyState(prefs.text("Send a message to begin", zh: "发送一条消息开始对话"), icon: "bubble.left")
          }
        } else {
          ChatTranscriptView(
            messages: store.messages,
            tools: store.tools,
            toolActivityTruncated: store.toolActivityTruncated,
            liveText: store.liveText,
            generating: store.generating,
            failure: store.failure,
            agentName: agent?.displayName,
            onFork: store.forkHead != nil ? { message in
              guard let head = store.forkHead else { return }
              Task {
                await store.forkDraft(
                  session,
                  messageID: message.id,
                  retry: message.role == "assistant",
                  expectedHead: head
                )
              }
            } : nil,
            onBranch: store.forkHead != nil ? { message in
              guard let head = store.forkHead else { return }
              Task { await store.branchFromReply(session, messageID: message.id, expectedHead: head) }
            } : nil,
            onEditMessage: store.historyReplacementHead != nil ? { message, editedText in
              guard let source = store.historyReplacementSource(for: message, session: session) else { return }
              Task { await store.replaceAndSendHistory(source, text: editedText) }
            } : nil,
            onRegenerate: store.historyReplacementHead != nil ? { message in
              guard let source = store.historyReplacementSource(for: message, session: session) else { return }
              Task { await store.replaceAndSendHistory(source, text: source.retry ? nil : message.text) }
            } : nil,
            showsFind: $showsFind,
            findFocusRequest: findFocusRequest
          )
          .onPreviewChatArtifact { openArtifactPreview($0) }
          .id(identity)
        }
      }
      .safeAreaInset(edge: .bottom, spacing: 0) {
        VStack(spacing: 8) {
          if let approval = store.approvals.first, !isLoading, !session.isArchived {
            ToolApprovalDock(
              approval: approval,
              enabled: !store.busy && store.generating,
              canReview: store.workspaceListingSupported && approval.canReviewWorkspaceListing,
              onReview: { await store.reviewWorkspaceApproval(approval, session: session) },
              onAllow: { review in await store.allowWorkspaceApproval(review, approval: approval, session: session) },
              onAllowTool: { Task { await store.allowApproval(session: session, approvalID: approval.id) } },
              onDeny: { Task { await store.denyApproval(session: session, approvalID: approval.id) } }
            )
            .id(WorkspaceApprovalDockID(sessionID: session.id, generation: session.generation ?? 0, approvalID: approval.id))
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 28)
          }
          if let pending = store.questions.first, !isLoading, !session.isArchived {
            AgentQuestionDock(pending: pending, canAnswer: !store.busy && store.generating) { answers in
              try await store.answerQuestion(session: session, pending: pending, answers: answers)
            }
            .id(QuestionIdentity(sessionID: session.id, requestID: pending.id))
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 28)
          }
          if !isLoading {
            ChatQueueView(
              inputs: store.queuedInputs ?? [],
              capacity: store.queueCapacity,
              canChange: store.canChangeQueuedInputs,
              editableInputID: store.editableQueuedInputID,
              movableTurnID: store.movableQueueTurnID,
              steerableTurnID: store.steerableQueueTurnID,
              changeQueue: { change in Task { await store.changeQueuedText(change, session: session) } },
              remove: { inputID in Task { await store.removeQueuedInput(inputID, session: session) } },
              save: { inputID, text in await store.editQueuedInput(inputID, text: text, session: session) }
            )
            .id(identity)
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 28)
            if store.pendingQueueEdit != nil || store.queueEditUnavailable { queuedEditNotice(session) }
            if store.hasSavedQueueChange {
              QueueChangeNotice(store: store, session: session)
                .id(store.pendingQueueChange?.operationID)
                .frame(maxWidth: ChatMetrics.contentWidth)
                .padding(.horizontal, 28)
            }
          }
          if !isLoading {
            compactionNotice
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
              .padding(.horizontal, 30)
          }
          if let draftError = store.draftError, !isLoading {
            Text(verbatim: draftError)
              .font(.caption)
              .foregroundStyle(ChatPalette.danger)
              .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
              .padding(.horizontal, 30)
          }
          if store.hasUnconfirmedSubmission, !isLoading {
            VStack(alignment: .leading, spacing: 6) {
              Label(
                store.submissionFromEarlierGeneration
                  ? prefs.text("The saved draft belongs to earlier history. Its submission could not be confirmed.", zh: "保存的草稿属于较早历史版本，无法确认是否已送达。")
                  : prefs.text("Message not confirmed. The draft is saved.", zh: "消息送达尚未确认，草稿已保留。"),
                systemImage: "exclamationmark.circle.fill"
              )
              .foregroundStyle(ChatPalette.warning)
              HStack(spacing: 8) {
                if !store.submissionFromEarlierGeneration {
                  Button(store.checkingReceipt ? prefs.text("Checking…", zh: "检查中…") : prefs.text("Check Status", zh: "检查状态")) {
                    Task { await store.recheckSubmission(session) }
                  }
                  .controlSize(.small)
                }
                if !session.isArchived {
                  Button(prefs.text("Unlock Draft…", zh: "解锁草稿…")) { releasingDraftFor = session }
                    .controlSize(.small)
                }
              }
              .disabled(store.busy || store.checkingReceipt)
            }
            .font(.caption)
            .padding(11)
            .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
            .background(ChatPalette.warningSoft, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
            .overlay {
              RoundedRectangle(cornerRadius: 11, style: .continuous)
                .strokeBorder(ChatPalette.warning.opacity(0.25), lineWidth: 1)
            }
            .padding(.horizontal, 28)
          }
          if store.hasSavedHistoryReplacement, !isLoading, !store.busy {
            HistoryReplacementNotice(store: store, sessionID: session.id) { operationID in
              store.discardHistoryReplacement(sessionID: session.id, operationID: operationID)
            }
            .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
            .padding(.horizontal, 28)
          }
          let currentDraftText = store.historySessionID == session.id ? store.draft : ""
          let activeTrigger = (!isLoading && !session.isArchived && !store.hasUnconfirmedSubmission)
            ? mentionController.activeTrigger(in: currentDraftText)
            : nil
          let mentionItems: [ComposerMentionItem] = activeTrigger.map { trigger in
            mentionController.items(
              for: trigger,
              workspaceURL: suggestedWorkspaceDirectory,
              sessions: store.sessions,
              currentSessionID: session.id,
              skills: skillLibrary.skills,
              canAttachSkill: readingAttachment == nil && store.canAttachDocument && store.draftAttachment == nil,
              canCompact: !store.compactionBlockedByWork && store.draftAttachment == nil,
              prefs: prefs
            )
          } ?? []
          let skillSuggestion = isLoading ? nil : skillSuggestionAction(.session(session.id))
          if let activeTrigger {
            ComposerMentionPopover(
              trigger: activeTrigger,
              items: mentionItems,
              searchingFiles: mentionController.searchingFiles,
              hasWorkspace: suggestedWorkspaceDirectory != nil,
              selectedIndex: $mentionController.selectedIndex,
              prefs: prefs,
              onSelect: { item in
                applyMentionSelection(
                  item,
                  trigger: activeTrigger,
                  target: .session(session.id),
                  draft: currentDraftText,
                  session: session
                )
              },
              onManagePluginsHub: { tab in
                settingsRouter.openPluginsHub(tab)
              }
            )
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, horizontalInset)
          }
          ChatComposer(
            text: Binding(
              get: { store.historySessionID == session.id ? store.draft : "" },
              set: { text in
                guard store.selectedSession.map(ChatStore.SessionScope.init) == identity else { return }
                store.updateDraft(text, sessionID: session.id)
                syncMentions(for: text)
              }
            ),
            placeholder: LocalizedStringKey(
              session.isArchived
                ? prefs.text("This chat is archived", zh: "此对话已归档")
                : prefs.text("Message DeepChat… (@ to reference, / for skills)", zh: "给 DeepChat 发消息…（@ 引用文件或对话，/ 调用技能）")
            ),
            state: composerState(session, isLoading: isLoading),
            modelMenu: AnyView(HStack(spacing: 6) {
              sessionModelPicker(session)
              SessionSettingsButton(
                session: session,
                store: store,
                disabled: session.isArchived || !canChangeSession(session) || isLoading,
                canCompact: !store.compactionBlockedByWork && store.draftAttachment == nil,
                onCompact: {
                  store.updateDraft("/compact", sessionID: session.id)
                  Task { await store.send(session) }
                }
              )
            }),
            returnSends: prefs.returnSends,
            workspaceName: isFloating ? nil : workspace,
            allowsEditing: !isLoading && !session.isArchived && !store.hasUnconfirmedSubmission,
            hasAttachment: store.draftAttachment != nil,
            allowsSend: store.canSend && readingAttachment != .session(session.id),
            attachmentShelf: isLoading ? nil : AnyView(attachmentShelf(
              store.draftAttachment,
              target: .session(session.id),
              supportsImages: store.currentModelSupportsImages
            ) {
              store.setDraftAttachment(nil, sessionID: session.id)
            }),
            allowsAttachment: store.canAttachDocument && readingAttachment == nil && store.draftAttachment == nil,
            onAttach: { chooseAttachment(.session(session.id), supportsImages: store.currentModelSupportsImages) },
            queuesWhileStreaming: store.generating && !store.compacting,
            onQueue: store.canQueueText ? { Task { await store.queueText(session) } } : nil,
            onChooseWorkspace: {
              inspectorTab = .files
              withAnimation(reduceMotion ? nil : ChatMotion.transition) { showsWorkspaceFiles = true }
            },
            onAcceptSuggestion: activeTrigger == nil ? skillSuggestion : nil,
            onSuggestionKey: activeTrigger != nil ? { key in
              guard let activeTrigger else { return false }
              return mentionController.handleKey(key, draft: currentDraftText, items: mentionItems) { item in
                applyMentionSelection(
                  item,
                  trigger: activeTrigger,
                  target: .session(session.id),
                  draft: currentDraftText,
                  session: session
                )
              }
            } : nil,
            onSend: { Task { await store.send(session) } },
            onStop: { Task { await store.stop(session) } },
            onDropFile: { prepareAttachment($0, target: .session(session.id)) },
            onPasteImage: { preparePastedImage($0, target: .session(session.id)) },
            trailingAccessory: (!isLoading && store.contextUsage != nil)
              ? AnyView(ContextUsageIndicator(usage: store.contextUsage!, isUpdating: store.generating || store.compacting))
              : nil
          )
          .id(session.id)
          .disabled(store.busy)
          .frame(maxWidth: ChatMetrics.contentWidth)
          .padding(.horizontal, horizontalInset)
          .frame(maxWidth: .infinity)
        }
        .padding(.top, isFloating ? 8 : 14)
        .padding(.bottom, isFloating ? 12 : 16)
        .background {
          LinearGradient(
            stops: [
              .init(color: ChatPalette.canvas.opacity(0), location: 0),
              .init(color: ChatPalette.canvas.opacity(0.92), location: 0.28),
              .init(color: ChatPalette.canvas, location: 1.0),
            ],
            startPoint: .top,
            endPoint: .bottom
          )
          .allowsHitTesting(false)
        }
      }
    }
    .task(id: store.historySessionID == session.id ? session.id : nil) {
      guard store.ready, store.historySessionID == session.id else { return }
      _ = await store.loadSessionSettings(session)
    }
  }

  private func openArtifactPreview(_ artifact: ChatArtifactPreview) {
    previewArtifact = artifact
    inspectorTab = .preview
    withAnimation(reduceMotion ? nil : ChatMotion.transition) {
      showsWorkspaceFiles = true
      if inspectorExpanded { floatingChatOpen = false }
    }
  }

  private func toggleWorkspaceTerminal() {
    guard workspaceContextID != nil else { return }
    withAnimation(reduceMotion ? nil : ChatMotion.transition) {
      if showsWorkspaceFiles && inspectorTab == .terminal {
        showsWorkspaceFiles = false
      } else {
        inspectorTab = .terminal
        showsWorkspaceFiles = true
      }
    }
  }

  private func insertSnippetIntoDraft(_ snippet: String) {
    if let session = store.selectedSession, !session.isArchived, store.historySessionID == session.id {
      let current = store.draft
      let merged = current.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ? snippet : "\(current)\n\n\(snippet)"
      store.updateDraft(merged, sessionID: session.id)
    } else if store.selectedSessionID == nil {
      let current = store.newChatDraft
      let merged = current.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ? snippet : "\(current)\n\n\(snippet)"
      store.updateNewChatDraft(merged)
    }
    if inspectorExpanded && showsWorkspaceFiles && !floatingChatOpen {
      withAnimation(reduceMotion ? nil : ChatMotion.transition) {
        floatingChatOpen = true
      }
    }
  }

  private func syncMentions(for draft: String) {
    mentionController.sync(
      draft: draft,
      workspaceURL: suggestedWorkspaceDirectory,
      hostReady: store.ready,
      fetchMCP: { [store] in
        (try? await store.host.mcpServers()) ?? []
      }
    )
  }

  private func updateDraftText(_ text: String, for target: AttachmentTarget) {
    switch target {
    case .agent:
      store.updateNewChatDraft(text)
    case .session(let id):
      store.updateDraft(text, sessionID: id)
    }
    syncMentions(for: text)
  }

  private func applyMentionSelection(
    _ item: ComposerMentionItem,
    trigger: ComposerMentionTrigger,
    target: AttachmentTarget,
    draft: String,
    session: ChatSession?
  ) {
    switch item.payload {
    case .workspaceFile(let hit, let workspaceURL):
      let updated = trigger.replacing(in: draft, with: "@\(hit.relativePath) ")
      updateDraftText(updated, for: target)
      // Also attach small UTF-8 text files automatically if no attachment is already set,
      // so both tool-enabled agents and plain chat models receive exact file contents.
      if readingAttachment == nil, canPrepareAttachment(target) {
        let normalizedURL = workspaceURL.standardizedFileURL
        Task {
          let snapshotDraft = await Task.detached(priority: .userInitiated) { () -> ChatAttachmentDraft? in
            guard let snapshot = try? WorkspaceSnapshot(directory: normalizedURL) else { return nil }
            return try? snapshot.readDocument(hit.entry, in: hit.parents)
          }.value
          guard let snapshotDraft, readingAttachment == nil, canPrepareAttachment(target) else { return }
          setAttachment(snapshotDraft, target: target)
        }
      }

    case .session(let referenced):
      let safeTitle = referenced.displayTitle.replacingOccurrences(of: "\"", with: "'")
      let updated = trigger.replacing(in: draft, with: "@\"\(safeTitle)\" ")
      updateDraftText(updated, for: target)

    case .skill(let skill):
      guard readingAttachment == nil, canPrepareAttachment(target) else { return }
      setAttachment(skillLibrary.attachment(for: skill), target: target)
      let updated = trigger.removingToken(in: draft)
      updateDraftText(updated, for: target)

    case .promptTemplate(let template):
      let updated = trigger.replacing(in: draft, with: template.content)
      updateDraftText(updated, for: target)

    case .mcpServer(let server):
      let updated = trigger.replacing(in: draft, with: "@mcp:\(server.id) ")
      updateDraftText(updated, for: target)

    case .browseSkillFile:
      let normalized = trigger.replacing(in: draft, with: "/skill")
      updateDraftText(normalized, for: target)
      chooseSkill(target)

    case .compact:
      guard let session else { return }
      store.updateDraft("/compact", sessionID: session.id)
      Task { await store.send(session) }
    }
  }

  @ViewBuilder private var compactionNotice: some View {
    if store.compacting {
      HStack(spacing: 7) {
        ProgressView().controlSize(.small)
        Text(verbatim: prefs.text("Compacting context…", zh: "正在压缩上下文…"))
      }
    } else if store.draftIsCompaction, store.draftAttachment != nil {
      Text(verbatim: prefs.text("Remove the attachment before using /compact.", zh: "使用 /compact 前请先移除附件。"))
    } else if store.draftIsCompaction, store.compactionBlockedByWork {
      Text(verbatim: prefs.text("Wait for the current response and queued messages before using /compact.", zh: "请等待当前回复和待发队列完成后再执行 /compact。"))
    } else {
      switch store.compactionStatus {
      case .completed: Label(prefs.text("Context compacted.", zh: "上下文已完成压缩。"), systemImage: "checkmark.circle.fill").foregroundStyle(ChatPalette.success)
      case .skipped: Text(verbatim: prefs.text("There is no context to compact yet.", zh: "当前暂无可压缩的上下文。"))
      case .failed: Text(verbatim: prefs.text("Could not compact context.", zh: "压缩上下文失败。")).foregroundStyle(ChatPalette.danger)
      case .cancelled: Text(verbatim: prefs.text("Context compaction stopped.", zh: "已停止上下文压缩。"))
      case .unknown: Text(verbatim: prefs.text("The result of context compaction could not be confirmed.", zh: "未能确认上下文压缩结果。"))
      case .pending, nil: EmptyView()
      }
    }
  }

  @ViewBuilder private func attachmentShelf(
    _ attachment: ChatAttachmentDraft?,
    target: AttachmentTarget,
    supportsImages: Bool,
    remove: @escaping () -> Void
  ) -> some View {
    if readingAttachment == target {
      HStack(spacing: 7) {
        ProgressView().controlSize(.small)
        Text(verbatim: prefs.text("Preparing attachment…", zh: "正在准备附件…"))
          .font(.caption)
          .foregroundStyle(ChatPalette.secondaryText)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    } else if let attachment {
      AttachmentDraftRow(attachment: attachment, supportsImages: supportsImages, busy: store.busy, remove: remove)
        .id(attachment.name)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private func skillSuggestionAction(_ target: AttachmentTarget) -> (() -> Void)? {
    guard readingAttachment == nil, canPrepareAttachment(target), skillCommandDraft(target) != nil else { return nil }
    return { chooseSkill(target) }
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
    panel.title = prefs.text("Choose a Skill", zh: "选择技能文件")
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
    VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 8) {
        Image(systemName: "sparkles").foregroundStyle(Color.accentColor)
        Text(verbatim: prefs.text("Review Skill", zh: "审阅技能内容")).font(.title3.weight(.semibold))
      }
      Text(verbatim: prefs.text(
        "Sending will share this text with the selected model and keep it in the chat’s context. No tools or scripts are enabled.",
        zh: "发送后会将此技能文本共享给所选模型并保留在上下文中，不会自动执行脚本或授予工具权限。"
      ))
      .font(.callout)
      .foregroundStyle(ChatPalette.secondaryText)
      AttachmentTextPreview(text: review.attachment.textSnapshot ?? "")
        .frame(height: 230)
        .background(ChatPalette.codeBackground, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 9, style: .continuous)
            .strokeBorder(ChatPalette.codeBorder, lineWidth: 1)
        }
      HStack {
        Spacer()
        Button(prefs.text("Cancel", zh: "取消")) { skillReview = nil }.keyboardShortcut(.cancelAction)
        Button(prefs.text("Attach Skill", zh: "附加技能")) {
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
        }
        .buttonStyle(.borderedProminent)
        .keyboardShortcut(.defaultAction)
      }
    }
    .padding(20)
    .frame(width: 480)
  }

  private func chooseAttachment(_ target: AttachmentTarget, supportsImages: Bool) {
    guard readingAttachment == nil, canPrepareAttachment(target) else { return }
    let panel = NSOpenPanel()
    panel.title = prefs.text("Attach File", zh: "添加附件")
    let textTypes: [UTType] = [.plainText] + (UTType(filenameExtension: "md").map { [$0] } ?? [])
    panel.allowedContentTypes = textTypes + (supportsImages ? [.jpeg, .png] : [])
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    _ = prepareAttachment(url, target: target)
  }

  private func preparePastedImage(_ image: NSImage, target: AttachmentTarget) -> Bool {
    guard readingAttachment == nil, canPrepareAttachment(target) else { return false }
    let supportsImages: Bool
    switch target {
    case .agent: supportsImages = selectedProvider?.supportsImageInput == true
    case .session: supportsImages = store.currentModelSupportsImages
    }
    guard supportsImages else {
      store.error = prefs.text(
        "The selected model does not have image input enabled. Enable it in Settings → Model Providers.",
        zh: "当前模型未开启图片输入支持，可在「设置 → 模型服务商」中开启。"
      )
      return true
    }
    var rect = CGRect(origin: .zero, size: image.size)
    guard let cgImage = image.cgImage(forProposedRect: &rect, context: nil, hints: nil) else { return false }
    store.error = nil
    readingAttachment = target
    Task {
      defer { readingAttachment = nil }
      do {
        let attachment = try await Task.detached(priority: .userInitiated) {
          try ChatAttachmentDraft.loadPastedImage(cgImage)
        }.value
        guard canPrepareAttachment(target) else { return }
        setAttachment(attachment, target: target)
      } catch {
        if isCurrentAttachmentTarget(target) { store.error = ChatStore.describe(error) }
      }
    }
    return true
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
      store.error = supportsImages
        ? prefs.text("Choose a text, Markdown, JPEG, or PNG file.", zh: "请选择文本、Markdown、JPEG 或 PNG 文件。")
        : prefs.text("Choose a text or Markdown file for this model.", zh: "当前模型仅支持附加文本或 Markdown 文件。")
      return false
    }
    let maxBytes = Int64(prefs.maxUploadFileSizeMB) * 1024 * 1024
    if let values = try? url.resourceValues(forKeys: [.fileSizeKey]),
      let fileSize = values.fileSize,
      Int64(fileSize) > maxBytes {
      store.error = prefs.text(
        "This file exceeds the configured \(prefs.maxUploadFileSizeMB) MB attachment size limit (Settings → General).",
        zh: "该文件超过了当前设置的 \(prefs.maxUploadFileSizeMB) MB 附件上限（可在「设置 → 通用」中调整）。"
      )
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
      Button(prefs.text("Export Markdown (.md)…", zh: "导出 Markdown (.md)…")) { exportTranscript(session, as: .markdown) }
      Button(prefs.text("Export HTML (.html)…", zh: "导出网页 (.html)…")) { exportTranscript(session, as: .html) }
      Button(prefs.text("Export Plain Text (.txt)…", zh: "导出纯文本 (.txt)…")) { exportTranscript(session, as: .text) }
      Divider()
      Button(prefs.text("Copy Entire Conversation", zh: "复制完整对话")) {
        let md = TranscriptFormat.markdown.render(title: session.displayTitle, messages: store.messages)
        NSPasteboard.general.clearContents()
        _ = NSPasteboard.general.setString(md, forType: .string)
      }
    } label: {
      Image(systemName: "square.and.arrow.up")
        .font(.system(size: 13, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: 28, height: 28)
        .contentShape(Rectangle())
    }
    .menuStyle(.borderlessButton)
    .menuIndicator(.hidden)
    .fixedSize()
    .help(prefs.text("Export or Share Conversation", zh: "导出或复制对话"))
    .disabled(!canExportTranscript(session))
  }

  private func exportTranscript(_ session: ChatSession, as format: TranscriptFormat) {
    guard canExportTranscript(session) else { return }
    let content = format.render(title: session.displayTitle, messages: store.messages)
    let panel = NSSavePanel()
    panel.title = prefs.text("Export Transcript", zh: "导出对话记录")
    panel.nameFieldStringValue = "DeepChat Transcript.\(format.rawValue)"
    panel.allowedContentTypes = [format.contentType]
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do {
      try content.write(to: url, atomically: true, encoding: .utf8)
    } catch {
      store.error = prefs.text("Couldn’t save the transcript to the chosen location.", zh: "无法将对话记录保存到所选位置。")
    }
  }

  private func queuedEditNotice(_ session: ChatSession) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      if let edit = store.pendingQueueEdit {
        if store.queueEditFromEarlierGeneration {
          Label(
            prefs.text("The saved edit belongs to earlier history. Its status could not be confirmed.", zh: "保存的队列编辑属于早期历史版本，无法确认状态。"),
            systemImage: "exclamationmark.circle.fill"
          )
        } else {
          Label(
            store.queueEditConflicted
              ? prefs.text("Queue changed. The edit was not applied.", zh: "队列已变更，编辑未生效。")
              : prefs.text("Queue edit not confirmed.", zh: "队列编辑尚未确认。"),
            systemImage: "exclamationmark.circle.fill"
          )
        }
        DisclosureGroup(prefs.text("Saved Edit", zh: "已保存的编辑内容")) {
          ScrollView {
            Text(verbatim: edit.text)
              .textSelection(.enabled)
              .frame(maxWidth: .infinity, alignment: .leading)
          }
          .frame(maxHeight: 80)
          .fixedSize(horizontal: false, vertical: true)
        }
      } else {
        Label(prefs.text("The saved queue edit could not be read.", zh: "无法读取保存的队列编辑记录。"), systemImage: "exclamationmark.circle.fill")
      }
      HStack(spacing: 8) {
        if store.canCheckQueuedEdit {
          Button(store.checkingQueueEdit ? prefs.text("Checking…", zh: "检查中…") : prefs.text("Check Edit Status", zh: "检查编辑状态")) {
            Task { await store.checkQueuedEdit(session) }
          }
          .controlSize(.small)
        }
        Button(prefs.text("Discard Saved Edit…", zh: "丢弃保存的编辑…")) { discardingQueueEditFor = session }
          .controlSize(.small)
      }
      .disabled(store.busy || store.checkingQueueEdit)
    }
    .font(.caption)
    .padding(11)
    .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
    .background(ChatPalette.warningSoft, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 11, style: .continuous)
        .strokeBorder(ChatPalette.warning.opacity(0.25), lineWidth: 1)
    }
    .padding(.horizontal, 28)
  }

  private func composerState(_ session: ChatSession, isLoading: Bool) -> ChatComposer.State {
    if isLoading { return .disabled }
    if store.generating || store.compacting { return .streaming }
    if session.isArchived { return .disabled }
    return store.submitting ? .sending : .ready
  }

  private func emptyState(_ title: String, icon: String) -> some View {
    VStack(spacing: 14) {
      ZStack {
        Circle().fill(ChatPalette.mutedSurface).frame(width: 56, height: 56)
        Image(systemName: icon)
          .font(.system(size: 24, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
      }
      .accessibilityHidden(true)
      Text(verbatim: title).font(.headline)
      if store.ready, store.providers.isEmpty {
        Button(prefs.text("Configure Model Providers…", zh: "配置模型服务商…")) {
          settingsRouter.open(.providers)
        }
        .buttonStyle(.borderedProminent)
      } else if !store.ready {
        Button(prefs.text("Reconnect", zh: "重新连接")) {
          Task { await store.reconnect() }
        }
        .buttonStyle(.borderedProminent)
      }
    }
    .foregroundStyle(ChatPalette.secondaryText)
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private func errorBanner(_ error: String) -> some View {
    HStack(spacing: 10) {
      Image(systemName: "exclamationmark.triangle.fill")
        .foregroundStyle(ChatPalette.danger)
        .accessibilityHidden(true)
      Text(verbatim: error)
        .font(.system(size: 12.5))
        .textSelection(.enabled)
      Spacer()
      Button { if store.error != nil { store.error = nil } else { acp.error = nil } } label: {
        Image(systemName: "xmark")
          .font(.system(size: 11, weight: .semibold))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 22, height: 22)
      }
      .buttonStyle(.plain)
      .accessibilityLabel(prefs.text("Dismiss error", zh: "关闭错误提示"))
    }
    .padding(.horizontal, 14)
    .padding(.vertical, 9)
    .background(ChatPalette.dangerSoft)
    .overlay(alignment: .bottom) {
      Divider().overlay(ChatPalette.danger.opacity(0.2))
    }
  }
}

private struct WatchIdentity: Equatable {
  let session: String?
  let revision: Int
  let ready: Bool
}

/// Pure geometry calculator for split vs fullscreen workspace inspector + floating chat overlay.
struct InspectorPanelLayout: Equatable {
  let isFullscreen: Bool
  let minInspectorWidth: CGFloat
  let maxInspectorWidth: CGFloat
  let splitInspectorWidth: CGFloat
  let splitChatWidth: CGFloat
  let floatingCardSize: CGSize
  let floatingCardOrigin: CGPoint
  let clampedFloatingOffset: CGSize

  static func compute(
    containerSize: CGSize,
    inspectorOpen: Bool,
    inspectorExpanded: Bool,
    preferredInspectorWidth: CGFloat,
    headerHeight: CGFloat,
    bottomClearance: CGFloat,
    floatingOffset: CGSize
  ) -> Self {
    let width = max(0, containerSize.width)
    let height = max(0, containerSize.height)
    let isFullscreen = inspectorOpen && inspectorExpanded

    let minInspector = min(260, max(180, floor(width * 0.42)))
    let maxInspector = min(560, max(minInspector, floor(width * 0.58)))
    let clampedInspector = inspectorOpen
      ? min(max(preferredInspectorWidth, minInspector), maxInspector)
      : 0
    let splitChatWidth = inspectorOpen ? max(0, width - clampedInspector) : width

    let margin: CGFloat = 14
    let topLimit = headerHeight + 8
    let availableFloatingWidth = max(240, width - margin * 2)
    let idealFloatingWidth = min(430, max(300, availableFloatingWidth))
    let floatingWidth = min(idealFloatingWidth, availableFloatingWidth)

    let availableFloatingHeight = max(220, height - topLimit - margin)
    let idealFloatingHeight = min(max(420, floor(height * 0.72)), max(220, height - topLimit - bottomClearance))
    let floatingHeight = min(idealFloatingHeight, availableFloatingHeight)

    let defaultX = max(margin, width - floatingWidth - margin)
    let defaultY = max(topLimit, height - floatingHeight - max(margin, bottomClearance))

    let minX = margin
    let maxX = max(minX, width - floatingWidth - margin)
    let minY = topLimit
    let maxY = max(minY, height - floatingHeight - margin)

    let targetX = min(max(defaultX + floatingOffset.width, minX), maxX)
    let targetY = min(max(defaultY + floatingOffset.height, minY), maxY)
    let clampedOffset = CGSize(width: targetX - defaultX, height: targetY - defaultY)

    return Self(
      isFullscreen: isFullscreen,
      minInspectorWidth: minInspector,
      maxInspectorWidth: maxInspector,
      splitInspectorWidth: isFullscreen ? width : clampedInspector,
      splitChatWidth: splitChatWidth,
      floatingCardSize: CGSize(width: floatingWidth, height: floatingHeight),
      floatingCardOrigin: CGPoint(x: targetX, y: targetY),
      clampedFloatingOffset: clampedOffset
    )
  }
}
