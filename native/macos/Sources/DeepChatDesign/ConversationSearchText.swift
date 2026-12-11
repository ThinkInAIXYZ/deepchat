import SwiftUI

/// The same text segments the message renders, without links' destinations or decorative labels.
public struct ConversationSearchText: Equatable, Sendable {
  public enum Part: Hashable, Sendable {
    case body
    case block(Int)
    case cell(block: Int, row: Int, column: Int)
  }

  public struct Match: Hashable, Sendable {
    public let part: Part
    public let range: NSRange
  }

  private let source: String
  private let markdown: Bool
  let document: AssistantMarkdownDocument?

  public init(_ source: String, markdown: Bool) {
    self.source = source
    self.markdown = markdown
    document = markdown ? AssistantMarkdownDocument(source) : nil
  }

  public static func == (lhs: Self, rhs: Self) -> Bool {
    // The original UTF-16 offsets are significant even for canonically equivalent spellings.
    lhs.markdown == rhs.markdown && lhs.source.utf8.elementsEqual(rhs.source.utf8)
  }

  public func matches(_ query: String, limit: Int) -> [Match] {
    guard !query.isEmpty, limit > 0 else { return [] }
    var matches: [Match] = []
    func scan(_ text: String, part: Part) {
      guard matches.count < limit else { return }
      let value = text as NSString
      var start = 0
      while start < value.length, matches.count < limit {
        let range = value.range(of: query, options: .caseInsensitive,
          range: NSRange(location: start, length: value.length - start))
        guard range.location != NSNotFound, range.length > 0 else { break }
        matches.append(Match(part: part, range: range))
        start = NSMaxRange(range)
      }
    }

    if let document {
      for (block, entry) in document.blocks.enumerated() {
        guard matches.count < limit else { break }
        switch entry.content {
        case .text(let text, _): scan(String(text.characters), part: .block(block))
        case .code(let code, _): scan(code, part: .block(block))
        case .table(let table):
          for (row, entry) in table.rows.enumerated() {
            guard matches.count < limit else { break }
            for column in table.columns.indices {
              guard matches.count < limit else { break }
              if let cell = entry.cells[column] {
                scan(String(cell.characters), part: .cell(block: block, row: row, column: column))
              }
            }
          }
        case .divider: break
        }
      }
    } else {
      scan(source, part: .body)
    }
    return matches
  }

  static func marked(_ text: AttributedString, matches: [Match], active: Match?) -> AttributedString {
    guard !matches.isEmpty else { return text }
    let plain = String(text.characters) as NSString
    var marked = text
    func apply(_ match: Match, opacity: Double) {
      guard match.range.location >= 0, match.range.location < plain.length,
        match.range.length > 0, match.range.length <= plain.length - match.range.location else { return }
      // A literal match may be one scalar of an emoji. Draw the entire visible glyph.
      let composed = plain.rangeOfComposedCharacterSequences(for: match.range)
      guard let range = Range<AttributedString.Index>(composed, in: marked) else { return }
      marked[range].swiftUI.backgroundColor = Color.accentColor.opacity(opacity)
    }
    for match in matches where match != active { apply(match, opacity: 0.20) }
    // Distinct literal hits can expand to the same glyph; the active mark must win.
    if let active, matches.contains(active) { apply(active, opacity: 0.45) }
    return marked
  }
}
