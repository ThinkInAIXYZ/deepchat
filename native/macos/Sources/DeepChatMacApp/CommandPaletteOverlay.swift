import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Spotlight / Raycast-style floating command palette (`⌘K`) with crisp contrast,
/// match highlighting, and IME-safe keyboard navigation.
struct CommandPaletteOverlay: View {
  struct QuickAction: Identifiable {
    let id: String
    let title: String
    let subtitle: String?
    let icon: String
    let shortcut: String?
    let keywords: String
    let perform: () -> Void
  }

  let sessions: [ChatSession]
  let pinnedIDs: Set<String>
  let actions: [QuickAction]
  let onSelectSession: (ChatSession) -> Void
  let onDismiss: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @FocusState private var fieldFocused: Bool
  @State private var query = ""
  @State private var selectedIndex = 0
  @State private var keyMonitor: Any?

  private enum PaletteItem: Identifiable {
    case session(ChatSession)
    case action(QuickAction)

    var id: String {
      switch self {
      case .session(let s): return "session:\(s.id)"
      case .action(let a): return "action:\(a.id)"
      }
    }
  }

  private var trimmedQuery: String {
    query.trimmingCharacters(in: .whitespacesAndNewlines)
  }

  private var matchingSessions: [ChatSession] {
    if trimmedQuery.isEmpty {
      let pinned = sessions.filter { !$0.isArchived && pinnedIDs.contains($0.id) }
      let recent = sessions.filter { !$0.isArchived && !pinnedIDs.contains($0.id) }
      return Array((pinned + recent).prefix(6))
    }
    return sessions.filter {
      $0.displayTitle.localizedStandardContains(trimmedQuery)
        || $0.cwd.localizedStandardContains(trimmedQuery)
    }
  }

  private var matchingActions: [QuickAction] {
    if trimmedQuery.isEmpty { return actions }
    return actions.filter {
      $0.title.localizedStandardContains(trimmedQuery)
        || ($0.subtitle?.localizedStandardContains(trimmedQuery) == true)
        || $0.keywords.localizedStandardContains(trimmedQuery)
    }
  }

  private var flatItems: [PaletteItem] {
    matchingSessions.map(PaletteItem.session) + matchingActions.map(PaletteItem.action)
  }

