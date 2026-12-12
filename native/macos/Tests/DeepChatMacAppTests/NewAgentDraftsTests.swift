import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

@Test func restoresIndependentAgentDraftsAndClearsOnlyOne() throws {
  try withDraftTestProfile { profile in
    let drafts = NewAgentDrafts(profile: profile)
    let otherID = "../../another-agent"
    let initial = "  α草稿\nA replacement can keep whitespace.  "
    try drafts.write("Old default message", for: .agent("default"))
    try drafts.write("Independent text", for: .agent(otherID))
    try drafts.write(initial, for: .agent("default"))
    try drafts.write("Existing conversation", for: .session("default"))

    let reopened = NewAgentDrafts(profile: profile)
    #expect(try reopened.read(.agent("default")) == initial)
    #expect(try reopened.read(.agent(otherID)) == "Independent text")
    #expect(try reopened.read(.agent("missing")) == "")
    try reopened.write("", for: .agent("default"))

    let afterClear = NewAgentDrafts(profile: profile)
    #expect(try afterClear.read(.agent("default")) == "")
    #expect(try afterClear.read(.agent(otherID)) == "Independent text")
    #expect(try afterClear.read(.session("default")) == "Existing conversation")
    try afterClear.write("", for: .session("default"))
    #expect(try NewAgentDrafts(profile: profile).read(.session("default")) == "")
  }
}

@Test func oversizedAgentDraftDoesNotReplaceSavedTextAndSymlinkIsNotFollowed() throws {
  try withDraftTestProfile { profile in
    let drafts = NewAgentDrafts(profile: profile)
    try drafts.write("Saved text", for: .agent("default"))
    let oversized = String(repeating: "α", count: NewAgentDrafts.maximumBytes / 2 + 1)
    #expect(throws: NewAgentDrafts.DraftError.tooLong) {
      try drafts.write(oversized, for: .agent("default"))
    }
    #expect(try drafts.read(.agent("default")) == "Saved text")

    let files = try FileManager.default.contentsOfDirectory(at: profile, includingPropertiesForKeys: nil)
    try #require(files.count == 1)
    let stored = try #require(files.first)
    let target = profile.appendingPathComponent("unrelated")
    try Data("Leave this alone".utf8).write(to: target)
    try FileManager.default.removeItem(at: stored)
    try FileManager.default.createSymbolicLink(at: stored, withDestinationURL: target)
    #expect(throws: NewAgentDrafts.DraftError.unavailable) { try drafts.read(.agent("default")) }
    #expect(throws: NewAgentDrafts.DraftError.unavailable) {
      try drafts.write("", for: .agent("default"))
    }
    #expect(try String(contentsOf: target, encoding: .utf8) == "Leave this alone")
  }
}

@Test func movesFirstMessageWithoutOverwritingAnotherDraft() throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    let firstMessage = "  首条草稿 α\n"
    try files.write(firstMessage, for: .agent("default"))
    try files.write("Another conversation", for: .session("existing"))

    #expect(throws: NewAgentDrafts.DraftError.unavailable) {
      try files.moveToNewSession(agentID: "default", sessionID: "existing")
    }
    #expect(try files.read(.agent("default")).utf8.elementsEqual(firstMessage.utf8))
    #expect(try files.read(.session("existing")) == "Another conversation")

    try files.moveToNewSession(agentID: "default", sessionID: "created")
    let reopened = NewAgentDrafts(profile: profile)
    #expect(try reopened.read(.agent("default")) == "")
    #expect(try reopened.read(.session("created")).utf8.elementsEqual(firstMessage.utf8))
    #expect(try PendingChatSubmission.read(from: reopened, sessionID: "created") == nil)
  }
}

@Test(arguments: [false, true])
func restoresAnUnconfirmedSubmissionAndOnlyClearsItsExactDraft(queued: Bool) throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    let original = "Unicode α · draft\n"
    let generation: UInt64? = queued ? 3 : nil
    let intent = PendingChatSubmission(id: UUID(), text: original, queued: queued, generation: generation)
    try files.write(original, for: .session("first"))
    try files.write("Other conversation", for: .session("second"))
    try intent.write(to: files, sessionID: "first")
    #expect(!(try files.read(.submission("first"))).contains("Unicode"))

    let reopened = NewAgentDrafts(profile: profile)
    let stored = try PendingChatSubmission.read(from: reopened, sessionID: "first")
    let recovered = try #require(stored)
    #expect(recovered == intent)
    #expect(recovered.isQueued == queued)
    #expect(recovered.belongs(to: generation ?? 0))
    #expect(!recovered.belongs(to: (generation ?? 0) + 1))
    #expect(try PendingChatSubmission.read(from: reopened, sessionID: "second") == nil)
    #expect(try reopened.read(.session("first")) == original)
    #expect(try !recovered.clearMatchingDraft(in: reopened, sessionID: "first", currentText: "Later edit"))
    #expect(try recovered.clearMatchingDraft(in: reopened, sessionID: "first", currentText: original))

    // The accepted read can repeat after a crash between clearing the draft and its marker.
    #expect(try PendingChatSubmission.read(from: reopened, sessionID: "first") == intent)
    #expect(try !recovered.clearMatchingDraft(in: reopened, sessionID: "first", currentText: ""))
    try reopened.write("", for: .submission("first"))
    #expect(try reopened.read(.session("first")) == "")
    #expect(try reopened.read(.session("second")) == "Other conversation")
  }
}

