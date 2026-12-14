import DeepChatHostProtocol
import Foundation
import Testing

@testable import DeepChatMacApp

private let acpSpecHostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test
func acpRegistryHelpersParseEnvArgsAndStableUUIDs() {
  let parsed = ACPRegistryStore.parseEnvText("""
    # comment
    ANTHROPIC_API_KEY=sk-test
    CUSTOM_URL="https://example.com"
    """)
  #expect(parsed.error == nil)
  #expect(parsed.env["ANTHROPIC_API_KEY"] == "sk-test")
  #expect(parsed.env["CUSTOM_URL"] == "https://example.com")

  let invalid = ACPRegistryStore.parseEnvText("NO_EQUALS_SIGN")
  #expect(invalid.error != nil)

  #expect(ACPRegistryStore.parseArgsText(" -y \n\n @scope/pkg \n --acp ") == ["-y", "@scope/pkg", "--acp"])
  #expect(ACPRegistryStore.stableUUID(for: "registry:claude-acp") == ACPRegistryStore.stableUUID(for: "registry:claude-acp"))
  #expect(ACPRegistryStore.stableUUID(for: "registry:claude-acp") != ACPRegistryStore.stableUUID(for: "registry:codex-acp"))
}

@MainActor
@Test
func bundledACPRegistryAndIconsLoadCleanly() {
  let store = ACPRegistryStore.shared
  store.loadIfNeeded()
  #expect(store.catalog.count >= 40)
  for id in ["claude-acp", "codex-acp", "gemini", "kimi-code", "minimax-code", "opencode", "cursor"] {
    #expect(store.catalog.contains(where: { $0.id == id }))
    #expect(ACPAgentIconStore.icon(for: id) != nil)
  }
}

