import DeepChatHostProtocol
import SwiftUI

struct MCPServersSheet: View {
  let host: LocalHost
  @Environment(\.dismiss) private var dismiss
  @State private var state: LoadState = .loading
  @State private var refresh = 0

  private enum LoadState {
    case loading, failed, loaded([ChatMCPServer])
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("MCP Servers").font(.title2.weight(.semibold))
      switch state {
      case .loading:
        ProgressView("Loading MCP servers…")
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      case .failed:
        Text("Could not load the MCP server list.")
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      case .loaded(let servers) where servers.isEmpty:
        Text("No global MCP servers are configured.")
          .foregroundStyle(.secondary).frame(maxWidth: .infinity, maxHeight: .infinity)
      case .loaded(let servers):
        Table(servers) {
          TableColumn("Server") { Text(verbatim: $0.id).textSelection(.enabled) }
          TableColumn("Source") { Text($0.source == .user ? "User" : "Plugin") }.width(60)
          TableColumn("Transport") { server in
            switch server.transport {
            case .stdio: Text("stdio")
            case .http: Text("HTTP")
            case .sse: Text("SSE")
            }
          }.width(72)
          TableColumn("Status") { Text($0.enabled ? "Enabled" : "Disabled") }.width(80)
        }
      }
      HStack {
        Button("Refresh") { refresh += 1 }
        Spacer()
        Button("Close") { dismiss() }.keyboardShortcut(.cancelAction)
      }
    }
    .padding(20)
    .frame(width: 560, height: 360)
    .task(id: refresh) {
      state = .loading
      do {
        let servers = try await host.withClient { client, _ in try client.mcpServers() }
        if !Task.isCancelled { state = .loaded(servers) }
      } catch {
        if !Task.isCancelled { state = .failed }
      }
    }
  }
}
