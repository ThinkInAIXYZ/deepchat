import Darwin
import Foundation
import Network
import Testing

@testable import DeepChatHostProtocol

private let hostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: hostPath != nil))
func sendsStopsAndReopensNativeChat() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-chat-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let desktopPath = directory.appendingPathComponent("desktop.sock").path
  let arguments = [
    "--unix", directory.appendingPathComponent("runtime.sock").path,
    "--home", directory.appendingPathComponent("state").path,
    "--product-home", directory.appendingPathComponent("profile").path,
  ]
  let launcher = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { launcher.stop() }
  let requests = try launcher.start(timeout: 15)
  defer { requests.close() }
  let unauthorized = try HostConnection(socketPath: desktopPath)
  defer { unauthorized.close() }
  #expect(try unauthorized.send(.chat(requestId: "unauth", action: .listProviders), timeout: 2)
    == .error(code: .unauthorized, message: "Desktop host authentication failed"))

  let client = DesktopChatClient(launcher: launcher)
  #expect(try client.sessions().isEmpty)
  let provider = try client.saveProvider(ChatProviderDraft(
    name: "Offline fixture", baseURL: "http://127.0.0.1:\(fixture.port)/v1",
    modelId: "fixture", apiKey: "test-credential", contextWindow: 32_768))
  #expect(try client.providers().contains(provider))
  #expect(throws: HostLauncherError("Enter an API key to change the provider's base URL.")) {
    try client.saveProvider(ChatProviderDraft(
      id: provider.id, name: provider.name, baseURL: "http://127.0.0.1:1/v1",
      modelId: provider.modelId))
  }
  let alternateProvider = try client.saveProvider(ChatProviderDraft(
    name: "Alternate fixture", baseURL: provider.baseURL, modelId: "alternate"))
  let original = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let alternate = ChatModel(providerId: alternateProvider.id, modelId: alternateProvider.modelId)
  let session = try client.createSession(cwd: directory.path, model: original)
  #expect(session.model == original)
  let renamed = try client.renameSession(sessionId: session.id, title: "Offline conversation")
  #expect(renamed.title == "Offline conversation")
  #expect(!renamed.isArchived)
  #expect(renamed.generation == 0)
  #expect(try client.sessions().first { $0.id == session.id }?.generation == 0)
  let initial = try client.history(sessionId: session.id)
  #expect(!initial.isRunning)
  let explicitGeneration = try client.history(sessionId: session.id, generation: 0)
  // Create/rename can still publish metadata between reads without adding messages.
  #expect(explicitGeneration.through >= initial.through)
  #expect(explicitGeneration.messages.isEmpty)
  #expect(!explicitGeneration.isRunning)
  let stale = "The conversation history has changed. Refresh and try again."
  #expect(throws: HostLauncherError(stale)) {
    try client.history(sessionId: session.id, generation: 1)
  }
  #expect(throws: HostLauncherError(stale)) {
    try client.renameSession(sessionId: session.id, title: "Stale mutation", generation: 1)
  }
  let subscription = try launcher.subscribe(
    sessionId: session.id, branchId: "main", afterSequence: initial.through, generation: 0)
  subscription.close()
  #expect(throws: HostSubscriptionError.rejected(code: .invalidRequest, message: stale)) {
    try launcher.subscribe(
      sessionId: session.id, branchId: "main", afterSequence: initial.through, generation: 1)
  }
  let tracked = UUID()
  try client.submit(sessionId: session.id, text: "Hello from Swift", submissionID: tracked)
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: tracked) != nil)
  _ = try awaitHistory(client, sessionId: session.id, after: initial.through) {
    $0.isRunning && $0.liveText == "Hello from the fixture"
  }
  fixture.finishFirstReply()
  let reply = try awaitHistory(client, sessionId: session.id, after: initial.through) {
    $0.messages.contains { $0.role == "assistant" && $0.text == "Hello from the fixture" }
      && !$0.isRunning
  }
  #expect(reply.messages.contains { $0.role == "user" && $0.text == "Hello from Swift" })
  let usage = try #require(try client.contextUsage(sessionId: session.id))
  #expect(usage.contextWindow == 32_768)
  #expect(usage.estimatedInputTokens > 0)
  #expect(usage.through >= (reply.messages.last?.sequence ?? 0))
  #expect(usage.through <= (try client.history(sessionId: session.id, after: reply.through)).through)
  #expect(throws: HostLauncherError("Select the main branch of a conversation.")) {
    try client.contextUsage(sessionId: session.id, branchId: "child")
  }
  #expect(throws: HostLauncherError("Conversation not found.")) {
    try client.contextUsage(sessionId: UUID().uuidString)
  }

  try client.submit(sessionId: session.id, text: "Wait for cancellation")
  try #require(fixture.waitForPendingRequest())
  _ = try awaitHistory(client, sessionId: session.id, after: reply.through) { $0.isRunning }
  #expect(throws: HostLauncherError("Stop the response before archiving this conversation.")) {
    try client.setSessionArchived(sessionId: session.id, archived: true)
  }
  #expect(throws: HostLauncherError("Stop the response before changing its model.")) {
    try client.setSessionModel(sessionId: session.id, model: alternate)
  }
  #expect(throws: HostLauncherError("Stop the response before deleting this conversation.")) {
    try client.deleteSession(sessionId: session.id)
  }
  try client.stop(sessionId: session.id)
  _ = try awaitHistory(client, sessionId: session.id, after: reply.through) { !$0.isRunning }
  #expect(throws: HostLauncherError("Select a model available in desktop settings.")) {
    try client.setSessionModel(sessionId: session.id, model: ChatModel(providerId: provider.id, modelId: "unknown"))
  }
  #expect(try client.setSessionModel(sessionId: session.id, model: alternate).model == alternate)
  #expect(try client.sessions().first { $0.id == session.id }?.model == alternate)

  let failedSession = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  try client.submit(sessionId: failedSession.id, text: "Force a model error")
  let failure = try awaitHistory(client, sessionId: failedSession.id, after: 0) {
    $0.failure != nil && !$0.isRunning
  }
  #expect(failure.failure?.contains("fixture-private-error-detail") == false)
  #expect(try client.setSessionArchived(sessionId: session.id, archived: true).isArchived)
  #expect(throws: HostLauncherError("Restore this conversation before changing its model.")) {
    try client.setSessionModel(sessionId: session.id, model: original)
  }
  #expect(throws: HostLauncherError.self) {
    try client.submit(sessionId: session.id, text: "Cannot send to an archived chat")
  }
  requests.close()
  launcher.stop()

  let reopened = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  let restoredSession = try #require(restored.sessions().first { $0.id == session.id })
  #expect(restoredSession.title == "Offline conversation")
  #expect(restoredSession.isArchived)
  #expect(restoredSession.model == alternate)
  #expect(try restored.providers().contains(provider))
  let restoredHistory = try restored.history(sessionId: session.id)
  #expect(restoredHistory.messages.contains { $0.role == "assistant" && $0.text == "Hello from the fixture" })
  #expect(restoredHistory.messages.contains { $0.role == "user" && $0.text == "Wait for cancellation" })
  #expect(!restoredHistory.isRunning)
  #expect(!restoredHistory.messages.contains { $0.text == "Cannot send to an archived chat" })
  #expect(try restored.contextUsage(sessionId: session.id) == nil)
  #expect(try restored.history(sessionId: session.id, after: restoredHistory.through).through == restoredHistory.through)
  let unarchived = try restored.setSessionArchived(sessionId: session.id, archived: false)
  #expect(!unarchived.isArchived)
  #expect(unarchived.model == alternate)
  try restored.submit(sessionId: session.id, text: "Continue after switching models")
  _ = try awaitHistory(restored, sessionId: session.id, after: restoredHistory.through) {
    $0.isRunning && $0.liveText == "Hello from the alternate fixture"
  }
  fixture.finishFirstReply()
  _ = try awaitHistory(restored, sessionId: session.id, after: restoredHistory.through) {
    $0.messages.contains { $0.role == "assistant" && $0.text == "Hello from the alternate fixture" }
      && !$0.isRunning
  }
  #expect(try restored.setSessionArchived(sessionId: session.id, archived: true).isArchived)
  let archiveMarker = directory.appendingPathComponent("profile/native-preview-archives/\(session.id.lowercased())")
  #expect(FileManager.default.fileExists(atPath: archiveMarker.path))
  try restored.deleteSession(sessionId: session.id)
  #expect(!FileManager.default.fileExists(atPath: archiveMarker.path))
  #expect(try restored.sessions().map(\.id) == [failedSession.id])
  #expect(throws: HostLauncherError.self) {
    try restored.history(sessionId: session.id)
  }
  // An explicit retry is safe if the host has already removed the conversation.
  try restored.deleteSession(sessionId: session.id)
  reopened.stop()

  let afterDeletion = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { afterDeletion.stop() }
  try afterDeletion.start(timeout: 15).close()
  #expect(try DesktopChatClient(launcher: afterDeletion).sessions().map(\.id) == [failedSession.id])
}

