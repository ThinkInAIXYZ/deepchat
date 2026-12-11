import Darwin
import Foundation
import SQLite3

/// Only the non-credential fields needed to prefill a new provider.
public struct ProviderBackupCandidate: Equatable, Identifiable, Sendable {
  public let id: String
  public let name: String
  public let baseURL: String
  public let modelId: String
}

public enum ProviderBackup {
  /// Preview a user-selected, closed, plaintext copy. Never opens the live profile by discovery.
  public static func read(from selectedFile: URL) throws -> [ProviderBackupCandidate] {
    guard selectedFile.isFileURL, selectedFile.lastPathComponent == "agent.db",
      let parent = realpath(selectedFile.deletingLastPathComponent().path, nil)
    else { throw BackupError.inconsistent }
    defer { free(parent) }
    // SQLite NOFOLLOW also rejects symlinked parent components such as /var and /tmp.
    let file = URL(fileURLWithPath: String(cString: parent), isDirectory: true)
      .appendingPathComponent("agent.db")
    let snapshot = try snapshotInfo(file)
    let uri = URL(fileURLWithPath: file.path).absoluteString + "?mode=ro&immutable=1"
    var database: OpaquePointer?
    let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NOFOLLOW
    let opened = sqlite3_open_v2(uri, &database, flags, nil)
    defer { sqlite3_close(database) }
    guard opened == SQLITE_OK, let database else { throw BackupError.unreadable }
    guard sqlite3_exec(
      database, "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;",
      nil, nil, nil) == SQLITE_OK
    else { throw BackupError.unreadable }
    sqlite3_limit(database, SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024)
    // An untrusted file can force a scan or sort even with a row limit.
    var deadline = ProcessInfo.processInfo.systemUptime + 3
    let candidates = try withUnsafeMutablePointer(to: &deadline) { deadline in
      sqlite3_progress_handler(database, 1_000, { context in
        guard let context else { return 1 }
        let deadline = context.assumingMemoryBound(to: Double.self).pointee
        return ProcessInfo.processInfo.systemUptime >= deadline ? 1 : 0
      }, deadline)
      defer { sqlite3_progress_handler(database, 0, nil, nil) }
      try validateSchema(database)
      return try readCandidates(database)
    }
    let current = try snapshotInfo(file)
    guard snapshot.st_dev == current.st_dev, snapshot.st_ino == current.st_ino,
      snapshot.st_size == current.st_size, snapshot.st_mtimespec.tv_sec == current.st_mtimespec.tv_sec,
      snapshot.st_mtimespec.tv_nsec == current.st_mtimespec.tv_nsec
    else { throw BackupError.inconsistent }
    return candidates
  }

