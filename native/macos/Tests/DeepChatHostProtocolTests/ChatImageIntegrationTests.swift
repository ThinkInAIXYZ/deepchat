import Foundation
import Testing

@testable import DeepChatHostProtocol

private let imageHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: imageHostPath != nil))
func sendsOnlyExplicitImagesToAdoptedVisionModel() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-image-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j3X8AAAAASUVORK5CYII="
  let data = try #require(Data(base64Encoded: png))
  let attachment = ChatImageAttachment(data: data, format: .png)
  let fixture = try LocalChatModel(expectedImage: attachment)
  let launcher = HostLauncher(binaryPath: try #require(imageHostPath),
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
  let endpoint = "http://127.0.0.1:\(fixture.port)/v1"
  let provider = try client.saveProvider(ChatProviderDraft(name: "Image fixture", baseURL: endpoint, modelId: "image-fixture"))
  #expect(!provider.supportsImageInput)
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(cwd: directory.path, model: model)
  func submitImage(_ text: String = "") throws {
    try client.submit(sessionId: session.id, text: text, attachment: attachment)
  }
  func setVision(_ enabled: Bool, window: UInt64? = nil) throws -> ChatProvider {
    try client.saveProvider(ChatProviderDraft(id: provider.id, name: provider.name, baseURL: endpoint,
      modelId: provider.modelId, supportsImageInput: enabled, contextWindow: window))
  }
  let unavailable = HostLauncherError("Choose a model in desktop settings that supports image input.")
  #expect(throws: unavailable) { try submitImage() }
  #expect(provider.contextWindow == 8192)
  #expect(throws: HostLauncherError("Set a model context window large enough for image input.")) {
    _ = try setVision(true)
  }
  let enabled = try setVision(true, window: 32768)
  #expect(enabled.supportsImageInput)
  #expect(enabled.contextWindow == 32768)
  #expect(try client.providers().contains(enabled))
  #expect(throws: HostLauncherError("Select the model again in this conversation to enable image input.")) { try submitImage() }
  #expect(try client.history(sessionId: session.id).messages.isEmpty)
  _ = try client.setSessionModel(sessionId: session.id, model: model)

  #expect(throws: HostLauncherError("Choose a JPEG or PNG image no larger than 1 MiB.")) {
    try client.submit(sessionId: session.id, text: "",
      attachment: ChatImageAttachment(data: data, format: .jpeg))
  }
  let oversized = ChatImageAttachment(data: Data(repeating: 0, count: ChatImageAttachment.maximumBytes + 1), format: .png)
  let refused = try connection.send(.chat(requestId: UUID().uuidString,
    action: .submit(sessionId: session.id, branchId: "main", text: "", attachment: oversized)), timeout: 5)
  #expect(refused == .error(code: .chatFailed, message: "Choose a JPEG or PNG image no larger than 1 MiB."))
  #expect(throws: HostLauncherError("Shorten the caption or choose a model with a larger context window.")) {
    try submitImage(String(repeating: "x", count: 8192))
  }
  #expect(try client.history(sessionId: session.id).messages.isEmpty)

  try client.submit(sessionId: session.id, text: "Wait for cancellation")
  try #require(fixture.waitForPendingRequest())
  #expect(throws: HostLauncherError("Wait for the current response to finish before sending an image.")) { try submitImage() }
  try client.stop(sessionId: session.id)
  let settled = try awaitHistory(client, sessionId: session.id, after: 0) { !$0.isRunning }
  #expect(settled.messages.allSatisfy { $0.imageCount == nil })

  try submitImage()
  let first = try awaitHistory(client, sessionId: session.id, after: settled.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == "Image verified" }
  }
  #expect(first.messages.contains { $0.role == "user" && $0.text.isEmpty && $0.imageCount == 1 })
  try submitImage("Image caption")
  let second = try awaitHistory(client, sessionId: session.id, after: first.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == "Captioned image verified" }
  }
  #expect(second.messages.contains { $0.role == "user" && $0.text == "Image caption" && $0.imageCount == 1 })
  let message = try #require(second.messages.first { $0.imageCount == 1 })
  #expect(throws: HostLauncherError("Select a plain-text message sent by you.")) {
    try withCurrentFixtureHead(client, sessionId: session.id, after: second.through) { head in
      try client.forkForResend(sessionId: session.id, messageId: message.id, expectedHead: head)
    }
  }

  connection.close()
  launcher.stop()
  let reopenedConnection = try launcher.start(timeout: 15)
  defer { reopenedConnection.close() }
  let reopened = try client.history(sessionId: session.id)
  #expect(reopened.messages.filter { $0.imageCount == 1 }.map(\.text) == ["", "Image caption"])
  try submitImage("Image after restart")
  _ = try awaitHistory(client, sessionId: session.id, after: reopened.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == "Reopened image verified" }
  }
  let disabled = try setVision(false)
  #expect(!disabled.supportsImageInput)
  #expect(disabled.contextWindow == 32768)
  #expect(throws: unavailable) { try submitImage() }
}
