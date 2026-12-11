import Foundation
import Testing

@testable import DeepChatMacApp

@Test func keepsExactReadOnlyCopiesOfElectronExports() throws {
  try withTranscriptTestDirectory { directory in
    let markdown = """
      # 会话：本地验证

      **Export Time:** 12/11/2026, 10:00:00 PM
      **Conversation ID:** fixture-md
      **Message Count:** 2
      **Model:** local-fixture
      **Provider:** custom

      ---

      ## 👤 用户 (12/11/2026, 10:00:00 PM)

      Is this content kept as text?

      ## 🤖 助手 (12/11/2026, 10:00:01 PM)

      Yes. ![example](https://example.invalid/image) <img src='file:///fixture'>

      """
    let text = """
      # Plain export
      ==============

      导出时间: 12/11/2026, 10:00:00 PM
      会话ID: fixture-txt
      消息数量: 1

      \(String(repeating: "-", count: 80))

      [用户] 12/11/2026, 10:00:00 PM

      Text export.
      """
    let profile = directory.appendingPathComponent("profile", isDirectory: true)
    let library = ImportedTranscripts(profile: profile)
    for (filename, content, title) in [
      ("export_deepchat_fixture.md", markdown, "会话：本地验证"),
      ("export_deepchat_fixture.txt", text, "# Plain export"),
    ] {
      let source = directory.appendingPathComponent(filename)
      try Data(content.utf8).write(to: source)
      let imported = try library.add(from: source)
      #expect(imported.title == title)
      let reloadedLibrary = ImportedTranscripts(profile: profile)
      #expect(try reloadedLibrary.entries().contains(imported))
      #expect(try reloadedLibrary.text(for: imported) == content)
      try reloadedLibrary.remove(imported)
      #expect(try reloadedLibrary.entries().isEmpty)
      #expect(try Data(contentsOf: source) == Data(content.utf8))
    }
  }
}

@Test func boundsTranscriptsAndRejectsSymlinks() throws {
  try withTranscriptTestDirectory { directory in
    let source = directory.appendingPathComponent("fixture.txt")
    let profile = directory.appendingPathComponent("profile", isDirectory: true)
    let library = ImportedTranscripts(profile: profile)
    try Data(repeating: 65, count: ImportedTranscripts.maximumBytes + 1).write(to: source)
    #expect(throws: TranscriptImportError.tooLarge) { try library.add(from: source) }
    try Data([0xFF]).write(to: source)
    #expect(throws: TranscriptImportError.invalidText) { try library.add(from: source) }
    try Data("fixture".utf8).write(to: source)
    let link = directory.appendingPathComponent("link.txt")
    try FileManager.default.createSymbolicLink(at: link, withDestinationURL: source)
    #expect(throws: TranscriptImportError.unreadableFile) { try library.add(from: link) }

    let entries = try (0..<ImportedTranscripts.maximumEntries).map { _ in try library.add(from: source) }
    #expect(try library.entries().count == ImportedTranscripts.maximumEntries)
    #expect(throws: TranscriptImportError.libraryFull) { try library.add(from: source) }
    let entry = try #require(entries.first)
    let stored = profile.appendingPathComponent("imported-transcripts").appendingPathComponent(entry.id)
    try FileManager.default.removeItem(at: stored)
    try FileManager.default.createSymbolicLink(at: stored, withDestinationURL: source)
    #expect(throws: TranscriptImportError.libraryUnavailable) { try library.text(for: entry) }
    try library.remove(entry)
    #expect(try Data(contentsOf: source) == Data("fixture".utf8))
  }
}

private func withTranscriptTestDirectory(_ run: (URL) throws -> Void) throws {
  let directory = FileManager.default.temporaryDirectory
    .appendingPathComponent("imported-transcript-tests-\(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
  defer { try? FileManager.default.removeItem(at: directory) }
  try run(directory)
}
