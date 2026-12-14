import Foundation

public enum HostProtocol {
  public static let version: UInt16 = 1
  public static let maxFrameBytes = 16 * 1024 * 1024
  static let chatGenerationCapability = "chat_generation"
  static let chatHistoryReplacementCapability = "chat_history_replacement"
  public static func supportsMemoryViews(_ capabilities: Set<String>) -> Bool {
    capabilities.contains("chat_memory_views") && capabilities.contains(chatGenerationCapability)
  }
  public static func supportsWorkspaceListing(_ capabilities: Set<String>) -> Bool {
    capabilities.contains("chat_workspace_list_approval") && capabilities.contains(chatGenerationCapability)
  }
  public static func supportsQueueReordering(_ capabilities: Set<String>) -> Bool {
    capabilities.contains("chat_queue_reorder") && capabilities.contains(chatGenerationCapability)
  }
  public static func supportsQueueSteering(_ capabilities: Set<String>) -> Bool {
    capabilities.contains("chat_queue_steer") && capabilities.contains(chatGenerationCapability)
  }
}

public struct HandshakeRequest: Codable, Equatable, Sendable, CustomStringConvertible,
  CustomDebugStringConvertible
{
  public var protocolVersion: UInt16
  public var productVersion: String
  public var nonce: String
  public var capabilityScope: [String]
  public var token: String

  public init(
    protocolVersion: UInt16 = HostProtocol.version,
    productVersion: String,
    nonce: String,
    capabilityScope: [String],
    token: String
  ) {
    self.protocolVersion = protocolVersion
    self.productVersion = productVersion
    self.nonce = nonce
    self.capabilityScope = capabilityScope
    self.token = token
  }

  public var description: String {
    "HandshakeRequest(protocolVersion: \(protocolVersion), productVersion: \(productVersion), "
      + "nonce: \(nonce), capabilityScope: \(capabilityScope), token: <redacted>)"
  }

  public var debugDescription: String { description }
}

/// One-time capability token passed to the host on stdin and echoed in the handshake.
public enum HostToken {
  public static func generate() -> String {
    var generator = SystemRandomNumberGenerator()
    return (0..<32).map { _ in
      String(format: "%02x", UInt8.random(in: .min ... .max, using: &generator))
    }.joined()
  }
}

public struct HandshakeResponse: Codable, Equatable, Sendable {
  public var protocolVersion: UInt16
  public var hostVersion: String
  public var capabilities: [String]
  public var nonce: String

  /// Legacy hosts ignore the generation field. Only generation zero is safe on them.
  func supportsChatGeneration(_ expected: UInt64?) -> Bool {
    (expected ?? 0) == 0 || capabilities.contains(HostProtocol.chatGenerationCapability)
  }

  func supportsChatAction(_ action: ChatAction, generation: UInt64?) -> Bool {
    guard action.allowsGeneration(generation), supportsChatGeneration(generation) else { return false }
    switch action {
    case .removeWorkspaceProject, .removedWorkspaceProjects: return capabilities.contains("chat_workspace_projects")
    case .acpConversations, .acpTurns: return capabilities.contains("acp_history")
    case .listMemoryViews: return HostProtocol.supportsMemoryViews(Set(capabilities))
    case .reviewWorkspaceApproval, .allowWorkspaceApproval, .createSession(_, _, _, _, _, .some):
      return HostProtocol.supportsWorkspaceListing(Set(capabilities))
    default: break
    }
    if action.kind == .listMcpServers { return capabilities.contains("mcp_catalog") }
    if action.kind == .moveQueuedText || action.kind == .queuedMoveStatus {
      return HostProtocol.supportsQueueReordering(Set(capabilities))
    }
    if action.kind == .steerQueuedText || action.kind == .queuedSteerStatus {
      return HostProtocol.supportsQueueSteering(Set(capabilities))
    }
    return !action.needsHistoryReplacementCapability || capabilities.contains(HostProtocol.chatHistoryReplacementCapability)
  }
}

public enum HostErrorCode: String, Codable, Sendable {
  case invalidFrame = "invalid_frame"
  case invalidRequest = "invalid_request"
  case unsupportedVersion = "unsupported_version"
  case unauthorized
  case chatFailed = "chat_failed"
}

public enum HostRequest: Equatable, Sendable {
  case handshake(HandshakeRequest)
  case ping(requestId: String)
  case cancel(cancellationId: String)
  case subscribe(requestId: String, sessionId: String, branchId: String, afterSequence: UInt64,
    generation: UInt64? = nil)
  case unsubscribe(requestId: String, subscriptionId: String)
  case chat(requestId: String, action: ChatAction, generation: UInt64? = nil)
}

public enum HostResponse: Equatable, Sendable {
  case handshake(HandshakeResponse)
  case pong(requestId: String)
  case accepted(cancellationId: String)
  case subscribed(requestId: String, subscriptionId: String, nextSequence: UInt64)
  case unsubscribed(requestId: String, subscriptionId: String)
  case event(subscriptionId: String, sequence: UInt64, event: AnyCodableValue)
  case gap(subscriptionId: String, fromSequence: UInt64, toSequence: UInt64)
  case chatResult(requestId: String, result: ChatResult)
  case error(code: HostErrorCode, message: String)
}

