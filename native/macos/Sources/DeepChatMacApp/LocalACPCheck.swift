import AppKit
import Darwin
import Foundation

/// Captured after an explicit file picker selection. Checking always requires a second user action.
struct SelectedACPExecutable: Codable, Equatable, Sendable {
  let url: URL
  let identity: Identity

  struct Identity: Codable, Equatable, Sendable {
    let device: UInt32
    let inode: ino_t
    let size: off_t
    let changedSeconds: Int
    let changedNanoseconds: Int
  }

  init(_ selection: URL) throws {
    guard selection.isFileURL, let resolved = realpath(selection.path, nil) else { throw ACPCheckError.invalidSelection }
    defer { free(resolved) }
    guard let path = String(validatingUTF8: resolved), path.hasPrefix("/"), !path.unicodeScalars.contains(where: {
      CharacterSet.controlCharacters.contains($0) || $0.properties.isBidiControl
    }) else { throw ACPCheckError.invalidSelection }
    url = URL(fileURLWithPath: path, isDirectory: false)
    identity = try Self.inspect(url) { $0 }
  }

  func withExecutable<T>(_ launch: (URL) throws -> T) throws -> T {
    try Self.inspect(url) { current in
      guard identity == current else { throw ACPCheckError.invalidSelection }
      return try launch(url)
    }
  }

  private static func inspect<T>(_ url: URL, _ body: (Identity) throws -> T) throws -> T {
    let fd = open(url.path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW_ANY | O_NONBLOCK)
    guard fd >= 0 else { throw ACPCheckError.invalidSelection }
    defer { Darwin.close(fd) }
    var info = stat()
    var volume = statfs()
    guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
      info.st_mode & (S_ISUID | S_ISGID) == 0, access(url.path, X_OK) == 0,
      fstatfs(fd, &volume) == 0, volume.f_flags & UInt32(MNT_LOCAL) != 0
    else { throw ACPCheckError.invalidSelection }
    return try body(Identity(device: UInt32(bitPattern: info.st_dev), inode: info.st_ino, size: info.st_size,
      changedSeconds: info.st_ctimespec.tv_sec, changedNanoseconds: info.st_ctimespec.tv_nsec))
  }
}

enum ACPCheckError: Error { case invalidSelection, failed, timedOut, cancelled }

