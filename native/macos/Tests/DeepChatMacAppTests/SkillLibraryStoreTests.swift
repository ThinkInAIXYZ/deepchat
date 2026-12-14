import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

@MainActor
@Test func skillLibraryPersistsParsesAndRejectsOversizedOrSymlinkFiles() throws {
  let root = FileManager.default.temporaryDirectory
    .appendingPathComponent("dc-skills-\(UUID().uuidString.prefix(8))", isDirectory: true)
  try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
  defer { try? FileManager.default.removeItem(at: root) }

  let store = SkillLibraryStore(profile: root)
  #expect(store.skills.isEmpty)

  try store.save(
    title: "Code Review",
    content: """
    # Strict Code Review

    Review diffs for security, correctness, and edge cases.
    """
  )
  #expect(store.skills.count == 1)
  let saved = try #require(store.skills.first)
  #expect(saved.id == "code-review")
  #expect(saved.title == "Strict Code Review")
  #expect(saved.summary.contains("Review diffs"))

  // Reject oversized content beyond the 8 KiB skill snapshot bound.
  let oversized = String(repeating: "a", count: ChatSkillAttachment.maximumBytes + 16)
  #expect(throws: SkillLibraryStore.SkillError.tooLarge) {
    try store.save(title: "Too Big", content: oversized)
  }

  // Symlinked markdown files in the skills folder must never be loaded.
  let outside = root.appendingPathComponent("secret.md")
  try "# Outside\nSecret".write(to: outside, atomically: true, encoding: .utf8)
  let link = root.appendingPathComponent("skills/linked.md")
  try FileManager.default.createSymbolicLink(at: link, withDestinationURL: outside)
  store.reload()
  #expect(store.skills.map(\.id) == ["code-review"])

  // Deleting removes the stored skill cleanly.
  try store.delete(id: saved.id)
  #expect(store.skills.isEmpty)
}
