import Darwin
import Foundation
import Testing

@testable import DeepChatHostProtocol

private let workspaceApprovalHost = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test func workspaceApprovalRequiresReviewableProjectionAndExplicitGeneration() throws {
  let operations: [ChatAction] = [.reviewWorkspaceApproval(sessionId: "s", branchId: "main", approvalId: "a"),
    .allowWorkspaceApproval(sessionId: "s", branchId: "main", approvalId: "a", reviewId: "r")]
  let identity = ChatWorkspaceListingIdentity(device: 1, inode: 3, birthSeconds: 5, birthNanos: 7)
  let create = ChatAction.createSession(cwd: "/chosen", model: nil, workspaceListing: identity)
  for capabilities in [["chat"], ["chat", "chat_generation"], ["chat", "chat_workspace_list_approval"],
    ["chat", "chat_generation", "chat_workspace_list_approval"]] {
    let host = HandshakeResponse(protocolVersion: 1, hostVersion: "fixture", capabilities: capabilities, nonce: "n")
    for action in operations {
      #expect(!host.supportsChatAction(action, generation: nil))
      #expect(host.supportsChatAction(action, generation: 0) == (capabilities.count == 3))
    }
    #expect(host.supportsChatAction(create, generation: nil) == (capabilities.count == 3))
    #expect(host.supportsChatAction(.createSession(cwd: "/chosen", model: nil), generation: nil))
  }
  for action in operations {
    #expect(throws: EncodingError.self) { try FrameCodec.encode(HostRequest.chat(requestId: "r", action: action)) }
    let message = HostRequest.chat(requestId: "r", action: action, generation: 0)
    #expect(try FrameCodec.decode(HostRequest.self, from: FrameCodec.encode(message)) == message)
  }
  for (name, kind) in [("list_workspace_names", "other"), ("other", "workspaceList"), ("list_workspace_names", nil)] as [(String, String?)] {
    #expect(!ChatPendingApproval(id: "a", toolName: name, reviewKind: kind).canReviewWorkspaceListing)
  }
}