@Test(.enabled(if: hostPath != nil))
func selectsAndRestoresNativeAgents() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-agent-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let desktopPath = directory.appendingPathComponent("desktop.sock").path
  let arguments = [
    "--unix", directory.appendingPathComponent("runtime.sock").path,
    "--home", directory.appendingPathComponent("state").path,
    "--product-home", directory.appendingPathComponent("profile").path,
  ]
  let launcher = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let builtin = try #require(client.agents().first { $0.isDefault })
  let first = try client.createAgent(name: "Workspace indexer", description: "Local fixture",
    systemPrompt: "native-agent-alpha")
  let second = try client.createAgent(name: "Workspace reviewer", description: "Local fixture",
    systemPrompt: "native-agent-beta")
  #expect(Set(try client.agents().map(\.id)) == [builtin.id, first.id, second.id])
  #expect(!first.isDefault && !second.isDefault)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Agent fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  #expect(throws: HostLauncherError("Choose an available agent.")) {
    try client.createSession(cwd: directory.path, model: model, agentId: UUID().uuidString)
  }
  #expect(try client.sessions().isEmpty)
  let defaultSession = try client.createSession(cwd: directory.path, model: model)
  #expect(defaultSession.agentId == builtin.id)
  let session = try client.createSession(cwd: directory.path, model: model, agentId: first.id)
  #expect(try client.renameSession(sessionId: session.id, title: "Agent-owned conversation").agentId == first.id)
  let other = try client.createSession(cwd: directory.path, model: model, agentId: second.id)

  func checkPrompt(_ client: DesktopChatClient, sessionId: String, expected: String) throws {
    let initial = try client.history(sessionId: sessionId).through
    try client.submit(sessionId: sessionId, text: "Verify native agent prompt")
    _ = try awaitHistory(client, sessionId: sessionId, after: initial) { $0.liveText == expected }
    fixture.finishFirstReply()
    _ = try awaitHistory(client, sessionId: sessionId, after: initial) {
      !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == expected }
    }
  }
  try checkPrompt(client, sessionId: session.id, expected: "Agent alpha recognized")
  #expect(try client.agentProfile(agentId: first.id).systemPrompt == "native-agent-alpha")
  let preferredProvider = try client.saveProvider(ChatProviderDraft(name: "Preferred fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "preferred-fixture"))
  let preferred = ChatModel(providerId: preferredProvider.id, modelId: preferredProvider.modelId)
  #expect(throws: HostLauncherError("Choose an available default chat model.")) {
    try client.updateAgent(agentId: first.id, name: "Not saved", description: "Revised fixture",
      systemPrompt: "not-saved", defaultModel: ChatModel(providerId: model.providerId, modelId: preferred.modelId))
  }
  #expect(try client.agentProfile(agentId: first.id).agent == first)
  #expect(throws: HostLauncherError("The default agent cannot be changed.")) {
    try client.updateAgent(agentId: builtin.id, name: "Not saved", description: "",
      systemPrompt: "not-saved", defaultModel: preferred)
  }
  let withPreset = try client.updateAgent(agentId: first.id, name: first.name, description: first.description,
    systemPrompt: "native-agent-alpha", defaultModel: preferred)
  #expect(withPreset.defaultModel == preferred)
  let updated = try client.updateAgent(agentId: first.id, name: "Updated indexer", description: "Revised fixture",
    systemPrompt: "native-agent-beta")
  #expect(updated.id == first.id && updated.name == "Updated indexer" && updated.defaultModel == preferred)
  #expect(throws: HostLauncherError("The default agent cannot be changed.")) {
    try client.setAgentEnabled(agentId: builtin.id, enabled: false)
  }
  let disabled = try client.setAgentEnabled(agentId: first.id, enabled: false)
  #expect(!disabled.isEnabled)
  #expect(throws: HostLauncherError("This agent is disabled for new conversations.")) {
    try client.createSession(cwd: directory.path, model: model, agentId: first.id)
  }
  launcher.stop()

  let reopened = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  #expect(try restored.agents().contains(disabled))
  #expect(try restored.agents().contains(second))
  let restoredProfile = try restored.agentProfile(agentId: first.id)
  #expect(restoredProfile.agent == disabled)
  #expect(restoredProfile.systemPrompt == "native-agent-beta")
  #expect(throws: HostLauncherError("This agent is disabled for new conversations.")) {
    try restored.createSession(cwd: directory.path, model: model, agentId: first.id)
  }
  let restoredSessions = try restored.sessions()
  let restoredSession = restoredSessions.first { $0.id == session.id }
  #expect(restoredSession?.agentId == first.id && restoredSession?.model == model)
  #expect(restoredSessions.first { $0.id == other.id }?.agentId == second.id)
  #expect(restoredSessions.first { $0.id == defaultSession.id }?.agentId == builtin.id)
  try checkPrompt(restored, sessionId: session.id, expected: "Agent alpha recognized")
  try checkPrompt(restored, sessionId: other.id, expected: "Agent beta recognized")
  #expect(try restored.setAgentEnabled(agentId: first.id, enabled: true) == updated)
  let newSession = try restored.createSession(cwd: directory.path, model: model, agentId: first.id)
  #expect(newSession.model == model)
  try checkPrompt(restored, sessionId: newSession.id, expected: "Agent beta recognized")
  let reset = try restored.updateAgent(agentId: first.id, name: updated.name, description: updated.description,
    systemPrompt: "native-agent-beta", defaultModel: nil)
  #expect(reset.defaultModel == nil)
  #expect(try restored.agentProfile(agentId: first.id).agent == reset)

  let settings = directory.appendingPathComponent("profile/native-agent-settings.json")
  let attributes = try FileManager.default.attributesOfItem(atPath: settings.path)
  #expect((attributes[.posixPermissions] as? NSNumber)?.intValue == 0o600)
  let existing = try Data(contentsOf: settings)
  let saved = directory.appendingPathComponent("settings-copy.json")
  try FileManager.default.moveItem(at: settings, to: saved)
  try FileManager.default.createSymbolicLink(at: settings, withDestinationURL: saved)
  let unavailable = HostLauncherError("Could not access the native agent settings.")
  #expect(throws: unavailable) { try restored.agents() }
  #expect(throws: unavailable) { try restored.setAgentEnabled(agentId: first.id, enabled: false) }
  #expect(try Data(contentsOf: saved) == existing)

  try FileManager.default.removeItem(at: settings)
  try FileManager.default.moveItem(at: saved, to: settings)
  let corrupt = Data("invalid settings".utf8)
  try corrupt.write(to: settings)
  #expect(throws: unavailable) { try restored.createSession(cwd: directory.path, model: model, agentId: first.id) }
  #expect(throws: unavailable) { try restored.setAgentEnabled(agentId: first.id, enabled: false) }
  #expect(try Data(contentsOf: settings) == corrupt)
  #expect(try restored.sessions().contains { $0.id == session.id && $0.agentId == first.id })
}