/// JSON values used for runtime event payloads.
public enum AnyCodableValue: Codable, Equatable, Sendable {
  case null
  case bool(Bool)
  case number(Double)
  case string(String)
  case array([AnyCodableValue])
  case object([String: AnyCodableValue])

  public init(from decoder: Decoder) throws {
    let container = try decoder.singleValueContainer()
    if container.decodeNil() { self = .null }
    else if let value = try? container.decode(Bool.self) { self = .bool(value) }
    else if let value = try? container.decode(Double.self) { self = .number(value) }
    else if let value = try? container.decode(String.self) { self = .string(value) }
    else if let value = try? container.decode([AnyCodableValue].self) { self = .array(value) }
    else { self = .object(try container.decode([String: AnyCodableValue].self)) }
  }

  public func encode(to encoder: Encoder) throws {
    var container = encoder.singleValueContainer()
    switch self {
    case .null: try container.encodeNil()
    case .bool(let value): try container.encode(value)
    case .number(let value): try container.encode(value)
    case .string(let value): try container.encode(value)
    case .array(let value): try container.encode(value)
    case .object(let value): try container.encode(value)
    }
  }
}

extension HostRequest: Codable {
  private enum CodingKeys: String, CodingKey {
    case kind, requestId, cancellationId, sessionId, branchId, afterSequence, generation,
      subscriptionId, nextSequence, sequence, fromSequence, toSequence, event, code, message, action, resultKind, result
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    switch try container.decode(String.self, forKey: .kind) {
    case "handshake": self = .handshake(try HandshakeRequest(from: decoder))
    case "ping": self = .ping(requestId: try container.decode(String.self, forKey: .requestId))
    case "cancel":
      self = .cancel(cancellationId: try container.decode(String.self, forKey: .cancellationId))
    case "subscribe":
      self = .subscribe(
        requestId: try container.decode(String.self, forKey: .requestId),
        sessionId: try container.decode(String.self, forKey: .sessionId),
        branchId: try container.decode(String.self, forKey: .branchId),
        afterSequence: try container.decode(UInt64.self, forKey: .afterSequence),
        generation: try container.decodeIfPresent(UInt64.self, forKey: .generation))
    case "unsubscribe":
      self = .unsubscribe(
        requestId: try container.decode(String.self, forKey: .requestId),
        subscriptionId: try container.decode(String.self, forKey: .subscriptionId))
    case "chat":
      let action = try container.decode(ChatAction.self, forKey: .action)
      let generation = try container.decodeIfPresent(UInt64.self, forKey: .generation)
      guard action.allowsGeneration(generation) else {
        throw DecodingError.dataCorruptedError(forKey: .generation, in: container,
          debugDescription: "Invalid generation for desktop chat action")
      }
      let requestId = try container.decode(String.self, forKey: .requestId)
      guard (action.kind != .moveQueuedText && action.kind != .steerQueuedText)
        || UUID(uuidString: requestId)?.uuidString.lowercased() == requestId else {
        throw DecodingError.dataCorruptedError(forKey: .requestId, in: container, debugDescription: "Invalid queue operation identity")
      }
      self = .chat(requestId: requestId, action: action, generation: generation)
    case let kind:
      throw DecodingError.dataCorruptedError(
        forKey: .kind, in: container, debugDescription: "Unknown request kind \(kind)")
    }
  }

