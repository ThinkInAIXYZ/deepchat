import Foundation
import Testing

@testable import DeepChatHostProtocol

private let skillsHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: skillsHostPath != nil))
func desktopOnlyIncludesExplicitlySelectedSkillText() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-skills-\(UUID().uuidString.prefix(8))")
  let files = FileManager.default
  try files.createDirectory(at: directory, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  defer { try? files.removeItem(at: directory) }
  let home = directory.appendingPathComponent("home")
  let workspace = directory.appendingPathComponent("workspace")
  for (root, name) in [(home, "fixture-home"), (workspace, "fixture-workspace")] {
    let skill = root.appendingPathComponent(".agents/skills/\(name)")
    try files.createDirectory(at: skill, withIntermediateDirectories: true)
    try """
      ---
      name: \(name)
      description: description-\(name)
      ---
      body-\(name)
      """.write(to: skill.appendingPathComponent("SKILL.md"), atomically: true, encoding: .utf8)
  }

  // Only the child gets this synthetic HOME; tests may run concurrently.
  func shellQuote(_ path: String) -> String {
    "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
  }
  let binary = try #require(skillsHostPath)
  let wrapper = directory.appendingPathComponent("host")
  try "#!/bin/sh\nexport HOME=\(shellQuote(home.path))\nexec \(shellQuote(binary)) \"$@\"\n"
    .write(to: wrapper, atomically: true, encoding: .utf8)
  try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: wrapper.path)

  let plain = "Check that this chat has no skill catalog"
  let reference = "Keep these words literal: $skill: fixture-home $skill: fixture-workspace"
  let selectedCaption = "Use only the selected fixture"
  let followUp = "Follow up on the selected fixture"
  let sentinel = "skill-snapshot-" + UUID().uuidString
  let snapshot = ChatSkillAttachment(text: "\(sentinel) 雪 & </selected_skill>")
  let escaped = "\n<selected_skill>\n\(sentinel) 雪 &amp; &lt;/selected_skill&gt;\n</selected_skill>"
  let fixture = try LocalChatModel(inspectRequest: { body in
    let request = String(decoding: body, as: UTF8.self)
    let forbidden = ["description-fixture-home", "description-fixture-workspace", "body-fixture-home",
      "body-fixture-workspace", ".agents/skills", "dim/skills/list", "<dim-skill"]
    let payload = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
    let users = (payload?["messages"] as? [[String: Any]] ?? [])
      .filter { ($0["role"] as? String) == "user" }
      .compactMap { message in
        (message["content"] as? String)
          ?? (message["content"] as? [[String: Any]])?.compactMap { $0["text"] as? String }.joined()
      }
    guard let text = users.last(where: { [plain, reference, selectedCaption, followUp].contains($0) }) else {
      return "Fixture"
    }
    let tools = payload?["tools"] as? [[String: Any]] ?? []
    guard !forbidden.contains(where: request.contains), tools.isEmpty else {
      return "Unexpected automatic skill context or tools"
    }
    let snapshots = users.filter { $0.contains(sentinel) }
    if text == selectedCaption || text == followUp {
      guard snapshots.count == 1, snapshots[0].hasSuffix(escaped) else { return "Selected skill mismatch" }
      return text == selectedCaption ? "Selected skill verified" : "Selected skill context preserved"
    }
    guard snapshots.isEmpty else { return "Unselected skill leaked" }
    return text == plain ? "No skills discovered" : "Skill references remained literal"
  })
  let launcher = HostLauncher(binaryPath: wrapper.path,
    socketPath: directory.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--unix", directory.appendingPathComponent("runtime.sock").path,
      "--home", directory.appendingPathComponent("state").path,
      "--product-home", directory.appendingPathComponent("profile").path,
    ])
  defer { launcher.stop() }
  let connection = try launcher.start(timeout: 15)
  defer { connection.close() }
  _ = try launcher.handshake(connection, capabilityScope: ["chat"])
  let client = DesktopChatClient(launcher: launcher)
  let provider = try client.saveProvider(ChatProviderDraft(name: "Skill isolation fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "fixture"))
  let session = try client.createSession(cwd: workspace.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId), allowsQuestions: false)
  try client.submit(sessionId: session.id, text: plain)
  let first = try awaitHistory(client, sessionId: session.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  #expect(first.messages.last { $0.role == "assistant" }?.text == "No skills discovered")

  try client.submit(sessionId: session.id, text: reference)
  let second = try awaitHistory(client, sessionId: session.id, after: first.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  #expect(second.messages.last { $0.role == "user" }?.text == reference)
  #expect(second.messages.last { $0.role == "assistant" }?.text == "Skill references remained literal")

  // Bypass Swift validation to exercise the authenticated host's boundary too.
  for action in [
    ChatAction.submit(sessionId: session.id, branchId: "main", text: "",
      skill: ChatSkillAttachment(text: sentinel + "\0")),
    .submit(sessionId: session.id, branchId: "main", text: "",
      skill: ChatSkillAttachment(text: String(repeating: "雪", count: 2_731))),
    .submit(sessionId: session.id, branchId: "main", text: "",
      document: ChatDocumentAttachment(text: "Document fixture"), skill: snapshot),
  ] {
    let result = try connection.send(.chat(requestId: UUID().uuidString, action: action), timeout: 5)
    guard case .error(.chatFailed, _) = result else {
      Issue.record("Host did not reject an invalid skill submission")
      continue
    }
  }
  #expect(try client.history(sessionId: session.id, after: second.through).messages.isEmpty)

  try client.submit(sessionId: session.id, text: selectedCaption, skill: snapshot)
  let completed = try awaitHistory(client, sessionId: session.id, after: second.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let attached = try #require(completed.messages.first { $0.skillCount == 1 })
  #expect(attached.role == "user" && attached.text == selectedCaption && attached.canForkForResend == false)
  #expect(completed.messages.last { $0.role == "assistant" }?.text == "Selected skill verified")

  connection.close()
  launcher.stop()
  let reopened = try launcher.start(timeout: 15)
  defer { reopened.close() }
  let restored = try client.history(sessionId: session.id)
  #expect(restored.messages.contains(attached))

  // Inspect the raw desktop frames, where extra fields cannot be silently discarded by Codable.
  let peer = try RawDesktopPeer(launcher, capabilities: ["chat", "events.subscribe"])
  func projectedFrame() throws -> [String: Any] {
    let data = try peer.receive()
    let wire = String(decoding: data, as: UTF8.self)
    #expect(!wire.contains(sentinel) && !wire.contains("selected_skill"))
    return try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
  }
  let beforeAttachment = attached.sequence - 1
  try peer.send(.chat(requestId: "history", action: .history(
    sessionId: session.id, branchId: "main", after: beforeAttachment)))
  let history = try projectedFrame()["result"] as? [String: Any]
  let messages = try #require(history?["messages"] as? [[String: Any]])
  #expect(messages.contains { $0["id"] as? String == attached.id && $0["skillCount"] as? Int == 1 })
  try peer.send(.subscribe(requestId: "subscribe", sessionId: session.id, branchId: "main",
    afterSequence: beforeAttachment))
  #expect(try projectedFrame()["kind"] as? String == "subscribed")
  let event = try projectedFrame()
  #expect(event["kind"] as? String == "event" && event["sequence"] as? UInt64 == attached.sequence)

  try client.submit(sessionId: session.id, text: followUp)
  let followedUp = try awaitHistory(client, sessionId: session.id, after: restored.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  #expect(followedUp.messages.last { $0.role == "assistant" }?.text == "Selected skill context preserved")
  #expect(followedUp.messages.allSatisfy { $0.skillCount == nil })
}
