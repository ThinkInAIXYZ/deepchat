import DeepChatHostProtocol
import Foundation

struct PendingQueueChange: Codable, Equatable, Sendable {
  enum Change: Equatable, Sendable {
    case move(ChatQueueMove)
    case steer(ChatQueueSteer)
  }

  let sessionID: String
  let generation: UInt64
  let operationID: UUID
  let change: Change

  init(sessionID: String, generation: UInt64, operationID: UUID, change: Change) {
    self.sessionID = sessionID
    self.generation = generation
    self.operationID = operationID
    self.change = change
  }

  // Older clients saved a move under the same key. Keep its representation on disk.
  private enum CodingKeys: String, CodingKey { case sessionID, generation, operationID, move, steer }

  init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: CodingKeys.self)
    guard wire.contains(.move) != wire.contains(.steer) else { throw NewAgentDrafts.DraftError.unavailable }
    sessionID = try wire.decode(String.self, forKey: .sessionID)
    generation = try wire.decode(UInt64.self, forKey: .generation)
    operationID = try wire.decode(UUID.self, forKey: .operationID)
    change = wire.contains(.move) ? .move(try wire.decode(ChatQueueMove.self, forKey: .move))
      : .steer(try wire.decode(ChatQueueSteer.self, forKey: .steer))
  }

  func encode(to encoder: Encoder) throws {
    var wire = encoder.container(keyedBy: CodingKeys.self)
    try wire.encode(sessionID, forKey: .sessionID)
    try wire.encode(generation, forKey: .generation)
    try wire.encode(operationID, forKey: .operationID)
    switch change {
    case .move(let move): try wire.encode(move, forKey: .move)
    case .steer(let target): try wire.encode(target, forKey: .steer)
    }
  }

  func submit(using client: DesktopChatClient) throws -> Bool {
    switch change {
    case .move(let move):
      return try client.moveQueuedText(sessionId: sessionID, turnId: move.turnId,
        expectedSuffix: move.expectedSuffix, order: move.order, operationID: operationID, generation: generation) == .applied
    case .steer(let target):
      return try client.steerQueuedText(sessionId: sessionID, turnId: target.turnId,
        inputId: target.inputId, operationID: operationID, generation: generation) == .accepted
    }
  }

  func isConfirmed(by client: DesktopChatClient) throws -> Bool {
    switch change {
    case .move(let move):
      return try client.queuedMoveStatus(sessionId: sessionID, turnId: move.turnId,
        expectedSuffix: move.expectedSuffix, order: move.order, operationID: operationID, generation: generation) == .applied
    case .steer(let target):
      return try client.queuedSteerStatus(sessionId: sessionID, turnId: target.turnId,
        inputId: target.inputId, operationID: operationID, generation: generation) == .accepted
    }
  }

  func save(in files: NewAgentDrafts) throws {
    let data = try JSONEncoder().encode(self)
    try files.write(String(decoding: data, as: UTF8.self), for: .queueChange(sessionID))
  }

  static func read(from files: NewAgentDrafts, sessionID: String) throws -> Self? {
    let text = try files.read(.queueChange(sessionID))
    if text.isEmpty { return nil }
    guard let intent = try? JSONDecoder().decode(Self.self, from: Data(text.utf8)), intent.sessionID == sessionID
    else { throw NewAgentDrafts.DraftError.unavailable }
    return intent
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
