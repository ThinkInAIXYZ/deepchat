import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

struct ChatTranscriptView: View {
  let messages: [ChatMessage]
  let tools: [AgentToolRow]
  let toolActivityTruncated: Bool
  let liveText: String?
  let generating: Bool
  let failure: String?
  var agentName: String? = nil
  var turnNotes: [String: String] = [:]
  let onFork: ((ChatMessage) -> Void)?
  let onBranch: ((ChatMessage) -> Void)?
  let onEditMessage: ((ChatMessage, String) -> Void)?
  let onRegenerate: ((ChatMessage) -> Void)?
  @Binding var showsFind: Bool
  let findFocusRequest: UInt64

  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var query = ""
  @State private var matchIndex = 0
  @State private var findFocus = ChatFindField.Focus()
  @State private var findIndex = ChatFindIndex()
  @State private var searchResult: ChatFindIndex.Result?
  @State private var followsLatest = true
  @State private var lastPosition: ScrollPosition?
  @State private var lastStreamScrollAt: TimeInterval = 0
  @State private var editingMessageID: String?
  @State private var editingText = ""

  private struct ScrollPosition: Equatable {
    let top: CGFloat
    let bottom: CGFloat
    let height: CGFloat
  }

  private enum Metrics: PreferenceKey {
    static let defaultValue: ScrollPosition? = nil
    static func reduce(value: inout ScrollPosition?, nextValue: () -> ScrollPosition?) {
      value = nextValue() ?? value
    }
  }

  private enum Anchor: Hashable { case bottom }
  private enum Space: Hashable { case transcript }

  private enum Entry: Identifiable {
    case message(ChatMessage, leadingTools: [AgentToolRow])
    case trailingTools(id: AgentToolRow.ID, tools: [AgentToolRow])

    var id: AnyHashable {
      switch self {
      case .message(let message, _): return AnyHashable(message.id)
      case .trailingTools(let id, _): return AnyHashable(id)
      }
    }
  }

  private var entries: [Entry] {
    var index = tools.startIndex
    var merged: [Entry] = []
    func collectTools(upTo sequence: UInt64?) -> [AgentToolRow] {
      var batch: [AgentToolRow] = []
      while index < tools.endIndex, sequence == nil || tools[index].sequence <= sequence! {
        batch.append(tools[index])
        index += 1
      }
      return batch
    }
    for message in messages {
      let batch = collectTools(upTo: message.sequence)
      if message.role == "assistant" {
        // Pair preceding tool calls cleanly inside the same assistant turn!
        merged.append(.message(message, leadingTools: batch))
      } else {
        if let first = batch.first {
          merged.append(.trailingTools(id: first.id, tools: batch))
        }
        merged.append(.message(message, leadingTools: []))
      }
    }
    let tail = collectTools(upTo: nil)
    if let first = tail.first {
      merged.append(.trailingTools(id: first.id, tools: tail))
    }
    return merged
  }

  private var pendingStreamingTools: [AgentToolRow] {
    if case .trailingTools(_, let tail) = entries.last, generating {
      return tail
    }
    return []
  }

  private var findRequest: ChatFindIndex.Request? {
    let phrase = query.trimmingCharacters(in: .whitespacesAndNewlines)
    guard showsFind, !phrase.isEmpty else { return nil }
    return .init(query: phrase, messages: messages)
  }

