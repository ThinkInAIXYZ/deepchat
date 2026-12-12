import DeepChatHostProtocol
import Foundation

struct PendingQueuedMove: Codable, Equatable {
  let sessionID: String
  let generation: UInt64
  let operationID: UUID
  let move: ChatQueueMove

  func save(in files: NewAgentDrafts) throws {
    let data = try JSONEncoder().encode(self)
    try files.write(String(decoding: data, as: UTF8.self), for: .queuedMove(sessionID))
  }

  static func read(from files: NewAgentDrafts, sessionID: String) throws -> Self? {
    let text = try files.read(.queuedMove(sessionID))
    if text.isEmpty { return nil }
    guard let move = try? JSONDecoder().decode(Self.self, from: Data(text.utf8)), move.sessionID == sessionID
    else { throw NewAgentDrafts.DraftError.unavailable }
    return move
  }
}

extension ChatQueueMove {
  /// Build from the rows on screen so a later update cannot change what a click means.
  static func moving(_ inputID: String, up: Bool, in rows: [ChatQueuedInput], turnId: String?) -> Self? {
    guard let turnId, let index = rows.firstIndex(where: { $0.id == inputID }) else { return nil }
    let neighbor = up ? index - 1 : index + 1
    guard rows.indices.contains(neighbor) else { return nil }
    let suffix = rows[min(index, neighbor)...]
    guard suffix.allSatisfy(\.isRemovable) else { return nil }
    let expected = suffix.map(\.id)
    var order = expected
    order.swapAt(0, 1)
    return try? Self(turnId: turnId, expectedSuffix: expected, order: order)
  }
}
