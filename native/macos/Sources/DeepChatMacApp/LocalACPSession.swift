import Darwin
import Foundation

/// Only the verified helper is launched here. The helper owns the selected ACP executable and its session.
private final class ACPHelperPipe {
  private let directory: URL
  private let control: FileHandle
  private let pid: pid_t
  private var buffer = Data()

  init(withHost: ((URL) throws -> pid_t) throws -> pid_t) throws {
    let cwd = FileManager.default.temporaryDirectory.appendingPathComponent("dc-acp-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: cwd, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    do {
      let (control, child) = try LocalACPCheck.socketPair()
      defer { try? child.close() }
      pid = try withHost { try LocalACPCheck.spawn($0, arguments: ["acp-session"], input: child, output: nil,
        cwd: cwd, ownProcessGroup: true) }
      self.control = control
      directory = cwd
    } catch {
      try? FileManager.default.removeItem(at: cwd)
      throw error
    }
  }

  deinit {
    defer { try? FileManager.default.removeItem(at: directory) }
    try? control.close()
    // Keep our direct child waitable until after the final group signal. Its PID cannot be recycled in between.
    for signal in [Int32(0), SIGTERM] {
      if signal != 0 { _ = kill(-pid, signal) }
      let deadline = ProcessInfo.processInfo.systemUptime + 0.4
      while ProcessInfo.processInfo.systemUptime < deadline {
        var info = siginfo_t()
        let status = waitid(P_PID, id_t(pid), &info, WEXITED | WNOHANG | WNOWAIT)
        if status == -1 && errno == ECHILD { return }
        if status == 0 && info.si_pid == pid { break }
        Thread.sleep(forTimeInterval: 0.02)
      }
    }
    _ = kill(-pid, SIGKILL)
    while waitpid(pid, nil, 0) == -1 && errno == EINTR {}
  }

  func write(_ request: some Encodable) throws {
    var line = try JSONEncoder().encode(request)
    line.append(0x0a)
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    try line.withUnsafeBytes { bytes in
      var offset = 0
      while offset < bytes.count {
        let count = send(control.fileDescriptor, bytes.baseAddress!.advanced(by: offset), bytes.count - offset, MSG_DONTWAIT)
        if count > 0 {
          offset += count
          continue
        }
        guard count < 0, errno == EINTR || errno == EAGAIN, ProcessInfo.processInfo.systemUptime < deadline else { throw ACPCheckError.failed }
        var socket = pollfd(fd: control.fileDescriptor, events: Int16(POLLOUT), revents: 0)
        _ = poll(&socket, 1, 25)
      }
    }
  }

  /// Each call waits briefly so Stop, app termination, or an idle peer's exit can be observed.
  func nextLine(limit: Int) throws -> Data? {
    if let end = buffer.firstIndex(of: 0x0a) { return try takeLine(end, limit: limit) }
    guard buffer.count < limit else { throw ACPCheckError.failed }
    var socket = pollfd(fd: control.fileDescriptor, events: Int16(POLLIN), revents: 0)
    let ready = poll(&socket, 1, 50)
    if ready == 0 || (ready < 0 && errno == EINTR) { return nil }
    var bytes = [UInt8](repeating: 0, count: min(32 * 1024, limit - buffer.count))
    let count = recv(control.fileDescriptor, &bytes, bytes.count, MSG_DONTWAIT)
    if count < 0 && (errno == EINTR || errno == EAGAIN) { return nil }
    guard count > 0 else { throw ACPCheckError.failed }
    buffer.append(contentsOf: bytes.prefix(count))
    guard let end = buffer.firstIndex(of: 0x0a) else { return nil }
    return try takeLine(end, limit: limit)
  }

  private func takeLine(_ end: Data.Index, limit: Int) throws -> Data {
    guard end - buffer.startIndex < limit else { throw ACPCheckError.failed }
    let line = Data(buffer[..<end])
    buffer.removeSubrange(...end)
    return line
  }
}

