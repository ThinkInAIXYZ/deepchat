import Darwin
import Foundation
import Testing

@testable import DeepChatMacApp

struct BundledHostTests {
  private let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

  @Test func requiresCompleteSignedMetadata() {
    let bundle = URL(fileURLWithPath: "/unused.app")
    for info: [String: Any] in [[:], ["DeepChatHostSHA256": digest],
      ["DeepChatHostSHA256": digest, "DeepChatHostSize": true],
      ["DeepChatHostSHA256": digest, "DeepChatHostSize": 3.5],
      ["DeepChatHostSHA256": digest.uppercased(), "DeepChatHostSize": 3]] {
      #expect(throws: BundledHost.VerificationError.self) { try BundledHost(bundleURL: bundle, info: info) }
    }
  }

  @Test func verifiesEmbeddedBytesAndRefusesReplacedFilesOrDirectories() throws {
    let manager = FileManager.default
    let root = manager.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    let bundle = root.appendingPathComponent("Preview.app", isDirectory: true)
    let helpers = bundle.appendingPathComponent("Contents/Helpers", isDirectory: true)
    try manager.createDirectory(at: helpers, withIntermediateDirectories: true)
    defer { try? manager.removeItem(at: root) }
    let executable = helpers.appendingPathComponent("deepchat-dim-host")
    let outside = root.appendingPathComponent("Outside", isDirectory: true)
    try Data("abc".utf8).write(to: executable)
    #expect(chmod(executable.path, 0o700) == 0)
    let host = try BundledHost(bundleURL: bundle, info: ["DeepChatHostSHA256": digest, "DeepChatHostSize": 3])
    #expect(try host.withExecutable { $0 } == executable)
    try Data("abd".utf8).write(to: executable)
    #expect(throws: BundledHost.VerificationError.self) { try host.withExecutable { _ in } }
    try Data("abc".utf8).write(to: executable)
    try manager.moveItem(at: helpers, to: outside)
    try manager.createSymbolicLink(at: helpers, withDestinationURL: outside)
    #expect(throws: BundledHost.VerificationError.self) { try host.withExecutable { _ in } }
    try manager.removeItem(at: helpers)
    try manager.createDirectory(at: helpers, withIntermediateDirectories: false)
    try manager.createSymbolicLink(at: executable, withDestinationURL: outside.appendingPathComponent("deepchat-dim-host"))
    #expect(throws: BundledHost.VerificationError.self) { try host.withExecutable { _ in } }
  }
}
