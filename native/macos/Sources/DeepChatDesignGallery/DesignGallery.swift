import AppKit
import DeepChatDesign
import SwiftUI

@main
struct DesignGalleryApp: App {
  @NSApplicationDelegateAdaptor(GalleryDelegate.self) private var delegate

  var body: some Scene {
    WindowGroup("DeepChat · Design Gallery") {
      GalleryWindow()
        .frame(minWidth: 740, idealWidth: 1080, minHeight: 540, idealHeight: 720)
    }
    .windowStyle(.hiddenTitleBar)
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
    case chat = "Design & Code Review"
    case thinking = "Reasoning & Diff"
    case stream = "Streaming reply"
    case failure = "Reply unavailable"
    case stopped = "Generation stopped"
    case empty = "New chat"
    var id: String { rawValue }
  }

  @State private var selectedID: String? = Example.chat.id
  @State private var draft = ""
  @State private var submitted: String?
  @State private var appearance: Appearance = .system
  @State private var fontScale: ChatFontScalePreset = .standard
  @State private var stopped = false
  @State private var useLegacyMaterial = false
  @State private var customTitle: String?
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  @Environment(\.colorSchemeContrast) private var contrast

  private var example: Example { selectedID.flatMap(Example.init(rawValue:)) ?? .empty }

  var body: some View {
    HStack(spacing: 0) {
      ChatSidebar(
        agent: "All Agents",
        groups: groups,
        selection: Binding(get: { selectedID }, set: select),
        onNewChat: { select(Example.empty.id) },
        onSearch: {},
        topSafeInset: 38,
        hostStatus: .connected("Ready")
      )
      .frame(width: ChatMetrics.sidebarWidth)

      VStack(spacing: 0) {
        ConversationHeader(
          title: customTitle ?? example.rawValue,
          workspace: "deepchat-macos",
          onRename: { customTitle = $0 }
        ) {
          Menu {
            Picker("Appearance", selection: $appearance) {
              ForEach(Appearance.allCases) { appearance in
                Text(appearance.rawValue).tag(appearance)
              }
            }
            Divider()
            Picker("Font Size", selection: $fontScale) {
              ForEach(ChatFontScalePreset.allCases) { scale in
                Text(scale.rawValue.capitalized).tag(scale)
              }
            }
            #if compiler(>=6.2)
            if #available(macOS 26, *) {
              Divider()
              Toggle("Preview older macOS style", isOn: $useLegacyMaterial)
            }
            #endif
          } label: {
            Image(systemName: "circle.lefthalf.filled")
              .font(.system(size: 13.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(width: 28, height: 28)
          }
          .menuStyle(.borderlessButton)
          .menuIndicator(.hidden)
          .fixedSize()
          .help("Preview appearance")
        }
        Divider().opacity(0.6)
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
          ChatComposer(
            text: $draft,
            placeholder: "Message DeepChat…",
            state: example == .stream && !stopped ? .streaming : .ready,
            modelName: "claude-sonnet-4",
            returnSends: true,
            workspaceName: "deepchat-macos",
            onAttach: {},
            onSend: { withAnimation(motion) { submitted = draft; draft = "" } },
            onStop: { withAnimation(motion) { stopped = true } }
          )
          .frame(maxWidth: ChatMetrics.contentWidth)
          .padding(.horizontal, 28)
          .padding(.top, 14)
          .padding(.bottom, 18)
          .frame(maxWidth: .infinity)
          .background {
            LinearGradient(
              stops: [
                .init(color: ChatPalette.canvas.opacity(0), location: 0),
                .init(color: ChatPalette.canvas.opacity(0.92), location: 0.3),
                .init(color: ChatPalette.canvas, location: 1.0),
              ],
              startPoint: .top,
              endPoint: .bottom
            )
            .allowsHitTesting(false)
          }
        }
      }
      .frame(minWidth: 480, maxWidth: .infinity, maxHeight: .infinity)
      .background(ChatPalette.canvas)
      .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
      .overlay {
        RoundedRectangle(cornerRadius: 12, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          .allowsHitTesting(false)
      }
      .padding(.top, 6)
      .padding(.trailing, 6)
      .padding(.bottom, 6)
    }
    .background(ChatPalette.sidebarSurface)
    .ignoresSafeArea(.container, edges: .top)
    .chatAllowsGlass(!useLegacyMaterial)
    .chatFontScale(fontScale.multiplier)
    .preferredColorScheme(appearance.scheme)
  }

  private var motion: Animation? {
    guard !reduceMotion else { return nil }
    #if compiler(>=6.2)
    if #available(macOS 26, *), !useLegacyMaterial, !reduceTransparency, contrast != .increased {
      return .spring(duration: 0.34, bounce: 0.14)
    }
    #endif
    return .easeOut(duration: 0.14)
  }

