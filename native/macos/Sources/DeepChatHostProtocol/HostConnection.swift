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
    let frame = try FrameCodec.encode(request)
    return try withIO {
      if let timeout { try setTimeout(timeout) }
      defer { if timeout != nil { try? setTimeout(nil) } }
      do {
        try writeAll(frame)
        var bytesRead = 0
        return try readResponse(bytesRead: &bytesRead)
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
    if let timeout, !timeout.isFinite || timeout <= 0 { throw HostConnectionError.timedOut }
    return try withIO {
      let deadline = timeout.map { ProcessInfo.processInfo.systemUptime + $0 }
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

  private func setTimeout(_ timeout: TimeInterval?) throws {
    var value = timeval()
    if let timeout {
      guard timeout.isFinite, timeout > 0 else { throw HostConnectionError.timedOut }
      let bounded = min(timeout, Double(Int32.max))
      let seconds = Int(bounded.rounded(.down))
      let micros = Int32(((bounded - Double(seconds)) * 1_000_000).rounded(.up))
      value.tv_sec = seconds + Int(micros / 1_000_000)
      value.tv_usec = micros % 1_000_000
    }
    let length = socklen_t(MemoryLayout<timeval>.size)
    guard setsockopt(descriptor, SOL_SOCKET, SO_RCVTIMEO, &value, length) == 0,
      setsockopt(descriptor, SOL_SOCKET, SO_SNDTIMEO, &value, length) == 0
    else { throw HostConnectionError.socket(errno) }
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

  private func readExactly(_ count: Int, bytesRead: inout Int, deadline: TimeInterval?) throws -> Data {
    var data = Data(count: count)
    var offset = 0
    while offset < count {
      if let deadline {
        let remaining = deadline - ProcessInfo.processInfo.systemUptime
        guard remaining > 0 else { throw HostConnectionError.timedOut }
        var entry = pollfd(fd: descriptor, events: Int16(POLLIN), revents: 0)
        let ready = Darwin.poll(&entry, 1, Self.pollMilliseconds(remaining))
        if ready == 0 { continue }
        if ready < 0 {
          if errno == EINTR { continue }
          throw HostConnectionError.socket(errno)
        }
      }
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
      bytesRead += received
    }
    return data
  }
}
