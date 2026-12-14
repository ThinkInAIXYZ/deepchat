import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI
import UniformTypeIdentifiers

/// Full Electron-parity Settings workspace shell (`src/renderer/settings/App.vue`):
/// Works seamlessly both in-window (with `← Return to Chat`, traffic-light safe inset, and rounded inset card)
/// and inside the macOS `Settings` scene fallback.
struct SettingsWindowView: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject var router: SettingsRouter
  var onReturnToChat: (() -> Void)? = nil
  var topSafeInset: CGFloat = 0

  @State private var searchQuery = ""

  private struct NavItem: Identifiable {
    let pane: SettingsRouter.Pane
    let icon: String
    let en: String
    let zh: String
    let keywords: String
    var id: SettingsRouter.Pane { pane }
  }

  private struct NavGroup: Identifiable {
    let id: String
    let en: String
    let zh: String
    let items: [NavItem]
  }

  private var groups: [NavGroup] {
    let all: [NavGroup] = [
      .init(id: "overview", en: "Control Center", zh: "控制中心", items: [
        .init(pane: .overview, icon: "gauge.with.dots.needle.33percent", en: "Overview", zh: "概览", keywords: "overview home status dashboard quickstart 概览 控制中心 首页 用量"),
      ]),
      .init(id: "setup", en: "Setup", zh: "基础设置", items: [
        .init(pane: .general, icon: "slider.horizontal.3", en: "General", zh: "通用", keywords: "general language send shortcut proxy shell upload login autoscroll cot logging debug 通用 语言 发送 代理 终端 上传 开机启动 自动滚动 思维链 日志"),
        .init(pane: .appearance, icon: "paintbrush", en: "Display", zh: "外观与显示", keywords: "display appearance theme dark light glass font family size code protection 外观 显示 主题 深色 浅色 字体 字号 防录屏 液态玻璃"),
        .init(pane: .workspaces, icon: "folder", en: "Workspaces", zh: "工作区环境", keywords: "workspace environment folder directory default archive missing 工作区 环境 目录 文件夹"),
      ]),
      .init(id: "models", en: "Models & Agents", zh: "模型与智能体", items: [
        .init(pane: .providers, icon: "cpu", en: "Model Providers", zh: "模型服务商", keywords: "provider model openai anthropic claude deepseek openrouter gemini ollama minimax api key 模型 服务商"),
        .init(pane: .agents, icon: "sparkles", en: "Agents", zh: "智能体", keywords: "agent system prompt instructions 智能体 提示词"),
        .init(pane: .acp, icon: "bolt.horizontal.circle", en: "ACP Agents", zh: "ACP 智能体", keywords: "acp agent client protocol claude codex gemini kimi cursor opencode goose registry 商店 协议"),
      ]),
      .init(id: "tools", en: "Tools & Automation", zh: "工具与自动化", items: [
        .init(pane: .toolchains, icon: "hammer", en: "Toolchains", zh: "运行时与工具链", keywords: "toolchain runtime node npx uv uvx python git shell binary 运行时 工具链 环境"),
        .init(pane: .notificationsHooks, icon: "bell.badge", en: "Notifications & Hooks", zh: "通知与 Hook", keywords: "notification hook webhook command script alert 通知 钩子 命令 回调"),
        .init(pane: .scheduledTasks, icon: "calendar.badge.clock", en: "Scheduled Tasks", zh: "定时任务", keywords: "schedule scheduled cron timer reminder automation 定时 计划 提醒 任务 调度"),
      ]),
      .init(id: "knowledge", en: "Knowledge & Memory", zh: "知识与记忆", items: [
        .init(pane: .prompts, icon: "text.book.closed", en: "Prompts", zh: "提示词", keywords: "prompt system template slash preset 提示词 系统提示词 模板"),
        .init(pane: .memory, icon: "brain", en: "Memory", zh: "记忆", keywords: "memory memories directive recall audit persona 记忆 长期记忆 指令 召回"),
      ]),
      .init(id: "system", en: "System", zh: "系统", items: [
        .init(pane: .data, icon: "externaldrive", en: "Data & Privacy", zh: "数据与隐私", keywords: "data backup sync export import transcript storage reset privacy database 数据 备份 导入 导出 记录 存储 隐私 重置"),
        .init(pane: .shortcuts, icon: "command", en: "Keyboard Shortcuts", zh: "快捷键", keywords: "shortcut hotkey keybinding 快捷键"),
        .init(pane: .about, icon: "info.circle", en: "About DeepChat", zh: "关于 DeepChat", keywords: "about version architecture host diagnostics 关于 版本 诊断"),
      ]),
    ]
    let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !q.isEmpty else { return all }
    return all.compactMap { group in
      let filtered = group.items.filter {
        $0.en.localizedStandardContains(q) || $0.zh.localizedStandardContains(q) || $0.keywords.localizedStandardContains(q)
      }
      return filtered.isEmpty ? nil : NavGroup(id: group.id, en: group.en, zh: group.zh, items: filtered)
    }
  }

  var body: some View {
    let panelShape = RoundedRectangle(cornerRadius: 12, style: .continuous)
    HStack(spacing: 0) {
      settingsSidebar
        .frame(width: 224)

      detailPane
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
        .clipShape(panelShape)
        .overlay {
          panelShape
            .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
            .allowsHitTesting(false)
        }
        .shadow(color: ChatPalette.subtleShadow, radius: 3, y: 1)
        .padding(.top, onReturnToChat != nil ? 6 : 8)
        .padding(.trailing, 6)
        .padding(.bottom, 6)
    }
    .background(ChatPalette.sidebarSurface)
    .frame(
      minWidth: onReturnToChat == nil ? 860 : nil,
      idealWidth: onReturnToChat == nil ? 980 : nil,
      minHeight: onReturnToChat == nil ? 580 : nil,
      idealHeight: onReturnToChat == nil ? 680 : nil
    )
    .preferredColorScheme(prefs.appearance.colorScheme)
    .chatAllowsGlass(prefs.useLiquidGlass)
  }

  private var settingsSidebar: some View {
    VStack(alignment: .leading, spacing: 0) {
      if topSafeInset > 0 {
        Color.clear
          .frame(height: topSafeInset)
          .background(WindowDragArea())
      }

      VStack(alignment: .leading, spacing: 8) {
        if let onReturnToChat {
          SettingsReturnButton(
            title: prefs.text("Return to Chat", zh: "返回对话"),
            action: onReturnToChat
          )
        }
        DCSearchField(
          placeholder: prefs.text("Search settings…", zh: "搜索设置…"),
          text: $searchQuery
        )
      }
      .padding(.horizontal, 12)
      .padding(.top, topSafeInset > 0 ? 4 : 14)
      .padding(.bottom, 10)

      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          ForEach(groups) { group in
            VStack(alignment: .leading, spacing: 3) {
              Text(verbatim: prefs.text(group.en, zh: group.zh))
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(ChatPalette.tertiaryText)
                .padding(.horizontal, 10)
                .padding(.bottom, 2)

              ForEach(group.items) { item in
                SettingsNavButton(
                  icon: item.icon,
                  title: prefs.text(item.en, zh: item.zh),
                  selected: router.selectedPane == item.pane
                ) {
                  router.selectedPane = item.pane
                }
              }
            }
          }
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 16)
      }
    }
  }

  @ViewBuilder private var detailPane: some View {
    switch router.selectedPane {
    case .overview: SettingsOverviewPane(store: store, prefs: prefs, router: router)
    case .general: GeneralSettingsPane(prefs: prefs)
    case .appearance: AppearanceSettingsPane(prefs: prefs)
    case .workspaces: WorkspacesSettingsPane(store: store, prefs: prefs)
    case .providers: ProvidersSettingsPane(store: store, prefs: prefs)
    case .agents: AgentsSettingsPane(store: store, prefs: prefs)
    case .acp:
      ACPSettingsPane(store: store, prefs: prefs) { agent in
        store.acp.selectSender(agent)
        store.acp.selectedID = nil
        store.selectedSessionID = nil
        router.close()
      }
    case .toolchains: ToolchainsSettingsPane(prefs: prefs)
    case .notificationsHooks: NotificationsHooksSettingsPane(prefs: prefs)
    case .scheduledTasks:
      ScheduledTasksSettingsPane(store: store, prefs: prefs) { sessionID in
        router.close()
        router.closePluginsHub()
        store.acp.selectedID = nil
        store.selectedSessionID = sessionID
      }
    case .prompts: PromptSettingsPane(prefs: prefs)
    case .memory: MemorySettingsPane(store: store, prefs: prefs)
    case .data: DataSettingsPane(store: store, prefs: prefs)
    case .shortcuts: ShortcutsSettingsPane(prefs: prefs)
    case .about: AboutSettingsPane(store: store, prefs: prefs)
    }
  }
}

