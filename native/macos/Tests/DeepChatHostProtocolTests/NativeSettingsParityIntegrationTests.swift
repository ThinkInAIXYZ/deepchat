import Foundation
import SQLite3
import Testing

@testable import DeepChatHostProtocol

private let hostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

@Test(.enabled(if: hostPath != nil))
func managesMultiProtocolProvidersMcpServersAndSessionSettings() throws {
  let root = URL(fileURLWithPath: "/tmp/dc-parity-\(UUID().uuidString.prefix(8))", isDirectory: true)
  try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: root) }

  let launcher = HostLauncher(
    binaryPath: try #require(hostPath),
    socketPath: root.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--home", root.appendingPathComponent("state").path,
      "--product-home", root.appendingPathComponent("profile").path,
    ]
  )
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)

  // 1. Multi-protocol provider + multi-model + delete model + delete provider
  let claude = try client.saveProvider(ChatProviderDraft(
    name: "Anthropic Local",
    driverKind: "anthropic",
    baseURL: "http://127.0.0.1:1/v1",
    modelId: "claude-sonnet-4-5",
    apiKey: "sk-ant-fixture-secret",
    supportsImageInput: true,
    supportsToolCalling: true,
    contextWindow: 200_000
  ))
  #expect(claude.effectiveDriverKind == "anthropic")
  #expect(claude.supportsImageInput)
  #expect(claude.effectiveSupportsToolCalling)

  let claudeSecond = try client.saveProvider(ChatProviderDraft(
    id: claude.id,
    name: "Anthropic Local",
    driverKind: "anthropic",
    baseURL: "http://127.0.0.1:1/v1",
    modelId: "claude-haiku-4-5",
    supportsImageInput: false,
    supportsToolCalling: true
  ))
  #expect(claudeSecond.id == claude.id)
  #expect(claudeSecond.modelId == "claude-haiku-4-5")

  let listedAfterAdd = try client.providers().filter { $0.id == claude.id }
  #expect(Set(listedAfterAdd.map(\.modelId)) == Set(["claude-sonnet-4-5", "claude-haiku-4-5"]))

  try client.deleteProviderModel(providerId: claude.id, modelId: "claude-haiku-4-5")
  let listedAfterModelDelete = try client.providers().filter { $0.id == claude.id }
  #expect(listedAfterModelDelete.map(\.modelId) == ["claude-sonnet-4-5"])

  // 2. Per-session generation & agent settings
  let session = try client.createSession(
    cwd: root.path,
    model: ChatModel(providerId: claude.id, modelId: claude.modelId)
  )
  let updatedSettings = try client.configureSession(
    sessionId: session.id,
    branchId: "main",
    patch: ChatSessionSettingsPatch(
      temperature: 0.4,
      topP: 0.9,
      maxTokens: 4096,
      reasoningEffort: "high",
      toolMode: "code",
      permissionMode: "auto_approve",
      replace: true
    )
  )
  #expect(updatedSettings.temperature == 0.4)
  #expect(updatedSettings.topP == 0.9)
  #expect(updatedSettings.maxTokens == 4096)
  #expect(updatedSettings.reasoningEffort == "high")
  #expect(updatedSettings.toolMode == "code")
  #expect(updatedSettings.permissionMode == "auto_approve")

  let reloadedSettings = try client.sessionSettings(sessionId: session.id, branchId: "main")
  #expect(reloadedSettings == updatedSettings)

  try client.deleteProvider(id: claude.id)
  #expect(try client.providers().filter { $0.id == claude.id }.isEmpty)

  // 3. Global MCP CRUD without leaking credentials on catalog list
  let savedStdio = try client.saveMcpServer(ChatMCPServerDraft(
    id: "local-demo",
    transport: .stdio,
    command: "/usr/bin/true",
    args: ["--flag"],
    env: ["SECRET_TOKEN": "fixture-do-not-leak"],
    enabled: true
  ))
  #expect(savedStdio.id == "local-demo")
  #expect(savedStdio.transport == .stdio)
  #expect(savedStdio.enabled)

  let toggled = try client.setMcpServerEnabled(id: "local-demo", enabled: false)
  #expect(!toggled.enabled)

  let savedRemote = try client.saveMcpServer(ChatMCPServerDraft(
    id: "remote-demo",
    transport: .http,
    url: "https://example.invalid/mcp",
    bearerToken: "fixture-secret-bearer",
    enabled: true
  ))
  #expect(savedRemote.transport == .http)
  #expect(savedRemote.enabled)

  let catalog = try client.mcpServers()
  #expect(catalog.map(\.id) == ["local-demo", "remote-demo"])
  #expect(catalog.map(\.enabled) == [false, true])

  try client.deleteMcpServer(id: "local-demo")
  try client.deleteMcpServer(id: "remote-demo")
  #expect(try client.mcpServers().isEmpty)

  // 4. Built-in provider catalog listing, enabling, and per-model toggling
  let catalogProviders = try client.providerCatalog()
  #expect(catalogProviders.count > 20)
  let builtin = try #require(catalogProviders.first { !$0.isCustom && !$0.models.isEmpty })
  let firstModelID = try #require(builtin.models.first?.modelId)
  let enabledBuiltin = try client.updateProviderConfig(ChatProviderConfigPatch(
    id: builtin.id,
    apiKey: builtin.requiresApiKey ? "sk-builtin-fixture-key" : nil,
    enabled: true
  ))
  #expect(enabledBuiltin.enabled)
  let restricted = try client.setProviderEnabledModels(providerId: builtin.id, modelIds: [firstModelID])
  #expect(restricted.enabledModelCount == 1)
  let selectable = try client.providers().filter { $0.id == builtin.id }
  #expect(selectable.map(\.modelId) == [firstModelID])
}

