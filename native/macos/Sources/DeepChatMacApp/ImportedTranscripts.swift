import Darwin
import Foundation

/// A private library of transcript copies. These are documents, never live sessions.
struct ImportedTranscripts: Sendable {
  struct Entry: Identifiable, Hashable, Sendable {
    let id: String
    let title: String
    let addedAt: Date
  }

  static let maximumBytes = 1024 * 1024
  static let maximumEntries = 24

  let profile: URL

  func entries() throws -> [Entry] {
    try withLibrary { directory in
      try Self.names(in: directory).map { name in
        try Self.entry(named: name, in: directory)
      }.sorted { ($0.addedAt, $0.id) > ($1.addedAt, $1.id) }
    }
  }

  func add(from url: URL) throws -> Entry {
    let kind = url.pathExtension.lowercased()
    guard url.isFileURL, ["md", "markdown", "txt"].contains(kind) else {
      throw TranscriptImportError.unsupportedType
    }
    let accessed = url.startAccessingSecurityScopedResource()
    defer { if accessed { url.stopAccessingSecurityScopedResource() } }
    let input = Darwin.open(url.path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
    guard input >= 0 else { throw TranscriptImportError.unreadableFile }
    defer { Darwin.close(input) }
    _ = try Self.fileInfo(input, stored: false)
    let data = try Self.read(input, count: Self.maximumBytes + 1, failure: .unreadableFile)
    _ = try Self.decode(data)

    return try withLibrary { directory in
      guard try Self.names(in: directory).count < Self.maximumEntries else {
        throw TranscriptImportError.libraryFull
      }
      let name = UUID().uuidString + "." + kind
      let temporary = Self.temporaryFile
      let output = openat(
        directory, temporary, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW,
        mode_t(S_IRUSR | S_IWUSR))
      guard output >= 0 else { throw TranscriptImportError.libraryUnavailable }
      defer {
        Darwin.close(output)
        unlinkat(directory, temporary, 0)
      }
      do {
        try FileHandle(fileDescriptor: output, closeOnDealloc: false).write(contentsOf: data)
      } catch {
        throw TranscriptImportError.libraryUnavailable
      }
      guard renameatx_np(directory, temporary, directory, name, UInt32(RENAME_EXCL)) == 0 else {
        throw TranscriptImportError.libraryUnavailable
      }
      return try Self.entry(named: name, in: directory)
    }
  }

  func text(for entry: Entry) throws -> String {
    try withLibrary { directory in
      let file = try Self.openEntry(entry.id, in: directory)
      defer { Darwin.close(file) }
      return try Self.decode(Self.read(file, count: Self.maximumBytes + 1, failure: .libraryUnavailable))
    }
  }

  func remove(_ entry: Entry) throws {
    try withLibrary { directory in
      guard Self.isEntryName(entry.id), unlinkat(directory, entry.id, 0) == 0 else {
        throw TranscriptImportError.libraryUnavailable
      }
    }
  }

  private func withLibrary<T>(_ body: (Int32) throws -> T) throws -> T {
    let flags = O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW
    if mkdir(profile.path, mode_t(S_IRWXU)) != 0, errno != EEXIST {
      throw TranscriptImportError.libraryUnavailable
    }
    let root = Darwin.open(profile.path, flags)
    guard root >= 0 else { throw TranscriptImportError.libraryUnavailable }
    defer { Darwin.close(root) }
    try Self.requirePrivateDirectory(root)
    let name = "imported-transcripts"
    if mkdirat(root, name, mode_t(S_IRWXU)) != 0, errno != EEXIST {
      throw TranscriptImportError.libraryUnavailable
    }
    let directory = openat(root, name, flags)
    guard directory >= 0 else { throw TranscriptImportError.libraryUnavailable }
    defer { Darwin.close(directory) }
    try Self.requirePrivateDirectory(directory)
    guard flock(directory, LOCK_EX) == 0 else { throw TranscriptImportError.libraryUnavailable }
    // A fixed temporary name bounds and lets us discard any interrupted import. Never follow it.
    if unlinkat(directory, Self.temporaryFile, 0) != 0, errno != ENOENT {
      throw TranscriptImportError.libraryUnavailable
    }
    return try body(directory)
  }

  private static let temporaryFile = ".importing"

  private static func requirePrivateDirectory(_ directory: Int32) throws {
    var info = stat()
    guard fstat(directory, &info) == 0, info.st_mode & S_IFMT == S_IFDIR,
      info.st_uid == geteuid(), info.st_mode & (S_IRWXG | S_IRWXO) == 0
    else { throw TranscriptImportError.libraryUnavailable }
  }

  private static func names(in directory: Int32) throws -> [String] {
    let fd = dup(directory)
    guard fd >= 0 else { throw TranscriptImportError.libraryUnavailable }
    guard let stream = fdopendir(fd) else {
      Darwin.close(fd)
      throw TranscriptImportError.libraryUnavailable
    }
    defer { closedir(stream) }
    var names: [String] = []
    while true {
      errno = 0
      guard let entry = readdir(stream) else {
        if errno != 0 { throw TranscriptImportError.libraryUnavailable }
        return names
      }
      let name = withUnsafePointer(to: &entry.pointee.d_name) {
        $0.withMemoryRebound(to: CChar.self, capacity: Int(entry.pointee.d_namlen) + 1) {
          String(cString: $0)
        }
      }
      if isEntryName(name) {
        guard names.count < maximumEntries else { throw TranscriptImportError.libraryFull }
        names.append(name)
      }
    }
  }

  private static func isEntryName(_ name: String) -> Bool {
    let pieces = name.split(separator: ".", omittingEmptySubsequences: false)
    return pieces.count == 2 && ["md", "markdown", "txt"].contains(pieces[1])
      && UUID(uuidString: String(pieces[0])) != nil
  }

  private static func entry(named name: String, in directory: Int32) throws -> Entry {
    let file = try openEntry(name, in: directory)
    defer { Darwin.close(file) }
    let info = try fileInfo(file, stored: true)
    let prefix = try read(file, count: 1024, failure: .libraryUnavailable)
    var firstLine = String(decoding: prefix, as: UTF8.self).prefix { !$0.isNewline }
    if firstLine.first == "\u{feff}" { firstLine = firstLine.dropFirst() }
    if !name.hasSuffix(".txt"), firstLine.hasPrefix("# ") { firstLine = firstLine.dropFirst(2) }
    // This label is only a hint; show the exact transcript, including its metadata, in the viewer.
    let title = firstLine.filter { !$0.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains) }
      .trimmingCharacters(in: .whitespaces).prefix(120)
    let addedAt = Date(timeIntervalSince1970: Double(info.st_birthtimespec.tv_sec)
      + Double(info.st_birthtimespec.tv_nsec) / 1_000_000_000)
    return Entry(id: name, title: String(title), addedAt: addedAt)
  }