private struct SettingsReturnButton: View {
  let title: String
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      HStack(spacing: 7) {
        Image(systemName: "arrow.left")
          .font(.system(size: 12, weight: .semibold))
        Text(verbatim: title)
          .font(.system(size: 13, weight: .medium))
        Spacer()
      }
      .foregroundStyle(hovering ? ChatPalette.text : ChatPalette.secondaryText)
      .padding(.horizontal, 9)
      .frame(height: 32)
      .background(hovering ? ChatPalette.hoverFill : .clear, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
      .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
    }
    .buttonStyle(.plain)
    .onHover { hovering = $0 }
    .keyboardShortcut(.escape, modifiers: [])
  }
}

private struct SettingsNavButton: View {
  let icon: String
  let title: String
  let selected: Bool
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      HStack(spacing: 8) {
        Image(systemName: icon)
          .font(.system(size: 13, weight: .medium))
          .foregroundStyle(selected ? ChatPalette.text : ChatPalette.secondaryText)
          .frame(width: 18)
        Text(verbatim: title)
          .font(.system(size: 13, weight: selected ? .medium : .regular))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
        Spacer(minLength: 0)
      }
      .padding(.horizontal, 10)
      .frame(height: 32)
      .background(
        selected ? ChatPalette.canvas : (hovering ? ChatPalette.hoverFill : .clear),
        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
      )
      .overlay {
        if selected {
          RoundedRectangle(cornerRadius: 7, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder, lineWidth: 0.75)
        }
      }
      .shadow(color: selected ? ChatPalette.subtleShadow : .clear, radius: 2, y: 1)
      .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
    }
    .buttonStyle(.plain)
    .onHover { hovering = $0 }
  }
}

// MARK: - Shared Settings Headers (compatible with sub-panes)

struct SettingsPageHeader: View {
  let title: String
  let subtitle: String

  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      Text(verbatim: title)
        .font(.system(size: 20, weight: .semibold))
        .foregroundStyle(ChatPalette.text)
      Text(verbatim: subtitle)
        .font(.system(size: 12.5))
        .foregroundStyle(ChatPalette.secondaryText)
    }
    .padding(.bottom, 4)
  }
}

struct SettingsCard<Content: View>: View {
  let title: String?
  let content: Content

  init(_ title: String? = nil, @ViewBuilder content: () -> Content) {
    self.title = title
    self.content = content()
  }

  var body: some View {
    DCSectionCard(title) { content }
  }
}

// MARK: - Overview (Electron SettingsOverview.vue parity)

private struct SettingsOverviewPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject var router: SettingsRouter
  @ObservedObject private var skillLibrary = SkillLibraryStore.shared
  @ObservedObject private var acpRegistry = ACPRegistryStore.shared
  @State private var mcpCount = 0
  @State private var importingElectron = false
  @State private var importSummaryText: String?
  @State private var importErrorText: String?

  private var defaultElectronDir: URL {
    FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent("Library/Application Support/DeepChat", isDirectory: true)
  }

  private var hasDefaultElectronProfile: Bool {
    FileManager.default.fileExists(
      atPath: defaultElectronDir.appendingPathComponent("app_db/agent.db").path
    )
  }

  private var enabledProviderCount: Int {
    if !store.providerCatalog.isEmpty {
      return store.providerCatalog.filter(\.enabled).count
    }
    return Set(store.providers.map(\.id)).count
  }

  private var enabledModelCount: Int {
    store.providers.count
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 20) {
        SettingsPageHeader(
          title: prefs.text("Settings Overview", zh: "设置概览"),
          subtitle: prefs.text(
            "Inspect runtime health, configured providers, agents, MCP tools, and quick setup tasks.",
            zh: "查看本地宿主状态、已启用模型服务商、智能体、MCP 服务以及快速上手清单。"
          )
        )

        // Status Metric Cards
        LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)], spacing: 12) {
          metricCard(
            title: prefs.text("Model Providers", zh: "模型服务商"),
            value: prefs.text("\(enabledProviderCount) active", zh: "\(enabledProviderCount) 个已启用"),
            detail: prefs.text("\(enabledModelCount) selectable models", zh: "\(enabledModelCount) 个可选模型"),
            icon: "cpu",
            accent: enabledModelCount > 0 ? ChatPalette.success : ChatPalette.warning
          ) {
            router.selectedPane = .providers
          }

          let acpCount = ACPRegistryStore.shared.installedRegistryAgents.count + ACPRegistryStore.shared.manualAgents.count
          metricCard(
            title: prefs.text("Agents & ACP", zh: "智能体与 ACP"),
            value: prefs.text("\(store.agents.filter(\.isEnabled).count) agents", zh: "\(store.agents.filter(\.isEnabled).count) 个智能体"),
            detail: prefs.text("\(acpCount) ACP agents installed", zh: "\(acpCount) 个已安装 ACP"),
            icon: "sparkles",
            accent: Color.accentColor
          ) {
            router.selectedPane = .acp
          }

          metricCard(
            title: prefs.text("Plugins, Skills & MCP", zh: "插件、技能与 MCP"),
            value: prefs.text("\(mcpCount) MCP · \(skillLibrary.skills.count) skills", zh: "\(mcpCount) MCP · \(skillLibrary.skills.count) 技能"),
            detail: store.ready ? prefs.text("Manage in Plugins Hub →", zh: "在主页插件中心管理 →") : prefs.text("Host offline", zh: "本地宿主未连接"),
            icon: "puzzlepiece.extension",
            accent: store.ready ? ChatPalette.success : ChatPalette.danger
          ) {
            router.openPluginsHub(.plugins)
          }
        }

        // Quick Start Checklist
        DCSectionCard(
          prefs.text("Quick Start", zh: "快速开始"),
          subtitle: prefs.text("Complete these steps to start chatting with your preferred models and tools.", zh: "按以下引导完成配置即可开始对话。")
        ) {
          VStack(spacing: 8) {
            quickTaskRow(
              done: store.ready,
              title: prefs.text("Connect DeepChat Native Host (dim)", zh: "连接本地 DeepChat 原生引擎 (dim)"),
              detail: store.ready
                ? prefs.text("Connected and healthy.", zh: "已连接并运行正常。")
                : (store.error ?? prefs.text("Click to inspect host status or reconnect.", zh: "当前未连接，点击重试连接。")),
              actionLabel: store.ready ? prefs.text("Inspect", zh: "查看") : prefs.text("Reconnect", zh: "重试连接")
            ) {
              if store.ready { router.selectedPane = .about }
              else { Task { await store.reconnect() } }
            }

            Divider().opacity(0.45)

            quickTaskRow(
              done: enabledModelCount > 0,
              title: prefs.text("Enable a Model Provider & Models", zh: "启用至少一个模型服务商并勾选模型"),
              detail: enabledModelCount > 0
                ? prefs.text("\(enabledModelCount) models ready to select in the composer.", zh: "已有 \(enabledModelCount) 个模型可在输入框中直接选择。")
                : prefs.text("Pick OpenAI, Anthropic, DeepSeek, Gemini, or local Ollama.", zh: "支持 OpenAI、Anthropic、DeepSeek、Gemini 或本地 Ollama 等 120+ 服务商。"),
              actionLabel: prefs.text("Configure →", zh: "去配置 →")
            ) {
              router.selectedPane = .providers
            }

            Divider().opacity(0.45)

            quickTaskRow(
              done: mcpCount > 0 || !skillLibrary.skills.isEmpty,
              title: prefs.text("Configure Plugins, Skills & MCP", zh: "配置插件、技能库与 MCP"),
              detail: prefs.text("Open the main-window Plugins Hub to manage reusable skills and MCP tool servers.", zh: "在主窗口左侧「插件」中心统一管理技能模板、内置能力与 MCP 工具服务。"),
              actionLabel: prefs.text("Open Hub →", zh: "打开插件中心 →")
            ) {
              router.openPluginsHub(.plugins)
            }
          }
        }

        // Electron DeepChat One-Click Data Import Card
        DCSectionCard(
          prefs.text("Import from Electron DeepChat", zh: "从 Electron DeepChat 导入本地数据"),
          subtitle: prefs.text(
            "Read-only migration of providers, enabled models, MCP servers, custom agents, workspaces, skills, and recent conversations. Original Electron data is never modified.",
            zh: "以只读方式将本机 Electron 版模型服务商、已启用模型、MCP 服务、自定义智能体、工作区、技能与近期对话迁移到原生版，绝不修改原数据。"
          )
        ) {
          VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
              if hasDefaultElectronProfile {
                DCPrimaryButton(
                  title: prefs.text("Import Local DeepChat Data", zh: "一键导入本机 DeepChat 数据"),
                  icon: "square.and.arrow.down",
                  loading: importingElectron,
                  disabled: !store.ready || importingElectron
                ) {
                  Task { await runElectronImport(from: defaultElectronDir) }
                }
              }

              DCOutlineButton(
                title: prefs.text("Choose Data Folder…", zh: "选择数据目录…"),
                icon: "folder",
                disabled: !store.ready || importingElectron
              ) {
                chooseElectronFolderAndImport()
              }

              Spacer()
            }

            if let importSummaryText {
              Label(importSummaryText, systemImage: "checkmark.circle.fill")
                .font(.caption)
                .foregroundStyle(ChatPalette.success)
            }
            if let importErrorText {
              Label(importErrorText, systemImage: "exclamationmark.triangle.fill")
                .font(.caption)
                .foregroundStyle(ChatPalette.danger)
            }
          }
        }
      }
      .padding(24)
    }
    .task(id: store.ready) {
      guard store.ready else { return }
      _ = try? await store.loadProviderCatalog()
      if let servers = try? await store.host.mcpServers() {
        mcpCount = servers.count
      }
    }
  }

  private func chooseElectronFolderAndImport() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Select Electron DeepChat Data Folder", zh: "选择 Electron DeepChat 数据目录")
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.allowsMultipleSelection = false
    if hasDefaultElectronProfile {
      panel.directoryURL = defaultElectronDir
    }
    guard panel.runModal() == .OK, let url = panel.url else { return }
    Task { await runElectronImport(from: url) }
  }

  private func runElectronImport(from folder: URL) async {
    importingElectron = true
    importErrorText = nil
    importSummaryText = nil
    defer { importingElectron = false }
    do {
      let summary = try await store.importElectronData(sourceDir: folder)
      if let servers = try? await store.host.mcpServers() {
        mcpCount = servers.count
      }
      let r = summary.report
      importSummaryText = prefs.text(
        "Imported \(r.providersImported) providers, \(r.modelsImported) models, \(r.mcpImported) MCP servers, \(r.agentsImported) agents, \(r.sessionsImported) chats (\(r.messagesImported) messages), \(summary.workspacesRegistered) workspaces, and \(summary.skillsImported) skills.",
        zh: "已导入 \(r.providersImported) 个服务商、\(r.modelsImported) 个模型、\(r.mcpImported) 个 MCP、\(r.agentsImported) 个智能体、\(r.sessionsImported) 个对话（\(r.messagesImported) 条消息）、\(summary.workspacesRegistered) 个工作区与 \(summary.skillsImported) 个技能。"
      )
    } catch {
      importErrorText = ChatStore.describe(error)
    }
  }

  private func metricCard(
    title: String, value: String, detail: String, icon: String, accent: Color, action: @escaping () -> Void
  ) -> some View {
    Button(action: action) {
      VStack(alignment: .leading, spacing: 10) {
        HStack {
          Text(verbatim: title)
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
          Spacer()
          Image(systemName: icon)
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(accent)
        }
        Text(verbatim: value)
          .font(.system(size: 17, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        Text(verbatim: detail)
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.tertiaryText)
          .lineLimit(1)
      }
      .padding(14)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
      .overlay {
        RoundedRectangle(cornerRadius: 11, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
      }
      .contentShape(RoundedRectangle(cornerRadius: 11, style: .continuous))
    }
    .buttonStyle(.plain)
  }

  private func quickTaskRow(
    done: Bool, title: String, detail: String, actionLabel: String, action: @escaping () -> Void
  ) -> some View {
    HStack(spacing: 12) {
      Image(systemName: done ? "checkmark.circle.fill" : "circle")
        .font(.system(size: 16, weight: .medium))
        .foregroundStyle(done ? ChatPalette.success : ChatPalette.tertiaryText)
      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: title)
          .font(.system(size: 13, weight: .medium))
          .foregroundStyle(ChatPalette.text)
        Text(verbatim: detail)
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.secondaryText)
      }
      Spacer(minLength: 8)
      DCOutlineButton(title: actionLabel, action: action)
    }
    .padding(.vertical, 2)
  }
}