/// The worker owns the socket and child. UI commands and shutdown are synchronized by `lock`.
final class LocalACPSession: @unchecked Sendable {
  struct Open: Encodable {
    let type = "open"
    let productHome: String
    let executable: String
    let identity: SelectedACPExecutable.Identity
    let agentId: String
    let conversationId: String
  }
  struct OpenSpec: Encodable {
    let type = "openSpec"
    let command: String
    let args: [String]
    let env: [String: String]
    let cwd: String
    let productHome: String
    let agentId: String
    let conversationId: String
  }
  struct CheckSpec: Encodable {
    let type = "checkSpec"
    let command: String
    let args: [String]
    let env: [String: String]
    let cwd: String
  }
  struct PermissionOption: Decodable, Equatable, Identifiable, Sendable {
    let optionId: String
    let name: String
    let kind: String
    var id: String { optionId }
  }
  struct Command: Encodable {
    let type: String
    var turnId: String? = nil
    var text: String? = nil
    var requestId: String? = nil
    var optionId: String? = nil
  }
  struct Reply: Decodable {
    enum Status: String, Decodable {
      case ready, failed, timedOut, completed, cancelled, unknown, delta, toolActivity, permissionRequest
    }
    let status: Status
    let turnId: String?
    let text: String?
    let stopReason: String?
    let agentName: String?
    let agentVersion: String?
    let message: String?
    let callId: String?
    let title: String?
    let kind: String?
    let toolStatus: String?
    let detail: String?
    let requestId: String?
    let toolCallId: String?
    let options: [PermissionOption]?
  }
  enum Event: Equatable {
    case ready(agentName: String?, agentVersion: String?)
    case setupTimedOut
    case setupFailed(String?)
    case delta(String, String)
    case toolActivity(turnID: String, callID: String, title: String?, kind: String, status: String, detail: String?)
    case permissionRequest(
      requestID: String,
      turnID: String,
      toolCallID: String,
      title: String,
      kind: String,
      detail: String?,
      options: [PermissionOption]
    )
    case completed(String, String, String)
    case cancelled(String)
    case failed(String, String?)
    case disconnected
  }
  static let maximumPromptBytes = 32 * 1024
  static let maximumSpecPromptBytes = 256 * 1024
  static let maximumReplyBytes = 256 * 1024
  static let maximumSpecReplyBytes = 1024 * 1024
  private let lock = NSLock()
  private var outbound: [Command] = []
  private var closing = false
  private let done = DispatchGroup()

  func start(agent: SelectedACPExecutable, agentID: UUID, conversationID: UUID, productHome: URL,
    withHost: @escaping ((URL) throws -> pid_t) throws -> pid_t = LocalHost.withHostExecutable,
    event: @escaping (Event) -> Void) {
    done.enter()
    DispatchQueue.global(qos: .userInitiated).async {
      defer {
        event(.disconnected)
        self.done.leave()
      }
      do {
        guard let home = realpath(productHome.path, nil) else { return }
        defer { free(home) }
        let pipe = try ACPHelperPipe(withHost: withHost)
        try agent.withExecutable { executable in
          try pipe.write(Open(productHome: String(cString: home), executable: executable.path, identity: agent.identity,
            agentId: agentID.uuidString.lowercased(), conversationId: conversationID.uuidString.lowercased()))
        }
        try self.run(pipe, setupTimeout: 15, isSpec: false, event: event)
      } catch { return }
    }
  }

