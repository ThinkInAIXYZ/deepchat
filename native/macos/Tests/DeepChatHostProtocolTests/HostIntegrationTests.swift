import Foundation
import Testing

@testable import DeepChatHostProtocol

private struct RunningHost {
  let process: Process
  let stdin: Pipe
  let socketPath: String
  let token: String

  static func start(binary: String) throws -> RunningHost {
    let socketPath = "/tmp/dc-\(UUID().uuidString.prefix(8)).sock"
    let token = HostToken.generate()
    let process = Process()
    let stdin = Pipe()
    process.executableURL = URL(fileURLWithPath: binary)
    process.arguments = ["desktop-server", "--socket", socketPath]
    process.standardInput = stdin
    try process.run()
    stdin.fileHandleForWriting.write(Data("\(token)\n".utf8))
    return RunningHost(process: process, stdin: stdin, socketPath: socketPath, token: token)
  }

  func connect() throws -> HostConnection {
    var lastError: Error = HostConnectionError.closed
    // A debug host binary is large; allow a few seconds for it to bind.
    for _ in 0..<250 {
      do {
        return try HostConnection(socketPath: socketPath)
      } catch {
        lastError = error
        usleep(20_000)
      }
    }
    throw lastError
  }

  func handshake(token: String? = nil, version: UInt16 = HostProtocol.version) -> HostRequest {
    .handshake(
      HandshakeRequest(
        protocolVersion: version, productVersion: "test", nonce: "n1",
        capabilityScope: ["ping"], token: token ?? self.token))
  }

  func stop() -> Int32 {
    try? stdin.fileHandleForWriting.close()
    process.waitUntilExit()
    return process.terminationStatus
  }
}

private let hostBinary = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

/// Runs only when DEEPCHAT_DIM_HOST points at a built deepchat-dim-host binary.
@Test(.enabled(if: hostBinary != nil))
func handshakesWithRustHost() throws {
  let host = try RunningHost.start(binary: hostBinary!)
  var stopped = false
  defer { if !stopped { _ = host.stop() } }

  let connection = try host.connect()
  let response = try connection.send(host.handshake())
  guard case .handshake(let handshake) = response else {
    Issue.record("unexpected response \(response)")
    return
  }
  #expect(handshake.nonce == "n1")
  #expect(handshake.protocolVersion == HostProtocol.version)
  #expect(try connection.send(.ping(requestId: "r1")) == .pong(requestId: "r1"))

  #expect(
    try host.connect().send(host.handshake(version: 99))
      == .error(code: .unsupportedVersion, message: "Unsupported desktop protocol version"))

  stopped = true
  #expect(host.stop() == 0)
  #expect(!FileManager.default.fileExists(atPath: host.socketPath))
}

@Test(.enabled(if: hostBinary != nil))
func rejectsWrongTokenAndUnauthenticatedRequests() throws {
  let host = try RunningHost.start(binary: hostBinary!)
  defer { _ = host.stop() }
  let unauthorized = HostResponse.error(
    code: .unauthorized, message: "Desktop host authentication failed")

  let wrongToken = String(repeating: "0", count: 64)
  let rejected = try host.connect()
  #expect(try rejected.send(host.handshake(token: wrongToken)) == unauthorized)
  // The host closes the connection after an authentication failure.
  #expect(throws: HostConnectionError.closed) { try rejected.send(.ping(requestId: "r")) }

  #expect(try host.connect().send(.ping(requestId: "r")) == unauthorized)
}
