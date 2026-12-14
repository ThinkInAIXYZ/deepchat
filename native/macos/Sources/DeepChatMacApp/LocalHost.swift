import Darwin
import DeepChatHostProtocol
import Foundation

/// Owns the child, profile lock and sockets on one blocking-I/O queue, never on the UI thread.
final class LocalHost: @unchecked Sendable {
  private let queue = DispatchQueue(label: "com.wefonk.deepchat.preview.host", qos: .userInitiated)
  private var launcher: HostLauncher?
  private var socketDirectory: URL?
  private var workspace: URL?
  private var profileLock: Int32 = -1
  private var generation: UUID?
  private var capabilities = Set<String>()
  private var exitObserver: (@Sendable () -> Void)?

  func observeExit(_ observer: @escaping @Sendable () -> Void) {
    queue.async { self.exitObserver = observer }
  }

  func isRunning() async -> Bool {
    await withCheckedContinuation { continuation in
      queue.async { continuation.resume(returning: self.launcher?.isRunning == true) }
    }
  }

  func start() async throws -> Set<String> {
    try await onQueue {
      try self.startIfNeeded()
      return self.capabilities
    }
  }

  func withClient<T: Sendable>(
    _ operation: @escaping @Sendable (DesktopChatClient, String) throws -> T
  ) async throws -> T {
    try await onQueue {
      guard let launcher = self.launcher, launcher.isRunning, let workspace = self.workspace else {
        throw LocalHostError.hostNotRunning
      }
      return try operation(DesktopChatClient(launcher: launcher), workspace.path)
    }
  }

  func mcpServers() async throws -> [ChatMCPServer] {
    try await MCPCatalogRead.fetch(on: queue) {
      guard let launcher = self.launcher, launcher.isRunning else { throw LocalHostError.hostNotRunning }
      return launcher
    }
  }

  func shutdown(_ finished: @escaping @Sendable () -> Void) {
    queue.async {
      self.stop()
      finished()
    }
  }

