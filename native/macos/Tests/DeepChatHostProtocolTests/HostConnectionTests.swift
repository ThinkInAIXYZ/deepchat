import Foundation
import Testing

#if canImport(Darwin)
  import Darwin
#endif

@testable import DeepChatHostProtocol

private final class SilentUnixServer {
  let descriptor: Int32
  let path: String

  init(path: String) throws {
    self.path = path
    descriptor = socket(AF_UNIX, SOCK_STREAM, 0)
    guard descriptor >= 0 else { throw HostConnectionError.socket(errno) }
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    guard bytes.count < MemoryLayout.size(ofValue: address.sun_path) else {
      close(descriptor)
      throw HostConnectionError.pathTooLong
    }
    withUnsafeMutableBytes(of: &address.sun_path) { buffer in
      buffer.copyBytes(from: bytes)
      buffer[bytes.count] = 0
    }
    let result = withUnsafePointer(to: &address) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        bind(descriptor, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    guard result == 0, listen(descriptor, 1) == 0 else {
      let code = errno
      close(descriptor)
      throw HostConnectionError.socket(code)
    }
  }

  func acceptConnection() throws -> FileHandle {
    let peer = accept(descriptor, nil, nil)
    guard peer >= 0 else { throw HostConnectionError.socket(errno) }
    return FileHandle(fileDescriptor: peer, closeOnDealloc: true)
  }

  deinit {
    close(descriptor)
    try? FileManager.default.removeItem(atPath: path)
  }
}

@Test func timesOutWhenConnectedHostDoesNotRespond() throws {
  let path = "/tmp/dc-silent-\(UUID().uuidString.prefix(8)).sock"
  let server = try SilentUnixServer(path: path)
  defer { _ = server }
  let connection = try HostConnection(socketPath: path, connectTimeout: 1)
  #expect(throws: HostConnectionError.timedOut) {
    try connection.send(.ping(requestId: "timeout"), timeout: 0.05)
  }
  #expect(throws: HostConnectionError.closed) {
    try connection.send(.ping(requestId: "cannot-read-stale-reply"), timeout: 1)
  }
}

@Test func fragmentProgressDoesNotExtendRequestDeadline() throws {
  let path = "/tmp/dc-deadline-\(UUID().uuidString.prefix(8)).sock"
  let server = try SilentUnixServer(path: path)
  let connection = try HostConnection(socketPath: path, connectTimeout: 1)
  let peer = try server.acceptConnection()
  defer { try? peer.close() }
  _ = fcntl(peer.fileDescriptor, F_SETNOSIGPIPE, 1)
  let response = try FrameCodec.encode(HostResponse.pong(requestId: "drip"))
  // Each fragment arrives within the per-read interval, but the complete
  // response cannot arrive within the overall deadline.
  DispatchQueue.global().async {
    for byte in response.prefix(12) {
      guard (try? peer.write(contentsOf: Data([byte]))) != nil else { return }
      Thread.sleep(forTimeInterval: 0.02)
    }
    try? peer.write(contentsOf: response.dropFirst(12))
  }
  #expect(throws: HostConnectionError.timedOut) {
    try connection.send(.ping(requestId: "drip"), timeout: 0.15)
  }
  #expect(throws: HostConnectionError.closed) {
    try connection.send(.ping(requestId: "late"), timeout: 1)
  }
}

@Test func subscriptionChecksSequenceAndAllowsIdleTimeout() throws {
  let path = "/tmp/dc-events-\(UUID().uuidString.prefix(8)).sock"
  let server = try SilentUnixServer(path: path)
  let connection = try HostConnection(socketPath: path, connectTimeout: 1)
  let peer = try server.acceptConnection()
  let stream = HostEventSubscription(id: "sub", nextSequence: 42, connection: connection)

  #expect(throws: HostConnectionError.timedOut) { try stream.next(timeout: 0.05) }
  try peer.write(contentsOf: FrameCodec.encode(
    HostResponse.event(subscriptionId: "sub", sequence: 42, event: .string("posted"))))
  try peer.write(contentsOf: FrameCodec.encode(
    HostResponse.gap(subscriptionId: "sub", fromSequence: 43, toSequence: 47)))
  #expect(try stream.next(timeout: 1) == .event(sequence: 42, payload: .string("posted")))
  #expect(try stream.next(timeout: 1) == .gap(fromSequence: 43, toSequence: 47))
  try peer.write(contentsOf: FrameCodec.encode(
    HostResponse.event(subscriptionId: "sub", sequence: 48, event: .null)))
  #expect(try stream.next(timeout: 1) == .event(sequence: 48, payload: .null))

  try peer.write(contentsOf: FrameCodec.encode(
    HostResponse.event(subscriptionId: "sub", sequence: 50, event: .null)))
  #expect(throws: HostSubscriptionError.unexpectedFrame) { try stream.next(timeout: 1) }
  #expect(throws: HostConnectionError.closed) { try stream.next(timeout: 1) }
}

@Test func partialEventFrameTimeoutClosesSubscription() throws {
  let path = "/tmp/dc-partial-\(UUID().uuidString.prefix(8)).sock"
  let server = try SilentUnixServer(path: path)
  let connection = try HostConnection(socketPath: path, connectTimeout: 1)
  let peer = try server.acceptConnection()
  let stream = HostEventSubscription(id: "sub", nextSequence: 1, connection: connection)
  let frame = try FrameCodec.encode(
    HostResponse.event(subscriptionId: "sub", sequence: 1, event: .null))
  try peer.write(contentsOf: frame.prefix(5))

  #expect(throws: HostConnectionError.timedOut) { try stream.next(timeout: 0.05) }
  #expect(throws: HostConnectionError.closed) { try stream.next(timeout: 1) }
}

@Test func closingSubscriptionWakesReader() throws {
  let path = "/tmp/dc-close-\(UUID().uuidString.prefix(8)).sock"
  let server = try SilentUnixServer(path: path)
  let connection = try HostConnection(socketPath: path, connectTimeout: 1)
  let peer = try server.acceptConnection()
  defer { try? peer.close() }
  let stream = HostEventSubscription(id: "sub", nextSequence: 1, connection: connection)

  // Start the closer on a dedicated thread so a blocked test runner or
  // busy shared queue cannot defer the close until after the read deadline.
  let closerReady = DispatchSemaphore(value: 0)
  let reading = DispatchSemaphore(value: 0)
  Thread.detachNewThread {
    closerReady.signal()
    reading.wait()
    Thread.sleep(forTimeInterval: 0.05)
    stream.close()
  }
  closerReady.wait()
  #expect(throws: HostConnectionError.closed) {
    reading.signal()
    return try stream.next(timeout: 1)
  }
}
