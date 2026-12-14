import AppKit
import SwiftUI

/// Pure-data description of a renderable code artifact (HTML, SVG, or Mermaid) emitted from a code block.
public struct ChatArtifactPreview: Equatable, Sendable {
  public enum Kind: String, Sendable {
    case html
    case svg
    case mermaid
  }

  public let kind: Kind
  public let title: String
  public let source: String

  public init(kind: Kind, title: String, source: String) {
    self.kind = kind
    self.title = title
    self.source = source
  }

  public static func kind(forLanguage language: String?, source: String = "") -> Kind? {
    let normalized = (language ?? "")
      .trimmingCharacters(in: .whitespacesAndNewlines)
      .lowercased()
    switch normalized {
    case "html", "htm":
      return .html
    case "svg", "xml+svg":
      return .svg
    case "mermaid", "mmd":
      return .mermaid
    case "xml":
      let trimmed = source.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
      return trimmed.hasPrefix("<svg") ? .svg : nil
    default:
      return nil
    }
  }
}

private struct ChatArtifactPreviewHandlerKey: EnvironmentKey {
  static let defaultValue: ((ChatArtifactPreview) -> Void)? = nil
}

public extension EnvironmentValues {
  var chatArtifactPreviewHandler: ((ChatArtifactPreview) -> Void)? {
    get { self[ChatArtifactPreviewHandlerKey.self] }
    set { self[ChatArtifactPreviewHandlerKey.self] = newValue }
  }
}

public extension View {
  func onPreviewChatArtifact(_ handler: @escaping (ChatArtifactPreview) -> Void) -> some View {
    environment(\.chatArtifactPreviewHandler, handler)
  }
}

/// Rich native Markdown renderer with syntax-highlighted code blocks, smart tables,
/// inline code styling, thinking-process disclosure, and live streaming support.
public struct AssistantMarkdown: View, Equatable {
  public let source: String
  public let searchMatches: [ConversationSearchText.Match]
  public let activeMatch: ConversationSearchText.Match?
  public let isStreaming: Bool

  public init(
    source: String,
    searchMatches: [ConversationSearchText.Match] = [],
    activeMatch: ConversationSearchText.Match? = nil,
    isStreaming: Bool = false
  ) {
    self.source = source
    self.searchMatches = searchMatches
    self.activeMatch = activeMatch
    self.isStreaming = isStreaming
  }

  public static func == (lhs: Self, rhs: Self) -> Bool {
    lhs.source == rhs.source
      && lhs.searchMatches == rhs.searchMatches
      && lhs.activeMatch == rhs.activeMatch
      && lhs.isStreaming == rhs.isStreaming
  }

  public var body: some View {
    if isStreaming && searchMatches.isEmpty {
      StreamingMarkdownHost(source: source)
    } else {
      StaticAssistantMarkdownContent(
        source: source,
        searchMatches: searchMatches,
        activeMatch: activeMatch,
        isStreaming: false
      )
    }
  }

  /// Auto-closes an open fenced code block during live streaming so syntax highlighting renders smoothly.
  static func closingUnfinishedFence(_ raw: String) -> String {
    var openFence: String?
    for line in raw.split(separator: "\n", omittingEmptySubsequences: false) {
      let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
      if let current = openFence {
        if trimmed.hasPrefix(current), trimmed.dropFirst(current.count).allSatisfy({ $0 == "`" || $0 == " " || $0 == "\t" || $0 == "\r" }) {
          openFence = nil
        }
      } else if trimmed.hasPrefix("```") {
        let ticks = trimmed.prefix(while: { $0 == "`" })
        openFence = String(ticks)
      }
    }
    if let openFence {
      return raw + "\n" + openFence
    }
    return raw
  }

  /// Splits streaming Markdown into a settled immutable prefix (at the last blank-line
  /// boundary outside code fences and tables) and the active trailing block so earlier
  /// blocks and highlighted code never re-parse or flicker on every frame.
  static func splitStableAndActive(_ raw: String) -> (stable: String, active: String) {
    let lines = raw.split(separator: "\n", omittingEmptySubsequences: false)
    guard lines.count > 2 else { return ("", raw) }
    var openFence: String?
    var lastSplitIndex: Int?
    for idx in 0..<(lines.count - 1) {
      let line = lines[idx]
      let trimmed = line.drop(while: { $0 == " " || $0 == "\t" })
      if let current = openFence {
        if trimmed.hasPrefix(current),
          trimmed.dropFirst(current.count).allSatisfy({ $0 == "`" || $0 == "~" || $0 == " " || $0 == "\t" || $0 == "\r" })
        {
          openFence = nil
        }
        continue
      }
      if trimmed.hasPrefix("```") {
        openFence = String(trimmed.prefix(while: { $0 == "`" }))
        continue
      }
      if trimmed.hasPrefix("~~~") {
        openFence = String(trimmed.prefix(while: { $0 == "~" }))
        continue
      }
      if trimmed.isEmpty {
        let nextTrimmed = lines[idx + 1].drop(while: { $0 == " " || $0 == "\t" })
        // Avoid cutting right before a table continuation or empty trailing lines
        if !nextTrimmed.isEmpty && !nextTrimmed.hasPrefix("|") {
          lastSplitIndex = idx
        }
      }
    }
    guard let split = lastSplitIndex, split > 0 else { return ("", raw) }
    let stable = lines[..<split].joined(separator: "\n")
    let active = lines[(split + 1)...].joined(separator: "\n")
    return (stable, active)
  }

