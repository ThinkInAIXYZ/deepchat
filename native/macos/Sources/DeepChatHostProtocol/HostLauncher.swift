import Foundation

#if canImport(Darwin)
  import Darwin
#endif

public struct HostLauncherError: Error, Equatable, CustomStringConvertible {
  public let description: String
  public init(_ description: String) { self.description = description }
}

/// Manages the lifetime of a `deepchat-dim-host` child process:
/// writes the capability token on stdin, waits for the socket, and shuts the
/// host down by closing stdin. One instance manages one host process.
public final class HostLauncher {
  public let binaryPath: String
  public let socketPath: String
  let token: String
  private let appServerArguments: [String]?
  private var process: Process?
  private var stdinPipe: Pipe?
  private var socketIdentity: SocketIdentity?

  /// Supply app-server arguments (including a separate `--unix` listener and
  /// profile options) to enable the runtime. Use a private directory for both
  /// sockets. The default starts the standalone probe.
  public init(binaryPath: String, socketPath: String, appServerArguments: [String]? = nil) {
    self.binaryPath = binaryPath
    self.socketPath = socketPath
    self.appServerArguments = appServerArguments
    self.token = HostToken.generate()
  }

  public var isRunning: Bool { process?.isRunning ?? false }
  var processIdentifier: Int32? { process?.processIdentifier }

