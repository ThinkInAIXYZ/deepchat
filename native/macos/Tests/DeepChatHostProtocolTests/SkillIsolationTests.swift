import Foundation
import Testing

@testable import DeepChatHostProtocol

private let skillsHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: skillsHostPath != nil))
func desktopDoesNotDiscoverOrActivateUnselectedSkills() throws {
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
    guard let text = users.last(where: { $0 == plain || $0 == reference }) else { return "Fixture" }
    let tools = payload?["tools"] as? [[String: Any]] ?? []
    guard !forbidden.contains(where: request.contains), tools.isEmpty else {
      return "Unexpected automatic skill context or tools"
    }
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
}
