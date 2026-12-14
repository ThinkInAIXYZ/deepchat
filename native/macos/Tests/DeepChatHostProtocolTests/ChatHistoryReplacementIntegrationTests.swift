import Foundation
import Testing
@testable import DeepChatHostProtocol

private let replacementHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: replacementHostPath != nil))
func replacesHistoryThenSubmitsOnceAcrossRestart() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-replace-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let reply = "Replacement fixture reply"
  let fixture = try LocalChatModel(inspectRequest: { _ in reply })
  let launcher = HostLauncher(binaryPath: try #require(replacementHostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(
    name: "Fixture", baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let source = try client.createSession(cwd: directory.path, model: model)
  let other = try client.createSession(cwd: directory.path, model: model)
  let title = "History replacement fixture"
  _ = try client.renameSession(sessionId: source.id, title: title)
  // Establish the startup context before measuring a user-input cut.
  _ = try client.contextUsage(sessionId: source.id)

  func finishTurn(_ text: String, after: UInt64) throws -> ChatHistory {
    try client.submit(sessionId: source.id, text: text)
    return try awaitHistory(client, sessionId: source.id, after: after) { history in
      !history.hasMore && !history.isRunning
        && history.messages.contains { $0.role == "user" && $0.text == text }
        && history.messages.contains { $0.role == "assistant" && $0.text == reply }
    }
  }
  let prefix = try finishTurn("Keep this earlier turn", after: 0)
  let target = try finishTurn("Replace this older message", after: prefix.through)
  let original = try #require(target.messages.first { $0.role == "user" })
  _ = try finishTurn("Discard this later turn", after: target.through)

  // Reopen the source cold so no prior turn can append accounting after the snapshot.
  launcher.stop()
  try launcher.start(timeout: 15).close()
  func snapshot(generation: UInt64? = nil) throws -> (messages: [ChatMessage], latest: ChatHistory) {
    var page = try client.history(sessionId: source.id, generation: generation)
    var messages = page.messages
    while page.hasMore {
      try #require(page.through < 512, "Fixture history unexpectedly large")
      page = try client.history(sessionId: source.id, after: page.through, generation: generation)
      messages += page.messages
    }
    return (messages, page)
  }
  let before = try snapshot()
  let unrelated = try client.history(sessionId: other.id)
  let oldWatch = try launcher.subscribe(sessionId: source.id, branchId: "main", afterSequence: before.latest.through)
  defer { oldWatch.close() }
  let otherWatch = try launcher.subscribe(sessionId: other.id, branchId: "main", afterSequence: unrelated.through)
  defer { otherWatch.close() }
  let calls = fixture.modelCallCount
  let edited = "Same message, new text"

  let staleOperation = UUID()
  #expect(throws: HostLauncherError.self) {
    try client.replaceHistory(sessionId: source.id, operationID: staleOperation, expectedHead: target.through,
      messageId: original.id, text: edited, generation: 0)
  }
  #expect(try client.historyReplacementStatus(sessionId: source.id, operationID: staleOperation).status == .unknown)
  #expect(try snapshot().messages == before.messages)

  let edit = UUID()
  let published = try client.replaceHistory(sessionId: source.id, operationID: edit, expectedHead: before.latest.through,
    messageId: original.id, text: edited, generation: 0)
  #expect(published.status == .published)
  #expect(published.generation == 1 && published.messageId == original.id)
  #expect(published.submissionReceipt == nil)
  #expect(fixture.modelCallCount == calls)
  #expect(try client.historyReplacementStatus(sessionId: other.id, operationID: edit).status == .unknown)
  #expect(try client.historyReplacementStatus(sessionId: source.id, operationID: edit) == published)

  // A cold resume can leave a few old-source events buffered before EOF. The
  // unrelated watch must still receive events after the publication.
  var invalidated = false
  for _ in 0..<32 {
    do { _ = try oldWatch.next(timeout: 1) }
    catch HostConnectionError.closed { invalidated = true; break }
  }
  #expect(invalidated)
  #expect(throws: HostLauncherError.self) {
    try client.history(sessionId: source.id, generation: 0)
  }
  #expect(throws: HostSubscriptionError.self) {
    try launcher.subscribe(sessionId: source.id, branchId: "main", afterSequence: 0, generation: 0).close()
  }
  try client.submit(sessionId: other.id, text: "Independent conversation")
  _ = try otherWatch.next(timeout: 3)
  _ = try awaitHistory(client, sessionId: other.id, after: unrelated.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let afterOther = fixture.modelCallCount

  let sessions = try client.sessions()
  #expect(Set(sessions.map(\.id)) == [source.id, other.id])
  let current = try #require(sessions.first { $0.id == source.id })
  #expect(current.generation == 1 && current.title == title && current.model == model
    && current.agentId == source.agentId && current.cwd == source.cwd)
  let inherited = try client.history(sessionId: source.id, generation: 1)
  #expect(!inherited.isRunning && inherited.messages == prefix.messages)

  // Reopen after publish but before submit: recovering the status must not
  // replay the edit or send anything to the model.
  launcher.stop()
  try launcher.start(timeout: 15).close()
  #expect(try client.historyReplacementStatus(sessionId: source.id, operationID: edit) == published)
  #expect(fixture.modelCallCount == afterOther)
  #expect(throws: ChatSubmissionOutcomeUnknown.self) {
    try client.submitHistoryReplacement(sessionId: source.id, operationID: edit, text: "Wrong draft text", generation: 1)
  }
  #expect(fixture.modelCallCount == afterOther)
  try client.submitHistoryReplacement(sessionId: source.id, operationID: edit, text: edited, generation: 1)

  func replacementTurn(generation: UInt64) throws -> [ChatMessage] {
    let deadline = ProcessInfo.processInfo.systemUptime + 12
    while true {
      let (messages, latest) = try snapshot(generation: generation)
      if !latest.isRunning && messages.count == prefix.messages.count + 2 {
        return messages
      }
      try #require(ProcessInfo.processInfo.systemUptime < deadline,
        "Replacement generation \(generation) did not settle (running=\(latest.isRunning), rows=\(messages.count))")
      Thread.sleep(forTimeInterval: 0.08)
    }
  }
  let updated = try replacementTurn(generation: 1)
  #expect(Array(updated.prefix(prefix.messages.count)) == prefix.messages)
  let updatedUser = try #require(updated.dropFirst(prefix.messages.count).first { $0.role == "user" })
  let updatedReply = try #require(updated.dropFirst(prefix.messages.count).first { $0.role == "assistant" })
  #expect(updatedUser.text == edited && updatedUser.id == original.id)
  #expect(fixture.modelCallCount == afterOther + 1)
  let accepted = try client.historyReplacementStatus(sessionId: source.id, operationID: edit)
  let receipt = try #require(accepted.submissionReceipt)
  #expect(receipt.sequence == updatedUser.sequence && receipt.inputId != updatedUser.id)

  launcher.stop()
  try launcher.start(timeout: 15).close()
  let afterEdit = fixture.modelCallCount
  #expect(try client.historyReplacementStatus(sessionId: source.id, operationID: edit) == accepted)
  #expect(throws: ChatSubmissionOutcomeUnknown.self) {
    try client.submitHistoryReplacement(sessionId: source.id, operationID: edit, text: edited, generation: 1)
  }
  #expect(try snapshot(generation: 1).messages == updated)
  #expect(fixture.modelCallCount == afterEdit)

  // A retry of an edited turn must resolve the stable user ID through the
  // first replacement's durable input alias, then admit a distinct submission.
  let retry = UUID()
  let next = try client.replaceHistory(sessionId: source.id, operationID: retry,
    expectedHead: try snapshot(generation: 1).latest.through,
    messageId: updatedReply.id, text: nil, generation: 1)
  #expect(next.status == .published && next.generation == 2 && next.messageId == original.id)
  #expect(next.submissionId != published.submissionId && next.submissionReceipt == nil)
  #expect(fixture.modelCallCount == afterEdit)
  #expect(try client.historyReplacementStatus(sessionId: source.id, operationID: edit).submissionReceipt == nil)
  #expect(try client.history(sessionId: source.id, generation: 2).messages == inherited.messages)
  do {
    let lostReply = try RawDesktopPeer(launcher, capabilities: ["chat", "chat_history_replacement"])
    try lostReply.send(.chat(requestId: "lost-replacement-send", action: .submitHistoryReplacement(
      sessionId: source.id, operationID: retry, text: nil), generation: 2))
    try lostReply.close()
  }
  let retried = try replacementTurn(generation: 2)
  let retriedUser = try #require(retried.dropFirst(prefix.messages.count).first { $0.role == "user" })
  #expect(retriedUser.text == edited && retriedUser.id == original.id)
  let retriedReceipt = try #require(client.historyReplacementStatus(sessionId: source.id, operationID: retry).submissionReceipt)
  #expect(retriedReceipt.sequence == retriedUser.sequence && retriedReceipt.inputId != receipt.inputId)
  #expect(fixture.modelCallCount == afterEdit + 1)

  // Two peers use the same stable user ID and source cutoff. Only one may
  // publish, even when the client does not consume either publication reply.
  launcher.stop()
  try launcher.start(timeout: 15).close()
  let head = try snapshot(generation: 2).latest.through
  let operations = [UUID(), UUID()]
  let peers = try operations.map { _ in
    try RawDesktopPeer(launcher, capabilities: ["chat", "chat_history_replacement"])
  }
  for (operation, peer) in zip(operations, peers) {
    try peer.send(.chat(requestId: operation.uuidString.lowercased(), action: .replaceHistory(
      sessionId: source.id, operationID: operation, expectedHead: head,
      messageId: original.id, text: "Review again"), generation: 2))
  }
  for peer in peers { _ = try peer.receive() }
  let results = try operations.map { try client.historyReplacementStatus(sessionId: source.id, operationID: $0) }
  #expect(results.filter { $0.status == .published && $0.generation == 3 }.count == 1)
  #expect(results.filter { $0.status == .unknown }.count == 1)
  #expect(fixture.modelCallCount == afterEdit + 1)

  try client.deleteSession(sessionId: source.id, generation: 3)
  launcher.stop()
  try launcher.start(timeout: 15).close()
  #expect(try client.sessions().map(\.id) == [other.id])
  #expect(throws: HostLauncherError.self) { try client.history(sessionId: source.id, generation: 3) }
  #expect(try client.historyReplacementStatus(sessionId: source.id, operationID: retry).submissionReceipt == nil)
  #expect(fixture.modelCallCount == afterEdit + 1)
}

