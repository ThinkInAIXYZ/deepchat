import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

struct ChatQueueView: View {
  let inputs: [ChatQueuedInput]
  let capacity: Int?
  let canChange: Bool
  let editableInputID: String?
  let movableTurnID: String?
  let steerableTurnID: String?
  let changeQueue: (PendingQueueChange.Change) -> Void
  let remove: (String) -> Void
  let save: (String, String) async -> Bool

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var editing: ChatQueuedInput?
  @State private var editedText = ""
  @State private var saving = false
  @FocusState private var editorFocused: Bool

  var body: some View {
    if !inputs.isEmpty || editing != nil {
      let shape = RoundedRectangle(cornerRadius: 13, style: .continuous)
      VStack(alignment: .leading, spacing: 8) {
        HStack(spacing: 6) {
          Image(systemName: "text.badge.clock")
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(Color.accentColor)
          Text(verbatim: capacity.map {
            prefs.text("Queued \(inputs.count)/\($0)", zh: "待发队列 \(inputs.count)/\($0)")
          } ?? prefs.text("Queued Messages", zh: "待发队列"))
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .accessibilityAddTraits(.isHeader)
          Spacer()
          if let capacity, inputs.count >= capacity {
            Text(verbatim: prefs.text("Full", zh: "已满"))
              .font(.system(size: 10.5, weight: .semibold))
              .foregroundStyle(ChatPalette.warning)
              .padding(.horizontal, 6)
              .padding(.vertical, 1.5)
              .background(ChatPalette.warningSoft, in: Capsule())
          }
        }

        if !inputs.isEmpty {
          ScrollView {
            VStack(alignment: .leading, spacing: 5) {
              ForEach(inputs) { input in
                if editing?.id == input.id { editor(input) }
                else { row(input) }
              }
            }
          }
          .frame(maxHeight: editing != nil ? 210 : 124)
          .fixedSize(horizontal: false, vertical: true)
        }
        if let editing, !inputs.contains(where: { $0.id == editing.id }) { editor(editing) }
      }
      .padding(11)
      .chatFloatingSurface(in: shape)
    }
  }

  private func row(_ input: ChatQueuedInput) -> some View {
    HStack(spacing: 8) {
      Text(verbatim: input.text)
        .font(.system(size: 12.5))
        .lineLimit(2)
        .frame(maxWidth: .infinity, alignment: .leading)

      if input.isRemovable {
        HStack(spacing: 3) {
          if input.isSteerable == true, let turnId = steerableTurnID,
            let target = try? ChatQueueSteer(turnId: turnId, inputId: input.id) {
            queueActionButton(icon: "arrow.turn.up.right", help: prefs.text("Insert into current turn", zh: "插入当前轮次")) {
              changeQueue(.steer(target))
            }
            .disabled(editing != nil)
            .accessibilityLabel(prefs.text("Insert into current turn", zh: "插入当前轮次"))
            .accessibilityValue(Text(verbatim: input.text))
          }
          moveButton(input, up: true)
          moveButton(input, up: false)
          if editableInputID == input.id {
            queueActionButton(icon: "pencil", help: prefs.text("Edit queued message", zh: "编辑待发消息")) {
              editedText = input.text
              editing = input
            }
            .disabled(editing != nil)
            .accessibilityLabel(prefs.text("Edit queued message", zh: "编辑待发消息"))
          }
          queueActionButton(icon: "xmark", help: prefs.text("Remove queued message", zh: "移除待发消息")) {
            remove(input.id)
          }
          .disabled(!canChange || editing != nil)
          .accessibilityLabel(prefs.text("Remove queued message: \(input.text)", zh: "移除待发消息：\(input.text)"))
        }
      } else {
        Text(verbatim: prefs.text("Starting…", zh: "即将发送…"))
          .font(.caption)
          .foregroundStyle(ChatPalette.secondaryText)
      }
    }
    .padding(.horizontal, 9)
    .padding(.vertical, 6)
    .background(ChatPalette.mutedSurface.opacity(0.7), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
  }

  private func queueActionButton(icon: String, help: String, action: @escaping () -> Void) -> some View {
    Button(action: action) {
      Image(systemName: icon)
        .font(.system(size: 10.5, weight: .semibold))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: 22, height: 22)
        .background(ChatPalette.hoverFill.opacity(0.6), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
    }
    .buttonStyle(.plain)
    .help(help)
  }

  @ViewBuilder private func moveButton(_ input: ChatQueuedInput, up: Bool) -> some View {
    if let change = ChatQueueMove.moving(input.id, up: up, in: inputs, turnId: movableTurnID) {
      queueActionButton(
        icon: up ? "arrow.up" : "arrow.down",
        help: up ? prefs.text("Move up in queue", zh: "上移") : prefs.text("Move down in queue", zh: "下移")
      ) {
        changeQueue(.move(change))
      }
      .disabled(editing != nil)
      .accessibilityLabel(Text(verbatim: up ? prefs.text("Move queued message up", zh: "上移待发消息") : prefs.text("Move queued message down", zh: "下移待发消息")))
      .accessibilityValue(Text(verbatim: input.text))
    }
  }

  private func editor(_ input: ChatQueuedInput) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      TextEditor(text: $editedText)
        .font(.callout)
        .frame(height: 64)
        .padding(4)
        .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 7, style: .continuous)
            .strokeBorder(ChatPalette.focus.opacity(0.5), lineWidth: 1)
        }
        .accessibilityLabel(prefs.text("Edit queued message", zh: "编辑待发消息"))
        .focused($editorFocused)
        .onAppear { editorFocused = true }
      if canChange && editableInputID != input.id {
        Text(verbatim: prefs.text(
          "This message is no longer the editable queue item. You can copy your changes or cancel.",
          zh: "该消息已不再是可编辑的队尾项，可复制内容后取消。"
        ))
        .font(.caption)
        .foregroundStyle(ChatPalette.secondaryText)
      } else if editedText.utf8.count > ChatQueuedInput.maximumEditableTextBytes {
        Text(verbatim: prefs.text("Shorten this message to 32 KB or less.", zh: "请将内容缩减至 32 KB 以内。"))
          .font(.caption)
          .foregroundStyle(ChatPalette.warning)
      }
      HStack {
        Spacer()
        Button(prefs.text("Cancel", zh: "取消")) { closeEditor() }
          .controlSize(.small)
        Button(prefs.text("Save", zh: "保存")) {
          saving = true
          let replacement = editedText
          Task {
            if await save(input.id, replacement) { closeEditor() }
            saving = false
          }
        }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
        .disabled(editableInputID != input.id || !PendingQueuedEdit.canEdit(to: editedText)
          || input.text.utf8.elementsEqual(editedText.utf8))
      }
    }
    .disabled(saving)
    .padding(6)
  }

  private func closeEditor() {
    editing = nil
    editedText = ""
  }
}

