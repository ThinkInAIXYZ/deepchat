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
  #expect(!handshake.capabilities.contains("events.subscribe"))
  #expect(!handshake.capabilities.contains(HostProtocol.chatGenerationCapability))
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

@Test(.enabled(if: hostBinary != nil))
func launcherCanStartAppServerWithEvents() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-runtime-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let runtime = directory.appendingPathComponent("runtime.sock").path
  let launcher = HostLauncher(
    binaryPath: hostBinary!, socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--unix", runtime,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path,
    ])
  defer { launcher.stop() }

  let requests = try launcher.start(timeout: 10)
  let handshake = try launcher.handshake(requests, productVersion: "test", capabilityScope: ["events.subscribe"])
  #expect(handshake.capabilities.contains("events.subscribe"))
  #expect(handshake.capabilities.contains(HostProtocol.chatGenerationCapability))
  #expect(!handshake.capabilities.contains("chat"))
  let denied = try requests.send(.chat(requestId: "list", action: .listSessions))
  guard case .error(code: .invalidRequest, _) = denied else {
    Issue.record("An event subscription connection must reject chat commands")
    return
  }
  // This separate process has the same UID and can connect at the filesystem
  // boundary, but the private runtime must close without reading a hello.
  let foreign = try runtimeFixtureSocket(runtime, readTimeout: 1)
  defer { try? foreign.close() }
  let firstByte = try foreign.read(upToCount: 1)
  #expect(firstByte?.isEmpty != false)

  let fixture = try LocalChatModel()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(
    name: "Subscription fixture", baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let chat = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  let subscription = try launcher.subscribe(sessionId: chat.id, branchId: "main", afterSequence: 0)
  subscription.close()
  let unavailable = HostSubscriptionError.rejected(
    code: .invalidRequest, message: "Desktop conversation unavailable")
  #expect(throws: unavailable) {
    try launcher.subscribe(sessionId: chat.id, branchId: "child", afterSequence: 0)
  }
  #expect(throws: unavailable) {
    try launcher.subscribe(sessionId: UUID().uuidString, branchId: "main", afterSequence: 0)
  }
  #expect(try requests.send(.ping(requestId: "still-open")) == .pong(requestId: "still-open"))
}
