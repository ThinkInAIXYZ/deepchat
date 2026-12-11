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

private func withDraftTestProfile(_ body: (URL) throws -> Void) throws {
  let profile = FileManager.default.temporaryDirectory
    .appendingPathComponent("new-agent-drafts-tests-\(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: profile, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: profile) }
  try body(profile)
}
