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
  @Binding var showsFind: Bool
  let findFocusRequest: UInt64

  @State private var query = ""
  @State private var matchIndex = 0
  @State private var findFocus = ChatFindField.Focus()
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

  private var matches: [String] {
    let phrase = query.trimmingCharacters(in: .whitespacesAndNewlines)
    guard showsFind, !phrase.isEmpty else { return [] }
    return messages.compactMap { $0.text.localizedStandardContains(phrase) ? $0.id : nil }
  }

  var body: some View {
    ScrollViewReader { proxy in
      let results = matches
      let active = results.isEmpty ? nil : results[min(matchIndex, results.count - 1)]
      VStack(spacing: 0) {
        if showsFind {
          findBar(results.count) { step in
            guard !results.isEmpty else { return }
            matchIndex = (min(matchIndex, results.count - 1) + results.count + step) % results.count
            proxy.scrollTo(results[matchIndex], anchor: .center)
          }
          Divider()
        }
        GeometryReader { viewport in
          ScrollView {
            LazyVStack(alignment: .leading, spacing: 24) {
              ForEach(entries) { entry in
                switch entry {
                case .message(let message):
                  messageRow(message, highlighted: active == message.id)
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
      .onChange(of: query) { _ in
        matchIndex = 0
        if let first = results.first { proxy.scrollTo(first, anchor: .center) }
      }
    }
  }

  private func messageRow(_ message: ChatMessage, highlighted: Bool) -> some View {
    let hasImages = (message.imageCount ?? 0) > 0
    let hasDocuments = (message.documentCount ?? 0) > 0
    let canEdit = message.role == "user" && !hasImages && !hasDocuments && message.canForkForResend != false
    let canRetry = message.role == "assistant" && !message.text.isEmpty
    let action: LocalizedStringKey = canRetry ? "Retry in New Chat…" : "Edit in New Chat…"
    return VStack(alignment: message.role == "user" ? .trailing : .leading, spacing: 4) {
      if !message.text.isEmpty || (!hasImages && !hasDocuments) {
        ConversationMessageRow(role: message.role == "user" ? .user : .assistant, text: message.text)
      }
      if hasImages {
        Label("Image attachment", systemImage: "photo")
          .font(.caption).foregroundStyle(.secondary)
      }
      if hasDocuments {
        Label("Text file attachment", systemImage: "doc.text")
          .font(.caption).foregroundStyle(.secondary)
      }
      if canEdit || canRetry, let onFork {
        Button { onFork(message) } label: {
          Label(action, systemImage: canRetry ? "arrow.clockwise" : "square.and.pencil")
            .labelStyle(.iconOnly)
        }
        .buttonStyle(.borderless)
        .foregroundStyle(.secondary)
        .help(action)
      }
    }
      .background {
        if highlighted {
          RoundedRectangle(cornerRadius: 8).fill(ChatPalette.selection.opacity(0.6))
        }
      }
      .contextMenu {
        Button("Copy Message") {
          NSPasteboard.general.clearContents()
          NSPasteboard.general.setString(message.text, forType: .string)
        }
        if canEdit || canRetry, let onFork {
          Button(action) { onFork(message) }
        }
      }
      .id(message.id)
  }

  private func findBar(_ count: Int, move: @escaping (Int) -> Void) -> some View {
    HStack(spacing: 10) {
      ChatFindField(text: $query, focusRequest: findFocusRequest, focus: findFocus,
        move: move, close: closeFind)
        .frame(minWidth: 90, maxWidth: .infinity, minHeight: 22, maxHeight: 22)
      if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
        Text(count == 0 ? "No matches" : "\(min(matchIndex + 1, count)) of \(count)")
          .font(.caption).monospacedDigit().foregroundStyle(.secondary)
          .accessibilityLabel(count == 0 ? "No matching messages" : "Match \(min(matchIndex + 1, count)) of \(count) messages")
      }
      Button { move(-1) } label: { Image(systemName: "chevron.up") }
        .accessibilityLabel("Previous matching message").disabled(count == 0)
      Button { move(1) } label: { Image(systemName: "chevron.down") }
        .accessibilityLabel("Next matching message").disabled(count == 0)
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
  }

  private func scrollToLatest(_ proxy: ScrollViewProxy) {
    if followsLatest, !showsFind { proxy.scrollTo(Anchor.bottom, anchor: .bottom) }
  }
}
