import Foundation

/// The held input and the running turn the user saw when choosing Insert into Current Turn.
public struct ChatQueueSteer: Codable, Equatable, Sendable {
  public let turnId: String
  public let inputId: String

  public init(turnId: String, inputId: String) throws {
    guard ChatQueueMove.validIdentifier(turnId), ChatQueueMove.validIdentifier(inputId) else {
      throw HostLauncherError("Invalid queue insertion target.")
    }
    self.turnId = turnId
    self.inputId = inputId
  }

  public init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: CodingKeys.self)
    try self.init(turnId: wire.decode(String.self, forKey: .turnId),
      inputId: wire.decode(String.self, forKey: .inputId))
  }
}

public enum ChatQueuedSteerResult: String, Codable, Sendable {
  /// Released for the target turn. Consumption is reported separately by history.
  case accepted
  case conflicted
}

public enum ChatQueuedSteerStatus: String, Codable, Sendable {
  case accepted, unknown
}