  private func select(_ id: String?) {
    withAnimation(motion) {
      selectedID = id
      customTitle = nil
      draft = ""
      submitted = nil
      stopped = false
    }
  }

  private var groups: [ChatSidebar.Group] {
    [
      .init(id: "workspace", title: "deepchat-macos", icon: "folder", rows: [
        .init(id: Example.chat.id, title: Example.chat.rawValue, status: .completed, isPinned: true, shortcutHint: "⌘1"),
        .init(id: Example.thinking.id, title: Example.thinking.rawValue, status: .idle, shortcutHint: "⌘2"),
        .init(id: Example.stream.id, title: Example.stream.rawValue,
          status: example == .stream && !stopped ? .working : .idle, shortcutHint: "⌘3"),
        .init(id: Example.failure.id, title: Example.failure.rawValue, status: .failed),
        .init(id: Example.stopped.id, title: Example.stopped.rawValue),
      ]),
      .init(id: "chats", title: "Chats", icon: "bubble.left.and.bubble.right", rows: [
        .init(id: Example.empty.id, title: Example.empty.rawValue),
      ]),
    ]
  }

  private var emptyConversation: some View {
    VStack(spacing: 12) {
      ZStack {
        RoundedRectangle(cornerRadius: 14, style: .continuous).fill(ChatPalette.accentSoft)
        Image(systemName: "sparkles")
          .font(.system(size: 24, weight: .semibold))
          .foregroundStyle(Color.accentColor)
      }
      .frame(width: 52, height: 52)
      .accessibilityHidden(true)
      Text("What shall we build today?").font(.title.weight(.bold))
      Text("Type multiple lines below to test auto-growing Liquid Glass composer.")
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
            ConversationMessageRow(
              role: .user,
              text: "Can you turn today’s design review into a native macOS handoff with syntax-highlighted Swift?"
            )
            ConversationMessageRow(
              role: .assistant,
              name: "DeepChat",
              text: assistantText,
              timestamp: "10:24",
              state: assistantState
            )
          }
          if let submitted {
            ConversationMessageRow(role: .user, text: submitted).id("latest")
          }
        }
        .frame(maxWidth: ChatMetrics.contentWidth)
        .padding(.horizontal, 28)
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
        ### Native macOS Design Polish

        - Unified transparent titlebar with full-height translucent **sidebar**.
        - Auto-growing `ChatComposer` with clipboard screenshot paste (`⌘V`) and drag highlight.
        - Syntax-highlighted code blocks with horizontal scroll and `Copied` feedback.

        > Review light, dark, and Liquid Glass surfaces before shipping.

        | Surface | macOS 26+ | Status |
        | :--- | :--- | ---: |
        | Floating Composer | Liquid Glass | Ready |
        | Spotlight Palette (`⌘K`) | Elevated Glass | Ready |
        | Native Settings (`⌘,`) | Two-column System Settings | Ready |

        ```swift
        // Native auto-growing glass composer
        struct DeepChatComposer: View {
          let model: String = "claude-sonnet-4"
          var body: some View {
            Text("Hello, macOS!")
          }
        }
        ```
        """
    case .thinking:
      return """
        <think>
        1. Inspect the existing HSplitView chrome and notice the double titlebar.
        2. Replace with hiddenTitleBar + unified drag area + collapsible sidebar.
        3. Preserve macOS 12 deployment target while enabling Liquid Glass on macOS 26+.
        </think>

        Here is the concise diff for the unified window upgrade:

        ```diff
        - HSplitView {
        + HStack(spacing: 0) {
        +   if showsSidebar { sidebar }
        ```
        """
    case .stream:
      return """
        ### Streaming live Markdown

        Code blocks format **while streaming** without flashing raw backticks:

        ```swift
        func greet(_ name: String) -> String {
          return "Welcome to DeepChat, \\(name)"
        """
    case .stopped:
      return "I’d start with the unified toolbar, auto-growing composer, and syntax-highlighted Markdown."
    case .failure, .empty: return ""
    }
  }

  private var assistantState: ConversationMessageRow.State {
    switch example {
    case .failure: return .failed("The model did not respond. Check your provider endpoint in Settings.")
    case .stream: return stopped ? .stopped : .streaming
    case .stopped: return .stopped
    default: return .complete
    }
  }
}