struct QueueChangeNotice: View {
  @ObservedObject var store: ChatStore
  @ObservedObject private var prefs = AppPreferences.shared
  let session: ChatSession
  @State private var discarding = false

  var body: some View {
    VStack(alignment: .leading, spacing: 7) {
      if let intent = store.pendingQueueChange {
        if intent.generation != (session.generation ?? 0) {
          Text(verbatim: prefs.text(
            "The saved queue change belongs to an earlier version of this conversation.",
            zh: "保存的队列更改属于此对话的早期历史版本。"
          ))
        } else {
          switch intent.change {
          case .move:
            Text(verbatim: prefs.text(
              "Queue move unconfirmed. Check its status to see whether the order was saved.",
              zh: "队列排序尚未确认，请检查状态以确认顺序是否已保存。"
            ))
          case .steer:
            Text(verbatim: prefs.text(
              "Insertion unconfirmed. Check whether the host released the message for that turn.",
              zh: "插入当前轮尚未确认，请检查宿主是否已采纳该消息。"
            ))
          }
        }
      } else {
        Text(verbatim: prefs.text("The saved queue change could not be read.", zh: "无法读取保存的队列变更记录。"))
      }
      HStack(spacing: 8) {
        if store.canCheckQueueChange {
          Button(store.checkingQueueChange ? prefs.text("Checking…", zh: "检查中…") : prefs.text("Check Status", zh: "检查状态")) {
            Task { await store.checkQueueChange(session) }
          }
          .controlSize(.small)
        }
        Button(prefs.text("Forget Saved Request…", zh: "忽略保存的请求…")) { discarding = true }
          .controlSize(.small)
      }
      .disabled(store.busy || store.checkingQueueChange)
    }
    .font(.caption)
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(11)
    .background(ChatPalette.warningSoft, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 11, style: .continuous)
        .strokeBorder(ChatPalette.warning.opacity(0.25), lineWidth: 1)
    }
    .confirmationDialog(prefs.text("Forget This Queue Request?", zh: "忽略此队列请求？"), isPresented: $discarding, titleVisibility: .visible) {
      Button(prefs.text("Forget Saved Request", zh: "忽略保存的请求"), role: .destructive) { store.discardQueueChange(session) }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: {
      Text(verbatim: prefs.text("DeepChat will stop checking this request and keep the host’s current queue.", zh: "DeepChat 将停止检查该请求并保留宿主当前队列状态。"))
    }
  }
}