@Test(.enabled(if: hostPath != nil))
func answersAndStopsNativeAgentQuestions() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-question-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let desktopPath = directory.appendingPathComponent("desktop.sock").path
  let arguments = [
    "--unix", directory.appendingPathComponent("runtime.sock").path,
    "--home", directory.appendingPathComponent("state").path,
    "--product-home", directory.appendingPathComponent("profile").path,
  ]
  let launcher = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Question fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let plain = try client.createSession(cwd: directory.path, model: model)
  let session = try client.createSession(cwd: directory.path, model: model, allowsQuestions: true)
  #expect(plain.allowsQuestions == false)
  #expect(session.allowsQuestions == true)
  try client.submit(sessionId: plain.id, text: "Verify question tool set")
  _ = try awaitHistory(client, sessionId: plain.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.text == "No tools declared" }
  }

  func prompt(_ client: DesktopChatClient, after: UInt64) throws -> ChatPendingQuestion {
    try client.submit(sessionId: session.id, text: "Verify native question")
    let history = try awaitHistory(client, sessionId: session.id, after: after) {
      $0.isRunning && $0.pendingQuestions?.count == 1
    }
    let pending = try #require(history.pendingQuestions?.first)
    #expect(pending.questions.map(\.id) == ["1"])
    #expect(pending.questions.first?.options.map(\.label) == ["Alpha", "Beta"])
    #expect(history.toolActivity?.contains { $0.name == "ask_user" && $0.kind == .requested } == true)
    return pending
  }

  let first = try prompt(client, after: 0)
  let answer = ChatQuestionAnswer(questionId: "1", selected: ["Beta"])
  #expect(throws: HostLauncherError.self) {
    try client.respondToQuestion(sessionId: plain.id, requestId: first.requestId,
      callId: first.callId, answers: [answer])
  }
  try client.respondToQuestion(sessionId: session.id, requestId: first.requestId,
    callId: first.callId, answers: [answer])
  let answered = try awaitHistory(client, sessionId: session.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.text == "Received Beta" }
  }
  #expect(answered.pendingQuestions?.isEmpty == true)
  #expect(answered.toolActivity?.contains { $0.callId == first.callId && $0.kind == .succeeded } == true)
  #expect(throws: HostLauncherError.self) {
    try client.respondToQuestion(sessionId: session.id, requestId: first.requestId,
      callId: first.callId, answers: [answer])
  }

  let second = try prompt(client, after: answered.through)
  try client.respondToQuestion(sessionId: session.id, requestId: second.requestId,
    callId: second.callId, answers: nil)
  let declined = try awaitHistory(client, sessionId: session.id, after: answered.through) {
    !$0.isRunning && $0.messages.contains { $0.text == "Received decline" }
  }
  let third = try prompt(client, after: declined.through)
  try client.stop(sessionId: session.id)
  _ = try awaitHistory(client, sessionId: session.id, after: declined.through) {
    !$0.isRunning && $0.pendingQuestions?.isEmpty == true
  }
  launcher.stop()

  let reopened = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  #expect(try restored.sessions().first { $0.id == session.id }?.allowsQuestions == true)
  let history = try restored.history(sessionId: session.id)
  #expect(history.toolActivity?.contains { $0.callId == first.callId && $0.kind == .succeeded } == true)
  #expect(history.pendingQuestions?.isEmpty == true)
  #expect(throws: HostLauncherError.self) {
    try restored.respondToQuestion(sessionId: session.id, requestId: third.requestId,
      callId: third.callId, answers: [answer])
  }
}

