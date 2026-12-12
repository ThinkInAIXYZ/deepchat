import Darwin
import Foundation

/// Remembers explicitly selected local folders for this profile. An entry is not
/// a security-scoped bookmark, does not open the file panel, and is not tool authorization.
struct WorkspaceCatalog {
  struct Entry: Codable, Equatable, Identifiable {
    let id: UUID
    let path: String
    fileprivate let identity: FolderIdentity
    fileprivate(set) var isArchived: Bool

    var displayName: String { path.split(separator: "/").last.map(String.init) ?? path }

    /// Use only on an explicit workspace selection. No directory is opened when
    /// merely listing, archiving, restoring, or forgetting catalog entries.
    func directoryForNewChat() throws -> URL {
      guard !isArchived else { throw CatalogError.archived }
      let directory = URL(fileURLWithPath: path, isDirectory: true)
      let current = try WorkspaceCatalog.inspect(directory)
      guard current.path.utf8.elementsEqual(path.utf8), current.identity == identity else {
        throw CatalogError.changed
      }
      return directory
    }
  }

  enum CatalogError: LocalizedError {
    case unavailable, invalidDirectory, changed, archived, missing, full

    var errorDescription: String? {
      switch self {
      case .unavailable: return NSLocalizedString("The workspace list could not be saved or restored.", comment: "")
      case .invalidDirectory: return NSLocalizedString("Choose a readable local folder, not an alias or symbolic link.", comment: "")
      case .changed: return NSLocalizedString("This folder changed. Forget the saved workspace and add the folder again.", comment: "")
      case .archived: return NSLocalizedString("Restore this workspace before using it.", comment: "")
      case .missing: return NSLocalizedString("This workspace is no longer saved.", comment: "")
      case .full: return NSLocalizedString("Forget a saved workspace before adding another.", comment: "")
      }
    }
  }

  // Device numbers can change across mounts. Bind to the volume UUID, inode and
  // creation time so an ordinary restart is not treated as folder replacement.
  fileprivate struct FolderIdentity: Codable, Equatable {
    let volume: UUID
    let inode: ino_t
    let birthSeconds: Int
    let birthNanos: Int

    var isValid: Bool { inode != 0 && (0..<1_000_000_000).contains(birthNanos) }
  }

  private static let maximumEntries = 128
  private static let maximumPathBytes = Int(MAXPATHLEN) - 1
  let files: NewAgentDrafts

  func load() throws -> [Entry] {
    do {
      let text = try files.read(.workspaceCatalog)
      guard !text.isEmpty else { return [] }
      let entries = try JSONDecoder().decode([Entry].self, from: Data(text.utf8))
      guard entries.count <= Self.maximumEntries,
        Set(entries.map(\.id)).count == entries.count,
        Set(entries.map { Data($0.path.utf8) }).count == entries.count,
        entries.allSatisfy({ Self.isValidPath($0.path) && $0.identity.isValid })
      else { throw CatalogError.unavailable }
      return entries
    } catch { throw CatalogError.unavailable }
  }

  func register(_ directory: URL) throws -> (entry: Entry, entries: [Entry]) {
    var entries = try load()
    let selected = try Self.inspect(directory)
    if let existing = entries.first(where: { $0.path.utf8.elementsEqual(selected.path.utf8) }) {
      guard existing.identity == selected.identity else { throw CatalogError.changed }
      return (existing, entries)
    }
    guard entries.count < Self.maximumEntries else { throw CatalogError.full }
    let entry = Entry(id: UUID(), path: selected.path, identity: selected.identity, isArchived: false)
    entries.append(entry)
    try save(entries)
    return (entry, entries)
  }

  func setArchived(_ archived: Bool, id: UUID) throws -> [Entry] {
    var entries = try load()
    guard let index = entries.firstIndex(where: { $0.id == id }) else { throw CatalogError.missing }
    if entries[index].isArchived != archived {
      entries[index].isArchived = archived
      try save(entries)
    }
    return entries
  }

  /// Removes only the catalog row; never touches directories or conversations.
  func remove(id: UUID) throws -> [Entry] {
    var entries = try load()
    guard let index = entries.firstIndex(where: { $0.id == id }) else { throw CatalogError.missing }
    entries.remove(at: index)
    try save(entries)
    return entries
  }

  private func save(_ entries: [Entry]) throws {
    do {
      let data = try JSONEncoder().encode(entries)
      try files.write(String(decoding: data, as: UTF8.self), for: .workspaceCatalog)
    } catch { throw CatalogError.unavailable }
  }

  private static func isValidPath(_ path: String) -> Bool {
    guard path.hasPrefix("/"), path.utf8.count <= maximumPathBytes,
      !path.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains) else { return false }
    return path == "/" || path.dropFirst().split(separator: "/", omittingEmptySubsequences: false)
      .allSatisfy { !$0.isEmpty && $0 != "." && $0 != ".." }
  }

  private static func inspect(_ directory: URL) throws -> (path: String, identity: FolderIdentity) {
    guard directory.isFileURL, directory.host == nil || directory.host == "" || directory.host == "localhost",
      isValidPath(directory.path) else { throw CatalogError.invalidDirectory }
    let scoped = directory.startAccessingSecurityScopedResource()
    defer { if scoped { directory.stopAccessingSecurityScopedResource() } }
    let fd = Darwin.open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
    guard fd >= 0 else { throw CatalogError.invalidDirectory }
    defer { Darwin.close(fd) }
    var opened = stat()
    var fileSystem = statfs()
    guard fstat(fd, &opened) == 0, opened.st_flags & UInt32(SF_DATALESS) == 0,
      fstatfs(fd, &fileSystem) == 0, fileSystem.f_flags & UInt32(MNT_LOCAL) != 0,
      let resolved = realpath(directory.path, nil) else { throw CatalogError.invalidDirectory }
    defer { free(resolved) }
    guard let path = String(validatingUTF8: resolved), isValidPath(path)
    else { throw CatalogError.invalidDirectory }
    // Fetch volume identity from the open directory, never a second lookup by path.
    var attributes = attrlist()
    attributes.bitmapcount = UInt16(ATTR_BIT_MAP_COUNT)
    attributes.volattr = ATTR_VOL_INFO | UInt32(ATTR_VOL_UUID)
    var volume: (UInt32, uuid_t) = (0, (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
    let volumeSize = MemoryLayout.size(ofValue: volume)
    guard fgetattrlist(fd, &attributes, &volume, volumeSize, 0) == 0, volume.0 == volumeSize
    else { throw CatalogError.invalidDirectory }
    var current = stat()
    guard lstat(path, &current) == 0, current.st_mode & S_IFMT == S_IFDIR,
      current.st_dev == opened.st_dev, current.st_ino == opened.st_ino,
      current.st_birthtimespec.tv_sec == opened.st_birthtimespec.tv_sec,
      current.st_birthtimespec.tv_nsec == opened.st_birthtimespec.tv_nsec else { throw CatalogError.changed }
    let identity = FolderIdentity(volume: UUID(uuid: volume.1), inode: opened.st_ino,
      birthSeconds: opened.st_birthtimespec.tv_sec, birthNanos: opened.st_birthtimespec.tv_nsec)
    guard identity.isValid else { throw CatalogError.invalidDirectory }
    return (path, identity)
  }
}
