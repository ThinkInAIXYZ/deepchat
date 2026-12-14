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

@Test func workspaceDirectoryResolutionSyncsWithSessionAndPrivateWorkspace() throws {
  func makeSession(id: String, cwd: String, detached: Bool = false) throws -> ChatSession {
    let payload: [String: Any] = [
      "id": id,
      "title": id,
      "cwd": cwd,
      "projectDetached": detached,
      "isArchived": false,
    ]
    let data = try JSONSerialization.data(withJSONObject: payload)
    return try JSONDecoder().decode(ChatSession.self, from: data)
  }

  let privateWorkspace = URL(fileURLWithPath: "/tmp/dc-profile/workspace", isDirectory: true)
  let projectSession = try makeSession(id: "s1", cwd: "/tmp/projects/demo")
  let privateSession = try makeSession(id: "s2", cwd: privateWorkspace.path)
  let detachedSession = try makeSession(id: "s3", cwd: "/tmp/projects/demo", detached: true)

  #expect(
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: projectSession,
      newChatWorkspace: .privateWorkspace,
      privateWorkspaceURL: privateWorkspace
    )?.path == "/tmp/projects/demo"
  )
  #expect(
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: privateSession,
      newChatWorkspace: .unavailable,
      privateWorkspaceURL: privateWorkspace
    )?.path == privateWorkspace.path
  )
  #expect(
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: detachedSession,
      newChatWorkspace: .privateWorkspace,
      privateWorkspaceURL: privateWorkspace
    ) == nil
  )
  #expect(
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: nil,
      newChatWorkspace: .saved(UUID(), path: "/tmp/projects/saved"),
      privateWorkspaceURL: privateWorkspace
    )?.path == "/tmp/projects/saved"
  )
  #expect(
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: nil,
      newChatWorkspace: .privateWorkspace,
      privateWorkspaceURL: privateWorkspace
    )?.path == privateWorkspace.path
  )
  #expect(
    WorkspaceFilesView.resolvedWorkspaceDirectory(
      session: nil,
      newChatWorkspace: .unavailable,
      privateWorkspaceURL: privateWorkspace
    ) == nil
  )
}

@Test func inspectorPanelLayoutClampsSplitModeAndExpandsToFullscreenWithBoundedFloatingChat() {
  // Narrow window split mode: never overflows or clips right panel
  let narrowSplit = InspectorPanelLayout.compute(
    containerSize: CGSize(width: 700, height: 680),
    inspectorOpen: true,
    inspectorExpanded: false,
    preferredInspectorWidth: 520,
    headerHeight: 46,
    bottomClearance: 16,
    floatingOffset: .zero
  )
  #expect(!narrowSplit.isFullscreen)
  #expect(narrowSplit.splitInspectorWidth <= narrowSplit.maxInspectorWidth)
  #expect(narrowSplit.splitChatWidth + narrowSplit.splitInspectorWidth == 700)
  #expect(narrowSplit.splitChatWidth >= 290)

  // Expanded mode: inspector fills 100% of container width, floating chat card stays strictly bounded
  let expanded = InspectorPanelLayout.compute(
    containerSize: CGSize(width: 960, height: 760),
    inspectorOpen: true,
    inspectorExpanded: true,
    preferredInspectorWidth: 340,
    headerHeight: 46,
    bottomClearance: 42,
    floatingOffset: CGSize(width: -2000, height: -2000)
  )
  #expect(expanded.isFullscreen)
  #expect(expanded.splitInspectorWidth == 960)
  #expect(expanded.floatingCardSize.width == 430)
  #expect(expanded.floatingCardOrigin.x == 14)
  #expect(expanded.floatingCardOrigin.y == 54) // headerHeight(46) + 8
  #expect(expanded.floatingCardOrigin.x + expanded.floatingCardSize.width <= 960 - 14)
  #expect(expanded.floatingCardOrigin.y + expanded.floatingCardSize.height <= 760 - 14)

  // Extreme positive drag stays clamped to trailing/bottom margin
  let draggedBottomRight = InspectorPanelLayout.compute(
    containerSize: CGSize(width: 960, height: 760),
    inspectorOpen: true,
    inspectorExpanded: true,
    preferredInspectorWidth: 340,
    headerHeight: 46,
    bottomClearance: 42,
    floatingOffset: CGSize(width: 2000, height: 2000)
  )
  #expect(draggedBottomRight.floatingCardOrigin.x == 960 - draggedBottomRight.floatingCardSize.width - 14)
  #expect(draggedBottomRight.floatingCardOrigin.y == 760 - draggedBottomRight.floatingCardSize.height - 14)
}

