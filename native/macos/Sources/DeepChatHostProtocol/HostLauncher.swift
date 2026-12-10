import Foundation

#if canImport(Darwin)
  import Darwin
#endif

public struct HostLauncherError: Error, Equatable, CustomStringConvertible {
  public let description: String
  public init(_ description: String) { self.description = description }
}

/// Manages the lifetime of a `deepchat-dim-host desktop-server` child process:
/// writes the capability token on stdin, waits for the socket, and shuts the
/// host down by closing stdin. One instance manages one host process.
public final class HostLauncher {
  public let binaryPath: String
  public let socketPath: String
  let token: String
  private var process: Process?
  private var stdinPipe: Pipe?

  public init(binaryPath: String, socketPath: String) {
    self.binaryPath = binaryPath
    self.socketPath = socketPath
    self.token = HostToken.generate()
  }

  public var isRunning: Bool { process?.isRunning ?? false }

  /// Starts the host and waits until it accepts connections.
  /// Throws `HostLauncherError` if the path is taken, the host exits early, or the
  /// socket does not appear within `timeout`. A failed start leaves no child behind.
  public func start(timeout: TimeInterval = 5.0) throws -> HostConnection {
    guard process == nil else { throw HostLauncherError("Host is already running") }
    guard timeout.isFinite, timeout > 0 else { throw HostLauncherError("Invalid startup timeout") }
    guard socketPath.hasPrefix("/"), socketPath.utf8.count < 104 else {
      throw HostLauncherError("Invalid desktop socket path")
    }
    guard !Self.pathExists(socketPath) else { throw HostLauncherError.socketAlreadyExists }

    let stdinPipe = Pipe()
    let process = Process()
    process.executableURL = URL(fileURLWithPath: binaryPath)
    process.arguments = ["desktop-server", "--socket", socketPath]
    process.standardInput = stdinPipe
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
    let deadline = Date(timeIntervalSinceNow: timeout)
    var lastError: Error = HostLauncherError("Desktop socket never became reachable")
    repeat {
      guard process.isRunning else {
        throw HostLauncherError("Host exited with status \(process.terminationStatus)")
      }
      let remaining = deadline.timeIntervalSinceNow
      guard remaining > 0 else { break }
      do {
        return try HostConnection(socketPath: socketPath, connectTimeout: remaining)
      } catch {
        lastError = error
        Thread.sleep(forTimeInterval: min(0.02, max(0.001, remaining)))
      }
    } while Date() < deadline
    throw HostLauncherError("Desktop host startup timed out: \(lastError)")
  }

  /// Sends the handshake; the token proves the client is the launcher's child.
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
    Self.removeSocketIfPresent(socketPath)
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
    Self.removeSocketIfPresent(socketPath)
  }

  private func waitForExit(_ process: Process, timeout: TimeInterval) -> Bool {
    let deadline = Date(timeIntervalSinceNow: max(0, timeout))
    while process.isRunning, Date() < deadline {
      Thread.sleep(forTimeInterval: 0.01)
    }
    return !process.isRunning
  }

  private static func pathExists(_ path: String) -> Bool {
    var info = stat()
    return lstat(path, &info) == 0
  }

  private static func removeSocketIfPresent(_ path: String) {
    var info = stat()
    guard lstat(path, &info) == 0, (info.st_mode & S_IFMT) == S_IFSOCK else { return }
    try? FileManager.default.removeItem(atPath: path)
  }

  deinit { stop() }
}

extension HostLauncherError {
  public static var socketAlreadyExists: Self { HostLauncherError("Socket path already exists") }
}
