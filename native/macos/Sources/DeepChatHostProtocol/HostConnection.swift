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
public final class HostConnection: @unchecked Sendable {
  private let descriptor: Int32
  private let ioLock = NSLock()
  private let stateLock = NSLock()
  private var closed = false
  private var activeIO = false

  public init(socketPath: String, connectTimeout: TimeInterval? = nil) throws {
    let descriptor = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
    guard descriptor >= 0 else { throw HostConnectionError.socket(errno) }
    do {
      guard fcntl(descriptor, F_SETFD, FD_CLOEXEC) == 0 else {
        throw HostConnectionError.socket(errno)
      }
      try Self.connect(descriptor, socketPath: socketPath, timeout: connectTimeout)
      let flags = fcntl(descriptor, F_GETFL, 0)
      guard flags >= 0, fcntl(descriptor, F_SETFL, flags | O_NONBLOCK) == 0 else {
        throw HostConnectionError.socket(errno)
      }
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
    stateLock.lock()
    defer { stateLock.unlock() }
    guard !closed else { return }
    closed = true
    if activeIO {
      // Wake a blocked read/write; defer close until it has finished using the fd.
      _ = Darwin.shutdown(descriptor, SHUT_RDWR)
    } else {
      _ = Darwin.close(descriptor)
    }
  }

  public func send(_ request: HostRequest, timeout: TimeInterval? = nil) throws -> HostResponse {
    let deadline = try Self.deadline(after: timeout)
    let frame = try FrameCodec.encode(request)
    return try withIO {
      do {
        try writeAll(frame, deadline: deadline)
        var bytesRead = 0
        return try readResponse(bytesRead: &bytesRead, deadline: deadline)
      } catch {
        // Even a timeout before reading the reply may leave a late reply in the stream.
        close()
        throw error
      }
    }
  }

  /// Reads one unsolicited frame. An idle timeout leaves the connection usable;
  /// failure after reading any part of a frame closes it rather than losing framing.
  func receive(timeout: TimeInterval?) throws -> HostResponse {
    let deadline = try Self.deadline(after: timeout)
    return try withIO {
      var bytesRead = 0
      do {
        return try readResponse(bytesRead: &bytesRead, deadline: deadline)
      } catch {
        if bytesRead != 0 || (error as? HostConnectionError) != .timedOut { close() }
        throw error
      }
    }
  }

  private func withIO<T>(_ operation: () throws -> T) throws -> T {
    ioLock.lock()
    defer { ioLock.unlock() }
    stateLock.lock()
    guard !closed else {
      stateLock.unlock()
      throw HostConnectionError.closed
    }
    activeIO = true
    stateLock.unlock()
    defer {
      stateLock.lock()
      activeIO = false
      if closed { _ = Darwin.close(descriptor) }
      stateLock.unlock()
    }
    return try operation()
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
    let pollResult = Darwin.poll(&pollDescriptor, 1, pollMilliseconds(timeout))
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

  private static func deadline(after timeout: TimeInterval?) throws -> TimeInterval? {
    guard let timeout else { return nil }
    guard timeout.isFinite, timeout > 0 else { throw HostConnectionError.timedOut }
    return ProcessInfo.processInfo.systemUptime + timeout
  }

  private func waitForIO(_ events: Int16, deadline: TimeInterval?) throws {
    while true {
      let milliseconds: Int32
      if let deadline {
        let remaining = deadline - ProcessInfo.processInfo.systemUptime
        guard remaining > 0 else { throw HostConnectionError.timedOut }
        milliseconds = Self.pollMilliseconds(remaining)
      } else {
        milliseconds = -1
      }
      var entry = pollfd(fd: descriptor, events: events, revents: 0)
      let ready = Darwin.poll(&entry, 1, milliseconds)
      if ready == 0 { continue }
      if ready < 0 {
        if errno == EINTR { continue }
        throw HostConnectionError.socket(errno)
      }
      return
    }
  }

  private static func pollMilliseconds(_ timeout: TimeInterval) -> Int32 {
    Int32(min(Double(Int32.max), max(1, (timeout * 1_000).rounded(.up))))
  }

  private func readResponse(bytesRead: inout Int, deadline: TimeInterval? = nil) throws -> HostResponse {
    let header = try readExactly(4, bytesRead: &bytesRead, deadline: deadline)
    let length = header.reduce(0) { ($0 << 8) | Int($1) }
    guard length <= HostProtocol.maxFrameBytes else { throw FrameError.tooLarge }
    let body = try readExactly(length, bytesRead: &bytesRead, deadline: deadline)
    return try FrameCodec.decode(HostResponse.self, from: header + body)
  }

  private func writeAll(_ data: Data, deadline: TimeInterval?) throws {
    try data.withUnsafeBytes { buffer in
      var offset = 0
      while offset < buffer.count {
        try waitForIO(Int16(POLLOUT), deadline: deadline)
        let written = Darwin.write(descriptor, buffer.baseAddress! + offset, buffer.count - offset)
        if written < 0 {
          if errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK { continue }
          if errno == EPIPE || errno == ECONNRESET { throw HostConnectionError.closed }
          throw HostConnectionError.socket(errno)
        }
        if written == 0 { throw HostConnectionError.closed }
        offset += written
      }
    }
  }

  private func readExactly(_ count: Int, bytesRead: inout Int, deadline: TimeInterval?) throws -> Data {
    var data = Data(count: count)
    var offset = 0
    while offset < count {
      try waitForIO(Int16(POLLIN), deadline: deadline)
      let received = data.withUnsafeMutableBytes { buffer in
        Darwin.read(descriptor, buffer.baseAddress! + offset, count - offset)
      }
      if received == 0 { throw HostConnectionError.closed }
      if received < 0 {
        if errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK { continue }
        if errno == ECONNRESET { throw HostConnectionError.closed }
        throw HostConnectionError.socket(errno)
      }
      offset += received
      bytesRead += received
    }
    return data
  }
}