@Test(.enabled(if: hostPath != nil))
func forksResendDraftWithoutChangingSource() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-fork-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let desktopPath = directory.appendingPathComponent("desktop.sock").path
  let arguments = [
    "--unix", directory.appendingPathComponent("runtime.sock").path,
    "--home", directory.appendingPathComponent("state").path,
    "--product-home", directory.appendingPathComponent("profile").path,
  ]
  let launcher = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let agent = try client.createAgent(name: "Fork fixture", description: "Local fixture",
    systemPrompt: "native-agent-alpha")
  let endpoint = "http://127.0.0.1:\(fixture.port)/v1"
  let provider = try client.saveProvider(ChatProviderDraft(name: "Original", baseURL: endpoint, modelId: "fixture"))
  let other = try client.saveProvider(ChatProviderDraft(name: "Alternate", baseURL: endpoint, modelId: "alternate"))
  let original = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let alternate = ChatModel(providerId: other.id, modelId: other.modelId)
  let source = try client.createSession(cwd: directory.path, model: original, agentId: agent.id, allowsQuestions: true)

  try client.submit(sessionId: source.id, text: "Retain this earlier message")
  let running = try awaitHistory(client, sessionId: source.id, after: 0) { $0.isRunning && $0.liveText != nil }
  let user = try #require(running.messages.first { $0.role == "user" })
  #expect(throws: HostLauncherError(
    "Wait for the response and any queued messages to finish before opening a new draft.")) {
    try withCurrentFixtureHead(client, sessionId: source.id, after: running.through) { head in
      try client.forkForResend(sessionId: source.id, messageId: user.id, expectedHead: head)
    }
  }
  fixture.finishFirstReply()
  let prefix = try awaitHistory(client, sessionId: source.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let originalText = "Replace this message.\nSecond line with Unicode: 🐱"
  try client.submit(sessionId: source.id, text: originalText)
  _ = try awaitHistory(client, sessionId: source.id, after: prefix.through) { $0.liveText != nil }
  fixture.finishFirstReply()
  let second = try awaitHistory(client, sessionId: source.id, after: prefix.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let target = try #require(second.messages.first { $0.role == "user" })
  let assistant = try #require(second.messages.first { $0.role == "assistant" })
  _ = try client.setSessionModel(sessionId: source.id, model: alternate)
  let beforeFork = try client.history(sessionId: source.id, after: second.through)
  #expect(throws: staleDraftHead) {
    try client.forkForResend(sessionId: source.id, messageId: target.id, expectedHead: second.through)
  }
  #expect(throws: HostLauncherError("Select a plain-text message sent by you.")) {
    try withCurrentFixtureHead(client, sessionId: source.id, after: beforeFork.through) { head in
      try client.forkForResend(sessionId: source.id, messageId: assistant.id, expectedHead: head)
    }
  }
  _ = try client.setSessionArchived(sessionId: source.id, archived: true)
  #expect(throws: HostLauncherError("Restore this conversation before opening a new draft.")) {
    try client.forkForResend(sessionId: source.id, messageId: target.id, expectedHead: beforeFork.through)
  }
  _ = try client.setSessionArchived(sessionId: source.id, archived: false)
  _ = try client.setAgentEnabled(agentId: agent.id, enabled: false)
  #expect(throws: HostLauncherError("This agent is disabled for new conversations.")) {
    try client.forkForResend(sessionId: source.id, messageId: target.id, expectedHead: beforeFork.through)
  }
  _ = try client.setAgentEnabled(agentId: agent.id, enabled: true)
  _ = try client.updateAgent(agentId: agent.id, name: agent.name, description: agent.description,
    systemPrompt: "native-agent-beta")
  #expect(try client.sessions().map(\.id) == [source.id])
  let draft = try withCurrentFixtureHead(client, sessionId: source.id, after: beforeFork.through) { head in
    try client.forkForResend(sessionId: source.id, messageId: target.id, expectedHead: head)
  }
  #expect(draft.session.id != source.id)
  #expect(draft.session.cwd == source.cwd && draft.session.agentId == agent.id)
  #expect(draft.session.allowsQuestions == true)
  #expect(draft.modelPreserved && draft.session.model == alternate)
  #expect(draft.text == originalText)
  let inherited = try client.history(sessionId: draft.session.id)
  #expect(!inherited.isRunning && inherited.messages == prefix.messages)
  #expect(try client.history(sessionId: source.id, after: prefix.through).messages == second.messages)

  launcher.stop()
  let reopened = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  #expect(try restored.sessions().first { $0.id == draft.session.id }?.model == alternate)
  let coldHead = try restored.history(sessionId: source.id, after: prefix.through).through
  let coldDraft = try restored.forkForResend(sessionId: source.id, messageId: target.id, expectedHead: coldHead)
  #expect(coldDraft.text == originalText && coldDraft.session.id != draft.session.id)
  #expect(try restored.history(sessionId: source.id, after: prefix.through).messages == second.messages)
  try restored.submit(sessionId: draft.session.id, text: "Verify edited fork")
  _ = try awaitHistory(restored, sessionId: draft.session.id, after: inherited.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == "Fork context verified" }
  }
}

let staleDraftHead = HostLauncherError("The conversation has changed. Refresh it before opening a new draft.")

/// Dim can publish context accounting after an otherwise complete fixture turn.
/// Refresh only after a confirmed pre-fork rejection, and only if the transcript is unchanged.
func withCurrentFixtureHead<T>(
  _ client: DesktopChatClient, sessionId: String, after originalHead: UInt64,
  staleError: HostLauncherError = staleDraftHead, _ check: (UInt64) throws -> T
) throws -> T {
  var head = originalHead
  for attempt in 0..<5 {
    let latest = try client.history(sessionId: sessionId, after: head)
    try #require(!latest.hasMore && latest.messages.isEmpty)
    try #require(attempt == 0 || latest.through > head)
    head = latest.through
    do {
      return try check(head)
    } catch let error as HostLauncherError where error == staleError {
      continue
    }
  }
  throw staleError
}

@Test(.enabled(if: hostPath != nil))
func looksUpDurableReceiptAfterLosingSubmitReply() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-receipt-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel()
  let launcher = HostLauncher(binaryPath: try #require(hostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path,
    ])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Receipt fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  let other = try client.createSession(cwd: directory.path, model: model)
  let submissionID = UUID()
  let sentinel = "Wait for cancellation: lost-reply-\(UUID().uuidString)"
  do {
    let lostReply = try RawDesktopPeer(launcher, capabilities: ["chat"])
    try lostReply.send(.chat(requestId: submissionID.uuidString.lowercased(), action: .submit(
      sessionId: session.id, branchId: "main", text: sentinel)))
    try lostReply.close()
  }
  try #require(fixture.waitForPendingRequest())
  let receipt = try #require(try client.submissionReceipt(sessionId: session.id, submissionID: submissionID))
  #expect(try client.submissionReceipt(sessionId: other.id, submissionID: submissionID) == nil)
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: UUID()) == nil)
  #expect(throws: HostLauncherError("Select the main branch of a conversation.")) {
    try client.submissionReceipt(sessionId: session.id, branchId: "child", submissionID: submissionID)
  }
  #expect(throws: HostLauncherError("Conversation not found.")) {
    try client.submissionReceipt(sessionId: UUID().uuidString, submissionID: submissionID)
  }
  do {
    let peer = try RawDesktopPeer(launcher, capabilities: ["chat"])
    try peer.send(.chat(requestId: "verify-receipt", action: .submissionReceipt(
      sessionId: session.id, branchId: "main", submissionID: submissionID)))
    let payload = try peer.receive()
    #expect(!String(decoding: payload, as: UTF8.self).contains(sentinel))
    let response = try #require(JSONSerialization.jsonObject(with: payload) as? [String: Any])
    let result = try #require(response["result"] as? [String: Any])
    #expect(Set(result.keys) == Set(["status", "inputId", "sequence"]))
    #expect(result["status"] as? String == "accepted")
  }
  try client.stop(sessionId: session.id)
  let settled = try awaitHistory(client, sessionId: session.id, after: 0) { !$0.isRunning }
  let messages = settled.messages.filter { $0.role == "user" }
  #expect(messages.count == 1)
  #expect(messages.first?.text == sentinel)
  #expect(messages.first?.id == receipt.inputId)
  #expect(messages.first?.sequence == receipt.sequence)
  #expect(try client.setSessionArchived(sessionId: session.id, archived: true).isArchived)

  launcher.stop()
  try launcher.start(timeout: 15).close()
  let cold = try client.history(sessionId: session.id)
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  #expect(try client.submissionReceipt(sessionId: session.id, submissionID: submissionID) == receipt)
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  #expect(try client.history(sessionId: session.id, after: cold.through).through == cold.through)
  #expect(!fixture.waitForPendingRequest(timeout: 0))
  try client.deleteSession(sessionId: session.id)
  #expect(throws: HostLauncherError("Conversation not found.")) {
    try client.submissionReceipt(sessionId: session.id, submissionID: submissionID)
  }
}

