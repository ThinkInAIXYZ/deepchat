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
  let onFork: ((ChatMessage) -> Void)?
  let onBranch: ((ChatMessage) -> Void)?
  let onReplaceHistory: ((ChatMessage) -> Void)?
  @Binding var showsFind: Bool
  let findFocusRequest: UInt64

  @State private var query = ""
  @State private var matchIndex = 0
  @State private var findFocus = ChatFindField.Focus()
  @State private var findIndex = ChatFindIndex()
  @State private var searchResult: ChatFindIndex.Result?
  @State private var followsLatest = true
  @State private var lastPosition: ScrollPosition?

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
    case message(ChatMessage), tool(AgentToolRow)

    var id: AnyHashable {
      switch self {
      case .message(let message): return AnyHashable(message.id)
      case .tool(let tool): return AnyHashable(tool.id)
      }
    }
  }

  private var entries: [Entry] {
    var index = tools.startIndex
    var merged: [Entry] = []
    for message in messages {
      while index < tools.endIndex, tools[index].sequence <= message.sequence {
        merged.append(.tool(tools[index]))
        index += 1
      }
      merged.append(.message(message))
    }
    merged.append(contentsOf: tools[index...].map(Entry.tool))
    return merged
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
      VStack(spacing: 0) {
        if showsFind {
          findBar(result, searching: request != nil && result == nil) { step in
            guard !targets.isEmpty else { return }
            matchIndex = (min(matchIndex, targets.count - 1) + targets.count + step) % targets.count
            proxy.scrollTo(targets[matchIndex].messageID, anchor: .center)
          }
          Divider()
        }
        GeometryReader { viewport in
          ScrollView {
            LazyVStack(alignment: .leading, spacing: 24) {
              ForEach(entries) { entry in
                switch entry {
                case .message(let message):
                  messageRow(message, matches: result?.byMessage[message.id] ?? [],
                    activeMatch: active?.messageID == message.id ? active?.match : nil)
                case .tool(let tool):
                  AgentToolStatusView(tool: tool, generating: generating)
                }
              }
              if toolActivityTruncated {
                Text("Some tool activity was omitted.").font(.caption).foregroundStyle(.secondary)
              }
              if generating {
                ConversationMessageRow(role: .assistant, text: liveText ?? "", state: .streaming)
              } else if let failure {
                ConversationMessageRow(role: .assistant, text: "", state: .failed(failure))
              }
              Color.clear.frame(height: 1).id(Anchor.bottom).accessibilityHidden(true)
            }
            .frame(maxWidth: ChatMetrics.contentWidth)
            .padding(.horizontal, 26)
            .padding(.vertical, 28)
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
            if current.bottom <= current.height + 48 {
              followsLatest = true
            } else if current.top > previous.top + 1 || current.bottom > previous.bottom + 1,
              abs((current.bottom - current.top) - (previous.bottom - previous.top)) < 1,
              abs(current.height - previous.height) < 1 {
              followsLatest = false
            }
          }
          .overlay(alignment: .bottomTrailing) {
            if !followsLatest, !showsFind {
              Button {
                followsLatest = true
                proxy.scrollTo(Anchor.bottom, anchor: .bottom)
              } label: {
                Label("Jump to Latest", systemImage: "arrow.down")
              }
              .padding(12)
            }
          }
        }
      }
      .onAppear { proxy.scrollTo(Anchor.bottom, anchor: .bottom) }
      .onChange(of: messages.last?.id) { _ in scrollToLatest(proxy) }
      .onChange(of: tools.last?.id) { _ in scrollToLatest(proxy) }
      .onChange(of: liveText) { _ in scrollToLatest(proxy) }
      .onChange(of: generating) { _ in scrollToLatest(proxy) }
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

  private func messageRow(_ message: ChatMessage, matches: [ConversationSearchText.Match],
    activeMatch: ConversationSearchText.Match?) -> some View {
    let hasImages = (message.imageCount ?? 0) > 0
    let hasDocuments = (message.documentCount ?? 0) > 0
    let hasSkill = (message.skillCount ?? 0) > 0
    let hasAttachment = hasImages || hasDocuments || hasSkill
    let canEdit = message.role == "user" && !hasAttachment && message.canForkForResend != false
    let canRetry = message.role == "assistant" && !message.text.isEmpty
    let forkTitle: LocalizedStringKey = canRetry ? "Retry in New Chat…" : "Edit in New Chat…"
    let forkAction: (() -> Void)? = canEdit || canRetry ? onFork.map { fork in { fork(message) } } : nil
    let branchAction: (() -> Void)? = canRetry && message.canBranchFromReply == true
      ? onBranch.map { branch in { branch(message) } } : nil
    let replacementAction: (() -> Void)? = PendingHistoryReplacement.Source.permits(message)
      ? onReplaceHistory.map { replace in { replace(message) } } : nil
    return VStack(alignment: message.role == "user" ? .trailing : .leading, spacing: 4) {
      if !message.text.isEmpty || !hasAttachment {
        ConversationMessageRow(role: message.role == "user" ? .user : .assistant, text: message.text,
          searchMatches: matches, activeMatch: activeMatch)
      }
      if hasImages {
        Label("Image attachment", systemImage: "photo")
          .font(.caption).foregroundStyle(.secondary)
      }
      if hasDocuments {
        Label("Text file attachment", systemImage: "doc.text")
          .font(.caption).foregroundStyle(.secondary)
      }
      if hasSkill {
        Label("Skill attached", systemImage: "sparkle")
          .font(.caption).foregroundStyle(.secondary)
      }
      if !message.text.isEmpty || forkAction != nil {
        MessageToolbar(text: message.text, isAssistant: message.role == "assistant",
          onFork: forkAction, onBranch: branchAction, onReplaceHistory: replacementAction)
      }
    }
    .contextMenu {
      if !message.text.isEmpty { Button("Copy Message") { _ = copyMessageText(message.text) } }
      if let forkAction { Button(forkTitle, action: forkAction) }
      if let branchAction { Button("Branch to New Chat", action: branchAction) }
      if let replacementAction {
        Button(replacementTitle(isAssistant: message.role == "assistant"), action: replacementAction)
      }
    }
    .id(message.id)
  }

  private func findBar(_ result: ChatFindIndex.Result?, searching: Bool,
    move: @escaping (Int) -> Void) -> some View {
    let count = result?.targets.count ?? 0
    return HStack(spacing: 10) {
      ChatFindField(text: $query, focusRequest: findFocusRequest, focus: findFocus,
        move: move, close: closeFind)
        .frame(minWidth: 90, maxWidth: .infinity, minHeight: 22, maxHeight: 22)
      if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
        Group {
          if searching { Text("Searching…") }
          else if count == 0 { Text("No matches") }
          else if result?.truncated == true { Text("\(min(matchIndex + 1, count)) of \(count)+") }
          else { Text("\(min(matchIndex + 1, count)) of \(count)") }
        }
        .font(.caption).monospacedDigit().foregroundStyle(.secondary)
      }
      Button { move(-1) } label: { Image(systemName: "chevron.up") }
        .accessibilityLabel("Previous match").disabled(count == 0)
      Button { move(1) } label: { Image(systemName: "chevron.down") }
        .accessibilityLabel("Next match").disabled(count == 0)
      Button("Done", action: closeFind)
    }
    .padding(.horizontal, 18)
    .padding(.vertical, 8)
    .onAppear { followsLatest = false }
  }

  private func closeFind() {
    findFocus.restore()
    showsFind = false
    query = ""
    searchResult = nil
    findIndex = ChatFindIndex()
  }

  private func scrollToLatest(_ proxy: ScrollViewProxy) {
    if followsLatest, !showsFind { proxy.scrollTo(Anchor.bottom, anchor: .bottom) }
  }
}

