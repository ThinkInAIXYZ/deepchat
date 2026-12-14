import AppKit
import Combine
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Native AppKit NSStatusItem + NSPopover controller so Menu Bar Quick-Ask works seamlessly on macOS 12+.
@MainActor
final class MenuBarController: NSObject {
  private var statusItem: NSStatusItem?
  private let popover = NSPopover()
  private var cancellables: Set<AnyCancellable> = []
  private weak var store: ChatStore?
  private weak var prefs: AppPreferences?

  func attach(store: ChatStore, prefs: AppPreferences) {
    guard self.store == nil else { return }
    self.store = store
    self.prefs = prefs

    popover.behavior = .transient
    popover.animates = true
    popover.contentSize = NSSize(width: 340, height: 400)
    popover.contentViewController = NSHostingController(
      rootView: MenuBarQuickAskView(store: store, prefs: prefs) { [weak self] in
        self?.popover.performClose(nil)
      }
    )

    prefs.$showMenuBarExtra
      .receive(on: DispatchQueue.main)
      .sink { [weak self] show in
        self?.setVisible(show)
      }
      .store(in: &cancellables)

    store.$generating
      .receive(on: DispatchQueue.main)
      .sink { [weak self] generating in
        self?.updateIcon(generating: generating)
      }
      .store(in: &cancellables)
  }

  private func setVisible(_ visible: Bool) {
    if visible {
      if statusItem == nil {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        item.button?.target = self
        item.button?.action = #selector(togglePopover(_:))
        item.button?.toolTip = "DeepChat"
        statusItem = item
        updateIcon(generating: store?.generating == true)
      }
    } else if let item = statusItem {
      popover.performClose(nil)
      NSStatusBar.system.removeStatusItem(item)
      statusItem = nil
    }
  }

  private func updateIcon(generating: Bool) {
    let symbol = generating ? "sparkles" : "bubble.left.and.text.bubble.right"
    let image = NSImage(systemSymbolName: symbol, accessibilityDescription: "DeepChat")
    image?.isTemplate = true
    statusItem?.button?.image = image
  }

  @objc private func togglePopover(_ sender: AnyObject?) {
    guard let button = statusItem?.button else { return }
    if popover.isShown {
      popover.performClose(sender)
    } else {
      popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
      popover.contentViewController?.view.window?.makeKey()
    }
  }
}

