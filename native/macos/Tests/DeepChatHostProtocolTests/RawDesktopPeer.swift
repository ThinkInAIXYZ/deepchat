import Darwin
import Foundation
import Testing

@testable import DeepChatHostProtocol

/// Test-only access to frames before projections discard unknown fields, or without reading a reply.
struct RawDesktopPeer {
  private let file: FileHandle

  init(_ launcher: HostLauncher, capabilities: [String]) throws {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    try #require(fd >= 0)
    file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    var timeout = timeval(tv_sec: 5, tv_usec: 0)
    try #require(setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)) == 0)
    var noSigPipe: Int32 = 1
    try #require(setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe,
      socklen_t(MemoryLayout<Int32>.size)) == 0)
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    let path = Array(launcher.socketPath.utf8)
    try #require(path.count < MemoryLayout.size(ofValue: address.sun_path))
    withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: path) }
    let connected = withUnsafePointer(to: &address) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    try #require(connected == 0)
    try send(.handshake(HandshakeRequest(productVersion: "test", nonce: UUID().uuidString,
      capabilityScope: capabilities, token: launcher.token)))
    let response = try receive()
    let handshake = try #require(JSONSerialization.jsonObject(with: response) as? [String: Any])
    try #require(handshake["kind"] as? String == "handshake")
  }

  func send(_ request: HostRequest) throws { try file.write(contentsOf: FrameCodec.encode(request)) }
  func close() throws { try file.close() }

  func receive() throws -> Data {
    let header = try readExactly(4)
    let length = header.reduce(0) { ($0 << 8) | Int($1) }
    try #require(length <= HostProtocol.maxFrameBytes)
    return try readExactly(length)
  }

  private func readExactly(_ count: Int) throws -> Data {
    var data = Data()
    while data.count < count {
      let part = try #require(try file.read(upToCount: count - data.count))
      try #require(!part.isEmpty)
      data.append(part)
    }
    return data
  }
}
