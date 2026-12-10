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
}
