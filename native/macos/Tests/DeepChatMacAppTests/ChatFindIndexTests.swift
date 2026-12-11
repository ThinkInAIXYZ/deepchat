@testable import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

@Test func findCountsOccurrencesInTranscriptOrderAndReportsTruncation() async throws {
  let index = ChatFindIndex()
  let first = ChatMessage(id: "1", role: "user", text: "Echo, echo", sequence: 1, imageCount: nil)
  let second = ChatMessage(id: "2", role: "assistant",
    text: "[Echo](https://example.test/hidden-echo)", sequence: 2, imageCount: nil)
  let result = try await index.search(.init(query: "echo", messages: [first, second]))
  #expect(result.targets.map(\.messageID) == ["1", "1", "2"])
  #expect(result.byMessage["1"]?.map(\.range.location) == [0, 6])
  #expect(!result.truncated)

  let long = ChatMessage(id: "3", role: "assistant", text: String(repeating: "echo ", count: 2_001),
    sequence: 3, imageCount: nil)
  let capped = try await index.search(.init(query: "echo", messages: [long]))
  #expect(capped.truncated)
  #expect(capped.targets.count == 2_000)
}
