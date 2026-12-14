import CryptoKit
import Darwin
import Foundation

/// Keeps client-owned text files in separate namespaces in the locked profile.
struct NewAgentDrafts {
  enum Key {
    case agent(String), session(String), submission(String), queuedEdit(String), queueChange(String), historyReplacement(String)
    case sidebarPins, workspaceCatalog, workspaceChoice(String), localACPAgents, localACPPending

    var maximumBytes: Int {
      // Control characters can take six bytes each in the replacement's JSON envelope.
      if case .historyReplacement = self { return 6 * NewAgentDrafts.maximumBytes + 4 * 1024 }
      return NewAgentDrafts.maximumBytes
    }

    var syncsWrite: Bool {
      switch self {
      case .historyReplacement, .queueChange, .workspaceCatalog, .workspaceChoice, .localACPAgents, .localACPPending: return true
      default: return false
      }
    }
  }
  static let maximumBytes = 256 * 1024  // Desktop Submit's text limit.
  let profile: URL

  func read(_ key: Key) throws -> String {
    try withProfile { directory in
      let file = openat(directory, Self.name(key), O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
      if file < 0, errno == ENOENT { return "" }
      guard file >= 0 else { throw DraftError.unavailable }
      defer { Darwin.close(file) }
      var info = stat()
      guard fstat(file, &info) == 0, Self.isPrivateFile(info), info.st_size <= key.maximumBytes
      else { throw DraftError.unavailable }
      let handle = FileHandle(fileDescriptor: file, closeOnDealloc: false)
      var data = Data()
      while data.count <= key.maximumBytes {
        guard let next = try handle.read(upToCount: key.maximumBytes + 1 - data.count), !next.isEmpty
        else { break }
        data.append(next)
      }
      guard data.count <= key.maximumBytes, let text = String(data: data, encoding: .utf8)
      else { throw DraftError.unavailable }
      // A missing file is new. An existing empty journal or catalog has lost its contents.
      if text.isEmpty {
        switch key {
        case .workspaceCatalog, .workspaceChoice, .queueChange, .localACPAgents, .localACPPending: throw DraftError.unavailable
        default: break
        }
      }
      return text
    }
  }

  func write(_ text: String, for key: Key) throws {
    guard text.utf8.count <= key.maximumBytes else { throw DraftError.tooLong }
    try withProfile { directory in
      let name = Self.name(key)
      var info = stat()
      if fstatat(directory, name, &info, AT_SYMLINK_NOFOLLOW) == 0 {
        guard Self.isPrivateFile(info) else { throw DraftError.unavailable }
      } else if errno != ENOENT {
        throw DraftError.unavailable
      }
      if text.isEmpty {
        guard unlinkat(directory, name, 0) == 0 || errno == ENOENT else { throw DraftError.unavailable }
        if key.syncsWrite, fsync(directory) != 0 { throw DraftError.unavailable }
        return
      }
      let temporary = ".new-agent-draft-writing"
      // Clean up a leftover from a prior crash; the native profile lock serializes writers.
      guard unlinkat(directory, temporary, 0) == 0 || errno == ENOENT else { throw DraftError.unavailable }
      let output = openat(directory, temporary, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW,
        mode_t(S_IRUSR | S_IWUSR))
      guard output >= 0 else { throw DraftError.unavailable }
      defer {
        Darwin.close(output)
        unlinkat(directory, temporary, 0)
      }
      try FileHandle(fileDescriptor: output, closeOnDealloc: false).write(contentsOf: Data(text.utf8))
      if key.syncsWrite, fsync(output) != 0 { throw DraftError.unavailable }
      guard renameat(directory, temporary, directory, name) == 0 else { throw DraftError.unavailable }
      if key.syncsWrite, fsync(directory) != 0 { throw DraftError.unavailable }
    }
  }

  func readWorkspaceChoice(for agentID: String) throws -> NewChatWorkspace? {
    let text = try read(.workspaceChoice(agentID))
    guard !text.isEmpty else { return nil }
    return try JSONDecoder().decode(NewChatWorkspace.self, from: Data(text.utf8))
  }

  func writeWorkspaceChoice(_ choice: NewChatWorkspace?, for agentID: String) throws {
    let data = try choice.map { try JSONEncoder().encode($0) } ?? Data()
    try write(String(decoding: data, as: UTF8.self), for: .workspaceChoice(agentID))
  }

  func readSidebarPins() throws -> Set<String> {
    let text = try read(.sidebarPins)
    guard !text.isEmpty else { return [] }
    return Set(try JSONDecoder().decode([String].self, from: Data(text.utf8)))
  }

  func writeSidebarPins(_ ids: Set<String>) throws {
    let text = ids.isEmpty ? "" : String(decoding: try JSONEncoder().encode(ids.sorted()), as: UTF8.self)
    try write(text, for: .sidebarPins)
  }

  /// Move only to a fresh conversation. On failure the Agent draft stays in place.
  func moveToNewSession(agentID: String, sessionID: String) throws {
    try withProfile { directory in
      let source = Self.name(.agent(agentID))
      let destination = Self.name(.session(sessionID))
      var info = stat()
      guard fstatat(directory, source, &info, AT_SYMLINK_NOFOLLOW) == 0,
        Self.isPrivateFile(info), (1...Self.maximumBytes).contains(Int(info.st_size)),
        renameatx_np(directory, source, directory, destination, UInt32(RENAME_EXCL)) == 0
      else { throw DraftError.unavailable }
    }
  }

  private func withProfile<T>(_ operation: (Int32) throws -> T) throws -> T {
    let directory = Darwin.open(profile.path, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW)
    guard directory >= 0 else { throw DraftError.unavailable }
    defer { Darwin.close(directory) }
    var info = stat()
    guard fstat(directory, &info) == 0, info.st_mode & S_IFMT == S_IFDIR,
      info.st_uid == geteuid(), info.st_mode & (S_IRWXG | S_IRWXO) == 0
    else { throw DraftError.unavailable }
    return try operation(directory)
  }

  private static func isPrivateFile(_ info: stat) -> Bool {
    info.st_mode & S_IFMT == S_IFREG && info.st_uid == geteuid() && info.st_nlink == 1
      && info.st_mode & (S_IRWXG | S_IRWXO) == 0
  }

  private static func name(_ key: Key) -> String {
    let (prefix, id): (String, String)
    switch key {
    case .agent(let idValue): (prefix, id) = ("new-agent-draft-", idValue)
    case .session(let idValue): (prefix, id) = ("chat-draft-", idValue)
    case .submission(let idValue): (prefix, id) = ("chat-submission-", idValue)
    case .queuedEdit(let idValue): (prefix, id) = ("chat-queue-edit-", idValue)
    case .queueChange(let idValue): (prefix, id) = ("chat-queue-move-", idValue)
    case .historyReplacement(let idValue): (prefix, id) = ("chat-history-replacement-", idValue)
    case .sidebarPins: return "sidebar-pins-v1.json"
    case .workspaceCatalog: return "workspace-catalog-v1.json"
    case .localACPAgents: return "local-acp-agents-v1.json"
    case .localACPPending: return "local-acp-pending-v1.json"
    case .workspaceChoice(let agentID): (prefix, id) = ("new-chat-workspace-", agentID)
    }
    return prefix + fingerprint(id)
  }

  static func fingerprint(_ text: String) -> String {
    SHA256.hash(data: Data(text.utf8)).map { String(format: "%02x", $0) }.joined()
  }

  enum DraftError: LocalizedError {
    case unavailable, tooLong

    var errorDescription: String? {
      switch self {
      case .unavailable:
        return NSLocalizedString("The draft could not be saved or restored locally.", comment: "")
      case .tooLong:
        return NSLocalizedString("The message is too long. Shorten it to save or send this draft.", comment: "")
      }
    }
  }
}