@Test(.enabled(if: hostPath != nil))
func importsElectronDataIdempotentlyAcrossProvidersMcpAgentsAndSessions() throws {
  let root = URL(fileURLWithPath: "/private/tmp/dc-eimport-\(UUID().uuidString.prefix(8))", isDirectory: true)
  let electronDir = root.appendingPathComponent("electron-src", isDirectory: true)
  let electronAppDbDir = electronDir.appendingPathComponent("app_db", isDirectory: true)
  let fixtureWorkspace = root.appendingPathComponent("demo-project", isDirectory: true)
  try FileManager.default.createDirectory(at: electronAppDbDir, withIntermediateDirectories: true,
    attributes: [.posixPermissions: 0o700])
  try FileManager.default.createDirectory(at: fixtureWorkspace, withIntermediateDirectories: true,
    attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: root) }

  // Build synthetic Electron agent.db fixture
  let dbPath = electronAppDbDir.appendingPathComponent("agent.db").path
  var db: OpaquePointer?
  #expect(sqlite3_open(dbPath, &db) == SQLITE_OK)
  let sql = """
  CREATE TABLE providers (id TEXT PRIMARY KEY, name TEXT, api_type TEXT, api_key TEXT, base_url TEXT, enabled INTEGER, custom INTEGER, sort_order INTEGER, updated_at INTEGER);
  CREATE TABLE provider_models (provider_id TEXT, model_id TEXT, name TEXT, model_json TEXT);
  CREATE TABLE model_status (provider_id TEXT, model_id TEXT, enabled INTEGER, updated_at INTEGER);
  CREATE TABLE model_configs (provider_id TEXT, model_id TEXT, config_json TEXT);
  CREATE TABLE mcp_servers (name TEXT PRIMARY KEY, config_json TEXT, sort_order INTEGER);
  CREATE TABLE agents (id TEXT PRIMARY KEY, agent_type TEXT, name TEXT, enabled INTEGER, description TEXT, config_json TEXT, created_at INTEGER);
  CREATE TABLE new_sessions (id TEXT PRIMARY KEY, agent_id TEXT, title TEXT, project_dir TEXT, is_pinned INTEGER, created_at INTEGER, updated_at INTEGER);
  CREATE TABLE deepchat_sessions (id TEXT PRIMARY KEY, provider_id TEXT, model_id TEXT);
  CREATE TABLE deepchat_messages (id TEXT PRIMARY KEY, session_id TEXT, order_seq INTEGER, role TEXT, content TEXT, created_at INTEGER);
  CREATE TABLE deepchat_user_messages (message_id TEXT PRIMARY KEY, text TEXT);
  CREATE TABLE deepchat_assistant_blocks (message_id TEXT, block_index INTEGER, block_type TEXT, status TEXT, text_content TEXT, tool_call_id TEXT, tool_name TEXT);
  CREATE TABLE new_projects (path TEXT PRIMARY KEY, name TEXT, last_accessed_at INTEGER);

  INSERT INTO providers VALUES ('deepseek', 'DeepSeek', 'deepseek', 'sk-fixture-deepseek', 'https://api.deepseek.com/v1', 1, 0, 1, 1000);
  INSERT INTO providers VALUES ('custom-proxy-1', 'Fixture Proxy', 'openai-completions', 'sk-fixture-proxy', 'http://127.0.0.1:1/v1', 1, 1, 2, 1000);
  INSERT INTO provider_models VALUES ('deepseek', 'deepseek-chat', 'DeepSeek Chat', '{"contextLength":64000,"vision":false,"functionCall":true}');
  INSERT INTO provider_models VALUES ('custom-proxy-1', 'proxy-model-1', 'Proxy Model 1', '{"contextLength":128000,"vision":true,"functionCall":true}');
  INSERT INTO model_status VALUES ('deepseek', 'deepseek-chat', 1, 1000);
  INSERT INTO model_status VALUES ('custom-proxy-1', 'proxy-model-1', 1, 1000);

  INSERT INTO mcp_servers VALUES ('demo-mcp', '{"type":"stdio","command":"npx","args":["-y","demo-server"],"enabled":true}', 1);
  INSERT INTO mcp_servers VALUES ('inmem-ignored', '{"type":"inmemory","enabled":true}', 2);

  INSERT INTO agents VALUES ('deepchat', 'deepchat', 'DeepChat', 1, '', '{}', 100);
  INSERT INTO agents VALUES ('agent-custom-1', 'deepchat', 'Swift Reviewer', 1, 'Reviews Swift PRs', '{"systemPrompt":"Be concise and thorough."}', 200);

  INSERT INTO new_projects VALUES ('\(fixtureWorkspace.path)', 'demo-project', 5000);

  INSERT INTO new_sessions VALUES ('elec-sess-1', 'agent-custom-1', 'Swift Migration Chat', '\(fixtureWorkspace.path)', 0, 1700000000000, 1700000005000);
  INSERT INTO deepchat_sessions VALUES ('elec-sess-1', 'deepseek', 'deepseek-chat');
  INSERT INTO deepchat_messages VALUES ('m1', 'elec-sess-1', 1, 'user', '', 1700000001000);
  INSERT INTO deepchat_user_messages VALUES ('m1', 'Summarize the native migration status.');
  INSERT INTO deepchat_messages VALUES ('m2', 'elec-sess-1', 2, 'assistant', '', 1700000002000);
  INSERT INTO deepchat_assistant_blocks VALUES ('m2', 0, 'reasoning_content', 'success', 'Checking workspace files first.', '', '');
  INSERT INTO deepchat_assistant_blocks VALUES ('m2', 1, 'tool_call', 'success', '', 'tc-1', 'read_file');
  INSERT INTO deepchat_assistant_blocks VALUES ('m2', 2, 'content', 'success', 'Migration is **complete**.', '', '');
  """
  #expect(sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK)
  sqlite3_close(db)

  let launcher = HostLauncher(
    binaryPath: try #require(hostPath),
    socketPath: root.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--home", root.appendingPathComponent("state").path,
      "--product-home", root.appendingPathComponent("profile").path,
    ]
  )
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)

  let report = try client.importElectronData(sourceDir: electronDir.path, maxSessions: 20)
  #expect(report.providersImported == 2)
  #expect(report.modelsImported >= 2)
  #expect(report.mcpImported == 1)
  #expect(report.agentsImported == 1)
  #expect(report.sessionsImported == 1)
  #expect(report.messagesImported == 2)
  #expect(report.workspaces == [fixtureWorkspace.path])

  let providers = try client.providers()
  #expect(providers.contains { $0.id == "deepseek" && $0.modelId == "deepseek-chat" })
  #expect(providers.contains { $0.name == "Fixture Proxy" && $0.modelId == "proxy-model-1" })

  let mcps = try client.mcpServers()
  #expect(mcps.map(\.id) == ["demo-mcp"])
  #expect(mcps.first?.enabled == true)

  let agents = try client.agents()
  #expect(agents.contains { $0.name == "Swift Reviewer" })

  let sessions = try client.sessions()
  let importedSession = try #require(sessions.first { $0.title == "Swift Migration Chat" })
  let history = try client.history(sessionId: importedSession.id, generation: importedSession.generation)
  #expect(history.messages.count == 2)
  #expect(history.messages[0].role == "user")
  #expect(history.messages[0].text.contains("Summarize the native migration status."))
  #expect(history.messages[1].role == "assistant")
  #expect(history.messages[1].text.contains("<think>"))
  #expect(history.messages[1].text.contains("Migration is **complete**."))
  #expect(history.toolActivity?.contains { $0.name == "read_file" } == true)

  // Idempotency: running a second time must not duplicate agents or sessions!
  let second = try client.importElectronData(sourceDir: electronDir.path, maxSessions: 20)
  #expect(second.agentsImported == 0)
  #expect(second.sessionsImported == 0)
  #expect(try client.sessions().count == 1)
}