private struct MessageToolbar: View {
  let text: String
  let isAssistant: Bool
  let onFork: (() -> Void)?
  let onBranch: (() -> Void)?
  let onReplaceHistory: (() -> Void)?
  @State private var copied = false

  var body: some View {
    HStack(spacing: 12) {
      if !isAssistant { forkButton }
      if !text.isEmpty {
        let title: LocalizedStringKey = copied ? "Copied" : "Copy Message"
        Button {
          if copyMessageText(text) { copied = true }
        } label: {
          Label(title, systemImage: copied ? "checkmark" : "doc.on.doc").labelStyle(.iconOnly)
        }
        .help(title)
        .task(id: copied) {
          if copied {
            try? await Task.sleep(nanoseconds: 1_400_000_000)
            if !Task.isCancelled { copied = false }
          }
        }
      }
      if isAssistant { forkButton }
      if let onBranch {
        Button(action: onBranch) {
          Label("Branch to New Chat", systemImage: "arrow.triangle.branch").labelStyle(.iconOnly)
        }
        .help("Branch to New Chat")
      }
      if let onReplaceHistory {
        let title = replacementTitle(isAssistant: isAssistant)
        Button(action: onReplaceHistory) {
          Label(title, systemImage: "arrow.uturn.backward").labelStyle(.iconOnly)
        }
        .help(title)
      }
    }
    .buttonStyle(.borderless)
    .foregroundStyle(.secondary)
    .font(.callout)
  }

  @ViewBuilder private var forkButton: some View {
    if let onFork {
      let title: LocalizedStringKey = isAssistant ? "Retry in New Chat…" : "Edit in New Chat…"
      Button(action: onFork) {
        Label(title, systemImage: isAssistant ? "arrow.clockwise" : "square.and.pencil")
          .labelStyle(.iconOnly)
      }
      .help(title)
    }
  }
}

private func replacementTitle(isAssistant: Bool) -> LocalizedStringKey {
  isAssistant ? "Regenerate in This Chat…" : "Edit & Replace…"
}

@MainActor private func copyMessageText(_ text: String) -> Bool {
  let pasteboard = NSPasteboard.general
  pasteboard.clearContents()
  return pasteboard.setString(text, forType: .string)
}
