import Darwin
import DeepChatHostProtocol
import Foundation

/// Read-only browsing of a local directory explicitly selected in the app. An open
/// descriptor anchors the selection; the session's recorded cwd is not a grant.
final class WorkspaceSnapshot: @unchecked Sendable {
  enum BrowseError: LocalizedError {
    case unavailable, changed, tooDeep

    var errorDescription: String? {
      switch self {
      case .unavailable: return NSLocalizedString("Choose a readable local folder.", comment: "")
      case .changed: return NSLocalizedString("This item is no longer available. Refresh and try again.", comment: "")
      case .tooDeep: return NSLocalizedString("Choose this folder directly to browse deeper.", comment: "")
      }
    }
  }

  struct Entry: Identifiable, Equatable, Sendable {
    let name: String
    let isDirectory: Bool
    fileprivate let inode: ino_t
    var id: [UInt8] { Array(name.utf8) }
  }

  struct Listing: Sendable {
    let entries: [Entry]
    let truncated: Bool
  }

  struct SearchHit: Identifiable, Equatable, Sendable {
    let name: String
    let relativePath: String
    let parents: [Entry]
    let entry: Entry
    var id: String { relativePath }
  }

  /// Bounded read-only workspace file search anchored to the open descriptor (respects symlink/hardlink/ignored boundaries).
  func searchFiles(query: String, limit: Int = 12, maxDepth: Int = 6, maxScanned: Int = 600) throws -> [SearchHit] {
    let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    var queue: [(folders: [Entry], prefix: String, depth: Int)] = [([], "", 0)]
    var scanned = 0
    var hits: [(score: Int, hit: SearchHit)] = []
    var head = 0

    while head < queue.count, scanned < maxScanned {
      let current = queue[head]
      head += 1
      let listing: Listing
      do {
        listing = try list(current.folders)
      } catch {
        continue
      }
      for entry in listing.entries {
        scanned += 1
        if scanned > maxScanned { break }
        let relPath = current.prefix.isEmpty ? entry.name : "\(current.prefix)/\(entry.name)"
        if entry.isDirectory {
          if current.depth < maxDepth {
            queue.append((current.folders + [entry], relPath, current.depth + 1))
          }
          continue
        }
        let score: Int
        if needle.isEmpty {
          score = current.depth * 10
        } else {
          let lowerName = entry.name.lowercased()
          let lowerPath = relPath.lowercased()
          if lowerName == needle {
            score = 0
          } else if lowerName.hasPrefix(needle) {
            score = 10 + current.depth
          } else if lowerName.contains(needle) {
            score = 20 + current.depth
          } else if lowerPath.contains(needle) {
            score = 30 + current.depth
          } else {
            continue
          }
        }
        hits.append((score, SearchHit(name: entry.name, relativePath: relPath, parents: current.folders, entry: entry)))
        if needle.isEmpty, hits.count >= limit * 3 { break }
      }
    }

    return hits
      .sorted { a, b in
        if a.score != b.score { return a.score < b.score }
        if a.hit.relativePath.count != b.hit.relativePath.count {
          return a.hit.relativePath.count < b.hit.relativePath.count
        }
        return a.hit.relativePath.localizedStandardCompare(b.hit.relativePath) == .orderedAscending
      }
      .prefix(limit)
      .map(\.hit)
  }

  private static let ignored: Set<String> = [
    "node_modules", "dist", "build", "__pycache__", "venv", "coverage", "out",
  ]
  private static let directoryFlags = O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK
  private static let maxEntries = 250
  private static let maxScanned = 1_000
  private static let maxDepth = 16
  private let descriptor: Int32
  private let device: dev_t
  private let inode: ino_t
  private let url: URL
  private let scoped: Bool
  let name: String

  init(directory url: URL) throws {
    guard url.isFileURL, url.host == nil || url.host == "" || url.host == "localhost" else {
      throw BrowseError.unavailable
    }
    let scoped = url.startAccessingSecurityScopedResource()
    let fd = Darwin.open(url.path, Self.directoryFlags)
    var info = stat()
    var fileSystem = statfs()
    guard fd >= 0, fstat(fd, &info) == 0, Self.hasLocalData(info),
      fstatfs(fd, &fileSystem) == 0, fileSystem.f_flags & UInt32(MNT_LOCAL) != 0
    else {
      if fd >= 0 { Darwin.close(fd) }
      if scoped { url.stopAccessingSecurityScopedResource() }
      throw BrowseError.unavailable
    }
    descriptor = fd
    device = info.st_dev
    inode = info.st_ino
    self.url = url
    self.scoped = scoped
    name = url.lastPathComponent
  }

  deinit {
    Darwin.close(descriptor)
    if scoped { url.stopAccessingSecurityScopedResource() }
  }

  /// Finder takes a URL, not the open descriptor. Recheck the selected path before handing it off.
  func directoryForReveal() throws -> URL {
    var info = stat()
    guard lstat(url.path, &info) == 0, info.st_mode & S_IFMT == S_IFDIR,
      info.st_dev == device, info.st_ino == inode else { throw BrowseError.changed }
    return url
  }