  var body: some View {
    ScrollViewReader { proxy in
      let request = findRequest
      let result = request != nil && searchResult?.request == request ? searchResult : nil
      let targets = result?.targets ?? []
      let active = targets.isEmpty ? nil : targets[min(matchIndex, targets.count - 1)]

      GeometryReader { viewport in
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 18) {
            ForEach(entries) { entry in
              switch entry {
              case .message(let message, let leadingTools):
                messageRow(
                  message,
                  leadingTools: leadingTools,
                  matches: result?.byMessage[message.id] ?? [],
                  activeMatch: active?.messageID == message.id ? active?.match : nil
                )
                if let note = turnNotes[message.id] {
                  Text(verbatim: note)
                    .font(.caption)
                    .foregroundStyle(ChatPalette.secondaryText)
                    .padding(.leading, message.role == "assistant" ? 32 : 0)
                }
              case .trailingTools(_, let group):
                if !generating {
                  assistantTurnShell(tools: group) { EmptyView() }
                }
              }
            }
            if toolActivityTruncated {
              Label(
                prefs.text("Some earlier tool activity was omitted.", zh: "已省略部分较早的工具调用记录。"),
                systemImage: "info.circle"
              )
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
              .padding(.leading, 32)
            }
            if generating {
              let liveTools = pendingStreamingTools
              if liveTools.isEmpty {
                ConversationMessageRow(
                  role: .assistant,
                  name: agentName,
                  text: liveText ?? "",
                  state: .streaming,
                  avatarContent: AnyView(DeepChatLogoView(size: 22))
                )
              } else {
                assistantTurnShell(tools: liveTools, isStreaming: true) {
                  if let liveText, !liveText.isEmpty {
                    AssistantMarkdown(source: liveText, isStreaming: true)
                      .equatable()
                      .foregroundStyle(ChatPalette.text)
                  }
                }
              }
            } else if let failure, messages.last?.isFailed != true {
              VStack(alignment: .leading, spacing: 6) {
                ConversationMessageRow(
                  role: .assistant,
                  name: agentName,
                  text: "",
                  state: .failed(failure),
                  avatarContent: AnyView(DeepChatLogoView(size: 22))
                )
                if let retryTarget = lastRetryableUserMessage(), let onRegenerate {
                  failedTurnRetryButton { onRegenerate(retryTarget) }
                    .padding(.leading, 32)
                }
              }
            }
            Color.clear.frame(height: 10).id(Anchor.bottom).accessibilityHidden(true)
          }
          .frame(maxWidth: ChatMetrics.contentWidth)
          .padding(.horizontal, 28)
          .padding(.top, showsFind ? 60 : 22)
          .padding(.bottom, 18)
          .frame(maxWidth: .infinity)
          .background {
            GeometryReader { content in
              let bounds = content.frame(in: .named(Space.transcript))
              Color.clear.preference(key: Metrics.self, value: ScrollPosition(
                top: bounds.minY, bottom: bounds.maxY, height: viewport.size.height))
            }
          }
        }
        .coordinateSpace(name: Space.transcript)
        .onPreferenceChange(Metrics.self) { current in
          defer { lastPosition = current }
          guard let current, let previous = lastPosition, !showsFind else { return }
          if current.bottom <= current.height + 56 {
            followsLatest = true
          } else if current.top > previous.top + 1 || current.bottom > previous.bottom + 1,
            abs((current.bottom - current.top) - (previous.bottom - previous.top)) < 1,
            abs(current.height - previous.height) < 1 {
            followsLatest = false
          }
        }
        .overlay(alignment: .topTrailing) {
          if showsFind {
            findBar(result, searching: request != nil && result == nil) { step in
              guard !targets.isEmpty else { return }
              matchIndex = (min(matchIndex, targets.count - 1) + targets.count + step) % targets.count
              withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                proxy.scrollTo(targets[matchIndex].messageID, anchor: .center)
              }
            }
            .padding(.top, 10)
            .padding(.trailing, 18)
            .transition(.move(edge: .top).combined(with: .opacity))
          }
        }
        .overlay(alignment: .trailing) {
          if !showsFind {
            ChatMinimapView(messages: messages) { messageID in
              followsLatest = false
              withAnimation(reduceMotion ? nil : .easeOut(duration: 0.2)) {
                proxy.scrollTo(messageID, anchor: .center)
              }
            }
          }
        }
        .overlay(alignment: .bottom) {
          if !followsLatest, !showsFind {
            Button {
              followsLatest = true
              withAnimation(reduceMotion ? nil : ChatMotion.control) {
                proxy.scrollTo(Anchor.bottom, anchor: .bottom)
              }
            } label: {
              HStack(spacing: 6) {
                Image(systemName: "arrow.down")
                  .font(.system(size: 11, weight: .bold))
                Text(verbatim: prefs.text("Jump to Latest", zh: "回到底部"))
                  .font(.system(size: 12, weight: .medium))
              }
              .foregroundStyle(ChatPalette.text)
              .padding(.horizontal, 13)
              .padding(.vertical, 7)
              .chatGlassPill(in: Capsule(), interactive: true)
            }
            .buttonStyle(.plain)
            .padding(.bottom, 12)
            .transition(.scale(scale: 0.92).combined(with: .opacity))
          }
        }
        .animation(reduceMotion ? nil : ChatMotion.control, value: followsLatest)
        .animation(reduceMotion ? nil : ChatMotion.control, value: showsFind)
      }
      .onAppear { proxy.scrollTo(Anchor.bottom, anchor: .bottom) }
      .onChange(of: messages.last?.id) { _ in scrollToLatest(proxy, force: true) }
      .onChange(of: tools.last?.id) { _ in scrollToLatest(proxy, force: true) }
      .onChange(of: liveText) { _ in scrollToLatest(proxy, force: false) }
      .onChange(of: generating) { isGenerating in
        if isGenerating { editingMessageID = nil }
        scrollToLatest(proxy, force: true)
      }
      .task(id: request) {
        guard let request else {
          searchResult = nil
          matchIndex = 0
          return
        }
        do {
          let updated = try await findIndex.search(request)
          try Task.checkCancellation()
          let previousResult = searchResult
          let previous = previousResult.flatMap { result in
            result.request.query == updated.request.query && result.targets.indices.contains(matchIndex)
              ? result.targets[matchIndex] : nil
          }
          let previousIndex = previous.flatMap { updated.targets.firstIndex(of: $0) }
          searchResult = updated
          matchIndex = previousIndex ?? 0
          if previousIndex == nil, let first = updated.targets.first {
            proxy.scrollTo(first.messageID, anchor: .center)
          }
        } catch is CancellationError {
          // A newer query, history snapshot, or conversation owns the search now.
        } catch {
          searchResult = nil
        }
      }
    }
  }

  @ViewBuilder
  private func assistantTurnShell<Content: View>(
    tools: [AgentToolRow],
    isStreaming: Bool = false,
    @ViewBuilder content: () -> Content
  ) -> some View {
    HStack(alignment: .top, spacing: 10) {
      DeepChatLogoView(size: 22)
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 8) {
        HStack(spacing: 7) {
          Text(verbatim: (agentName?.isEmpty == false ? agentName! : "DeepChat"))
            .font(.system(size: 12.5, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(1)
          if isStreaming, (liveText ?? "").isEmpty {
            Text(verbatim: prefs.text("Working…", zh: "执行中…"))
              .font(.system(size: 10.5, weight: .medium))
              .foregroundStyle(Color.accentColor)
              .padding(.horizontal, 6)
              .padding(.vertical, 2)
              .background(ChatPalette.accentSoft, in: Capsule())
          }
        }
        .frame(height: 22)

        if !tools.isEmpty {
          AgentToolGroupView(tools: tools, generating: generating, embedded: true)
        }
        content()
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }

  private func precedingRetryableUserMessage(before message: ChatMessage) -> ChatMessage? {
    guard let idx = messages.firstIndex(where: { $0.id == message.id }) else { return nil }
    guard let user = messages[..<idx].last(where: { $0.role == "user" }),
      PendingHistoryReplacement.Source.permits(user)
    else { return nil }
    return user
  }

  private func lastRetryableUserMessage() -> ChatMessage? {
    guard let user = messages.last(where: { $0.role == "user" }),
      PendingHistoryReplacement.Source.permits(user)
    else { return nil }
    return user
  }

  private func failedTurnRetryButton(action: @escaping () -> Void) -> some View {
    Button(action: action) {
      HStack(spacing: 5) {
        Image(systemName: "arrow.clockwise")
          .font(.system(size: 11, weight: .semibold))
        Text(verbatim: prefs.text("Retry", zh: "重试"))
          .font(.system(size: 12, weight: .medium))
      }
      .foregroundStyle(ChatPalette.text)
      .padding(.horizontal, 10)
      .padding(.vertical, 5)
      .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
      .overlay {
        RoundedRectangle(cornerRadius: 8, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
      }
    }
    .buttonStyle(.plain)
  }

  private func beginInlineEdit(_ message: ChatMessage) {
    editingMessageID = message.id
    editingText = message.text
  }

  private func cancelInlineEdit() {
    editingMessageID = nil
    editingText = ""
  }

  private func commitInlineEdit(_ message: ChatMessage) {
    guard PendingHistoryReplacement.canEdit(to: editingText), let onEditMessage else { return }
    let updated = editingText
    editingMessageID = nil
    editingText = ""
    onEditMessage(message, updated)
  }

  private func messageRow(
    _ message: ChatMessage,
    leadingTools: [AgentToolRow],
    matches: [ConversationSearchText.Match],
    activeMatch: ConversationSearchText.Match?
  ) -> some View {
    let hasImages = (message.imageCount ?? 0) > 0
    let hasDocuments = (message.documentCount ?? 0) > 0
    let hasSkill = (message.skillCount ?? 0) > 0
    let hasAttachment = hasImages || hasDocuments || hasSkill
    let isAssistant = message.role == "assistant"
    let isFailedAssistant = isAssistant && message.isFailed == true
    let isEditingThis = !isAssistant && editingMessageID == message.id
    let canForkUser = message.role == "user" && !hasAttachment && message.canForkForResend != false
    let canForkAssistant = isAssistant && !isFailedAssistant && !message.text.isEmpty
    let forkTitle = canForkAssistant
      ? prefs.text("Retry in New Chat", zh: "在新对话中重试")
      : prefs.text("Edit in New Chat", zh: "在新对话中编辑")
    let forkAction: (() -> Void)? = canForkUser || canForkAssistant ? onFork.map { fork in { fork(message) } } : nil
    let branchAction: (() -> Void)? = canForkAssistant && message.canBranchFromReply == true
      ? onBranch.map { branch in { branch(message) } } : nil
    let permitsInPlace = !isFailedAssistant && PendingHistoryReplacement.Source.permits(message)
    let inlineEditAction: (() -> Void)? = !isAssistant && permitsInPlace && onEditMessage != nil
      ? { beginInlineEdit(message) } : nil
    let regenerateAction: (() -> Void)? = permitsInPlace
      ? onRegenerate.map { regen in { regen(message) } } : nil
    let failedRetryTarget: ChatMessage? = isFailedAssistant ? precedingRetryableUserMessage(before: message) : nil

    return TranscriptMessageWrapper(
      isAssistant: isAssistant,
      hasToolbar: !isEditingThis && !isFailedAssistant && (!message.text.isEmpty || inlineEditAction != nil || regenerateAction != nil),
      text: message.text,
      onEdit: inlineEditAction,
      onRegenerate: regenerateAction,
      onBranch: branchAction
    ) {
      VStack(alignment: isAssistant ? .leading : .trailing, spacing: 6) {
        if isEditingThis {
          InlineUserMessageEditor(
            text: $editingText,
            canSubmit: PendingHistoryReplacement.canEdit(to: editingText),
            onCancel: cancelInlineEdit,
            onSubmit: { commitInlineEdit(message) }
          )
        } else if isFailedAssistant {
          let explanation = message.failureReason ?? failure ?? ""
          assistantTurnShell(tools: leadingTools) {
            if !message.text.isEmpty {
              AssistantMarkdown(
                source: message.text,
                searchMatches: matches,
                activeMatch: activeMatch
              )
              .equatable()
              .foregroundStyle(ChatPalette.text)
            }
            ConversationFailureBanner(explanation: explanation)
            if let failedRetryTarget, let onRegenerate {
              failedTurnRetryButton { onRegenerate(failedRetryTarget) }
            }
          }
        } else if isAssistant && !leadingTools.isEmpty {
          assistantTurnShell(tools: leadingTools) {
            if !message.text.isEmpty {
              AssistantMarkdown(
                source: message.text,
                searchMatches: matches,
                activeMatch: activeMatch
              )
              .equatable()
              .foregroundStyle(ChatPalette.text)
            }
          }
        } else if !message.text.isEmpty || !hasAttachment {
          ConversationMessageRow(
            role: isAssistant ? .assistant : .user,
            name: isAssistant ? agentName : nil,
            text: message.text,
            avatarContent: isAssistant ? AnyView(DeepChatLogoView(size: 22)) : nil,
            searchMatches: matches,
            activeMatch: activeMatch
          )
        }
        if hasAttachment {
          HStack(spacing: 6) {
            if hasImages {
              attachmentChip(prefs.text("Image attachment", zh: "图片附件"), icon: "photo")
            }
            if hasDocuments {
              attachmentChip(prefs.text("Text file", zh: "文本文件"), icon: "doc.text")
            }
            if hasSkill {
              attachmentChip(prefs.text("Skill attached", zh: "已附加技能"), icon: "sparkles")
            }
          }
          .padding(.leading, isAssistant ? 32 : 0)
        }
      }
    }
    .contextMenu {
      if !message.text.isEmpty { Button(prefs.text("Copy Message", zh: "复制消息")) { _ = copyMessageText(message.text) } }
      if let inlineEditAction { Button(prefs.text("Edit Message", zh: "编辑消息"), action: inlineEditAction) }
      if let regenerateAction {
        Button(
          isAssistant ? prefs.text("Regenerate", zh: "重新生成") : prefs.text("Retry", zh: "重新发送"),
          action: regenerateAction
        )
      }
      if let failedRetryTarget, let onRegenerate {
        Button(prefs.text("Retry", zh: "重试")) { onRegenerate(failedRetryTarget) }
      }
      if let branchAction { Button(prefs.text("Branch to New Chat", zh: "从此处分支新对话"), action: branchAction) }
      if let forkAction { Button(forkTitle, action: forkAction) }
    }
    .id(message.id)
  }

  private func attachmentChip(_ title: String, icon: String) -> some View {
    HStack(spacing: 5) {
      Image(systemName: icon)
        .font(.system(size: 10.5, weight: .medium))
      Text(verbatim: title)
        .font(.system(size: 11, weight: .medium))
    }
    .foregroundStyle(ChatPalette.secondaryText)
    .padding(.horizontal, 8)
    .padding(.vertical, 3.5)
    .background(ChatPalette.mutedSurface, in: Capsule())
    .overlay {
      Capsule().strokeBorder(ChatPalette.subtleBorder, lineWidth: 0.75)
    }
  }

  private func findBar(
    _ result: ChatFindIndex.Result?,
    searching: Bool,
    move: @escaping (Int) -> Void
  ) -> some View {
    let count = result?.targets.count ?? 0
    return HStack(spacing: 8) {
      Image(systemName: "magnifyingglass")
        .font(.system(size: 12, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .accessibilityHidden(true)

      ChatFindField(
        text: $query,
        focusRequest: findFocusRequest,
        focus: findFocus,
        move: move,
        close: closeFind
      )
      .frame(width: 195, height: 22)

      if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
        Group {
          if searching { Text(verbatim: prefs.text("Searching…", zh: "搜索中…")) }
          else if count == 0 { Text(verbatim: prefs.text("No matches", zh: "无匹配")) }
          else if result?.truncated == true { Text("\(min(matchIndex + 1, count))/\(count)+") }
          else { Text("\(min(matchIndex + 1, count))/\(count)") }
        }
        .font(.system(size: 11, weight: .medium).monospacedDigit())
        .foregroundStyle(ChatPalette.secondaryText)
        .padding(.horizontal, 4)
      }

      Divider().frame(height: 14)

      HStack(spacing: 2) {
        Button { move(-1) } label: {
          Image(systemName: "chevron.up")
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(count == 0 ? ChatPalette.tertiaryText : ChatPalette.text)
            .frame(width: 22, height: 22)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(prefs.text("Previous match", zh: "上一个匹配"))
        .disabled(count == 0)

        Button { move(1) } label: {
          Image(systemName: "chevron.down")
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(count == 0 ? ChatPalette.tertiaryText : ChatPalette.text)
            .frame(width: 22, height: 22)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(prefs.text("Next match", zh: "下一个匹配"))
        .disabled(count == 0)
      }

      Button(action: closeFind) {
        Image(systemName: "xmark")
          .font(.system(size: 10.5, weight: .semibold))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 22, height: 22)
          .background(ChatPalette.hoverFill.opacity(0.65), in: Circle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel("Done")
    }
    .padding(.horizontal, 12)
    .padding(.vertical, 7)
    .chatGlassPill(in: Capsule())
    .onAppear { followsLatest = false }
  }

  private func closeFind() {
    findFocus.restore()
    showsFind = false
    query = ""
    searchResult = nil
    findIndex = ChatFindIndex()
  }

  private func scrollToLatest(_ proxy: ScrollViewProxy, force: Bool = false) {
    guard prefs.autoScrollEnabled, followsLatest, !showsFind else { return }
    let now = ProcessInfo.processInfo.systemUptime
    if !force, now - lastStreamScrollAt < 0.055 { return }
    lastStreamScrollAt = now
    proxy.scrollTo(Anchor.bottom, anchor: .bottom)
  }
}

/// Inline user message editor matching Electron's in-bubble edit experience (Esc cancels, Cmd+Enter sends).
private struct InlineUserMessageEditor: View {
  @Binding var text: String
  let canSubmit: Bool
  let onCancel: () -> Void
  let onSubmit: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var measuredHeight: CGFloat = 52

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      InlineEditableTextView(
        text: $text,
        measuredHeight: $measuredHeight,
        onCancel: onCancel,
        onSubmit: { if canSubmit { onSubmit() } }
      )
      .frame(minHeight: 44, idealHeight: min(max(measuredHeight, 44), 220), maxHeight: 220)

      HStack(spacing: 8) {
        if !canSubmit {
          Text(verbatim: prefs.text("Enter a valid message", zh: "请输入有效消息"))
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.secondaryText)
        } else {
          Text(verbatim: prefs.text("⌘↵ Save & Send · Esc Cancel", zh: "⌘↵ 保存并发送 · Esc 取消"))
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        Spacer(minLength: 8)
        Button(prefs.text("Cancel", zh: "取消"), action: onCancel)
          .buttonStyle(.bordered)
          .controlSize(.small)
          .keyboardShortcut(.cancelAction)
        Button(prefs.text("Save & Send", zh: "保存并发送"), action: onSubmit)
          .buttonStyle(.borderedProminent)
          .controlSize(.small)
          .disabled(!canSubmit)
      }
    }
    .padding(12)
    .frame(maxWidth: min(ChatMetrics.contentWidth - 56, 560), alignment: .leading)
    .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 14, style: .continuous)
        .strokeBorder(Color.accentColor.opacity(0.6), lineWidth: 1.5)
    }
    .shadow(color: Color.black.opacity(0.06), radius: 8, y: 2)
  }
}

private struct InlineEditableTextView: NSViewRepresentable {
  @Binding var text: String
  @Binding var measuredHeight: CGFloat
  let onCancel: () -> Void
  let onSubmit: () -> Void

  final class EditorTextView: NSTextView {
    var onCancel: (() -> Void)?
    var onSubmit: (() -> Void)?

    override func keyDown(with event: NSEvent) {
      if event.keyCode == 53 {
        onCancel?()
        return
      }
      if (event.keyCode == 36 || event.keyCode == 76),
        event.modifierFlags.contains(.command) || event.modifierFlags.contains(.control)
      {
        onSubmit?()
        return
      }
      super.keyDown(with: event)
    }
  }

  final class Coordinator: NSObject, NSTextViewDelegate {
    var parent: InlineEditableTextView
    var didAutoFocus = false

    init(_ parent: InlineEditableTextView) { self.parent = parent }

    func textDidChange(_ notification: Notification) {
      guard let tv = notification.object as? NSTextView else { return }
      if parent.text != tv.string {
        parent.text = tv.string
      }
      updateHeight(tv)
    }

    func updateHeight(_ tv: NSTextView) {
      guard let layoutManager = tv.layoutManager, let textContainer = tv.textContainer else { return }
      layoutManager.ensureLayout(for: textContainer)
      let used = layoutManager.usedRect(for: textContainer).height + tv.textContainerInset.height * 2
      let target = max(44, min(220, ceil(used) + 4))
      if abs(parent.measuredHeight - target) > 1 {
        DispatchQueue.main.async { self.parent.measuredHeight = target }
      }
    }
  }

  func makeCoordinator() -> Coordinator { Coordinator(self) }

  func makeNSView(context: Context) -> NSScrollView {
    let scrollView = NSScrollView()
    scrollView.hasVerticalScroller = true
    scrollView.hasHorizontalScroller = false
    scrollView.autohidesScrollers = true
    scrollView.drawsBackground = false
    scrollView.borderType = .noBorder

    let textView = EditorTextView()
    textView.delegate = context.coordinator
    textView.onCancel = onCancel
    textView.onSubmit = onSubmit
    textView.drawsBackground = false
    textView.isRichText = false
    textView.isAutomaticQuoteSubstitutionEnabled = false
    textView.isAutomaticDashSubstitutionEnabled = false
    textView.allowsUndo = true
    textView.font = NSFont.systemFont(ofSize: 13.5)
    textView.textColor = NSColor.labelColor
    textView.insertionPointColor = NSColor.controlAccentColor
    textView.textContainerInset = NSSize(width: 2, height: 4)
    textView.isHorizontallyResizable = false
    textView.isVerticallyResizable = true
    textView.autoresizingMask = [.width]
    textView.textContainer?.widthTracksTextView = true
    textView.textContainer?.containerSize = NSSize(width: 0, height: CGFloat.greatestFiniteMagnitude)
    textView.string = text

    scrollView.documentView = textView
    DispatchQueue.main.async {
      if !context.coordinator.didAutoFocus, let window = textView.window {
        context.coordinator.didAutoFocus = true
        window.makeFirstResponder(textView)
        textView.setSelectedRange(NSRange(location: (textView.string as NSString).length, length: 0))
      }
      context.coordinator.updateHeight(textView)
    }
    return scrollView
  }

  func updateNSView(_ scrollView: NSScrollView, context: Context) {
    context.coordinator.parent = self
    guard let textView = scrollView.documentView as? EditorTextView else { return }
    textView.onCancel = onCancel
    textView.onSubmit = onSubmit
    if textView.string != text {
      textView.string = text
      context.coordinator.updateHeight(textView)
    }
  }
}

/// Wraps a message so its subtle ghost action bar stays quiet until hovered (matching Electron's compact row toolbar).
private struct TranscriptMessageWrapper<Content: View>: View {
  let isAssistant: Bool
  let hasToolbar: Bool
  let text: String
  let onEdit: (() -> Void)?
  let onRegenerate: (() -> Void)?
  let onBranch: (() -> Void)?
  @ViewBuilder let content: () -> Content

  @State private var hovering = false
  @State private var copied = false

  var body: some View {
    VStack(alignment: isAssistant ? .leading : .trailing, spacing: 3) {
      content()
      if hasToolbar {
        MessageToolbar(
          text: text,
          isAssistant: isAssistant,
          copied: $copied,
          onEdit: onEdit,
          onRegenerate: onRegenerate,
          onBranch: onBranch
        )
        .padding(.leading, isAssistant ? 30 : 0)
        .opacity(hovering || copied ? 1 : 0)
        .animation(ChatMotion.hover, value: hovering)
        .animation(ChatMotion.hover, value: copied)
      }
    }
    .frame(maxWidth: .infinity, alignment: isAssistant ? .leading : .trailing)
    .contentShape(Rectangle())
    .onHover { hovering = $0 }
  }
}

private struct MessageToolbar: View {
  let text: String
  let isAssistant: Bool
  @Binding var copied: Bool
  let onEdit: (() -> Void)?
  let onRegenerate: (() -> Void)?
  let onBranch: (() -> Void)?
  @ObservedObject private var prefs = AppPreferences.shared

  var body: some View {
    HStack(spacing: 2) {
      if !isAssistant {
        if let onRegenerate {
          toolbarButton(
            icon: "arrow.clockwise",
            help: prefs.text("Retry", zh: "重新发送"),
            action: onRegenerate
          )
        }
        copyButton
        if let onEdit {
          toolbarButton(
            icon: "pencil",
            help: prefs.text("Edit Message", zh: "编辑消息"),
            action: onEdit
          )
        }
      } else {
        copyButton
        if let onRegenerate {
          toolbarButton(
            icon: "arrow.clockwise",
            help: prefs.text("Regenerate", zh: "重新生成"),
            action: onRegenerate
          )
        }
        if let onBranch {
          toolbarButton(
            icon: "arrow.triangle.branch",
            help: prefs.text("Branch to New Chat", zh: "从此处分支新对话"),
            action: onBranch
          )
        }
      }
    }
    .frame(height: 22)
  }

  @ViewBuilder private var copyButton: some View {
    if !text.isEmpty {
      let title = copied ? prefs.text("Copied", zh: "已复制") : prefs.text("Copy Message", zh: "复制")
      toolbarButton(icon: copied ? "checkmark" : "doc.on.doc", tint: copied ? ChatPalette.success : ChatPalette.tertiaryText, help: title) {
        let payload: String = {
          if isAssistant && !prefs.copyWithCotEnabled, let split = ThinkingTextExtractor.split(text), !split.answer.isEmpty {
            return split.answer
          }
          return text
        }()
        if copyMessageText(payload) { copied = true }
      }
      .task(id: copied) {
        if copied {
          try? await Task.sleep(nanoseconds: 1_400_000_000)
          if !Task.isCancelled { copied = false }
        }
      }
    }
  }

  private func toolbarButton(
    icon: String,
    tint: Color = ChatPalette.tertiaryText,
    help: String,
    action: @escaping () -> Void
  ) -> some View {
    HoverIconButton(icon: icon, tint: tint, help: help, action: action)
  }
}

private struct HoverIconButton: View {
  let icon: String
  let tint: Color
  let help: String
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      Image(systemName: icon)
        .font(.system(size: 11.5, weight: .medium))
        .foregroundStyle(hovering ? ChatPalette.text : tint)
        .frame(width: 24, height: 22)
        .background(hovering ? ChatPalette.hoverFill : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .help(help)
    .accessibilityLabel(Text(verbatim: help))
    .onHover { hovering = $0 }
  }
}

@MainActor private func copyMessageText(_ text: String) -> Bool {
  let pasteboard = NSPasteboard.general
  pasteboard.clearContents()
  return pasteboard.setString(text, forType: .string)
}
