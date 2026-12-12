/// A desktop text input accepted by the host but not yet taken into a turn.
public struct ChatQueuedInput: Codable, Equatable, Identifiable, Sendable {
  public static let maximumEditableTextBytes = 32 * 1024

  public let id: String
  public let sequence: UInt64
  public let text: String
  /// False as soon as the input has been handed off for execution.
  public let isRemovable: Bool
  /// True only for an untruncated pending tail candidate. The host revalidates on save.
  public var isEditable: Bool? = nil
  /// The host can release this held input for the running turn named on the same history page.
  public var isSteerable: Bool? = nil
}

public enum ChatQueuedEditStatus: String, Codable, Equatable, Sendable {
  /// The replacement reached durable storage, not necessarily the model.
  case applied
  /// This request did not mutate the queue. The client should refresh before editing again.
  case conflicted
  /// No matching operation was found; this is not proof that a timed-out write was rejected.
  case unknown
}