@Test func composerMentionTriggerDetectsAtAndSlashWithoutFalsePositives() {
  // @ triggers at start, after space, and after newline
  let startAt = ComposerMentionTrigger.detect(in: "@")
  #expect(startAt?.kind == .at)
  #expect(startAt?.query == "")

  let midAt = ComposerMentionTrigger.detect(in: "Please inspect @src/App")
  #expect(midAt?.kind == .at)
  #expect(midAt?.query == "src/App")
  #expect(midAt?.replacing(in: "Please inspect @src/App", with: "@src/App.swift ") == "Please inspect @src/App.swift ")

  let lineAt = ComposerMentionTrigger.detect(in: "Compare:\n@notes")
  #expect(lineAt?.kind == .at)
  #expect(lineAt?.query == "notes")

  // Trailing whitespace closes mention; emails and quoted references do not trigger
  #expect(ComposerMentionTrigger.detect(in: "Check @notes ") == nil)
  #expect(ComposerMentionTrigger.detect(in: "Contact user@example.com") == nil)
  #expect(ComposerMentionTrigger.detect(in: "See @\"Previous Chat\"") == nil)

  // Slash triggers on final line start only, never on URLs
  let slash = ComposerMentionTrigger.detect(in: "Context line\n/comp")
  #expect(slash?.kind == .slash)
  #expect(slash?.query == "comp")
  #expect(slash?.removingToken(in: "Context line\n/comp") == "Context line")
  #expect(ComposerMentionTrigger.detect(in: "Open https://example.com/path") == nil)
  #expect(ComposerMentionTrigger.detect(in: "hello /skill") == nil)
}

@Test func workspaceSearchFilesFindsNestedFilesWhileRespectingBoundaries() throws {
  try withWorkspaceFixture { directory in
    let fs = FileManager.default
    let chosen = directory.appendingPathComponent("chosen", isDirectory: true)
    let srcDir = chosen.appendingPathComponent("src/components", isDirectory: true)
    let ignoredDir = chosen.appendingPathComponent("node_modules/pkg", isDirectory: true)
    let outsideDir = directory.appendingPathComponent("outside", isDirectory: true)
    try fs.createDirectory(at: srcDir, withIntermediateDirectories: true)
    try fs.createDirectory(at: ignoredDir, withIntermediateDirectories: true)
    try fs.createDirectory(at: outsideDir, withIntermediateDirectories: true)

    let targetFile = srcDir.appendingPathComponent("MentionPopover.swift")
    try Data("struct MentionPopover {}".utf8).write(to: targetFile)
    try Data("# Readme".utf8).write(to: chosen.appendingPathComponent("README.md"))
    try Data("secret".utf8).write(to: chosen.appendingPathComponent(".env"))
    try Data("ignored".utf8).write(to: ignoredDir.appendingPathComponent("MentionIgnored.js"))
    let outsideFile = outsideDir.appendingPathComponent("MentionOutside.txt")
    try Data("outside".utf8).write(to: outsideFile)
    try fs.createSymbolicLink(at: chosen.appendingPathComponent("MentionLink.txt"), withDestinationURL: outsideFile)
    try fs.createSymbolicLink(at: chosen.appendingPathComponent("outside-link"), withDestinationURL: outsideDir)

    let snapshot = try WorkspaceSnapshot(directory: chosen)
    let allHits = try snapshot.searchFiles(query: "", limit: 10)
    #expect(allHits.map(\.relativePath).sorted() == ["README.md", "src/components/MentionPopover.swift"])

    let queryHits = try snapshot.searchFiles(query: "Mention", limit: 10)
    #expect(queryHits.count == 1)
    let hit = try #require(queryHits.first)
    #expect(hit.relativePath == "src/components/MentionPopover.swift")
    #expect(try snapshot.readDocument(hit.entry, in: hit.parents).document?.text == "struct MentionPopover {}")
  }
}

private func withWorkspaceFixture(_ run: (URL) throws -> Void) throws {
  let fs = FileManager.default
  let directory = fs.temporaryDirectory.appendingPathComponent("dc-workspace-\(UUID().uuidString)")
  try fs.createDirectory(at: directory, withIntermediateDirectories: false)
  defer { try? fs.removeItem(at: directory) }
  try run(directory)
}
