import Foundation

public struct ChatModel: Codable, Equatable, Sendable {
  public let providerId: String
  public let modelId: String

  public init(providerId: String, modelId: String) {
    self.providerId = providerId
    self.modelId = modelId
  }
}

public struct ChatProvider: Codable, Equatable, Sendable {
  public let id: String
  public let name: String
  public let baseURL: String
  public let modelId: String
  public var rowID: String { "\(id)/\(modelId)" }
}

public struct ChatProviderDraft: Equatable, Sendable, CustomDebugStringConvertible {
  public let id: String?
  public let name: String
  public let baseURL: String
  public let modelId: String
  public let apiKey: String?

  public init(id: String? = nil, name: String, baseURL: String, modelId: String, apiKey: String? = nil) {
    self.id = id
    self.name = name
    self.baseURL = baseURL
    self.modelId = modelId
    self.apiKey = apiKey
  }

  public var debugDescription: String { "ChatProviderDraft(<redacted>)" }
}

public struct ChatSession: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let title: String
  public let cwd: String
}

public struct ChatMessage: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let role: String
  public let text: String
  public let sequence: UInt64
}

public struct ChatHistory: Codable, Equatable, Sendable {
  public let messages: [ChatMessage]
  public let through: UInt64
  public let hasMore: Bool
  public let isRunning: Bool
  public let failure: String?
  public let liveText: String?
}

/// Scoped operations; the client never connects to app-server's internal endpoint.
public final class DesktopChatClient {
  private let launcher: HostLauncher
  private let timeout: TimeInterval

  public init(launcher: HostLauncher, timeout: TimeInterval = 23) {
    self.launcher = launcher
    self.timeout = timeout
  }

  public func providers() throws -> [ChatProvider] {
    guard case .listProviders(let providers) = try call(.listProviders) else { throw unexpected() }
    return providers
  }

  public func saveProvider(_ draft: ChatProviderDraft) throws -> ChatProvider {
    guard case .saveProvider(let provider) = try call(.saveProvider(draft)) else { throw unexpected() }
    return provider
  }

  public func sessions() throws -> [ChatSession] {
    guard case .listSessions(let sessions) = try call(.listSessions) else { throw unexpected() }
    return sessions
  }

  public func createSession(cwd: String, model: ChatModel? = nil) throws -> ChatSession {
    guard case .createSession(let session) = try call(.createSession(cwd: cwd, model: model)) else {
      throw unexpected()
    }
    return session
  }

  public func history(sessionId: String, branchId: String = "main", after: UInt64 = 0) throws -> ChatHistory {
    guard case .history(let page) = try call(.history(sessionId: sessionId, branchId: branchId, after: after)) else {
      throw unexpected()
    }
    guard page.through >= after, !page.hasMore || page.through > after,
      page.messages.allSatisfy({ $0.sequence > after && $0.sequence <= page.through })
    else { throw unexpected() }
    return page
  }

  public func submit(sessionId: String, branchId: String = "main", text: String) throws {
    guard case .submit = try call(.submit(sessionId: sessionId, branchId: branchId, text: text)) else {
      throw unexpected()
    }
  }

  public func stop(sessionId: String, branchId: String = "main") throws {
    guard case .stop = try call(.stop(sessionId: sessionId, branchId: branchId)) else { throw unexpected() }
  }

  // A failed or timed-out mutation may already have committed. Never replay it implicitly.
  private func call(_ action: ChatAction) throws -> ChatResult {
    guard launcher.isRunning else { throw HostLauncherError("Host is not running") }
    let connection = try HostConnection(socketPath: launcher.socketPath, connectTimeout: timeout)
    defer { connection.close() }
    let handshake = try launcher.handshake(connection, capabilityScope: ["chat"], timeout: timeout)
    guard handshake.capabilities.contains("chat") else {
      throw HostLauncherError("This host does not support desktop chat")
    }
    let requestId = UUID().uuidString.lowercased()
    switch try connection.send(.chat(requestId: requestId, action: action), timeout: timeout) {
    case .chatResult(let id, let result) where id == requestId: return result
    case .error(_, let message): throw HostLauncherError(message)
    default: throw unexpected()
    }
  }

  private func unexpected() -> HostLauncherError { HostLauncherError("Unexpected desktop chat response") }
}
