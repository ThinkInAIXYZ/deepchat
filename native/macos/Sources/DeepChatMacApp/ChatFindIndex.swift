import DeepChatDesign
import DeepChatHostProtocol
import Foundation

/// Searches completed message text off the UI thread. The cache is only used while Find is open.
actor ChatFindIndex {
  struct Request: Equatable, Sendable {
    let query: String
    let messages: [ChatMessage]
  }

  struct Target: Equatable, Sendable {
    let messageID: String
    let match: ConversationSearchText.Match
  }

  struct Result: Sendable {
    let request: Request
    let targets: [Target]
    let byMessage: [String: [ConversationSearchText.Match]]
    let truncated: Bool
  }

  private struct Cached {
    let message: ChatMessage
    let text: ConversationSearchText
  }

  private var cache: [String: Cached] = [:]

  func search(_ request: Request) throws -> Result {
    try Task.checkCancellation()
    // A common one-letter query can occur millions of times in long histories.
    let limit = 2_000
    var remainingCacheBytes = 4 * 1024 * 1024
    var nextCache: [String: Cached] = [:]
    var targets: [Target] = []
    var byMessage: [String: [ConversationSearchText.Match]] = [:]
    var truncated = false
    for message in request.messages {
      try Task.checkCancellation()
      guard !message.text.isEmpty else { continue }
      let entry: Cached
      if let existing = cache[message.id], Self.sameText(existing.message, message) {
        entry = existing
      } else {
        entry = Cached(message: message, text: ConversationSearchText(message.text,
          markdown: message.role == "assistant"))
      }
      let size = message.text.utf8.count
      if size <= remainingCacheBytes, nextCache.count < 512 {
        nextCache[message.id] = entry
        remainingCacheBytes -= size
      }
      let remaining = limit - targets.count
      let found = entry.text.matches(request.query, limit: remaining + 1)
      if !found.isEmpty {
        let kept = Array(found.prefix(remaining))
        if !kept.isEmpty {
          byMessage[message.id] = kept
          targets.append(contentsOf: kept.map { Target(messageID: message.id, match: $0) })
        }
      }
      if found.count > remaining {
        truncated = true
        break
      }
    }
    try Task.checkCancellation()
    cache = nextCache
    return Result(request: request, targets: targets, byMessage: byMessage, truncated: truncated)
  }

  private static func sameText(_ lhs: ChatMessage, _ rhs: ChatMessage) -> Bool {
    lhs.id == rhs.id && lhs.role == rhs.role && lhs.text.utf8.elementsEqual(rhs.text.utf8)
  }
}
