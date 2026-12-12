import Foundation
import Testing

@testable import DeepChatMacApp

@Test func workspaceCatalogKeepsArchivedFoldersAndOnlyForgetsMetadata() throws {
  try withCatalogFixture { catalog, directory in
    let fs = FileManager.default
    let chosen = directory.appendingPathComponent("Chosen 工作区", isDirectory: true)
    try fs.createDirectory(at: chosen, withIntermediateDirectories: false)
    let notes = chosen.appendingPathComponent("notes.md")
    try Data("Original workspace text".utf8).write(to: notes)
    try catalog.files.write("Existing conversation draft", for: .session("fixture"))

    #expect(try catalog.load().isEmpty)
    let added = try catalog.register(chosen)
    #expect(added.entries == [added.entry])
    #expect(added.entry.displayName == "Chosen 工作区")
    #expect(try added.entry.directoryForNewChat().path == added.entry.path)
    let archived = try #require(try catalog.setArchived(true, id: added.entry.id).first)
    let reopened = WorkspaceCatalog(files: catalog.files)
    #expect(try reopened.load() == [archived])
    #expect(archived.isArchived)
    #expect(try reopened.register(chosen).entry == archived)
    #expect(throws: WorkspaceCatalog.CatalogError.archived) { try archived.directoryForNewChat() }
    let restored = try #require(try reopened.setArchived(false, id: archived.id).first)
    #expect(restored == added.entry)
    #expect(try restored.directoryForNewChat().path == added.entry.path)

    #expect(try reopened.remove(id: restored.id).isEmpty)
    #expect(try catalog.load().isEmpty)
    #expect(try String(contentsOf: notes, encoding: .utf8) == "Original workspace text")
    #expect(try catalog.files.read(.session("fixture")) == "Existing conversation draft")
  }
}

@Test func workspaceCatalogPersistsAndClearsTheDefaultInTheSameFile() throws {
  try withCatalogFixture { catalog, directory in
    let fs = FileManager.default
    let firstURL = directory.appendingPathComponent("first", isDirectory: true)
    let secondURL = directory.appendingPathComponent("second", isDirectory: true)
    try fs.createDirectory(at: firstURL, withIntermediateDirectories: false)
    try fs.createDirectory(at: secondURL, withIntermediateDirectories: false)
    let first = try catalog.register(firstURL).entry
    let second = try catalog.register(secondURL).entry
    // These rows have the original catalog's fields, before it stored a default.
    #expect(try !catalog.files.read(.workspaceCatalog).contains("defaultForNewChats"))
    let reopened = WorkspaceCatalog(files: catalog.files)
    #expect(try reopened.load().allSatisfy { !$0.isDefault })
    #expect(try catalog.setDefault(first.id).filter(\.isDefault).map(\.id) == [first.id])
    #expect(try reopened.load().filter(\.isDefault).map(\.id) == [first.id])
    #expect(try reopened.setDefault(second.id).filter(\.isDefault).map(\.id) == [second.id])
    #expect(try catalog.setDefault(nil).allSatisfy { !$0.isDefault })
    _ = try catalog.setDefault(first.id)
    _ = try catalog.setArchived(true, id: first.id)
    #expect(try reopened.load().allSatisfy { !$0.isDefault })
    #expect(throws: WorkspaceCatalog.CatalogError.archived) { try reopened.setDefault(first.id) }
    #expect(try reopened.setArchived(false, id: first.id).allSatisfy { !$0.isDefault })
    _ = try reopened.setDefault(second.id)
    _ = try reopened.remove(id: second.id)
    #expect(try catalog.load() == [first])
  }
}

