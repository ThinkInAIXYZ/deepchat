import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

enum PluginsHubTab: String, CaseIterable, Identifiable, Sendable {
  case plugins
  case skills
  case mcp

  var id: String { rawValue }
}

/// Main-window Plugins Hub matching Electron `PluginsHubPage.vue`:
/// Hosts Plugins Catalog, Skills Library, and MCP Servers directly inside the main workspace
/// (rather than buried inside Settings), keeping the conversation sidebar always accessible.
struct PluginsHubView: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @Binding var activeTab: PluginsHubTab
  var leadingInset: CGFloat = 0
  var onOpenACPSettings: () -> Void
  var onReturnToChat: () -> Void

  private var scopeBannerText: String? {
    switch activeTab {
    case .plugins:
      return prefs.text(
        "Manage built-in capabilities, runtime extensions, skills, and MCP integrations across DeepChat.",
        zh: "统一管理内置能力、技能库与 MCP 工具服务，所有扩展能力在主窗口即可直接配置。"
      )
    case .skills:
      return nil
    case .mcp:
      let agentName = store.selectedAgent?.displayName ?? "DeepChat"
      return prefs.text(
        "Enabled MCP servers provide external tools and prompts for \(agentName) and compatible agents.",
        zh: "已启用的 MCP 服务将为「\(agentName)」及其他 DeepChat 智能体提供扩展工具能力。"
      )
    }
  }

  var body: some View {
    VStack(spacing: 0) {
      headerBar
      if let scopeBannerText {
        HStack(spacing: 8) {
          Text(verbatim: scopeBannerText)
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(2)
          Spacer(minLength: 0)
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 7)
        .background(ChatPalette.sidebarSurface.opacity(0.45))
      }
      Divider().opacity(0.6)

      Group {
        switch activeTab {
        case .plugins:
          PluginsCatalogPane(
            store: store,
            prefs: prefs,
            onSwitchTab: { activeTab = $0 },
            onOpenACPSettings: onOpenACPSettings
          )
        case .skills:
          SkillsSettingsPane(prefs: prefs)
        case .mcp:
          MCPSettingsPane(store: store, prefs: prefs)
        }
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
    .background(ChatPalette.canvas)
  }

  private var headerBar: some View {
    HStack(spacing: 10) {
      HStack(spacing: 2) {
        hubTab(.plugins, icon: "puzzlepiece.extension", title: prefs.text("Plugins", zh: "插件"))
        hubTab(.skills, icon: "wand.and.stars", title: prefs.text("Skills", zh: "技能"))
        hubTab(.mcp, icon: "server.rack", title: "MCP")
      }
      .padding(3)
      .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))

      Spacer(minLength: 8)

      Button(action: onReturnToChat) {
        HStack(spacing: 5) {
          Image(systemName: "bubble.left.and.bubble.right")
            .font(.system(size: 11.5, weight: .medium))
          Text(verbatim: prefs.text("Back to Chat", zh: "返回对话"))
            .font(.system(size: 12, weight: .medium))
        }
        .foregroundStyle(ChatPalette.secondaryText)
        .padding(.horizontal, 10)
        .frame(height: 28)
        .background(ChatPalette.mutedSurface.opacity(0.8), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 7, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75)
        }
      }
      .buttonStyle(.plain)
      .help(prefs.text("Return to active conversation", zh: "返回对话页面"))
    }
    .padding(.leading, 16 + leadingInset)
    .padding(.trailing, 16)
    .frame(height: ChatMetrics.headerHeight)
    .background(WindowDragArea())
  }

  private func hubTab(_ tab: PluginsHubTab, icon: String, title: String) -> some View {
    let selected = activeTab == tab
    return Button {
      activeTab = tab
    } label: {
      HStack(spacing: 6) {
        Image(systemName: icon)
          .font(.system(size: 12, weight: .medium))
        Text(verbatim: title)
          .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
          .lineLimit(1)
      }
      .foregroundStyle(selected ? ChatPalette.text : ChatPalette.secondaryText)
      .padding(.horizontal, 11)
      .frame(height: 28)
      .background(selected ? ChatPalette.elevatedSurface : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
      .overlay {
        if selected {
          RoundedRectangle(cornerRadius: 6, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder.opacity(0.85), lineWidth: 0.75)
        }
      }
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }
}

private struct PluginsCatalogPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var skillLibrary = SkillLibraryStore.shared
  @ObservedObject private var acpRegistry = ACPRegistryStore.shared
  let onSwitchTab: (PluginsHubTab) -> Void
  let onOpenACPSettings: () -> Void

  @State private var mcpServers: [ChatMCPServer] = []
  @State private var localPluginNames: [String] = []
  @State private var loading = false

  private struct CatalogItem: Identifiable {
    let id: String
    let icon: String
    let iconTint: Color
    let title: String
    let description: String
    let typeBadge: String
    let statusBadge: String
    let isActive: Bool
    let actionLabel: String
    let action: () -> Void
  }

  private var enabledMCPCount: Int {
    mcpServers.filter(\.enabled).count
  }

  private var installedACPCount: Int {
    acpRegistry.installedRegistryAgents.count + acpRegistry.manualAgents.count
  }

  private var items: [CatalogItem] {
    [
      .init(
        id: "hub-skills",
        icon: "wand.and.stars",
        iconTint: Color.accentColor,
        title: prefs.text("Skills Library", zh: "技能库（Skills）"),
        description: prefs.text(
          "Reusable Markdown instructions invoked with /skill or @ mentions in any conversation.",
          zh: "管理可复用的 Markdown 技能提示词，可在对话输入框中通过 / 或 @ 快速调用。"
        ),
        typeBadge: prefs.text("Built-in", zh: "内置能力"),
        statusBadge: prefs.text("\(skillLibrary.skills.count) installed", zh: "已安装 \(skillLibrary.skills.count) 个"),
        isActive: !skillLibrary.skills.isEmpty,
        actionLabel: prefs.text("Manage", zh: "管理"),
        action: { onSwitchTab(.skills) }
      ),
      .init(
        id: "hub-mcp",
        icon: "server.rack",
        iconTint: .blue,
        title: prefs.text("MCP Servers", zh: "MCP 工具服务"),
        description: prefs.text(
          "Connect Model Context Protocol tools via stdio, HTTP, or SSE through the local Dim host.",
          zh: "通过本地 Dim 引擎挂载 stdio / HTTP / SSE 协议的 MCP 工具服务与提示词模板。"
        ),
        typeBadge: prefs.text("Protocol", zh: "扩展协议"),
        statusBadge: prefs.text("\(enabledMCPCount)/\(mcpServers.count) enabled", zh: "已启用 \(enabledMCPCount)/\(mcpServers.count)"),
        isActive: enabledMCPCount > 0,
        actionLabel: prefs.text("Manage", zh: "管理"),
        action: { onSwitchTab(.mcp) }
      ),
      .init(
        id: "hub-acp",
        icon: "bolt.horizontal.circle",
        iconTint: .purple,
        title: prefs.text("ACP Local Agents", zh: "ACP 本地智能体"),
        description: prefs.text(
          "Install and manage 47+ Agent Client Protocol coding agents (Claude Code, Codex, Gemini CLI, Kimi, etc.).",
          zh: "支持官方 47+ ACP 智能体商店一键安装（Claude Code、Codex、Gemini CLI、Kimi 等）及自定义命令行接入。"
        ),
        typeBadge: prefs.text("Registry", zh: "官方商店"),
        statusBadge: prefs.text("\(installedACPCount) installed", zh: "已安装 \(installedACPCount) 个"),
        isActive: installedACPCount > 0,
        actionLabel: prefs.text("Configure", zh: "配置"),
        action: onOpenACPSettings
      ),
      .init(
        id: "hub-terminal",
        icon: "terminal",
        iconTint: .green,
        title: prefs.text("Native Workspace Terminal", zh: "原生工作区终端"),
        description: prefs.text(
          "Full interactive macOS PTY shell powered by SwiftTerm, automatically synced to your conversation workspace.",
          zh: "基于 SwiftTerm 原生 PTY 的交互式终端，自动同步当前会话的工作区目录与深浅色主题。"
        ),
        typeBadge: prefs.text("Built-in", zh: "内置能力"),
        statusBadge: prefs.text("Available", zh: "可用"),
        isActive: true,
        actionLabel: prefs.text("Ready", zh: "已就绪"),
        action: {}
      ),
      .init(
        id: "hub-quicklook",
        icon: "eye",
        iconTint: .orange,
        title: prefs.text("Quick Look & Code Preview", zh: "Quick Look 与代码预览"),
        description: prefs.text(
          "Inspect workspace files, syntax-highlighted source code, and isolated HTML/SVG/Mermaid artifacts natively.",
          zh: "原生支持 macOS 快速查看、语法高亮文件浏览及沙箱隔离的 HTML/SVG/Mermaid 交互预览。"
        ),
        typeBadge: prefs.text("Built-in", zh: "内置能力"),
        statusBadge: prefs.text("Available", zh: "可用"),
        isActive: true,
        actionLabel: prefs.text("Ready", zh: "已就绪"),
        action: {}
      ),
    ]
  }

  private var pluginsDirectoryURL: URL? {
    try? LocalHost.profileURL().appendingPathComponent("plugins", isDirectory: true)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 22) {
        HStack(alignment: .top, spacing: 12) {
          VStack(alignment: .leading, spacing: 4) {
            Text(verbatim: prefs.text("Plugins & Capabilities", zh: "插件与扩展能力"))
              .font(.system(size: 20, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
            Text(verbatim: prefs.text(
              "Discover and manage built-in macOS capabilities, Skills, MCP servers, and local extensions.",
              zh: "集中管理内置能力、技能库、MCP 服务与本地插件目录。"
            ))
            .font(.system(size: 12.5))
            .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          DCOutlineButton(
            title: prefs.text("Plugins Folder", zh: "打开插件目录"),
            icon: "folder"
          ) {
            revealPluginsDirectory()
          }
          Button {
            Task { await refresh() }
          } label: {
            Image(systemName: "arrow.clockwise")
              .font(.system(size: 12.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(width: 30, height: 30)
              .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
              .overlay {
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                  .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
              }
          }
          .buttonStyle(.plain)
          .disabled(loading)
          .help(prefs.text("Refresh", zh: "刷新"))
        }

        VStack(alignment: .leading, spacing: 10) {
          Text(verbatim: prefs.text("Available Capabilities", zh: "可用能力与扩展"))
            .font(.system(size: 12.5, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
          Divider().opacity(0.6)

          LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 340, maximum: 560), spacing: 14)],
            alignment: .leading,
            spacing: 12
          ) {
            ForEach(items) { item in
              catalogCard(item)
            }
          }
        }

        if !localPluginNames.isEmpty {
          VStack(alignment: .leading, spacing: 10) {
            Text(verbatim: prefs.text("Installed Local Plugins (\(localPluginNames.count))", zh: "本地插件目录 (\(localPluginNames.count))"))
              .font(.system(size: 12.5, weight: .semibold))
              .foregroundStyle(ChatPalette.secondaryText)
            Divider().opacity(0.6)
            DCSectionCard {
              VStack(alignment: .leading, spacing: 8) {
                ForEach(localPluginNames, id: \.self) { name in
                  HStack(spacing: 10) {
                    Image(systemName: "puzzlepiece.extension.fill")
                      .font(.system(size: 13))
                      .foregroundStyle(Color.accentColor)
                    Text(verbatim: name)
                      .font(.system(size: 13, weight: .medium))
                    Spacer()
                    DCCapsuleBadge(text: prefs.text("Local", zh: "本地"))
                  }
                  if name != localPluginNames.last {
                    Divider().opacity(0.45)
                  }
                }
              }
            }
          }
        }
      }
      .frame(maxWidth: 960, alignment: .leading)
      .padding(.horizontal, 28)
      .padding(.vertical, 24)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .task {
      await refresh()
    }
  }

  private func catalogCard(_ item: CatalogItem) -> some View {
    HStack(spacing: 12) {
      ZStack {
        RoundedRectangle(cornerRadius: 10, style: .continuous)
          .fill(ChatPalette.mutedSurface)
        Image(systemName: item.icon)
          .font(.system(size: 17, weight: .medium))
          .foregroundStyle(item.iconTint)
      }
      .frame(width: 40, height: 40)
      .overlay {
        RoundedRectangle(cornerRadius: 10, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder.opacity(0.75), lineWidth: 0.75)
      }

      VStack(alignment: .leading, spacing: 3) {
        HStack(spacing: 6) {
          Text(verbatim: item.title)
            .font(.system(size: 13.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          DCCapsuleBadge(text: item.typeBadge)
          DCCapsuleBadge(
            text: item.statusBadge,
            tint: item.isActive ? ChatPalette.success : ChatPalette.secondaryText,
            bg: item.isActive ? ChatPalette.success.opacity(0.12) : ChatPalette.mutedSurface
          )
        }
        Text(verbatim: item.description)
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(2)
          .fixedSize(horizontal: false, vertical: true)
      }
      .frame(maxWidth: .infinity, alignment: .leading)

      if item.id.hasPrefix("hub-skills") || item.id.hasPrefix("hub-mcp") || item.id.hasPrefix("hub-acp") {
        DCOutlineButton(title: item.actionLabel, action: item.action)
      }
    }
    .padding(13)
    .background(ChatPalette.elevatedSurface, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 11, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
    }
  }

  private func refresh() async {
    loading = true
    defer { loading = false }
    skillLibrary.reload()
    if store.ready, let servers = try? await store.host.mcpServers() {
      mcpServers = servers
    }
    if let dir = pluginsDirectoryURL,
      let entries = try? FileManager.default.contentsOfDirectory(
        at: dir,
        includingPropertiesForKeys: nil,
        options: [.skipsHiddenFiles]
      )
    {
      localPluginNames = entries.map(\.lastPathComponent).sorted()
    } else {
      localPluginNames = []
    }
  }

  private func revealPluginsDirectory() {
    guard let dir = pluginsDirectoryURL else { return }
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    NSWorkspace.shared.activateFileViewerSelecting([dir])
  }
}
