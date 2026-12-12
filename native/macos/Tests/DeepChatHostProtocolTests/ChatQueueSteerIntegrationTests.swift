import Foundation
import Testing

@testable import DeepChatHostProtocol

private let queueSteerHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: queueSteerHostPath != nil))
func steersOneHeldInputWithinItsTurnAndRecoversTheReceipt() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-steer-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let launcher = HostLauncher(binaryPath: try #require(queueSteerHostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Queue steer fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture", contextWindow: 32_768))
  let session = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  let original = "Keep the target turn open"
  let later = "Wait until the next turn"
  let now = "Steer into the current request"
  try client.submit(sessionId: session.id, text: original)
  let running = try awaitHistory(client, sessionId: session.id, after: 0) {
    $0.isRunning && $0.liveText == "Hello from the fixture"
  }
  for text in [later, now] { try client.queueText(sessionId: session.id, text: text) }
  let parked = try awaitHistory(client, sessionId: session.id, after: running.through) { page in
    page.queueSteerTurnId != nil && page.queuedInputs?.filter { $0.isSteerable == true }.map(\.text) == [later, now]
  }
  let turn = try #require(parked.queueSteerTurnId)
  let first = try #require(parked.queuedInputs?.first)
  let second = try #require(parked.queuedInputs?.last)
  let operation = UUID()
  let rejected = UUID()
  let wrongTurn = UUID().uuidString.lowercased()
  #expect(try client.steerQueuedText(sessionId: session.id, turnId: wrongTurn, inputId: second.id,
    operationID: rejected, generation: 0) == .conflicted)
  #expect(try client.queuedSteerStatus(sessionId: session.id, turnId: turn, inputId: second.id,
    operationID: rejected, generation: 0) == .unknown)

  let target = try ChatQueueSteer(turnId: turn, inputId: second.id)
  let action = ChatAction.steerQueuedText(sessionId: session.id, target: target)
  let callsBefore = fixture.modelCallCount
  do {
    let peer = try RawDesktopPeer(launcher, capabilities: ["chat", "chat_generation", "chat_queue_steer"])
    try peer.send(.chat(requestId: UUID().uuidString.lowercased(), action: action, generation: 1))
    let response = try JSONDecoder().decode(HostResponse.self, from: peer.receive())
    guard case .error = response else { throw HostLauncherError("Host accepted a stale generation") }
    try peer.send(.chat(requestId: operation.uuidString.lowercased(), action: action, generation: 0))
    try peer.close()  // Lose the acknowledgement. Do not resubmit.
  }
  // The fixture has already streamed visible output, so Loop finishes the current
  // model step before consuming the steer. Admission alone must not render it.
  let admitted = try awaitHistory(client, sessionId: session.id, after: parked.through) { page in
    page.queueSteerTurnId == turn && page.queuedInputs?.last?.isRemovable == false
  }
  #expect(admitted.messages.allSatisfy { $0.id != second.id })
  #expect(try client.queuedSteerStatus(sessionId: session.id, turnId: turn, inputId: second.id,
    operationID: operation, generation: 0) == .accepted)
  fixture.finishFirstReply()
  let consumed = try awaitHistory(client, sessionId: session.id, after: admitted.through) { page in
    page.queueSteerTurnId == turn && page.liveText == "Hello from the fixture"
      && fixture.modelCallCount > callsBefore && page.messages.contains { $0.id == second.id && $0.role == "user" }
  }
  #expect(consumed.messages.filter { $0.role == "user" }.map(\.text) == [now])
  #expect(consumed.queuedInputs?.map(\.id) == [first.id])
  #expect(consumed.queuedInputs?.first?.sequence == first.sequence)
  #expect(try client.steerQueuedText(sessionId: session.id, turnId: turn, inputId: first.id,
    operationID: operation, generation: 0) == .conflicted)
  #expect(try client.queuedSteerStatus(sessionId: session.id, turnId: wrongTurn, inputId: second.id,
    operationID: operation, generation: 0) == .unknown)
  #expect(try client.queuedSteerStatus(sessionId: session.id, turnId: turn, inputId: first.id,
    operationID: operation, generation: 0) == .unknown)

  fixture.finishFirstReply()
  let drained = try awaitHistory(client, sessionId: session.id, after: consumed.through) { page in
    page.isRunning && page.liveText == "Hello from the fixture" && page.messages.contains { $0.id == first.id }
  }
  let parkedLater = "Keep this input held for the replacement turn"
  try client.queueText(sessionId: session.id, text: parkedLater)
  let next = try awaitHistory(client, sessionId: session.id, after: drained.through) {
    $0.queueSteerTurnId != nil && $0.queuedInputs?.first?.text == parkedLater
  }
  let nextId = try #require(next.queuedInputs?.first?.id)
  try #require(next.queueSteerTurnId != turn)
  #expect(try client.steerQueuedText(sessionId: session.id, turnId: turn, inputId: nextId,
    operationID: UUID(), generation: 0) == .conflicted)
  try client.removeQueuedInput(sessionId: session.id, inputId: nextId)
  fixture.finishFirstReply()
  let idle = try awaitHistory(client, sessionId: session.id, after: next.through) {
    !$0.isRunning && $0.queuedInputs?.isEmpty == true
  }
  let forkText = "Fork before this later message"
  try client.submit(sessionId: session.id, text: forkText)
  let forkTurn = try awaitHistory(client, sessionId: session.id, after: idle.through) { page in
    page.isRunning && page.liveText == "Hello from the fixture" && page.messages.contains { $0.text == forkText }
  }
  let forkInput = try #require(forkTurn.messages.first { $0.role == "user" && $0.text == forkText })
  fixture.finishFirstReply()
  let finished = try awaitHistory(client, sessionId: session.id, after: forkTurn.through) {
    !$0.isRunning && $0.queuedInputs?.isEmpty == true && $0.messages.contains { $0.role == "assistant" }
  }

  launcher.stop()
  try launcher.start(timeout: 15).close()
  let calls = fixture.modelCallCount
  func status(_ id: String) throws -> ChatQueuedSteerStatus {
    try client.queuedSteerStatus(sessionId: id, turnId: turn, inputId: second.id,
      operationID: operation, generation: 0)
  }
  #expect(try status(session.id) == .accepted)
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  let child = try withCurrentFixtureHead(client, sessionId: session.id, after: finished.through) { head in
    try client.forkForResend(sessionId: session.id, messageId: forkInput.id, expectedHead: head).session
  }
  #expect(try status(child.id) == .unknown)
  #expect(try status(session.id) == .accepted)
  #expect(fixture.modelCallCount == calls)
  var page = try client.history(sessionId: child.id)
  var users = page.messages.filter { $0.role == "user" }.map(\.text)
  while page.hasMore {
    let cursor = page.through
    page = try client.history(sessionId: child.id, after: cursor)
    try #require(page.through > cursor)
    users += page.messages.filter { $0.role == "user" }.map(\.text)
  }
  #expect(users == [original, now, later])
}
