import Foundation

/// One Settings refresh owns one connection. A cancelled task may already be waiting on
/// the launcher's queue, connecting, authenticating, or reading its catalog response.
package final class MCPCatalogRead: @unchecked Sendable {
  private let lock = NSLock()
  private var cancelled = false
  private var connection: HostConnection?

  package static func fetch(
    on queue: DispatchQueue, launcher: @escaping @Sendable () throws -> HostLauncher
  ) async throws -> [ChatMCPServer] {
    let read = MCPCatalogRead()
    return try await withTaskCancellationHandler {
      let result: Result<[ChatMCPServer], Error> = await withCheckedContinuation { continuation in
        queue.async {
          continuation.resume(returning: Result {
            try read.lock.withLock {
              guard !read.cancelled else { throw CancellationError() }
            }
            return try read.fetch(from: launcher())
          })
        }
      }
      try Task.checkCancellation()
      return try result.get()
    } onCancel: {
      read.lock.withLock {
        read.cancelled = true
        read.connection?.close()
      }
    }
  }

  private func fetch(from launcher: HostLauncher) throws -> [ChatMCPServer] {
    let connection = try HostConnection(socketPath: launcher.socketPath, connectTimeout: 5)
    defer { connection.close() }
    try lock.withLock {
      guard !cancelled else { throw CancellationError() }
      self.connection = connection
    }
    let scope = "mcp_catalog_read_once"
    let handshake = try launcher.handshake(connection, capabilityScope: [scope])
    guard handshake.capabilities.contains(scope) else {
      throw HostLauncherError("This host does not support cancellable MCP catalog reads.")
    }
    let id = UUID().uuidString.lowercased()
    switch try connection.send(.chat(requestId: id, action: .listMcpServers), timeout: 23) {
    case .chatResult(let reply, .listMcpServers(let servers)) where reply == id: return servers
    case .error(_, let message): throw HostLauncherError(message)
    default: throw HostLauncherError("Unexpected MCP catalog response")
    }
  }
}