  /// Gently stabilizes unclosed inline markdown tokens on the trailing streaming line
  /// (outside code fences) so raw `**` or `` ` `` markers don't flash mid-token.
  static func stabilizeStreamingTail(_ raw: String) -> String {
    let closedFence = closingUnfinishedFence(raw)
    if closedFence != raw {
      return closedFence
    }
    guard let lastNewline = raw.lastIndex(of: "\n") else {
      return stabilizeInlineLine(raw)
    }
    let prefix = raw[...lastNewline]
    let tail = String(raw[raw.index(after: lastNewline)...])
    return String(prefix) + stabilizeInlineLine(tail)
  }

  private static func stabilizeInlineLine(_ line: String) -> String {
    var result = line
    // Close single unclosed inline backtick when it already has content after it
    let backticks = result.filter { $0 == "`" }.count
    if backticks % 2 == 1, let lastTick = result.lastIndex(of: "`") {
      let after = result[result.index(after: lastTick)...]
      if !after.isEmpty && !after.allSatisfy(\.isWhitespace) {
        result.append("`")
      }
    }
    // Close unclosed `**bold` outside inline code
    if result.filter({ $0 == "`" }).count % 2 == 0 {
      var boldCount = 0
      var i = result.startIndex
      while i < result.endIndex {
        let next = result.index(after: i)
        if next < result.endIndex && result[i] == "*" && result[next] == "*" {
          boldCount += 1
          i = result.index(after: next)
        } else {
          i = next
        }
      }
      if boldCount % 2 == 1, let lastRange = result.range(of: "**", options: .backwards) {
        let after = result[lastRange.upperBound...]
        if !after.isEmpty && !after.allSatisfy(\.isWhitespace) {
          result.append("**")
        }
      }
    }
    return result
  }
}

/// 60fps adaptive typewriter reveal host used exclusively while `isStreaming == true`.
/// Smooths jagged network chunks into fluid character flow without ever lagging behind
/// fast models or flashing half-parsed `<think>` tags.
private struct StreamingMarkdownHost: View {
  let source: String

  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var revealedCount = 0

  private var visibleSource: String {
    if reduceMotion || revealedCount >= source.count {
      return source
    }
    let safeCount = Self.snapPastIncompleteTag(in: source, count: revealedCount)
    guard safeCount > 0 else { return "" }
    if safeCount >= source.count { return source }
    return String(source.prefix(safeCount))
  }

  var body: some View {
    StaticAssistantMarkdownContent(
      source: visibleSource,
      searchMatches: [],
      activeMatch: nil,
      isStreaming: true
    )
    .onAppear {
      if reduceMotion {
        revealedCount = source.count
      } else if revealedCount == 0 && source.count > 240 {
        // Re-opening an already-streaming chat: start near the live tip instead of replaying from 0.
        revealedCount = max(0, source.count - 36)
      }
    }
    .onChange(of: source.count) { newCount in
      if reduceMotion || newCount < revealedCount {
        revealedCount = newCount
      }
    }
    .task {
      guard !reduceMotion else {
        revealedCount = source.count
        return
      }
      while !Task.isCancelled {
        let target = source.count
        if revealedCount > target {
          revealedCount = target
        } else if revealedCount < target {
          let backlog = target - revealedCount
          let step: Int
          if backlog <= 6 {
            step = 1
          } else if backlog <= 28 {
            step = max(2, backlog / 5)
          } else if backlog <= 120 {
            step = max(6, backlog / 4)
          } else {
            step = max(28, backlog / 3)
          }
          revealedCount = min(target, Self.snapPastIncompleteTag(in: source, count: revealedCount + step))
          try? await Task.sleep(nanoseconds: 16_000_000)
          continue
        }
        try? await Task.sleep(nanoseconds: 24_000_000)
      }
    }
  }