  private static func snapshotInfo(_ file: URL) throws -> stat {
    var info = stat()
    guard lstat(file.path, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG else {
      throw BackupError.inconsistent
    }
    guard (100...512 * 1024 * 1024).contains(info.st_size) else { throw BackupError.unreadable }
    for suffix in ["-wal", "-shm", "-journal"] {
      var sidecar = stat()
      guard lstat(file.path + suffix, &sidecar) == -1, errno == ENOENT else {
        throw BackupError.inconsistent
      }
    }
    return info
  }

  private static func validateSchema(_ db: OpaquePointer) throws {
    let tables = try prepare(db, """
      SELECT count(*) FROM sqlite_master
      WHERE type = 'table' AND rootpage > 0
        AND name IN ('schema_versions', 'providers', 'provider_models', 'model_status')
      """)
    defer { sqlite3_finalize(tables) }
    guard try step(tables), sqlite3_column_int(tables, 0) == 4 else {
      throw BackupError.unsupportedSchema
    }
    let version = try prepare(db, "SELECT MAX(version) FROM schema_versions")
    defer { sqlite3_finalize(version) }
    // Provider tables landed in version 25. Version 32 is the current app schema.
    guard try step(version), sqlite3_column_type(version, 0) == SQLITE_INTEGER,
      (25...32).contains(sqlite3_column_int64(version, 0))
    else { throw BackupError.unsupportedSchema }
  }

  private static func readCandidates(_ db: OpaquePointer) throws -> [ProviderBackupCandidate] {
    let statement = try prepare(db, """
      SELECT p.id, p.name, p.base_url, m.model_id, s.status_key, s.enabled
      FROM providers p
      JOIN provider_models m ON m.provider_id = p.id
      JOIN model_status s ON s.provider_id = p.id
        AND (s.model_id = m.model_id OR
          (s.model_id = replace(m.model_id, '.', '-') AND
            s.status_key = 'model_status_' || p.id || '_' || s.model_id))
      WHERE p.enabled = 1 AND p.custom = 1 AND p.api_type = 'openai-compatible'
        AND (p.capability_provider_id IS NULL OR p.capability_provider_id = '')
        AND m.source IN ('provider', 'custom')
        AND length(CAST(p.id AS BLOB)) BETWEEN 1 AND 256
        AND length(CAST(p.name AS BLOB)) BETWEEN 1 AND 256
        AND length(CAST(p.base_url AS BLOB)) BETWEEN 1 AND 2048
        AND length(CAST(m.model_id AS BLOB)) BETWEEN 1 AND 512
        AND length(CAST(s.status_key AS BLOB)) BETWEEN 1 AND 2320
      LIMIT 2001
      """)
    defer { sqlite3_finalize(statement) }
    var entries: [String: (row: ProviderBackupCandidate, enabled: Bool, current: Bool)] = [:]
    var count = 0
    while try step(statement) {
      count += 1
      guard count <= 2_000 else { throw BackupError.limit }
      guard let provider = text(statement, 0), let name = text(statement, 1),
        let endpoint = text(statement, 2), let model = text(statement, 3),
        let key = text(statement, 4), sqlite3_column_type(statement, 5) == SQLITE_INTEGER,
        let baseURL = cleanEndpoint(endpoint)
      else { continue }
      let enabled = sqlite3_column_int64(statement, 5) == 1
      let nameTrimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
      guard !nameTrimmed.isEmpty, !model.isEmpty,
        model == model.trimmingCharacters(in: .whitespacesAndNewlines),
        nameTrimmed.rangeOfCharacter(from: .controlCharacters) == nil,
        model.rangeOfCharacter(from: .controlCharacters) == nil
      else { continue }
      let id = "model_status_v2_\(component(provider))|\(component(model))"
      let current = key == id
      let legacy = "model_status_\(provider)_\(model.replacingOccurrences(of: ".", with: "-"))"
      guard current || (key == legacy && entries[id]?.current != true) else { continue }
      let row = ProviderBackupCandidate(id: id, name: nameTrimmed, baseURL: baseURL, modelId: model)
      entries[id] = (row, enabled, current)
    }
    return entries.values.filter(\.enabled).map(\.row).sorted { $0.id < $1.id }
  }

  private static func cleanEndpoint(_ endpoint: String) -> String? {
    let value = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
    guard value.utf8.allSatisfy({ (0x21...0x7E).contains($0) && $0 != 0x5C }),
      let parts = URLComponents(string: value), let host = parts.host, !host.isEmpty,
      let authority = value.range(of: "://"), !value[authority.upperBound...].hasPrefix("/"),
      parts.user == nil, parts.password == nil, parts.query == nil, parts.fragment == nil,
      parts.port.map({ (1...65535).contains($0) }) ?? true
    else { return nil }
    switch parts.scheme?.lowercased() {
    case "https": break
    case "http":
      var ipv4 = in_addr()
      let loopback = inet_pton(AF_INET, host, &ipv4) == 1 && UInt32(bigEndian: ipv4.s_addr) >> 24 == 127
      guard host.lowercased() == "localhost" || host == "[::1]" || loopback else { return nil }
    default: return nil
    }
    var normalized = value
    while normalized.last == "/" { normalized.removeLast() }
    return normalized
  }

  private static func component(_ string: String) -> String {
    // JavaScript encodeURIComponent, matching the persisted model status keys.
    let safe = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()")
    return string.addingPercentEncoding(withAllowedCharacters: safe) ?? ""
  }

  private static func prepare(_ db: OpaquePointer, _ sql: String) throws -> OpaquePointer {
    var statement: OpaquePointer?
    guard sqlite3_prepare_v3(db, sql, -1, UInt32(SQLITE_PREPARE_NO_VTAB), &statement, nil) == SQLITE_OK,
      let statement
    else { throw BackupError.unsupportedSchema }
    return statement
  }

  private static func step(_ statement: OpaquePointer) throws -> Bool {
    switch sqlite3_step(statement) {
    case SQLITE_ROW: return true
    case SQLITE_DONE: return false
    case SQLITE_INTERRUPT, SQLITE_TOOBIG: throw BackupError.limit
    default: throw BackupError.unreadable
    }
  }

  private static func text(_ statement: OpaquePointer, _ column: Int32) -> String? {
    guard sqlite3_column_type(statement, column) == SQLITE_TEXT,
      let text = sqlite3_column_text(statement, column)
    else { return nil }
    let bytes = UnsafeBufferPointer(start: text, count: Int(sqlite3_column_bytes(statement, column)))
    guard !bytes.contains(0) else { return nil }
    return String(bytes: bytes, encoding: .utf8)
  }

  private enum BackupError: LocalizedError {
    case inconsistent, unreadable, unsupportedSchema, limit

    var errorDescription: String? {
      switch self {
      case .inconsistent:
        return NSLocalizedString("Choose a closed agent.db copy with no database sidecar files.", comment: "")
      case .unreadable:
        return NSLocalizedString("The backup is unreadable or not a supported plaintext SQLite database.", comment: "")
      case .unsupportedSchema:
        return NSLocalizedString("This backup uses an unsupported DeepChat database format.", comment: "")
      case .limit:
        return NSLocalizedString("This backup exceeds the provider preview limits.", comment: "")
      }
    }
  }
}
