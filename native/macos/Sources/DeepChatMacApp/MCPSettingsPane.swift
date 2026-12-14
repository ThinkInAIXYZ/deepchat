import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

private struct MCPQuickTemplate: Identifiable {
  let id: String
  let name: String
  let nameZh: String
  let description: String
  let descriptionZh: String
  let icon: String
  let transport: ChatMCPServer.Transport
  let command: String
  let args: String
  let envHint: String
  let url: String

  static let all: [MCPQuickTemplate] = [
    .init(id: "filesystem", name: "Filesystem", nameZh: "本地文件系统", description: "Read & edit local directories", descriptionZh: "读写与检索本地工作区目录", icon: "folder", transport: .stdio, command: "npx", args: "-y @modelcontextprotocol/server-filesystem ~/Documents", envHint: "", url: ""),
    .init(id: "fetch", name: "Fetch Web", nameZh: "网页抓取", description: "Retrieve and convert web pages", descriptionZh: "抓取并转换网页正文为 Markdown", icon: "globe", transport: .stdio, command: "uvx", args: "mcp-server-fetch", envHint: "", url: ""),
    .init(id: "sequential-thinking", name: "Sequential Thinking", nameZh: "结构化思考", description: "Structured multi-step reasoning", descriptionZh: "支持多步拆解与结构化推理", icon: "brain", transport: .stdio, command: "npx", args: "-y @modelcontextprotocol/server-sequential-thinking", envHint: "", url: ""),
    .init(id: "memory", name: "Knowledge Memory", nameZh: "长期知识图谱", description: "Persistent entity memory graph", descriptionZh: "持久化实体与关系记忆图谱", icon: "memorychip", transport: .stdio, command: "npx", args: "-y @modelcontextprotocol/server-memory", envHint: "", url: ""),
    .init(id: "context7", name: "Context7 Docs", nameZh: "Context7 技术文档", description: "Up-to-date library documentation", descriptionZh: "实时查询最新开源库官方文档", icon: "book", transport: .http, command: "", args: "", envHint: "", url: "https://mcp.context7.com/mcp"),
    .init(id: "github", name: "GitHub", nameZh: "GitHub 仓库协作", description: "Issues, PRs, and repo search", descriptionZh: "检索仓库代码、Issue 与 PR", icon: "chevron.left.forwardslash.chevron.right", transport: .stdio, command: "npx", args: "-y @modelcontextprotocol/server-github", envHint: "GITHUB_PERSONAL_ACCESS_TOKEN=", url: ""),
  ]
}