@Test(.enabled(if: acpSpecHostPath != nil))
func acpOpenSpecPassesArgsEnvCwdAndStreamsThoughts() async throws {
  let root = FileManager.default.temporaryDirectory
    .appendingPathComponent("dc-acp-spec-\(UUID().uuidString)", isDirectory: true)
  let workdir = root.appendingPathComponent("workspace", isDirectory: true)
  let profile = root.appendingPathComponent("profile", isDirectory: true)
  for dir in [root, workdir, profile] {
    try FileManager.default.createDirectory(
      at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  }
  defer { try? FileManager.default.removeItem(at: root) }

  let realWorkdir = String(cString: try #require(realpath(workdir.path, nil)))
  let script = root.appendingPathComponent("fake-acp-agent.pl")
  let perl = #"""
  #!/usr/bin/perl
  use strict;
  use warnings;
  use Cwd 'getcwd';
  use JSON::PP;
  $| = 1;
  (@ARGV == 2 && $ARGV[0] eq '--mode' && $ARGV[1] eq 'acp') or die "bad args";
  ($ENV{DEEPCHAT_ACP_TEST_TOKEN} // '') eq 'ok-123' or die "bad env";
  sub out { print encode_json({ jsonrpc => '2.0', @_ }), "\n"; }
  my $session = '';
  while (<STDIN>) {
    my $q = decode_json($_);
    my $m = $q->{method} // '';
    if ($m eq 'initialize') {
      out(id => $q->{id}, result => {
        protocolVersion => 1,
        agentInfo => { name => 'FakeSpecAgent', version => '2.1.0' }
      });
    } elsif ($m eq 'session/new') {
      $q->{params}{cwd} eq getcwd() or die "bad cwd";
      $session = 'spec-s1';
      out(id => $q->{id}, result => { sessionId => $session });
    } elsif ($m eq 'session/prompt') {
      out(method => 'session/update', params => {
        sessionId => $session,
        update => { sessionUpdate => 'agent_thought_chunk', content => { type => 'text', text => 'checking args' } }
      });
      out(method => 'session/update', params => {
        sessionId => $session,
        update => { sessionUpdate => 'agent_message_chunk', content => { type => 'text', text => 'hello from spec' } }
      });
      out(id => $q->{id}, result => { stopReason => 'end_turn' });
    }
  }
  """#
  try Data(perl.utf8).write(to: script)
  try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)

  var env = ACPRegistryStore.baseUserEnvironment()
  env["DEEPCHAT_ACP_TEST_TOKEN"] = "ok-123"
  let spec = ACPLaunchSpec(
    agentId: "custom-spec",
    stableUUID: UUID(),
    name: "FakeSpecAgent",
    iconAgentId: nil,
    distributionType: .manual,
    command: script.path,
    args: ["--mode", "acp"],
    env: env,
    cwd: realWorkdir
  )

  let hostURL = URL(fileURLWithPath: try #require(acpSpecHostPath))

  // 1. Verify CheckSpec handshake returns agentInfo
  let checkResult: ACPCheckProbeResult = await withCheckedContinuation { cont in
    _ = LocalACPSession.checkSpec(spec, timeout: 10, withHost: { try $0(hostURL) }) { res in
      cont.resume(returning: res)
    }
  }
  #expect(checkResult == .ready(agentName: "FakeSpecAgent", agentVersion: "2.1.0"))

  // 2. Verify OpenSpec session passes args/env/cwd and projects agent_thought_chunk into <think>
  let session = LocalACPSession()
  defer { session.closeAndWait() }
  let condition = NSCondition()
  var events: [LocalACPSession.Event] = []
  func nextEvent() throws -> LocalACPSession.Event {
    let until = Date().addingTimeInterval(10)
    condition.lock()
    defer { condition.unlock() }
    while events.isEmpty {
      if !condition.wait(until: until) { throw ACPCheckError.timedOut }
    }
    return events.removeFirst()
  }

  session.start(
    spec: spec,
    agentID: spec.stableUUID,
    conversationID: UUID(),
    productHome: profile,
    withHost: { try $0(hostURL) }
  ) { ev in
    condition.lock()
    events.append(ev)
    condition.signal()
    condition.unlock()
  }

  #expect(try nextEvent() == .ready(agentName: "FakeSpecAgent", agentVersion: "2.1.0"))
  let turnID = UUID()
  session.prompt("ping", turnID: turnID)
  var completedText: String?
  for _ in 0..<8 {
    let ev = try nextEvent()
    if case .completed(let id, let text, let reason) = ev {
      #expect(id == turnID.uuidString.lowercased())
      #expect(reason == "end_turn")
      completedText = text
      break
    }
  }
  #expect(completedText == "<think>checking args</think>\nhello from spec")
}

@Test func newChatAgentBindingRespectsFilteredDeepChatAndACPAgents() throws {
  let agentsJSON = #"""
    [
      {"id":"deepchat","name":"DeepChat","description":"","isDefault":true,"isEnabled":true},
      {"id":"swift-architect","name":"Swift Architect","description":"macOS specialist","isDefault":false,"isEnabled":true}
    ]
    """#
  let agents = try JSONDecoder().decode([ChatAgent].self, from: Data(agentsJSON.utf8))
  let defaultAgent = agents[0]
  let customAgent = agents[1]
  let codex = ACPSelectableAgent(
    id: ACPRegistryStore.stableUUID(for: "registry:codex-acp"),
    rawAgentId: "codex-acp",
    name: "Codex",
    iconAgentId: "codex-acp",
    subtitle: "npx -y @agentclientprotocol/codex-acp@2.13.0",
    isRegistry: true,
    legacyExecutable: nil
  )
  let claude = ACPSelectableAgent(
    id: ACPRegistryStore.stableUUID(for: "registry:claude-acp"),
    rawAgentId: "claude-acp",
    name: "Claude Code",
    iconAgentId: "claude-acp",
    subtitle: "npx -y @zed-industries/claude-code-acp",
    isRegistry: true,
    legacyExecutable: nil
  )

  // Filtered to ACP Codex -> binds Codex even when default DeepChat was selected
  #expect(
    NewChatAgentBinding.resolve(
      historyAgentID: codex.key,
      selectedDeepChatAgentID: defaultAgent.id,
      currentACPSender: nil,
      currentACPConversationAgentID: nil,
      enabledDeepChatAgents: [defaultAgent, customAgent],
      enabledACPAgents: [codex, claude]
    ) == .acp(codex)
  )

  // Filtered to specialized DeepChat agent -> binds specialized DeepChat agent (clears ACP)
  #expect(
    NewChatAgentBinding.resolve(
      historyAgentID: customAgent.id,
      selectedDeepChatAgentID: defaultAgent.id,
      currentACPSender: codex,
      currentACPConversationAgentID: codex.id,
      enabledDeepChatAgents: [defaultAgent, customAgent],
      enabledACPAgents: [codex, claude]
    ) == .deepChat(agentID: customAgent.id)
  )

  // All Agents while viewing an ACP chat -> preserves that ACP chat's agent
  #expect(
    NewChatAgentBinding.resolve(
      historyAgentID: nil,
      selectedDeepChatAgentID: defaultAgent.id,
      currentACPSender: nil,
      currentACPConversationAgentID: claude.id,
      enabledDeepChatAgents: [defaultAgent, customAgent],
      enabledACPAgents: [codex, claude]
    ) == .acp(claude)
  )

  // All Agents while composing with an ACP sender -> preserves that ACP sender
  #expect(
    NewChatAgentBinding.resolve(
      historyAgentID: nil,
      selectedDeepChatAgentID: defaultAgent.id,
      currentACPSender: codex,
      currentACPConversationAgentID: nil,
      enabledDeepChatAgents: [defaultAgent, customAgent],
      enabledACPAgents: [codex, claude]
    ) == .acp(codex)
  )

  // All Agents while on regular DeepChat -> keeps selected DeepChat agent
  #expect(
    NewChatAgentBinding.resolve(
      historyAgentID: nil,
      selectedDeepChatAgentID: customAgent.id,
      currentACPSender: nil,
      currentACPConversationAgentID: nil,
      enabledDeepChatAgents: [defaultAgent, customAgent],
      enabledACPAgents: [codex, claude]
    ) == .deepChat(agentID: customAgent.id)
  )
}

@MainActor
@Test func acpResetDraftClearsNewChatDraft() {
  let store = ACPChatStore()
  let key = "acp-agent:test-codex"
  store.resetDraft(for: key)
  #expect(store.drafts[key] == "")
}

@Test func resolveRuntimeCompanionFindsSiblingNpxInsteadOfNode() throws {
  let binDir = FileManager.default.temporaryDirectory
    .appendingPathComponent("dc-bin-\(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: binDir, withIntermediateDirectories: true)
  defer { try? FileManager.default.removeItem(at: binDir) }

  let fakeNode = binDir.appendingPathComponent("node")
  let fakeNpx = binDir.appendingPathComponent("npx")
  for url in [fakeNode, fakeNpx] {
    try Data("#!/bin/sh\nexit 0\n".utf8).write(to: url)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: url.path)
  }

  var env: [String: String] = ["PATH": "/usr/bin:/bin"]
  let resolved = ACPRegistryStore.resolveRuntimeCompanion("npx", overridePath: fakeNode.path, env: &env)
  #expect(resolved == fakeNpx.path)
  #expect(env["PATH"]?.hasPrefix(binDir.path) == true)
}

@Test(.enabled(if: acpSpecHostPath != nil))
func acpOpenSpecStreamsToolActivityPermissionBridgeAndReconnectsSameConversation() async throws {
  let root = FileManager.default.temporaryDirectory
    .appendingPathComponent("dc-acp-perm-\(UUID().uuidString)", isDirectory: true)
  let workdir = root.appendingPathComponent("workspace", isDirectory: true)
  let profile = root.appendingPathComponent("profile", isDirectory: true)
  for dir in [root, workdir, profile] {
    try FileManager.default.createDirectory(
      at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  }
  defer { try? FileManager.default.removeItem(at: root) }

  let realWorkdir = String(cString: try #require(realpath(workdir.path, nil)))
  let script = root.appendingPathComponent("fake-perm-acp.pl")
  let perl = #"""
  #!/usr/bin/perl
  use strict;
  use warnings;
  use JSON::PP;
  $| = 1;
  # Verify stdio uses separate pipes (not a single socketpair) and emit a noisy startup line
  print "Starting FakePermAgent v1.0...\n";
  sub out { print encode_json({ jsonrpc => '2.0', @_ }), "\n"; }
  my ($session, $pending_prompt) = ('', undef);
  while (<STDIN>) {
    my $q = decode_json($_);
    my $m = $q->{method} // '';
    if ($m eq 'initialize') {
      out(id => $q->{id}, result => { protocolVersion => 1, agentInfo => { name => 'PermAgent', version => '1.0' } });
    } elsif ($m eq 'session/new') {
      $session = 'perm-s1';
      out(id => $q->{id}, result => { sessionId => $session });
    } elsif ($m eq 'session/prompt') {
      $pending_prompt = $q->{id};
      out(method => 'session/update', params => {
        sessionId => $session,
        update => {
          sessionUpdate => 'tool_call',
          toolCallId => 'tc-42',
          title => 'Run git status',
          kind => 'execute',
          status => 'in_progress',
          rawInput => { command => 'git status' }
        }
      });
      out(id => 'perm-1', method => 'session/request_permission', params => {
        sessionId => $session,
        toolCall => { toolCallId => 'tc-42', title => 'Run git status', kind => 'execute', rawInput => { command => 'git status' } },
        options => [
          { optionId => 'allow-once', name => 'Allow once', kind => 'allow_once' },
          { optionId => 'reject-once', name => 'Reject', kind => 'reject_once' }
        ]
      });
    } elsif (($q->{id} // '') eq 'perm-1') {
      my $opt = $q->{result}{outcome}{optionId} // 'none';
      out(method => 'session/update', params => {
        sessionId => $session,
        update => { sessionUpdate => 'tool_call_update', toolCallId => 'tc-42', status => 'completed' }
      });
      out(method => 'session/update', params => {
        sessionId => $session,
        update => { sessionUpdate => 'agent_message_chunk', content => { type => 'text', text => "approved:$opt" } }
      });
      out(id => $pending_prompt, result => { stopReason => 'end_turn' });
    }
  }
  """#
  try Data(perl.utf8).write(to: script)
  try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)

  let spec = ACPLaunchSpec(
    agentId: "perm-agent",
    stableUUID: UUID(),
    name: "PermAgent",
    iconAgentId: nil,
    distributionType: .manual,
    command: script.path,
    args: [],
    env: ACPRegistryStore.baseUserEnvironment(),
    cwd: realWorkdir
  )
  let hostURL = URL(fileURLWithPath: try #require(acpSpecHostPath))
  let conversationID = UUID()

  func runSingleTurn(promptText: String) throws -> (sawTool: Bool, sawPerm: Bool, reply: String?) {
    let session = LocalACPSession()
    defer { session.closeAndWait() }
    let condition = NSCondition()
    var events: [LocalACPSession.Event] = []
    func nextEvent() throws -> LocalACPSession.Event {
      let until = Date().addingTimeInterval(10)
      condition.lock()
      defer { condition.unlock() }
      while events.isEmpty {
        if !condition.wait(until: until) { throw ACPCheckError.timedOut }
      }
      return events.removeFirst()
    }
    session.start(
      spec: spec,
      agentID: spec.stableUUID,
      conversationID: conversationID,
      productHome: profile,
      withHost: { try $0(hostURL) }
    ) { ev in
      condition.lock()
      events.append(ev)
      condition.signal()
      condition.unlock()
    }
    #expect(try nextEvent() == .ready(agentName: "PermAgent", agentVersion: "1.0"))
    let turnID = UUID()
    session.prompt(promptText, turnID: turnID)
    var sawTool = false
    var sawPerm = false
    var reply: String?
    for _ in 0..<12 {
      let ev = try nextEvent()
      switch ev {
      case .toolActivity(_, let callID, _, _, _, _):
        if callID == "tc-42" { sawTool = true }
      case .permissionRequest(let reqID, _, _, let title, _, let detail, let options):
        #expect(title == "Run git status")
        #expect(detail == "git status")
        #expect(options.count == 2)
        sawPerm = true
        session.respondPermission(requestID: reqID, optionID: "allow-once")
      case .completed(_, let text, _):
        reply = text
        return (sawTool, sawPerm, reply)
      default:
        break
      }
    }
    return (sawTool, sawPerm, reply)
  }

  let first = try runSingleTurn(promptText: "first")
  #expect(first.sawTool && first.sawPerm && first.reply == "approved:allow-once")

  // Reconnect the exact same conversationID via OpenSpec (verifies AcpHistory::open_or_create)
  let second = try runSingleTurn(promptText: "second")
  #expect(second.sawTool && second.sawPerm && second.reply == "approved:allow-once")
}