  var body: some View {
    ZStack(alignment: .top) {
      Color.black.opacity(0.32)
        .ignoresSafeArea()
        .onTapGesture(perform: onDismiss)

      let shape = RoundedRectangle(cornerRadius: 15, style: .continuous)
      VStack(spacing: 0) {
        HStack(spacing: 10) {
          Image(systemName: "magnifyingglass")
            .font(.system(size: 14.5, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
            .frame(width: 20)
            .accessibilityHidden(true)

          TextField(
            prefs.text("Search conversations or run a command…", zh: "搜索对话或输入命令…"),
            text: $query
          )
          .textFieldStyle(.plain)
          .font(.system(size: 14.5))
          .foregroundStyle(ChatPalette.text)
          .focused($fieldFocused)
          .onSubmit(activateSelected)

          Button { query = "" } label: {
            Image(systemName: "xmark.circle.fill")
              .font(.system(size: 13))
              .foregroundStyle(ChatPalette.tertiaryText)
          }
          .buttonStyle(.plain)
          .opacity(query.isEmpty ? 0 : 1)
          .allowsHitTesting(!query.isEmpty)

          ShortcutCap("ESC")
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 13)

        Divider().opacity(0.65)

        if flatItems.isEmpty {
          VStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
              .font(.system(size: 22))
              .foregroundStyle(ChatPalette.tertiaryText)
            Text(verbatim: prefs.text("No matching conversations or commands", zh: "未找到匹配的对话或命令"))
              .font(.callout)
              .foregroundStyle(ChatPalette.secondaryText)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 42)
        } else {
          let estimatedHeight = CGFloat(matchingSessions.count) * 46
            + CGFloat(matchingActions.count) * 44
            + CGFloat((matchingSessions.isEmpty ? 0 : 28) + (matchingActions.isEmpty ? 0 : 28))
            + 20
          ScrollViewReader { proxy in
            ScrollView {
              LazyVStack(alignment: .leading, spacing: 2) {
                if !matchingSessions.isEmpty {
                  sectionHeader(prefs.text("Conversations", zh: "对话"))
                  ForEach(Array(matchingSessions.enumerated()), id: \.element.id) { idx, session in
                    sessionRow(session, index: idx)
                      .id("session:\(session.id)")
                  }
                }
                if !matchingActions.isEmpty {
                  sectionHeader(prefs.text("Commands", zh: "快捷操作"))
                  let offset = matchingSessions.count
                  ForEach(Array(matchingActions.enumerated()), id: \.element.id) { idx, action in
                    actionRow(action, index: offset + idx)
                      .id("action:\(action.id)")
                  }
                }
              }
              .padding(8)
            }
            .frame(height: min(max(estimatedHeight, 120), 340))
            .onChange(of: selectedIndex) { newIdx in
              if flatItems.indices.contains(newIdx) {
                proxy.scrollTo(flatItems[newIdx].id, anchor: .center)
              }
            }
          }
        }

        Divider().opacity(0.65)

        HStack(spacing: 12) {
          HStack(spacing: 4) {
            ShortcutCap("↑↓")
            Text(verbatim: prefs.text("Navigate", zh: "切换"))
          }
          HStack(spacing: 4) {
            ShortcutCap("↩")
            Text(verbatim: prefs.text("Open", zh: "执行"))
          }
          Spacer()
          Text(verbatim: prefs.text("⌘F finds text inside a conversation", zh: "在对话内按 ⌘F 搜索消息正文"))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.secondaryText)
        .padding(.horizontal, 16)
        .padding(.vertical, 9)
      }
      .frame(maxWidth: 560)
      .chatFloatingSurface(in: shape)
      .padding(.top, 76)
      .padding(.horizontal, 24)
    }
    .onAppear {
      selectedIndex = 0
      DispatchQueue.main.async { fieldFocused = true }
      installKeyMonitor()
    }
    .onDisappear { removeKeyMonitor() }
    .onChange(of: query) { _ in selectedIndex = 0 }
  }

  private func sectionHeader(_ title: String) -> some View {
    Text(verbatim: title)
      .font(.system(size: 11, weight: .semibold))
      .foregroundStyle(ChatPalette.tertiaryText)
      .padding(.horizontal, 10)
      .padding(.top, 6)
      .padding(.bottom, 3)
  }

  private func highlightedText(_ source: String, weight: Font.Weight) -> Text {
    guard !trimmedQuery.isEmpty else {
      return Text(verbatim: source).font(.system(size: 13, weight: weight))
    }
    var attributed = AttributedString(source)
    attributed.font = .system(size: 13, weight: weight)
    var searchRange = attributed.startIndex..<attributed.endIndex
    while let range = attributed[searchRange].range(of: trimmedQuery, options: [.caseInsensitive, .diacriticInsensitive]) {
      attributed[range].foregroundColor = Color.accentColor
      attributed[range].font = .system(size: 13, weight: .bold)
      searchRange = range.upperBound..<attributed.endIndex
    }
    return Text(attributed)
  }

  private func sessionRow(_ session: ChatSession, index: Int) -> some View {
    let selected = selectedIndex == index
    let pinned = pinnedIDs.contains(session.id)
    return Button {
      onSelectSession(session)
      onDismiss()
    } label: {
      HStack(spacing: 10) {
        Image(systemName: session.isArchived ? "archivebox" : (pinned ? "pin.fill" : "bubble.left"))
          .font(.system(size: 12.5, weight: .medium))
          .foregroundStyle(selected ? Color.accentColor : ChatPalette.secondaryText)
          .frame(width: 20)
        VStack(alignment: .leading, spacing: 1.5) {
          highlightedText(session.displayTitle, weight: selected ? .semibold : .regular)
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          if !session.cwd.isEmpty {
            Text(verbatim: (session.cwd as NSString).abbreviatingWithTildeInPath)
              .font(.system(size: 11))
              .foregroundStyle(ChatPalette.secondaryText)
              .lineLimit(1)
              .truncationMode(.middle)
          }
        }
        Spacer(minLength: 6)
        if session.isArchived {
          Text(verbatim: prefs.text("Archived", zh: "已归档"))
            .font(.system(size: 10.5))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 7.5)
      .background(selected ? ChatPalette.selection : .clear, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .onHover { hovering in if hovering { selectedIndex = index } }
  }

  private func actionRow(_ action: QuickAction, index: Int) -> some View {
    let selected = selectedIndex == index
    return Button {
      onDismiss()
      action.perform()
    } label: {
      HStack(spacing: 10) {
        Image(systemName: action.icon)
          .font(.system(size: 12.5, weight: .medium))
          .foregroundStyle(selected ? Color.accentColor : ChatPalette.secondaryText)
          .frame(width: 20)
        VStack(alignment: .leading, spacing: 1.5) {
          highlightedText(action.title, weight: selected ? .semibold : .regular)
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          if let subtitle = action.subtitle {
            Text(verbatim: subtitle)
              .font(.system(size: 11))
              .foregroundStyle(ChatPalette.secondaryText)
              .lineLimit(1)
          }
        }
        Spacer(minLength: 6)
        if let shortcut = action.shortcut {
          ShortcutCap(shortcut)
        }
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 7.5)
      .background(selected ? ChatPalette.selection : .clear, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .onHover { hovering in if hovering { selectedIndex = index } }
  }

  private func activateSelected() {
    guard !isComposingIME() else { return }
    guard flatItems.indices.contains(selectedIndex) else { return }
    switch flatItems[selectedIndex] {
    case .session(let session):
      onSelectSession(session)
      onDismiss()
    case .action(let action):
      onDismiss()
      action.perform()
    }
  }

  private func isComposingIME() -> Bool {
    if let textView = NSApp.keyWindow?.firstResponder as? NSTextView {
      return textView.hasMarkedText()
    }
    return false
  }

  private func installKeyMonitor() {
    removeKeyMonitor()
    keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
      guard event.modifierFlags.intersection([.command, .control, .option]).isEmpty else { return event }
      // Never intercept navigation keys while user is picking a CJK IME candidate.
      guard !isComposingIME() else { return event }
      switch event.keyCode {
      case 53: // Esc
        onDismiss()
        return nil
      case 125: // Down arrow
        if !flatItems.isEmpty {
          selectedIndex = (selectedIndex + 1) % flatItems.count
        }
        return nil
      case 126: // Up arrow
        if !flatItems.isEmpty {
          selectedIndex = (selectedIndex - 1 + flatItems.count) % flatItems.count
        }
        return nil
      default:
        return event
      }
    }
  }

  private func removeKeyMonitor() {
    if let keyMonitor {
      NSEvent.removeMonitor(keyMonitor)
      self.keyMonitor = nil
    }
  }
}
