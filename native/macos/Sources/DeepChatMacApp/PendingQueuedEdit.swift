import DeepChatHostProtocol
import Foundation

/// Keep the edited text and its original target together until a receipt or explicit discard.
struct PendingQueuedEdit: Codable, Equatable {
  let operationID: UUID
  let inputID: String
  let text: String
  let generation: UInt64?
  private(set) var conflicted: Bool?

  init(operationID: UUID, inputID: String, text: String, generation: UInt64? = nil) {
    self.operationID = operationID
    self.generation = generation
    self.inputID = inputID
    self.text = text
  }

  func belongs(to generation: UInt64?) -> Bool { (self.generation ?? 0) == (generation ?? 0) }

  mutating func markConflicted() { conflicted = true }

  var isValid: Bool {
    (1...128).contains(inputID.utf8.count) && Self.canEdit(to: text)
  }

  static func canEdit(to text: String) -> Bool {
    let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
    return text.utf8.count <= ChatQueuedInput.maximumEditableTextBytes && !trimmed.isEmpty && trimmed != "/compact"
  }

  static func read(from files: NewAgentDrafts, sessionID: String) throws -> Self? {
    let value = try files.read(.queuedEdit(sessionID))
    if value.isEmpty { return nil }
    guard let edit = try? JSONDecoder().decode(Self.self, from: Data(value.utf8)), edit.isValid else {
      throw NewAgentDrafts.DraftError.unavailable
    }
    return edit
  }

  func write(to files: NewAgentDrafts, sessionID: String) throws {
    guard isValid else { throw NewAgentDrafts.DraftError.unavailable }
    let data = try JSONEncoder().encode(self)
    try files.write(String(decoding: data, as: UTF8.self), for: .queuedEdit(sessionID))
  }
}
