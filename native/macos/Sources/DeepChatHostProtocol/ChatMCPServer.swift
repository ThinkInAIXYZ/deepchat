public struct ChatMCPServer: Codable, Equatable, Identifiable, Sendable {
  public enum Source: String, Codable, Sendable { case user, plugin }
  public enum Transport: String, Codable, Sendable { case stdio, http, sse }

  public let id: String
  public let source: Source
  public let enabled: Bool
  public let transport: Transport
}
