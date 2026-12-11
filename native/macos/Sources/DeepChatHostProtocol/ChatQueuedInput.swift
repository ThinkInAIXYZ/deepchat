/// A desktop text input accepted by the host but not yet taken into a turn.
public struct ChatQueuedInput: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let sequence: UInt64
  public let text: String
  /// False as soon as the input has been handed off for execution.
  public let isRemovable: Bool
}
