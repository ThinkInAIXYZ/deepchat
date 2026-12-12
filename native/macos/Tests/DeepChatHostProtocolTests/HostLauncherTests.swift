import Darwin
import Foundation
import Testing

@testable import DeepChatHostProtocol

private let hostBinary = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

private func newSocketPath() -> String {
  "/tmp/dc-test-\(UUID().uuidString.prefix(8)).sock"
}

@Test(.enabled(if: hostBinary != nil))
func launchesHostWithTokenAndHandshake() throws {
  let socket = newSocketPath()
  let launcher = HostLauncher(binaryPath: hostBinary!, socketPath: socket)
  defer { launcher.stop() }

  let connection = try launcher.start()
  let handshake = try launcher.handshake(connection)
  #expect(handshake.protocolVersion == HostProtocol.version)
  #expect(handshake.nonce != "")

  #expect(try connection.send(.ping(requestId: "t1")) == .pong(requestId: "t1"))
  #expect(try connection.send(.cancel(cancellationId: "c1")) == .accepted(cancellationId: "c1"))
}

@Test(.enabled(if: hostBinary != nil))
func refusesExistingSocketPath() throws {
  let socket = newSocketPath()
  try Data([0xde, 0xad, 0xbe, 0xef]).write(to: URL(fileURLWithPath: socket))
  defer { try? FileManager.default.removeItem(atPath: socket) }

  let launcher = HostLauncher(binaryPath: hostBinary!, socketPath: socket)
  #expect(throws: HostLauncherError.socketAlreadyExists) {
    try launcher.start(timeout: 1.0)
  }
  #expect(try Data(contentsOf: URL(fileURLWithPath: socket)) == Data([0xde, 0xad, 0xbe, 0xef]))
}

@Test(.enabled(if: hostBinary != nil))
func closingStdinShutsHostDown() throws {
  let socket = newSocketPath()
  let launcher = HostLauncher(binaryPath: hostBinary!, socketPath: socket)
  let connection = try launcher.start()
  #expect(try launcher.handshake(connection).protocolVersion == HostProtocol.version)
  #expect(FileManager.default.fileExists(atPath: socket))

  launcher.stop()
  #expect(!FileManager.default.fileExists(atPath: socket))
  #expect(throws: HostConnectionError.closed) { try connection.send(.ping(requestId: "r")) }
}

@Test(.enabled(if: hostBinary != nil))
func doesNotStartTwice() throws {
  let socket = newSocketPath()
  let launcher = HostLauncher(binaryPath: hostBinary!, socketPath: socket)
  let connection = try launcher.start()
  defer { launcher.stop() }
  #expect(launcher.isRunning)
  #expect(throws: HostLauncherError("Host is already running")) {
    try launcher.start()
  }
  #expect(launcher.isRunning)
  #expect(try launcher.handshake(connection).protocolVersion == HostProtocol.version)
}

@Test(.enabled(if: hostBinary != nil))
func killedHostLeavesNoSocketAfterCleanupAndCanRestart() throws {
  let socket = newSocketPath()
  let launcher = HostLauncher(binaryPath: try #require(hostBinary), socketPath: socket)
  let exited = DispatchSemaphore(value: 0)
  defer { launcher.stop() }
  let connection = try launcher.start { exited.signal() }
  defer { connection.close() }
  _ = try launcher.handshake(connection)
  let pid = try #require(launcher.processIdentifier)
  try #require(kill(pid, SIGKILL) == 0)
  try #require(exited.wait(timeout: .now() + 5) == .success)
  #expect(!launcher.isRunning)
  #expect(throws: HostConnectionError.closed) { try connection.send(.ping(requestId: "crashed")) }
  #expect(FileManager.default.fileExists(atPath: socket))

  launcher.stop()
  #expect(!FileManager.default.fileExists(atPath: socket))
  let replacement = HostLauncher(binaryPath: try #require(hostBinary), socketPath: socket)
  defer { replacement.stop() }
  let recovered = try replacement.start()
  defer { recovered.close() }
  _ = try replacement.handshake(recovered)
  #expect(try recovered.send(.ping(requestId: "restarted")) == .pong(requestId: "restarted"))
}

@Test func startupTimeoutReapsUnresponsiveChild() throws {
  let directory = URL(fileURLWithPath: "/tmp/dc-start-\(UUID().uuidString)")
  try FileManager.default.createDirectory(
    at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: directory) }
  let helper = directory.appendingPathComponent("host")
  // exec keeps the same PID. The child never opens a socket and ignores termination.
  try Data("#!/bin/sh\ntrap '' TERM\nexec /bin/sleep 30\n".utf8).write(to: helper)
  try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: helper.path)
  let socket = directory.appendingPathComponent("desktop.sock").path
  let launcher = HostLauncher(binaryPath: helper.path, socketPath: socket)
  defer { launcher.stop() }
  let exited = DispatchSemaphore(value: 0)
  do {
    _ = try launcher.start(timeout: 0.25) { exited.signal() }
    Issue.record("Expected the child to time out before binding its socket")
  } catch let error as HostLauncherError {
    #expect(error.description.contains("startup timed out"))
  }
  #expect(exited.wait(timeout: .now() + 2) == .success)
  #expect(!launcher.isRunning)
  #expect(!FileManager.default.fileExists(atPath: socket))
}

@Test(.enabled(if: hostBinary != nil))
func forcedShutdownReapsStoppedHostAndReleasesSocket() throws {
  let launcher = HostLauncher(binaryPath: try #require(hostBinary), socketPath: newSocketPath())
  defer { launcher.stop() }
  let exited = DispatchSemaphore(value: 0)
  let connection = try launcher.start { exited.signal() }
  defer { connection.close() }
  _ = try launcher.handshake(connection)
  let pid = try #require(launcher.processIdentifier)
  try #require(kill(pid, SIGSTOP) == 0)
  // A suspended host cannot consume stdin EOF or handle a termination signal.
  launcher.stop(timeout: 0.1)
  #expect(exited.wait(timeout: .now() + 2) == .success)
  #expect(!FileManager.default.fileExists(atPath: launcher.socketPath))
  #expect(throws: HostConnectionError.closed) { try connection.send(.ping(requestId: "stopped")) }
}

@Test func reportsHostThatExitsEarly() throws {
  let socket = newSocketPath()
  // `false` exits immediately without reading the token or binding the socket.
  let launcher = HostLauncher(binaryPath: "/usr/bin/false", socketPath: socket)
  #expect(throws: HostLauncherError.self) { try launcher.start(timeout: 2) }
  #expect(!launcher.isRunning)
  #expect(!FileManager.default.fileExists(atPath: socket))
}
