import CryptoKit
import Darwin
import Foundation

/// Keeps client-owned text files in separate namespaces in the locked profile.
struct NewAgentDrafts {
  enum Key {
    case agent(String), session(String), submission(String), queuedEdit(String), sidebarPins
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
      guard fstat(file, &info) == 0, Self.isPrivateFile(info), info.st_size <= Self.maximumBytes
      else { throw DraftError.unavailable }
      let handle = FileHandle(fileDescriptor: file, closeOnDealloc: false)
      var data = Data()
      while data.count <= Self.maximumBytes {
        guard let next = try handle.read(upToCount: Self.maximumBytes + 1 - data.count), !next.isEmpty
        else { break }
        data.append(next)
      }
      guard data.count <= Self.maximumBytes, let text = String(data: data, encoding: .utf8)
      else { throw DraftError.unavailable }
      return text
    }
  }

  func write(_ text: String, for key: Key) throws {
    guard text.utf8.count <= Self.maximumBytes else { throw DraftError.tooLong }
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
      guard renameat(directory, temporary, directory, name) == 0 else { throw DraftError.unavailable }
    }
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
    case .sidebarPins: return "sidebar-pins-v1.json"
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
