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

@Test func workspaceCatalogNeverAdoptsAReplacementAtASavedPath() throws {
  try withCatalogFixture { catalog, directory in
    let fs = FileManager.default
    let chosen = directory.appendingPathComponent("chosen", isDirectory: true)
    let moved = directory.appendingPathComponent("moved", isDirectory: true)
    try fs.createDirectory(at: chosen, withIntermediateDirectories: false)
    let added = try catalog.register(chosen).entry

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
    #expect(try catalog.load() == [added])
    _ = try catalog.remove(id: added.id)
    #expect(try catalog.register(chosen).entry.id != added.id)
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