@Test func workspaceCatalogPersistsActiveOrderAcrossArchivedFolders() throws {
  try withCatalogFixture { catalog, directory in
    let ids = try ["A", "B", "C"].map { name in
      let url = directory.appendingPathComponent(name)
      try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
      return try catalog.register(url).entry.id
    }
    _ = try catalog.setDefault(ids[0])
    _ = try catalog.setArchived(true, id: ids[1])
    _ = try catalog.moveActive(ids[2], up: true)
    let reopened = WorkspaceCatalog(files: catalog.files)
    let reordered = try reopened.load()
    #expect(reordered.map(\.id) == ids.reversed())
    #expect(reordered.first(where: \.isDefault)?.id == ids[0])
    #expect(try reopened.moveActive(ids[2], up: true) == reordered)
    #expect(try reopened.moveActive(ids[0], up: false) == reordered)
    #expect(throws: WorkspaceCatalog.CatalogError.archived) { try reopened.moveActive(ids[1], up: true) }
    #expect(try reopened.moveActive(ids[2], up: false).map(\.id) == ids)
  }
}

@Test func workspaceCatalogNeverAdoptsAReplacementAtASavedPath() throws {
  try withCatalogFixture { catalog, directory in
    let fs = FileManager.default
    let chosen = directory.appendingPathComponent("chosen", isDirectory: true)
    let moved = directory.appendingPathComponent("moved", isDirectory: true)
    try fs.createDirectory(at: chosen, withIntermediateDirectories: false)
    let id = try catalog.register(chosen).entry.id
    let added = try #require(try catalog.setDefault(id).first(where: \.isDefault))

    try fs.moveItem(at: chosen, to: moved)
    #expect(try catalog.load() == [added])
    #expect(throws: WorkspaceCatalog.CatalogError.invalidDirectory) { try added.directoryForNewChat() }
    try fs.createSymbolicLink(atPath: chosen.path, withDestinationPath: moved.path)
    #expect(throws: WorkspaceCatalog.CatalogError.invalidDirectory) { try catalog.register(chosen) }
    #expect(throws: WorkspaceCatalog.CatalogError.invalidDirectory) { try added.directoryForNewChat() }
    try fs.removeItem(at: chosen)
    try fs.createDirectory(at: chosen, withIntermediateDirectories: false)
    #expect(throws: WorkspaceCatalog.CatalogError.changed) { try catalog.register(chosen) }
    #expect(throws: WorkspaceCatalog.CatalogError.changed) { try added.directoryForNewChat() }
    #expect(throws: WorkspaceCatalog.CatalogError.changed) { try catalog.setDefault(added.id) }
    #expect(try catalog.load() == [added])
    _ = try catalog.remove(id: added.id)
    #expect(try catalog.register(chosen).entry.id != added.id)
  }
}

@Test func workspaceCatalogKeepsExplicitDraftChoicesAcrossDefaultChangesAndRestart() throws {
  try withCatalogFixture { catalog, directory in
    let files = catalog.files
    let firstURL = directory.appendingPathComponent("first", isDirectory: true)
    let nextURL = directory.appendingPathComponent("next", isDirectory: true)
    try FileManager.default.createDirectory(at: firstURL, withIntermediateDirectories: false)
    try FileManager.default.createDirectory(at: nextURL, withIntermediateDirectories: false)
    let first = try catalog.register(firstURL).entry
    let next = try catalog.register(nextURL).entry
    #expect(NewChatWorkspace.preferred(in: try catalog.load()) == .privateWorkspace)
    let explicit = NewChatWorkspace.preferred(in: try catalog.setDefault(first.id))
    try files.writeWorkspaceChoice(explicit, for: "first-agent")
    try files.writeWorkspaceChoice(.privateWorkspace, for: "private-agent")
    try files.write("kept draft", for: .agent("first-agent"))

    let entries = try catalog.setDefault(next.id)
    let reopened = NewAgentDrafts(profile: files.profile)
    let inherited = NewChatWorkspace.preferred(in: entries)
    #expect(inherited == .saved(next.id, path: next.path))
    #expect(try reopened.readWorkspaceChoice(for: "new-agent") == nil)
    let draft = try #require(try reopened.readWorkspaceChoice(for: "first-agent"))
    let privateDraft = try #require(try reopened.readWorkspaceChoice(for: "private-agent"))
    #expect(try draft.directory(in: entries) { _ in false }?.path == first.path)
    #expect(try privateDraft.directory(in: entries) { _ in false } == nil)
    let removed = try catalog.remove(id: first.id)
    #expect(throws: WorkspaceCatalog.CatalogError.missing) { try draft.directory(in: removed) { _ in true } }
    #expect(try reopened.read(.agent("first-agent")) == "kept draft")
    try reopened.writeWorkspaceChoice(nil, for: "first-agent")
    #expect(try files.readWorkspaceChoice(for: "first-agent") == nil)
    #expect(try files.readWorkspaceChoice(for: "private-agent") == .privateWorkspace)
    #expect(throws: WorkspaceCatalog.CatalogError.unavailable) {
      try NewChatWorkspace.preferred(in: nil).directory(in: nil) { _ in false }
    }
  }
}

