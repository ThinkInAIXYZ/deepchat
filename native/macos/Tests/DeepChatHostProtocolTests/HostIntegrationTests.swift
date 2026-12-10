import Foundation
import Testing

@testable import DeepChatHostProtocol

private let hostBinary = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

private func newLauncher() -> HostLauncher {
  HostLauncher(
    binaryPath: hostBinary!,
    socketPath: "/tmp/dc-integration-\(UUID().uuidString.prefix(8)).sock")
}

@Test(.enabled(if: hostBinary != nil))
func handshakesWithRustHost() throws {
  let launcher = newLauncher()
  defer { launcher.stop() }
  let connection = try launcher.start()
  let handshake = try launcher.handshake(connection, productVersion: "test")
  #expect(handshake.nonce.count == 36)
  #expect(handshake.protocolVersion == HostProtocol.version)
  #expect(try connection.send(.ping(requestId: "r1")) == .pong(requestId: "r1"))

  let incompatible = try HostConnection(socketPath: launcher.socketPath)
  let response = try incompatible.send(
    .handshake(
      HandshakeRequest(
        protocolVersion: 99, productVersion: "test", nonce: "n1",
        capabilityScope: ["ping"], token: launcher.token)))
  #expect(
    response
      == .error(code: .unsupportedVersion, message: "Unsupported desktop protocol version"))
}

@Test(.enabled(if: hostBinary != nil))
func rejectsWrongTokenAndUnauthenticatedRequests() throws {
  let launcher = newLauncher()
  defer { launcher.stop() }
  _ = try launcher.start()
  let unauthorized = HostResponse.error(
    code: .unauthorized, message: "Desktop host authentication failed")

  let wrongToken = String(repeating: "0", count: 64)
  let rejected = try HostConnection(socketPath: launcher.socketPath)
  let wrongHandshake = HandshakeRequest(
    productVersion: "test", nonce: "n1", capabilityScope: ["ping"], token: wrongToken)
  #expect(try rejected.send(.handshake(wrongHandshake)) == unauthorized)
  #expect(throws: HostConnectionError.closed) { try rejected.send(.ping(requestId: "r")) }

  let unauthenticated = try HostConnection(socketPath: launcher.socketPath)
  #expect(try unauthenticated.send(.ping(requestId: "r")) == unauthorized)
}
