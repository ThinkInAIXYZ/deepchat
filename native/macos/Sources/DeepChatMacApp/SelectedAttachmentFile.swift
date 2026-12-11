import Darwin
import Foundation

/// Reads a bounded snapshot from a user-selected local regular file, not a path to be
/// passed to the host. The byte limit still applies if the file grows after fstat.
enum SelectedAttachmentFile {
  enum ReadError: Error { case unreadable, tooLarge }

  static func read(_ url: URL, maximumBytes: Int) throws -> Data {
    guard url.isFileURL, url.host == nil || url.host == "" || url.host == "localhost" else {
      throw ReadError.unreadable
    }
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    let descriptor = Darwin.open(url.path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
    guard descriptor >= 0 else { throw ReadError.unreadable }
    defer { Darwin.close(descriptor) }
    var info = stat()
    var fileSystem = statfs()
    guard fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
      fstatfs(descriptor, &fileSystem) == 0, fileSystem.f_flags & UInt32(MNT_LOCAL) != 0
    else { throw ReadError.unreadable }
    guard info.st_size <= maximumBytes else { throw ReadError.tooLarge }

    let file = FileHandle(fileDescriptor: descriptor, closeOnDealloc: false)
    var bytes = Data()
    do {
      while bytes.count <= maximumBytes,
        let chunk = try file.read(upToCount: min(64 * 1024, maximumBytes + 1 - bytes.count)),
        !chunk.isEmpty {
        bytes.append(chunk)
      }
    } catch {
      throw ReadError.unreadable
    }
    guard bytes.count <= maximumBytes else { throw ReadError.tooLarge }
    return bytes
  }
}
