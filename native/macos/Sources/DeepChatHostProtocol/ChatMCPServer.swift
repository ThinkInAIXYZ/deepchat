import Foundation

public struct ChatMCPServer: Codable, Equatable, Identifiable, Sendable {
  public enum Source: String, Codable, Sendable { case user, plugin }
  public enum Transport: String, Codable, Sendable { case stdio, http, sse }

  public let id: String
  public let source: Source
  public let enabled: Bool
  public let transport: Transport
  public let command: String?
  public let args: [String]?
  public let cwd: String?
  public let url: String?
  public let envKeys: [String]?
  public let headerKeys: [String]?
  public let hasBearerToken: Bool?

  public init(
    id: String,
    source: Source,
    enabled: Bool,
    transport: Transport,
    command: String? = nil,
    args: [String]? = nil,
    cwd: String? = nil,
    url: String? = nil,
    envKeys: [String]? = nil,
    headerKeys: [String]? = nil,
    hasBearerToken: Bool? = nil
  ) {
    self.id = id
    self.source = source
    self.enabled = enabled
    self.transport = transport
    self.command = command
    self.args = args
    self.cwd = cwd
    self.url = url
    self.envKeys = envKeys
    self.headerKeys = headerKeys
    self.hasBearerToken = hasBearerToken
  }
}

public struct ChatMCPServerDraft: Equatable, Sendable, CustomDebugStringConvertible {
  public let id: String
  public let transport: ChatMCPServer.Transport
  public let command: String?
  public let args: [String]?
  public let env: [String: String]?
  public let cwd: String?
  public let url: String?
  public let headers: [String: String]?
  public let bearerToken: String?
  public let enabled: Bool

  public init(
    id: String,
    transport: ChatMCPServer.Transport,
    command: String? = nil,
    args: [String]? = nil,
    env: [String: String]? = nil,
    cwd: String? = nil,
    url: String? = nil,
    headers: [String: String]? = nil,
    bearerToken: String? = nil,
    enabled: Bool = true
  ) {
    self.id = id
    self.transport = transport
    self.command = command
    self.args = args
    self.env = env
    self.cwd = cwd
    self.url = url
    self.headers = headers
    self.bearerToken = bearerToken
    self.enabled = enabled
  }

  public var debugDescription: String { "ChatMCPServerDraft(<redacted>)" }
}