// MARK: - General (Electron CommonSettings.vue Parity)

private struct GeneralSettingsPane: View {
  @ObservedObject var prefs: AppPreferences

  private var proxyURLInvalid: Bool {
    prefs.proxyMode == .custom
      && !prefs.customProxyURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
      && !AppPreferences.validateProxyURL(prefs.customProxyURL)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        SettingsPageHeader(
          title: prefs.text("General", zh: "通用设置"),
          subtitle: prefs.text(
            "Language, chat behavior, network proxy, command shell, upload limits, and macOS integration.",
            zh: "配置界面语言、对话交互、网络代理、命令 Shell、文件上传限制、开机启动与诊断日志。"
          )
        )

        DCSectionCard(prefs.text("Language & Chat Behavior", zh: "语言与对话行为")) {
          VStack(spacing: 12) {
            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Display Language", zh: "显示语言"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.text("Switches immediately across the entire app.", zh: "立即在整个应用内生效。"))
                  .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              Picker("", selection: $prefs.language) {
                Text(verbatim: prefs.text("System Default", zh: "跟随系统")).tag(AppLanguageMode.system)
                Text("简体中文").tag(AppLanguageMode.zhHans)
                Text("English").tag(AppLanguageMode.en)
              }
              .labelsHidden()
              .frame(width: 170)
            }

            Divider().opacity(0.45)

            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Send Message Shortcut", zh: "发送消息快捷键"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.returnSends
                  ? prefs.text("Press Return to send, Shift+Return for a new line.", zh: "按 Return 发送，Shift+Return 换行。")
                  : prefs.text("Press ⌘Return to send, Return for a new line.", zh: "按 ⌘Return 发送，Return 换行。"))
                  .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              Picker("", selection: $prefs.returnSends) {
                Text("Return").tag(true)
                Text("⌘ Return").tag(false)
              }
              .pickerStyle(.segmented)
              .labelsHidden()
              .frame(width: 180)
            }

            Divider().opacity(0.45)

            toggleRow(
              title: prefs.text("Auto-Scroll During Streaming", zh: "流式输出自动滚动"),
              detail: prefs.text("Keep the latest generated text in view automatically while streaming.", zh: "模型流式输出时自动跟随滚动到底部。"),
              isOn: $prefs.autoScrollEnabled
            )

            Divider().opacity(0.45)

