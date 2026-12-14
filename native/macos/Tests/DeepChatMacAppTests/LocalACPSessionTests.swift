import Darwin
import Foundation
import Testing
@testable import DeepChatMacApp

private let sessionHost = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

private final class SessionEvents {
  private let condition = NSCondition()
  private var events: [LocalACPSession.Event] = []

  func record(_ event: LocalACPSession.Event) {
    condition.lock()
    events.append(event)
    condition.signal()
    condition.unlock()
  }

  func next() throws -> LocalACPSession.Event {
    let until = Date().addingTimeInterval(8)
    condition.lock()
    defer { condition.unlock() }
    while events.isEmpty {
      if !condition.wait(until: until) { throw ACPCheckError.timedOut }
    }
    return events.removeFirst()
  }
}

private struct SessionFixture {
  let root: URL
  let profile: URL
  let peer: URL
  let helper: URL
  let events = SessionEvents()
  let session = LocalACPSession()

  init(peer: String, helper: String = "exit 1") throws {
    root = FileManager.default.temporaryDirectory.appendingPathComponent("dc-session-test-\(UUID().uuidString)")
    profile = root.appendingPathComponent("profile")
    self.peer = root.appendingPathComponent("local program")
    self.helper = root.appendingPathComponent("host")
    for dir in [root, profile] {
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    }
    for (url, script) in [(self.peer, peer), (self.helper, helper)] {
      try Data(script.utf8).write(to: url)
      try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: url.path)
    }
  }

  func start(real: Bool = false) throws {
    let executable = try SelectedACPExecutable(peer)
    let url = real ? URL(fileURLWithPath: try #require(sessionHost)) : helper
    session.start(agent: executable, agentID: UUID(), conversationID: UUID(), productHome: profile,
      withHost: { try $0(url) }, event: events.record)
  }

  func finish() { session.closeAndWait(); try? FileManager.default.removeItem(at: root) }
}

@Test
func localACPSessionUsesOnlyTheSelectedHelperAndNeverRetriesAnUnconfirmedTurn() throws {
  let fixture = try SessionFixture(peer: #"""
    #!/bin/sh
    touch "${0%/*}/unexpected-peer-launch"
    """#, helper: #"""
    #!/usr/bin/perl
    use strict;
    use JSON::PP;
    use Cwd 'getcwd';
    @ARGV == 1 && $ARGV[0] eq 'acp-session' && getpgrp() == $$ or die;
    (stat('.'))[1] == (stat($ENV{HOME}))[1] && (stat('.'))[1] == (stat($ENV{TMPDIR}))[1] or die;
    -c STDOUT && -c STDERR or die;
    open my $control, '+<&=0' or die;
    select($control); $| = 1;
    my $open = decode_json(scalar <$control>);
    $open->{type} eq 'open' && -x $open->{executable} && -d $open->{productHome} or die;
    my $uuid = qr/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
    $open->{agentId} =~ $uuid && $open->{conversationId} =~ $uuid && $open->{identity}{inode} == (stat($open->{executable}))[1] or die;
    print $control encode_json({status => 'ready'}), "\n";
    my $q = decode_json(scalar <$control>);
    $q->{type} eq 'prompt' && $q->{turnId} =~ $uuid && $q->{text} eq "a\nb" or die;
    open my $count, '>>', "$open->{productHome}/transmissions" or die;
    print $count "$q->{turnId}\n"; close $count;
    print $control encode_json({status => 'completed', turnId => $open->{conversationId}, text => 'wrong turn', stopReason => 'end_turn'}), "\n";
    """#)
  defer { fixture.finish() }
  try fixture.start()
  try #require(fixture.events.next() == .ready(agentName: nil, agentVersion: nil))
  let turn = UUID()
  fixture.session.prompt("a\nb", turnID: turn)
  try #require(fixture.events.next() == .disconnected)
  let lines = try String(contentsOf: fixture.profile.appendingPathComponent("transmissions"), encoding: .utf8)
  #expect(lines == turn.uuidString.lowercased() + "\n")
  #expect(!FileManager.default.fileExists(atPath: fixture.root.appendingPathComponent("unexpected-peer-launch").path))
}

@Test(.enabled(if: sessionHost != nil))
func localACPSessionCompletesStopsContinuesAndDisconnectsWithTheRealHost() throws {
  let fixture = try SessionFixture(peer: #"""
    #!/usr/bin/perl
    use strict;
    use JSON::PP;
    $| = 1;
    my $turn = 0;
    my $pending;
    sub out { print encode_json({ jsonrpc => '2.0', @_ }), "\n" }
    while (<STDIN>) {
      my $q = decode_json($_);
      my $m = $q->{method};
      if ($m eq 'initialize') { out(id => $q->{id}, result => {protocolVersion => 1}); }
      elsif ($m eq 'session/new') { out(id => $q->{id}, result => {sessionId => 'one'}); }
      elsif ($m eq 'session/prompt' && $q->{params}{sessionId} eq 'one') {
        ++$turn;
        my $text = $q->{params}{prompt}[0]{text};
        out(method => 'session/update', params => {sessionId => 'one', update => {
          sessionUpdate => 'agent_message_chunk', content => {type => 'text', text => "reply $turn"}}});
        exit 0 if $text eq 'disconnect';
        if ($text eq 'wait') { $pending = $q->{id}; }
        else { out(id => $q->{id}, result => {stopReason => 'end_turn'}); }
      } elsif ($m eq 'session/cancel') { out(id => $pending, result => {stopReason => 'cancelled'}); }
      else { die; }
    }
    """#)
  defer { fixture.finish() }
  try fixture.start(real: true)
  try #require(fixture.events.next() == .ready(agentName: nil, agentVersion: nil))
  for (index, text) in ["first", "wait", "third", "disconnect"].enumerated() {
    let turn = UUID()
    let id = turn.uuidString.lowercased()
    fixture.session.prompt(text, turnID: turn)
    let reply = "reply \(index + 1)"
    try #require(fixture.events.next() == .delta(id, reply))
    if text == "disconnect" { try #require(fixture.events.next() == .disconnected) }
    else if text == "wait" {
      fixture.session.cancel(turn)
      try #require(fixture.events.next() == .cancelled(id))
    } else { try #require(fixture.events.next() == .completed(id, reply, "end_turn")) }
  }
}
