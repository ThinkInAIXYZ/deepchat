import Foundation
import Testing

@testable import DeepChatDesign

@Test func assistantMarkdownKeepsUntrustedContentInert() throws {
  let document = try #require(AssistantMarkdownDocument("""
    [web](https://example.com/docs) [local](file:///tmp/private) [relative](other.md)
    [scheme](javascript:alert%281%29) [credential](https://name:pass@example.com)
    [slash](https://%2Fexample.com) [fragment](https://%23example.com)
    [encoded port](https://example.com%3A80) [relative authority](//example.com)
    [IPv6](http://[2001:db8::1]:8080/path) [international](https://münchen.example)
    ![remote image](https://example.com/pixel) ![local image](file:///tmp/private) ![](https://example.com/pixel)

    <div>literal HTML</div>
    """))
  let texts = document.blocks.compactMap { block -> AttributedString? in
    guard case .text(let text, _) = block.content else { return nil }
    return text
  }
  #expect(texts.flatMap { $0.runs.compactMap(\.link).map(\.absoluteString) } == [
    "https://example.com/docs", "http://[2001:db8::1]:8080/path", "https://xn--mnchen-3ya.example",
  ])
  #expect(texts.allSatisfy { $0.runs.allSatisfy { $0.imageURL == nil } })
  let visible = texts.map { String($0.characters) }.joined(separator: "\n")
  #expect(visible.contains("remote image"))
  #expect(visible.contains("local image"))
  #expect(!visible.contains("\u{FFFC}"))
  #expect(visible.contains("<div>literal HTML</div>"))
}

@Test func assistantMarkdownKeepsListContinuationsUnderItemText() throws {
  let document = try #require(AssistantMarkdownDocument("""
    9. Parent

       Continued paragraph

       - Nested item

         Nested continuation

    10. Next item
    """))
  #expect(document.blocks.map(\.marker) == ["9.", "9.", "•", "•", "10."])
  #expect(document.blocks.map(\.showsMarker) == [true, false, true, false, true])
  #expect(document.blocks.map(\.listIndent) == [0, 0, 1, 1, 0])
}

@Test func assistantMarkdownPreservesCodeAndTableContent() throws {
  let document = try #require(AssistantMarkdownDocument("""
    ```swift
    let markup = "**literal**"

      // indent stays
    ```

    | Name | Count | Comment |
    | :--- | ---: | :--- |
    | | 2 | **ok** |
    | | | |
    | Done | 3 | |
    """))
  try #require(document.blocks.count == 2)
  guard case .code(let source, let language) = document.blocks[0].content,
    case .table(let table) = document.blocks[1].content else {
    Issue.record("Expected a code block and a table")
    return
  }
  #expect(language == "swift")
  #expect(source == "let markup = \"**literal**\"\n\n  // indent stays")
  try #require(table.rows.count == 4)
  #expect(table.rows[1].cells[0] == nil)
  #expect(table.rows[1].cells[1].map { String($0.characters) } == "2")
  #expect(table.rows[1].cells[2].map { String($0.characters) } == "ok")
  #expect(table.rows[2].cells.isEmpty)
  #expect(table.rows[3].cells[0].map { String($0.characters) } == "Done")
}

@Test func syntaxHighlighterPreservesExactCharactersForSearchOffsets() {
  let samples: [(String, String?)] = [
    ("let x = \"hello\" // comment\nfunc run(value: Int) -> Bool { return value > 0 }", "swift"),
    ("{\"key\": \"value\", \"count\": 42, \"ok\": true}", "json"),
    ("--- a/file.rs\n+++ b/file.rs\n-old\n+new", "diff"),
  ]
  for (code, language) in samples {
    let highlighted = CodeSyntaxHighlighter.highlight(code, language: language)
    #expect(String(highlighted.characters) == code)
  }
}

@Test func thinkingExtractorSplitsClosedAndStreamingBlocks() throws {
  let closed = try #require(ThinkingTextExtractor.split("<think>\nStep 1\n</think>\nFinal answer"))
  #expect(closed.thought == "Step 1")
  #expect(closed.answer == "Final answer")
  #expect(!closed.isOpen)

  let streaming = try #require(ThinkingTextExtractor.split("<think>Analyzing"))
  #expect(streaming.thought == "Analyzing")
  #expect(streaming.answer.isEmpty)
  #expect(streaming.isOpen)

  #expect(ThinkingTextExtractor.split("Regular markdown reply") == nil)
}

@Test func streamingMarkdownClosesOpenCodeFenceCleanly() {
  let open = "Intro\n```swift\nlet a = 1"
  #expect(AssistantMarkdown.closingUnfinishedFence(open) == "Intro\n```swift\nlet a = 1\n```")

  let balanced = "Intro\n```swift\nlet a = 1\n```\nDone"
  #expect(AssistantMarkdown.closingUnfinishedFence(balanced) == balanced)
}

@Test func streamingMarkdownSplitsStablePrefixAndStabilizesInlineTail() {
  let doc = "First paragraph.\n\n```swift\nlet a = 1\n\nlet b = 2\n```\n\nActive **bol"
  let split = AssistantMarkdown.splitStableAndActive(doc)
  #expect(split.stable == "First paragraph.\n\n```swift\nlet a = 1\n\nlet b = 2\n```")
  #expect(split.active == "Active **bol")
  #expect(AssistantMarkdown.stabilizeStreamingTail(split.active) == "Active **bol**")
  #expect(AssistantMarkdown.stabilizeStreamingTail("Run `git status") == "Run `git status`")
}

@Test func artifactPreviewRecognizesRenderableCodeLanguagesOnly() {
  #expect(ChatArtifactPreview.kind(forLanguage: "html") == .html)
  #expect(ChatArtifactPreview.kind(forLanguage: "HTM") == .html)
  #expect(ChatArtifactPreview.kind(forLanguage: "svg") == .svg)
  #expect(ChatArtifactPreview.kind(forLanguage: "xml", source: "  <svg viewBox='0 0 10 10'></svg>") == .svg)
  #expect(ChatArtifactPreview.kind(forLanguage: "xml", source: "<root></root>") == nil)
  #expect(ChatArtifactPreview.kind(forLanguage: "mermaid") == .mermaid)
  #expect(ChatArtifactPreview.kind(forLanguage: "swift") == nil)
  #expect(ChatArtifactPreview.kind(forLanguage: nil) == nil)
}