            toggleRow(
              title: prefs.text("Copy With Chain-of-Thought", zh: "复制时包含思考过程 (CoT)"),
              detail: prefs.text("Include <think> reasoning blocks when clicking Copy on assistant replies.", zh: "点击复制助手回复时是否一并包含思考过程块。"),
              isOn: $prefs.copyWithCotEnabled
            )
          }
        }

        DCSectionCard(prefs.text("Upload, Proxy & Command Shell", zh: "上传、代理与命令 Shell")) {
          VStack(spacing: 12) {
            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Max Upload File Size", zh: "单文件上传大小上限"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.text("Maximum allowed attachment size (1–1024 MB).", zh: "允许附加的单个文件大小上限（1–1024 MB）。"))
                  .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              HStack(spacing: 8) {
                Stepper("", value: $prefs.maxUploadFileSizeMB, in: 1...1024, step: 10)
                  .labelsHidden()
                Text(verbatim: "\(prefs.maxUploadFileSizeMB) MB")
                  .font(.system(size: 12.5, weight: .medium).monospacedDigit())
                  .frame(minWidth: 56, alignment: .trailing)
              }
            }

            Divider().opacity(0.45)

            VStack(alignment: .leading, spacing: 8) {
              HStack {
                VStack(alignment: .leading, spacing: 2) {
                  Text(verbatim: prefs.text("Network Proxy", zh: "网络代理模式"))
                    .font(.system(size: 13, weight: .medium))
                  Text(verbatim: prefs.text("Applies to ACP agents, toolchains, and child processes.", zh: "应用于 ACP 智能体、运行时工具链与子进程网络访问。"))
                    .font(.caption).foregroundStyle(ChatPalette.secondaryText)
                }
                Spacer()
                Picker("", selection: $prefs.proxyMode) {
                  Text(verbatim: prefs.text("System Proxy", zh: "跟随系统代理")).tag(AppProxyMode.system)
                  Text(verbatim: prefs.text("No Proxy", zh: "不使用代理")).tag(AppProxyMode.none)
                  Text(verbatim: prefs.text("Custom URL", zh: "自定义代理")).tag(AppProxyMode.custom)
                }
                .labelsHidden()
                .frame(width: 170)
              }

              if prefs.proxyMode == .custom {
                VStack(alignment: .leading, spacing: 4) {
                  TextField("http://127.0.0.1:7890", text: $prefs.customProxyURL)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12.5, design: .monospaced))
                  if proxyURLInvalid {
                    Text(verbatim: prefs.text("Enter a valid http://, https://, or socks5:// proxy URL.", zh: "请输入有效的 http://、https:// 或 socks5:// 代理地址。"))
                      .font(.caption)
                      .foregroundStyle(ChatPalette.danger)
                  }
                }
              }
            }

            Divider().opacity(0.45)

            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Command Shell", zh: "默认命令 Shell"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: AppPreferences.resolvedCommandShellPath(preference: prefs.commandShell))
                  .font(.caption.monospaced())
                  .foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              Picker("", selection: $prefs.commandShell) {
                Text(verbatim: prefs.text("Auto ($SHELL)", zh: "自动 ($SHELL)")).tag(AppCommandShell.auto)
                Text("zsh").tag(AppCommandShell.zsh)
                Text("bash").tag(AppCommandShell.bash)
                Text("fish").tag(AppCommandShell.fish)
              }
              .labelsHidden()
              .frame(width: 170)
            }
          }
        }

        DCSectionCard(prefs.text("macOS Integration & Startup", zh: "macOS 系统特性与启动")) {
          VStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
              toggleRow(
                title: prefs.text("Launch at Login", zh: "开机自动启动"),
                detail: prefs.text("Start DeepChat automatically when you sign in to macOS.", zh: "登录 macOS 时自动在后台启动 DeepChat。"),
                isOn: $prefs.launchAtLoginEnabled
              )
              if let err = prefs.launchAtLoginError {
                Text(verbatim: err)
                  .font(.caption)
                  .foregroundStyle(ChatPalette.warning)
              }
            }
            Divider().opacity(0.45)
            toggleRow(
              title: prefs.text("Menu Bar Quick-Ask Icon", zh: "菜单栏快捷提问图标"),
              detail: prefs.text("Keep DeepChat accessible from the macOS menu bar when windows are closed.", zh: "开启后可在顶部菜单栏随时唤起快捷提问窗口。"),
              isOn: $prefs.showMenuBarExtra
            )
            Divider().opacity(0.45)
            toggleRow(
              title: prefs.text("Desktop Notifications", zh: "桌面完成提醒"),
              detail: prefs.text("Notify when a background response finishes or needs tool approval.", zh: "后台回复完成或需要工具审批时发送 macOS 通知。"),
              isOn: $prefs.enableNotifications
            )
          }
        }

        DCSectionCard(prefs.text("Diagnostics & Logging", zh: "调试与日志")) {
          VStack(spacing: 12) {
            toggleRow(
              title: prefs.text("Trace Debug Mode", zh: "启用调试追踪"),
              detail: prefs.text("Record extra timing and protocol diagnostics for troubleshooting.", zh: "记录额外的协议与运行诊断信息以便排查问题。"),
              isOn: $prefs.traceDebugEnabled
            )
            Divider().opacity(0.45)
            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Diagnostic Logging", zh: "本地日志记录"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.text("Save diagnostic logs under ~/Library/Logs.", zh: "在 ~/Library/Logs 目录保存本地诊断日志。"))
                  .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              DCOutlineButton(title: prefs.text("Open Log Folder", zh: "打开日志目录"), icon: "arrow.up.forward.square") {
                let logs = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs", isDirectory: true)
                NSWorkspace.shared.open(logs)
              }
              Toggle("", isOn: $prefs.loggingEnabled).labelsHidden().toggleStyle(.switch).controlSize(.small)
            }
          }
        }
      }
      .padding(24)
    }
  }

  private func toggleRow(title: String, detail: String, isOn: Binding<Bool>) -> some View {
    HStack {
      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: title).font(.system(size: 13, weight: .medium))
        Text(verbatim: detail).font(.caption).foregroundStyle(ChatPalette.secondaryText)
      }
      Spacer()
      Toggle("", isOn: isOn).labelsHidden().toggleStyle(.switch).controlSize(.small)
    }
  }
}

// MARK: - Appearance & Display (Electron DisplaySettings.vue Parity)

private struct AppearanceSettingsPane: View {
  @ObservedObject var prefs: AppPreferences
  @State private var showsBodyFontPicker = false
  @State private var showsCodeFontPicker = false
  @State private var confirmsContentProtection = false
  @State private var pendingContentProtectionValue = false

  private var systemFonts: [String] {
    NSFontManager.shared.availableFontFamilies.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        SettingsPageHeader(
          title: prefs.text("Display & Typography", zh: "外观与显示"),
          subtitle: prefs.text(
            "Customize theme appearance, typography scale, custom text & code fonts, Liquid Glass, and screen protection.",
            zh: "定制浅色/深色主题、阅读字号、正文与代码字体、液态玻璃材质与防录屏隐私保护。"
          )
        )

        DCSectionCard(prefs.text("Theme Mode", zh: "主题外观")) {
          HStack(spacing: 12) {
            themeChoice(.system, title: prefs.text("System", zh: "跟随系统"), icon: "laptopcomputer")
            themeChoice(.light, title: prefs.text("Light", zh: "浅色模式"), icon: "sun.max")
            themeChoice(.dark, title: prefs.text("Dark", zh: "深色模式"), icon: "moon.stars")
          }
        }

        DCSectionCard(prefs.text("Transcript Font Size", zh: "正文与代码字号")) {
          HStack(spacing: 8) {
            ForEach(ChatFontScalePreset.allCases) { preset in
              let active = prefs.fontScale == preset
              Button {
                prefs.fontScale = preset
              } label: {
                Text(verbatim: fontScaleTitle(preset))
                  .font(.system(size: 12.5, weight: active ? .semibold : .regular))
                  .foregroundStyle(active ? ChatPalette.onAction : ChatPalette.text)
                  .padding(.horizontal, 12)
                  .padding(.vertical, 6)
                  .background(active ? ChatPalette.action : ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
              }
              .buttonStyle(.plain)
            }
            Spacer()
            Text("⌘+ / ⌘- / ⌘0")
              .font(.caption.monospaced())
              .foregroundStyle(ChatPalette.tertiaryText)
          }
        }

        DCSectionCard(prefs.text("Custom Font Families", zh: "自定义字体")) {
          VStack(alignment: .leading, spacing: 12) {
            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Text Font Family", zh: "正文字体"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.text("The quick brown fox jumps over the lazy dog · 春江潮水连海平", zh: "春江潮水连海平，海上明月共潮生 · The quick brown fox"))
                  .font(prefs.fontFamily.isEmpty ? .system(size: 12) : .custom(prefs.fontFamily, size: 12))
                  .foregroundStyle(ChatPalette.secondaryText)
                  .lineLimit(1)
              }
              Spacer()
              Button {
                showsBodyFontPicker = true
              } label: {
                HStack(spacing: 6) {
                  Text(verbatim: prefs.fontFamily.isEmpty ? prefs.text("System Default", zh: "系统默认") : prefs.fontFamily)
                    .font(.system(size: 12))
                    .lineLimit(1)
                  Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(ChatPalette.tertiaryText)
                }
                .padding(.horizontal, 10)
                .frame(width: 190, height: 28)
                .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay {
                  RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                }
              }
              .buttonStyle(.plain)
              .popover(isPresented: $showsBodyFontPicker, arrowEdge: .bottom) {
                FontFamilyPickerPopover(
                  fonts: systemFonts,
                  selected: $prefs.fontFamily,
                  prefs: prefs
                ) { showsBodyFontPicker = false }
              }
            }

            Divider().opacity(0.45)

            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Code & Terminal Font Family", zh: "代码与终端等宽字体"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: "let reply = await stream(tokens: 2048) // 0O 1lI => !==")
                  .font(prefs.codeFontFamily.isEmpty ? .system(size: 11.5, design: .monospaced) : .custom(prefs.codeFontFamily, size: 11.5))
                  .foregroundStyle(ChatPalette.secondaryText)
                  .lineLimit(1)
              }
              Spacer()
              Button {
                showsCodeFontPicker = true
              } label: {
                HStack(spacing: 6) {
                  Text(verbatim: prefs.codeFontFamily.isEmpty ? prefs.text("System Monospace", zh: "系统默认等宽") : prefs.codeFontFamily)
                    .font(.system(size: 12))
                    .lineLimit(1)
                  Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(ChatPalette.tertiaryText)
                }
                .padding(.horizontal, 10)
                .frame(width: 190, height: 28)
                .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay {
                  RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                }
              }
              .buttonStyle(.plain)
              .popover(isPresented: $showsCodeFontPicker, arrowEdge: .bottom) {
                FontFamilyPickerPopover(
                  fonts: systemFonts,
                  selected: $prefs.codeFontFamily,
                  prefs: prefs
                ) { showsCodeFontPicker = false }
              }
            }

