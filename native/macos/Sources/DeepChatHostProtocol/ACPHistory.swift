public struct ACPConversationSummary: Codable, Equatable, Identifiable, Sendable, CustomDebugStringConvertible {
  public let id: String
  public let agentId: String
  public let sequence: UInt64
  public let title: String

  public var debugDescription: String { "ACPConversationSummary(<redacted>)" }
}

public struct ACPHistoryTurn: Codable, Equatable, Identifiable, Sendable, CustomDebugStringConvertible {
  public let id: String
  public let sequence: UInt64
  public let prompt: String
  public let status: String
  public let reply: String?

  public init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: CodingKeys.self)
    id = try wire.decode(String.self, forKey: .id)
    sequence = try wire.decode(UInt64.self, forKey: .sequence)
    prompt = try wire.decode(String.self, forKey: .prompt)
    status = try wire.decode(String.self, forKey: .status)
    reply = try wire.decodeIfPresent(String.self, forKey: .reply)
    guard (status == "completed" && reply != nil)
      || ((status == "cancelled" || status == "unknown") && reply == nil) else {
      throw DecodingError.dataCorruptedError(forKey: .status, in: wire, debugDescription: "Invalid ACP turn result")
    }
  }

  public var debugDescription: String { "ACPHistoryTurn(<redacted>)" }
}
