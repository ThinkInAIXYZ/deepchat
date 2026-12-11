import Darwin
import Foundation
import Testing

@testable import DeepChatHostProtocol

private let documentHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: documentHostPath != nil))
func sendsExplicitDocumentSnapshotsWithoutExposingTheirContentsInDesktopProjections() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-document-\(UUID().uuidString.prefix(8))")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let sentinel = "private-document-fixture-" + UUID().uuidString
  let document = ChatDocumentAttachment(text: "\(sentinel) 雪 & </attached_text>")
  let fixture = try LocalChatModel(expectedDocument: "\(sentinel) 雪 &amp; &lt;/attached_text&gt;")
  let launcher = HostLauncher(binaryPath: try #require(documentHostPath),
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
  let provider = try client.saveProvider(ChatProviderDraft(name: "Document fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1", modelId: "document-fixture"))
  let session = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  func submitRaw(text: String = "", document: ChatDocumentAttachment, image: ChatImageAttachment? = nil) throws -> HostResponse {
    try connection.send(.chat(requestId: UUID().uuidString, action: .submit(
      sessionId: session.id, branchId: "main", text: text, attachment: image, document: document)), timeout: 5)
  }
  let invalid = HostResponse.error(code: .chatFailed,
    message: "Choose a non-empty UTF-8 text document no larger than 8 KiB.")
  #expect(try submitRaw(document: ChatDocumentAttachment(text: sentinel + "\0")) == invalid)
  #expect(try submitRaw(document: ChatDocumentAttachment(text: String(repeating: "雪", count: 2731))) == invalid)
  #expect(try submitRaw(document: document, image: ChatImageAttachment(data: Data(), format: .png)) ==
    .error(code: .chatFailed, message: "Send one attachment at a time."))
  #expect(try submitRaw(text: String(repeating: "x", count: 8192), document: document) ==
    .error(code: .chatFailed, message: "Choose a shorter document or caption, or a model with a larger context window."))
  #expect(try client.history(sessionId: session.id).messages.isEmpty)

  try client.submit(sessionId: session.id, text: "Wait for cancellation")
  try #require(fixture.waitForPendingRequest())
  #expect(throws: HostLauncherError("Wait for the current response to finish before sending a document.")) {
    try client.submit(sessionId: session.id, text: "", document: document)
  }
  try client.stop(sessionId: session.id)
  let settled = try awaitHistory(client, sessionId: session.id, after: 0) { !$0.isRunning }
  #expect(settled.messages.allSatisfy { $0.documentCount == nil })

  try client.submit(sessionId: session.id, text: "", document: document)
  let completed = try awaitHistory(client, sessionId: session.id, after: settled.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == "Document verified" }
  }
  let attachment = try #require(completed.messages.first { $0.documentCount == 1 })
  let reply = try #require(completed.messages.last { $0.text == "Document verified" })
  #expect(attachment.role == "user" && attachment.text.isEmpty && attachment.canForkForResend == false)
  #expect(throws: HostLauncherError("Select a plain-text message sent by you.")) {
    try withCurrentFixtureHead(client, sessionId: session.id, after: completed.through) { head in
      try client.forkForResend(sessionId: session.id, messageId: attachment.id, expectedHead: head)
    }
  }
  #expect(throws: HostLauncherError("Select a completed reply to a single plain-text message that you sent.")) {
    try withCurrentFixtureHead(client, sessionId: session.id, after: completed.through) { head in
      try client.forkForRetry(sessionId: session.id, assistantMessageId: reply.id, expectedHead: head)
    }
  }

  connection.close()
  launcher.stop()
  let reopened = try launcher.start(timeout: 15)
  defer { reopened.close() }
  let restored = try client.history(sessionId: session.id)
  #expect(restored.messages.contains(attachment))
  try checkDocumentWireProjection(launcher, sessionId: session.id, attachment: attachment, sentinel: sentinel)

  try client.submit(sessionId: session.id, text: "Follow up on the document")
  let followedUp = try awaitHistory(client, sessionId: session.id, after: restored.through) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" && $0.text == "Document verified" }
  }
  #expect(followedUp.messages.allSatisfy { $0.documentCount == nil })
}

/// Inspect the actual frames, not a Swift projection that discards unknown fields.
private func checkDocumentWireProjection(
  _ launcher: HostLauncher, sessionId: String, attachment: ChatMessage, sentinel: String
) throws {
  let fd = socket(AF_UNIX, SOCK_STREAM, 0)
  try #require(fd >= 0)
  let socketFile = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
  var timeout = timeval(tv_sec: 5, tv_usec: 0)
  try #require(setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)) == 0)
  var address = sockaddr_un()
  address.sun_family = sa_family_t(AF_UNIX)
  let path = Array(launcher.socketPath.utf8)
  try #require(path.count < MemoryLayout.size(ofValue: address.sun_path))
  withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: path) }
  let connected = withUnsafePointer(to: &address) {
    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
      Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
    }
  }
  try #require(connected == 0)
  func readExactly(_ count: Int) throws -> Data {
    var data = Data()
    while data.count < count {
      let part = try #require(try socketFile.read(upToCount: count - data.count))
      try #require(!part.isEmpty)
      data.append(part)
    }
    return data
  }
  func receive() throws -> [String: Any] {
    let header = try readExactly(4)
    let length = header.reduce(0) { ($0 << 8) | Int($1) }
    try #require(length <= HostProtocol.maxFrameBytes)
    let frame = try readExactly(length)
    let wire = String(decoding: frame, as: UTF8.self)
    #expect(!wire.contains(sentinel))
    #expect(!wire.contains("attached_text"))
    return try #require(JSONSerialization.jsonObject(with: frame) as? [String: Any])
  }
  try socketFile.write(contentsOf: FrameCodec.encode(HostRequest.handshake(HandshakeRequest(
    productVersion: "test", nonce: UUID().uuidString, capabilityScope: ["chat", "events.subscribe"], token: launcher.token))))
  #expect(try receive()["kind"] as? String == "handshake")
  try socketFile.write(contentsOf: FrameCodec.encode(HostRequest.chat(requestId: "history",
    action: .history(sessionId: sessionId, branchId: "main", after: attachment.sequence - 1))))
  let history = try receive()
  let result = try #require(history["result"] as? [String: Any])
  let messages = try #require(result["messages"] as? [[String: Any]])
  #expect(messages.contains { $0["id"] as? String == attachment.id && $0["documentCount"] as? Int == 1 })
  try socketFile.write(contentsOf: FrameCodec.encode(HostRequest.subscribe(requestId: "subscribe",
    sessionId: sessionId, branchId: "main", afterSequence: attachment.sequence - 1)))
  #expect(try receive()["kind"] as? String == "subscribed")
  let event = try receive()
  #expect(event["kind"] as? String == "event")
  #expect(event["sequence"] as? UInt64 == attachment.sequence)
}
