import Foundation

/// Binds a move to the displayed turn and the complete queue suffix starting at its first change.
public struct ChatQueueMove: Equatable, Codable, Sendable {
  public let turnId: String
  public let expectedSuffix: [String]
  public let order: [String]

  public init(turnId: String, expectedSuffix: [String], order: [String]) throws {
    guard Self.validIdentifier(turnId), (2...10).contains(expectedSuffix.count),
      expectedSuffix.count == order.count, expectedSuffix.first != order.first,
      expectedSuffix.allSatisfy(Self.validIdentifier), order.allSatisfy(Self.validIdentifier),
      Set(expectedSuffix).count == expectedSuffix.count, Set(expectedSuffix) == Set(order)
    else { throw HostLauncherError("Invalid queue order.") }
    self.turnId = turnId
    self.expectedSuffix = expectedSuffix
    self.order = order
  }

  private static let identifierCharacters = CharacterSet(charactersIn:
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_:./")

  static func validIdentifier(_ value: String) -> Bool {
    (1...128).contains(value.utf8.count) && value.unicodeScalars.allSatisfy(identifierCharacters.contains)
  }

  public init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: CodingKeys.self)
    try self.init(turnId: wire.decode(String.self, forKey: .turnId),
      expectedSuffix: wire.decode([String].self, forKey: .expectedSuffix),
      order: wire.decode([String].self, forKey: .order))
  }
}

public enum ChatQueuedMoveResult: String, Codable, Sendable {
  case applied, conflicted
}

public enum ChatQueuedMoveStatus: String, Codable, Sendable {
  case applied, unknown
}