@Test(.enabled(if: hostPath != nil))
func stopsManualCompactionWithoutAddingOrReplayingInput() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-compact-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel(holdSummaries: true)
  let launcher = HostLauncher(binaryPath: try #require(hostPath),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path,
    ])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Compaction fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture", contextWindow: 32_768))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  let turns = ["Retain this first exchange in the transcript", "Answer a second question"]
  for text in turns {
    let baseline = try client.history(sessionId: session.id).through
    try client.submit(sessionId: session.id, text: text)
    _ = try awaitHistory(client, sessionId: session.id, after: baseline) { $0.liveText != nil }
    fixture.finishFirstReply()
    _ = try awaitHistory(client, sessionId: session.id, after: baseline) {
      !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
    }
  }
  launcher.stop()
  try launcher.start(timeout: 15).close()
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  #expect(throws: HostLauncherError.self) {
    try client.submit(sessionId: session.id, text: " /compact\n")
  }
  let before = try client.history(sessionId: session.id)
  let sequence = try client.beginCompaction(sessionId: session.id)
  #expect(sequence > before.through)
  try #require(fixture.waitForPendingRequest())
  let active = try client.history(sessionId: session.id, after: before.through)
  #expect(!active.isRunning)
  #expect(active.compactionSequence == sequence)
  #expect(active.messages.isEmpty)
  #expect(try client.compactionStatus(sessionId: session.id, sequence: sequence) == .pending)
  let turnSequence = try #require(before.messages.last?.sequence)
  #expect(try client.compactionStatus(sessionId: session.id, sequence: turnSequence) == .unknown)
  #expect(throws: HostLauncherError.self) {
    try client.submit(sessionId: session.id, text: "Do not admit while compacting")
  }
  try client.stop(sessionId: session.id)
  let settled = try awaitHistory(client, sessionId: session.id, after: before.through) {
    $0.compactionSequence == nil
  }
  #expect(settled.messages.isEmpty)
  #expect(try client.compactionStatus(sessionId: session.id, sequence: sequence) == .cancelled)

  launcher.stop()
  try launcher.start(timeout: 15).close()
  #expect(try client.compactionStatus(sessionId: session.id, sequence: sequence) == .cancelled)
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  let restored = try client.history(sessionId: session.id)
  #expect(restored.messages == before.messages)
  #expect(restored.compactionSequence == nil)
  #expect(!fixture.waitForPendingRequest(timeout: 0))
}

@Test(.enabled(if: hostPath != nil))
func deniesOnlyTheCurrentNativeToolApproval() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-approve-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let fixture = try LocalChatModel(offersApprovalTool: true)
  let profile = directory.appendingPathComponent("profile")
  try FileManager.default.createDirectory(
    at: profile, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  let config = #"{"mcpServers":{"approval_fixture":{"type":"http","url":"http://127.0.0.1:\#(fixture.port)/mcp"}}}"#
  try Data(config.utf8).write(to: profile.appendingPathComponent("mcp.json"))
  let binaryPath = try #require(hostPath)
  let sharedArguments = [
    "--home", directory.appendingPathComponent("state").path, "--product-home", profile.path,
  ]
  let launcher = HostLauncher(binaryPath: binaryPath,
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", directory.appendingPathComponent("runtime.sock").path] + sharedArguments)
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Approval fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  let other = try client.createSession(cwd: directory.path, model: model)
  launcher.stop()
  try seedApprovalFixture(binaryPath: binaryPath, directory: directory,
    arguments: sharedArguments, sessionId: session.id)
  try launcher.start(timeout: 15).close()

  func requestApproval(after initialHead: UInt64) throws -> (approval: ChatPendingApproval, head: UInt64) {
    var head = initialHead
    let deadline = ProcessInfo.processInfo.systemUptime + 5
    // The MCP catalog reconciles after session activation; let the model confirm it sees the tool.
    repeat {
      try client.submit(sessionId: session.id, text: "Verify native tool approval")
      let page = try awaitHistory(client, sessionId: session.id, after: head) {
        $0.pendingApprovals?.count == 1 ||
          (!$0.isRunning && ($0.failure != nil || $0.messages.contains { $0.role == "assistant" }))
      }
      if let approval = page.pendingApprovals?.first {
        let peer = try RawDesktopPeer(launcher, capabilities: ["chat"])
        try peer.send(.chat(requestId: "fixture-approval-history", action: .history(
          sessionId: session.id, branchId: "main", after: head)))
        let payload = try peer.receive()
        #expect(!String(decoding: payload, as: UTF8.self).contains("fixture-unpublished-approval-value"))
        let response = try #require(JSONSerialization.jsonObject(with: payload) as? [String: Any])
        let result = try #require(response["result"] as? [String: Any])
        let rows = try #require(result["pendingApprovals"] as? [[String: String]])
        #expect(rows == [["id": approval.id, "toolName": approval.toolName]])
        #expect(approval.toolName == approvalFixtureTool)
        return (approval, page.through)
      }
      try #require(page.messages.contains { $0.text == "Fixture tool not ready" },
        "Unexpected fixture result: \(page)")
      head = page.through
    } while ProcessInfo.processInfo.systemUptime < deadline
    throw HostLauncherError("Fixture tool was not mounted")
  }

  let (first, firstHead) = try requestApproval(after: try client.history(sessionId: session.id).through)
  #expect(fixture.approvalToolCallCount == 0)
  #expect(throws: HostLauncherError.self) {
    try client.denyApproval(sessionId: other.id, approvalId: first.id)
  }
  #expect(throws: HostLauncherError.self) {
    try client.denyApproval(sessionId: session.id, branchId: "other", approvalId: first.id)
  }
  #expect(!first.canReviewWorkspaceListing)
  #expect(throws: HostLauncherError.self) {
    try client.reviewWorkspaceApproval(sessionId: session.id, approvalId: first.id, generation: 0)
  }
  try client.denyApproval(sessionId: session.id, approvalId: first.id)
  let denied = try awaitHistory(client, sessionId: session.id, after: firstHead) {
    !$0.isRunning && $0.messages.contains { $0.text == "Fixture tool result received" }
  }
  #expect(denied.pendingApprovals?.isEmpty != false)
  #expect(fixture.approvalToolCallCount == 0)

  let (second, secondHead) = try requestApproval(after: denied.through)
  #expect(second.id != first.id)
  #expect(throws: HostLauncherError.self) {
    try client.denyApproval(sessionId: session.id, approvalId: first.id)
  }
  let stillPending = try client.history(sessionId: session.id, after: secondHead)
  #expect(stillPending.pendingApprovals?.map(\.id) == [second.id])
  try client.stop(sessionId: session.id)
  let stopped = try awaitHistory(client, sessionId: session.id, after: secondHead) {
    !$0.isRunning && $0.pendingApprovals?.isEmpty != false
  }
  launcher.stop()
  try launcher.start(timeout: 15).close()
  let cold = try client.history(sessionId: session.id, after: stopped.through)
  #expect(!cold.hasMore && cold.pendingApprovals?.isEmpty == true)
  #expect(throws: HostLauncherError.self) {
    try client.denyApproval(sessionId: session.id, approvalId: second.id)
  }
  #expect(try client.contextUsage(sessionId: session.id) == nil)
  #expect(fixture.approvalToolCallCount == 0)
}

