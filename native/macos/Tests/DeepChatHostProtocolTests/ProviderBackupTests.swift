import Foundation
import SQLite3
import Testing

@testable import DeepChatHostProtocol

@Test func previewsOnlyEligibleProviderRowsWithoutChangingBackup() throws {
  try withProviderBackup { file in
    try writeBackup(file, """
      INSERT INTO providers VALUES
        ('custom', 'Local fixture', 'openai-compatible', 'fixture-secret', 'http://127.0.0.1:8080/v1/', 1, 1, NULL, 'private-header'),
        ('hosted', 'Hosted', 'openai-compatible', '', 'https://example.invalid/v1', 1, 0, NULL, ''),
        ('disabled', 'Disabled', 'openai-compatible', '', 'https://example.invalid/v1', 0, 1, NULL, ''),
        ('login', 'OAuth', 'chatgpt', '', 'https://example.invalid/v1', 1, 1, NULL, ''),
        ('preset', 'Preset', 'openai-compatible', '', 'https://example.invalid/v1', 1, 1, 'chatgpt', ''),
        ('unsafe', 'Endpoint secret', 'openai-compatible', '', 'https://fixture-secret@example.invalid/v1', 1, 1, NULL, ''),
        ('query', 'Query secret', 'openai-compatible', '', 'https://example.invalid/v1?key=fixture-secret', 1, 1, NULL, ''),
        ('http', 'Remote HTTP', 'openai-compatible', '', 'http://example.invalid/v1', 1, 1, NULL, '');
      INSERT INTO provider_models
        SELECT id, 'enabled', 'custom', 'private-model-field' FROM providers;
      INSERT INTO model_status
        SELECT 'model_status_v2_' || id || '|enabled', id, 'enabled', 1 FROM providers;
      INSERT INTO provider_models VALUES
        ('custom', 'enabled', 'provider', ''), ('custom', 'without-status', 'custom', ''),
        ('custom', 'disabled', 'custom', ''), ('custom', 'model.v1', 'custom', ''),
        ('custom', 'nested/模型', 'custom', '');
      INSERT INTO model_status VALUES
        ('model_status_custom_disabled', 'custom', 'disabled', 1),
        ('model_status_v2_custom|disabled', 'custom', 'disabled', 0),
        ('model_status_custom_model-v1', 'custom', 'model-v1', 1),
        ('model_status_v2_custom|nested%2F%E6%A8%A1%E5%9E%8B', 'custom', 'nested/模型', 1);
      """)
    let directory = file.deletingLastPathComponent()
    let bytes = try Data(contentsOf: file)
    let candidates = try ProviderBackup.read(from: file)
    #expect(candidates.map(\.modelId) == ["enabled", "model.v1", "nested/模型"])
    #expect(candidates.allSatisfy {
      $0.name == "Local fixture" && $0.baseURL == "http://127.0.0.1:8080/v1"
    })
    #expect(try ProviderBackup.read(from: file) == candidates)
    #expect(try Data(contentsOf: file) == bytes)
    #expect(try FileManager.default.contentsOfDirectory(atPath: directory.path) == ["agent.db"])
  }
}

@Test func refusesUnsupportedOrUnclosedProviderBackups() throws {
  try withProviderBackup { file in
    try writeBackup(file, "UPDATE schema_versions SET version = 33;")
    #expect(throws: (any Error).self) { try ProviderBackup.read(from: file) }

    try writeBackup(file, """
      UPDATE schema_versions SET version = 32;
      DROP TABLE provider_models;
      CREATE VIEW provider_models AS SELECT 'fixture' AS provider_id, 'test' AS model_id, 'custom' AS source;
      """)
    #expect(throws: (any Error).self) { try ProviderBackup.read(from: file) }
  }
  try withProviderBackup { file in
    let wal = URL(fileURLWithPath: file.path + "-wal")
    let contents = Data("synthetic-sidecar".utf8)
    try contents.write(to: wal)
    #expect(throws: (any Error).self) { try ProviderBackup.read(from: file) }
    #expect(try Data(contentsOf: wal) == contents)
    try FileManager.default.removeItem(at: wal)

    let copy = file.deletingLastPathComponent().appendingPathComponent("copy.db")
    try FileManager.default.moveItem(at: file, to: copy)
    try FileManager.default.createSymbolicLink(at: file, withDestinationURL: copy)
    #expect(throws: (any Error).self) { try ProviderBackup.read(from: file) }
    try FileManager.default.removeItem(at: file)

    try Data(repeating: 0xA5, count: 1024).write(to: file)
    #expect(throws: (any Error).self) { try ProviderBackup.read(from: file) }
  }
}

private func withProviderBackup(_ run: (URL) throws -> Void) throws {
  // Exercise filename URI encoding as well as ordinary temporary directory paths.
  let folder = FileManager.default.temporaryDirectory
    .appendingPathComponent("provider backup ? # \(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
  defer { try? FileManager.default.removeItem(at: folder) }
  let file = folder.appendingPathComponent("agent.db")
  try writeBackup(file, """
    CREATE TABLE schema_versions (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
    INSERT INTO schema_versions VALUES (32, 0);
    CREATE TABLE providers (
      id TEXT PRIMARY KEY, name TEXT, api_type TEXT, api_key TEXT, base_url TEXT,
      enabled INTEGER, custom INTEGER, capability_provider_id TEXT, provider_json TEXT
    );
    CREATE TABLE provider_models (
      provider_id TEXT, model_id TEXT, source TEXT, model_json TEXT,
      PRIMARY KEY (provider_id, model_id, source)
    );
    CREATE TABLE model_status (
      status_key TEXT PRIMARY KEY, provider_id TEXT, model_id TEXT, enabled INTEGER
    );
    """)
  try run(file)
}

private func writeBackup(_ file: URL, _ sql: String) throws {
  var database: OpaquePointer?
  let result = sqlite3_open(file.path, &database)
  defer { sqlite3_close(database) }
  try #require(result == SQLITE_OK)
  try #require(sqlite3_exec(database, sql, nil, nil, nil) == SQLITE_OK)
}
