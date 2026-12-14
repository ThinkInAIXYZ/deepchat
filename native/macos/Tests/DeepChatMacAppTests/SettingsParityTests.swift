import XCTest
@testable import DeepChatMacApp

@MainActor
final class SettingsParityTests: XCTestCase {
  private func makeTempDir(_ label: String) throws -> URL {
    let dir = FileManager.default.temporaryDirectory
      .appendingPathComponent("deepchat-settings-test-\(label)-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
    return dir
  }

  func testProxyValidationAndEnvironmentInjection() {
    XCTAssertTrue(AppPreferences.validateProxyURL(""))
    XCTAssertTrue(AppPreferences.validateProxyURL("http://127.0.0.1:7890"))
    XCTAssertTrue(AppPreferences.validateProxyURL("https://proxy.example.com:8443"))
    XCTAssertTrue(AppPreferences.validateProxyURL("socks5://127.0.0.1:1080"))
    XCTAssertTrue(AppPreferences.validateProxyURL("socks5h://127.0.0.1:1080"))
    XCTAssertFalse(AppPreferences.validateProxyURL("ftp://127.0.0.1:21"))
    XCTAssertFalse(AppPreferences.validateProxyURL("not a url"))

    let suiteName = "deepchat.test.proxy.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suiteName)!
    addTeardownBlock { defaults.removePersistentDomain(forName: suiteName) }

    let prefs = AppPreferences(defaults: defaults)
    prefs.proxyMode = .none
    var envNone: [String: String] = ["HTTP_PROXY": "http://old:1", "ALL_PROXY": "socks5://old:2"]
    AppPreferences.applyProxyEnvironment(to: &envNone, defaults: defaults)
    XCTAssertNil(envNone["HTTP_PROXY"])
    XCTAssertNil(envNone["ALL_PROXY"])
    XCTAssertEqual(envNone["NO_PROXY"], "*")

    prefs.proxyMode = .custom
    prefs.customProxyURL = "http://127.0.0.1:7890"
    var envCustom: [String: String] = [:]
    AppPreferences.applyProxyEnvironment(to: &envCustom, defaults: defaults)
    XCTAssertEqual(envCustom["HTTP_PROXY"], "http://127.0.0.1:7890")
    XCTAssertEqual(envCustom["HTTPS_PROXY"], "http://127.0.0.1:7890")
    XCTAssertEqual(envCustom["ALL_PROXY"], "http://127.0.0.1:7890")
  }

  func testUploadLimitClampingAndShellResolution() {
    let suiteName = "deepchat.test.limits.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suiteName)!
    addTeardownBlock { defaults.removePersistentDomain(forName: suiteName) }

    let prefs = AppPreferences(defaults: defaults)
    XCTAssertEqual(prefs.maxUploadFileSizeMB, 30)
    prefs.maxUploadFileSizeMB = 0
    XCTAssertEqual(prefs.maxUploadFileSizeMB, 1)
    prefs.maxUploadFileSizeMB = 9999
    XCTAssertEqual(prefs.maxUploadFileSizeMB, 1024)

    let zshPath = AppPreferences.resolvedCommandShellPath(preference: .zsh)
    XCTAssertTrue(zshPath.hasSuffix("zsh"))
    XCTAssertTrue(FileManager.default.isExecutableFile(atPath: zshPath))

    prefs.fontFamily = "Helvetica Neue"
    prefs.codeFontFamily = "Menlo"
    prefs.fontScale = .large
    prefs.resetTypography()
    XCTAssertEqual(prefs.fontFamily, "")
    XCTAssertEqual(prefs.codeFontFamily, "")
    XCTAssertEqual(prefs.fontScale, .standard)
  }

  func testPromptLibraryPersistenceParametersAndExportImport() throws {
    let dir = try makeTempDir("prompts")
    let storageURL = dir.appendingPathComponent("prompts.json")

    let store = PromptLibraryStore(storageURL: storageURL)
    XCTAssertEqual(store.defaultSystemPromptID, "default")
    XCTAssertEqual(store.systemPrompts.count, 1)

    let custom = CustomPromptTemplate(
      id: "review-pr",
      name: "PR Reviewer",
      description: "Review diff carefully",
      content: "Review {{file}} focusing on {{focus}} and {{file}} edge cases."
    )
    XCTAssertEqual(custom.extractedParameters, ["file", "focus"])
    store.saveCustomPrompt(custom)
    XCTAssertEqual(store.enabledCustomPrompts.count, 1)

    let exported = try store.exportCustomPromptsData()

    let reloaded = PromptLibraryStore(storageURL: storageURL)
    XCTAssertEqual(reloaded.customPrompts.first?.id, "review-pr")

    let freshURL = dir.appendingPathComponent("prompts-import.json")
    let importedStore = PromptLibraryStore(storageURL: freshURL)
    let count = try importedStore.importCustomPrompts(from: exported)
    XCTAssertEqual(count, 1)
    XCTAssertEqual(importedStore.customPrompts.first?.name, "PR Reviewer")
  }

  func testNotificationHookEscapingAndExecution() {
    let payload = NotificationHookPayload(
      event: "turn.completed",
      title: "Fix 'quotes' & $(whoami)",
      sessionId: "sess-42",
      status: "ok",
      timestamp: "2026-12-13T00:00:00Z"
    )
    let rendered = NotificationHookStore.interpolateCommand(
      "printf '%s|%s' {{event}} {{title}}",
      payload: payload
    )
    XCTAssertTrue(rendered.contains("'turn.completed'"))
    XCTAssertTrue(rendered.contains("'Fix '\\''quotes'\\'' & $(whoami)'"))

    let result = NotificationHookStore.executeCommand(
      command: "printf '%s|%s|%s' {{event}} {{title}} \"$DEEPCHAT_SESSION_ID\"; cat",
      payload: payload,
      timeoutSeconds: 5
    )
    XCTAssertTrue(result.succeeded, "Expected hook execution to succeed, got: \(result.output)")
    XCTAssertEqual(result.exitCode, 0)
    XCTAssertTrue(result.output.contains("turn.completed|Fix 'quotes' & $(whoami)|sess-42"))
    XCTAssertTrue(result.output.contains("\"sessionId\":\"sess-42\""))
  }

  func testAgentMemoryStorePersistenceAndClamping() throws {
    let dir = try makeTempDir("memory")
    let storageURL = dir.appendingPathComponent("agent-memory.json")

    let store = AgentMemoryStore(storageURL: storageURL)
    store.updateConfig(for: "deepchat", enabled: true, tokenBudget: 99_999, autoCaptureDirectives: true)
    XCTAssertEqual(store.profile(for: "deepchat").tokenBudget, 16_000)

    store.addNote(for: "deepchat", kind: .directive, content: "Always answer concisely.", pinned: true)
    store.addNote(for: "deepchat", kind: .memory, content: "Prefers Swift and Rust.")
    XCTAssertEqual(store.profile(for: "deepchat").notes.count, 2)

    let noteID = try XCTUnwrap(store.profile(for: "deepchat").notes.first?.id)
    store.togglePin(for: "deepchat", noteID: noteID)
    XCTAssertTrue(store.profile(for: "deepchat").notes.first?.pinned == true)

    let reloaded = AgentMemoryStore(storageURL: storageURL)
    XCTAssertEqual(reloaded.profile(for: "deepchat").notes.count, 2)
    XCTAssertEqual(reloaded.profile(for: "deepchat").autoCaptureDirectives, true)
  }

  func testLocalDataBackupCreatesZipAndInspectsStorage() throws {
    let root = try makeTempDir("backup")
    let profileDir = root.appendingPathComponent("profile", isDirectory: true)
    let stateDir = profileDir.appendingPathComponent("state", isDirectory: true)
    let backupDir = root.appendingPathComponent("backups", isDirectory: true)
    try FileManager.default.createDirectory(at: stateDir, withIntermediateDirectories: true)

    try Data("{\"version\":1}".utf8).write(to: profileDir.appendingPathComponent("prompts.json"))
    try Data("top-secret-key".utf8).write(to: profileDir.appendingPathComponent("secrets.key"))
    try Data(repeating: 0x41, count: 4096).write(to: stateDir.appendingPathComponent("dimcode.sqlite"))

    let snapshot = LocalDataMaintenance.inspectStorage(profileURL: profileDir)
    XCTAssertEqual(snapshot.chatDatabaseBytes, 4096)
    XCTAssertGreaterThan(snapshot.totalProfileBytes, 4096)

    let zipURL = try LocalDataMaintenance.createConfigBackup(profileURL: profileDir, destinationFolder: backupDir)
    XCTAssertTrue(FileManager.default.fileExists(atPath: zipURL.path))

    let listed = LocalDataMaintenance.listBackups(in: backupDir)
    XCTAssertEqual(listed.count, 1)
    XCTAssertEqual(listed.first?.url.lastPathComponent, zipURL.lastPathComponent)

    // Verify zip includes prompts.json and excludes secrets.key.
    let listProc = Process()
    let pipe = Pipe()
    listProc.executableURL = URL(fileURLWithPath: "/usr/bin/unzip")
    listProc.arguments = ["-l", zipURL.path]
    listProc.standardOutput = pipe
    try listProc.run()
    listProc.waitUntilExit()
    let listing = String(data: pipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
    XCTAssertTrue(listing.contains("prompts.json"))
    XCTAssertFalse(listing.contains("secrets.key"))
    XCTAssertFalse(listing.contains("dimcode.sqlite"))
  }
}