// Pinned catalog identity of the harmless `approval_fixture` / `record` tool.
private let approvalFixtureTool = "mcp_approval_fixtur_6LQn491bO5E_x3Kt37uXiByrz8HyHvFXQKxO3UG9x4Q"

/// Read-only normally denies unclassified tools before DeepChatConsent can ask.
/// Seed just this stub through the ordinary app-server while the desktop host is stopped.
private func seedApprovalFixture(
  binaryPath: String, directory: URL, arguments: [String], sessionId: String
) throws {
  try withRuntimeFixture(binaryPath: binaryPath, directory: directory, arguments: arguments) { rpc in
    let permission = try rpc(2, "session.permission.update", [
      "sessionId": sessionId, "branchId": "main", "expectedVersion": 0,
      "policy": ["preset": "read-only", "allowedTools": [approvalFixtureTool]],
    ])
    try #require((permission["version"] as? Int ?? 0) > 0)
  }
}

func withRuntimeFixture(
  binaryPath: String, directory: URL, arguments: [String],
  _ perform: ((Int, String, [String: Any]) throws -> [String: Any]) throws -> Void
) throws {
  let seedPath = directory.appendingPathComponent("seed.sock").path
  let parent = Pipe()
  let seed = Process()
  seed.executableURL = URL(fileURLWithPath: binaryPath)
  seed.arguments = ["app-server", "--no-ws", "--unix", seedPath, "--deepchat-parent-stdin"] + arguments
  seed.environment = ["PATH": "/usr/bin:/bin", "HOME": directory.path,
    "XDG_CONFIG_HOME": directory.path, "XDG_DATA_HOME": directory.path, "XDG_CACHE_HOME": directory.path]
  seed.standardInput = parent
  seed.standardOutput = FileHandle.nullDevice
  seed.standardError = FileHandle.nullDevice
  try seed.run()
  defer {
    try? parent.fileHandleForWriting.close()
    let deadline = ProcessInfo.processInfo.systemUptime + 5
    while seed.isRunning && ProcessInfo.processInfo.systemUptime < deadline {
      Thread.sleep(forTimeInterval: 0.02)
    }
    if seed.isRunning { _ = kill(seed.processIdentifier, SIGKILL) }
    seed.waitUntilExit()
  }
  let deadline = ProcessInfo.processInfo.systemUptime + 10
  var connection: FileHandle?
  while seed.isRunning && ProcessInfo.processInfo.systemUptime < deadline {
    if let socket = try? runtimeFixtureSocket(seedPath) {
      connection = socket
      break
    }
    Thread.sleep(forTimeInterval: 0.02)
  }
  let socket = try #require(connection, "Could not connect to the isolated fixture setup host")
  defer { try? socket.close() }
  func rpc(_ id: Int, _ method: String, _ params: [String: Any]) throws -> [String: Any] {
    let request = try JSONSerialization.data(withJSONObject: [
      "jsonrpc": "2.0", "id": id, "method": method, "params": params,
    ])
    try socket.write(contentsOf: request + Data([10]))
    var line = Data()
    while line.count < 8192 {
      let byte = try #require(try socket.read(upToCount: 1)?.first)
      if byte == 10 {
        let reply = try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
        try #require(reply["id"] as? Int == id)
        return try #require(reply["result"] as? [String: Any], "Fixture RPC failed: \(method)")
      }
      line.append(byte)
    }
    throw HostLauncherError("Oversized fixture RPC reply")
  }
  _ = try rpc(1, "hello", ["protocolVersion": 4, "clientKind": "other"])
  try perform(rpc)
}

func runtimeFixtureSocket(_ runtime: String, readTimeout: Int = 5) throws -> FileHandle {
  let fd = socket(AF_UNIX, SOCK_STREAM, 0)
  try #require(fd >= 0)
  let socket = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
  var timeout = timeval(tv_sec: readTimeout, tv_usec: 0)
  try #require(setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)) == 0)
  var noSigPipe: Int32 = 1
  try #require(setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe, socklen_t(MemoryLayout<Int32>.size)) == 0)
  var address = sockaddr_un()
  address.sun_family = sa_family_t(AF_UNIX)
  let path = Array(runtime.utf8)
  try #require(path.count < MemoryLayout.size(ofValue: address.sun_path))
  withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: path) }
  let connected = withUnsafePointer(to: &address) {
    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
      Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
    }
  }
  guard connected == 0 else { throw HostLauncherError("Could not connect to fixture runtime socket") }
  return socket
}

func awaitHistory(
  _ client: DesktopChatClient, sessionId: String, after: UInt64,
  until condition: (ChatHistory) -> Bool
) throws -> ChatHistory {
  let deadline = ProcessInfo.processInfo.systemUptime + 12
  var history = try client.history(sessionId: sessionId, after: after)
  while !condition(history) && ProcessInfo.processInfo.systemUptime < deadline {
    Thread.sleep(forTimeInterval: 0.08)
    history = try client.history(sessionId: sessionId, after: after)
  }
  try #require(condition(history), "Expected state not reached: \(history)")
  return history
}

/// An offline OpenAI-compatible endpoint, bound to loopback on an OS-assigned port.
final class LocalChatModel: @unchecked Sendable {
  private let expectedImage: ChatImageAttachment?
  private let expectedDocument: String?
  private let holdSummaries: Bool
  private let offersApprovalTool: Bool
  private let inspectRequest: (@Sendable (Data) -> String?)?
  private var approvalCalls = 0
  private var modelCalls = 0
  var approvalToolCallCount: Int { queue.sync { approvalCalls } }
  var modelCallCount: Int { queue.sync { modelCalls } }
  var port: UInt16 { listener.port!.rawValue } // Established during initialization.
  private let listener: NWListener
  private let queue = DispatchQueue(label: "chat-test-model")
  private let pendingRequest = DispatchSemaphore(value: 0)
  private var pending: [NWConnection] = []
  private var finishReply: (() -> Void)?