  private static func openEntry(_ name: String, in directory: Int32) throws -> Int32 {
    guard isEntryName(name) else { throw TranscriptImportError.libraryUnavailable }
    let file = openat(directory, name, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
    guard file >= 0 else { throw TranscriptImportError.libraryUnavailable }
    do {
      _ = try fileInfo(file, stored: true)
      return file
    } catch {
      Darwin.close(file)
      throw error
    }
  }

  private static func fileInfo(_ fd: Int32, stored: Bool) throws -> stat {
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
      !stored || (info.st_uid == geteuid() && info.st_nlink == 1 && info.st_mode & (S_IRWXG | S_IRWXO) == 0)
    else { throw stored ? TranscriptImportError.libraryUnavailable : .unreadableFile }
    guard info.st_size <= maximumBytes else { throw TranscriptImportError.tooLarge }
    return info
  }

  private static func read(_ fd: Int32, count: Int, failure: TranscriptImportError) throws -> Data {
    let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: false)
    var data = Data()
    while data.count < count {
      let next: Data?
      do {
        next = try handle.read(upToCount: min(64 * 1024, count - data.count))
      } catch {
        throw failure
      }
      guard let next, !next.isEmpty else { break }
      data.append(next)
    }
    return data
  }

  private static func decode(_ data: Data) throws -> String {
    guard data.count <= maximumBytes else { throw TranscriptImportError.tooLarge }
    guard !data.contains(0), let text = String(data: data, encoding: .utf8),
      text.contains(where: { !$0.isWhitespace && $0 != "\u{feff}" })
    else { throw TranscriptImportError.invalidText }
    return text
  }
}

enum TranscriptImportError: LocalizedError {
  case unsupportedType, unreadableFile, tooLarge, invalidText, libraryFull, libraryUnavailable

  var errorDescription: String? {
    switch self {
    case .unsupportedType:
      return NSLocalizedString("Choose a Markdown (.md or .markdown) or plain text (.txt) export.", comment: "")
    case .unreadableFile:
      return NSLocalizedString("DeepChat could not read that file. Choose a regular file, not an alias or link.", comment: "")
    case .tooLarge:
      return NSLocalizedString("Transcript files must be 1 MiB or smaller.", comment: "")
    case .invalidText:
      return NSLocalizedString("The selected transcript is empty or isn't UTF-8 text.", comment: "")
    case .libraryFull:
      return NSLocalizedString("You can keep up to 24 imported transcripts. Remove a copy before adding another.", comment: "")
    case .libraryUnavailable:
      return NSLocalizedString("DeepChat could not access the private transcript library.", comment: "")
    }
  }
}
