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
    modelId: "fixture", apiKey: "test-credential"))
  #expect(try client.providers().contains(provider))
  #expect(throws: HostLauncherError("Enter an API key to change the provider's base URL.")) {
    try client.saveProvider(ChatProviderDraft(
      id: provider.id, name: provider.name, baseURL: "http://127.0.0.1:1/v1",
      modelId: provider.modelId))
  }
  let session = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  let initial = try client.history(sessionId: session.id)
  #expect(!initial.isRunning)
  try client.submit(sessionId: session.id, text: "Hello from Swift")
  _ = try awaitHistory(client, sessionId: session.id, after: initial.through) {
    $0.isRunning && $0.liveText == "Hello from the fixture"
  }
  fixture.finishFirstReply()
  let reply = try awaitHistory(client, sessionId: session.id, after: initial.through) {
    $0.messages.contains { $0.role == "assistant" && $0.text == "Hello from the fixture" }
      && !$0.isRunning
  }
  #expect(reply.messages.contains { $0.role == "user" && $0.text == "Hello from Swift" })

  try client.submit(sessionId: session.id, text: "Wait for cancellation")
  try #require(fixture.waitForPendingRequest())
  _ = try awaitHistory(client, sessionId: session.id, after: reply.through) { $0.isRunning }
  try client.stop(sessionId: session.id)
  _ = try awaitHistory(client, sessionId: session.id, after: reply.through) { !$0.isRunning }

  let failedSession = try client.createSession(cwd: directory.path,
    model: ChatModel(providerId: provider.id, modelId: provider.modelId))
  try client.submit(sessionId: failedSession.id, text: "Force a model error")
  let failure = try awaitHistory(client, sessionId: failedSession.id, after: 0) {
    $0.failure != nil && !$0.isRunning
  }
  #expect(failure.failure?.contains("fixture-private-error-detail") == false)
  requests.close()
  launcher.stop()

  let reopened = HostLauncher(binaryPath: try #require(hostPath), socketPath: desktopPath,
    appServerArguments: arguments)
  defer { reopened.stop() }
  try reopened.start(timeout: 15).close()
  let restored = DesktopChatClient(launcher: reopened)
  #expect(try restored.sessions().contains { $0.id == session.id })
  #expect(try restored.providers().contains(provider))
  let restoredHistory = try restored.history(sessionId: session.id)
  #expect(restoredHistory.messages.contains { $0.role == "assistant" && $0.text == "Hello from the fixture" })
  #expect(restoredHistory.messages.contains { $0.role == "user" && $0.text == "Wait for cancellation" })
  #expect(!restoredHistory.isRunning)
}

private func awaitHistory(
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
private final class LocalChatModel: @unchecked Sendable {
  var port: UInt16 { listener.port!.rawValue } // Established during initialization.
  private let listener: NWListener
  private let queue = DispatchQueue(label: "chat-test-model")
  private let pendingRequest = DispatchSemaphore(value: 0)
  private var pending: [NWConnection] = []
  private var finishReply: (() -> Void)?

  init() throws {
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

  func waitForPendingRequest() -> Bool { pendingRequest.wait(timeout: .now() + 8) == .success }

  func finishFirstReply() {
    queue.sync {
      finishReply?()
      finishReply = nil
    }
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
        let body = String(decoding: bytes[split.upperBound...], as: UTF8.self)
        if body.contains("Wait for cancellation") {
          self.pending.append(connection)
          self.pendingRequest.signal()
          return
        }
        if body.contains("Force a model error") {
          let message = #"{"error":{"message":"fixture-private-error-detail"}}"#
          let response = "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: \(message.utf8.count)\r\nConnection: close\r\n\r\n" + message
          connection.send(content: Data(response.utf8), completion: .contentProcessed { _ in connection.cancel() })
          return
        }
        let delta = """
          data: {"id":"fixture","object":"chat.completion.chunk","created":0,"model":"fixture","choices":[{"index":0,"delta":{"role":"assistant","content":"Hello from the fixture"},"finish_reason":null}]}


          """
        let ending = """
          data: {"id":"fixture","object":"chat.completion.chunk","created":0,"model":"fixture","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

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