  /// Starts the host and waits until it accepts connections.
  /// Throws `HostLauncherError` if the path is taken, the host exits early, or the
  /// socket does not appear within `timeout`. A failed start leaves no child behind.
  /// `onExit` runs on a background thread, including on normal shutdown or startup failure.
  public func start(
    timeout: TimeInterval = 5.0, onExit: (@Sendable () -> Void)? = nil
  ) throws -> HostConnection {
    guard process == nil else { throw HostLauncherError("Host is already running") }
    guard timeout.isFinite, timeout > 0 else { throw HostLauncherError("Invalid startup timeout") }
    guard socketPath.hasPrefix("/"), socketPath.utf8.count < 104 else {
      throw HostLauncherError("Invalid desktop socket path")
    }
    guard !Self.pathExists(socketPath) else { throw HostLauncherError.socketAlreadyExists }

    let stdinPipe = Pipe()
    let process = Process()
    process.executableURL = URL(fileURLWithPath: binaryPath)
    if let appServerArguments {
      process.arguments = ["app-server", "--deepchat-desktop-socket", socketPath]
        + appServerArguments
    } else {
      process.arguments = ["desktop-server", "--socket", socketPath]
    }
    process.standardInput = stdinPipe
    if let onExit { process.terminationHandler = { _ in onExit() } }
    // Upstream diagnostics can quote provider responses. The desktop API returns redacted errors.
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    // A host that exits before reading the token must not kill the app with SIGPIPE.
    _ = fcntl(stdinPipe.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
    do {
      try process.run()
    } catch {
      throw HostLauncherError("Unable to launch desktop host: \(error.localizedDescription)")
    }
    self.process = process
    self.stdinPipe = stdinPipe
    do {
      try stdinPipe.fileHandleForWriting.write(contentsOf: Data("\(token)\n".utf8))
      return try waitForSocket(process: process, timeout: timeout)
    } catch {
      abandon(process)
      throw error
    }
  }

  private func waitForSocket(process: Process, timeout: TimeInterval) throws -> HostConnection {
    let deadline = ProcessInfo.processInfo.systemUptime + timeout
    var lastError: Error = HostLauncherError("Desktop socket never became reachable")
    repeat {
      guard process.isRunning else {
        throw HostLauncherError("Host exited with status \(process.terminationStatus)")
      }
      let remaining = deadline - ProcessInfo.processInfo.systemUptime
      guard remaining > 0 else { break }
      do {
        let identity = Self.socketIdentity(at: socketPath)
        let connection = try HostConnection(socketPath: socketPath, connectTimeout: remaining)
        if let identity, Self.socketIdentity(at: socketPath) == identity {
          socketIdentity = identity
          return connection
        }
        connection.close()
        throw HostLauncherError("Desktop socket changed during startup")
      } catch {
        lastError = error
        Thread.sleep(forTimeInterval: min(0.02, max(0.001, remaining)))
      }
    } while ProcessInfo.processInfo.systemUptime < deadline
    throw HostLauncherError("Desktop host startup timed out: \(lastError)")
  }

  /// Authenticates the connection using the token provisioned to the child host.
  public func handshake(
    _ connection: HostConnection,
    productVersion: String = "1.0.0",
    capabilityScope: [String] = ["ping"],
    timeout: TimeInterval = 5.0
  ) throws -> HandshakeResponse {
    let nonce = UUID().uuidString.lowercased()
    let response: HostResponse
    do {
      response = try connection.send(
        .handshake(
          HandshakeRequest(
            productVersion: productVersion,
            nonce: nonce,
            capabilityScope: capabilityScope,
            token: token)),
        timeout: timeout)
    } catch HostConnectionError.timedOut {
      throw HostLauncherError("Desktop host handshake timed out")
    } catch {
      throw HostLauncherError("Desktop host handshake failed: \(error)")
    }
    guard case .handshake(let handshake) = response else {
      if case .error(let code, let message) = response {
        throw HostLauncherError("Handshake failed (\(code.rawValue)): \(message)")
      }
      throw HostLauncherError("Unexpected handshake response")
    }
    guard handshake.protocolVersion == HostProtocol.version else {
      throw HostLauncherError("Desktop host returned an unsupported protocol version")
    }
    guard handshake.nonce == nonce else {
      throw HostLauncherError("Desktop host returned an unexpected handshake nonce")
    }
    return handshake
  }

  /// Opens a dedicated branch stream. Closing it unsubscribes without touching the
  /// normal request connection. The cursor is the highest sequence applied in this generation.
  /// The timeout applies to connect, handshake, and subscription acknowledgment separately.
  public func subscribe(
    sessionId: String, branchId: String, afterSequence: UInt64,
    productVersion: String = "1.0.0", timeout: TimeInterval = 5.0, generation: UInt64? = nil
  ) throws -> HostEventSubscription {
    guard isRunning else { throw HostLauncherError("Host is not running") }
    guard afterSequence < UInt64.max else { throw HostSubscriptionError.invalidCursor }
    let connection = try HostConnection(socketPath: socketPath, connectTimeout: timeout)
    do {
      let handshake = try handshake(
        connection, productVersion: productVersion, capabilityScope: ["events.subscribe"],
        timeout: timeout)
      guard handshake.capabilities.contains("events.subscribe"),
        handshake.supportsChatGeneration(generation) else {
        throw HostSubscriptionError.unsupported
      }
      let requestId = UUID().uuidString.lowercased()
      let response = try connection.send(
        .subscribe(
          requestId: requestId, sessionId: sessionId, branchId: branchId,
          afterSequence: afterSequence, generation: generation),
        timeout: timeout)
      switch response {
      case .subscribed(let replyId, let id, let next)
        where replyId == requestId && !id.isEmpty && next == afterSequence + 1:
        return HostEventSubscription(id: id, nextSequence: next, connection: connection)
      case .error(let code, let message):
        throw HostSubscriptionError.rejected(code: code, message: message)
      default:
        throw HostSubscriptionError.unexpectedFrame
      }
    } catch {
      connection.close()
      throw error
    }
  }

  /// Closes stdin so the host shuts down. Escalates from terminate to kill after
  /// the timeout, then removes only a Unix socket at the launcher's path.
  public func stop(timeout: TimeInterval = 2.0) {
    guard let process else { return }
    try? stdinPipe?.fileHandleForWriting.close()
    if !waitForExit(process, timeout: timeout) {
      process.terminate()
      if !waitForExit(process, timeout: min(1.0, timeout)) {
        _ = kill(process.processIdentifier, SIGKILL)
        _ = waitForExit(process, timeout: 1.0)
      }
    }
    self.process = nil
    self.stdinPipe = nil
    removeOwnedSocket()
  }

  private func abandon(_ process: Process) {
    try? stdinPipe?.fileHandleForWriting.close()
    if process.isRunning {
      process.terminate()
      if !waitForExit(process, timeout: 0.5) {
        _ = kill(process.processIdentifier, SIGKILL)
        _ = waitForExit(process, timeout: 1.0)
      }
    }
    self.process = nil
    self.stdinPipe = nil
    removeOwnedSocket()
  }

  private func waitForExit(_ process: Process, timeout: TimeInterval) -> Bool {
    let deadline = ProcessInfo.processInfo.systemUptime + max(0, timeout)
    while process.isRunning, ProcessInfo.processInfo.systemUptime < deadline {
      Thread.sleep(forTimeInterval: 0.01)
    }
    return !process.isRunning
  }

  private static func pathExists(_ path: String) -> Bool {
    var info = stat()
    return lstat(path, &info) == 0
  }

  private struct SocketIdentity: Equatable {
    let device: dev_t
    let inode: ino_t
  }

  private static func socketIdentity(at path: String) -> SocketIdentity? {
    var info = stat()
    guard lstat(path, &info) == 0, (info.st_mode & S_IFMT) == S_IFSOCK,
      info.st_uid == geteuid() else { return nil }
    return SocketIdentity(device: info.st_dev, inode: info.st_ino)
  }

  private func removeOwnedSocket() {
    defer { socketIdentity = nil }
    guard let socketIdentity, Self.socketIdentity(at: socketPath) == socketIdentity else { return }
    try? FileManager.default.removeItem(atPath: socketPath)
  }

  deinit { stop() }
}

extension HostLauncherError {
  public static var socketAlreadyExists: Self { HostLauncherError("Socket path already exists") }
}