  func list(_ folders: [Entry]) throws -> Listing {
    // Opening "." again gives each scan its own directory position (dup wouldn't).
    let fd = try openDirectory(folders)
    guard let directory = fdopendir(fd) else {
      Darwin.close(fd)
      throw BrowseError.unavailable
    }
    defer { closedir(directory) }
    var entries: [Entry] = []
    var scanned = 0
    while entries.count < Self.maxEntries, scanned < Self.maxScanned {
      errno = 0
      guard let item = readdir(directory) else {
        if errno != 0 { throw BrowseError.unavailable }
        return Listing(entries: Self.sorted(entries), truncated: false)
      }
      scanned += 1
      let length = Int(item.pointee.d_namlen)
      let name = withUnsafePointer(to: &item.pointee.d_name) { pointer in
        pointer.withMemoryRebound(to: CChar.self, capacity: length + 1) {
          String(validatingUTF8: $0)
        }
      }
      guard let name, Self.isVisibleComponent(name) else { continue }
      var info = stat()
      guard fstatat(fd, name, &info, AT_SYMLINK_NOFOLLOW) == 0, info.st_dev == device,
        Self.hasLocalData(info) else { continue }
      let mode = info.st_mode & S_IFMT
      guard mode == S_IFDIR || (mode == S_IFREG && info.st_nlink == 1) else { continue }
      entries.append(Entry(name: name, isDirectory: mode == S_IFDIR, inode: info.st_ino))
    }
    return Listing(entries: Self.sorted(entries), truncated: true)
  }

  func readDocument(_ entry: Entry, in folders: [Entry]) throws -> ChatAttachmentDraft {
    guard !entry.isDirectory, Self.isVisibleComponent(entry.name) else { throw BrowseError.changed }
    let parent = try openDirectory(folders)
    defer { Darwin.close(parent) }
    var info = stat()
    guard fstatat(parent, entry.name, &info, AT_SYMLINK_NOFOLLOW) == 0,
      matches(info, entry: entry), info.st_nlink == 1
    else { throw BrowseError.changed }
    let fd = openat(parent, entry.name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
    guard fd >= 0 else { throw BrowseError.changed }
    defer { Darwin.close(fd) }
    guard fstat(fd, &info) == 0, matches(info, entry: entry), info.st_nlink == 1 else {
      throw BrowseError.changed
    }
    let limit = ChatDocumentAttachment.maximumBytes
    guard info.st_size <= limit else { throw ChatAttachmentDraft.DocumentError.tooLarge }
    let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: false)
    var bytes = Data()
    do {
      while bytes.count <= limit, let part = try handle.read(upToCount: limit + 1 - bytes.count),
        !part.isEmpty {
        bytes.append(part)
      }
    } catch { throw ChatAttachmentDraft.DocumentError.unreadable }
    guard bytes.count <= limit else { throw ChatAttachmentDraft.DocumentError.tooLarge }
    return try ChatAttachmentDraft.textDocument(from: bytes, name: entry.name)
  }

  private func openDirectory(_ folders: [Entry]) throws -> Int32 {
    guard folders.count <= Self.maxDepth else { throw BrowseError.tooDeep }
    var current = openat(descriptor, ".", Self.directoryFlags)
    guard current >= 0 else { throw BrowseError.unavailable }
    do {
      for folder in folders {
        guard folder.isDirectory, Self.isVisibleComponent(folder.name) else { throw BrowseError.changed }
        var info = stat()
        guard fstatat(current, folder.name, &info, AT_SYMLINK_NOFOLLOW) == 0,
          matches(info, entry: folder) else { throw BrowseError.changed }
        let next = openat(current, folder.name, Self.directoryFlags)
        guard next >= 0 else { throw BrowseError.changed }
        Darwin.close(current)
        current = next
        guard fstat(current, &info) == 0, matches(info, entry: folder) else { throw BrowseError.changed }
      }
      return current
    } catch {
      Darwin.close(current)
      throw error
    }
  }

  private func matches(_ info: stat, entry: Entry) -> Bool {
    info.st_dev == device && info.st_ino == entry.inode && Self.hasLocalData(info)
      && info.st_mode & S_IFMT == (entry.isDirectory ? S_IFDIR : S_IFREG)
  }

  private static func hasLocalData(_ info: stat) -> Bool { info.st_flags & UInt32(SF_DATALESS) == 0 }

  private static func isVisibleComponent(_ name: String) -> Bool {
    !name.isEmpty && !name.hasPrefix(".") && !name.contains("/") && !ignored.contains(name)
      && !name.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains)
  }

  private static func sorted(_ entries: [Entry]) -> [Entry] {
    entries.sorted { a, b in
      if a.isDirectory != b.isDirectory { return a.isDirectory }
      return a.name.localizedStandardCompare(b.name) == .orderedAscending
    }
  }
}
