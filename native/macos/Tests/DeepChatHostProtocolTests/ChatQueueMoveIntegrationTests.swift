import Foundation
import Testing

@testable import DeepChatHostProtocol

private let queueMoveHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: queueMoveHostPath != nil))
func movesHeldQueueInOrderAndRecoversLocalReceipt() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-move-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let launcher = HostLauncher(binaryPath: try #require(queueMoveHostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Queue move fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture", contextWindow: 32_768))
  let session = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  let hold = "Hold the queue open"
  try client.submit(sessionId: session.id, text: hold)
  let running = try awaitHistory(client, sessionId: session.id, after: 0) {
    $0.isRunning && $0.liveText == "Hello from the fixture"
  }
  let texts = ["Preserve the prefix", "Second on arrival", "Third on arrival", "Stay at the end"]
  for text in texts { try client.queueText(sessionId: session.id, text: text) }
  let parked = try awaitHistory(client, sessionId: session.id, after: running.through) {
    $0.queueMoveTurnId != nil && $0.queuedInputs?.map(\.text) == texts
  }
  let original = try #require(parked.queuedInputs)
  let turn = try #require(parked.queueMoveTurnId)
  let expected = Array(original.dropFirst().map(\.id))
  let order = [expected[1], expected[0], expected[2]]
  let movedTexts = [texts[0], texts[2], texts[1], texts[3]]
  let operation = UUID()
  let rejected = UUID()
  #expect(try client.moveQueuedText(sessionId: session.id, turnId: UUID().uuidString.lowercased(),
    expectedSuffix: expected, order: order, operationID: rejected, generation: 0) == .conflicted)
  #expect(try client.queuedMoveStatus(sessionId: session.id, turnId: turn,
    expectedSuffix: expected, order: order, operationID: rejected, generation: 0) == .unknown)
  let action = ChatAction.moveQueuedText(sessionId: session.id,
    move: try ChatQueueMove(turnId: turn, expectedSuffix: expected, order: order))
  do {
    let peer = try RawDesktopPeer(launcher, capabilities: ["chat", "chat_generation", "chat_queue_reorder"])
    try peer.send(.chat(requestId: UUID().uuidString.lowercased(), action: action, generation: 1))
    let response = try JSONDecoder().decode(HostResponse.self, from: peer.receive())
    guard case .error = response else { throw HostLauncherError("Host accepted a stale queue generation") }
    // The client can lose the connection after writing the mutation, before reading its receipt.
    try peer.send(.chat(requestId: operation.uuidString.lowercased(), action: action, generation: 0))
    try peer.close()
  }
  let moved = try awaitHistory(client, sessionId: session.id, after: parked.through) {
    $0.queuedInputs?.map(\.text) == movedTexts
  }
  let current = try #require(moved.queuedInputs)
  #expect(current[0].id == original[0].id && current[0].sequence == original[0].sequence)
  #expect(Set(current.dropFirst().map(\.id)).isDisjoint(with: expected))
  #expect(try client.moveQueuedText(sessionId: session.id, turnId: turn,
    expectedSuffix: expected, order: order, operationID: UUID(), generation: 0) == .conflicted)
  // Reuse the operation ID for a different (otherwise valid) swap on the new queue.
  let revisedTail = Array(current.suffix(2).map(\.id))
  #expect(try client.moveQueuedText(sessionId: session.id, turnId: turn, expectedSuffix: revisedTail,
    order: Array(revisedTail.reversed()), operationID: operation, generation: 0) == .conflicted)
  #expect(try client.queuedMoveStatus(sessionId: session.id, turnId: turn, expectedSuffix: expected,
    order: Array(expected.reversed()), operationID: operation, generation: 0) == .unknown)

  var cursor = moved.through
  for item in current {
    fixture.finishFirstReply()
    let consumed = try awaitHistory(client, sessionId: session.id, after: cursor) { page in
      page.isRunning && page.liveText == "Hello from the fixture"
        && page.messages.contains { $0.role == "user" && $0.id == item.id }
    }
    #expect(consumed.messages.filter { $0.role == "user" }.map(\.text) == [item.text])
    cursor = consumed.through
  }
  fixture.finishFirstReply()
  let idle = try awaitHistory(client, sessionId: session.id, after: cursor) {
    !$0.isRunning && $0.queuedInputs?.isEmpty == true && $0.messages.contains { $0.role == "assistant" }
  }
  let forkText = "Fork before this new turn"
  try client.submit(sessionId: session.id, text: forkText)
  _ = try awaitHistory(client, sessionId: session.id, after: idle.through) { $0.isRunning && $0.liveText != nil }
  fixture.finishFirstReply()
  let finished = try awaitHistory(client, sessionId: session.id, after: idle.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let target = try #require(finished.messages.first { $0.role == "user" && $0.text == forkText })

  launcher.stop()
  try launcher.start(timeout: 15).close()
  let calls = fixture.modelCallCount
  func status(_ id: String) throws -> ChatQueuedMoveStatus {
    try client.queuedMoveStatus(sessionId: id, turnId: turn, expectedSuffix: expected,
      order: order, operationID: operation, generation: 0)
  }
  #expect(try status(session.id) == .applied)
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: operation, queued: true) == nil)
  let child = try withCurrentFixtureHead(client, sessionId: session.id, after: finished.through) { head in
    try client.forkForResend(sessionId: session.id, messageId: target.id, expectedHead: head).session
  }
  #expect(try status(child.id) == .unknown)
  #expect(try status(session.id) == .applied)
  #expect(fixture.modelCallCount == calls)
  // The fork inherited the reordered conversation, so an unknown receipt here proves origin scoping.
  var page = try client.history(sessionId: child.id)
  var users = page.messages.filter { $0.role == "user" }.map(\.text)
  while page.hasMore {
    let previous = page.through
    page = try client.history(sessionId: child.id, after: previous)
    try #require(page.through > previous)
    users += page.messages.filter { $0.role == "user" }.map(\.text)
  }
  #expect(users == [hold] + movedTexts)
  #expect(!page.isRunning && page.queuedInputs?.isEmpty == true)
}
