import CoreGraphics
import Darwin
import Foundation
import ImageIO
import UniformTypeIdentifiers

struct SelectedChatImage: Sendable {
  static let maxEncodedBytes = 1024 * 1024
  private static let maxSourceBytes = 16 * 1024 * 1024
  private static let maxSourceDimension = 12_000
  private static let maxSourcePixels = 40_000_000

  let data: Data
  let mediaType: String

  static func load(from url: URL) throws -> SelectedChatImage {
    let bytes = try read(from: url)
    let type: UTType
    let mediaType: String
    if bytes.starts(with: [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
      type = .png
      mediaType = "image/png"
    } else if bytes.starts(with: [0xFF, 0xD8, 0xFF]) {
      type = .jpeg
      mediaType = "image/jpeg"
    } else {
      throw SelectionError.unsupportedType
    }

    let options = [kCGImageSourceShouldCache: false] as CFDictionary
    guard let source = CGImageSourceCreateWithData(bytes as CFData, options),
      CGImageSourceGetType(source) as String? == type.identifier,
      CGImageSourceGetCount(source) == 1,
      let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, options) as? [CFString: Any],
      let width = properties[kCGImagePropertyPixelWidth] as? Int,
      let height = properties[kCGImagePropertyPixelHeight] as? Int,
      width > 0, height > 0
    else { throw SelectionError.invalidImage }
    guard width <= maxSourceDimension, height <= maxSourceDimension,
      width <= maxSourcePixels / height
    else { throw SelectionError.tooLarge }

    let thumbnailOptions = [
      kCGImageSourceCreateThumbnailFromImageAlways: true,
      kCGImageSourceCreateThumbnailWithTransform: true,
      kCGImageSourceThumbnailMaxPixelSize: 2048,
      kCGImageSourceShouldCacheImmediately: true,
    ] as CFDictionary
    guard let thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, thumbnailOptions),
      CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete
    else { throw SelectionError.invalidImage }

    let longestEdge = max(thumbnail.width, thumbnail.height)
    var previous = Int.max
    for limit in [2048, 1536, 1024, 768, 512, 384] {
      let edge = min(limit, longestEdge)
      guard edge < previous else { continue }
      previous = edge
      let scale = Double(edge) / Double(longestEdge)
      let width = max(1, Int((Double(thumbnail.width) * scale).rounded()))
      let height = max(1, Int((Double(thumbnail.height) * scale).rounded()))
      let normalized = try encode(thumbnail, width: width, height: height, as: type)
      if normalized.count <= maxEncodedBytes {
        return SelectedChatImage(data: normalized, mediaType: mediaType)
      }
    }
    throw SelectionError.tooLarge
  }

  private static func read(from url: URL) throws -> Data {
    guard url.isFileURL, url.host == nil || url.host == "" || url.host == "localhost" else {
      throw SelectionError.unreadableFile
    }
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    let descriptor = Darwin.open(url.path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
    guard descriptor >= 0 else { throw SelectionError.unreadableFile }
    defer { Darwin.close(descriptor) }
    var info = stat()
    var fileSystem = statfs()
    guard fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
      fstatfs(descriptor, &fileSystem) == 0, fileSystem.f_flags & UInt32(MNT_LOCAL) != 0
    else { throw SelectionError.unreadableFile }
    guard info.st_size <= maxSourceBytes else { throw SelectionError.tooLarge }

    // Bound the descriptor read too: a file can grow after fstat.
    let file = FileHandle(fileDescriptor: descriptor, closeOnDealloc: false)
    var bytes = Data()
    do {
      while bytes.count <= maxSourceBytes,
        let chunk = try file.read(upToCount: min(64 * 1024, maxSourceBytes + 1 - bytes.count)),
        !chunk.isEmpty {
        bytes.append(chunk)
      }
    } catch {
      throw SelectionError.unreadableFile
    }
    guard bytes.count <= maxSourceBytes else { throw SelectionError.tooLarge }
    return bytes
  }

  private static func encode(_ image: CGImage, width: Int, height: Int, as type: UTType) throws -> Data {
    let alpha: CGImageAlphaInfo = type == .png ? .premultipliedLast : .noneSkipLast
    // A fresh raster carries no source EXIF, GPS, embedded thumbnail, or custom profile.
    guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
      let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
        bytesPerRow: 0, space: colorSpace, bitmapInfo: alpha.rawValue)
    else { throw SelectionError.invalidImage }
    context.interpolationQuality = .high
    context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    let output = NSMutableData()
    guard let raster = context.makeImage(),
      let destination = CGImageDestinationCreateWithData(output, type.identifier as CFString, 1, nil)
    else { throw SelectionError.invalidImage }
    let options = type == .jpeg
      ? [kCGImageDestinationLossyCompressionQuality: 0.82] as CFDictionary : nil
    CGImageDestinationAddImage(destination, raster, options)
    guard CGImageDestinationFinalize(destination) else { throw SelectionError.invalidImage }
    return output as Data
  }

  enum SelectionError: LocalizedError {
    case unreadableFile, unsupportedType, invalidImage, tooLarge

    var errorDescription: String? {
      switch self {
      case .unreadableFile: return NSLocalizedString("Choose a readable local image file.", comment: "")
      case .unsupportedType: return NSLocalizedString("Choose a JPEG or PNG image.", comment: "")
      case .invalidImage: return NSLocalizedString("This file is not a complete still image.", comment: "")
      case .tooLarge: return NSLocalizedString("This image is too large to attach.", comment: "")
      }
    }
  }
}