@Test(.enabled(if: hostPath != nil))
func agentToolsSessionOffersBuiltInWorkspaceToolsToModel() throws {
  let root = URL(fileURLWithPath: "/private/tmp/dc-agent-tools-\(UUID().uuidString.prefix(8))", isDirectory: true)
  try FileManager.default.createDirectory(
    at: root, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: root) }

  let fixture = try LocalChatModel(inspectRequest: { body in
    let json = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
    let tools = (json?["tools"] as? [[String: Any]] ?? []).compactMap {
      ($0["function"] as? [String: Any])?["name"] as? String
    }
    if tools.contains("exec") && tools.contains("read") {
      return "tools-ok:\(tools.count)"
    }
    return "tools-missing:\(tools.joined(separator: ","))"
  })
  let launcher = HostLauncher(
    binaryPath: try #require(hostPath),
    socketPath: root.appendingPathComponent("desktop.sock").path,
    appServerArguments: [
      "--home", root.appendingPathComponent("state").path,
      "--product-home", root.appendingPathComponent("profile").path,
    ]
  )
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  let client = DesktopChatClient(launcher: launcher)

  let provider = try client.saveProvider(ChatProviderDraft(
    name: "Tools Fixture",
    baseURL: "http://127.0.0.1:\(fixture.port)/v1",
    modelId: "fixture-agent",
    supportsToolCalling: true,
    contextWindow: 128_000
  ))
  let model = ChatModel(providerId: provider.id, modelId: provider.modelId)
  let session = try client.createSession(
    cwd: root.path,
    model: model,
    allowsQuestions: true,
    enableAgentTools: true
  )
  #expect(try client.sessions().contains { $0.id == session.id })

  try client.submit(sessionId: session.id, text: "Check available workspace tools")
  let reply = try awaitHistory(client, sessionId: session.id, after: 0) {
    !$0.isRunning && $0.messages.contains { $0.role == "assistant" }
  }
  let assistantText = try #require(reply.messages.last(where: { $0.role == "assistant" })?.text)
  #expect(assistantText.hasPrefix("tools-ok:"), "Expected built-in tools to be offered, got: \(assistantText)")
}
