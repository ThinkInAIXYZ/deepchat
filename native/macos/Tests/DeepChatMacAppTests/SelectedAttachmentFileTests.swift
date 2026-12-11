import Darwin
import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

@Test func selectedDocumentIsABoundedLocalUTF8Snapshot() throws {
  let fs = FileManager.default
  let directory = fs.temporaryDirectory.appendingPathComponent("dc-attachment-\(UUID().uuidString)")
  try fs.createDirectory(at: directory, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  defer { try? fs.removeItem(at: directory) }

  let url = directory.appendingPathComponent("notes.md")
  let text = String(repeating: "é", count: ChatDocumentAttachment.maximumBytes / 2)
  let bytes = Data(text.utf8)
  try bytes.write(to: url)
  let selected = try ChatAttachmentDraft.loadDocument(url)
  #expect(selected.name == "notes.md")

  try (bytes + Data([0x41])).write(to: url, options: .atomic)
  #expect(selected.document?.text == text)
  #expect(throws: ChatAttachmentDraft.DocumentError.tooLarge) { try ChatAttachmentDraft.loadDocument(url) }
  for invalid in [Data([0xc3, 0x28]), Data([0x41, 0, 0x42]), Data(" \n\t".utf8)] {
    try invalid.write(to: url)
    #expect(throws: ChatAttachmentDraft.DocumentError.invalidText) { try ChatAttachmentDraft.loadDocument(url) }
  }

  // A valid payload is still refused if it is reachable only by following the selected symlink.
  try bytes.write(to: url)
  let symlink = directory.appendingPathComponent("shortcut.md")
  try fs.createSymbolicLink(at: symlink, withDestinationURL: url)
  #expect(throws: ChatAttachmentDraft.DocumentError.unreadable) { try ChatAttachmentDraft.loadDocument(symlink) }
  let fifo = directory.appendingPathComponent("pipe.txt")
  try #require(mkfifo(fifo.path, 0o600) == 0)
  #expect(throws: ChatAttachmentDraft.DocumentError.unreadable) { try ChatAttachmentDraft.loadDocument(fifo) }
}

@Test func selectedSkillUsesOnlyTheReviewedSnapshot() throws {
  let fs = FileManager.default
  let directory = fs.temporaryDirectory.appendingPathComponent("dc-skill-\(UUID().uuidString)")
  try fs.createDirectory(at: directory, withIntermediateDirectories: false)
  defer { try? fs.removeItem(at: directory) }
  let url = directory.appendingPathComponent("SKILL.md")
  let text = "# Selected skill\nSee ./unselected.sh"
  try Data(text.utf8).write(to: url)
  let selected = try ChatAttachmentDraft.loadSkill(url)
  try Data("Updated after review".utf8).write(to: url, options: .atomic)
  #expect(selected.skill?.text == text)
  #expect(selected.document == nil)
  let renamed = directory.appendingPathComponent("notes.md")
  try fs.moveItem(at: url, to: renamed)
  #expect(throws: ChatAttachmentDraft.DocumentError.notSkill) { try ChatAttachmentDraft.loadSkill(renamed) }
  try fs.createSymbolicLink(at: url, withDestinationURL: renamed)
  #expect(throws: ChatAttachmentDraft.DocumentError.unreadable) { try ChatAttachmentDraft.loadSkill(url) }

  #expect(ChatAttachmentDraft.captionBeforeSkillCommand("/skill") == "")
  #expect(ChatAttachmentDraft.captionBeforeSkillCommand("User prompt\r\n  /skill") == "User prompt")
  #expect(ChatAttachmentDraft.captionBeforeSkillCommand("Explain /skill") == nil)
}
