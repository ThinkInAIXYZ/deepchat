import DeepChatHostProtocol
import SwiftUI

struct ChatQueueView: View {
  let inputs: [ChatQueuedInput]
  let capacity: Int?
  let canChange: Bool
  let editableInputID: String?
  let movableTurnID: String?
  let move: (ChatQueueMove) -> Void
  let remove: (String) -> Void
  let save: (String, String) async -> Bool
  @State private var editing: ChatQueuedInput?
  @State private var editedText = ""
  @State private var saving = false
  @FocusState private var editorFocused: Bool

  var body: some View {
    if !inputs.isEmpty || editing != nil {
      VStack(alignment: .leading, spacing: 7) {
        Group {
          if let capacity {
            Label("Queued \(inputs.count)/\(capacity)", systemImage: "text.badge.clock")
          } else {
            Label("Queued Messages", systemImage: "text.badge.clock")
          }
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(.secondary)
        .accessibilityAddTraits(.isHeader)
        if !inputs.isEmpty {
          ScrollView {
            VStack(alignment: .leading, spacing: 4) {
              ForEach(inputs) { input in
                if editing?.id == input.id { editor(input) }
                else { row(input) }
              }
            }
          }
          .frame(maxHeight: editing != nil ? 210 : 120)
          .fixedSize(horizontal: false, vertical: true)
        }
        if let editing, !inputs.contains(where: { $0.id == editing.id }) { editor(editing) }
        if let capacity, inputs.count >= capacity {
          Text("Waiting lane is full (max \(capacity)).")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
      }
      .padding(10)
      .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
    }
  }

  private func row(_ input: ChatQueuedInput) -> some View {
    HStack(spacing: 8) {
      Text(verbatim: input.text)
        .font(.callout)
        .lineLimit(2)
        .frame(maxWidth: .infinity, alignment: .leading)
      if input.isRemovable {
        moveButton(input, up: true)
        moveButton(input, up: false)
        if editableInputID == input.id {
          Button {
            editedText = input.text
            editing = input
          } label: {
            Image(systemName: "pencil")
          }
          .buttonStyle(.borderless)
          .disabled(editing != nil)
          .help("Edit queued message")
          .accessibilityLabel("Edit queued message")
        }
        Button {
          remove(input.id)
        } label: {
          Image(systemName: "xmark.circle")
        }
        .buttonStyle(.borderless)
        .disabled(!canChange || editing != nil)
        .help("Remove queued message")
        .accessibilityLabel("Remove queued message: \(input.text)")
      } else {
        Text("Starting…")
          .font(.caption)
          .foregroundStyle(.secondary)
      }
    }
    .padding(.vertical, 3)
  }

  @ViewBuilder private func moveButton(_ input: ChatQueuedInput, up: Bool) -> some View {
    if let change = ChatQueueMove.moving(input.id, up: up, in: inputs, turnId: movableTurnID) {
      Button { move(change) } label: { Image(systemName: up ? "arrow.up" : "arrow.down") }
        .buttonStyle(.borderless)
        .disabled(editing != nil)
        .help(up ? Text("Move up in queue") : Text("Move down in queue"))
        .accessibilityLabel(up ? Text("Move queued message up") : Text("Move queued message down"))
        .accessibilityValue(Text(verbatim: input.text))
    }
  }

  private func editor(_ input: ChatQueuedInput) -> some View {
    VStack(alignment: .leading, spacing: 5) {
      TextEditor(text: $editedText)
        .font(.callout)
        .frame(height: 60)
        .accessibilityLabel("Edit queued message")
        .focused($editorFocused)
        .onAppear { editorFocused = true }
      if canChange && editableInputID != input.id {
        Text("This message is no longer the editable queue item. You can copy your changes or cancel.")
          .font(.caption)
          .foregroundStyle(.secondary)
      } else if editedText.utf8.count > ChatQueuedInput.maximumEditableTextBytes {
        Text("Shorten this message to 32 KB or less.")
          .font(.caption)
          .foregroundStyle(.secondary)
      }
      HStack {
        Spacer()
        Button("Cancel") { closeEditor() }
        Button("Save") {
          saving = true
          let replacement = editedText
          Task {
            if await save(input.id, replacement) { closeEditor() }
            saving = false
          }
        }
        .disabled(editableInputID != input.id || !PendingQueuedEdit.canEdit(to: editedText)
          || input.text.utf8.elementsEqual(editedText.utf8))
      }
      .font(.caption)
    }
    .disabled(saving)
    .padding(.vertical, 3)
  }

  private func closeEditor() {
    editing = nil
    editedText = ""
  }
}

struct QueueMoveNotice: View {
  @ObservedObject var store: ChatStore
  let session: ChatSession
  @State private var discarding = false

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      if let move = store.pendingQueueMove {
        if move.generation != (session.generation ?? 0) {
          Text("The saved queue move belongs to an earlier version of this conversation.")
        } else {
          Text("Queue move unconfirmed. Check its status to see whether the order was saved.")
        }
      } else {
        Text("The saved queue move could not be read.")
      }
      HStack {
        if store.canCheckQueueMove {
          Button(store.checkingQueueMove ? "Checking…" : "Check Move Status") {
            Task { await store.checkQueueMove(session) }
          }
        }
        Button("Forget Saved Move…") { discarding = true }
      }
      .disabled(store.busy || store.checkingQueueMove)
    }
    .font(.caption)
    .frame(maxWidth: .infinity, alignment: .leading)
    .confirmationDialog("Forget This Queue Move?", isPresented: $discarding, titleVisibility: .visible) {
      Button("Forget Saved Move", role: .destructive) { store.discardQueueMove(session) }
      Button("Cancel", role: .cancel) {}
    } message: { Text("DeepChat will stop checking this move. The queue will keep its current order.") }
  }
}
