import AppKit
import SwiftUI

/// Completed assistant text only. Streaming text keeps its literal form until the reply settles.
struct AssistantMarkdown: View, Equatable {
  let source: String
  let searchMatches: [ConversationSearchText.Match]
  let activeMatch: ConversationSearchText.Match?

  var body: some View {
    let matches = Dictionary(grouping: searchMatches, by: \.part)
    if let document = AssistantMarkdownDocument(source) {
      VStack(alignment: .leading, spacing: 11) {
        ForEach(document.blocks.indices, id: \.self) { index in
          block(document.blocks[index], index: index, matches: matches)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    } else {
      markedText(AttributedString(source), matches: matches[.body] ?? [])
        .fixedSize(horizontal: false, vertical: true)
        .textSelection(.enabled)
    }
  }

  private typealias MatchParts = [ConversationSearchText.Part: [ConversationSearchText.Match]]

  private func block(_ block: AssistantMarkdownDocument.Block, index: Int, matches: MatchParts) -> some View {
    HStack(alignment: .top, spacing: 8) {
      if let marker = block.marker {
        Text(verbatim: marker)
          .foregroundStyle(ChatPalette.secondaryText)
          .opacity(block.showsMarker ? 1 : 0)
          .accessibilityHidden(true)
      }
      blockContent(block, index: index, matches: matches)
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .padding(.leading, CGFloat(min(block.listIndent, 6)) * 16)
    .padding(.leading, block.quoted ? 12 : 0)
    .overlay(alignment: .leading) {
      if block.quoted {
        Rectangle().fill(ChatPalette.separator).frame(width: 2).accessibilityHidden(true)
      }
    }
  }

  @ViewBuilder private func blockContent(
    _ block: AssistantMarkdownDocument.Block, index: Int, matches: MatchParts
  ) -> some View {
    switch block.content {
    case .text(let text, let heading):
      if let heading {
        selectable(text, matches: matches[.block(index)] ?? [])
          .font(heading == 1 ? .title2.weight(.semibold) : .headline)
          .accessibilityAddTraits(.isHeader)
      } else {
        selectable(text, matches: matches[.block(index)] ?? [])
      }
    case .code(let code, let language):
      codeBlock(code, language: language, matches: matches[.block(index)] ?? [])
    case .table(let table):
      tableBlock(table, index: index, matches: matches)
    case .divider:
      Divider().accessibilityHidden(true)
    }
  }

  private func markedText(_ text: AttributedString, matches: [ConversationSearchText.Match]) -> Text {
    Text(ConversationSearchText.marked(text, matches: matches, active: activeMatch))
  }

  private func selectable(_ text: AttributedString, matches: [ConversationSearchText.Match]) -> some View {
    markedText(text, matches: matches)
      .lineSpacing(3)
      .fixedSize(horizontal: false, vertical: true)
      .textSelection(.enabled)
  }

  private func codeBlock(
    _ code: String, language: String?, matches: [ConversationSearchText.Match]
  ) -> some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack {
        if let language, !language.isEmpty {
          Text(verbatim: language).lineLimit(1)
        } else {
          Text("Code")
        }
        Spacer()
        Button {
          NSPasteboard.general.clearContents()
          NSPasteboard.general.setString(code, forType: .string)
        } label: {
          Label("Copy code", systemImage: "doc.on.doc").labelStyle(.iconOnly)
        }
        .buttonStyle(.borderless)
        .help("Copy code")
      }
      .font(.caption)
      .foregroundStyle(ChatPalette.secondaryText)
      .padding(.horizontal, 12)
      .padding(.vertical, 7)
      Divider()
      markedText(AttributedString(code), matches: matches)
        .font(.system(.callout, design: .monospaced))
        .fixedSize(horizontal: false, vertical: true)
        .textSelection(.enabled)
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
    .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 8))
  }

  private func tableBlock(_ table: AssistantMarkdownDocument.Table, index: Int, matches: MatchParts) -> some View {
    ScrollView(.horizontal) {
      VStack(alignment: .leading, spacing: 0) {
        ForEach(table.rows.indices, id: \.self) { row in
          if row > 0 { Divider() }
          HStack(alignment: .top, spacing: 0) {
            ForEach(table.columns.indices, id: \.self) { column in
              let alignment = cellAlignment(table.columns[column].alignment)
              selectable(table.rows[row].cells[column] ?? AttributedString(),
                matches: matches[.cell(block: index, row: row, column: column)] ?? [])
                .font(row == 0 ? .callout.weight(.semibold) : .callout)
                .multilineTextAlignment(alignment.text)
                .frame(width: 138, alignment: alignment.view)
                .padding(8)
            }
          }
          .background(row == 0 ? ChatPalette.mutedSurface : .clear)
        }
      }
      .fixedSize(horizontal: true, vertical: false)
      .background(ChatPalette.surface)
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