@Test(.enabled(if: workspaceApprovalHost != nil))
func reviewsOnlyTheSelectedWorkspaceListingOnce() throws {
  let fs = FileManager.default
  let directory = URL(fileURLWithPath: "/private/tmp/dc-wsa-\(UUID().uuidString.prefix(8))")
  let workspace = directory.appendingPathComponent("chosen")
  let nested = workspace.appendingPathComponent("nested")
  try fs.createDirectory(at: nested, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  defer { try? fs.removeItem(at: directory) }
  for file in [workspace.appendingPathComponent("fixture-visible-name"), workspace.appendingPathComponent(".fixture-hidden"),
    nested.appendingPathComponent("fixture-nested-file")] {
    try Data("fixture-file-body".utf8).write(to: file)
  }
  var info = stat()
  try #require(lstat(workspace.path, &info) == 0)
  let identity = ChatWorkspaceListingIdentity(device: UInt64(UInt32(bitPattern: info.st_dev)), inode: info.st_ino,
    birthSeconds: Int64(info.st_birthtimespec.tv_sec), birthNanos: Int64(info.st_birthtimespec.tv_nsec))
  let fixture = try LocalChatModel()
  let launcher = HostLauncher(binaryPath: try #require(workspaceApprovalHost),
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Workspace approval fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "workspace-list-fixture"))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let agent = try client.createAgent(name: "Workspace fixture", description: "Local fixture", systemPrompt: "Share chosen names on approval.")
  let ordinary = try client.createSession(cwd: workspace.path, model: model, agentId: agent.id)
  try client.submit(sessionId: ordinary.id, text: "Check tools")
  _ = try awaitHistory(client, sessionId: ordinary.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.text == "Tool unavailable" }
  }
  let session = try client.createSession(cwd: workspace.path, model: model, agentId: agent.id, allowsQuestions: true,
    workspaceListing: identity)
  func requestListing(after head: UInt64) throws -> (ChatPendingApproval, ChatHistory) {
    try client.submit(sessionId: session.id, text: "List names")
    let page = try awaitHistory(client, sessionId: session.id, after: head) {
      $0.pendingApprovals?.first?.canReviewWorkspaceListing == true
    }
    return try (#require(page.pendingApprovals?.first), page)
  }
  func awaitReply(_ reply: String, after head: UInt64) throws -> UInt64 {
    try awaitHistory(client, sessionId: session.id, after: head) {
      !$0.isRunning && $0.messages.contains { $0.text == reply }
    }.through
  }
  try client.submit(sessionId: session.id, text: "Check both tools")
  let both = try awaitHistory(client, sessionId: session.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.text == "Both tools available" }
  }
  let answer = try #require(both.messages.first { $0.text == "Both tools available" })
  let fork = try withCurrentFixtureHead(client, sessionId: session.id, after: both.through,
    staleError: HostLauncherError("The conversation has changed. Refresh it before branching.")) { head in
    try client.branchFromReply(sessionId: session.id, assistantMessageId: answer.id, expectedHead: head)
  }
  #expect(fork.session.id != session.id && fork.session.agentId == agent.id && fork.session.cwd == workspace.path)
  let forkHead = try client.history(sessionId: fork.session.id).through
  try client.submit(sessionId: fork.session.id, text: "List names")
  _ = try awaitHistory(client, sessionId: fork.session.id, after: forkHead) {
    !$0.isRunning && $0.messages.contains { ["Tool unavailable", "No names received"].contains($0.text) }
  }
  let (first, firstPage) = try requestListing(after: both.through)
  let dismissed = try client.reviewWorkspaceApproval(sessionId: session.id, approvalId: first.id, generation: 0)
  let review = try client.reviewWorkspaceApproval(sessionId: session.id, approvalId: first.id, generation: 0)
  #expect(review.workspacePath == workspace.path)
  #expect(review.reviewId != dismissed.reviewId)
  for (id, branch, generation, reviewID) in [(ordinary.id, "main", UInt64(0), review.reviewId),
    (session.id, "other", 0, review.reviewId), (session.id, "main", 1, review.reviewId),
    (session.id, "main", 0, dismissed.reviewId)] {
    #expect(throws: HostLauncherError.self) {
      try client.allowWorkspaceApproval(sessionId: id, branchId: branch, approvalId: first.id, reviewId: reviewID,
        generation: generation)
    }
  }
  try client.allowWorkspaceApproval(sessionId: session.id, approvalId: first.id, reviewId: review.reviewId, generation: 0)
  let listed = try awaitReply("Received names", after: firstPage.through)
  #expect(throws: HostLauncherError.self) {
    try client.allowWorkspaceApproval(sessionId: session.id, approvalId: first.id, reviewId: review.reviewId, generation: 0)
  }
  let (second, secondPage) = try requestListing(after: listed)
  #expect(second.id != first.id)
  #expect(throws: HostLauncherError.self) {
    try client.allowWorkspaceApproval(sessionId: session.id, approvalId: second.id, reviewId: review.reviewId, generation: 0)
  }
  try client.denyApproval(sessionId: session.id, approvalId: second.id, generation: 0)
  let denied = try awaitReply("No names received", after: secondPage.through)
  try client.submit(sessionId: session.id, text: "Invalid arguments")
  let invalid = try awaitReply("No names received", after: denied)

  let (third, thirdPage) = try requestListing(after: invalid)
  let stoppedReview = try client.reviewWorkspaceApproval(sessionId: session.id, approvalId: third.id, generation: 0)
  try client.stop(sessionId: session.id)
  let stopped = try awaitHistory(client, sessionId: session.id, after: thirdPage.through) { !$0.isRunning }
  launcher.stop()
  try launcher.start(timeout: 15).close()
  #expect(throws: HostLauncherError.self) {
    try client.allowWorkspaceApproval(sessionId: session.id, approvalId: third.id, reviewId: stoppedReview.reviewId, generation: 0)
  }
  let (fourth, fourthPage) = try requestListing(after: stopped.through)
  let lostAck = try client.reviewWorkspaceApproval(sessionId: session.id, approvalId: fourth.id, generation: 0)
  do {
    let peer = try RawDesktopPeer(launcher, capabilities: ["chat"])
    try peer.send(.chat(requestId: UUID().uuidString.lowercased(), action: .allowWorkspaceApproval(
      sessionId: session.id, branchId: "main", approvalId: fourth.id, reviewId: lostAck.reviewId), generation: 0))
    // Drop the authenticated connection without reading the acknowledgement. Read history to reconcile.
  }
  let lost = try awaitReply("Received names", after: fourthPage.through)
  let (fifth, fifthPage) = try requestListing(after: lost)
  let swapped = try client.reviewWorkspaceApproval(sessionId: session.id, approvalId: fifth.id, generation: 0)
  try fs.moveItem(at: workspace, to: directory.appendingPathComponent("original"))
  try fs.createDirectory(at: workspace, withIntermediateDirectories: false)
  try Data().write(to: workspace.appendingPathComponent("fixture-replacement"))
  #expect(throws: HostLauncherError.self) {
    try client.allowWorkspaceApproval(sessionId: session.id, approvalId: fifth.id, reviewId: swapped.reviewId, generation: 0)
  }
  _ = try awaitReply("No names received", after: fifthPage.through)
  #expect(throws: HostLauncherError.self) {
    try client.createSession(cwd: workspace.path, model: model, workspaceListing: identity)
  }
}
