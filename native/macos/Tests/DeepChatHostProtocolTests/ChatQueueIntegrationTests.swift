import Foundation
import Testing

@testable import DeepChatHostProtocol

private let hostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: hostPath != nil))
func editsOnlyHeldQueueTailAndRecoversReceipt() throws {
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
    name: "Queue fixture", baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture", contextWindow: 32_768))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  let other = try client.createSession(cwd: directory.path, model: model)
  let start = try client.history(sessionId: session.id).through

  let plainSubmissionID = UUID()
  try client.submit(sessionId: session.id, text: "Hold the first response", submissionID: plainSubmissionID)
  _ = try waitForQueueHistory(client, sessionId: session.id, after: start) {
    $0.isRunning && $0.liveText == "Hello from the fixture"
  }
  let discarded = "Force a model error"
  let kept = "Find this queued receipt"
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
  let fullQueue = try #require(full.queuedInputs)
  let tail = try #require(fullQueue.last)
  #expect(full.queueEditingSupported == true)
  #expect(fullQueue.filter { $0.isEditable == true }.map(\.id) == [tail.id])
  let rejectedEdit = UUID()
  #expect(try client.editQueuedText(sessionId: session.id, inputId: queue[1].id,
    text: "Cannot edit a non-tail item", operationID: rejectedEdit) == .conflicted)
  #expect(try client.queuedEditStatus(sessionId: session.id, inputId: queue[1].id,
    operationID: rejectedEdit) == .unknown)
  let replacement = "Verify native agent prompt"
  let attemptedIDs = [UUID(), UUID()]
  do {
    let peers = try attemptedIDs.map { _ in try RawDesktopPeer(launcher, capabilities: ["chat"]) }
    let action = ChatAction.editQueuedText(sessionId: session.id, inputId: tail.id, text: replacement)
    // Race edits for the same source while deliberately discarding both replies.
    for (id, peer) in zip(attemptedIDs, peers) {
      try peer.send(.chat(requestId: id.uuidString.lowercased(), action: action))
    }
    for peer in peers { try peer.close() }
  }
  let edited = try waitForQueueHistory(client, sessionId: session.id, after: full.through) {
    $0.queuedInputs?.last?.text == replacement
  }
  let editedQueue = try #require(edited.queuedInputs)
  let revised = try #require(editedQueue.last)
  #expect(editedQueue.count == capacity)
  #expect(editedQueue.dropLast().map(\.id) == fullQueue.dropLast().map(\.id))
  #expect(revised.id != tail.id)
  let applied = try attemptedIDs.filter {
    try client.queuedEditStatus(sessionId: session.id, inputId: tail.id, operationID: $0) == .applied
  }
  try #require(applied.count == 1)
  let operationID = applied[0]
  let losingID = try #require(attemptedIDs.first { $0 != operationID })
  #expect(try client.queuedEditStatus(sessionId: session.id, inputId: revised.id, operationID: operationID) == .unknown)
  #expect(try client.queuedEditStatus(sessionId: other.id, inputId: tail.id, operationID: operationID) == .unknown)
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: operationID, queued: true) == nil)
  // A repeated envelope can acknowledge the exact batch, but cannot enqueue another edit or bind another source.
  #expect(try client.editQueuedText(sessionId: session.id, inputId: tail.id, text: replacement,
    operationID: operationID) == .applied)
  #expect(try client.editQueuedText(sessionId: session.id, inputId: revised.id, text: "Do not replace again",
    operationID: operationID) == .conflicted)
  for item in editedQueue where item.id != revised.id {
    try client.removeQueuedInput(sessionId: session.id, inputId: item.id)
  }
  let remaining = try waitForQueueHistory(client, sessionId: session.id, after: edited.through) {
    $0.queuedInputs?.map(\.id) == [revised.id]
  }
  #expect(remaining.isRunning && remaining.liveText == "Hello from the fixture")

  fixture.finishFirstReply()
  let next = try waitForQueueHistory(client, sessionId: session.id, after: remaining.through) {
    $0.isRunning && $0.liveText == "Agent prompt missing"
  }
  #expect(next.queuedInputs?.isEmpty == true)
  #expect(next.messages.filter { $0.role == "user" }.map(\.id) == [revised.id])
  #expect(next.messages.first { $0.id == revised.id }?.canForkForResend == false)
  #expect(throws: HostLauncherError.self) {
    try client.removeQueuedInput(sessionId: session.id, inputId: revised.id)
  }
  #expect(try client.editQueuedText(sessionId: session.id, inputId: revised.id, text: "Already taken",
    operationID: UUID()) == .conflicted)
  fixture.finishFirstReply()
  let completedEdit = try waitForQueueHistory(client, sessionId: session.id, after: next.through) {
    !$0.isRunning && $0.messages.contains { $0.text == "Agent prompt missing" }
  }
  let forkText = "Fork before this message"
  try client.submit(sessionId: session.id, text: forkText)
  _ = try waitForQueueHistory(client, sessionId: session.id, after: completedEdit.through) {
    $0.isRunning && $0.liveText != nil
  }
  fixture.finishFirstReply()
  let afterForkTarget = try waitForQueueHistory(client, sessionId: session.id, after: completedEdit.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let forkTarget = try #require(afterForkTarget.messages.first { $0.role == "user" })
  launcher.stop()

  let reopened = HostLauncher(binaryPath: binary, socketPath: socketPath, appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  #expect(try restored.submissionReceipt(sessionId: session.id, submissionID: submissionID, queued: true) == receipt)
  #expect(try restored.contextUsage(sessionId: session.id) == nil)
  #expect(try restored.queuedEditStatus(sessionId: session.id, inputId: tail.id, operationID: operationID) == .applied)
  #expect(try restored.queuedEditStatus(sessionId: session.id, inputId: tail.id, operationID: losingID) == .unknown)
  #expect(try restored.contextUsage(sessionId: session.id) == nil)
  let (messages, sourceTail) = try queueTranscript(restored, sessionId: session.id)
  #expect(sourceTail.queuedInputs?.isEmpty == true)
  #expect(sourceTail.queueCapacity == capacity)
  #expect(sourceTail.queueEditingSupported == true)
  #expect(messages.filter { $0.role == "user" }.map(\.text) == ["Hold the first response", replacement, forkText])
  #expect(messages.filter { $0.role == "assistant" }.map(\.text) ==
    ["Hello from the fixture", "Agent prompt missing", "Hello from the fixture"])

  // The fork keeps the history of both completed turns, but not their operation identities.
  let child = try withCurrentFixtureHead(restored, sessionId: session.id, after: sourceTail.through) { head in
    try restored.forkForResend(sessionId: session.id, messageId: forkTarget.id, expectedHead: head).session
  }
  let (inherited, childTail) = try queueTranscript(restored, sessionId: child.id)
  #expect(inherited == Array(messages.dropLast(2)))
  #expect(!childTail.isRunning && childTail.queuedInputs?.isEmpty == true)
  #expect(try restored.submissionReceipt(sessionId: session.id, submissionID: plainSubmissionID)?.inputId == messages.first?.id)
  #expect(try restored.submissionReceipt(sessionId: child.id, submissionID: plainSubmissionID) == nil)
  #expect(try restored.submissionReceipt(sessionId: child.id, submissionID: submissionID, queued: true) == nil)
  #expect(try restored.queuedEditStatus(sessionId: child.id, inputId: tail.id, operationID: operationID) == .unknown)
  #expect(throws: HostLauncherError.self) {
    try restored.queueText(sessionId: child.id, text: kept, submissionID: submissionID)
  }
  #expect(throws: ChatSubmissionOutcomeUnknown.self) {
    try restored.submit(sessionId: child.id, text: "Hold the first response", submissionID: plainSubmissionID)
  }
  #expect(try restored.editQueuedText(sessionId: child.id, inputId: tail.id, text: replacement,
    operationID: operationID) == .conflicted)
  let childAfterAttempts = try restored.history(sessionId: child.id, after: childTail.through)
  #expect(!childAfterAttempts.hasMore && !childAfterAttempts.isRunning && childAfterAttempts.messages.isEmpty)
  #expect(childAfterAttempts.queuedInputs?.isEmpty == true)
}

private func queueTranscript(
  _ client: DesktopChatClient, sessionId: String
) throws -> ([ChatMessage], ChatHistory) {
  var cursor: UInt64 = 0
  var messages: [ChatMessage] = []
  for _ in 0..<10 {
    let page = try client.history(sessionId: sessionId, after: cursor)
    cursor = page.through
    messages += page.messages
    if !page.hasMore { return (messages, page) }
    #expect(page.queuedInputs == nil)
    #expect(page.queueCapacity == nil)
    #expect(page.queueEditingSupported == nil)
  }
  throw HostLauncherError("Queue fixture transcript exceeded its page budget")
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
