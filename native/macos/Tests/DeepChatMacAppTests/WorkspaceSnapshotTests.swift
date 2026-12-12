import Darwin
import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

@Test func workspaceFilesStayOnTheChosenDirectoryAndRejectReplacedEntries() throws {
  try withWorkspaceFixture { directory in
    let fs = FileManager.default
    let chosen = directory.appendingPathComponent("chosen")
    let outside = directory.appendingPathComponent("outside")
    let parked = directory.appendingPathComponent("parked")
    let folder = chosen.appendingPathComponent("folder")
    try fs.createDirectory(at: folder, withIntermediateDirectories: true)
    try fs.createDirectory(at: outside, withIntermediateDirectories: true)
    let original = folder.appendingPathComponent("notes.md")
    let other = outside.appendingPathComponent("notes.md")
    try Data("Original workspace notes 文本".utf8).write(to: original)
    try Data("Other directory notes".utf8).write(to: other)
    try Data("Hidden".utf8).write(to: chosen.appendingPathComponent(".hidden"))
    try fs.createDirectory(at: chosen.appendingPathComponent("build"), withIntermediateDirectories: false)
    try fs.createSymbolicLink(at: chosen.appendingPathComponent("symlink-folder"), withDestinationURL: outside)
    try fs.createSymbolicLink(at: chosen.appendingPathComponent("symlink-file"), withDestinationURL: other)
    try fs.linkItem(at: other, to: chosen.appendingPathComponent("hard-link"))
    let fifo = chosen.appendingPathComponent("named-pipe")
    try #require(mkfifo(fifo.path, 0o600) == 0)

    let snapshot = try WorkspaceSnapshot(directory: chosen)
    let root = try snapshot.list([])
    #expect(root.entries.map(\.name) == ["folder"])
    #expect(!root.truncated)
    let first = try #require(root.entries.first)
    let notes = try #require(try snapshot.list([first]).entries.first)
    #expect(try snapshot.readDocument(notes, in: [first]).document?.text == "Original workspace notes 文本")

    // A path replacement must not transfer the access from the user's selected root.
    try fs.moveItem(at: chosen, to: parked)
    try fs.createSymbolicLink(at: chosen, withDestinationURL: outside)
    #expect(throws: WorkspaceSnapshot.BrowseError.unavailable) { try WorkspaceSnapshot(directory: chosen) }
    #expect(try snapshot.list([]).entries.map(\.name) == ["folder"])

    let movedFolder = parked.appendingPathComponent("folder")
    let movedNotes = movedFolder.appendingPathComponent("notes.md")
    try fs.moveItem(at: movedNotes, to: movedFolder.appendingPathComponent("retained.md"))
    try Data("New file at old name".utf8).write(to: movedNotes)
    #expect(throws: WorkspaceSnapshot.BrowseError.changed) { try snapshot.readDocument(notes, in: [first]) }
    try fs.moveItem(at: movedFolder, to: parked.appendingPathComponent("retained-folder"))
    try fs.createSymbolicLink(at: movedFolder, withDestinationURL: outside)
    #expect(throws: WorkspaceSnapshot.BrowseError.changed) { try snapshot.list([first]) }
  }
}

@Test func workspaceRevealOnlyAcceptsTheOriginallyChosenDirectory() throws {
  try withWorkspaceFixture { directory in
    let fs = FileManager.default
    let chosen = directory.appendingPathComponent("chosen", isDirectory: true)
    let moved = directory.appendingPathComponent("moved", isDirectory: true)
    try fs.createDirectory(at: chosen, withIntermediateDirectories: false)
    let snapshot = try WorkspaceSnapshot(directory: chosen)
    #expect(try snapshot.directoryForReveal() == chosen)

    try fs.moveItem(at: chosen, to: moved)
    #expect(throws: WorkspaceSnapshot.BrowseError.changed) { try snapshot.directoryForReveal() }
    try fs.createDirectory(at: chosen, withIntermediateDirectories: false)
    #expect(throws: WorkspaceSnapshot.BrowseError.changed) { try snapshot.directoryForReveal() }
    try fs.removeItem(at: chosen)
    try fs.createSymbolicLink(atPath: chosen.path, withDestinationPath: moved.path)
    #expect(throws: WorkspaceSnapshot.BrowseError.changed) { try snapshot.directoryForReveal() }
  }
}

@Test func workspaceFileListsAndTextPreviewsHaveLimits() throws {
  try withWorkspaceFixture { directory in
    let fs = FileManager.default
    let largeFolder = directory.appendingPathComponent("many")
    try fs.createDirectory(at: largeFolder, withIntermediateDirectories: false)
    for index in 0..<300 {
      try Data().write(to: largeFolder.appendingPathComponent("file-\(index)"))
    }
    try Data(repeating: 65, count: ChatDocumentAttachment.maximumBytes + 1)
      .write(to: directory.appendingPathComponent("large.txt"))
    try Data([0xc3, 0x28]).write(to: directory.appendingPathComponent("invalid.txt"))
    try Data([0x41, 0, 0x42]).write(to: directory.appendingPathComponent("nul.txt"))
    let snapshot = try WorkspaceSnapshot(directory: directory)
    let root = try snapshot.list([])
    #expect(root.entries.first?.isDirectory == true)
    let many = try #require(root.entries.first)
    let listing = try snapshot.list([many])
    #expect(listing.truncated && !listing.entries.isEmpty && listing.entries.count < 300)
    let tooLarge = try #require(root.entries.first { $0.name == "large.txt" })
    #expect(throws: ChatAttachmentDraft.DocumentError.tooLarge) { try snapshot.readDocument(tooLarge, in: []) }
    for name in ["invalid.txt", "nul.txt"] {
      let entry = try #require(root.entries.first { $0.name == name })
      #expect(throws: ChatAttachmentDraft.DocumentError.invalidText) { try snapshot.readDocument(entry, in: []) }
    }
  }
}

private func withWorkspaceFixture(_ run: (URL) throws -> Void) throws {
  let fs = FileManager.default
  let directory = fs.temporaryDirectory.appendingPathComponent("dc-workspace-\(UUID().uuidString)")
  try fs.createDirectory(at: directory, withIntermediateDirectories: false)
  defer { try? fs.removeItem(at: directory) }
  try run(directory)
}
