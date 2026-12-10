import Foundation

public enum HostProtocol {
  public static let version: UInt16 = 1
  public static let maxFrameBytes = 16 * 1024 * 1024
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
}

public enum HostErrorCode: String, Codable, Sendable {
  case invalidFrame = "invalid_frame"
  case invalidRequest = "invalid_request"
  case unsupportedVersion = "unsupported_version"
  case unauthorized
}

public enum HostRequest: Equatable, Sendable {
  case handshake(HandshakeRequest)
  case ping(requestId: String)
  case cancel(cancellationId: String)
}

public enum HostResponse: Equatable, Sendable {
  case handshake(HandshakeResponse)
  case pong(requestId: String)
  case accepted(cancellationId: String)
  case error(code: HostErrorCode, message: String)
}

extension HostRequest: Codable {
  private enum CodingKeys: String, CodingKey {
    case kind, requestId, cancellationId
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    switch try container.decode(String.self, forKey: .kind) {
    case "handshake": self = .handshake(try HandshakeRequest(from: decoder))
    case "ping": self = .ping(requestId: try container.decode(String.self, forKey: .requestId))
    case "cancel":
      self = .cancel(cancellationId: try container.decode(String.self, forKey: .cancellationId))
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
    }
  }
}

extension HostResponse: Codable {
  private enum CodingKeys: String, CodingKey {
    case kind, requestId, cancellationId, code, message
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    switch try container.decode(String.self, forKey: .kind) {
    case "handshake": self = .handshake(try HandshakeResponse(from: decoder))
    case "pong": self = .pong(requestId: try container.decode(String.self, forKey: .requestId))
    case "accepted":
      self = .accepted(cancellationId: try container.decode(String.self, forKey: .cancellationId))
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
