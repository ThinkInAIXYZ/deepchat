import DeepChatHostProtocol
import Foundation

/// A replacement is not an ordinary draft. Its exact text and original snapshot stay
/// together until a durable admission receipt or until the user stops tracking it.
struct PendingHistoryReplacement: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  struct Source: Codable, Equatable, Sendable {
    let sessionID: String
    let generation: UInt64
    let head: UInt64
    let messageID: String
    let retry: Bool

    static func permits(_ message: ChatMessage) -> Bool {
      guard PendingHistoryReplacement.isCanonicalID(message.id) else { return false }
      if message.role == "assistant" { return message.canBranchFromReply == true }
      return message.role == "user" && message.canForkForResend != false
        && (message.imageCount ?? 0) == 0 && (message.documentCount ?? 0) == 0 && (message.skillCount ?? 0) == 0
        && PendingHistoryReplacement.canEdit(to: message.text)
    }

    func matches(_ session: ChatSession, head: UInt64) -> Bool {
      session.id == sessionID && (session.generation ?? 0) == generation && self.head == head
    }
  }

  let operationID: UUID
  let source: Source
  let text: String?
  private(set) var sendAttempted = false

  init(operationID: UUID, source: Source, text: String?) {
    self.operationID = operationID
    self.source = source
    self.text = text
  }

  var debugDescription: String { "PendingHistoryReplacement(<redacted>)" }

  mutating func markSendAttempted() { sendAttempted = true }

  func accepts(_ status: ChatHistoryReplacement) -> Bool {
    status.operationID == operationID && (status.status != .published
      || (source.generation < UInt64.max && status.generation == source.generation + 1
        && (source.retry || status.messageId == source.messageID)))
  }

  private func isValid(for sessionID: String) -> Bool {
    Self.isCanonicalID(sessionID) && source.sessionID == sessionID
      && source.generation < UInt64.max && source.head > 0 && Self.isCanonicalID(source.messageID)
      && (source.retry ? text == nil : text.map(Self.canEdit(to:)) == true)
  }

  static func isCanonicalID(_ value: String) -> Bool {
    UUID(uuidString: value)?.uuidString.lowercased() == value
  }

  static func canEdit(to text: String) -> Bool {
    let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
    return !trimmed.isEmpty && trimmed != "/compact" && text.utf8.count <= NewAgentDrafts.maximumBytes
  }

  static func read(from files: NewAgentDrafts, sessionID: String) throws -> Self? {
    let value = try files.read(.historyReplacement(sessionID))
    if value.isEmpty { return nil }
    guard let intent = try? JSONDecoder().decode(Self.self, from: Data(value.utf8)), intent.isValid(for: sessionID)
    else { throw NewAgentDrafts.DraftError.unavailable }
    return intent
  }

  func write(to files: NewAgentDrafts) throws {
    guard isValid(for: source.sessionID) else { throw NewAgentDrafts.DraftError.unavailable }
    let data = try JSONEncoder().encode(self)
    try files.write(String(decoding: data, as: UTF8.self), for: .historyReplacement(source.sessionID))
  }
}
