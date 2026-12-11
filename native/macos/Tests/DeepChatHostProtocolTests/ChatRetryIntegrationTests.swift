import Foundation
import Testing
@testable import DeepChatHostProtocol

private let retryHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: retryHostPath != nil))
func branchesAndRetriesAnEarlierCompletedReplyIndependently() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-retry-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let launcher = HostLauncher(binaryPath: try #require(retryHostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let endpoint = "http://127.0.0.1:\(fixture.port)/v1"
  let provider = try client.saveProvider(ChatProviderDraft(name: "Fixture", baseURL: endpoint, modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let source = try client.createSession(cwd: directory.path, model: model)

  func finishTurn(_ text: String, in session: ChatSession, after: UInt64) throws -> ChatHistory {
    try client.submit(sessionId: session.id, text: text)
    _ = try awaitHistory(client, sessionId: session.id, after: after) { $0.isRunning && $0.liveText != nil }
    fixture.finishFirstReply()
    return try awaitHistory(client, sessionId: session.id, after: after) {
      !$0.hasMore && !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
    }
  }

  let other = try client.createSession(cwd: directory.path, model: model)
  let otherTurn = try finishTurn("A separate conversation", in: other, after: 0)
  // Match the desktop's context estimate before the first send. Startup context
  // appends may be consumed in the same turn as this first user input.
  _ = try client.contextUsage(sessionId: source.id)
  let prefix = try finishTurn("Keep this prefix", in: source, after: 0)
  let firstAnswer = try #require(prefix.messages.first { $0.role == "assistant" })
  let prompt = "The original retry prompt\nWith a second line."
  let target = try finishTurn(prompt, in: source, after: prefix.through)
  let answer = try #require(target.messages.first { $0.role == "assistant" })
  let targetInput = try #require(target.messages.first { $0.role == "user" })
  let suffix = try finishTurn("Leave this later turn in the original", in: source, after: target.through)

  #expect(throws: staleDraftHead) {
    try client.forkForRetry(sessionId: source.id, assistantMessageId: answer.id, expectedHead: target.through)
  }
  let notRetryable = HostLauncherError("Select a completed reply to a single plain-text message that you sent.")
  #expect(throws: notRetryable) {
    try withCurrentFixtureHead(client, sessionId: source.id, after: suffix.through) { head in
      try client.forkForRetry(sessionId: source.id, assistantMessageId: targetInput.id, expectedHead: head)
    }
  }
  #expect(throws: notRetryable) {
    try withCurrentFixtureHead(client, sessionId: other.id, after: otherTurn.through) { head in
      try client.forkForRetry(sessionId: other.id, assistantMessageId: answer.id, expectedHead: head)
    }
  }
  let staleBranch = HostLauncherError("The conversation has changed. Refresh it before branching.")
  #expect(answer.canBranchFromReply == true)
  #expect(throws: staleBranch) {
    try client.branchFromReply(sessionId: source.id, assistantMessageId: answer.id, expectedHead: target.through)
  }
  #expect(throws: notRetryable) {
    try withCurrentFixtureHead(client, sessionId: source.id, after: suffix.through, staleError: staleBranch) { head in
      try client.branchFromReply(sessionId: source.id, assistantMessageId: targetInput.id, expectedHead: head)
    }
  }
  #expect(try Set(client.sessions().map(\.id)) == [source.id, other.id])
  let calls = fixture.modelCallCount
  try #require(calls > 0)
  let branch = try withCurrentFixtureHead(client, sessionId: source.id, after: suffix.through, staleError: staleBranch) { head in
    try client.branchFromReply(sessionId: source.id, assistantMessageId: firstAnswer.id, expectedHead: head)
  }
  #expect(branch.modelPreserved && branch.session.model == model && branch.session.cwd == source.cwd)
  #expect(branch.session.agentId == source.agentId)
  let branchedHistory = try client.history(sessionId: branch.session.id)
  #expect(!branchedHistory.isRunning && !branchedHistory.hasMore)
  #expect(branchedHistory.messages == prefix.messages)
  #expect(try client.history(sessionId: source.id, after: prefix.through).messages == target.messages + suffix.messages)
  #expect(fixture.modelCallCount == calls)

  let draft = try withCurrentFixtureHead(client, sessionId: source.id, after: suffix.through) { head in
    try client.forkForRetry(sessionId: source.id, assistantMessageId: answer.id, expectedHead: head)
  }
  #expect(draft.text == prompt)
  #expect(draft.modelPreserved && draft.session.model == model && draft.session.cwd == source.cwd)
  let inherited = try client.history(sessionId: draft.session.id)
  #expect(!inherited.isRunning && inherited.messages == prefix.messages)

  try client.submit(sessionId: draft.session.id, text: draft.text)
  _ = try awaitHistory(client, sessionId: draft.session.id, after: inherited.through) {
    $0.isRunning && $0.liveText != nil
  }
  fixture.finishFirstReply()
  let retried = try awaitHistory(client, sessionId: draft.session.id, after: inherited.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  #expect(retried.messages.filter { $0.role == "user" }.map(\.text) == [prompt])
  #expect(try client.history(sessionId: source.id, after: prefix.through).messages == target.messages + suffix.messages)

  try client.queueText(sessionId: source.id, text: "Not an eligible queued prompt")
  _ = try awaitHistory(client, sessionId: source.id, after: suffix.through) { $0.isRunning && $0.liveText != nil }
  fixture.finishFirstReply()
  let queued = try awaitHistory(client, sessionId: source.id, after: suffix.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let queuedAnswer = try #require(queued.messages.first { $0.role == "assistant" })
  #expect(throws: notRetryable) {
    try withCurrentFixtureHead(client, sessionId: source.id, after: queued.through) { head in
      try client.forkForRetry(sessionId: source.id, assistantMessageId: queuedAnswer.id, expectedHead: head)
    }
  }
  let sessions = [source.id, other.id, branch.session.id, draft.session.id]
  #expect(try Set(client.sessions().map(\.id)) == Set(sessions))

  launcher.stop()
  try launcher.start(timeout: 15).close()
  #expect(try Set(client.sessions().map(\.id)) == Set(sessions))
  #expect(try client.history(sessionId: branch.session.id).messages == branchedHistory.messages)
}