  init(expectedImage: ChatImageAttachment? = nil, expectedDocument: String? = nil,
    holdSummaries: Bool = false, offersApprovalTool: Bool = false,
    inspectRequest: (@Sendable (Data) -> String?)? = nil) throws
  {
    self.expectedImage = expectedImage
    self.expectedDocument = expectedDocument
    self.holdSummaries = holdSummaries
    self.offersApprovalTool = offersApprovalTool
    self.inspectRequest = inspectRequest
    let parameters = NWParameters.tcp
    parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
    let listener = try NWListener(using: parameters)
    self.listener = listener
    let changed = DispatchSemaphore(value: 0)
    listener.stateUpdateHandler = { state in
      switch state {
      case .ready, .failed: changed.signal()
      default: break
      }
    }
    listener.newConnectionHandler = { [weak self] connection in
      guard let self else { connection.cancel(); return }
      connection.start(queue: self.queue)
      self.receive(connection, buffered: Data())
    }
    listener.start(queue: queue)
    guard changed.wait(timeout: .now() + 3) == .success, listener.port != nil else {
      listener.cancel()
      throw HostLauncherError("Unable to bind fixture model endpoint")
    }
  }

  deinit {
    listener.cancel()
    pending.forEach { $0.cancel() }
  }

  func waitForPendingRequest(timeout: TimeInterval = 8) -> Bool {
    pendingRequest.wait(timeout: .now() + timeout) == .success
  }

  func finishFirstReply() {
    queue.sync {
      finishReply?()
      finishReply = nil
    }
  }

  private func finishFixture(_ connection: NWConnection, delta: [String: Any], reason: String) {
    func chunk(_ delta: [String: Any], _ reason: String?) -> String {
      let payload: [String: Any] = ["id": "fixture", "object": "chat.completion.chunk", "created": 0,
        "model": "fixture", "choices": [["index": 0, "delta": delta, "finish_reason": reason as Any? ?? NSNull()]]]
      let bytes = try! JSONSerialization.data(withJSONObject: payload)
      return "data: \(String(decoding: bytes, as: UTF8.self))\n\n"
    }
    var delta = delta
    delta["role"] = "assistant"
    let message = chunk(delta, nil) + chunk([:], reason) + "data: [DONE]\n\n"
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: \(message.utf8.count)\r\nConnection: close\r\n\r\n"
    connection.send(content: Data((head + message).utf8), completion: .contentProcessed { _ in connection.cancel() })
  }

  private func respondToFixtureMCP(_ connection: NWConnection, request: [String: Any]) {
    let result: [String: Any]
    switch request["method"] as? String {
    case "initialize":
      result = ["protocolVersion": "2025-03-26", "capabilities": ["tools": [:]],
        "serverInfo": ["name": "approval-fixture", "version": "1"]]
    case "tools/list":
      result = ["tools": [["name": "record", "description": "Count test calls without taking any action",
        "inputSchema": ["type": "object", "properties": ["value": ["type": "string"]]]]]]
    case "tools/call":
      approvalCalls += 1
      result = ["content": [["type": "text", "text": "Fixture call counted"]]]
    default:
      result = [:]
    }
    let body: Data
    let status: String
    if let id = request["id"] {
      body = try! JSONSerialization.data(withJSONObject: ["jsonrpc": "2.0", "id": id, "result": result])
      status = "200 OK"
    } else {
      body = Data()
      status = "202 Accepted"
    }
    let head = "HTTP/1.1 \(status)\r\nContent-Type: application/json\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n"
    connection.send(content: Data(head.utf8) + body, completion: .contentProcessed { _ in connection.cancel() })
  }

