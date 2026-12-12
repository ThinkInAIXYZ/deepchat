import Darwin
import Foundation
import Testing

@testable import DeepChatHostProtocol

private let hostPath = ProcessInfo.processInfo.environment["DEEPCHAT_DIM_HOST"]

private func withCatalogHost(
  prepare: (URL) throws -> Void, check: (HostLauncher) throws -> Void
) throws {
  let root = URL(fileURLWithPath: "/tmp/dc-mcp-\(UUID().uuidString.prefix(8))", isDirectory: true)
  let product = root.appendingPathComponent("profile", isDirectory: true)
  try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  defer { try? FileManager.default.removeItem(at: root) }
  try FileManager.default.createDirectory(at: product, withIntermediateDirectories: false,
    attributes: [.posixPermissions: 0o700])
  try prepare(product)
  let launcher = HostLauncher(binaryPath: try #require(hostPath),
    socketPath: root.appendingPathComponent("desktop.sock").path,
    appServerArguments: ["--unix", root.appendingPathComponent("runtime.sock").path,
      "--home", root.appendingPathComponent("state").path, "--product-home", product.path])
  defer { launcher.stop() }
  try launcher.start(timeout: 15).close()
  try check(launcher)
}

@Test(.enabled(if: hostPath != nil))
func listsGlobalMCPMetadataWithoutConnecting() throws {
  // Any HTTP/SSE probe would remain in this loopback listener's accept queue.
  let fd = socket(AF_INET, SOCK_STREAM, 0)
  try #require(fd >= 0)
  defer { Darwin.close(fd) }
  var address = sockaddr_in()
  address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
  address.sin_family = sa_family_t(AF_INET)
  address.sin_addr.s_addr = inet_addr("127.0.0.1")
  var size = socklen_t(MemoryLayout<sockaddr_in>.size)
  try withUnsafeMutablePointer(to: &address) { pointer in
    try pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { socketAddress in
      try #require(bind(fd, socketAddress, size) == 0)
      try #require(listen(fd, 4) == 0)
      try #require(getsockname(fd, socketAddress, &size) == 0)
    }
  }
  let endpoint = "http://127.0.0.1:\(UInt16(bigEndian: address.sin_port))/fixture-private-url"
  try withCatalogHost { profile in
    let user: [String: Any] = ["mcpServers": [
      "command": ["command": "/usr/bin/touch", "args": [profile.appendingPathComponent("probe-marker").path],
        "env": ["FIXTURE_ENV": "fixture-env-value"]],
      "stream": ["type": "streamable-http", "url": endpoint, "headers": ["X-Fixture": "fixture-header"],
        "auth": ["type": "bearer", "token": "fixture-bearer"]],
      "example:shared": ["command": "/usr/bin/true"],
      "example:broken": ["type": "sse", "url": endpoint],
      "invalid": ["type": "ws", "url": endpoint],
    ]]
    let plugins: [String: Any] = ["plugins": ["example": ["dir": profile.path, "mcpServers": [
      "shared": ["type": "sse", "url": endpoint, "enabled": false],
      "broken": ["type": "fixture-invalid"],
    ]]]]
    try JSONSerialization.data(withJSONObject: user).write(to: profile.appendingPathComponent("mcp.json"))
    try JSONSerialization.data(withJSONObject: plugins).write(to: profile.appendingPathComponent("mcp-plugins.json"))
  } check: { launcher in
    let client = DesktopChatClient(launcher: launcher)
    let rows = try client.mcpServers()
    #expect(rows.map(\.id) == ["command", "example:broken", "example:shared", "stream"])
    #expect(rows.map(\.source) == [.user, .user, .plugin, .user])
    #expect(rows.map(\.transport) == [.stdio, .sse, .sse, .http])
    #expect(rows.map(\.enabled) == [true, true, false, true])

    let peer = try RawDesktopPeer(launcher, capabilities: ["chat"])
    try peer.send(.chat(requestId: "catalog", action: .listMcpServers))
    try peer.send(.ping(requestId: "pipelined"))
    let raw = try peer.receive()
    #expect(try JSONDecoder().decode(HostResponse.self, from: peer.receive()) == .pong(requestId: "pipelined"))
    try peer.close()
    let frame = try #require(JSONSerialization.jsonObject(with: raw) as? [String: Any])
    let entries = try #require(frame["result"] as? [[String: Any]])
    #expect(entries.count == rows.count && entries.allSatisfy { Set($0.keys) == ["id", "source", "enabled", "transport"] })
    #expect(!String(decoding: raw, as: UTF8.self).contains("fixture-"))

    let read = try RawDesktopPeer(launcher, capabilities: ["mcp_catalog_read_once"])
    try read.send(.chat(requestId: "write", action: .deleteSession(sessionId: "absent")))
    guard case .error(.invalidRequest, _) = try JSONDecoder().decode(HostResponse.self, from: read.receive()) else {
      Issue.record("The catalog connection must reject mutations before dispatch")
      return
    }
    try read.send(.chat(requestId: "once", action: .listMcpServers))
    #expect(try JSONDecoder().decode(HostResponse.self, from: read.receive()) == .chatResult(
      requestId: "once", result: .listMcpServers(rows)))
    try read.close()

    launcher.stop()
    let root = URL(fileURLWithPath: launcher.socketPath).deletingLastPathComponent()
    #expect(!FileManager.default.fileExists(atPath: root.appendingPathComponent("profile/probe-marker").path))
  }
  var probe = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
  #expect(poll(&probe, 1, 0) == 0)
}

@Test(.enabled(if: hostPath != nil))
func distinguishesEmptyAndUnreadableMCPCatalogs() throws {
  try withCatalogHost { _ in } check: { launcher in
    let servers = try DesktopChatClient(launcher: launcher).mcpServers()
    #expect(servers.isEmpty)
  }
  try withCatalogHost { profile in
    try Data(#"{"mcpServers":"fixture-invalid-document"}"#.utf8).write(to: profile.appendingPathComponent("mcp.json"))
  } check: { launcher in
    let peer = try RawDesktopPeer(launcher, capabilities: ["chat"])
    try peer.send(.chat(requestId: "invalid", action: .listMcpServers))
    let reply = try JSONDecoder().decode(HostResponse.self, from: peer.receive())
    #expect(reply == .error(code: .chatFailed, message: "Could not read the MCP server catalog."))
    try peer.close()
  }
}
