import CryptoKit
import Darwin
import Foundation
import Security

/// A digest of the final signed Mach-O, including every architecture in a universal build.
struct BundledHost {
  private static let relativePath = "Contents/Helpers/deepchat-dim-host"
  private let bundleURL: URL
  private let digest: String
  private let size: Int64

  struct VerificationError: LocalizedError {
    var errorDescription: String? {
      NSLocalizedString("The bundled DeepChat host could not be verified. Reinstall this build.", comment: "")
    }
  }

  init(bundleURL: URL, info: [String: Any]) throws {
    guard let digest = info["DeepChatHostSHA256"] as? String, digest.utf8.count == 64,
      digest.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
      let size = info["DeepChatHostSize"] as? NSNumber, CFGetTypeID(size) == CFNumberGetTypeID(),
      !CFNumberIsFloatType(size), size.int64Value > 0 else { throw VerificationError() }
    self.bundleURL = bundleURL
    self.digest = digest
    self.size = size.int64Value
  }

  static func current() throws -> Self {
    var code: SecCode?
    var diskCode: SecStaticCode?
    var details: CFDictionary?
    guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
      SecCodeCheckValidity(code, [], nil) == errSecSuccess,
      SecCodeCopyStaticCode(code, [], &diskCode) == errSecSuccess, let diskCode,
      SecCodeCopySigningInformation(diskCode, [], &details) == errSecSuccess,
      let info = (details as NSDictionary?)?[kSecCodeInfoPList] as? [String: Any]
    else { throw VerificationError() }
    return try Self(bundleURL: Bundle.main.bundleURL, info: info)
  }

  private func openExecutable() throws -> FileHandle {
    let directory = open(bundleURL.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
    guard directory >= 0 else { throw VerificationError() }
    defer { Darwin.close(directory) }
    let fd = openat(directory, Self.relativePath, O_RDONLY | O_NONBLOCK | O_NOFOLLOW_ANY | O_CLOEXEC)
    guard fd >= 0 else { throw VerificationError() }
    return FileHandle(fileDescriptor: fd, closeOnDealloc: true)
  }

  func withExecutable<T>(_ launch: (URL) throws -> T) throws -> T {
    let input = try openExecutable()
    defer { try? input.close() }
    var before = stat()
    guard fstat(input.fileDescriptor, &before) == 0, before.st_mode & S_IFMT == S_IFREG,
      before.st_mode & (S_IXUSR | S_IXGRP | S_IXOTH) != 0, before.st_size == size
    else { throw VerificationError() }

    var hash = SHA256()
    var remaining = size
    while remaining > 0 {
      guard let data = try? input.read(upToCount: Int(min(remaining, 1024 * 1024))), !data.isEmpty
      else { throw VerificationError() }
      hash.update(data: data)
      remaining -= Int64(data.count)
    }
    guard hash.finalize().map({ String(format: "%02x", $0) }).joined() == digest else {
      throw VerificationError()
    }

    // Keep the verified inode open through spawn. Resolve the bundle path again to detect an
    // update or relocation during hashing. macOS executes the signed helper at its bundle path.
    let current = try openExecutable()
    defer { try? current.close() }
    var after = stat()
    guard fstat(current.fileDescriptor, &after) == 0, before.st_dev == after.st_dev, before.st_ino == after.st_ino,
      before.st_size == after.st_size, before.st_ctimespec.tv_sec == after.st_ctimespec.tv_sec,
      before.st_ctimespec.tv_nsec == after.st_ctimespec.tv_nsec else { throw VerificationError() }
    return try launch(bundleURL.appendingPathComponent(Self.relativePath))
  }
}