            if !prefs.fontFamily.isEmpty || !prefs.codeFontFamily.isEmpty || prefs.fontScale != .standard {
              HStack {
                Spacer()
                DCOutlineButton(title: prefs.text("Reset Typography", zh: "恢复默认字体与字号"), icon: "arrow.counterclockwise") {
                  prefs.resetTypography()
                }
              }
            }
          }
        }

        DCSectionCard(prefs.text("Native Visuals & Screen Privacy", zh: "原生材质与屏幕隐私")) {
          VStack(spacing: 12) {
            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("macOS Translucent Glass Surfaces", zh: "macOS 玻璃材质效果"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.text("Use native translucent lensing on floating bars and overlays when supported.", zh: "在支持的 macOS 版本上为悬浮条与浮层启用半透明玻璃质感。"))
                  .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              Toggle("", isOn: $prefs.useLiquidGlass).labelsHidden().toggleStyle(.switch).controlSize(.small)
            }

            Divider().opacity(0.45)

            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Content Protection (Block Screen Capture)", zh: "防投屏 / 防截屏内容保护"))
                  .font(.system(size: 13, weight: .medium))
                Text(verbatim: prefs.text("Hides DeepChat windows from screen sharing and screenshot tools via macOS window sharing policy.", zh: "启用后通过 macOS 窗口保护策略隐藏内容，防止屏幕共享或录屏软件采集。"))
                  .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              Toggle("", isOn: Binding(
                get: { prefs.contentProtectionEnabled },
                set: { nextValue in
                  pendingContentProtectionValue = nextValue
                  confirmsContentProtection = true
                }
              ))
              .labelsHidden()
              .toggleStyle(.switch)
              .controlSize(.small)
            }
          }
        }
      }
      .padding(24)
    }
    .confirmationDialog(
      prefs.text("Change Content Protection?", zh: "更改防截屏内容保护？"),
      isPresented: $confirmsContentProtection
    ) {
      Button(
        pendingContentProtectionValue
          ? prefs.text("Enable Protection", zh: "启用保护")
          : prefs.text("Disable Protection", zh: "关闭保护")
      ) {
        prefs.contentProtectionEnabled = pendingContentProtectionValue
      }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: {
      Text(verbatim: pendingContentProtectionValue
        ? prefs.text("DeepChat windows will appear blank in screen recordings and video calls immediately.", zh: "启用后，屏幕共享、录屏和截图工具将无法捕获 DeepChat 窗口内容。")
        : prefs.text("DeepChat windows will be visible to screen sharing and screenshot tools again.", zh: "关闭后，屏幕共享与截图工具将可以正常捕获 DeepChat 窗口。"))
    }
  }

  private func fontScaleTitle(_ preset: ChatFontScalePreset) -> String {
    switch preset {
    case .compact: return prefs.text("Compact", zh: "紧凑")
    case .standard: return prefs.text("Standard", zh: "标准")
    case .large: return prefs.text("Large", zh: "较大")
    case .extraLarge: return prefs.text("Extra Large", zh: "特大")
    }
  }

  private func themeChoice(_ mode: AppAppearanceMode, title: String, icon: String) -> some View {
    let selected = prefs.appearance == mode
    return Button {
      prefs.appearance = mode
    } label: {
      VStack(spacing: 8) {
        ZStack {
          RoundedRectangle(cornerRadius: 8, style: .continuous)
            .fill(mode == .dark ? Color(red: 0.11, green: 0.11, blue: 0.13) : (mode == .light ? Color.white : ChatPalette.mutedSurface))
            .frame(height: 54)
          Image(systemName: icon)
            .font(.system(size: 18, weight: .medium))
            .foregroundStyle(mode == .dark ? .white : (mode == .light ? .black.opacity(0.8) : ChatPalette.text))
        }
        .overlay {
          RoundedRectangle(cornerRadius: 8, style: .continuous)
            .strokeBorder(selected ? Color.accentColor : ChatPalette.subtleBorder, lineWidth: selected ? 2 : 1)
        }
        Text(verbatim: title)
          .font(.system(size: 12, weight: selected ? .semibold : .regular))
          .foregroundStyle(selected ? ChatPalette.text : ChatPalette.secondaryText)
      }
      .frame(maxWidth: .infinity)
    }
    .buttonStyle(.plain)
  }
}

private struct FontFamilyPickerPopover: View {
  let fonts: [String]
  @Binding var selected: String
  @ObservedObject var prefs: AppPreferences
  let onDismiss: () -> Void
  @State private var query = ""

  private var filtered: [String] {
    let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !q.isEmpty else { return fonts }
    return fonts.filter { $0.localizedStandardContains(q) }
  }

  var body: some View {
    VStack(spacing: 8) {
      DCSearchField(placeholder: prefs.text("Search system fonts…", zh: "搜索已安装的系统字体…"), text: $query)
        .padding(.horizontal, 10)
        .padding(.top, 10)

      ScrollView {
        LazyVStack(alignment: .leading, spacing: 2) {
          fontRow(label: prefs.text("System Default", zh: "系统默认"), value: "")
          ForEach(filtered, id: \.self) { family in
            fontRow(label: family, value: family)
          }
        }
        .padding(.horizontal, 8)
        .padding(.bottom, 8)
      }
      .frame(height: 260)
    }
    .frame(width: 280)
  }

  private func fontRow(label: String, value: String) -> some View {
    let active = selected == value
    return Button {
      selected = value
      onDismiss()
    } label: {
      HStack {
        Text(verbatim: label)
          .font(value.isEmpty ? .system(size: 12.5) : .custom(value, size: 12.5))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
        Spacer()
        if active {
          Image(systemName: "checkmark")
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(Color.accentColor)
        }
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 5)
      .background(active ? ChatPalette.accentSoft : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }
}

// MARK: - Agents & ACP (Two-Level Master-Detail)

private struct AgentsSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences

  private enum Selection: Equatable {
    case agent(String)
    case acp(UUID)
    case newAgent
  }

  @State private var selection: Selection?
  @State private var name = ""
  @State private var summary = ""
  @State private var instructions = ""
  @State private var savedDefaultModel: ChatModel?
  @State private var defaultModel: ChatModel?
  @State private var loadingProfile = false
  @State private var saving = false
  @State private var error: String?
  @State private var savedBanner = false
  @ObservedObject private var acpRegistry = ACPRegistryStore.shared

  private var selectedAgent: ChatAgent? {
    guard case .agent(let id) = selection else { return nil }
    return store.agents.first { $0.id == id }
  }

  private var selectedACPAgent: ACPSelectableAgent? {
    guard case .acp(let id) = selection else { return nil }
    return store.acp.selectableAgents.first { $0.id == id }
  }

  var body: some View {
    HStack(spacing: 0) {
      masterColumn
        .frame(width: 262)
        .background(ChatPalette.canvas)

      Divider().opacity(0.65)

      detailColumn
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
    }
    .onAppear {
      if selection == nil, let first = store.agents.first {
        selectAgent(first)
      }
    }
  }

  private var masterColumn: some View {
    VStack(alignment: .leading, spacing: 0) {
      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: prefs.text("Agents", zh: "智能体"))
          .font(.system(size: 16, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        Text(verbatim: prefs.text("System prompts and default models for DeepChat agents.", zh: "管理 DeepChat 内置与自定义智能体的提示词和默认模型。"))
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.secondaryText)
      }
      .padding(14)

      Divider().opacity(0.5)

      ScrollView {
        LazyVStack(alignment: .leading, spacing: 14) {
          VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: prefs.text("DeepChat Agents (\(store.agents.count))", zh: "DeepChat 智能体 (\(store.agents.count))"))
              .font(.system(size: 11, weight: .semibold))
              .foregroundStyle(ChatPalette.tertiaryText)
              .padding(.horizontal, 8)
            ForEach(store.agents) { agent in
              let selected = selection == .agent(agent.id)
              Button {
                selectAgent(agent)
              } label: {
                HStack(spacing: 9) {
                  ZStack {
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                      .fill(ChatPalette.mutedSurface)
                    Image(systemName: agent.isDefault ? "sparkles" : "person.crop.circle")
                      .font(.system(size: 11.5, weight: .medium))
                      .foregroundStyle(selected ? Color.accentColor : ChatPalette.secondaryText)
                  }
                  .frame(width: 24, height: 24)
                  VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: agent.displayName)
                      .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
                      .foregroundStyle(ChatPalette.text)
                      .lineLimit(1)
                    if let model = agent.defaultModel {
                      Text(verbatim: model.modelId)
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(ChatPalette.tertiaryText)
                        .lineLimit(1)
                    }
                  }
                  Spacer()
                  Circle()
                    .fill(agent.isEnabled ? ChatPalette.success : ChatPalette.tertiaryText.opacity(0.35))
                    .frame(width: 6.5, height: 6.5)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6.5)
                .background(selected ? ChatPalette.selection : .clear, in: RoundedRectangle(cornerRadius: 7.5, style: .continuous))
                .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
              }
              .buttonStyle(.plain)
            }
          }