  /// Avoids stopping mid-tag on `<think>`, `</think>`, `<thought>`, or `</thought>`.
  private static func snapPastIncompleteTag(in text: String, count: Int) -> Int {
    guard count > 0, count < text.count else { return count }
    let prefix = text.prefix(count)
    guard let lt = prefix.lastIndex(of: "<") else { return count }
    let tail = prefix[lt...]
    guard !tail.contains(">"), tail.count <= 10 else { return count }
    let lower = tail.lowercased()
    for tag in ["<think>", "</think>", "<thought>", "</thought>"] {
      if tag.hasPrefix(lower) {
        let remaining = text[lt...]
        if let gt = remaining.firstIndex(of: ">") {
          return text.distance(from: text.startIndex, to: text.index(after: gt))
        }
        return text.distance(from: text.startIndex, to: lt)
      }
    }
    return count
  }
}

private struct StaticAssistantMarkdownContent: View, Equatable {
  let source: String
  let searchMatches: [ConversationSearchText.Match]
  let activeMatch: ConversationSearchText.Match?
  let isStreaming: Bool

  @Environment(\.chatFontScale) private var fontScale
  @Environment(\.chatBodyFontFamily) private var bodyFontFamily
  @Environment(\.chatCodeFontFamily) private var codeFontFamily

  static func == (lhs: Self, rhs: Self) -> Bool {
    lhs.source == rhs.source
      && lhs.searchMatches == rhs.searchMatches
      && lhs.activeMatch == rhs.activeMatch
      && lhs.isStreaming == rhs.isStreaming
  }