  private func onQueue<T: Sendable>(
    _ operation: @escaping @Sendable () throws -> T
  ) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
      queue.async { continuation.resume(with: Result(catching: operation)) }
    }
  }

  private func startIfNeeded() throws {
    if launcher?.isRunning == true { return }
    stopHost()
    let heldProfileLock = profileLock >= 0
    do {
      let profile = try Self.profileURL()
      try Self.privateDirectory(profile)
      if profileLock < 0 {
        let lock = Darwin.open(
          profile.appendingPathComponent("app.lock").path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW,
          S_IRUSR | S_IWUSR)
        guard lock >= 0 else { throw LocalHostError.profileUnavailable }
        guard flock(lock, LOCK_EX | LOCK_NB) == 0 else {
          Darwin.close(lock)
          throw LocalHostError.profileInUse
        }
        profileLock = lock
      }
      let state = profile.appendingPathComponent("state", isDirectory: true)
      let product = profile.appendingPathComponent("profile", isDirectory: true)
      let workspace = profile.appendingPathComponent("workspace", isDirectory: true)
      for path in [state, product, workspace] { try Self.privateDirectory(path) }
      // Darwin's sockaddr_un is small; do not put this under Application Support or TMPDIR.
      var template = Array("/private/tmp/deepchat-native.XXXXXX".utf8CString)
      let directory: URL = try template.withUnsafeMutableBufferPointer { buffer in
        guard let base = buffer.baseAddress, let result = mkdtemp(base) else {
          throw LocalHostError.socketDirectoryUnavailable
        }
        return URL(fileURLWithPath: String(cString: result), isDirectory: true)
      }
      socketDirectory = directory
      try Self.withHostExecutable { binary in
        let launcher = HostLauncher(
          binaryPath: binary.path, socketPath: directory.appendingPathComponent("desktop.sock").path,
          appServerArguments: [
            "--home", state.path, "--product-home", product.path,
          ])
        self.launcher = launcher
        self.workspace = workspace
        let generation = UUID()
        self.generation = generation
        let connection = try launcher.start(timeout: 30) { [weak self] in
          self?.queue.async { [weak self] in self?.hostExited(generation) }
        }
        defer { connection.close() }
        let handshake = try launcher.handshake(connection, capabilityScope: ["chat"])
        capabilities = Set(handshake.capabilities)
      }
    } catch {
      if heldProfileLock { stopHost() } else { stop() }
      throw error
    }
  }

  private func hostExited(_ generation: UUID) {
    guard self.generation == generation else { return }
    // Keep the profile lock until app shutdown; another preview must not acquire it
    // between the crash and the user's reconnect. Never replay a chat request.
    stopHost()
    exitObserver?()
  }

  private func stopHost() {
    generation = nil
    launcher?.stop()
    launcher = nil
    capabilities = []
    workspace = nil
    if let socketDirectory { try? FileManager.default.removeItem(at: socketDirectory) }
    socketDirectory = nil
  }

  private func stop() {
    stopHost()
    if profileLock >= 0 { Darwin.close(profileLock) }
    profileLock = -1
  }

  static func profileURL() throws -> URL {
    #if DEBUG
      if let path = ProcessInfo.processInfo.environment["DEEPCHAT_NATIVE_TEST_PROFILE"] {
        guard path.hasPrefix("/") else { throw LocalHostError.invalidTestProfile }
        let url = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL
        let parent = url.deletingLastPathComponent()
        // Foundation shortens /private/tmp back to /tmp on macOS; use the kernel path
        // for containment so symlink aliases cannot escape the temporary directory.
        guard let resolvedParent = realpath(parent.path, nil) else {
          throw LocalHostError.invalidTestProfile
        }
        defer { free(resolvedParent) }
        let canonicalParent = String(cString: resolvedParent)
        guard canonicalParent == "/private/tmp" || canonicalParent.hasPrefix("/private/tmp/") else {
          throw LocalHostError.invalidTestProfile
        }
        return URL(fileURLWithPath: canonicalParent, isDirectory: true)
          .appendingPathComponent(url.lastPathComponent, isDirectory: true)
      }
    #endif
    let support = try FileManager.default.url(
      for: .applicationSupportDirectory, in: .userDomainMask,
      appropriateFor: nil, create: true)
    // Deliberately not Electron's DeepChat directory. No import is attempted here.
    let directory = Bundle.main.bundleIdentifier == "com.wefonk.deepchat.native-verification"
      ? "DeepChat Native Verification" : "DeepChat Native Preview"
    return support.appendingPathComponent(directory, isDirectory: true)
  }

  static func withHostExecutable<T>(_ launch: (URL) throws -> T) throws -> T {
    #if DEBUG && !DEEPCHAT_BUNDLED_HOST
      if Bundle.main.bundleURL.pathExtension.lowercased() != "app", Bundle.main.bundleIdentifier == nil {
        guard let path = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"], path.hasPrefix("/"),
          FileManager.default.isExecutableFile(atPath: path) else { throw LocalHostError.missingBinary }
        return try launch(URL(fileURLWithPath: path))
      }
    #endif
    return try BundledHost.current().withExecutable(launch)
  }

  private static func privateDirectory(_ url: URL) throws {
    var info = stat()
    if lstat(url.path, &info) != 0, errno == ENOENT {
      guard mkdir(url.path, S_IRWXU) == 0 || errno == EEXIST else {
        throw LocalHostError.profileUnavailable
      }
    }
    guard lstat(url.path, &info) == 0, info.st_mode & S_IFMT == S_IFDIR,
      info.st_uid == geteuid(), info.st_mode & (S_IRWXG | S_IRWXO) == 0
    else { throw LocalHostError.profileUnavailable }
  }
}

private enum LocalHostError: LocalizedError {
  case missingBinary, profileUnavailable, profileInUse, invalidTestProfile
  case socketDirectoryUnavailable, hostNotRunning

  var errorDescription: String? {
    switch self {
    case .missingBinary:
      return AppPreferences.localized(
        "The DeepChat host executable is missing. For a development build, set DEEPCHAT_DIM_HOST to its absolute path.",
        zh: "缺少 DeepChat 本地宿主程序。开发环境下请将 DEEPCHAT_DIM_HOST 指向其绝对路径。"
      )
    case .profileUnavailable:
      return AppPreferences.localized(
        "The preview profile could not be opened as a private directory.",
        zh: "无法将当前数据目录作为私有目录打开。"
      )
    case .profileInUse:
      return AppPreferences.localized(
        "Another DeepChat preview is using this profile. Quit it and try again.",
        zh: "另一个 DeepChat 实例正在占用此配置目录，请先退出后再试。"
      )
    case .invalidTestProfile:
      return AppPreferences.localized(
        "DEEPCHAT_NATIVE_TEST_PROFILE must be an absolute path inside /private/tmp.",
        zh: "DEEPCHAT_NATIVE_TEST_PROFILE 必须是 /private/tmp 下的绝对路径。"
      )
    case .socketDirectoryUnavailable:
      return AppPreferences.localized(
        "Could not create a private connection directory for the host.",
        zh: "无法为本地宿主创建私有通信目录。"
      )
    case .hostNotRunning:
      return AppPreferences.localized(
        "The DeepChat host has stopped. Reconnect to continue.",
        zh: "DeepChat 本地宿主已停止运行，请点击重新连接。"
      )
    }
  }
}