@Test(.enabled(if: replacementHostPath != nil))
func submitsReplacementAfterContextUsageWarmsPublishedGeneration() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-replace-warm-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let reply = "Warm replacement reply"
  let fixture = try LocalChatModel(inspectRequest: { _ in reply })
  let launcher = HostLauncher(binaryPath: try #require(replacementHostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(
    name: "Fixture", baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  _ = try client.contextUsage(sessionId: session.id)

  try client.submit(sessionId: session.id, text: "First prompt")
  let turn1 = try awaitHistory(client, sessionId: session.id, after: 0) {
    !$0.hasMore && !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let original = try #require(turn1.messages.first { $0.role == "user" })

  let operation = UUID()
  let edited = "Edited after warm resume"
  let published = try client.replaceHistory(
    sessionId: session.id, operationID: operation, expectedHead: turn1.through,
    messageId: original.id, text: edited, generation: 0)
  #expect(published.status == .published)
  #expect(published.generation == 1)
  #expect(published.submissionStarted == false)

  // Simulate watch() measuring context usage on generation 1 before submit arrives,
  // which wakes the forked copy and appends benign resume/state events.
  _ = try client.contextUsage(sessionId: session.id, generation: 1)

  try client.submitHistoryReplacement(
    sessionId: session.id, operationID: operation, text: edited, generation: 1)
  let deadline = ProcessInfo.processInfo.systemUptime + 12
  var settledMessages: [ChatMessage] = []
  while true {
    var page = try client.history(sessionId: session.id, after: 0, generation: 1)
    var messages = page.messages
    while page.hasMore {
      page = try client.history(sessionId: session.id, after: page.through, generation: 1)
      messages += page.messages
    }
    if !page.isRunning
      && messages.contains(where: { $0.role == "user" && $0.text == edited })
      && messages.contains(where: { $0.role == "assistant" && $0.text == reply })
    {
      settledMessages = messages
      break
    }
    try #require(ProcessInfo.processInfo.systemUptime < deadline,
      "Warm replacement did not settle (running=\(page.isRunning), rows=\(messages.count))")
    Thread.sleep(forTimeInterval: 0.08)
  }
  #expect(settledMessages.contains { $0.role == "user" && $0.text == edited })
  let status = try client.historyReplacementStatus(sessionId: session.id, operationID: operation)
  #expect(status.submissionStarted == true)
  #expect(status.submissionReceipt != nil)
}
