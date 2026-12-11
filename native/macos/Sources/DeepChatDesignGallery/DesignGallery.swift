import AppKit
import DeepChatDesign
import SwiftUI

@main
struct DesignGalleryApp: App {
  @NSApplicationDelegateAdaptor(GalleryDelegate.self) private var delegate

  var body: some Scene {
    WindowGroup("DeepChat · Design Gallery") {
      GalleryWindow()
        .frame(minWidth: 700, minHeight: 540)
    }
    .commands { CommandGroup(replacing: .newItem) {} }
  }
}

final class GalleryDelegate: NSObject, NSApplicationDelegate {
  func applicationDidFinishLaunching(_ notification: Notification) {
    NSApp.setActivationPolicy(.regular)
    NSApp.activate(ignoringOtherApps: true)
  }

  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}

private struct GalleryWindow: View {
  enum Appearance: String, CaseIterable, Identifiable {
    case system = "System", light = "Light", dark = "Dark"
    var id: Self { self }
    var scheme: ColorScheme? { self == .system ? nil : self == .dark ? .dark : .light }
  }

  enum Example: String, CaseIterable, Identifiable {
    case chat = "Design review", stream = "Streaming reply", failure = "Reply unavailable"
    case stopped = "Generation stopped", empty = "New chat"
    var id: String { rawValue }
  }

  @State private var selectedID: String? = Example.chat.id
  @State private var draft = ""
  @State private var submitted: String?
  @State private var appearance: Appearance = .system
  @State private var stopped = false
  @State private var useLegacyMaterial = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  @Environment(\.colorSchemeContrast) private var contrast

  private var example: Example { selectedID.flatMap(Example.init(rawValue:)) ?? .empty }

  var body: some View {
    HSplitView {
      ChatSidebar(agent: "All Agents", groups: groups,
        selection: Binding(get: { selectedID }, set: select),
        onNewChat: { select(Example.empty.id) })
        .frame(minWidth: 202, idealWidth: ChatMetrics.sidebarWidth, maxWidth: 260)
      VStack(spacing: 0) {
        ConversationHeader(title: example.rawValue, workspace: "Product Design") {
          Menu {
            Picker("Appearance", selection: $appearance) {
              ForEach(Appearance.allCases) { appearance in
                Text(appearance.rawValue).tag(appearance)
              }
            }
            #if compiler(>=6.2)
            if #available(macOS 26, *) {
              Divider()
              Toggle("Preview older macOS style", isOn: $useLegacyMaterial)
            }
            #endif
          } label: {
            Label("Appearance", systemImage: "circle.lefthalf.filled").labelStyle(.iconOnly)
          }
          .menuStyle(.borderlessButton)
          .fixedSize()
          .help("Preview appearance")
        }
        Divider()
        ZStack {
          if example == .empty && submitted == nil {
            emptyConversation
              .transition(.opacity)
          } else {
            transcript
              .id(example)
              .transition(.opacity)
          }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
          ChatComposer(text: $draft, placeholder: "Message DeepChat",
            state: example == .stream && !stopped ? .streaming : .ready,
            modelName: "Preview Model", workspaceName: "Product Design",
            onSend: { withAnimation(motion) { submitted = draft; draft = "" } },
            onStop: { withAnimation(motion) { stopped = true } })
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
            .padding(.bottom, 18)
            .frame(maxWidth: .infinity)
        }
      }
      .frame(minWidth: 475, idealWidth: 770)
      .background(ChatPalette.canvas)
    }
    .chatAllowsGlass(!useLegacyMaterial)
    .preferredColorScheme(appearance.scheme)
  }

  private var motion: Animation? {
    guard !reduceMotion else { return nil }
    #if compiler(>=6.2)
    if #available(macOS 26, *), !useLegacyMaterial, !reduceTransparency, contrast != .increased {
      return .spring(duration: 0.38, bounce: 0.15)
    }
    #endif
    return .easeOut(duration: 0.14)
  }

  private func select(_ id: String?) {
    withAnimation(motion) {
      selectedID = id
      draft = ""
      submitted = nil
      stopped = false
    }
  }

  private var groups: [ChatSidebar.Group] {
    [
      .init(id: "workspace", title: "Product Design", icon: "folder", rows: [
        .init(id: Example.chat.id, title: Example.chat.rawValue, status: .completed),
        .init(id: Example.stream.id, title: Example.stream.rawValue,
          status: example == .stream && !stopped ? .working : .idle),
        .init(id: Example.failure.id, title: Example.failure.rawValue, status: .failed),
        .init(id: Example.stopped.id, title: Example.stopped.rawValue),
      ]),
      .init(id: "chats", title: "Chats", rows: [
        .init(id: Example.empty.id, title: Example.empty.rawValue),
      ]),
    ]
  }

  private var emptyConversation: some View {
    VStack(spacing: 10) {
      Image(systemName: "bubble.left.and.bubble.right")
        .font(.system(size: 24, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .accessibilityHidden(true)
      Text("Start a new chat").font(.title2.weight(.semibold))
      Text("Write a message below to preview the composer.")
        .font(.callout)
        .foregroundStyle(ChatPalette.secondaryText)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private var transcript: some View {
    ScrollViewReader { proxy in
      ScrollView {
        VStack(spacing: 24) {
          if example != .empty {
            ConversationMessageRow(role: .user,
              text: "Can you turn today’s design review into a short handoff for the macOS team?")
            ConversationMessageRow(role: .assistant, name: "DeepChat", text: assistantText,
              timestamp: "10:24", state: assistantState)
          }
          if let submitted {
            ConversationMessageRow(role: .user, text: submitted).id("latest")
          }
        }
        .frame(maxWidth: ChatMetrics.contentWidth)
        .padding(.horizontal, 26)
        .padding(.vertical, 28)
        .frame(maxWidth: .infinity)
      }
      .onChange(of: submitted) { _ in proxy.scrollTo("latest", anchor: .bottom) }
    }
  }

  private var assistantText: String {
    switch example {
    case .chat:
      return """
        ### Handoff for the next prototype

        - Keep conversations grouped by **workspace**.
        - Let macOS handle selection and keyboard focus.
        - Keep the model visible beside Send.

        > Review empty and error states before connecting the live app.

        | Surface | Status |
        | :--- | :--- |
        | Sidebar | In review |
        | Composer | Ready |

        ```swift
        let model = "Preview Model"
        ```
        """
    case .stream, .stopped:
      return "I’d start with the sidebar and composer. These are the two surfaces people touch in every conversation."
    case .failure, .empty: return ""
    }
  }

  private var assistantState: ConversationMessageRow.State {
    switch example {
    case .failure: return .failed("The model did not respond. This is an example of the error state.")
    case .stream: return stopped ? .stopped : .streaming
    case .stopped: return .stopped
    default: return .complete
    }
  }
}