enum LocalACPCheck {
  /// Direct children and their wait statuses belong to one worker. The app can finish termination
  /// as soon as that worker has observed cancellation and reaped both processes.
  static func start(_ selection: SelectedACPExecutable,
    completion: @escaping (Result<Void, ACPCheckError>) -> Void) -> Progress {
    let progress = Progress(totalUnitCount: 1)
    let finished = DispatchGroup()
    finished.enter()
    let observer = NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification,
      object: nil, queue: nil) { _ in
        progress.cancel()
        finished.wait()
      }
    DispatchQueue.global(qos: .userInitiated).async {
      let result: Result<Void, ACPCheckError>
      do {
        try run(selection, cancelled: { progress.isCancelled })
        result = .success(())
      } catch {
        result = .failure(error as? ACPCheckError ?? .failed)
      }
      finished.leave()
      DispatchQueue.main.async {
        NotificationCenter.default.removeObserver(observer)
        completion(progress.isCancelled ? .failure(.cancelled) : result)
      }
    }
    return progress
  }

  static func run(_ selection: SelectedACPExecutable, cancelled: @escaping () -> Bool,
    timeout: TimeInterval = 12,
    withHost: ((URL) throws -> pid_t) throws -> pid_t = LocalHost.withHostExecutable) throws {
    let directory = FileManager.default.temporaryDirectory.appendingPathComponent("dc-acp-\(UUID().uuidString)",
      isDirectory: true)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
      attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: directory) }
    let (control, helperControl) = try socketPair()
    let (agentSocket, helperSocket) = try socketPair()
    var children = [pid_t]()
    defer {
      for handle in [control, helperControl, agentSocket, helperSocket] { try? handle.close() }
      reap(&children)
    }
    let helperPID = try withHost { url in
      guard !cancelled() else { throw ACPCheckError.cancelled }
      return try spawn(url, arguments: ["acp-text"], input: helperControl, output: helperSocket, cwd: directory)
    }
    children.append(helperPID)
    try helperControl.close()
    try helperSocket.close()
    let agentPID = try selection.withExecutable { url in
      guard !cancelled() else { throw ACPCheckError.cancelled }
      return try spawn(url, arguments: [], input: agentSocket, output: agentSocket, cwd: directory)
    }
    children.append(agentPID)
    try agentSocket.close()
    try control.write(contentsOf: Data("{\"type\":\"check\"}\n".utf8))
    try readResult(control, timeout: timeout, cancelled: cancelled)
  }

  static func socketPair() throws -> (FileHandle, FileHandle) {
    var sockets = [Int32](repeating: -1, count: 2)
    guard socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets) == 0 else { throw ACPCheckError.failed }
    let handles = sockets.map { FileHandle(fileDescriptor: $0, closeOnDealloc: true) }
    for socket in sockets {
      guard socket > STDERR_FILENO, fcntl(socket, F_SETFD, FD_CLOEXEC) == 0,
        fcntl(socket, F_SETNOSIGPIPE, 1) == 0 else { throw ACPCheckError.failed }
    }
    return (handles[0], handles[1])
  }

  static func spawn(_ url: URL, arguments: [String], input: FileHandle,
    output: FileHandle?, cwd: URL, ownProcessGroup: Bool = false) throws -> pid_t {
    var actions: posix_spawn_file_actions_t?
    var attributes: posix_spawnattr_t?
    guard posix_spawn_file_actions_init(&actions) == 0 else { throw ACPCheckError.failed }
    defer { posix_spawn_file_actions_destroy(&actions) }
    guard posix_spawnattr_init(&attributes) == 0 else { throw ACPCheckError.failed }
    defer { posix_spawnattr_destroy(&attributes) }
    let changeDirectory: Int32
    #if compiler(>=6.2)
      if #available(macOS 26, *) { changeDirectory = posix_spawn_file_actions_addchdir(&actions, cwd.path) }
      else { changeDirectory = posix_spawn_file_actions_addchdir_np(&actions, cwd.path) }
    #else
      changeDirectory = posix_spawn_file_actions_addchdir_np(&actions, cwd.path)
    #endif
    let flags = Int16(POSIX_SPAWN_CLOEXEC_DEFAULT) | (ownProcessGroup ? Int16(POSIX_SPAWN_SETPGROUP) : 0)
    let redirectOutput = output.map { posix_spawn_file_actions_adddup2(&actions, $0.fileDescriptor, STDOUT_FILENO) }
      ?? posix_spawn_file_actions_addopen(&actions, STDOUT_FILENO, "/dev/null", O_WRONLY, 0)
    guard changeDirectory == 0, redirectOutput == 0,
      !ownProcessGroup || posix_spawnattr_setpgroup(&attributes, 0) == 0,
      posix_spawnattr_setflags(&attributes, flags) == 0,
      posix_spawn_file_actions_adddup2(&actions, input.fileDescriptor, STDIN_FILENO) == 0,
      posix_spawn_file_actions_addopen(&actions, STDERR_FILENO, "/dev/null", O_WRONLY, 0) == 0
    else { throw ACPCheckError.failed }
    let environment = ["PATH=/usr/bin:/bin:/usr/sbin:/sbin", "HOME=\(cwd.path)", "TMPDIR=\(cwd.path)", "LANG=C"]
    var argv = ([url.path] + arguments).map { $0.withCString { strdup($0) } }
    var env = environment.map { $0.withCString { strdup($0) } }
    defer { for p in argv + env { free(p) } }
    guard !argv.contains(nil), !env.contains(nil) else { throw ACPCheckError.failed }
    argv.append(nil)
    env.append(nil)
    var pid: pid_t = 0
    guard posix_spawn(&pid, url.path, &actions, &attributes, &argv, &env) == 0 else { throw ACPCheckError.failed }
    return pid
  }

  private static func readResult(_ control: FileHandle, timeout: TimeInterval, cancelled: () -> Bool) throws {
    let deadline = ProcessInfo.processInfo.systemUptime + timeout
    var socket = pollfd(fd: control.fileDescriptor, events: Int16(POLLIN), revents: 0)
    var frame = Data()
    var buffer = [UInt8](repeating: 0, count: 128)
    while ProcessInfo.processInfo.systemUptime < deadline {
      guard !cancelled() else { throw ACPCheckError.cancelled }
      let ready = poll(&socket, 1, 50)
      if ready == 0 || (ready < 0 && errno == EINTR) { continue }
      guard ready > 0 else { throw ACPCheckError.failed }
      let count = recv(socket.fd, &buffer, buffer.count, MSG_DONTWAIT)
      if count < 0 && (errno == EINTR || errno == EAGAIN) { continue }
      guard count > 0, frame.count + count <= buffer.count else { throw ACPCheckError.failed }
      frame.append(contentsOf: buffer.prefix(count))
      if frame.contains(0x0a) {
        struct Reply: Decodable {
          enum Status: String, Decodable { case ready, failed, cancelled, timedOut }
          let status: Status
        }
        switch (try? JSONDecoder().decode(Reply.self, from: frame))?.status {
        case .ready: return
        case .cancelled: throw ACPCheckError.cancelled
        case .timedOut: throw ACPCheckError.timedOut
        default: throw ACPCheckError.failed
        }
      }
    }
    throw ACPCheckError.timedOut
  }

  private static func reap(_ children: inout [pid_t]) {
    // Closing the sockets gives well-behaved children a chance to exit on EOF.
    for signal in [Int32(0), SIGTERM] {
      if signal != 0 { for pid in children { _ = kill(pid, signal) } }
      let deadline = ProcessInfo.processInfo.systemUptime + 0.2
      repeat {
        children.removeAll { pid in
          let result = waitpid(pid, nil, WNOHANG)
          return result == pid || (result < 0 && errno == ECHILD)
        }
        if children.isEmpty { return }
        Thread.sleep(forTimeInterval: 0.01)
      } while ProcessInfo.processInfo.systemUptime < deadline
    }
    for pid in children {
      _ = kill(pid, SIGKILL)
      while waitpid(pid, nil, 0) == -1 && errno == EINTR {}
    }
  }
}
