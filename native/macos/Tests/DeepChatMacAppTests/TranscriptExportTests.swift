@testable import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

@Test func htmlTranscriptExportsTitlesAndMessagesAsLiteralText() throws {
  let title = "A & B <i>draft</i>"
  let messages = [
    ChatMessage(id: "1", role: "user", text: "Keep <b>markup</b> &amp;\nsecond line", sequence: 1, imageCount: nil),
    ChatMessage(id: "2", role: "assistant", text: "收到", sequence: 2, imageCount: nil),
  ]
  let html = TranscriptFormat.html.render(title: title, messages: messages)
  let document = try XMLDocument(xmlString: html, options: [.nodeLoadExternalEntitiesNever])
  #expect(try document.nodes(forXPath: "//title").first?.stringValue == title)
  #expect(try document.nodes(forXPath: "//h1").first?.stringValue == title)
  #expect(try document.nodes(forXPath: "//p").compactMap(\.stringValue) == messages.map(\.text))
  let userMarkup = try document.nodes(forXPath: "//b | //i")
  #expect(userMarkup.isEmpty)
}
