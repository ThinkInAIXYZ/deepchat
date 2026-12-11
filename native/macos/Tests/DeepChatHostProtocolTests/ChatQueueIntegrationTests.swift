import Foundation
import Testing

@testable import DeepChatHostProtocol

private let hostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: hostPath != nil))
func removesParkedTextWithoutStoppingTheTurn() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-queue-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let socketPath = directory.appendingPathComponent("desktop.sock").path
  let arguments = [
    "--unix", directory.appendingPathComponent("runtime.sock").path,
    "--home", directory.appendingPathComponent("state").path,
    "--product-home", directory.appendingPathComponent("profile").path,
  ]
  let binary = try #require(hostPath)
  let launcher = HostLauncher(binaryPath: binary, socketPath: socketPath, appServerArguments: arguments)
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(
    name: "Queue fixture", baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  let other = try client.createSession(cwd: directory.path, model: model)
  let start = try client.history(sessionId: session.id).through

  try client.submit(sessionId: session.id, text: "Hold the first response")
  _ = try waitForQueueHistory(client, sessionId: session.id, after: start) {
    $0.isRunning && $0.liveText == "Hello from the fixture"
  }
  let discarded = "Force a model error"
  let kept = "Verify native agent prompt"
  try client.queueText(sessionId: session.id, text: discarded)
  let submissionID = UUID()
  do {
    let peer = try RawDesktopPeer(launcher, capabilities: ["chat"])
    try peer.send(.chat(requestId: submissionID.uuidString.lowercased(),
      action: .queueText(sessionId: session.id, text: kept, tracked: true)))
    try peer.close()
  }
  let parked = try waitForQueueHistory(client, sessionId: session.id, after: start) {
    $0.queuedInputs?.count == 2
  }
  let queue = try #require(parked.queuedInputs)
  #expect(parked.queueReceiptsSupported == true)
  #expect(queue.map(\.text) == [discarded, kept])
  let receipt = try #require(try client.submissionReceipt(
    sessionId: session.id, submissionID: submissionID, queued: true))
  #expect(receipt.inputId == queue[1].id)
  #expect(receipt.sequence == queue[1].sequence)
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: submissionID) == nil)
  #expect(try client.submissionReceipt(sessionId: other.id, submissionID: submissionID, queued: true) == nil)
  let capacity = try #require(parked.queueCapacity)
  try #require(capacity == 10)
  #expect(queue.allSatisfy { $0.isRemovable })
  #expect(!parked.messages.contains { $0.text == discarded || $0.text == kept })
  #expect(throws: HostLauncherError.self) {
    try client.removeQueuedInput(sessionId: other.id, inputId: queue[0].id)
  }
  for index in queue.count..<capacity {
    try client.queueText(sessionId: session.id, text: "Extra queued text \(index)")
  }
  let full = try waitForQueueHistory(client, sessionId: session.id, after: parked.through) {
    $0.queuedInputs?.count == capacity
  }
  #expect(full.queueCapacity == capacity)
  try client.queueText(sessionId: session.id, text: kept, submissionID: submissionID)
  #expect(throws: HostLauncherError.self) {
    try client.queueText(sessionId: session.id, text: "Different payload", submissionID: submissionID)
  }
  let rejected = UUID()
  #expect(throws: HostLauncherError.self) {
    try client.queueText(sessionId: session.id, text: "Not admitted", submissionID: rejected)
  }
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: rejected, queued: true) == nil)
  for item in try #require(full.queuedInputs) where item.id != queue[1].id {
    try client.removeQueuedInput(sessionId: session.id, inputId: item.id)
  }
  let remaining = try waitForQueueHistory(client, sessionId: session.id, after: full.through) {
    $0.queuedInputs?.map(\.id) == [queue[1].id]
  }
  #expect(remaining.isRunning && remaining.liveText == "Hello from the fixture")

  fixture.finishFirstReply()
  let next = try waitForQueueHistory(client, sessionId: session.id, after: remaining.through) {
    $0.isRunning && $0.liveText == "Agent prompt missing"
  }
  #expect(next.queuedInputs?.isEmpty == true)
  #expect(next.messages.filter { $0.role == "user" }.map(\.id) == [queue[1].id])
  #expect(next.messages.first { $0.id == queue[1].id }?.canForkForResend == false)
  #expect(next.messages.first?.text == "Hello from the fixture")
  #expect(throws: HostLauncherError.self) {
    try client.removeQueuedInput(sessionId: session.id, inputId: queue[1].id)
  }
  fixture.finishFirstReply()
  _ = try waitForQueueHistory(client, sessionId: session.id, after: next.through) {
    !$0.isRunning && $0.messages.contains { $0.text == "Agent prompt missing" }
  }
  launcher.stop()

  let reopened = HostLauncher(binaryPath: binary, socketPath: socketPath, appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  #expect(try restored.submissionReceipt(sessionId: session.id, submissionID: submissionID, queued: true) == receipt)
  var cursor: UInt64 = 0
  var messages: [ChatMessage] = []
  for _ in 0..<10 {
    let page = try restored.history(sessionId: session.id, after: cursor)
    cursor = page.through
    messages += page.messages
    if !page.hasMore {
      #expect(page.queuedInputs?.isEmpty == true)
      #expect(page.queueCapacity == capacity)
      break
    }
    #expect(page.queuedInputs == nil)
    #expect(page.queueCapacity == nil)
  }
  #expect(messages.filter { $0.role == "user" }.map(\.text) == ["Hold the first response", kept])
  #expect(messages.filter { $0.role == "assistant" }.map(\.text) == ["Hello from the fixture", "Agent prompt missing"])
}

private func waitForQueueHistory(
  _ client: DesktopChatClient, sessionId: String, after: UInt64, until condition: (ChatHistory) -> Bool
) throws -> ChatHistory {
  let deadline = ProcessInfo.processInfo.systemUptime + 8
  var page = try client.history(sessionId: sessionId, after: after)
  while !condition(page) && ProcessInfo.processInfo.systemUptime < deadline {
    Thread.sleep(forTimeInterval: 0.08)
    page = try client.history(sessionId: sessionId, after: after)
  }
  try #require(condition(page), "Expected queue state was not reached: \(page)")
  return page
}