          VStack(alignment: .leading, spacing: 3) {
            let acpList = store.acp.selectableAgents
            Text(verbatim: prefs.text("Enabled ACP Agents (\(acpList.count))", zh: "已启用 ACP 智能体（\(acpList.count)）"))
              .font(.system(size: 11, weight: .semibold))
              .foregroundStyle(ChatPalette.tertiaryText)
              .padding(.horizontal, 8)
            if acpList.isEmpty {
              Text(verbatim: prefs.text("Install Claude, Codex, Gemini, or Kimi in ACP Agents.", zh: "可在「ACP 智能体」商店一键安装 Claude、Codex、Gemini、Kimi 等。"))
                .font(.caption)
                .foregroundStyle(ChatPalette.tertiaryText)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
            } else {
              ForEach(acpList) { acpAgent in
                let selected = selection == .acp(acpAgent.id)
                Button {
                  selection = .acp(acpAgent.id)
                } label: {
                  HStack(spacing: 9) {
                    ACPAgentIconView(agentId: acpAgent.iconAgentId, fallbackName: acpAgent.name, size: 24, framed: true)
                    Text(verbatim: acpAgent.name)
                      .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
                      .foregroundStyle(ChatPalette.text)
                      .lineLimit(1)
                    Spacer()
                  }
                  .padding(.horizontal, 8)
                  .padding(.vertical, 6.5)
                  .background(selected ? ChatPalette.selection : .clear, in: RoundedRectangle(cornerRadius: 7.5, style: .continuous))
                }
                .buttonStyle(.plain)
              }
            }
          }
        }
        .padding(10)
      }

      Divider().opacity(0.6)

      VStack(spacing: 6) {
        Button {
          beginNewAgent()
        } label: {
          HStack(spacing: 6) {
            Image(systemName: "plus").font(.system(size: 11.5, weight: .semibold))
            Text(verbatim: prefs.text("New Agent", zh: "新建智能体"))
              .font(.system(size: 12.5, weight: .medium))
            Spacer()
          }
          .foregroundStyle(selection == .newAgent ? ChatPalette.text : ChatPalette.secondaryText)
          .padding(.horizontal, 10)
          .frame(height: 32)
          .background(
            selection == .newAgent ? ChatPalette.selection : ChatPalette.mutedSurface.opacity(0.7),
            in: RoundedRectangle(cornerRadius: 8, style: .continuous)
          )
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          }
        }
        .buttonStyle(.plain)
        .disabled(!store.ready)

        Button {
          SettingsRouter.shared.open(.acp)
        } label: {
          HStack(spacing: 6) {
            Image(systemName: "bolt.horizontal.circle").font(.system(size: 11.5))
            Text(verbatim: prefs.text("Manage ACP Registry & Agents →", zh: "打开 ACP 智能体商店与管理 →"))
              .font(.system(size: 11.5, weight: .medium))
            Spacer()
          }
          .foregroundStyle(Color.accentColor)
          .padding(.horizontal, 10)
          .frame(height: 28)
        }
        .buttonStyle(.plain)
      }
      .padding(10)
    }
  }

  @ViewBuilder private var detailColumn: some View {
    switch selection {
    case .acp:
      if let acpAgent = selectedACPAgent {
        ScrollView {
          VStack(alignment: .leading, spacing: 16) {
            DCSectionCard {
              HStack(spacing: 12) {
                ACPAgentIconView(agentId: acpAgent.iconAgentId, fallbackName: acpAgent.name, size: 38, framed: true)
                VStack(alignment: .leading, spacing: 2) {
                  Text(verbatim: acpAgent.name).font(.system(size: 16, weight: .semibold))
                  Text(verbatim: acpAgent.subtitle)
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(ChatPalette.secondaryText)
                    .lineLimit(2)
                }
                Spacer()
                DCPrimaryButton(title: prefs.text("Open in ACP Settings →", zh: "前往 ACP 设置 →")) {
                  SettingsRouter.shared.open(.acp)
                }
              }
            }
          }
          .padding(20)
        }
      }
    case .agent, .newAgent:
      agentEditorView
    case nil:
      VStack(spacing: 10) {
        Image(systemName: "sparkles").font(.system(size: 26, weight: .light)).foregroundStyle(ChatPalette.tertiaryText)
        Text(verbatim: prefs.text("Select an Agent", zh: "选择一个智能体")).font(.system(size: 14, weight: .semibold))
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
  }

  private var agentEditorView: some View {
    let isDefault = selectedAgent?.isDefault == true
    let isCreating = selection == .newAgent
    return ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        DCSectionCard {
          HStack(spacing: 12) {
            ZStack {
              RoundedRectangle(cornerRadius: 9, style: .continuous).fill(ChatPalette.mutedSurface)
              Image(systemName: isDefault ? "sparkles" : "person.crop.circle").font(.system(size: 16))
            }.frame(width: 36, height: 36)
            VStack(alignment: .leading, spacing: 2) {
              HStack(spacing: 6) {
                Text(verbatim: isCreating ? prefs.text("New Agent", zh: "新建智能体") : (selectedAgent?.displayName ?? "DeepChat"))
                  .font(.system(size: 16, weight: .semibold))
                if isDefault {
                  DCCapsuleBadge(text: prefs.text("Built-in Default", zh: "默认内置"), tint: Color.accentColor, bg: ChatPalette.accentSoft)
                }
              }
              Text(verbatim: isDefault
                ? prefs.text("DeepChat’s built-in general assistant.", zh: "DeepChat 内置通用助手。")
                : prefs.text("Changes to prompts and default models apply to future chats.", zh: "修改后的系统提示词与默认模型将对后续新对话生效。"))
                .font(.caption).foregroundStyle(ChatPalette.secondaryText)
            }
            Spacer()
            if let agent = selectedAgent, !agent.isDefault {
              Toggle("", isOn: Binding(
                get: { agent.isEnabled },
                set: { enabled in
                  Task {
                    try? await store.setAgentEnabled(agent.id, enabled: enabled)
                  }
                }
              ))
              .labelsHidden()
              .toggleStyle(.switch)
              .controlSize(.small)
            }
          }
        }

        if isDefault {
          DCSectionCard {
            Text(verbatim: prefs.text(
              "The default DeepChat agent is always enabled. Create a custom agent to define specialized system instructions or pin a default model.",
              zh: "默认 DeepChat 智能体始终处于启用状态。点击左侧「新建智能体」即可创建带有自定义提示词与预设模型的专属智能体。"
            ))
            .font(.callout)
            .foregroundStyle(ChatPalette.secondaryText)
          }
        } else if loadingProfile {
          ProgressView().frame(maxWidth: .infinity).padding(.vertical, 32)
        } else {
          DCSectionCard(prefs.text("Profile & Instructions", zh: "资料与系统提示词")) {
            VStack(alignment: .leading, spacing: 12) {
              DCField(
                label: prefs.text("Agent Name", zh: "智能体名称"),
                placeholder: prefs.text("e.g. Swift Architect", zh: "例如：Swift 架构师"),
                text: $name
              )
              DCField(
                label: prefs.text("Description", zh: "简要描述"),
                placeholder: prefs.text("What this agent specializes in", zh: "简述这个智能体擅长的任务"),
                text: $summary
              )
              if !isCreating {
                VStack(alignment: .leading, spacing: 5) {
                  Text(verbatim: prefs.text("Default Model", zh: "默认模型"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $defaultModel) {
                    Text(verbatim: prefs.text("Use App Default", zh: "跟随全局默认")).tag(nil as ChatModel?)
                    if let savedDefaultModel, !store.providers.contains(where: {
                      $0.id == savedDefaultModel.providerId && $0.modelId == savedDefaultModel.modelId
                    }) {
                      Text(verbatim: "\(savedDefaultModel.modelId) (\(prefs.text("Unavailable", zh: "不可用")))")
                        .tag(Optional(savedDefaultModel))
                    }
                    ForEach(store.providers, id: \.rowID) { provider in
                      Text(verbatim: "\(provider.name) — \(provider.modelId)")
                        .tag(Optional(ChatModel(providerId: provider.id, modelId: provider.modelId)))
                    }
                  }
                  .labelsHidden()
                }
              }

              VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: prefs.text("System Instructions", zh: "系统提示词"))
                  .font(.system(size: 12, weight: .medium))
                TextEditor(text: $instructions)
                  .font(.system(size: 12.5, design: .monospaced))
                  .frame(minHeight: 160)
                  .padding(6)
                  .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                  .overlay {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                      .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                  }
              }

              if let error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                  .font(.caption).foregroundStyle(ChatPalette.danger)
              }
              if savedBanner {
                Label(prefs.text("Agent saved.", zh: "智能体配置已保存。"), systemImage: "checkmark.circle.fill")
                  .font(.caption).foregroundStyle(ChatPalette.success)
              }

              HStack {
                Spacer()
                DCPrimaryButton(
                  title: isCreating ? prefs.text("Create Agent", zh: "创建智能体") : prefs.text("Save Changes", zh: "保存更改"),
                  icon: "checkmark",
                  loading: saving,
                  disabled: name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !store.ready
                ) {
                  saveAgent()
                }
              }
            }
          }
        }
      }
      .padding(20)
    }
  }

  private func selectAgent(_ agent: ChatAgent) {
    selection = .agent(agent.id)
    error = nil
    savedBanner = false
    guard !agent.isDefault else { return }
    loadingProfile = true
    Task {
      defer { loadingProfile = false }
      do {
        let profile = try await store.agentProfile(agent.id)
        name = profile.agent.name
        summary = profile.agent.description
        instructions = profile.systemPrompt
        savedDefaultModel = profile.agent.defaultModel
        defaultModel = savedDefaultModel
      } catch {
        self.error = ChatStore.describe(error)
      }
    }
  }

  private func beginNewAgent() {
    selection = .newAgent
    name = ""
    summary = ""
    instructions = ""
    savedDefaultModel = nil
    defaultModel = nil
    error = nil
    savedBanner = false
  }

  private func saveAgent() {
    saving = true
    error = nil
    savedBanner = false
    Task {
      defer { saving = false }
      do {
        if selection == .newAgent {
          try await store.createAgent(name: name, description: summary, systemPrompt: instructions)
          if let created = store.agents.last(where: { !$0.isDefault }) {
            selection = .agent(created.id)
          }
        } else if case .agent(let id) = selection {
          try await store.updateAgent(id, name: name, description: summary, systemPrompt: instructions, defaultModel: defaultModel)
        }
        savedBanner = true
      } catch {
        self.error = ChatStore.describe(error)
      }
    }
  }
}

