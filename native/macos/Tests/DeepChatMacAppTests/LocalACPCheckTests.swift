import Darwin
import Foundation
import Testing
@testable import DeepChatMacApp

private let acpCheckHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: acpCheckHostPath != nil))
func localACPChecksOnlyTheHandshakeAndReapsBothChildren() throws {
  let fixture = try ACPPeerFixture("""
    IFS= read -r request || exit 1
    case "$request" in *'"method":"initialize"'*) ;; *) exit 1 ;; esac
    [ "$#" -eq 0 ] && [ . -ef "$HOME" ] && [ . -ef "$TMPDIR" ] || exit 1
    [ /dev/fd/2 -ef /dev/null ] || exit 1
    printf '%s\\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    if IFS= read -r extra; then exit 1; fi
    """)
  defer { fixture.remove() }
  var helperPID: pid_t = 0
  try LocalACPCheck.run(try SelectedACPExecutable(fixture.program), cancelled: { false }, withHost: { launch in
    helperPID = try launch(URL(fileURLWithPath: try #require(acpCheckHostPath)))
    return helperPID
  })
  try fixture.expectReaped(helperPID)
}

@Test(.enabled(if: acpCheckHostPath != nil))
func localACPStopsSilentChildrenOnCancellationAndTimeout() throws {
  for cancel in [true, false] {
    let fixture = try ACPPeerFixture("trap '' TERM; kill -STOP $$")
    defer { fixture.remove() }
    var helperPID: pid_t = 0
    let selected = try SelectedACPExecutable(fixture.program)
    #expect(throws: cancel ? ACPCheckError.cancelled : ACPCheckError.timedOut) {
      try LocalACPCheck.run(selected, cancelled: {
        cancel && FileManager.default.fileExists(atPath: fixture.pidFile.path)
      }, timeout: 0.6, withHost: { launch in
        helperPID = try launch(URL(fileURLWithPath: try #require(acpCheckHostPath)))
        return helperPID
      })
    }
    try fixture.expectReaped(helperPID)
  }
}

@Test
func localACPRequiresTheChosenExecutableToSurviveUntilLaunch() throws {
  let fixture = try ACPPeerFixture("exit 1")
  defer { fixture.remove() }
  let chosen = try SelectedACPExecutable(fixture.program)
  try FileManager.default.moveItem(at: fixture.program, to: fixture.directory.appendingPathComponent("original"))
  try FileManager.default.copyItem(at: fixture.directory.appendingPathComponent("original"), to: fixture.program)
  #expect(throws: ACPCheckError.invalidSelection) { try chosen.withExecutable { _ in Issue.record("Unexpected launch") } }
  #expect(throws: ACPCheckError.invalidSelection) { try SelectedACPExecutable(fixture.directory) }
  try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: fixture.program.path)
  #expect(throws: ACPCheckError.invalidSelection) { try SelectedACPExecutable(fixture.program) }
}

private struct ACPPeerFixture {
  let directory: URL
  var program: URL { directory.appendingPathComponent("agent with spaces") }
  var pidFile: URL { directory.appendingPathComponent("pid") }

  init(_ script: String) throws {
    directory = FileManager.default.temporaryDirectory.appendingPathComponent("dc-acp-test-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
      attributes: [.posixPermissions: 0o700])
    try ("#!/bin/sh\nprintf '%s\\n' \"$$\" >> \"${0%/*}/pid\"\n" + script + "\n").write(to: program,
      atomically: true, encoding: .utf8)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: program.path)
  }

  func expectReaped(_ helper: pid_t) throws {
    let lines = try String(contentsOf: pidFile, encoding: .utf8).split(separator: "\n")
    try #require(lines.count == 1)
    let peer = try #require(pid_t(lines[0]))
    for child in [peer, helper] {
      try #require(child > 0)
      let result = kill(child, 0)
      let error = errno
      #expect(result == -1 && error == ESRCH)
    }
  }

  func remove() { try? FileManager.default.removeItem(at: directory) }
}
