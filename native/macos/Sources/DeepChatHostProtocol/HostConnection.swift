import Foundation

#if canImport(Darwin)
  import Darwin
#endif

public enum HostConnectionError: Error, Equatable {
  case pathTooLong
  case socket(Int32)
  case closed
  case timedOut
}

/// Blocking Unix socket client for the desktop host protocol.
public final class HostConnection {
  private var descriptor: Int32
  private var closed = false
  private let lock = NSLock()

  public init(socketPath: String, connectTimeout: TimeInterval? = nil) throws {
    let descriptor = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
    guard descriptor >= 0 else { throw HostConnectionError.socket(errno) }
    do {
      try Self.connect(descriptor, socketPath: socketPath, timeout: connectTimeout)
      var noSigPipe: Int32 = 1
      guard setsockopt(
        descriptor, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe,
        socklen_t(MemoryLayout<Int32>.size)) == 0
      else { throw HostConnectionError.socket(errno) }
    } catch {
      Darwin.close(descriptor)
      throw error
    }
    self.descriptor = descriptor
  }

  deinit { close() }

  public func close() {
    lock.lock()
    defer { lock.unlock() }
    guard !closed else { return }
    closed = true
    _ = Darwin.shutdown(descriptor, SHUT_RDWR)
    _ = Darwin.close(descriptor)
  }

  public func send(_ request: HostRequest, timeout: TimeInterval? = nil) throws -> HostResponse {
    lock.lock()
    defer { lock.unlock() }
    guard !closed else { throw HostConnectionError.closed }
    if let timeout {
      try setTimeout(timeout)
      defer { try? setTimeout(nil) }
      return try sendWithoutTimeout(request)
    }
    return try sendWithoutTimeout(request)
  }

  private static func connect(
    _ descriptor: Int32, socketPath: String, timeout: TimeInterval?
  ) throws {
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    let capacity = MemoryLayout.size(ofValue: address.sun_path)
    let bytes = Array(socketPath.utf8)
    guard bytes.count < capacity else { throw HostConnectionError.pathTooLong }
    withUnsafeMutableBytes(of: &address.sun_path) { buffer in
      buffer.copyBytes(from: bytes)
      buffer[bytes.count] = 0
    }
    let addressLength = socklen_t(MemoryLayout<sockaddr_un>.size)

    guard let timeout else {
      let result = withUnsafePointer(to: &address) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
          Darwin.connect(descriptor, $0, addressLength)
        }
      }
      guard result == 0 else { throw HostConnectionError.socket(errno) }
      return
    }
    guard timeout.isFinite, timeout > 0 else { throw HostConnectionError.timedOut }
    let flags = Darwin.fcntl(descriptor, F_GETFL, 0)
    guard flags >= 0, Darwin.fcntl(descriptor, F_SETFL, flags | O_NONBLOCK) == 0 else {
      throw HostConnectionError.socket(errno)
    }
    defer { _ = Darwin.fcntl(descriptor, F_SETFL, flags) }
    let result = withUnsafePointer(to: &address) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        Darwin.connect(descriptor, $0, addressLength)
      }
    }
    if result == 0 { return }
    guard errno == EINPROGRESS else { throw HostConnectionError.socket(errno) }

    var pollDescriptor = pollfd(fd: descriptor, events: Int16(POLLOUT), revents: 0)
    let milliseconds = min(
      Int64(Int32.max), max(1, Int64((timeout * 1_000).rounded(.up))))
    let pollResult = Darwin.poll(&pollDescriptor, 1, Int32(milliseconds))
    if pollResult == 0 { throw HostConnectionError.timedOut }
    guard pollResult > 0 else {
      if errno == EINTR { throw HostConnectionError.timedOut }
      throw HostConnectionError.socket(errno)
    }
    var socketError: Int32 = 0
    var socketErrorLength = socklen_t(MemoryLayout<Int32>.size)
    guard getsockopt(
      descriptor, SOL_SOCKET, SO_ERROR, &socketError, &socketErrorLength) == 0
    else { throw HostConnectionError.socket(errno) }
    if socketError != 0 { throw HostConnectionError.socket(socketError) }
    if pollDescriptor.revents & Int16(POLLNVAL) != 0 {
      throw HostConnectionError.closed
    }
  }

  private func setTimeout(_ timeout: TimeInterval?) throws {
    var value = timeval()
    if let timeout {
      guard timeout.isFinite, timeout > 0 else { throw HostConnectionError.timedOut }
      let seconds = Int64(timeout.rounded(.down))
      let micros = Int64(((timeout - Double(seconds)) * 1_000_000).rounded(.up))
      value.tv_sec = Int(seconds)
      value.tv_usec = Int32(min(999_999, micros))
    }
    let length = socklen_t(MemoryLayout<timeval>.size)
    guard setsockopt(descriptor, SOL_SOCKET, SO_RCVTIMEO, &value, length) == 0,
      setsockopt(descriptor, SOL_SOCKET, SO_SNDTIMEO, &value, length) == 0
    else { throw HostConnectionError.socket(errno) }
  }

  private func sendWithoutTimeout(_ request: HostRequest) throws -> HostResponse {
    try writeAll(try FrameCodec.encode(request))
    let header = try readExactly(4)
    let length = header.reduce(0) { ($0 << 8) | Int($1) }
    guard length <= HostProtocol.maxFrameBytes else { throw FrameError.tooLarge }
    return try FrameCodec.decode(HostResponse.self, from: header + readExactly(length))
  }

  private func writeAll(_ data: Data) throws {
    try data.withUnsafeBytes { buffer in
      var offset = 0
      while offset < buffer.count {
        let written = Darwin.write(descriptor, buffer.baseAddress! + offset, buffer.count - offset)
        if written < 0 {
          if errno == EINTR { continue }
          if errno == EPIPE || errno == EAGAIN || errno == EWOULDBLOCK {
            throw errno == EPIPE ? HostConnectionError.closed : HostConnectionError.timedOut
          }
          throw HostConnectionError.socket(errno)
        }
        if written == 0 { throw HostConnectionError.closed }
        offset += written
      }
    }
  }

  private func readExactly(_ count: Int) throws -> Data {
    var data = Data(count: count)
    var offset = 0
    while offset < count {
      let received = data.withUnsafeMutableBytes { buffer in
        Darwin.read(descriptor, buffer.baseAddress! + offset, count - offset)
      }
      if received == 0 { throw HostConnectionError.closed }
      if received < 0 {
        if errno == EINTR { continue }
        if errno == EAGAIN || errno == EWOULDBLOCK { throw HostConnectionError.timedOut }
        if errno == ECONNRESET { throw HostConnectionError.closed }
        throw HostConnectionError.socket(errno)
      }
      offset += received
    }
    return data
  }
}