/// Lightweight macOS Menu Bar popover for instant Quick-Ask and recent session jump.
struct MenuBarQuickAskView: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  var onClose: () -> Void = {}
  @State private var quickPrompt = ""
  @FocusState private var focused: Bool

  private var topSessions: [ChatSession] {
    let active = store.sessions.filter { !$0.isArchived }
    let pinned = active.filter { store.isPinned($0.id) }
    let rest = active.filter { !store.isPinned($0.id) }
    return Array((pinned + rest).prefix(6))
  }

  private var preferredProvider: ChatProvider? {
    if let model = store.selectedAgent?.defaultModel {
      return store.providers.first { $0.id == model.providerId && $0.modelId == model.modelId }
    }
    return store.providers.first
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 8) {
        Image(systemName: store.generating ? "sparkles" : "bubble.left.and.text.bubble.right.fill")
          .font(.system(size: 13, weight: .semibold))
          .foregroundStyle(store.generating ? Color.accentColor : ChatPalette.text)
        Text("DeepChat")
          .font(.system(size: 13.5, weight: .semibold))
        Spacer()
        if store.ready {
          HStack(spacing: 4) {
            Circle().fill(ChatPalette.success).frame(width: 6, height: 6)
            Text(verbatim: prefs.text("Ready", zh: "就绪"))
              .font(.system(size: 10.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
          }
        } else {
          Text(verbatim: prefs.text("Offline", zh: "未连接"))
            .font(.system(size: 10.5, weight: .medium))
            .foregroundStyle(ChatPalette.danger)
        }
      }
      .padding(.horizontal, 14)
      .padding(.vertical, 11)

      Divider().opacity(0.6)

      VStack(alignment: .leading, spacing: 8) {
        HStack(spacing: 7) {
          TextField(
            prefs.text("Ask DeepChat anything…", zh: "快速向 DeepChat 提问…"),
            text: $quickPrompt
          )
          .textFieldStyle(.plain)
          .font(.system(size: 13))
          .focused($focused)
          .onSubmit(sendQuickAsk)

          Button(action: sendQuickAsk) {
            Image(systemName: "arrow.up.circle.fill")
              .font(.system(size: 20))
              .foregroundStyle(canSendQuickAsk ? Color.accentColor : ChatPalette.tertiaryText)
          }
          .buttonStyle(.plain)
          .disabled(!canSendQuickAsk)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 10, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
        }

        if let provider = preferredProvider {
          HStack(spacing: 6) {
            Label(store.selectedAgent?.displayName ?? "DeepChat", systemImage: "sparkles")
            Text("·")
            Text(verbatim: provider.modelId).lineLimit(1)
          }
          .font(.system(size: 10.5))
          .foregroundStyle(ChatPalette.secondaryText)
        }
      }
      .padding(12)

      if store.generating, let active = store.selectedSession {
        Divider().opacity(0.6)
        HStack(spacing: 8) {
          ProgressView().controlSize(.small)
          VStack(alignment: .leading, spacing: 1) {
            Text(verbatim: prefs.text("Generating reply…", zh: "正在生成回复…"))
              .font(.system(size: 11.5, weight: .semibold))
            Text(verbatim: active.displayTitle)
              .font(.system(size: 11))
              .foregroundStyle(ChatPalette.secondaryText)
              .lineLimit(1)
          }
          Spacer()
          Button(prefs.text("Stop", zh: "停止")) {
            Task { await store.stop(active) }
          }
          .controlSize(.mini)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(ChatPalette.accentSoft.opacity(0.5))
      }

      if !topSessions.isEmpty {
        Divider().opacity(0.6)
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: prefs.text("Recent & Pinned", zh: "置顶与最近对话"))
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .padding(.horizontal, 12)
            .padding(.top, 8)
            .padding(.bottom, 3)

          ForEach(topSessions) { session in
            Button {
              store.selectSession(session)
              bringMainWindowToFront()
            } label: {
              HStack(spacing: 8) {
                Image(systemName: store.isPinned(session.id) ? "pin.fill" : "bubble.left")
                  .font(.system(size: 11))
                  .foregroundStyle(store.selectedSessionID == session.id ? Color.accentColor : ChatPalette.secondaryText)
                  .frame(width: 14)
                Text(verbatim: session.displayTitle)
                  .font(.system(size: 12.5))
                  .lineLimit(1)
                Spacer()
              }
              .padding(.horizontal, 12)
              .padding(.vertical, 6)
              .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
          }
        }
        .padding(.bottom, 6)
      }

      Divider().opacity(0.6)

      HStack(spacing: 10) {
        Button {
          store.selectedSessionID = nil
          bringMainWindowToFront()
        } label: {
          Label(prefs.text("New Chat", zh: "新对话"), systemImage: "square.and.pencil")
        }
        .buttonStyle(.borderless)

        Spacer()

        Button {
          bringMainWindowToFront()
        } label: {
          Text(verbatim: prefs.text("Open Window", zh: "打开窗口"))
        }
        .buttonStyle(.borderless)

        Button {
          SettingsRouter.shared.open(.general)
        } label: {
          Image(systemName: "gearshape")
        }
        .buttonStyle(.borderless)
        .help(prefs.text("Settings…", zh: "设置…"))

        Button {
          NSApp.terminate(nil)
        } label: {
          Image(systemName: "power")
        }
        .buttonStyle(.borderless)
        .help(prefs.text("Quit DeepChat", zh: "退出 DeepChat"))
      }
      .font(.system(size: 12))
      .foregroundStyle(ChatPalette.secondaryText)
      .padding(.horizontal, 12)
      .padding(.vertical, 9)
    }
    .frame(width: 340)
    .preferredColorScheme(prefs.appearance.colorScheme)
    .onAppear { focused = true }
  }

  private var canSendQuickAsk: Bool {
    store.ready && !store.busy
      && !quickPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
      && store.selectedAgentID != nil
  }

  private func sendQuickAsk() {
    let prompt = quickPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !prompt.isEmpty, store.ready, !store.busy, let agentID = store.selectedAgentID else { return }
    quickPrompt = ""
    store.selectedSessionID = nil
    store.updateNewChatDraft(prompt)
    bringMainWindowToFront()
    if let provider = preferredProvider {
      let workspace = store.newChatWorkspace
      Task {
        await store.createSession(provider: provider, agentID: agentID, workspace: workspace)
      }
    }
  }

  private func bringMainWindowToFront() {
    onClose()
    NSApp.activate(ignoringOtherApps: true)
    if let window = NSApp.windows.first(where: { $0.canBecomeMain && !$0.title.contains("Settings") }) {
      window.makeKeyAndOrderFront(nil)
    }
  }
}