@Test(arguments: [nil, 2] as [UInt64?])
func restoresQueuedEditWithoutChangingTheComposerDraft(generation: UInt64?) throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    let original = "  Edited queue line e\u{0301}\n"
    let edit = PendingQueuedEdit(operationID: UUID(), inputID: "original-input", text: original, generation: generation)
    try files.write("Different composer draft", for: .session("chat"))
    try edit.write(to: files, sessionID: "chat")

    let reopened = NewAgentDrafts(profile: profile)
    let stored = try PendingQueuedEdit.read(from: reopened, sessionID: "chat")
    let restored = try #require(stored)
    #expect(restored.operationID == edit.operationID)
    #expect(restored.inputID == "original-input")
    #expect(restored.text.utf8.elementsEqual(original.utf8))
    #expect(restored.belongs(to: generation ?? 0))
    #expect(!restored.belongs(to: (generation ?? 0) + 1))
    #expect(try PendingQueuedEdit.read(from: reopened, sessionID: "other") == nil)
    #expect(restored.conflicted != true)
    #expect(!PendingQueuedEdit.canEdit(to: "  /compact\n"))
    var conflicted = restored
    conflicted.markConflicted()
    try conflicted.write(to: reopened, sessionID: "chat")
    #expect(try PendingQueuedEdit.read(from: reopened, sessionID: "chat")?.conflicted == true)
    try reopened.write("", for: .queuedEdit("chat"))
    #expect(try PendingQueuedEdit.read(from: reopened, sessionID: "chat") == nil)
    #expect(try reopened.read(.session("chat")) == "Different composer draft")
  }
}

@Test(arguments: [false, true])
func restoresHistoryReplacementAndSendAttemptWithoutChangingTheComposerDraft(retry: Bool) throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    let sessionID = UUID().uuidString.lowercased()
    let otherSessionID = UUID().uuidString.lowercased()
    let source = PendingHistoryReplacement.Source(sessionID: sessionID, generation: 4, head: 37,
      messageID: UUID().uuidString.lowercased(), retry: retry)
    // A valid edit can occupy much more space in the journal's escaped JSON than on the wire.
    let edit = " e\u{0301}\n" + String(repeating: "\"", count: NewAgentDrafts.maximumBytes - 5)
    let pending = PendingHistoryReplacement(operationID: UUID(), source: source, text: retry ? nil : edit)
    try files.write("Different composer draft", for: .session(sessionID))
    try pending.write(to: files)

    let reopened = NewAgentDrafts(profile: profile)
    let stored = try PendingHistoryReplacement.read(from: reopened, sessionID: sessionID)
    var restored = try #require(stored)
    #expect(restored.source == source)
    #expect(restored.operationID == pending.operationID)
    #expect(restored.text?.utf8.elementsEqual(edit.utf8) == (retry ? nil : true))
    #expect(!restored.sendAttempted)
    #expect(try PendingHistoryReplacement.read(from: reopened, sessionID: otherSessionID) == nil)
    let journal = try #require(FileManager.default.contentsOfDirectory(at: profile, includingPropertiesForKeys: nil)
      .first { $0.lastPathComponent.hasPrefix("chat-history-replacement-") })
    let permissions = try FileManager.default.attributesOfItem(atPath: journal.path)[.posixPermissions] as? Int
    #expect(permissions == 0o600)
    restored.markSendAttempted()
    try restored.write(to: reopened)
    #expect(try PendingHistoryReplacement.read(from: files, sessionID: sessionID)?.sendAttempted == true)
    try files.write("", for: .historyReplacement(sessionID))
    #expect(try PendingHistoryReplacement.read(from: reopened, sessionID: sessionID) == nil)
    #expect(try reopened.read(.session(sessionID)) == "Different composer draft")
  }
}