  public func encode(to encoder: Encoder) throws {
    var container = encoder.container(keyedBy: CodingKeys.self)
    switch self {
    case .handshake(let request):
      try container.encode("handshake", forKey: .kind)
      try request.encode(to: encoder)
    case .ping(let requestId):
      try container.encode("ping", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
    case .cancel(let cancellationId):
      try container.encode("cancel", forKey: .kind)
      try container.encode(cancellationId, forKey: .cancellationId)
    case .subscribe(let requestId, let sessionId, let branchId, let afterSequence, let generation):
      try container.encode("subscribe", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
      try container.encode(sessionId, forKey: .sessionId)
      try container.encode(branchId, forKey: .branchId)
      try container.encode(afterSequence, forKey: .afterSequence)
      try container.encodeIfPresent(generation, forKey: .generation)
    case .unsubscribe(let requestId, let subscriptionId):
      try container.encode("unsubscribe", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
      try container.encode(subscriptionId, forKey: .subscriptionId)
    case .chat(let requestId, let action, let generation):
      guard action.allowsGeneration(generation) else {
        throw EncodingError.invalidValue(self, .init(codingPath: encoder.codingPath,
          debugDescription: "Invalid generation for desktop chat action"))
      }
      guard (action.kind != .moveQueuedText && action.kind != .steerQueuedText)
        || UUID(uuidString: requestId)?.uuidString.lowercased() == requestId else {
        throw EncodingError.invalidValue(requestId, .init(codingPath: encoder.codingPath, debugDescription: "Invalid queue operation identity"))
      }
      try container.encode("chat", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
      try container.encode(action, forKey: .action)
      try container.encodeIfPresent(generation, forKey: .generation)
    }
  }
}

extension HostResponse: Codable {
  private enum CodingKeys: String, CodingKey {
    case kind, requestId, cancellationId, sessionId, branchId, afterSequence,
      subscriptionId, nextSequence, sequence, fromSequence, toSequence, event, code, message, action, resultKind, result
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    switch try container.decode(String.self, forKey: .kind) {
    case "handshake": self = .handshake(try HandshakeResponse(from: decoder))
    case "pong": self = .pong(requestId: try container.decode(String.self, forKey: .requestId))
    case "accepted":
      self = .accepted(cancellationId: try container.decode(String.self, forKey: .cancellationId))
    case "subscribed":
      self = .subscribed(
        requestId: try container.decode(String.self, forKey: .requestId),
        subscriptionId: try container.decode(String.self, forKey: .subscriptionId),
        nextSequence: try container.decode(UInt64.self, forKey: .nextSequence))
    case "unsubscribed":
      self = .unsubscribed(
        requestId: try container.decode(String.self, forKey: .requestId),
        subscriptionId: try container.decode(String.self, forKey: .subscriptionId))
    case "event":
      self = .event(
        subscriptionId: try container.decode(String.self, forKey: .subscriptionId),
        sequence: try container.decode(UInt64.self, forKey: .sequence),
        event: try container.decode(AnyCodableValue.self, forKey: .event))
    case "gap":
      self = .gap(
        subscriptionId: try container.decode(String.self, forKey: .subscriptionId),
        fromSequence: try container.decode(UInt64.self, forKey: .fromSequence),
        toSequence: try container.decode(UInt64.self, forKey: .toSequence))
    case "chatResult":
      self = .chatResult(
        requestId: try container.decode(String.self, forKey: .requestId),
        result: try ChatResult(
          kind: container.decode(ChatOperation.self, forKey: .resultKind),
          from: container.superDecoder(forKey: .result)))
    case "error":
      self = .error(
        code: try container.decode(HostErrorCode.self, forKey: .code),
        message: try container.decode(String.self, forKey: .message))
    case let kind:
      throw DecodingError.dataCorruptedError(
        forKey: .kind, in: container, debugDescription: "Unknown response kind \(kind)")
    }
  }

  public func encode(to encoder: Encoder) throws {
    var container = encoder.container(keyedBy: CodingKeys.self)
    switch self {
    case .handshake(let response):
      try container.encode("handshake", forKey: .kind)
      try response.encode(to: encoder)
    case .pong(let requestId):
      try container.encode("pong", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
    case .accepted(let cancellationId):
      try container.encode("accepted", forKey: .kind)
      try container.encode(cancellationId, forKey: .cancellationId)
    case .subscribed(let requestId, let subscriptionId, let nextSequence):
      try container.encode("subscribed", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
      try container.encode(subscriptionId, forKey: .subscriptionId)
      try container.encode(nextSequence, forKey: .nextSequence)
    case .unsubscribed(let requestId, let subscriptionId):
      try container.encode("unsubscribed", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
      try container.encode(subscriptionId, forKey: .subscriptionId)
    case .event(let subscriptionId, let sequence, let event):
      try container.encode("event", forKey: .kind)
      try container.encode(subscriptionId, forKey: .subscriptionId)
      try container.encode(sequence, forKey: .sequence)
      try container.encode(event, forKey: .event)
    case .gap(let subscriptionId, let fromSequence, let toSequence):
      try container.encode("gap", forKey: .kind)
      try container.encode(subscriptionId, forKey: .subscriptionId)
      try container.encode(fromSequence, forKey: .fromSequence)
      try container.encode(toSequence, forKey: .toSequence)
    case .chatResult(let requestId, let result):
      try container.encode("chatResult", forKey: .kind)
      try container.encode(requestId, forKey: .requestId)
      try container.encode(result.kind, forKey: .resultKind)
      try result.encode(to: container.superEncoder(forKey: .result))
    case .error(let code, let message):
      try container.encode("error", forKey: .kind)
      try container.encode(code, forKey: .code)
      try container.encode(message, forKey: .message)
    }
  }
}

public enum FrameError: Error, Equatable {
  case tooLarge
  case truncated
}

public enum FrameCodec {
  public static func encode<T: Encodable>(_ value: T) throws -> Data {
    let payload = try JSONEncoder().encode(value)
    guard payload.count <= HostProtocol.maxFrameBytes else { throw FrameError.tooLarge }
    var length = UInt32(payload.count).bigEndian
    var frame = Data(bytes: &length, count: 4)
    frame.append(payload)
    return frame
  }

  public static func decode<T: Decodable>(_ type: T.Type, from frame: Data) throws -> T {
    guard frame.count >= 4 else { throw FrameError.truncated }
    let length = frame.prefix(4).reduce(0) { ($0 << 8) | Int($1) }
    guard length <= HostProtocol.maxFrameBytes else { throw FrameError.tooLarge }
    guard frame.count == 4 + length else { throw FrameError.truncated }
    return try JSONDecoder().decode(type, from: frame.dropFirst(4))
  }
}
