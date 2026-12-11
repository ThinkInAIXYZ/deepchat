import Foundation
import SwiftUI
import Testing

@testable import DeepChatDesign

@Test func findsEachRenderedOccurrenceWithoutMatchingMarkdownMetadata() throws {
  let text = ConversationSearchText("""
    [**Find**](https://example.com/hidden-link) fInD

    ```hidden-language
    FIND
    ```

    | Find | Other |
    | --- | --- |
    | | **find** |
    """, markdown: true)

  let matches = text.matches("find", limit: 10)
  #expect(matches.map(\.part) == [
    .block(0), .block(0), .block(1), .cell(block: 2, row: 0, column: 0),
    .cell(block: 2, row: 1, column: 1),
  ])
  #expect(Array(matches.prefix(2).map(\.range)) == [NSRange(location: 0, length: 4), NSRange(location: 5, length: 4)])
  #expect(text.matches("hidden", limit: 10).isEmpty)
  #expect(text.matches("find", limit: 3) == Array(matches.prefix(3)))
}

@Test func highlightsComposedCharactersWithoutLosingLinkAttributes() throws {
  let text = ConversationSearchText("[🧑‍🤝‍🧑](https://example.com)", markdown: true)
  let hits = text.matches("🧑", limit: 10)
  try #require(hits.count == 2)
  let block = try #require(text.document?.blocks.first)
  guard case .text(let original, _) = block.content else {
    Issue.record("Expected linked text")
    return
  }
  let marked = ConversationSearchText.marked(original, matches: hits, active: hits[0])
  #expect(String(marked.characters) == "🧑‍🤝‍🧑")
  let run = try #require(marked.runs.first)
  #expect(marked.runs.count == 1)
  #expect(run.link == URL(string: "https://example.com"))
  #expect(run.swiftUI.backgroundColor == Color.accentColor.opacity(0.45))
}

@Test func treatsUserMarkupAsLiteralAndDoesNotCountOverlaps() {
  let text = ConversationSearchText("**AAAA**", markdown: false)
  let matches = text.matches("aa", limit: 10)
  #expect(matches.map(\.part) == [.body, .body])
  #expect(matches.map(\.range) == [NSRange(location: 2, length: 2), NSRange(location: 4, length: 2)])
  #expect(text.matches("**", limit: 10).count == 2)
}
