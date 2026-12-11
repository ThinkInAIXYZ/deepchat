import AppKit
import DeepChatHostProtocol
import SwiftUI

@main
struct DeepChatMacApp: App {
  @NSApplicationDelegateAdaptor private var delegate: PreviewDelegate
  @StateObject private var store = ChatStore()

  var body: some Scene {
    WindowGroup("DeepChat Native Preview") {
      ChatWindow(store: store)
        .frame(minWidth: 670, minHeight: 440)
        .task {
          delegate.host = store.host
          await store.open()
        }
    }
    .commands { CommandGroup(replacing: .newItem) {} }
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

private struct ChatWindow: View {
  @ObservedObject var store: ChatStore
  @State private var showsProviders = false
  @State private var newChatWorkspace: URL?

  var body: some View {
    NavigationView {
      sidebar.frame(minWidth: 200, idealWidth: 225)
      VStack(spacing: 0) {
        if let error = store.error { errorBanner(error) }
        if !store.ready {
          if store.busy { ProgressView("Starting DeepChat…").frame(maxWidth: .infinity, maxHeight: .infinity) }
          else { emptyState("DeepChat is not connected", icon: "bolt.slash") }
        } else if let session = store.selectedSession {
          chat(session)
        } else {
          emptyState(store.providers.isEmpty ? "Add a model provider to get started" : "Start a new chat",
            icon: "bubble.left.and.bubble.right")
        }
      }
      .frame(minWidth: 460)
    }
    .task(id: WatchIdentity(session: store.selectedSessionID, revision: store.watchVersion, ready: store.ready)) {
      await store.watch(store.selectedSessionID)
    }
    .sheet(isPresented: $showsProviders) { ProviderSheet(store: store) }
  }

  private var sidebar: some View {
    VStack(spacing: 0) {
      List(selection: $store.selectedSessionID) {
        ForEach(store.sessions, id: \.id) { session in
          Label(session.title.isEmpty ? NSLocalizedString("New chat", comment: "") : session.title,
            systemImage: "bubble.left")
            .lineLimit(1)
            .tag(session.id)
        }
      }
      .listStyle(.sidebar)
      Divider()
      HStack {
        Menu {
          ForEach(store.providers, id: \.rowID) { provider in
            Button("\(provider.name) — \(provider.modelId)") {
              let workspace = newChatWorkspace
              Task { await store.createSession(provider: provider, workspace: workspace) }
            }
          }
        } label: {
          Label("New Chat", systemImage: "plus")
        }
        .disabled(!store.ready || store.busy || store.providers.isEmpty)
        Spacer()
        Button { showsProviders = true } label: {
          Image(systemName: "gearshape")
        }
        .help("Model Providers")
        .accessibilityLabel("Model Providers")
        .disabled(!store.ready)
      }
      .padding(.horizontal, 12)
      .padding(.vertical, 8)
      Menu {
        Button("Choose Folder…", action: chooseWorkspace)
        Button("Use Private Workspace") { newChatWorkspace = nil }
          .disabled(newChatWorkspace == nil)
      } label: {
        Label {
          if let newChatWorkspace {
            Text(verbatim: newChatWorkspace.lastPathComponent)
          } else {
            Text("Private Workspace")
          }
        } icon: { Image(systemName: "folder") }
        .lineLimit(1)
      }
      .help(newChatWorkspace?.path ?? NSLocalizedString("Workspace for new chats", comment: ""))
      .accessibilityLabel("Workspace for new chats")
      .disabled(!store.ready || store.busy)
      .padding(.horizontal, 12)
      .padding(.bottom, 10)
    }
  }

  private func chooseWorkspace() {
    let picker = NSOpenPanel()
    picker.title = NSLocalizedString("Choose a Workspace for New Chats", comment: "")
    picker.prompt = NSLocalizedString("Choose", comment: "")
    picker.canChooseFiles = false
    picker.canChooseDirectories = true
    picker.allowsMultipleSelection = false
    picker.directoryURL = newChatWorkspace
    if picker.runModal() == .OK { newChatWorkspace = picker.url }
  }

  private func chat(_ session: ChatSession) -> some View {
    VStack(spacing: 0) {
      HStack {
        VStack(alignment: .leading, spacing: 3) {
          Text(session.title.isEmpty ? NSLocalizedString("New chat", comment: "") : session.title)
            .font(.headline).lineLimit(1)
          if !session.cwd.isEmpty {
            Label {
              Text(verbatim: (session.cwd as NSString).abbreviatingWithTildeInPath)
            } icon: { Image(systemName: "folder") }
            .font(.caption)
            .foregroundStyle(.secondary)
            .lineLimit(1)
            .truncationMode(.middle)
            .help(session.cwd)
          }
        }
        Spacer()
        if store.generating {
          ProgressView().controlSize(.small)
            .accessibilityLabel("Generating response")
        }
      }
      .padding(12)
      Divider()
      if store.loadingHistory || store.historySessionID != session.id {
        ProgressView("Loading chat…").frame(maxWidth: .infinity, maxHeight: .infinity)
      } else if store.messages.isEmpty && store.failure == nil && store.liveText == nil {
        emptyState("Send a message", icon: "bubble.left")
      } else {
        ScrollViewReader { scroll in
          ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
              ForEach(store.messages, id: \.id) { message in
                messageRow(message.role == "user" ? "You" : "Assistant", message.text)
              }
              if let live = store.liveText, !live.isEmpty { messageRow("Assistant", live) }
              if let failure = store.failure {
                Text(verbatim: failure).foregroundStyle(.secondary).textSelection(.enabled)
              }
              Color.clear.frame(height: 1).id(TranscriptAnchor.bottom)
            }
            .padding(18)
          }
          .onAppear { scroll.scrollTo(TranscriptAnchor.bottom, anchor: .bottom) }
          // Only jump on new turns/chunks while generating, not background refresh of an idle chat.
          .onChange(of: store.messages.last?.id) { _ in
            scroll.scrollTo(TranscriptAnchor.bottom, anchor: .bottom)
          }
          .onChange(of: store.liveText) { _ in
            scroll.scrollTo(TranscriptAnchor.bottom, anchor: .bottom)
          }
        }
      }
      Divider()
      HStack(alignment: .bottom, spacing: 12) {
        TextEditor(text: $store.draft)
          .font(.body)
          .accessibilityLabel("Message")
          .frame(height: 64)
          .padding(5)
          .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(.quaternary))
          .disabled(store.loadingHistory || store.historySessionID != session.id)
        if store.generating && store.historySessionID == session.id {
          Button { Task { await store.stop() } } label: {
            Label("Stop", systemImage: "stop.fill")
          }
          .disabled(store.busy)
          .keyboardShortcut(.escape, modifiers: [])
        } else {
          Button { Task { await store.send() } } label: {
            Label("Send", systemImage: "arrow.up")
          }
          .buttonStyle(.borderedProminent)
          .keyboardShortcut(.return, modifiers: .command)
          .disabled(!store.canSend)
        }
      }
      .padding(12)
    }
  }

  private func messageRow(_ role: LocalizedStringKey, _ text: String) -> some View {
    VStack(alignment: .leading, spacing: 5) {
      Text(role).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
      Text(verbatim: text).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
    }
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

private enum TranscriptAnchor: Hashable { case bottom }