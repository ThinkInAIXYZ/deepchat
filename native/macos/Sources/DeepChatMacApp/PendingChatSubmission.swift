import Foundation

/// A receipt key and exact UTF-8 draft fingerprint, never a second copy of the message.
struct PendingChatSubmission: Codable, Equatable {
  let id: UUID
  let fingerprint: String
  let generation: UInt64?
  /// Missing in older records, which only tracked immediate sends.
  private let queued: Bool?
  var isQueued: Bool { queued == true }

  init(id: UUID, text: String, queued: Bool = false, generation: UInt64? = nil) {
    self.id = id
    self.generation = generation
    fingerprint = NewAgentDrafts.fingerprint(text)
    self.queued = queued ? true : nil
  }

  func belongs(to generation: UInt64?) -> Bool { (self.generation ?? 0) == (generation ?? 0) }

  func matches(_ text: String) -> Bool { fingerprint == NewAgentDrafts.fingerprint(text) }

  static func read(from files: NewAgentDrafts, sessionID: String) throws -> Self? {
    let value = try files.read(.submission(sessionID))
    if value.isEmpty { return nil }
    guard value.utf8.count <= 256,
      let intent = try? JSONDecoder().decode(Self.self, from: Data(value.utf8)),
      intent.fingerprint.utf8.count == 64,
      intent.fingerprint.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
    else { throw NewAgentDrafts.DraftError.unavailable }
    return intent
  }

  func write(to files: NewAgentDrafts, sessionID: String) throws {
    let data = try JSONEncoder().encode(self)
    try files.write(String(decoding: data, as: UTF8.self), for: .submission(sessionID))
  }

  /// Clear only the confirmed revision; retain the intent until that write succeeds.
  func clearMatchingDraft(in files: NewAgentDrafts, sessionID: String, currentText: String?) throws -> Bool {
    guard let currentText, matches(currentText), matches(try files.read(.session(sessionID))) else { return false }
    try files.write("", for: .session(sessionID))
    return true
  }
}