@Test func restoresConversationPinsWithoutChangingDraftsOrAnotherProfile() throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    #expect(try files.readSidebarPins().isEmpty)
    try files.write("Original message", for: .session("conversation"))
    try files.writeSidebarPins(["conversation", "another-conversation"])
    try withDraftTestProfile { otherProfile in
      let otherPins = try NewAgentDrafts(profile: otherProfile).readSidebarPins()
      #expect(otherPins.isEmpty)
    }

    let reopened = NewAgentDrafts(profile: profile)
    #expect(try reopened.readSidebarPins() == ["conversation", "another-conversation"])
    try reopened.writeSidebarPins(["another-conversation"])
    #expect(try files.readSidebarPins() == ["another-conversation"])
    try reopened.writeSidebarPins([])
    #expect(try files.readSidebarPins().isEmpty)
    #expect(try files.read(.session("conversation")) == "Original message")
  }
}

@Test func restoresQueueMoveForExactTurnAndSessionWithoutChangingDraft() throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    let rows = try JSONDecoder().decode([ChatQueuedInput].self, from: Data("""
      [{"id":"a","sequence":5,"text":"starting","isRemovable":false},
       {"id":"b","sequence":6,"text":"first held","isRemovable":true},
       {"id":"c","sequence":7,"text":"second held","isRemovable":true},
       {"id":"d","sequence":8,"text":"third held","isRemovable":true}]
      """.utf8))
    let change = try #require(ChatQueueMove.moving("d", up: true, in: rows, turnId: "turn"))
    #expect(change.expectedSuffix == ["c", "d"])
    #expect(change.order == ["d", "c"])
    #expect(ChatQueueMove.moving("b", up: false, in: rows, turnId: "turn")?.order == ["c", "b", "d"])
    #expect(ChatQueueMove.moving("a", up: false, in: rows, turnId: "turn") == nil)
    #expect(ChatQueueMove.moving("c", up: false, in: rows, turnId: nil) == nil)
    let intent = PendingQueueChange(sessionID: "s", generation: 0, operationID: UUID(), change: .move(change))
    try files.write("Independent composer draft", for: .session("s"))
    try intent.save(in: files)
    let reopened = NewAgentDrafts(profile: profile)
    #expect(try PendingQueueChange.read(from: reopened, sessionID: "s") == intent)
    #expect(try PendingQueueChange.read(from: reopened, sessionID: "other") == nil)
    try reopened.write(reopened.read(.queueChange("s")), for: .queueChange("other"))
    #expect(throws: NewAgentDrafts.DraftError.self) { try PendingQueueChange.read(from: reopened, sessionID: "other") }
    try reopened.write("", for: .queueChange("s"))
    #expect(try reopened.read(.session("s")) == "Independent composer draft")
  }
}

@Test func restoresQueueInsertionAndEarlierQueueMoveJournals() throws {
  try withDraftTestProfile { profile in
    let files = NewAgentDrafts(profile: profile)
    let operation = UUID()
    let legacy = """
      {"sessionID":"s","generation":0,"operationID":"\(operation)",
       "move":{"turnId":"t","expectedSuffix":["a","b"],"order":["b","a"]}}
      """
    try files.write(legacy, for: .queueChange("s"))
    let move = try ChatQueueMove(turnId: "t", expectedSuffix: ["a", "b"], order: ["b", "a"])
    #expect(try PendingQueueChange.read(from: files, sessionID: "s") == PendingQueueChange(
      sessionID: "s", generation: 0, operationID: operation, change: .move(move)))

    let target = try ChatQueueSteer(turnId: "turn", inputId: "held-input")
    let intent = PendingQueueChange(sessionID: "s", generation: 3, operationID: UUID(), change: .steer(target))
    try intent.save(in: files)
    let reopened = NewAgentDrafts(profile: profile)
    #expect(try PendingQueueChange.read(from: reopened, sessionID: "s") == intent)
    let ambiguous = legacy.replacingOccurrences(of: "\"move\":", with: "\"steer\":{\"turnId\":\"t\",\"inputId\":\"a\"},\"move\":")
    try files.write(ambiguous, for: .queueChange("s"))
    #expect(throws: NewAgentDrafts.DraftError.self) { try PendingQueueChange.read(from: files, sessionID: "s") }
  }
}

private func withDraftTestProfile(_ body: (URL) throws -> Void) throws {
  let profile = FileManager.default.temporaryDirectory
    .appendingPathComponent("new-agent-drafts-tests-\(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: profile, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: profile) }
  try body(profile)
}
