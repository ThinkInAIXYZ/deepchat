import Foundation

#if canImport(Darwin)
  import Darwin
#endif

public enum HostConnectionError: Error, Equatable {
  case pathTooLong
  case socket(Int32)
  case closed
}

/// Blocking Unix socket client for the desktop host protocol.
public final class HostConnection {
  private let descriptor: Int32

  public init(socketPath: String) throws {
    let descriptor = socket(AF_UNIX, SOCK_STREAM, 0)
    guard descriptor >= 0 else { throw HostConnectionError.socket(errno) }
    // Report writes to a closed peer as EPIPE instead of terminating the app with SIGPIPE.
    var noSigPipe: Int32 = 1
    setsockopt(
      descriptor, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe, socklen_t(MemoryLayout<Int32>.size))
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    let capacity = MemoryLayout.size(ofValue: address.sun_path)
    let bytes = Array(socketPath.utf8)
    guard bytes.count < capacity else {
      close(descriptor)
      throw HostConnectionError.pathTooLong
    }
    withUnsafeMutableBytes(of: &address.sun_path) { buffer in
      buffer.copyBytes(from: bytes)
      buffer[bytes.count] = 0
    }
    let result = withUnsafePointer(to: &address) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        connect(descriptor, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    guard result == 0 else {
      let code = errno
      close(descriptor)
      throw HostConnectionError.socket(code)
    }
    self.descriptor = descriptor
  }

  deinit { close(descriptor) }

  public func send(_ request: HostRequest) throws -> HostResponse {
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
        let written = write(descriptor, buffer.baseAddress! + offset, buffer.count - offset)
        if written < 0 {
          if errno == EINTR { continue }
          if errno == EPIPE { throw HostConnectionError.closed }
          throw HostConnectionError.socket(errno)
        }
        offset += written
      }
    }
  }

  private func readExactly(_ count: Int) throws -> Data {
    var data = Data(count: count)
    var offset = 0
    while offset < count {
      let received = data.withUnsafeMutableBytes { buffer in
        read(descriptor, buffer.baseAddress! + offset, count - offset)
      }
      if received == 0 { throw HostConnectionError.closed }
      if received < 0 {
        if errno == EINTR { continue }
        if errno == ECONNRESET { throw HostConnectionError.closed }
        throw HostConnectionError.socket(errno)
      }
      offset += received
    }
    return data
  }
}