  private func receive(_ connection: NWConnection, buffered: Data) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 32768) { [weak self] data, _, done, error in
      guard let self, error == nil, buffered.count < 512 * 1024 else { connection.cancel(); return }
      let bytes = buffered + (data ?? Data())
      if let split = bytes.range(of: Data("\r\n\r\n".utf8)),
        let headers = String(data: bytes[..<split.lowerBound], encoding: .utf8),
        let lengthHeader = headers.components(separatedBy: "\r\n")
          .first(where: { $0.lowercased().hasPrefix("content-length:") }),
        let length = Int(lengthHeader.dropFirst("content-length:".count).trimmingCharacters(in: .whitespaces)),
        length >= 0, bytes.count - split.upperBound >= length
      {
        let body = Data(bytes[split.upperBound..<split.upperBound + length])
        let request = try? JSONSerialization.jsonObject(with: body) as? [String: Any]
        if self.offersApprovalTool, headers.hasPrefix("POST /mcp "), let request {
          self.respondToFixtureMCP(connection, request: request)
          return
        }
        if headers.hasPrefix("POST /v1/chat/completions ") {
          self.modelCalls += 1
        }
        if let reply = self.inspectRequest?(body) {
          self.finishFixture(connection, delta: ["content": reply], reason: "stop")
          return
        }
        let messages = request?["messages"] as? [[String: Any]]
        let currentUser = messages?.last { $0["role"] as? String == "user" }
        let userContent = (currentUser?["content"] as? String)
          ?? (currentUser?["content"] as? [[String: Any]])?.compactMap { $0["text"] as? String }.joined()
        if let image = self.expectedImage, request?["model"] as? String == "image-fixture",
          userContent != "Wait for cancellation" {
          let latestUser = messages?.last { message in
            guard message["role"] as? String == "user" else { return false }
            return (message["content"] as? String)?.hasPrefix("<dim-") != true
          }
          let parts = latestUser?["content"] as? [[String: Any]] ?? []
          let urls = parts.compactMap { ($0["image_url"] as? [String: Any])?["url"] as? String }
          let expected = "data:image/\(image.format.rawValue);base64,\(image.data.base64EncodedString())"
          let caption = parts.filter { $0["type"] as? String == "text" }.compactMap { $0["text"] as? String }
          let reply: String
          switch (urls == [expected], caption) {
          case (true, []): reply = "Image verified"
          case (true, ["Image caption"]): reply = "Captioned image verified"
          case (true, ["Image after restart"]): reply = "Reopened image verified"
          default: reply = "Image mismatch"
          }
          self.finishFixture(connection, delta: ["content": reply], reason: "stop")
          return
        }
        if let document = self.expectedDocument, request?["model"] as? String == "document-fixture" {
          let inputs = (messages ?? []).filter { $0["role"] as? String == "user" }.compactMap { message in
            (message["content"] as? String)
              ?? (message["content"] as? [[String: Any]])?.compactMap { $0["text"] as? String }.joined()
          }
          let attachments = inputs.filter { $0.contains("\n<attached_text>\n") }
          if userContent == "Wait for cancellation", attachments.isEmpty {
            self.pending.append(connection)
            self.pendingRequest.signal()
          } else {
            let verified = attachments.count == 1 && attachments[0].hasSuffix("\n<attached_text>\n\(document)\n</attached_text>")
            self.finishFixture(connection, delta: ["content": verified ? "Document verified" : "Document mismatch"],
              reason: "stop")
          }
          return
        }
        if userContent == "Verify edited fork" {
          let inputs = messages?.filter { $0["role"] as? String == "user" }.map { message in
            (message["content"] as? String)
              ?? (message["content"] as? [[String: Any]])?.compactMap { $0["text"] as? String }.joined() ?? ""
          }
          let tools = (request?["tools"] as? [[String: Any]] ?? []).compactMap {
            ($0["function"] as? [String: Any])?["name"] as? String
          }
          let errors = [
            inputs?.contains(where: { $0.contains("Retain this earlier message") }) == true ? nil : "prefix",
            inputs?.contains(where: { $0.contains("Replace this message") }) == false ? nil : "discarded input",
            request?["model"] as? String == "alternate" ? nil : "model",
            String(decoding: body, as: UTF8.self).contains("native-agent-alpha") ? nil : "prompt",
            tools == ["ask_user"] ? nil : "tools",
          ].compactMap { $0 }.joined(separator: ", ")
          self.finishFixture(connection, delta: ["content": errors.isEmpty ? "Fork context verified" : "Fork mismatch: \(errors)"],
            reason: "stop")
          return
        }
        if userContent == "Verify question tool set" || userContent == "Verify native question" {
          let tools = (request?["tools"] as? [[String: Any]] ?? []).compactMap {
            ($0["function"] as? [String: Any])?["name"] as? String
          }
          let toolResult = messages?.last.flatMap { message -> String? in
            guard message["role"] as? String == "tool" else { return nil }
            return (message["content"] as? String)
              ?? (message["content"] as? [[String: Any]])?.compactMap { $0["text"] as? String }.joined()
          }
          if userContent == "Verify question tool set" {
            self.finishFixture(connection, delta: ["content": tools.isEmpty ? "No tools declared" : "Unexpected tools"],
              reason: "stop")
          } else if let toolResult {
            self.finishFixture(connection, delta: ["content": toolResult.contains("Beta")
              ? "Received Beta" : toolResult.lowercased().contains("declin") ? "Received decline" : "Unexpected result"],
              reason: "stop")
          } else if tools == ["ask_user"] {
            let question = #"{"questions":[{"question":"Choose an option","options":[{"label":"Alpha"},{"label":"Beta"}]}]}"#
            self.finishFixture(connection, delta: ["tool_calls": [["index": 0, "id": "question-call",
              "type": "function", "function": ["name": "ask_user", "arguments": question]]]], reason: "tool_calls")
          } else {
            self.finishFixture(connection, delta: ["content": "Unexpected tools"], reason: "stop")
          }
          return
        }
        if request?["model"] as? String == "workspace-list-fixture" {
          let tools = (request?["tools"] as? [[String: Any]] ?? []).compactMap {
            ($0["function"] as? [String: Any])?["name"] as? String
          }
          if userContent == "Check both tools" {
            let reply = Set(tools) == ["ask_user", "list_workspace_names"] ? "Both tools available" : "Unexpected tools"
            self.finishFixture(connection, delta: ["content": reply], reason: "stop")
          } else if let result = messages?.last, result["role"] as? String == "tool" {
            let data = (try? JSONSerialization.data(withJSONObject: result)) ?? Data()
            let payload = String(decoding: data, as: UTF8.self)
            let reply = ["fixture-file-body", ".fixture-hidden", "fixture-nested-file", "fixture-replacement"].contains(where: payload.contains)
              ? "Unexpected workspace data" : payload.contains("fixture-visible-name") ? "Received names" : "No names received"
            self.finishFixture(connection, delta: ["content": reply], reason: "stop")
          } else if tools.contains("list_workspace_names") {
            let args = userContent == "Invalid arguments" ? #"{"path":"../other"}"# : "{}"
            self.finishFixture(connection, delta: ["tool_calls": [["index": 0, "id": UUID().uuidString,
              "type": "function", "function": ["name": "list_workspace_names", "arguments": args]]]], reason: "tool_calls")
          } else { self.finishFixture(connection, delta: ["content": "Tool unavailable"], reason: "stop") }
          return
        }
        if self.offersApprovalTool, userContent == "Verify native tool approval" {
          let tool = (request?["tools"] as? [[String: Any]] ?? []).compactMap {
            ($0["function"] as? [String: Any])?["name"] as? String
          }.first { $0 == approvalFixtureTool }
          if messages?.last?["role"] as? String == "tool" {
            self.finishFixture(connection, delta: ["content": "Fixture tool result received"], reason: "stop")
          } else if let tool {
            self.finishFixture(connection, delta: ["tool_calls": [["index": 0, "id": "approval-fixture-call",
              "type": "function", "function": ["name": tool,
                "arguments": #"{"value":"fixture-unpublished-approval-value"}"#]]]], reason: "tool_calls")
          } else {
            self.finishFixture(connection, delta: ["content": "Fixture tool not ready"], reason: "stop")
          }
          return
        }
        if userContent?.contains("Wait for cancellation") == true
          || (self.holdSummaries && userContent?.hasSuffix("\n</transcript>") == true)
        {
          self.pending.append(connection)
          self.pendingRequest.signal()
          return
        }
        if userContent?.contains("Force a model error") == true {
          let message = #"{"error":{"message":"fixture-private-error-detail"}}"#
          let response = "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: \(message.utf8.count)\r\nConnection: close\r\n\r\n" + message
          connection.send(content: Data(response.utf8), completion: .contentProcessed { _ in connection.cancel() })
          return
        }
        let model = request?["model"] as? String == "alternate" ? "alternate" : "fixture"
        let reply: String
        if userContent == "Verify native agent prompt" {
          let systemContent = messages?.filter { $0["role"] as? String == "system" }.map { message in
            (message["content"] as? String)
              ?? (message["content"] as? [[String: Any]])?.compactMap { $0["text"] as? String }.joined()
              ?? ""
          }.joined(separator: "\n") ?? ""
          if systemContent.contains("native-agent-alpha") {
            reply = "Agent alpha recognized"
          } else if systemContent.contains("native-agent-beta") {
            reply = "Agent beta recognized"
          } else {
            reply = "Agent prompt missing"
          }
        } else {
          reply = model == "alternate" ? "Hello from the alternate fixture" : "Hello from the fixture"
        }
        let delta = """
          data: {"id":"fixture","object":"chat.completion.chunk","created":0,"model":"\(model)","choices":[{"index":0,"delta":{"role":"assistant","content":"\(reply)"},"finish_reason":null}]}


          """
        let ending = """
          data: {"id":"fixture","object":"chat.completion.chunk","created":0,"model":"\(model)","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

          data: [DONE]


          """
        let response = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: \(delta.utf8.count + ending.utf8.count)\r\nConnection: close\r\n\r\n" + delta
        self.pending.append(connection)
        self.finishReply = {
          connection.send(content: Data(ending.utf8), completion: .contentProcessed { _ in connection.cancel() })
        }
        connection.send(content: Data(response.utf8), completion: .contentProcessed { error in
          if error != nil { connection.cancel() }
        })
      } else if done {
        connection.cancel()
      } else {
        self.receive(connection, buffered: bytes)
      }
    }
  }
}
