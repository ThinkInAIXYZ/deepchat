import Foundation
import Testing

@testable import DeepChatHostProtocol

/// Runs only when DEEPCHAT_DIM_HOST points at a built deepchat-dim-host binary.
@Test(.enabled(if: ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"] != nil))
func handshakesWithRustHost() throws {
  let binary = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]!
  let socketPath = "/tmp/dc-\(UUID().uuidString.prefix(8)).sock"
  let process = Process()
  let stdin = Pipe()
  process.executableURL = URL(fileURLWithPath: binary)
  process.arguments = ["desktop-server", "--socket", socketPath]
  process.standardInput = stdin
  try process.run()
  defer {
    try? stdin.fileHandleForWriting.close()
    process.waitUntilExit()
  }

  var connection: HostConnection?
  var lastError: Error?
  for _ in 0..<100 where connection == nil {
    do {
      connection = try HostConnection(socketPath: socketPath)
    } catch {
      lastError = error
      usleep(20_000)
    }
  }
  guard let host = connection else {
    Issue.record("connect failed: \(String(describing: lastError)), running=\(process.isRunning)")
    return
  }
  let response = try host.send(
    .handshake(HandshakeRequest(productVersion: "test", nonce: "n1", capabilityScope: ["ping"])))
  guard case .handshake(let handshake) = response else {
    Issue.record("unexpected response \(response)")
    return
  }
  #expect(handshake.nonce == "n1")
  #expect(handshake.protocolVersion == HostProtocol.version)
  #expect(try host.send(.ping(requestId: "r1")) == .pong(requestId: "r1"))
  #expect(
    try host.send(
      .handshake(HandshakeRequest(protocolVersion: 99, productVersion: "t", nonce: "n", capabilityScope: [])))
      == .error(code: .unsupportedVersion, message: "Unsupported desktop protocol version"))

  try stdin.fileHandleForWriting.close()
  process.waitUntilExit()
  #expect(process.terminationStatus == 0)
  #expect(!FileManager.default.fileExists(atPath: socketPath))
}