// MARK: - Workspaces / Environments (Electron EnvironmentsSettings.vue Parity)

private struct WorkspacesSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @State private var forgetting: WorkspaceCatalog.Entry?
  @State private var showArchivedTab = false
  @State private var showMissingFolders = true

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        HStack(alignment: .top) {
          SettingsPageHeader(
            title: prefs.text("Workspaces & Environments", zh: "工作区环境"),
            subtitle: prefs.text("Manage folder shortcuts, display order, and defaults for new chats. Archiving or forgetting never modifies files on disk.", zh: "管理新对话的本地工作区目录、排序与默认目录。归档或移除不会改动磁盘文件。")
          )
          Spacer()
          DCPrimaryButton(
            title: prefs.text("Add Folder…", zh: "添加目录…"),
            icon: "folder.badge.plus",
            disabled: !store.ready || store.busy || store.workspaces == nil
          ) {
            addFolder()
          }
        }

        if let entries = store.workspaces {
          let activeAll = entries.filter { !$0.isArchived }
          let archivedAll = entries.filter(\.isArchived)
          let visible = showArchivedTab
            ? archivedAll
            : activeAll.filter { showMissingFolders || FileManager.default.fileExists(atPath: $0.path) }

          HStack(spacing: 12) {
            Picker("", selection: $showArchivedTab) {
              Text(verbatim: prefs.text("Active (\(activeAll.count))", zh: "活跃（\(activeAll.count)）")).tag(false)
              Text(verbatim: prefs.text("Archived (\(archivedAll.count))", zh: "已归档（\(archivedAll.count)）")).tag(true)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 240)

            Spacer()

            if !showArchivedTab {
              Toggle(prefs.text("Show missing folders", zh: "显示缺失目录"), isOn: $showMissingFolders)
                .font(.system(size: 12))
                .toggleStyle(.switch)
                .controlSize(.mini)
            }
          }

          if visible.isEmpty {
            DCSectionCard {
              VStack(spacing: 8) {
                Image(systemName: showArchivedTab ? "archivebox" : "folder").font(.title2).foregroundStyle(ChatPalette.tertiaryText)
                Text(verbatim: showArchivedTab
                  ? prefs.text("No archived workspaces.", zh: "暂无已归档的工作区。")
                  : prefs.text("No workspaces match the current filter.", zh: "暂无符合条件的工作区目录。"))
                  .foregroundStyle(ChatPalette.secondaryText)
              }
              .frame(maxWidth: .infinity)
              .padding(.vertical, 20)
            }
          } else {
            DCSectionCard {
              VStack(spacing: 8) {
                ForEach(Array(visible.enumerated()), id: \.element.id) { idx, entry in
                  let exists = FileManager.default.fileExists(atPath: entry.path)
                  HStack(spacing: 10) {
                    Image(systemName: !exists ? "folder.badge.questionmark" : (entry.isArchived ? "archivebox" : "folder.fill"))
                      .foregroundStyle(!exists ? ChatPalette.warning : (entry.isArchived ? ChatPalette.tertiaryText : Color.accentColor))
                    VStack(alignment: .leading, spacing: 2) {
                      HStack(spacing: 6) {
                        Text(verbatim: entry.displayName).font(.system(size: 13, weight: .semibold)).lineLimit(1)
                        if entry.isDefault {
                          DCCapsuleBadge(text: prefs.text("Default", zh: "默认"), tint: Color.accentColor, bg: ChatPalette.accentSoft)
                        }
                        if !exists {
                          DCCapsuleBadge(text: prefs.text("Missing", zh: "目录不存在"), tint: ChatPalette.warning, bg: ChatPalette.warning.opacity(0.12))
                        }
                        if entry.isArchived {
                          DCCapsuleBadge(text: prefs.text("Archived", zh: "已归档"))
                        }
                      }
                      Text(verbatim: (entry.path as NSString).abbreviatingWithTildeInPath)
                        .font(.caption.monospaced())
                        .foregroundStyle(ChatPalette.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    }
                    Spacer()
                    if !entry.isArchived {
                      Button {
                        store.moveWorkspace(entry.id, up: true)
                      } label: {
                        Image(systemName: "chevron.up").font(.system(size: 10, weight: .semibold))
                      }
                      .buttonStyle(.borderless)
                      .disabled(idx == 0)
                      .help(prefs.text("Move Up", zh: "上移"))

                      Button {
                        store.moveWorkspace(entry.id, up: false)
                      } label: {
                        Image(systemName: "chevron.down").font(.system(size: 10, weight: .semibold))
                      }
                      .buttonStyle(.borderless)
                      .disabled(idx == visible.count - 1)
                      .help(prefs.text("Move Down", zh: "下移"))

                      Button(entry.isDefault ? prefs.text("Unset Default", zh: "取消默认") : prefs.text("Set Default", zh: "设为默认")) {
                        store.setDefaultWorkspace(entry.isDefault ? nil : entry.id)
                      }
                      .controlSize(.small)
                    }
                    if exists {
                      Button {
                        NSWorkspace.shared.open(URL(fileURLWithPath: entry.path, isDirectory: true))
                      } label: {
                        Image(systemName: "arrow.up.forward.square").font(.system(size: 11.5))
                      }
                      .buttonStyle(.borderless)
                      .help(prefs.text("Open in Finder", zh: "在访达中打开"))
                    }
                    Button(entry.isArchived ? prefs.text("Restore", zh: "恢复") : prefs.text("Archive", zh: "归档")) {
                      store.setWorkspaceArchived(!entry.isArchived, id: entry.id)
                    }
                    .controlSize(.small)
                    Button(prefs.text("Forget", zh: "移除"), role: .destructive) { forgetting = entry }
                      .controlSize(.small)
                  }
                  .padding(.vertical, 4)
                  if entry.id != visible.last?.id {
                    Divider().opacity(0.45)
                  }
                }
              }
            }
          }
        }
      }
      .padding(24)
    }
    .confirmationDialog(
      prefs.text("Forget Workspace?", zh: "移除工作区快捷方式？"),
      isPresented: Binding(get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }),
      presenting: forgetting
    ) { entry in
      Button(prefs.text("Forget Shortcut", zh: "仅移除快捷方式"), role: .destructive) {
        store.forgetWorkspace(entry.id)
      }
      if store.workspaceRemovalSupported {
        Button(prefs.text("Remove Project History", zh: "同时移除关联会话"), role: .destructive) {
          Task { await store.removeWorkspaceProject(entry) }
        }
      }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: { entry in
      Text(verbatim: prefs.text("Files inside “\(entry.displayName)” on disk are never touched.", zh: "磁盘中「\(entry.displayName)」内的任何文件都不会被修改或删除。"))
    }
  }

  private func addFolder() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Add Workspace Folder", zh: "添加工作区目录")
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.allowsMultipleSelection = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    _ = store.registerWorkspace(url)
  }
}

// MARK: - Shortcuts

private struct ShortcutsSettingsPane: View {
  @ObservedObject var prefs: AppPreferences

