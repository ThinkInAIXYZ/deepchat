/// Measurements from a persisted memory/view_assembled event on the selected conversation.
public struct ChatMemoryView: Codable, Equatable, Identifiable, Sendable {
  public let sequence: UInt64
  public let createdAt: UInt64
  public let selectedCount: UInt64?
  public let droppedCount: UInt64?
  public let estimatedTokens: UInt64?
  public let tokenBudget: UInt64?
  public var id: UInt64 { sequence }
}