  var body: some View {
    if searchMatches.isEmpty, let split = ThinkingTextExtractor.split(source) {
      VStack(alignment: .leading, spacing: 10) {
        ThinkingDisclosureCard(
          thought: split.thought,
          isActivelyThinking: isStreaming && split.isOpen
        )
        if !split.answer.isEmpty {
          answerBody(split.answer)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    } else if isStreaming && searchMatches.isEmpty {
      answerBody(source)
    } else {
      let matches = Dictionary(grouping: searchMatches, by: \.part)
      MarkdownBlockListView(
        source: source,
        matches: matches,
        activeMatch: activeMatch,
        fontScale: fontScale,
        bodyFontFamily: bodyFontFamily,
        codeFontFamily: codeFontFamily,
        showsStreamingCaret: false
      )
      .equatable()
    }
  }

  @ViewBuilder
  private func answerBody(_ raw: String) -> some View {
    if isStreaming {
      let parts = AssistantMarkdown.splitStableAndActive(raw)
      VStack(alignment: .leading, spacing: 11) {
        if !parts.stable.isEmpty {
          MarkdownBlockListView(
            source: parts.stable,
            matches: [:],
            activeMatch: nil,
            fontScale: fontScale,
            bodyFontFamily: bodyFontFamily,
            codeFontFamily: codeFontFamily,
            showsStreamingCaret: false
          )
          .equatable()
        }
        if !parts.active.isEmpty {
          MarkdownBlockListView(
            source: AssistantMarkdown.stabilizeStreamingTail(parts.active),
            matches: [:],
            activeMatch: nil,
            fontScale: fontScale,
            bodyFontFamily: bodyFontFamily,
            codeFontFamily: codeFontFamily,
            showsStreamingCaret: true
          )
          .equatable()
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    } else {
      MarkdownBlockListView(
        source: raw,
        matches: [:],
        activeMatch: nil,
        fontScale: fontScale,
        bodyFontFamily: bodyFontFamily,
        codeFontFamily: codeFontFamily,
        showsStreamingCaret: false
      )
      .equatable()
    }
  }
}

private struct MarkdownBlockListView: View, Equatable {
  let source: String
  let matches: [ConversationSearchText.Part: [ConversationSearchText.Match]]
  let activeMatch: ConversationSearchText.Match?
  let fontScale: CGFloat
  let bodyFontFamily: String
  let codeFontFamily: String
  let showsStreamingCaret: Bool

  static func == (lhs: Self, rhs: Self) -> Bool {
    lhs.source == rhs.source
      && lhs.matches == rhs.matches
      && lhs.activeMatch == rhs.activeMatch
      && lhs.fontScale == rhs.fontScale
      && lhs.bodyFontFamily == rhs.bodyFontFamily
      && lhs.codeFontFamily == rhs.codeFontFamily
      && lhs.showsStreamingCaret == rhs.showsStreamingCaret
  }

  private func bodyFont(size: CGFloat, weight: Font.Weight = .regular) -> Font {
    let trimmed = bodyFontFamily.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return .system(size: size, weight: weight) }
    return .custom(trimmed, size: size).weight(weight)
  }

  private func codeFont(size: CGFloat) -> Font {
    let trimmed = codeFontFamily.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return .system(size: size, design: .monospaced) }
    return .custom(trimmed, size: size)
  }

  var body: some View {
    if let document = AssistantMarkdownDocument(source) {
      VStack(alignment: .leading, spacing: 11) {
        ForEach(document.blocks.indices, id: \.self) { index in
          let isLast = index == document.blocks.count - 1
          block(document.blocks[index], index: index, matches: matches, appendCaret: showsStreamingCaret && isLast)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    } else {
      HStack(alignment: .lastTextBaseline, spacing: 0) {
        markedText(AttributedString(source), matches: matches[.body] ?? [], appendCaret: showsStreamingCaret)
          .font(bodyFont(size: 14 * fontScale))
          .lineSpacing(4.5)
          .fixedSize(horizontal: false, vertical: true)
          .textSelection(.enabled)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private typealias MatchParts = [ConversationSearchText.Part: [ConversationSearchText.Match]]

  private func block(
    _ block: AssistantMarkdownDocument.Block,
    index: Int,
    matches: MatchParts,
    appendCaret: Bool
  ) -> some View {
    let row = HStack(alignment: .firstTextBaseline, spacing: 8) {
      if let marker = block.marker {
        Text(verbatim: marker)
          .font(.system(size: 13.5 * fontScale, weight: .medium).monospacedDigit())
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(minWidth: marker == "•" ? 10 : 18, alignment: .trailing)
          .opacity(block.showsMarker ? 1 : 0)
          .accessibilityHidden(true)
      }
      blockContent(block, index: index, matches: matches, appendCaret: appendCaret)
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(.leading, CGFloat(min(block.listIndent, 6)) * 18)

    if block.quoted {
      return AnyView(
        row
          .padding(.leading, 13)
          .padding(.trailing, 10)
          .padding(.vertical, 6)
          .background(ChatPalette.mutedSurface.opacity(0.5), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
          .overlay(alignment: .leading) {
            Capsule()
              .fill(ChatPalette.secondaryText.opacity(0.45))
              .frame(width: 3)
              .padding(.vertical, 3)
              .accessibilityHidden(true)
          }
      )
    }
    return AnyView(row)
  }

  @ViewBuilder private func blockContent(
    _ block: AssistantMarkdownDocument.Block,
    index: Int,
    matches: MatchParts,
    appendCaret: Bool
  ) -> some View {
    switch block.content {
    case .text(let text, let heading):
      if let heading {
        selectable(styledInline(text), matches: matches[.block(index)] ?? [], appendCaret: appendCaret)
          .font(headingFont(heading))
          .padding(.top, heading <= 2 ? 6 : 3)
          .accessibilityAddTraits(.isHeader)
      } else {
        selectable(styledInline(text), matches: matches[.block(index)] ?? [], appendCaret: appendCaret)
          .font(bodyFont(size: 14 * fontScale))
      }
    case .code(let code, let language):
      MarkdownCodeBlockView(
        code: code,
        language: language,
        matches: matches[.block(index)] ?? [],
        activeMatch: activeMatch,
        fontScale: fontScale,
        codeFontFamily: codeFontFamily,
        isStreaming: appendCaret
      )
    case .table(let table):
      tableBlock(table, index: index, matches: matches)
    case .divider:
      Divider()
        .padding(.vertical, 4)
        .accessibilityHidden(true)
    }
  }

  private func headingFont(_ level: Int) -> Font {
    switch level {
    case 1: return .system(size: 20 * fontScale, weight: .bold)
    case 2: return .system(size: 17 * fontScale, weight: .semibold)
    case 3: return .system(size: 15 * fontScale, weight: .semibold)
    default: return .system(size: 14 * fontScale, weight: .semibold)
    }
  }

  /// Styles inline code spans subtly at render time without mutating document text or link runs.
  private func styledInline(_ text: AttributedString) -> AttributedString {
    var styled = text
    for run in styled.runs {
      if let inline = run.inlinePresentationIntent, inline.contains(.code) {
        styled[run.range].font = codeFont(size: 12.5 * fontScale)
        styled[run.range].backgroundColor = ChatPalette.inlineCodeBackground
      }
    }
    return styled
  }

  private func markedText(
    _ text: AttributedString,
    matches: [ConversationSearchText.Match],
    appendCaret: Bool = false
  ) -> Text {
    let base = Text(ConversationSearchText.marked(text, matches: matches, active: activeMatch))
    if appendCaret {
      return base + Text(" ▍").foregroundColor(Color.accentColor.opacity(0.75))
    }
    return base
  }

  private func selectable(
    _ text: AttributedString,
    matches: [ConversationSearchText.Match],
    appendCaret: Bool = false
  ) -> some View {
    markedText(text, matches: matches, appendCaret: appendCaret)
      .lineSpacing(4.5)
      .fixedSize(horizontal: false, vertical: true)
      .textSelection(.enabled)
  }

  private func tableBlock(_ table: AssistantMarkdownDocument.Table, index: Int, matches: MatchParts) -> some View {
    let widths = columnWidths(for: table)
    return ScrollView(.horizontal, showsIndicators: true) {
      VStack(alignment: .leading, spacing: 0) {
        ForEach(table.rows.indices, id: \.self) { row in
          if row > 0 { Divider().opacity(0.75) }
          HStack(alignment: .top, spacing: 0) {
            ForEach(table.columns.indices, id: \.self) { column in
              if column > 0 {
                Rectangle()
                  .fill(ChatPalette.separator.opacity(0.5))
                  .frame(width: 1)
              }
              let alignment = cellAlignment(table.columns[column].alignment)
              selectable(
                styledInline(table.rows[row].cells[column] ?? AttributedString()),
                matches: matches[.cell(block: index, row: row, column: column)] ?? []
              )
              .font(row == 0 ? .system(size: 12.5 * fontScale, weight: .semibold) : .system(size: 12.5 * fontScale))
              .multilineTextAlignment(alignment.text)
              .frame(width: widths[column], alignment: alignment.view)
              .padding(.horizontal, 11)
              .padding(.vertical, 8)
            }
          }
          .background(
            row == 0
              ? ChatPalette.codeHeader
              : (row % 2 == 0 ? ChatPalette.tableStripe : ChatPalette.surface)
          )
        }
      }
      .fixedSize(horizontal: true, vertical: false)
      .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
      .overlay {
        RoundedRectangle(cornerRadius: 9, style: .continuous)
          .strokeBorder(ChatPalette.codeBorder, lineWidth: 1)
          .allowsHitTesting(false)
      }
    }
  }

  private func columnWidths(for table: AssistantMarkdownDocument.Table) -> [CGFloat] {
    table.columns.indices.map { col in
      var maxChars = 6
      for row in table.rows {
        if let cell = row.cells[col] {
          maxChars = max(maxChars, String(cell.characters).count)
        }
      }
      let estimated = CGFloat(maxChars) * 7.8 * fontScale + 28
      return min(max(estimated, 88), 260)
    }
  }

  private func cellAlignment(_ alignment: PresentationIntent.TableColumn.Alignment)
    -> (text: TextAlignment, view: Alignment)
  {
    switch alignment {
    case .left: return (.leading, .leading)
    case .right: return (.trailing, .trailing)
    case .center: return (.center, .center)
    @unknown default: return (.leading, .leading)
    }
  }
}

private struct MarkdownCodeBlockView: View {
  let code: String
  let language: String?
  let matches: [ConversationSearchText.Match]
  let activeMatch: ConversationSearchText.Match?
  let fontScale: CGFloat
  var codeFontFamily: String = ""
  var isStreaming: Bool = false

  @Environment(\.chatArtifactPreviewHandler) private var previewHandler
  @Environment(\.chatIsChinese) private var isChinese
  @State private var copied = false
  @State private var wrapLines = false

  private var previewKind: ChatArtifactPreview.Kind? {
    ChatArtifactPreview.kind(forLanguage: language, source: code)
  }

  private var lineCount: Int {
    guard !code.isEmpty else { return 0 }
    return code.reduce(1) { $1 == "\n" ? $0 + 1 : $0 }
  }

  var body: some View {
    let highlighted = CodeSyntaxHighlighter.highlight(code, language: language)
    let display = Text(ConversationSearchText.marked(highlighted, matches: matches, active: activeMatch))
      .font(codeFontFamily.isEmpty ? .system(size: 12.5 * fontScale, design: .monospaced) : .custom(codeFontFamily, size: 12.5 * fontScale))
      .lineSpacing(3.5)
      .textSelection(.enabled)

    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 8) {
        HStack(spacing: 5) {
          Image(systemName: CodeSyntaxHighlighter.iconName(for: language))
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
            .accessibilityHidden(true)
          Text(verbatim: CodeSyntaxHighlighter.displayLanguage(language))
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text.opacity(0.85))
            .lineLimit(1)
          if lineCount > 1 {
            Text("· \(lineCount)L")
              .font(.system(size: 10.5).monospacedDigit())
              .foregroundStyle(ChatPalette.tertiaryText)
          }
          if isStreaming {
            ProgressView().controlSize(.mini).scaleEffect(0.6)
              .frame(width: 12, height: 12)
          }
        }
        Spacer(minLength: 8)

        if let previewKind, let previewHandler {
          Button {
            previewHandler(ChatArtifactPreview(
              kind: previewKind,
              title: CodeSyntaxHighlighter.displayLanguage(language),
              source: code
            ))
          } label: {
            HStack(spacing: 4) {
              Image(systemName: "play.rectangle")
                .font(.system(size: 10.5, weight: .semibold))
              Text(verbatim: isChinese ? "预览" : "Preview")
                .font(.system(size: 11, weight: .medium))
            }
            .foregroundStyle(Color.accentColor)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(ChatPalette.accentSoft.opacity(0.8), in: Capsule())
            .contentShape(Capsule())
          }
          .buttonStyle(.plain)
          .help(isChinese ? "在隔离预览面板中渲染" : "Render in isolated Artifact Preview panel")
        }

        Button {
          wrapLines.toggle()
        } label: {
          Image(systemName: wrapLines ? "text.alignleft" : "arrow.right.to.line")
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(wrapLines ? Color.accentColor : ChatPalette.secondaryText)
            .frame(width: 22, height: 22)
            .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .help(wrapLines
          ? (isChinese ? "取消自动换行" : "Disable line wrapping")
          : (isChinese ? "自动换行" : "Wrap long lines"))

        Button {
          NSPasteboard.general.clearContents()
          if NSPasteboard.general.setString(code, forType: .string) {
            copied = true
          }
        } label: {
          HStack(spacing: 4) {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
              .font(.system(size: 10.5, weight: .semibold))
            Text(verbatim: copied ? (isChinese ? "已复制" : "Copied") : (isChinese ? "复制" : "Copy"))
              .font(.system(size: 11, weight: .medium))
          }
          .foregroundStyle(copied ? ChatPalette.success : ChatPalette.secondaryText)
          .padding(.horizontal, 7)
          .padding(.vertical, 3)
          .background(
            copied ? ChatPalette.success.opacity(0.12) : ChatPalette.hoverFill.opacity(0.55),
            in: Capsule()
          )
        }
        .buttonStyle(.plain)
        .help(isChinese ? "复制代码" : "Copy code")
        .task(id: copied) {
          guard copied else { return }
          try? await Task.sleep(nanoseconds: 1_500_000_000)
          if !Task.isCancelled { copied = false }
        }
      }
      .padding(.horizontal, 12)
      .padding(.vertical, 7)
      .background(ChatPalette.codeHeader)

      Divider().opacity(0.8)

      if wrapLines {
        display
          .fixedSize(horizontal: false, vertical: true)
          .padding(13)
          .frame(maxWidth: .infinity, alignment: .leading)
      } else {
        ScrollView(.horizontal, showsIndicators: true) {
          display
            .fixedSize(horizontal: true, vertical: true)
            .padding(13)
            .frame(minWidth: 260, alignment: .leading)
        }
      }
    }
    .background(ChatPalette.codeBackground)
    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 10, style: .continuous)
        .strokeBorder(ChatPalette.codeBorder, lineWidth: 1)
        .allowsHitTesting(false)
    }
  }
}

/// Extracts optional `<think>...</think>` or `<thought>...</thought>` reasoning prefix from assistant text.
public enum ThinkingTextExtractor {
  public struct Split: Equatable, Sendable {
    public let thought: String
    public let answer: String
    public let isOpen: Bool
  }

  public static func split(_ source: String) -> Split? {
    let trimmedStart = source.drop(while: { $0.isWhitespace || $0.isNewline })
    let openTag: String
    let closeTag: String
    if trimmedStart.hasPrefix("<think>") {
      openTag = "<think>"
      closeTag = "</think>"
    } else if trimmedStart.hasPrefix("<thought>") {
      openTag = "<thought>"
      closeTag = "</thought>"
    } else {
      return nil
    }
    let afterOpen = trimmedStart.dropFirst(openTag.count)
    if let closeRange = afterOpen.range(of: closeTag) {
      let thought = String(afterOpen[..<closeRange.lowerBound]).trimmingCharacters(in: .whitespacesAndNewlines)
      let answer = String(afterOpen[closeRange.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
      guard !thought.isEmpty else { return nil }
      return Split(thought: thought, answer: answer, isOpen: false)
    }
    let thought = String(afterOpen).trimmingCharacters(in: .whitespacesAndNewlines)
    guard !thought.isEmpty else { return nil }
    return Split(thought: thought, answer: "", isOpen: true)
  }
}

private struct ThinkingDisclosureCard: View {
  let thought: String
  let isActivelyThinking: Bool

  @State private var expanded = false
  @State private var hasManualToggle = false
  @State private var hovering = false
  @State private var thinkingStartedAt: Date?
  @State private var elapsedSeconds: Int = 0
  @State private var recordedDuration: Int?
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.chatIsChinese) private var isChinese
  @Environment(\.chatFontScale) private var fontScale

  private var isExpanded: Bool {
    hasManualToggle ? expanded : isActivelyThinking
  }

  private var headerLabel: String {
    if isActivelyThinking {
      if elapsedSeconds > 0 {
        return isChinese ? "深度思考中… \(elapsedSeconds) 秒" : "Thinking… \(elapsedSeconds)s"
      }
      return isChinese ? "深度思考中…" : "Thinking…"
    }
    if let duration = recordedDuration {
      if duration <= 0 {
        return isChinese ? "已深度思考（不足 1 秒）" : "Thought for <1s"
      }
      return isChinese ? "已深度思考（用时 \(duration) 秒）" : "Thought for \(duration)s"
    }
    return isChinese ? "思考过程 · \(thought.count) 字" : "Thought process · \(thought.count) chars"
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Button {
        withAnimation(reduceMotion ? nil : ChatMotion.control) {
          let next = !isExpanded
          hasManualToggle = true
          expanded = next
        }
      } label: {
        HStack(spacing: 6) {
          if isActivelyThinking {
            ProgressView()
              .controlSize(.mini)
              .scaleEffect(0.66)
              .frame(width: 14, height: 14)
          } else {
            Image(systemName: "brain")
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(width: 14, height: 14)
          }
          Text(verbatim: headerLabel)
            .font(.system(size: 12.5, weight: .medium))
            .foregroundStyle(isActivelyThinking ? ChatPalette.text.opacity(0.88) : ChatPalette.secondaryText)
            .monospacedDigit()
            .lineLimit(1)
          Image(systemName: "chevron.right")
            .font(.system(size: 9, weight: .bold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .rotationEffect(.degrees(isExpanded ? 90 : 0))
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4.5)
        .background(
          hovering ? ChatPalette.hoverFill : (isActivelyThinking ? ChatPalette.thinkingBackground : .clear),
          in: RoundedRectangle(cornerRadius: 7, style: .continuous)
        )
        .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
      }
      .buttonStyle(.plain)
      .onHover { hovering = $0 }

      if isExpanded {
        ScrollViewReader { proxy in
          ScrollView {
            VStack(alignment: .leading, spacing: 0) {
              Text(verbatim: thought)
                .font(.system(size: 12.5 * fontScale))
                .foregroundStyle(ChatPalette.secondaryText)
                .lineSpacing(3.5)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
              Color.clear.frame(height: 1).id("thought-tail")
            }
            .padding(.leading, 12)
            .padding(.trailing, 8)
            .padding(.vertical, 6)
          }
          .frame(maxHeight: isActivelyThinking ? 200 : 340)
          .fixedSize(horizontal: false, vertical: true)
          .overlay(alignment: .leading) {
            Capsule()
              .fill(isActivelyThinking ? Color.accentColor.opacity(0.45) : ChatPalette.separator)
              .frame(width: 2)
              .padding(.vertical, 4)
              .padding(.leading, 1)
              .allowsHitTesting(false)
          }
          .padding(.leading, 7)
          .padding(.top, 4)
          .onChange(of: thought.count) { _ in
            if isActivelyThinking {
              proxy.scrollTo("thought-tail", anchor: .bottom)
            }
          }
        }
        .transition(.opacity.combined(with: .move(edge: .top)))
      }
    }
    .onAppear {
      if isActivelyThinking && thinkingStartedAt == nil {
        thinkingStartedAt = Date()
      }
    }
    .onChange(of: isActivelyThinking) { active in
      if active {
        if thinkingStartedAt == nil { thinkingStartedAt = Date() }
      } else {
        if let start = thinkingStartedAt {
          recordedDuration = max(0, Int(Date().timeIntervalSince(start)))
        }
        if !hasManualToggle {
          withAnimation(reduceMotion ? nil : ChatMotion.control) {
            expanded = false
          }
        }
      }
    }
    .task(id: isActivelyThinking) {
      guard isActivelyThinking else { return }
      if thinkingStartedAt == nil { thinkingStartedAt = Date() }
      while !Task.isCancelled && isActivelyThinking {
        if let start = thinkingStartedAt {
          elapsedSeconds = max(0, Int(Date().timeIntervalSince(start)))
        }
        try? await Task.sleep(nanoseconds: 500_000_000)
      }
    }
  }
}

/// Groups Foundation presentation intents without interpreting HTML or loading message-supplied resources.
struct AssistantMarkdownDocument: Sendable {
  struct Block: Sendable {
    enum Content: Sendable {
      case text(AttributedString, heading: Int?)
      case code(String, language: String?)
      case table(Table)
      case divider
    }

    let content: Content
    let listIndent: Int
    let marker: String?
    let showsMarker: Bool
    let quoted: Bool
  }

  struct Table: Sendable {
    struct Row: Sendable {
      var cells: [Int: AttributedString] = [:]
    }

    let columns: [PresentationIntent.TableColumn]
    var rows: [Row] = []

    mutating func append(_ text: AttributedString, row: Int, column: Int) {
      while rows.count <= row { rows.append(Row()) }
      rows[row].cells[column, default: AttributedString()].append(text)
    }
  }

  let blocks: [Block]

  init?(_ source: String) {
    guard source.utf8.count <= 128 * 1024,
      let parsed = try? AttributedString(markdown: source, options: .init(
        allowsExtendedAttributes: false, interpretedSyntax: .full,
        failurePolicy: .throwError)),
      !parsed.characters.isEmpty else { return nil }

    var blocks: [Block] = []
    var group: [PresentationIntent.IntentType] = []
    var text = AttributedString()
    var table: Table?
    var markedItems = Set<Int>()

    func appendBlock() {
      guard !text.characters.isEmpty || table != nil else { return }
      var listDepth = 0
      var item: (identity: Int, ordinal: Int)?
      var ordered = false
      var quoted = false
      // Presentation intents run from the innermost block to its ancestors.
      for component in group {
        switch component.kind {
        case .orderedList, .unorderedList:
          if listDepth == 0, case .orderedList = component.kind { ordered = true }
          listDepth += 1
        case .listItem(let ordinal):
          if item == nil { item = (component.identity, ordinal) }
        case .blockQuote:
          quoted = true
        default:
          break
        }
      }
      // All blocks in an item share its marker width; only the first draws it.
      let marker = item.map { ordered ? "\($0.ordinal)." : "•" }
      let showsMarker = item.map { markedItems.insert($0.identity).inserted } ?? false
      let content: Block.Content
      if let table {
        content = .table(table)
      } else {
        switch group.first?.kind {
        case .header(let level): content = .text(text, heading: level)
        case .codeBlock(let language):
          let value = String(text.characters)
          content = .code(value.last?.isNewline == true ? String(value.dropLast()) : value,
            language: language)
        case .thematicBreak: content = .divider
        default: content = .text(text, heading: nil)
        }
      }
      blocks.append(.init(content: content, listIndent: max(0, listDepth - 1),
        marker: marker, showsMarker: showsMarker, quoted: quoted))
    }

    for run in parsed.runs {
      let components = run.presentationIntent?.components ?? []
      let tableIndex = components.firstIndex { component in
        if case .table = component.kind { return true }
        return false
      }
      let nextGroup = tableIndex.map { Array(components[$0...]) } ?? components
      if nextGroup != group {
        appendBlock()
        // Fall back to selectable source rather than creating an unbounded number of views.
        guard blocks.count < 512 else { return nil }
        group = nextGroup
        text = AttributedString()
        if case .table(let columns) = group.first?.kind {
          guard columns.count <= 20 else { return nil }
          table = Table(columns: columns)
        } else {
          table = nil
        }
      }
      var fragment = AttributedString(parsed[run.range])
      fragment.presentationIntent = nil
      // Image alt text is readable, but even file URLs and tracking pixels are inert.
      if run.imageURL != nil {
        fragment.imageURL = nil
        if fragment.characters.allSatisfy({ $0 == "\u{FFFC}" }) {
          fragment = AttributedString(NSLocalizedString("Image not loaded", comment: "Markdown image placeholder"))
        }
      }
      if let url = run.link, !Self.permitsLink(url) { fragment.link = nil }
      if let tableIndex, tableIndex >= 2, case .tableCell(let column) = components[0].kind {
        let row: Int
        switch components[1].kind {
        case .tableHeaderRow: row = 0
        case .tableRow(let index): row = index
        default: return nil
        }
        guard (0..<100).contains(row) else { return nil }
        table?.append(fragment, row: row, column: column)
      } else {
        text.append(fragment)
      }
    }
    appendBlock()
    self.blocks = blocks
  }

  private static func permitsLink(_ url: URL) -> Bool {
    guard let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http",
      let host = url.host, !host.isEmpty, url.user == nil, url.password == nil else { return false }
    // Foundation percent-decodes the host. Reject decoded authority delimiters instead
    // of handing a malformed URL to a browser that may interpret it differently.
    let authorityDelimiters = CharacterSet(charactersIn: "\\/%#?@<>^|")
    let invalidHost = authorityDelimiters.union(.whitespacesAndNewlines).union(.controlCharacters)
    guard host.rangeOfCharacter(from: invalidHost) == nil else { return false }
    if host.contains(":") {
      let authority = URLComponents(url: url, resolvingAgainstBaseURL: false)?.percentEncodedHost
      return authority?.first == "[" && authority?.last == "]"
    }
    return !host.contains("[") && !host.contains("]")
  }
}
