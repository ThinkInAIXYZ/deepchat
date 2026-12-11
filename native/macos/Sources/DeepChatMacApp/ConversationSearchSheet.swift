import DeepChatHostProtocol
import SwiftUI

/// Searches the native conversation index without opening unrelated histories.
struct ConversationSearchSheet: View {
  let sessions: [ChatSession]
  let onSelect: (ChatSession) -> Void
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
      Text("Search Conversations").font(.headline)
      TextField("Conversation title or workspace", text: $query)
        .focused($focused)
        .onSubmit(openSelected)
      if results.isEmpty {
        Text("No matching conversations")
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
        Text("To search messages, open a conversation and press ⌘F.")
          .font(.caption)
          .foregroundStyle(.secondary)
        Spacer()
        Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
        Button("Open", action: openSelected).disabled(results.isEmpty)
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
    title.isEmpty ? NSLocalizedString("New chat", comment: "Untitled conversation") : title
  }
}