  private var rows: [(String, String, String)] {
    [
      ("⌘N", prefs.text("New Chat", zh: "新建对话"), prefs.text("Start a fresh draft with your active agent", zh: "在当前智能体下开启新对话")),
      ("⌘K", prefs.text("Command Palette & Search", zh: "全局命令面板 / 搜索对话"), prefs.text("Jump to conversations or run commands", zh: "快速跳转历史对话或执行操作")),
      ("⌘F", prefs.text("Find in Conversation", zh: "在当前对话内查找"), prefs.text("Search messages and code blocks", zh: "高亮定位当前对话中的正文和代码")),
      ("⌘,", prefs.text("Open Settings", zh: "打开 / 关闭设置中心"), prefs.text("Toggle full Settings workspace in-window", zh: "在主窗口内一键打开或返回设置中心")),
      ("⌥⌘S", prefs.text("Toggle Sidebar", zh: "展开 / 收起左侧栏"), prefs.text("Focus cleanly on the active conversation", zh: "进入沉浸式阅读与对话模式")),
      ("⌥⌘B", prefs.text("Toggle Workspace Inspector", zh: "展开 / 收起右侧工作区面板"), prefs.text("Browse local files, artifact previews, and details", zh: "浏览本地文件、交互预览与会话元信息")),
      ("⌥⌘T", prefs.text("Toggle Workspace Terminal", zh: "打开 / 切换工作区终端"), prefs.text("Run shell commands in the active workspace folder", zh: "在当前工作区目录中交互式运行终端命令")),
      ("⌘1 – ⌘9", prefs.text("Jump to Pinned / Recent Chat", zh: "快速切换置顶/最近对话"), prefs.text("Instant keyboard switching between top threads", zh: "键盘一键切换前 9 个对话")),
      ("⌘V", prefs.text("Paste Clipboard Screenshot", zh: "粘贴剪贴板截图"), prefs.text("Attach screenshots directly into composer", zh: "在输入框直接粘贴图片附件")),
      ("⌘+ / ⌘- / ⌘0", prefs.text("Adjust Font Size", zh: "放大 / 缩小 / 重置字号"), prefs.text("Scale transcript typography smoothly", zh: "实时调节消息与代码字号")),
      ("@ / /", prefs.text("Mention Context & Slash Prompts", zh: "引用上下文与斜杠命令"), prefs.text("Reference workspace files, chats, skills, MCP, or custom prompt templates", zh: "在输入框引用工作区文件、历史对话、技能、MCP 或自定义提示词模板")),
      ("Esc", prefs.text("Stop Generation / Close Settings", zh: "停止生成 / 返回对话"), prefs.text("Interrupt active streaming reply or exit settings", zh: "中止流式回复或从设置返回对话")),
    ]
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        SettingsPageHeader(
          title: prefs.text("Keyboard Shortcuts", zh: "快捷键"),
          subtitle: prefs.text("Native macOS keyboard workflows for speed and focus.", zh: "贴合 macOS 操作直觉的全局与对话快捷键。")
        )
        DCSectionCard {
          VStack(spacing: 8) {
            ForEach(rows, id: \.0) { shortcut, title, detail in
              HStack {
                VStack(alignment: .leading, spacing: 1.5) {
                  Text(verbatim: title).font(.system(size: 13, weight: .medium))
                  Text(verbatim: detail).font(.caption).foregroundStyle(ChatPalette.secondaryText)
                }
                Spacer()
                ShortcutCap(shortcut)
              }
              if shortcut != rows.last?.0 { Divider().opacity(0.45) }
            }
          }
        }
      }
      .padding(24)
    }
  }
}

// MARK: - About

private struct AboutSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @State private var copiedDiagnostics = false

  private var appVersion: String {
    Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "Dev"
  }

  private var archName: String {
    #if arch(arm64)
    return "Apple Silicon (arm64)"
    #else
    return "Intel (x86_64)"
    #endif
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        HStack(spacing: 14) {
          DeepChatLogoView(size: 52)
            .shadow(color: ChatPalette.ambientShadow, radius: 6, y: 2)
          VStack(alignment: .leading, spacing: 3) {
            Text("DeepChat for macOS").font(.title2.weight(.semibold))
            Text(verbatim: prefs.text(
              "Version \(appVersion) · Native SwiftUI + Rust Dim Host",
              zh: "版本 \(appVersion) · 原生 SwiftUI + Rust Dim 引擎"
            ))
              .font(.callout).foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          DCOutlineButton(
            title: copiedDiagnostics
              ? prefs.text("Copied!", zh: "已复制诊断信息")
              : prefs.text("Copy Diagnostics", zh: "复制系统诊断"),
            icon: copiedDiagnostics ? "checkmark" : "doc.on.doc"
          ) {
            copyDiagnostics()
          }
        }

        DCSectionCard(prefs.text("Runtime Environment", zh: "运行环境")) {
          VStack(spacing: 10) {
            aboutRow(prefs.text("Architecture", zh: "处理器架构"), archName)
            Divider().opacity(0.45)
            aboutRow("macOS", ProcessInfo.processInfo.operatingSystemVersionString)
            Divider().opacity(0.45)
            aboutRow(prefs.text("Command Shell", zh: "当前 Shell"), AppPreferences.resolvedCommandShellPath(preference: prefs.commandShell))
            Divider().opacity(0.45)
            HStack {
              Text(verbatim: prefs.text("Host Engine", zh: "本地宿主状态"))
                .font(.system(size: 13)).foregroundStyle(ChatPalette.secondaryText)
              Spacer()
              HStack(spacing: 6) {
                Circle()
                  .fill(store.ready ? ChatPalette.success : ChatPalette.danger)
                  .frame(width: 7, height: 7)
                Text(verbatim: store.ready
                  ? prefs.text("Connected (deepchat-dim-host)", zh: "已连接 (deepchat-dim-host)")
                  : prefs.text("Disconnected", zh: "未连接"))
                  .font(.system(size: 13, weight: .medium))
              }
            }
            if !store.ready {
              HStack {
                if let err = store.error {
                  Text(verbatim: err).font(.caption).foregroundStyle(ChatPalette.danger)
                }
                Spacer()
                DCPrimaryButton(title: prefs.text("Reconnect Host", zh: "重新连接宿主"), icon: "arrow.clockwise") {
                  Task { await store.reconnect() }
                }
              }
            }
          }
        }

        DCSectionCard(prefs.text("Links & Local Data", zh: "项目链接与本地数据")) {
          VStack(spacing: 12) {
            HStack(spacing: 8) {
              DCOutlineButton(title: "GitHub", icon: "link") {
                if let url = URL(string: "https://github.com/ThinkInAIXYZ/deepchat") {
                  NSWorkspace.shared.open(url)
                }
              }
              DCOutlineButton(title: prefs.text("Documentation", zh: "使用文档"), icon: "book") {
                if let url = URL(string: "https://deepchat.thinkinai.xyz") {
                  NSWorkspace.shared.open(url)
                }
              }
              DCOutlineButton(title: prefs.text("Open Data & Privacy →", zh: "前往数据与备份 →"), icon: "externaldrive") {
                SettingsRouter.shared.open(.data)
              }
              Spacer()
            }
            Divider().opacity(0.45)
            HStack {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text("Native Profile Directory", zh: "原生配置目录")).font(.system(size: 13, weight: .medium))
                if let path = try? LocalHost.profileURL().path {
                  Text(verbatim: (path as NSString).abbreviatingWithTildeInPath)
                    .font(.caption.monospaced()).foregroundStyle(ChatPalette.secondaryText)
                    .lineLimit(1).truncationMode(.middle)
                }
              }
              Spacer()
              DCOutlineButton(title: prefs.text("Reveal in Finder", zh: "在访达中打开"), icon: "folder") {
                if let url = try? LocalHost.profileURL() {
                  NSWorkspace.shared.activateFileViewerSelecting([url])
                }
              }
            }
          }
        }
      }
      .padding(24)
    }
  }

  private func copyDiagnostics() {
    let summary = """
      DeepChat for macOS \(appVersion)
      Architecture: \(archName)
      macOS: \(ProcessInfo.processInfo.operatingSystemVersionString)
      Host Connected: \(store.ready)
      Providers: \(store.providers.count) selectable models
      Agents: \(store.agents.count) DeepChat, \(store.acp.selectableAgents.count) ACP
      Shell: \(AppPreferences.resolvedCommandShellPath(preference: prefs.commandShell))
      Proxy Mode: \(prefs.proxyMode.rawValue)
      """
    let pb = NSPasteboard.general
    pb.clearContents()
    pb.setString(summary, forType: .string)
    copiedDiagnostics = true
  }

  private func aboutRow(_ label: String, _ value: String) -> some View {
    HStack {
      Text(verbatim: label).font(.system(size: 13)).foregroundStyle(ChatPalette.secondaryText)
      Spacer()
      Text(verbatim: value).font(.system(size: 13, weight: .medium))
    }
  }
}
