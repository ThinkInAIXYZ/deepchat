import DeepChatHostProtocol
import SwiftUI

/// Searches the native conversation index without opening unrelated histories.
struct ConversationSearchSheet: View {
  let sessions: [ChatSession]
  let onSelect: (ChatSession) -> Void
  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.dismiss) private var dismiss
  @FocusState private var focused: Bool
  @State private var query = ""
  @State private var selection: String?

  private var results: [ChatSession] {
    let phrase = query.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !phrase.isEmpty else { return sessions }
    return sessions.filter {
      $0.displayTitle.localizedStandardContains(phrase) || $0.cwd.localizedStandardContains(phrase)
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(verbatim: prefs.text("Search Conversations", zh: "搜索对话")).font(.headline)
      TextField(prefs.text("Conversation title or workspace", zh: "按对话标题或工作区路径搜索"), text: $query)
        .focused($focused)
        .onSubmit(openSelected)
      if results.isEmpty {
        Text(verbatim: prefs.text("No matching conversations", zh: "没有匹配的对话"))
          .foregroundStyle(.secondary)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        List(selection: $selection) {
          ForEach(results) { session in
            VStack(alignment: .leading, spacing: 3) {
              Label(session.displayTitle, systemImage: session.isArchived ? "archivebox" : "bubble.left")
              if !session.cwd.isEmpty {
                Text(verbatim: (session.cwd as NSString).abbreviatingWithTildeInPath)
                  .font(.caption)
                  .foregroundStyle(.secondary)
              }
            }
            .lineLimit(1)
            .tag(session.id)
            .onTapGesture(count: 2) { onSelect(session) }
          }
        }
        .listStyle(.inset)
      }
      HStack {
        Text(verbatim: prefs.text("To search messages, open a conversation and press ⌘F.", zh: "如需检索消息正文，请打开对话后按 ⌘F。"))
          .font(.caption)
          .foregroundStyle(.secondary)
        Spacer()
        Button(prefs.text("Cancel", zh: "取消")) { dismiss() }.keyboardShortcut(.cancelAction)
        Button(prefs.text("Open", zh: "打开"), action: openSelected).disabled(results.isEmpty)
      }
    }
    .padding(20)
    .frame(width: 540, height: 360)
    .onAppear {
      selection = results.first?.id
      focused = true
    }
    .onChange(of: query) { _ in selection = results.first?.id }
  }

  private func openSelected() {
    if let session = results.first(where: { $0.id == selection }) ?? results.first {
      onSelect(session)
    }
  }
}

extension ChatSession {
  var displayTitle: String {
    title.isEmpty ? AppPreferences.localized("New chat", zh: "新对话") : title
  }
}