  func start(
    spec: ACPLaunchSpec,
    agentID: UUID,
    conversationID: UUID,
    productHome: URL,
    withHost: @escaping ((URL) throws -> pid_t) throws -> pid_t = LocalHost.withHostExecutable,
    event: @escaping (Event) -> Void
  ) {
    done.enter()
    DispatchQueue.global(qos: .userInitiated).async {
      defer {
        event(.disconnected)
        self.done.leave()
      }
      do {
        guard let home = realpath(productHome.path, nil) else { return }
        defer { free(home) }
        let pipe = try ACPHelperPipe(withHost: withHost)
        try pipe.write(OpenSpec(
          command: spec.command,
          args: spec.args,
          env: spec.env,
          cwd: spec.cwd,
          productHome: String(cString: home),
          agentId: agentID.uuidString.lowercased(),
          conversationId: conversationID.uuidString.lowercased()
        ))
        try self.run(pipe, setupTimeout: 95, isSpec: true, event: event)
      } catch { return }
    }
  }

  static func checkSpec(
    _ spec: ACPLaunchSpec,
    timeout: TimeInterval = 60,
    withHost: @escaping ((URL) throws -> pid_t) throws -> pid_t = LocalHost.withHostExecutable,
    completion: @escaping @MainActor @Sendable (ACPCheckProbeResult) -> Void
  ) -> Progress {
    let progress = Progress(totalUnitCount: 1)
    DispatchQueue.global(qos: .userInitiated).async {
      let result: ACPCheckProbeResult
      do {
        let pipe = try ACPHelperPipe(withHost: withHost)
        try pipe.write(CheckSpec(command: spec.command, args: spec.args, env: spec.env, cwd: spec.cwd))
        let deadline = ProcessInfo.processInfo.systemUptime + timeout
        var resolved: ACPCheckProbeResult?
        while ProcessInfo.processInfo.systemUptime < deadline {
          if progress.isCancelled {
            try? pipe.write(Command(type: "close"))
            resolved = .cancelled
            break
          }
          guard let line = try pipe.nextLine(limit: 64 * 1024) else { continue }
          let reply = try JSONDecoder().decode(Reply.self, from: line)
          switch reply.status {
          case .ready:
            resolved = .ready(agentName: reply.agentName, agentVersion: reply.agentVersion)
          case .timedOut:
            resolved = .timedOut
          default:
            let detail = reply.message?.trimmingCharacters(in: .whitespacesAndNewlines)
            resolved = .failed(
              detail.flatMap { $0.isEmpty ? nil : $0 } ?? AppPreferences.localized(
                "Could not establish an ACP v1 handshake. Check that the command is installed and accepts ACP over stdio.",
                zh: "未能完成 ACP v1 握手，请确认命令已安装且支持通过 stdio 进行 ACP 通信。"
              )
            )
          }
          break
        }
        result = resolved ?? .timedOut
      } catch {
        result = progress.isCancelled
          ? .cancelled
          : .failed(AppPreferences.localized(
            "Failed to launch the ACP process. Verify command path and runtime (e.g. Node/npx or uvx).",
            zh: "无法启动 ACP 进程，请检查启动命令路径及运行环境（如 Node/npx 或 uvx）。"
          ))
      }
      DispatchQueue.main.async {
        completion(progress.isCancelled ? .cancelled : result)
      }
    }
    return progress
  }

  func prompt(_ text: String, turnID: UUID) {
    enqueue(Command(type: "prompt", turnId: turnID.uuidString.lowercased(), text: text))
  }
  func cancel(_ turnID: UUID) { enqueue(Command(type: "cancel", turnId: turnID.uuidString.lowercased())) }
  func respondPermission(requestID: String, optionID: String?) {
    enqueue(Command(type: "permissionResponse", requestId: requestID, optionId: optionID))
  }
  func close() { lock.lock(); closing = true; lock.unlock() }
  func closeAndWait() { close(); done.wait() }

  private func enqueue(_ command: Command) {
    lock.lock(); defer { lock.unlock() }
    if !closing { outbound.append(command) }
  }
  private func commands(ready: Bool) -> (closing: Bool, commands: [Command]) {
    lock.lock(); defer { lock.unlock() }
    if !ready { return (closing, []) }
    let commands = outbound
    outbound.removeAll()
    return (closing, commands)
  }

