import AppKit
import Testing

@testable import DeepChatDesign

@MainActor
@Test func composerLeavesMarkedTextShortcutsToTheInputMethod() throws {
  let editor = ComposerEditor.EditorView(frame: NSRect(x: 0, y: 0, width: 240, height: 60))
  var actions: [String] = []
  editor.returnSends = true
  editor.send = { actions.append("send") }
  editor.queue = { actions.append("queue") }
  editor.stop = { actions.append("stop") }

  func key(_ code: UInt16, _ character: String, _ flags: NSEvent.ModifierFlags = []) throws -> NSEvent {
    try #require(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags,
      timestamp: 0, windowNumber: 0, context: nil, characters: character,
      charactersIgnoringModifiers: character, isARepeat: false, keyCode: code))
  }
  let shortcuts = try [key(36, "\r"), key(76, "\u{3}"), key(36, "\r", .command),
    key(48, "\t"), key(53, "\u{1b}")]
  editor.setMarkedText("にほん", selectedRange: NSRange(location: 3, length: 0),
    replacementRange: NSRange(location: NSNotFound, length: 0))
  try #require(editor.hasMarkedText())
  for event in shortcuts { #expect(!editor.handleChatShortcut(event)) }
  #expect(actions.isEmpty)
  #expect(editor.string == "にほん")

  editor.insertText("日本", replacementRange: NSRange(location: NSNotFound, length: 0))
  try #require(!editor.hasMarkedText())
  #expect(editor.string == "日本")
  for event in shortcuts { #expect(editor.handleChatShortcut(event)) }
  #expect(actions == ["send", "send", "send", "queue", "stop"])
  #expect(try !editor.handleChatShortcut(key(36, "\r", .shift)))
}