/// Two-level master-detail MCP Server Settings pane matching Electron's clean control-center architecture.
struct MCPSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences

  private enum Selection: Equatable {
    case server(String)
    case newServer
  }

  @State private var state: LoadState = .loading
  @State private var selection: Selection?
  @State private var refreshToken = 0
  @State private var query = ""
  @State private var busyID: String?
  @State private var deletingServer: ChatMCPServer?

  // Editor state
  @State private var serverID = ""
  @State private var transport: ChatMCPServer.Transport = .stdio
  @State private var command = ""
  @State private var argsText = ""
  @State private var cwdText = ""
  @State private var envText = ""
  @State private var urlText = ""
  @State private var headersText = ""
  @State private var bearerToken = ""
  @State private var serverEnabled = true
  @State private var saving = false
  @State private var formError: String?
  @State private var banner: String?

  private enum LoadState {
    case loading, failed, loaded([ChatMCPServer])
  }

  private var loadedServers: [ChatMCPServer] {
    if case .loaded(let items) = state { return items }
    return []
  }

  private var selectedServer: ChatMCPServer? {
    guard case .server(let id) = selection else { return nil }
    return loadedServers.first { $0.id == id }
  }

  var body: some View {
    HStack(spacing: 0) {
      masterListColumn
        .frame(width: 262)
        .background(ChatPalette.canvas)

      Divider().opacity(0.65)

      detailColumn
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
    }
    .task(id: "\(store.ready)-\(refreshToken)") {
      await loadServers()
    }
    .alert(
      prefs.text("Delete MCP Server?", zh: "删除 MCP 服务？"),
      isPresented: Binding(get: { deletingServer != nil }, set: { if !$0 { deletingServer = nil } }),
      presenting: deletingServer
    ) { server in
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
      Button(prefs.text("Delete", zh: "删除"), role: .destructive) {
        Task { await deleteServer(server) }
      }
    } message: { server in
      Text(verbatim: prefs.text("Remove global MCP server “\(server.id)”?", zh: "确认移除全局 MCP 服务「\(server.id)」？"))
    }
  }

  // MARK: - Left Master Column

  private var masterListColumn: some View {
    VStack(alignment: .leading, spacing: 0) {
      VStack(alignment: .leading, spacing: 10) {
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("MCP Servers", zh: "MCP 工具服务"))
              .font(.system(size: 16, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
            Text(verbatim: prefs.text("Connect stdio, HTTP, or SSE tool servers.", zh: "配置 stdio / HTTP / SSE 工具服务。"))
              .font(.system(size: 11.5))
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          HeaderIconButton(
            systemImage: "arrow.clockwise",
            help: prefs.text("Refresh", zh: "刷新")
          ) {
            refreshToken += 1
          }
        }
        DCSearchField(
          placeholder: prefs.text("Filter servers…", zh: "筛选 MCP 服务…"),
          text: $query
        )
      }
      .padding(14)

      Divider().opacity(0.5)

      ScrollView {
        LazyVStack(alignment: .leading, spacing: 14) {
          if !store.ready {
            Text(verbatim: prefs.text("Connect to host to manage MCP servers.", zh: "宿主连接后即可管理 MCP 服务。"))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
              .padding(.horizontal, 8)
              .padding(.vertical, 12)
          } else {
            switch state {
            case .loading:
              HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(verbatim: prefs.text("Loading servers…", zh: "正在载入服务列表…"))
                  .font(.caption)
                  .foregroundStyle(ChatPalette.secondaryText)
              }
              .padding(.horizontal, 8)
              .padding(.vertical, 10)
            case .failed:
              Text(verbatim: prefs.text("Could not load MCP catalog.", zh: "无法读取 MCP 服务列表。"))
                .font(.caption)
                .foregroundStyle(ChatPalette.danger)
                .padding(.horizontal, 8)
                .padding(.vertical, 10)
            case .loaded(let servers):
              let filtered = query.isEmpty ? servers : servers.filter { $0.id.localizedStandardContains(query) }
              if !filtered.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                  Text(verbatim: prefs.text("Configured (\(filtered.count))", zh: "已配置 (\(filtered.count))"))
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(ChatPalette.tertiaryText)
                    .padding(.horizontal, 8)
                  ForEach(filtered) { server in
                    serverMasterRow(server)
                  }
                }
              }
            }
          }

          VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: prefs.text("Quick Templates", zh: "常用服务模板"))
              .font(.system(size: 11, weight: .semibold))
              .foregroundStyle(ChatPalette.tertiaryText)
              .padding(.horizontal, 8)
            ForEach(MCPQuickTemplate.all) { template in
              Button {
                applyTemplate(template)
              } label: {
                HStack(spacing: 9) {
                  ZStack {
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                      .fill(ChatPalette.mutedSurface)
                    Image(systemName: template.icon)
                      .font(.system(size: 11.5, weight: .medium))
                      .foregroundStyle(ChatPalette.secondaryText)
                  }
                  .frame(width: 24, height: 24)
                  VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: prefs.text(template.name, zh: template.nameZh))
                      .font(.system(size: 12.5, weight: .medium))
                      .foregroundStyle(ChatPalette.text)
                      .lineLimit(1)
                    Text(verbatim: prefs.text(template.description, zh: template.descriptionZh))
                      .font(.system(size: 10.5))
                      .foregroundStyle(ChatPalette.tertiaryText)
                      .lineLimit(1)
                  }
                  Spacer(minLength: 4)
                  Image(systemName: "plus")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(ChatPalette.tertiaryText)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
                .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
              }
              .buttonStyle(.plain)
            }
          }
        }
        .padding(10)
      }

      Divider().opacity(0.6)

      Button {
        beginNewServer()
      } label: {
        HStack(spacing: 6) {
          Image(systemName: "plus").font(.system(size: 11.5, weight: .semibold))
          Text(verbatim: prefs.text("Add Custom MCP Server", zh: "添加自定义 MCP 服务"))
            .font(.system(size: 12.5, weight: .medium))
          Spacer()
        }
        .foregroundStyle(selection == .newServer ? ChatPalette.text : ChatPalette.secondaryText)
        .padding(.horizontal, 10)
        .frame(height: 32)
        .background(
          selection == .newServer ? ChatPalette.selection : ChatPalette.mutedSurface.opacity(0.7),
          in: RoundedRectangle(cornerRadius: 8, style: .continuous)
        )
        .overlay {
          RoundedRectangle(cornerRadius: 8, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
        }
        .contentShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
      }
      .buttonStyle(.plain)
      .disabled(!store.ready)
      .padding(10)
    }
  }

  private func serverMasterRow(_ server: ChatMCPServer) -> some View {
    let selected = selection == .server(server.id)
    return Button {
      selectServer(server)
    } label: {
      HStack(spacing: 9) {
        ZStack {
          RoundedRectangle(cornerRadius: 6, style: .continuous)
            .fill(ChatPalette.mutedSurface)
          Image(systemName: server.transport == .stdio ? "terminal" : "network")
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(server.enabled ? ChatPalette.text : ChatPalette.tertiaryText)
        }
        .frame(width: 24, height: 24)
        VStack(alignment: .leading, spacing: 1) {
          Text(verbatim: server.id)
            .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          Text(verbatim: server.transport.rawValue.uppercased())
            .font(.system(size: 10))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        Spacer(minLength: 4)
        Circle()
          .fill(server.enabled ? ChatPalette.success : ChatPalette.tertiaryText.opacity(0.35))
          .frame(width: 6.5, height: 6.5)
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 6.5)
      .background(selected ? ChatPalette.selection : .clear, in: RoundedRectangle(cornerRadius: 7.5, style: .continuous))
      .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
    }
    .buttonStyle(.plain)
  }

  // MARK: - Right Detail Column

  @ViewBuilder private var detailColumn: some View {
    if selection == .newServer {
      serverFormView(existing: nil)
    } else if let server = selectedServer {
      serverFormView(existing: server)
    } else {
      VStack(spacing: 10) {
        Image(systemName: "server.rack")
          .font(.system(size: 26, weight: .light))
          .foregroundStyle(ChatPalette.tertiaryText)
        Text(verbatim: prefs.text("Select or Add an MCP Server", zh: "选择或添加 MCP 服务"))
          .font(.system(size: 14, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        Text(verbatim: prefs.text(
          "Pick a quick template on the left or click “Add Custom MCP Server” to connect external tools.",
          zh: "从左侧选择常用模板或点击「添加自定义 MCP 服务」，即可接入本地命令行或远程工具服务。"
        ))
        .font(.caption)
        .foregroundStyle(ChatPalette.secondaryText)
        .multilineTextAlignment(.center)
        .frame(maxWidth: 320)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
  }

  private func serverFormView(existing: ChatMCPServer?) -> some View {
    let isPlugin = existing?.source == .plugin
    return ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        DCSectionCard {
          HStack(spacing: 12) {
            ZStack {
              RoundedRectangle(cornerRadius: 9, style: .continuous)
                .fill(ChatPalette.mutedSurface)
              Image(systemName: transport == .stdio ? "terminal" : "network")
                .font(.system(size: 16, weight: .medium))
                .foregroundStyle(ChatPalette.text)
            }
            .frame(width: 36, height: 36)

            VStack(alignment: .leading, spacing: 2) {
              Text(verbatim: existing?.id ?? prefs.text("New MCP Server", zh: "新建 MCP 服务"))
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
              HStack(spacing: 6) {
                DCCapsuleBadge(text: transport.rawValue.uppercased())
                if let existing {
                  DCCapsuleBadge(
                    text: existing.source == .plugin ? prefs.text("Plugin (Read-Only)", zh: "插件提供（只读）") : prefs.text("User Config", zh: "用户配置")
                  )
                }
              }
            }
            Spacer()
            if let existing, !isPlugin {
              Toggle("", isOn: Binding(
                get: { existing.enabled },
                set: { flag in Task { await toggleServer(existing, enabled: flag) } }
              ))
              .labelsHidden()
              .toggleStyle(.switch)
              .controlSize(.small)
              .disabled(busyID == existing.id)

              DCOutlineButton(title: prefs.text("Delete", zh: "删除"), icon: "trash", destructive: true) {
                deletingServer = existing
              }
            }
          }
        }

        if isPlugin {
          DCSectionCard {
            Text(verbatim: prefs.text(
              "This MCP server is provided by a plugin and is read-only here.",
              zh: "该 MCP 服务由插件注册提供，此处仅可查看状态。"
            ))
            .font(.callout)
            .foregroundStyle(ChatPalette.secondaryText)
          }
        } else {
          DCSectionCard(
            prefs.text("Server Configuration", zh: "服务配置"),
            subtitle: existing != nil
              ? prefs.text("Enter updated command/URL to overwrite this server. Saved secrets are never echoed back.", zh: "保存后将更新此服务的配置；已保存的密钥与环境变量值不会明文回显。")
              : nil
          ) {
            VStack(alignment: .leading, spacing: 12) {
              HStack(spacing: 12) {
                DCField(
                  label: prefs.text("Server ID", zh: "服务标识 (ID)"),
                  placeholder: "e.g. filesystem / context7",
                  text: $serverID,
                  monospaced: true,
                  disabled: existing != nil
                )
                VStack(alignment: .leading, spacing: 5) {
                  Text(verbatim: prefs.text("Transport", zh: "传输方式"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChatPalette.text)
                  Picker("", selection: $transport) {
                    Text("stdio").tag(ChatMCPServer.Transport.stdio)
                    Text("HTTP").tag(ChatMCPServer.Transport.http)
                    Text("SSE").tag(ChatMCPServer.Transport.sse)
                  }
                  .pickerStyle(.segmented)
                  .labelsHidden()
                  .frame(height: 34)
                }
                .frame(width: 200)
              }

              if transport == .stdio {
                DCField(
                  label: prefs.text("Command", zh: "启动命令"),
                  placeholder: "npx / uvx / node / python3",
                  text: $command,
                  monospaced: true
                )
                DCField(
                  label: prefs.text("Arguments", zh: "命令参数"),
                  placeholder: "-y @modelcontextprotocol/server-filesystem ~/Documents",
                  text: $argsText,
                  monospaced: true
                )
                DCField(
                  label: prefs.text("Working Directory (optional)", zh: "工作目录（可选）"),
                  placeholder: "~/Projects",
                  text: $cwdText,
                  monospaced: true
                )
                VStack(alignment: .leading, spacing: 5) {
                  Text(verbatim: prefs.text("Environment Variables (KEY=VALUE per line)", zh: "环境变量（每行 KEY=VALUE，可选）"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChatPalette.text)
                  TextEditor(text: $envText)
                    .font(.system(size: 12, design: .monospaced))
                    .frame(height: 76)
                    .padding(6)
                    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .overlay {
                      RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                    }
                }
              } else {
                DCField(
                  label: prefs.text("Endpoint URL", zh: "服务地址 (URL)"),
                  placeholder: "https://mcp.example.com/mcp",
                  text: $urlText,
                  monospaced: true
                )
                DCSecureField(
                  label: prefs.text("Bearer Token (optional)", zh: "Bearer Token（可选）"),
                  placeholder: "tok_…",
                  text: $bearerToken
                )
                VStack(alignment: .leading, spacing: 5) {
                  Text(verbatim: prefs.text("Custom Headers (Header: Value per line)", zh: "自定义请求头（每行 Header: Value，可选）"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChatPalette.text)
                  TextEditor(text: $headersText)
                    .font(.system(size: 12, design: .monospaced))
                    .frame(height: 68)
                    .padding(6)
                    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .overlay {
                      RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                    }
                }
              }

              Toggle(prefs.text("Enable this MCP server", zh: "启用该 MCP 服务"), isOn: $serverEnabled)
                .font(.system(size: 12.5))

              if let formError {
                Label(formError, systemImage: "exclamationmark.triangle.fill")
                  .font(.caption)
                  .foregroundStyle(ChatPalette.danger)
              }
              if let banner {
                Label(banner, systemImage: "checkmark.circle.fill")
                  .font(.caption)
                  .foregroundStyle(ChatPalette.success)
              }

              HStack {
                Spacer()
                DCPrimaryButton(
                  title: prefs.text("Save MCP Server", zh: "保存 MCP 服务"),
                  icon: "checkmark",
                  loading: saving,
                  disabled: serverID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || (transport == .stdio
                      ? command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                      : urlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                ) {
                  Task { await saveServer() }
                }
              }
            }
          }
        }
      }
      .padding(20)
    }
  }

  // MARK: - Actions

  private func loadServers() async {
    guard store.ready else { state = .loading; return }
    state = .loading
    do {
      let items = try await store.host.mcpServers()
      state = .loaded(items)
      if selection == nil, let first = items.first {
        selectServer(first)
      }
    } catch {
      state = .failed
    }
  }

  private func selectServer(_ server: ChatMCPServer) {
    selection = .server(server.id)
    serverID = server.id
    transport = server.transport
    command = ""
    argsText = ""
    cwdText = ""
    envText = ""
    urlText = ""
    headersText = ""
    bearerToken = ""
    serverEnabled = server.enabled
    formError = nil
    banner = nil
  }

  private func beginNewServer() {
    selection = .newServer
    serverID = ""
    transport = .stdio
    command = ""
    argsText = ""
    cwdText = ""
    envText = ""
    urlText = ""
    headersText = ""
    bearerToken = ""
    serverEnabled = true
    formError = nil
    banner = nil
  }

  private func applyTemplate(_ template: MCPQuickTemplate) {
    selection = .newServer
    serverID = template.id
    transport = template.transport
    command = template.command
    argsText = template.args
    cwdText = ""
    envText = template.envHint
    urlText = template.url
    headersText = ""
    bearerToken = ""
    serverEnabled = true
    formError = nil
    banner = nil
  }

  private func saveServer() async {
    saving = true
    formError = nil
    banner = nil
    defer { saving = false }
    let parsedArgs = argsText.split(whereSeparator: \.isWhitespace).map(String.init)
    var envMap: [String: String] = [:]
    for raw in envText.components(separatedBy: .newlines) {
      let line = raw.trimmingCharacters(in: .whitespaces)
      guard !line.isEmpty, let eq = line.firstIndex(of: "=") else { continue }
      let key = String(line[..<eq]).trimmingCharacters(in: .whitespaces)
      let val = String(line[line.index(after: eq)...])
      if !key.isEmpty { envMap[key] = val }
    }
    var headerMap: [String: String] = [:]
    for raw in headersText.components(separatedBy: .newlines) {
      let line = raw.trimmingCharacters(in: .whitespaces)
      guard !line.isEmpty, let sep = line.firstIndex(of: ":") else { continue }
      let key = String(line[..<sep]).trimmingCharacters(in: .whitespaces)
      let val = String(line[line.index(after: sep)...]).trimmingCharacters(in: .whitespaces)
      if !key.isEmpty { headerMap[key] = val }
    }
    let draft = ChatMCPServerDraft(
      id: serverID.trimmingCharacters(in: .whitespacesAndNewlines),
      transport: transport,
      command: transport == .stdio ? command.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
      args: transport == .stdio ? parsedArgs : nil,
      env: transport == .stdio && !envMap.isEmpty ? envMap : nil,
      cwd: transport == .stdio && !cwdText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? cwdText : nil,
      url: transport != .stdio ? urlText.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
      headers: transport != .stdio && !headerMap.isEmpty ? headerMap : nil,
      bearerToken: transport != .stdio && !bearerToken.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? bearerToken : nil,
      enabled: serverEnabled
    )
    do {
      let saved = try await store.saveMcpServer(draft)
      refreshToken += 1
      selection = .server(saved.id)
      banner = prefs.text("MCP server saved.", zh: "MCP 服务已保存。")
    } catch {
      formError = ChatStore.describe(error)
    }
  }

  private func toggleServer(_ server: ChatMCPServer, enabled: Bool) async {
    busyID = server.id
    formError = nil
    defer { busyID = nil }
    do {
      _ = try await store.setMcpServerEnabled(id: server.id, enabled: enabled)
      refreshToken += 1
    } catch {
      formError = ChatStore.describe(error)
    }
  }

  private func deleteServer(_ server: ChatMCPServer) async {
    busyID = server.id
    formError = nil
    defer { busyID = nil }
    do {
      try await store.deleteMcpServer(id: server.id)
      selection = nil
      refreshToken += 1
    } catch {
      formError = ChatStore.describe(error)
    }
  }
}