  private func run(_ pipe: ACPHelperPipe, setupTimeout: TimeInterval, isSpec: Bool, event: (Event) -> Void) throws {
    let maxPromptBytes = isSpec ? Self.maximumSpecPromptBytes : Self.maximumPromptBytes
    let maxReplyBytes = isSpec ? Self.maximumSpecReplyBytes : Self.maximumReplyBytes
    let turnTimeout: TimeInterval = isSpec ? 610 : 130
    let lineLimit = isSpec ? 4 * 1024 * 1024 : 2 * 1024 * 1024
    var ready = false
    var turn: String?
    var received = 0
    var deadline = ProcessInfo.processInfo.systemUptime + setupTimeout
    while ProcessInfo.processInfo.systemUptime < deadline {
      let pending = commands(ready: ready)
      if pending.closing { try pipe.write(Command(type: "close")); return }
      for command in pending.commands {
        if command.type == "prompt", turn == nil {
          guard let text = command.text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
            text.utf8.count <= maxPromptBytes else { throw ACPCheckError.failed }
          turn = command.turnId
          received = 0
          deadline = ProcessInfo.processInfo.systemUptime + turnTimeout
        } else if command.type == "cancel", command.turnId == turn {
          deadline = min(deadline, ProcessInfo.processInfo.systemUptime + 6)
        } else if command.type == "permissionResponse", turn != nil {
          deadline = max(deadline, ProcessInfo.processInfo.systemUptime + turnTimeout)
        } else { continue }
        try pipe.write(command)
      }
      guard let line = try pipe.nextLine(limit: lineLimit) else { continue }
      let reply = try JSONDecoder().decode(Reply.self, from: line)
      if !ready, reply.status == .timedOut, reply.turnId == nil { event(.setupTimedOut); return }
      if !ready, reply.status == .failed, reply.turnId == nil { event(.setupFailed(reply.message)); return }
      if !ready, reply.status == .ready, reply.turnId == nil {
        ready = true
        deadline = .infinity
        event(.ready(agentName: reply.agentName, agentVersion: reply.agentVersion))
        continue
      }
      guard ready, let id = turn, reply.turnId == id else { throw ACPCheckError.failed }
      switch reply.status {
      case .delta:
        guard let text = reply.text, text.utf8.count <= maxReplyBytes - received else { throw ACPCheckError.failed }
        received += text.utf8.count
        event(.delta(id, text))
        continue
      case .toolActivity:
        guard let callID = reply.callId, !callID.isEmpty else { continue }
        event(.toolActivity(
          turnID: id,
          callID: callID,
          title: reply.title,
          kind: reply.kind ?? "other",
          status: reply.toolStatus ?? "running",
          detail: reply.detail
        ))
        continue
      case .permissionRequest:
        guard let requestID = reply.requestId, !requestID.isEmpty,
          let options = reply.options, !options.isEmpty else { continue }
        deadline = max(deadline, ProcessInfo.processInfo.systemUptime + 310)
        event(.permissionRequest(
          requestID: requestID,
          turnID: id,
          toolCallID: reply.toolCallId ?? "tool",
          title: reply.title ?? "Permission Request",
          kind: reply.kind ?? "other",
          detail: reply.detail,
          options: options
        ))
        continue
      case .completed:
        guard let text = reply.text, text.utf8.count <= maxReplyBytes, let reason = reply.stopReason,
          ["end_turn", "max_tokens", "max_turn_requests", "refusal"].contains(reason) else { throw ACPCheckError.failed }
        event(.completed(id, text, reason))
      case .failed:
        event(.failed(id, reply.message))
        if !isSpec { return }
      case .cancelled: event(.cancelled(id))
      default: throw ACPCheckError.failed
      }
      turn = nil
      deadline = .infinity
    }
    throw ACPCheckError.timedOut
  }
}
