import CoreGraphics
import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers

@testable import DeepChatMacApp

@Test func selectedChatImageNormalizesOrientationAndDropsSourceMetadata() throws {
  try withImageTestDirectory { directory in
    let source = directory.appendingPathComponent("photo.jpg")
    try writeImage(to: source, type: .jpeg, width: 100, height: 40, properties: [
      kCGImagePropertyOrientation: 6,
      kCGImagePropertyExifDictionary: [kCGImagePropertyExifUserComment: "private fixture metadata"],
    ])
    let before = try imageProperties(Data(contentsOf: source))
    #expect(before[kCGImagePropertyOrientation] as? Int == 6)
    let beforeExif = before[kCGImagePropertyExifDictionary] as? [CFString: Any]
    #expect(beforeExif?[kCGImagePropertyExifUserComment] as? String == "private fixture metadata")

    let image = try SelectedChatImage.load(from: source)
    let after = try imageProperties(image.data)
    #expect(image.mediaType == "image/jpeg")
    #expect(image.data.count <= SelectedChatImage.maxEncodedBytes)
    #expect(after[kCGImagePropertyPixelWidth] as? Int == 40)
    #expect(after[kCGImagePropertyPixelHeight] as? Int == 100)
    let afterExif = after[kCGImagePropertyExifDictionary] as? [CFString: Any]
    #expect(afterExif?[kCGImagePropertyExifUserComment] == nil)
  }
}

@Test func selectedChatImageDownscalesPNGToTransportBudget() throws {
  try withImageTestDirectory { directory in
    let source = directory.appendingPathComponent("fixture.png")
    let edge = 1024
    var random: UInt32 = 0xCAFEBABE
    let pixels = Data((0..<(edge * edge * 4)).map { index -> UInt8 in
      if index % 4 == 3 { return 255 }
      random = random &* 1_664_525 &+ 1_013_904_223
      return UInt8(truncatingIfNeeded: random >> 24)
    })
    let provider = try #require(CGDataProvider(data: pixels as CFData))
    let raster = try #require(CGImage(width: edge, height: edge, bitsPerComponent: 8,
      bitsPerPixel: 32, bytesPerRow: edge * 4, space: CGColorSpaceCreateDeviceRGB(),
      bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
      provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent))
    try writeImage(raster, to: source, type: .png)
    #expect(try Data(contentsOf: source).count > SelectedChatImage.maxEncodedBytes)

    let image = try SelectedChatImage.load(from: source)
    let properties = try imageProperties(image.data)
    #expect(image.mediaType == "image/png")
    #expect(image.data.count <= SelectedChatImage.maxEncodedBytes)
    let width = try #require(properties[kCGImagePropertyPixelWidth] as? Int)
    #expect(width < edge)
  }
}

@Test func selectedChatImageRejectsUnsupportedAndUnboundedFiles() throws {
  try withImageTestDirectory { directory in
    let source = directory.appendingPathComponent("fixture.png")
    try Data("<svg xmlns=\"http://www.w3.org/2000/svg\"/>".utf8).write(to: source)
    #expect(throws: SelectedChatImage.SelectionError.unsupportedType) {
      try SelectedChatImage.load(from: source)
    }
    try writeImage(to: source, type: .png, width: 12_001, height: 1)
    #expect(throws: SelectedChatImage.SelectionError.tooLarge) {
      try SelectedChatImage.load(from: source)
    }
    let handle = try FileHandle(forWritingTo: source)
    try handle.truncate(atOffset: 16 * 1024 * 1024 + 1)
    try handle.close()
    #expect(throws: SelectedChatImage.SelectionError.tooLarge) {
      try SelectedChatImage.load(from: source)
    }
    let symlink = directory.appendingPathComponent("link.png")
    try FileManager.default.createSymbolicLink(at: symlink, withDestinationURL: source)
    #expect(throws: SelectedChatImage.SelectionError.unreadableFile) {
      try SelectedChatImage.load(from: symlink)
    }
    #expect(throws: SelectedChatImage.SelectionError.unreadableFile) {
      try SelectedChatImage.load(from: URL(string: "https://example.invalid/image.png")!)
    }
  }
}

@Test func selectedChatImageReencodesPastedCGImageWithinBudget() throws {
  let context = try #require(CGContext(
    data: nil, width: 120, height: 80, bitsPerComponent: 8,
    bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
  ))
  context.setFillColor(red: 0.2, green: 0.5, blue: 0.9, alpha: 1)
  context.fill(CGRect(x: 0, y: 0, width: 120, height: 80))
  let raster = try #require(context.makeImage())
  let loaded = try SelectedChatImage.load(cgImage: raster)
  #expect(loaded.mediaType == "image/png")
  #expect(loaded.data.count <= SelectedChatImage.maxEncodedBytes)
  let props = try imageProperties(loaded.data)
  #expect(props[kCGImagePropertyPixelWidth] as? Int == 120)
  #expect(props[kCGImagePropertyPixelHeight] as? Int == 80)
}

private func imageProperties(_ data: Data) throws -> [CFString: Any] {
  let image = try #require(CGImageSourceCreateWithData(data as CFData, nil))
  return try #require(CGImageSourceCopyPropertiesAtIndex(image, 0, nil) as? [CFString: Any])
}

private func writeImage(to url: URL, type: UTType, width: Int, height: Int,
  properties: [CFString: Any] = [:]) throws
{
  let context = try #require(CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
    bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
    bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
  context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
  context.fill(CGRect(x: 0, y: 0, width: width, height: height))
  let raster = try #require(context.makeImage())
  try writeImage(raster, to: url, type: type, properties: properties)
}

private func writeImage(_ raster: CGImage, to url: URL, type: UTType,
  properties: [CFString: Any] = [:]) throws
{
  let destination = try #require(CGImageDestinationCreateWithURL(
    url as CFURL, type.identifier as CFString, 1, nil))
  CGImageDestinationAddImage(destination, raster, properties as CFDictionary)
  try #require(CGImageDestinationFinalize(destination))
}

private func withImageTestDirectory(_ run: (URL) throws -> Void) throws {
  let directory = FileManager.default.temporaryDirectory
    .appendingPathComponent("selected-chat-image-tests-\(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
  defer { try? FileManager.default.removeItem(at: directory) }
  try run(directory)
}