@Test func workspaceCatalogRechecksHistoryWorkspaceIdentityBeforeUsingRestoredDrafts() throws {
  try withCatalogFixture { catalog, directory in
    let fs = FileManager.default
    let url = directory.appendingPathComponent("recent", isDirectory: true)
    try fs.createDirectory(at: url, withIntermediateDirectories: false)
    let original = try WorkspaceCatalog.selectedFolder(url)
    try catalog.files.writeWorkspaceChoice(.history(url, folder: original), for: "agent")
    let restored = try #require(try catalog.files.readWorkspaceChoice(for: "agent"))
    #expect(try restored.directory(in: []) { $0 == url.path } == url)
    #expect(throws: WorkspaceCatalog.CatalogError.missing) { try restored.directory(in: []) { _ in false } }
    try fs.moveItem(at: url, to: directory.appendingPathComponent("moved"))
    try fs.createDirectory(at: url, withIntermediateDirectories: false)
    #expect(throws: WorkspaceCatalog.CatalogError.changed) { try restored.directory(in: []) { _ in true } }
  }
}

@Test func workspaceCatalogRejectsCorruptedDataWithoutReplacingIt() throws {
  try withCatalogFixture { catalog, directory in
    let chosen = directory.appendingPathComponent("chosen", isDirectory: true)
    try FileManager.default.createDirectory(at: chosen, withIntermediateDirectories: false)
    let added = try catalog.register(chosen).entry
    let duplicates = String(decoding: try JSONEncoder().encode([added, added]), as: UTF8.self)
    try catalog.files.write(duplicates, for: .workspaceCatalog)
    #expect(throws: WorkspaceCatalog.CatalogError.unavailable) { try catalog.load() }
    #expect(throws: WorkspaceCatalog.CatalogError.unavailable) { try catalog.register(chosen) }
    #expect(throws: WorkspaceCatalog.CatalogError.unavailable) { try catalog.remove(id: added.id) }
    #expect(try catalog.files.read(.workspaceCatalog) == duplicates)

    let file = catalog.files.profile.appendingPathComponent("workspace-catalog-v1.json")
    try Data().write(to: file)
    #expect(throws: WorkspaceCatalog.CatalogError.unavailable) { try catalog.register(chosen) }
    #expect(try Data(contentsOf: file).isEmpty)
  }
}

private func withCatalogFixture(_ run: (WorkspaceCatalog, URL) throws -> Void) throws {
  let fs = FileManager.default
  let directory = URL(fileURLWithPath: "/tmp/dc-catalog-\(UUID().uuidString)", isDirectory: true)
  let profile = directory.appendingPathComponent("profile", isDirectory: true)
  try fs.createDirectory(at: profile, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  defer { try? fs.removeItem(at: directory) }
  try run(WorkspaceCatalog(files: NewAgentDrafts(profile: profile)), directory)
}
