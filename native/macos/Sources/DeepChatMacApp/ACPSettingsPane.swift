import AppKit
import DeepChatDesign
import SwiftUI

/// Full Electron-parity ACP Settings workspace (`src/renderer/settings/components/AcpSettings.vue`):
/// - Global ACP toggle
/// - Official 47-agent ACP Registry Store modal (search, filter, live online refresh, 1-click Binary/NPX/UVX install)
/// - Installed ACP Agents list + 2nd-level Agent Detail page (command preview, KEY=VALUE env overrides, real handshake check, repair, uninstall)
/// - Custom / Manual ACP Agents CRUD (name, command + browse, args, env, enabled, handshake check)
struct ACPSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var registry = ACPRegistryStore.shared
  var onStartChatWithACP: ((ACPSelectableAgent) -> Void)? = nil

  @State private var selectedRegistryAgentID: String?
  @State private var showsRegistryCatalog = false
  @State private var manualSectionExpanded = true
  @State private var editingManualAgent: ACPManualAgent?
  @State private var creatingManualAgent = false
  @State private var deletingManualAgent: ACPManualAgent?
  @State private var uninstallingRegistryAgent: ACPRegistryEntry?
  @State private var checkingManualID: String?
  @State private var checkProgress: Progress?
  @State private var manualCheckResults: [String: ACPCheckProbeResult] = [:]

  private static let featuredAgentIDs = [
    "claude-acp", "codex-acp", "gemini", "kimi-code",
    "minimax-code", "opencode", "cursor", "qwen-code",
  ]

  private var selectedRegistryEntry: ACPRegistryEntry? {
    guard let id = selectedRegistryAgentID else { return nil }
    return registry.catalog.first { $0.id == id }
  }

  var body: some View {
    Group {
      if let entry = selectedRegistryEntry {
        ACPRegistryAgentDetailView(
          entry: entry,
          prefs: prefs,
          registry: registry,
          onBack: { selectedRegistryAgentID = nil },
          onRequestUninstall: { uninstallingRegistryAgent = entry },
          onStartChat: onStartChatWithACP
        )
      } else {
        overviewScrollView
      }
    }
    .onAppear { registry.loadIfNeeded() }
    .onDisappear { checkProgress?.cancel() }
    .sheet(isPresented: $showsRegistryCatalog) {
      ACPRegistryCatalogSheet(prefs: prefs, registry: registry)
        .chatIsChinese(prefs.isChinese)
    }
    .sheet(isPresented: $creatingManualAgent) {
      ACPManualAgentEditorSheet(
        existing: nil,
        prefs: prefs,
        onSave: { draft in
          registry.saveManualAgent(draft)
          creatingManualAgent = false
        },
        onCancel: { creatingManualAgent = false }
      )
      .chatIsChinese(prefs.isChinese)
    }
    .sheet(item: $editingManualAgent) { existing in
      ACPManualAgentEditorSheet(
        existing: existing,
        prefs: prefs,
        onSave: { draft in
          registry.saveManualAgent(draft)
          editingManualAgent = nil
        },
        onCancel: { editingManualAgent = nil }
      )
      .chatIsChinese(prefs.isChinese)
    }
    .confirmationDialog(
      prefs.text("Uninstall ACP Agent?", zh: "确认卸载此 ACP 智能体？"),
      isPresented: Binding(
        get: { uninstallingRegistryAgent != nil },
        set: { if !$0 { uninstallingRegistryAgent = nil } }
      ),
      titleVisibility: .visible,
      presenting: uninstallingRegistryAgent
    ) { entry in
      Button(prefs.text("Uninstall", zh: "卸载"), role: .destructive) {
        registry.uninstallRegistryAgent(entry)
        if selectedRegistryAgentID == entry.id { selectedRegistryAgentID = nil }
        uninstallingRegistryAgent = nil
      }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) { uninstallingRegistryAgent = nil }
    } message: { entry in
      Text(verbatim: prefs.text(
        "This removes \(entry.name) from installed ACP agents and deletes any downloaded binary files.",
        zh: "将从已安装的 ACP 智能体中移除「\(entry.name)」，并清理其下载的本地二进制文件。"
      ))
    }
    .confirmationDialog(
      prefs.text("Delete Custom ACP Agent?", zh: "确认删除此自定义 ACP 智能体？"),
      isPresented: Binding(
        get: { deletingManualAgent != nil },
        set: { if !$0 { deletingManualAgent = nil } }
      ),
      titleVisibility: .visible,
      presenting: deletingManualAgent
    ) { agent in
      Button(prefs.text("Delete", zh: "删除"), role: .destructive) {
        registry.deleteManualAgent(id: agent.id)
        deletingManualAgent = nil
      }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) { deletingManualAgent = nil }
    } message: { agent in
      Text(verbatim: prefs.text(
        "Remove custom ACP agent “\(agent.name)”? Existing chat history is preserved.",
        zh: "移除自定义 ACP 智能体「\(agent.name)」？已有对话记录不会被删除。"
      ))
    }
  }

  private var overviewScrollView: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Page Header
        HStack(alignment: .top, spacing: 14) {
          VStack(alignment: .leading, spacing: 4) {
            Text(verbatim: prefs.text("ACP Agents", zh: "ACP 智能体"))
              .font(.system(size: 20, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
            Text(verbatim: prefs.text(
              "Install and run Agent Client Protocol (ACP) coding agents such as Claude Agent, Codex, Gemini CLI, Kimi Code, and custom stdio agents.",
              zh: "安装并管理遵循 Agent Client Protocol（ACP）协议的外部智能体，如 Claude Agent、Codex、Gemini CLI、Kimi Code 及自定义命令行智能体。"
            ))
            .font(.system(size: 12.5))
            .foregroundStyle(ChatPalette.secondaryText)
            .fixedSize(horizontal: false, vertical: true)
          }
          Spacer(minLength: 12)
          DCPrimaryButton(
            title: prefs.text("Install from ACP Registry", zh: "从 ACP 商店安装"),
            icon: "arrow.down.circle",
            disabled: !registry.acpEnabled
          ) {
            showsRegistryCatalog = true
          }
        }

        if let err = registry.statusError, !err.isEmpty {
          HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
              .foregroundStyle(ChatPalette.danger)
            Text(verbatim: err)
              .font(.system(size: 12))
              .foregroundStyle(ChatPalette.danger)
            Spacer()
            Button(prefs.text("Dismiss", zh: "关闭")) { registry.statusError = nil }
              .buttonStyle(.plain)
              .font(.system(size: 11.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
          }
          .padding(11)
          .background(ChatPalette.dangerSoft, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        }

        // Global Enable Toggle Card
        DCSectionCard {
          HStack(spacing: 12) {
            ZStack {
              RoundedRectangle(cornerRadius: 9, style: .continuous)
                .fill(registry.acpEnabled ? ChatPalette.accentSoft : ChatPalette.mutedSurface)
              Image(systemName: "bolt.horizontal.circle.fill")
                .font(.system(size: 16))
                .foregroundStyle(registry.acpEnabled ? Color.accentColor : ChatPalette.secondaryText)
            }
            .frame(width: 34, height: 34)

            VStack(alignment: .leading, spacing: 2) {
              HStack(spacing: 8) {
                Text(verbatim: prefs.text("Enable ACP Agents", zh: "启用 ACP 智能体"))
                  .font(.system(size: 13.5, weight: .semibold))
                  .foregroundStyle(ChatPalette.text)
                if registry.acpEnabled {
                  DCCapsuleBadge(
                    text: prefs.text(
                      "\(registry.catalog.count) in Registry",
                      zh: "商店共 \(registry.catalog.count) 个"
                    ),
                    tint: ChatPalette.secondaryText,
                    bg: ChatPalette.mutedSurface
                  )
                }
              }
              Text(verbatim: prefs.text(
                "Enabled ACP agents appear in New Chat’s agent selector and run in your chosen workspace folder.",
                zh: "启用后的 ACP 智能体会出现在新建对话的智能体列表中，并在你选择的工作区目录内运行。"
              ))
              .font(.system(size: 11.5))
              .foregroundStyle(ChatPalette.secondaryText)
            }
            Spacer()
            Toggle("", isOn: Binding(
              get: { registry.acpEnabled },
              set: { registry.setACPEnabled($0) }
            ))
            .labelsHidden()
            .toggleStyle(.switch)
            .controlSize(.small)
          }
        }

        if registry.acpEnabled {
          installedRegistrySection
          customManualSection
        } else {
          DCSectionCard {
            HStack(spacing: 10) {
              Image(systemName: "info.circle")
                .foregroundStyle(ChatPalette.secondaryText)
              Text(verbatim: prefs.text(
                "Enable ACP Agents above to browse the official ACP Registry or configure custom ACP agents.",
                zh: "请先在上方开启「启用 ACP 智能体」，即可浏览官方 ACP 商店或配置自定义 ACP 智能体。"
              ))
              .font(.system(size: 12.5))
              .foregroundStyle(ChatPalette.secondaryText)
            }
          }
        }
      }
      .padding(24)
      .frame(maxWidth: 880, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .top)
    }
  }

  // MARK: - Installed Registry Agents Section

  private var installedRegistrySection: some View {
    let installed = registry.installedRegistryAgents
    return DCSectionCard(
      prefs.text("Installed ACP Agents (\(installed.count))", zh: "已安装的 ACP 智能体（\(installed.count)）")
    ) {
      if installed.isEmpty {
        VStack(alignment: .leading, spacing: 14) {
          HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
              Text(verbatim: prefs.text("No ACP agents installed yet", zh: "尚未安装任何 ACP 智能体"))
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
              Text(verbatim: prefs.text(
                "Install directly from the official ACP Registry below, or browse all \(registry.catalog.count) supported agents.",
                zh: "可以直接一键安装下方热门官方智能体，或打开 ACP 商店浏览全部 \(registry.catalog.count) 个智能体。"
              ))
              .font(.system(size: 12))
              .foregroundStyle(ChatPalette.secondaryText)
            }
            Spacer()
            DCOutlineButton(title: prefs.text("Browse All (\(registry.catalog.count))", zh: "浏览全部（\(registry.catalog.count)）")) {
              showsRegistryCatalog = true
            }
          }

          let featured = Self.featuredAgentIDs.compactMap { id in registry.catalog.first { $0.id == id } }
          if !featured.isEmpty {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 280), spacing: 10)], spacing: 10) {
              ForEach(featured) { entry in
                featuredQuickInstallCard(entry)
              }
            }
          }
        }
      } else {
        VStack(spacing: 0) {
          ForEach(Array(installed.enumerated()), id: \.element.id) { index, entry in
            installedRegistryRow(entry)
            if index < installed.count - 1 {
              Divider().opacity(0.45).padding(.vertical, 6)
            }
          }
        }
      }
    }
  }

  private func featuredQuickInstallCard(_ entry: ACPRegistryEntry) -> some View {
    let installing = registry.installingAgentIDs.contains(entry.id)
    let dist = registry.preferredDistributionType(for: entry)
    return HStack(spacing: 10) {
      ACPAgentIconView(agentId: entry.id, fallbackName: entry.name, size: 32, framed: true)
      VStack(alignment: .leading, spacing: 2) {
        HStack(spacing: 5) {
          Text(verbatim: entry.name)
            .font(.system(size: 12.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          if let dist {
            Text(verbatim: dist.rawValue.uppercased())
              .font(.system(size: 9, weight: .semibold))
              .foregroundStyle(ChatPalette.tertiaryText)
              .padding(.horizontal, 4.5)
              .padding(.vertical, 1)
              .background(ChatPalette.hoverFill, in: Capsule())
          }
        }
        Text(verbatim: entry.description ?? "v\(entry.version)")
          .font(.system(size: 11))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(1)
      }
      Spacer(minLength: 4)
      Button {
        Task { await registry.installRegistryAgent(entry) }
      } label: {
        if installing {
          ProgressView().controlSize(.mini).frame(width: 44, height: 24)
        } else {
          Text(verbatim: prefs.text("Install", zh: "安装"))
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(Color.accentColor)
            .padding(.horizontal, 9)
            .frame(height: 24)
            .background(ChatPalette.accentSoft, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        }
      }
      .buttonStyle(.plain)
      .disabled(installing)
    }
    .padding(10)
    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 10, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder.opacity(0.85), lineWidth: 1)
    }
  }

  private func installedRegistryRow(_ entry: ACPRegistryEntry) -> some View {
    let installState = registry.installState(for: entry.id)
    let isEnabled = registry.isRegistryAgentEnabled(entry.id)
    let isInstalling = registry.installingAgentIDs.contains(entry.id) || installState?.status == .installing
    let dist = installState?.distributionType ?? registry.preferredDistributionType(for: entry)

    return HStack(spacing: 12) {
      ACPAgentIconView(agentId: entry.id, fallbackName: entry.name, size: 34, framed: true)

      VStack(alignment: .leading, spacing: 3) {
        HStack(spacing: 6) {
          Text(verbatim: entry.name)
            .font(.system(size: 13.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: "v\(entry.version)")
            .font(.system(size: 11, design: .monospaced))
            .foregroundStyle(ChatPalette.tertiaryText)
          if let dist {
            DCCapsuleBadge(
              text: dist.rawValue.uppercased(),
              tint: ChatPalette.secondaryText,
              bg: ChatPalette.mutedSurface
            )
          }
          if isInstalling {
            DCCapsuleBadge(
              text: prefs.text("Installing…", zh: "安装中…"),
              tint: Color.accentColor,
              bg: ChatPalette.accentSoft
            )
          } else if installState?.status == .error {
            DCCapsuleBadge(
              text: prefs.text("Needs Repair", zh: "需修复"),
              tint: ChatPalette.danger,
              bg: ChatPalette.dangerSoft
            )
          }
        }
        Text(verbatim: entry.description ?? registry.previewCommand(for: entry))
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(1)
      }

      Spacer(minLength: 8)

      Toggle("", isOn: Binding(
        get: { isEnabled },
        set: { registry.setRegistryAgentEnabled(entry, enabled: $0) }
      ))
      .labelsHidden()
      .toggleStyle(.switch)
      .controlSize(.small)
      .disabled(isInstalling)

      Button {
        selectedRegistryAgentID = entry.id
      } label: {
        HStack(spacing: 4) {
          Text(verbatim: prefs.text("Settings", zh: "设置"))
            .font(.system(size: 12, weight: .medium))
          Image(systemName: "chevron.right")
            .font(.system(size: 10, weight: .semibold))
        }
        .foregroundStyle(ChatPalette.secondaryText)
        .padding(.horizontal, 9)
        .frame(height: 26)
        .background(ChatPalette.hoverFill.opacity(0.6), in: RoundedRectangle(cornerRadius: 6.5, style: .continuous))
      }
      .buttonStyle(.plain)
    }
    .padding(.vertical, 4)
  }

  // MARK: - Custom / Manual ACP Agents Section

  private var customManualSection: some View {
    DCSectionCard {
      VStack(alignment: .leading, spacing: 12) {
        HStack(alignment: .center, spacing: 10) {
          Button {
            manualSectionExpanded.toggle()
          } label: {
            HStack(spacing: 6) {
              Image(systemName: manualSectionExpanded ? "chevron.down" : "chevron.right")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(ChatPalette.tertiaryText)
                .frame(width: 12)
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: prefs.text(
                  "Custom ACP Agents (\(registry.manualAgents.count))",
                  zh: "自定义 ACP 智能体（\(registry.manualAgents.count)）"
                ))
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
                Text(verbatim: prefs.text(
                  "Configure local or custom CLI commands that speak ACP v1 over stdio (supports command, args, and env).",
                  zh: "添加任意支持通过 stdio 运行 ACP v1 协议的自定义命令行智能体（支持启动参数与环境变量）。"
                ))
                .font(.system(size: 11.5))
                .foregroundStyle(ChatPalette.secondaryText)
              }
            }
            .contentShape(Rectangle())
          }
          .buttonStyle(.plain)

          Spacer()

          DCOutlineButton(
            title: prefs.text("Add Custom Agent", zh: "添加自定义智能体"),
            icon: "plus"
          ) {
            creatingManualAgent = true
          }
        }

        if manualSectionExpanded {
          if registry.manualAgents.isEmpty {
            Text(verbatim: prefs.text(
              "No custom ACP agents configured yet. Click “Add Custom Agent” to register a local CLI or npx/uvx wrapper.",
              zh: "尚未添加自定义 ACP 智能体，点击「添加自定义智能体」即可配置本地命令、参数与环境变量。"
            ))
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.tertiaryText)
            .padding(.vertical, 8)
          } else {
            Divider().opacity(0.45)
            VStack(spacing: 10) {
              ForEach(registry.manualAgents) { agent in
                manualAgentCard(agent)
              }
            }
          }
        }
      }
    }
  }

  private func manualAgentCard(_ agent: ACPManualAgent) -> some View {
    let isChecking = checkingManualID == agent.id
    let probe = manualCheckResults[agent.id]
    let fullCommand = ([agent.command] + (agent.args ?? [])).joined(separator: " ")

    return VStack(alignment: .leading, spacing: 10) {
      HStack(alignment: .center, spacing: 10) {
        ACPAgentIconView(agentId: agent.icon, fallbackName: agent.name, size: 30, framed: true)
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: agent.name)
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: fullCommand)
            .font(.system(size: 11, design: .monospaced))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(1)
            .truncationMode(.middle)
        }
        Spacer()
        Toggle("", isOn: Binding(
          get: { agent.enabled },
          set: { registry.setManualAgentEnabled(id: agent.id, enabled: $0) }
        ))
        .labelsHidden()
        .toggleStyle(.switch)
        .controlSize(.small)
      }

      if let env = agent.env, !env.isEmpty {
        Text(verbatim: prefs.text(
          "Env keys: \(env.keys.sorted().joined(separator: ", "))",
          zh: "已配置环境变量：\(env.keys.sorted().joined(separator: ", "))"
        ))
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.tertiaryText)
      }

      if let probe {
        probeFeedbackRow(probe)
      }

      HStack(spacing: 8) {
        DCOutlineButton(
          title: isChecking
            ? prefs.text("Cancel Check", zh: "取消检测")
            : prefs.text("Check Connection", zh: "检测连接"),
          icon: isChecking ? "xmark" : "checkmark.shield",
          loading: false
        ) {
          if isChecking {
            checkProgress?.cancel()
            checkingManualID = nil
          } else {
            runManualCheck(agent)
          }
        }
        DCOutlineButton(title: prefs.text("Edit", zh: "编辑"), icon: "pencil") {
          editingManualAgent = agent
        }
        if agent.enabled, let onStartChatWithACP {
          DCOutlineButton(title: prefs.text("New Chat", zh: "新建对话"), icon: "bubble.left") {
            let selectable = ACPSelectableAgent(
              id: ACPRegistryStore.stableUUID(for: "manual:\(agent.id)"),
              rawAgentId: agent.id,
              name: agent.name,
              iconAgentId: agent.icon,
              subtitle: fullCommand,
              isRegistry: false,
              legacyExecutable: nil
            )
            onStartChatWithACP(selectable)
          }
        }
        Spacer()
        DCOutlineButton(title: prefs.text("Delete", zh: "删除"), icon: "trash", destructive: true) {
          deletingManualAgent = agent
        }
      }
    }
    .padding(12)
    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 10, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder.opacity(0.85), lineWidth: 1)
    }
  }

  private func runManualCheck(_ agent: ACPManualAgent) {
    checkProgress?.cancel()
    manualCheckResults.removeValue(forKey: agent.id)
    do {
      let spec = try registry.resolveLaunchSpec(forManual: agent, cwd: nil)
      checkingManualID = agent.id
      checkProgress = LocalACPSession.checkSpec(spec) { result in
        checkingManualID = nil
        checkProgress = nil
        manualCheckResults[agent.id] = result
      }
    } catch {
      manualCheckResults[agent.id] = .failed(error.localizedDescription)
    }
  }

  @ViewBuilder
  private func probeFeedbackRow(_ probe: ACPCheckProbeResult) -> some View {
    switch probe {
    case .ready(let name, let ver):
      let info = [name, ver.map { "v\($0)" }].compactMap { $0 }.joined(separator: " ")
      HStack(spacing: 6) {
        Image(systemName: "checkmark.circle.fill").foregroundStyle(ChatPalette.success)
        Text(verbatim: info.isEmpty
          ? prefs.text("ACP v1 handshake succeeded.", zh: "ACP v1 协议握手成功。")
          : prefs.text("ACP v1 handshake succeeded (\(info)).", zh: "ACP v1 协议握手成功（\(info)）。"))
          .font(.system(size: 11.5, weight: .medium))
          .foregroundStyle(ChatPalette.success)
      }
    case .timedOut:
      HStack(spacing: 6) {
        Image(systemName: "clock.badge.exclamationmark").foregroundStyle(ChatPalette.warning)
        Text(verbatim: prefs.text("Handshake timed out. First-time npx/uvx downloads may need another try.", zh: "连接握手超时，首次使用 npx/uvx 下载依赖可能需要稍等或重试。"))
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.warning)
      }
    case .cancelled:
      Text(verbatim: prefs.text("Check cancelled.", zh: "已取消检测。"))
        .font(.system(size: 11.5))
        .foregroundStyle(ChatPalette.secondaryText)
    case .failed(let msg):
      HStack(spacing: 6) {
        Image(systemName: "xmark.octagon.fill").foregroundStyle(ChatPalette.danger)
        Text(verbatim: msg)
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.danger)
      }
    }
  }
}

// MARK: - Second-Level Registry Agent Detail Page (Matches Electron AcpSettings.vue Detail View)

private struct ACPRegistryAgentDetailView: View {
  let entry: ACPRegistryEntry
  @ObservedObject var prefs: AppPreferences
  @ObservedObject var registry: ACPRegistryStore
  let onBack: () -> Void
  let onRequestUninstall: () -> Void
  var onStartChat: ((ACPSelectableAgent) -> Void)?

  @State private var envText = ""
  @State private var envError: String?
  @State private var envSavedNotice = false
  @State private var copiedCommand = false
  @State private var checkProgress: Progress?
  @State private var checkResult: ACPCheckProbeResult?

  private var installState: ACPAgentInstallState? { registry.installState(for: entry.id) }
  private var isEnabled: Bool { registry.isRegistryAgentEnabled(entry.id) }
  private var isInstalling: Bool { registry.installingAgentIDs.contains(entry.id) }
  private var distType: ACPDistributionType? {
    installState?.distributionType ?? registry.preferredDistributionType(for: entry)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Navigation Bar
        HStack {
          Button(action: onBack) {
            HStack(spacing: 5) {
              Image(systemName: "chevron.left").font(.system(size: 11.5, weight: .semibold))
              Text(verbatim: prefs.text("Back to ACP Agents", zh: "返回 ACP 智能体"))
                .font(.system(size: 12.5, weight: .medium))
            }
            .foregroundStyle(ChatPalette.secondaryText)
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(ChatPalette.hoverFill.opacity(0.6), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
          }
          .buttonStyle(.plain)

          Spacer()

          if isEnabled, registry.isReadyInstalled(entry), let onStartChat {
            DCPrimaryButton(title: prefs.text("Start Chat", zh: "发起对话"), icon: "bubble.left.and.bubble.right") {
              let selectable = ACPSelectableAgent(
                id: ACPRegistryStore.stableUUID(for: "registry:\(entry.id)"),
                rawAgentId: entry.id,
                name: entry.name,
                iconAgentId: entry.id,
                subtitle: registry.previewCommand(for: entry),
                isRegistry: true,
                legacyExecutable: nil
              )
              onStartChat(selectable)
            }
          }
        }

        // Agent Hero Card
        DCSectionCard {
          HStack(alignment: .top, spacing: 14) {
            ACPAgentIconView(agentId: entry.id, fallbackName: entry.name, size: 46, framed: true)
            VStack(alignment: .leading, spacing: 5) {
              HStack(spacing: 8) {
                Text(verbatim: entry.name)
                  .font(.system(size: 18, weight: .semibold))
                  .foregroundStyle(ChatPalette.text)
                Text(verbatim: "v\(entry.version)")
                  .font(.system(size: 12, design: .monospaced))
                  .foregroundStyle(ChatPalette.tertiaryText)
                if let distType {
                  DCCapsuleBadge(text: distType.rawValue.uppercased(), tint: Color.accentColor, bg: ChatPalette.accentSoft)
                }
              }
              if let desc = entry.description, !desc.isEmpty {
                Text(verbatim: desc)
                  .font(.system(size: 12.5))
                  .foregroundStyle(ChatPalette.secondaryText)
                  .fixedSize(horizontal: false, vertical: true)
              }
              if let repo = entry.repository, let url = URL(string: repo) {
                Link(destination: url) {
                  HStack(spacing: 4) {
                    Text(verbatim: prefs.text("Repository", zh: "项目主页"))
                    Image(systemName: "arrow.up.right.square").font(.system(size: 10.5))
                  }
                  .font(.system(size: 11.5, weight: .medium))
                }
                .padding(.top, 2)
              }
            }
            Spacer()
            Toggle("", isOn: Binding(
              get: { isEnabled },
              set: { registry.setRegistryAgentEnabled(entry, enabled: $0) }
            ))
            .labelsHidden()
            .toggleStyle(.switch)
            .controlSize(.small)
          }
        }

        // Metadata & Launch Spec Card
        DCSectionCard(prefs.text("Launch Configuration", zh: "启动配置")) {
          VStack(alignment: .leading, spacing: 10) {
            metaRow(prefs.text("Agent ID", zh: "智能体 ID"), entry.id)
            Divider().opacity(0.45)
            metaRow(prefs.text("Version", zh: "版本号"), "v\(entry.version)")
            Divider().opacity(0.45)
            HStack(alignment: .center, spacing: 8) {
              Text(verbatim: prefs.text("Command", zh: "启动命令"))
                .font(.system(size: 12))
                .foregroundStyle(ChatPalette.secondaryText)
                .frame(width: 90, alignment: .leading)
              Text(verbatim: registry.previewCommand(for: entry))
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(ChatPalette.text)
                .textSelection(.enabled)
                .lineLimit(2)
              Spacer()
              Button {
                NSPasteboard.general.clearContents()
                _ = NSPasteboard.general.setString(registry.previewCommand(for: entry), forType: .string)
                copiedCommand = true
                DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { copiedCommand = false }
              } label: {
                Image(systemName: copiedCommand ? "checkmark" : "doc.on.doc")
                  .font(.system(size: 11.5))
                  .foregroundStyle(copiedCommand ? ChatPalette.success : ChatPalette.secondaryText)
                  .frame(width: 24, height: 24)
              }
              .buttonStyle(.plain)
              .help(prefs.text("Copy command", zh: "复制命令"))
            }
            if let dir = installState?.installDir, !dir.isEmpty {
              Divider().opacity(0.45)
              metaRow(prefs.text("Install Path", zh: "安装目录"), (dir as NSString).abbreviatingWithTildeInPath)
            }
            if let err = installState?.error, !err.isEmpty {
              Divider().opacity(0.45)
              Text(verbatim: err)
                .font(.system(size: 11.5))
                .foregroundStyle(ChatPalette.danger)
            }
          }
        }

        // Environment Variable Overrides Card
        DCSectionCard(prefs.text("Environment Variable Overrides", zh: "环境变量覆盖")) {
          VStack(alignment: .leading, spacing: 10) {
            Text(verbatim: prefs.text(
              "One KEY=VALUE per line (e.g. ANTHROPIC_API_KEY, OPENAI_API_KEY, HTTP_PROXY). Overrides apply only to this agent.",
              zh: "每行填写一项 KEY=VALUE（例如 API Key、代理地址或自定义模型端点），仅对当前智能体生效。"
            ))
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.secondaryText)

            TextEditor(text: $envText)
              .font(.system(size: 12, design: .monospaced))
              .frame(height: 100)
              .padding(6)
              .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
              .overlay {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                  .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
              }
              .onChange(of: envText) { _ in
                envError = nil
                envSavedNotice = false
              }

            if let envError {
              Text(verbatim: envError)
                .font(.system(size: 11.5))
                .foregroundStyle(ChatPalette.danger)
            } else if envSavedNotice {
              Text(verbatim: prefs.text("Saved environment overrides.", zh: "环境变量已保存。"))
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(ChatPalette.success)
            }

            HStack(spacing: 8) {
              DCPrimaryButton(title: prefs.text("Save Env", zh: "保存环境变量"), icon: "checkmark") {
                let parsed = ACPRegistryStore.parseEnvText(envText)
                if let err = parsed.error {
                  envError = err
                } else {
                  registry.saveEnvOverride(for: entry.id, env: parsed.env)
                  envSavedNotice = true
                }
              }
              DCOutlineButton(title: prefs.text("Clear", zh: "清空")) {
                envText = ""
                registry.saveEnvOverride(for: entry.id, env: [:])
                envSavedNotice = true
              }
            }
          }
        }

        // Diagnostics & Maintenance Card
        DCSectionCard(prefs.text("Connection & Maintenance", zh: "连接检测与维护")) {
          VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
              DCOutlineButton(
                title: checkProgress != nil
                  ? prefs.text("Cancel Check", zh: "取消检测")
                  : prefs.text("Check ACP Connection", zh: "检测 ACP 连接"),
                icon: checkProgress != nil ? "xmark" : "checkmark.shield"
              ) {
                if checkProgress != nil {
                  checkProgress?.cancel()
                  checkProgress = nil
                } else {
                  runHandshakeCheck()
                }
              }

              if distType == .binary {
                DCOutlineButton(
                  title: isInstalling
                    ? prefs.text("Repairing…", zh: "修复中…")
                    : prefs.text("Repair / Reinstall", zh: "修复 / 重新安装"),
                  icon: "wrench.and.screwdriver",
                  loading: isInstalling
                ) {
                  Task { await registry.installRegistryAgent(entry, repair: true) }
                }
              }

              Spacer()

              DCOutlineButton(
                title: prefs.text("Uninstall", zh: "卸载"),
                icon: "trash",
                destructive: true,
                action: onRequestUninstall
              )
            }

            if checkProgress != nil {
              HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(verbatim: prefs.text(
                  "Testing ACP v1 initialize handshake… (first-time npx/uvx run may download package)",
                  zh: "正在执行 ACP v1 初始化握手检测…（首次使用 npx/uvx 可能需要下载运行包）"
                ))
                .font(.system(size: 11.5))
                .foregroundStyle(ChatPalette.secondaryText)
              }
            } else if let checkResult {
              detailProbeResult(checkResult)
            }
          }
        }
      }
      .padding(24)
      .frame(maxWidth: 860, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .top)
    }
    .onAppear {
      envText = ACPRegistryStore.formatEnvText(registry.envOverride(for: entry.id))
    }
    .onDisappear { checkProgress?.cancel() }
  }

  private func metaRow(_ label: String, _ value: String) -> some View {
    HStack(spacing: 8) {
      Text(verbatim: label)
        .font(.system(size: 12))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: 90, alignment: .leading)
      Text(verbatim: value)
        .font(.system(size: 12, design: .monospaced))
        .foregroundStyle(ChatPalette.text)
        .textSelection(.enabled)
        .lineLimit(1)
        .truncationMode(.middle)
      Spacer()
    }
  }

  private func runHandshakeCheck() {
    checkResult = nil
    do {
      let spec = try registry.resolveLaunchSpec(forRegistry: entry, cwd: nil)
      checkProgress = LocalACPSession.checkSpec(spec) { result in
        checkProgress = nil
        checkResult = result
      }
    } catch {
      checkResult = .failed(error.localizedDescription)
    }
  }

  @ViewBuilder
  private func detailProbeResult(_ probe: ACPCheckProbeResult) -> some View {
    switch probe {
    case .ready(let name, let ver):
      let info = [name, ver.map { "v\($0)" }].compactMap { $0 }.joined(separator: " ")
      HStack(spacing: 6) {
        Image(systemName: "checkmark.circle.fill").foregroundStyle(ChatPalette.success)
        Text(verbatim: info.isEmpty
          ? prefs.text("Connected! Agent supports ACP v1.", zh: "连接成功！该智能体支持 ACP v1 协议。")
          : prefs.text("Connected! Agent supports ACP v1 (\(info)).", zh: "连接成功！该智能体支持 ACP v1 协议（\(info)）。"))
          .font(.system(size: 12, weight: .medium))
          .foregroundStyle(ChatPalette.success)
      }
    case .timedOut:
      HStack(spacing: 6) {
        Image(systemName: "clock.badge.exclamationmark").foregroundStyle(ChatPalette.warning)
        Text(verbatim: prefs.text("Connection check timed out.", zh: "连接握手超时，请检查网络或命令行依赖后重试。"))
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.warning)
      }
    case .cancelled:
      Text(verbatim: prefs.text("Connection check cancelled.", zh: "已取消检测。"))
        .font(.system(size: 12))
        .foregroundStyle(ChatPalette.secondaryText)
    case .failed(let msg):
      HStack(spacing: 6) {
        Image(systemName: "xmark.octagon.fill").foregroundStyle(ChatPalette.danger)
        Text(verbatim: msg)
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.danger)
      }
    }
  }
}

// MARK: - ACP Registry Store Modal Sheet (Matches Electron AcpSettings.vue registryDialog)

private struct ACPRegistryCatalogSheet: View {
  enum Filter: String, CaseIterable {
    case all, installed, notInstalled
  }

  @ObservedObject var prefs: AppPreferences
  @ObservedObject var registry: ACPRegistryStore
  @Environment(\.dismiss) private var dismiss

  @State private var searchQuery = ""
  @State private var filter: Filter = .all

  private var filteredAgents: [ACPRegistryEntry] {
    let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    return registry.catalog.filter { entry in
      let installed = registry.isInstalled(entry)
      switch filter {
      case .all: break
      case .installed: if !installed { return false }
      case .notInstalled: if installed { return false }
      }
      if q.isEmpty { return true }
      return entry.name.localizedStandardContains(q)
        || entry.id.localizedStandardContains(q)
        || (entry.description?.localizedStandardContains(q) ?? false)
    }
  }

  var body: some View {
    VStack(spacing: 0) {
      // Sheet Header
      VStack(alignment: .leading, spacing: 12) {
        HStack(alignment: .top, spacing: 12) {
          VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: prefs.text("ACP Agent Registry", zh: "ACP 官方智能体商店"))
              .font(.system(size: 17, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
            Text(verbatim: prefs.text(
              "Browse and install official Agent Client Protocol agents (v\(registry.manifestVersion)).",
              zh: "浏览并一键安装官方 ACP 协议智能体（清单 v\(registry.manifestVersion)）。"
            ))
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          Link(destination: ACPRegistryStore.registryLearnMoreURL) {
            HStack(spacing: 4) {
              Text(verbatim: prefs.text("Learn More", zh: "了解更多"))
              Image(systemName: "arrow.up.right.square").font(.system(size: 10.5))
            }
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
            .padding(.horizontal, 9)
            .frame(height: 28)
            .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
          }
          DCOutlineButton(
            title: prefs.text("Refresh", zh: "刷新商店"),
            icon: "arrow.clockwise",
            loading: registry.isRefreshingRegistry
          ) {
            Task { await registry.refreshRegistry() }
          }
          Button { dismiss() } label: {
            Image(systemName: "xmark")
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(width: 28, height: 28)
              .background(ChatPalette.hoverFill.opacity(0.6), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
          }
          .buttonStyle(.plain)
          .keyboardShortcut(.cancelAction)
        }

        DCSearchField(
          placeholder: prefs.text("Search \(registry.catalog.count) official ACP agents…", zh: "搜索全部 \(registry.catalog.count) 个官方 ACP 智能体…"),
          text: $searchQuery
        )

        HStack(spacing: 6) {
          filterPill(.all, title: prefs.text("All (\(registry.catalog.count))", zh: "全部（\(registry.catalog.count)）"))
          let installedCount = registry.installedRegistryAgents.count
          filterPill(.installed, title: prefs.text("Installed (\(installedCount))", zh: "已安装（\(installedCount)）"))
          filterPill(.notInstalled, title: prefs.text("Not Installed (\(max(registry.catalog.count - installedCount, 0)))", zh: "未安装（\(max(registry.catalog.count - installedCount, 0))）"))
          Spacer()
        }
      }
      .padding(18)
      .background(ChatPalette.canvas)

      Divider().opacity(0.6)

      // Catalog List
      if filteredAgents.isEmpty {
        VStack(spacing: 8) {
          Image(systemName: "magnifyingglass")
            .font(.system(size: 22, weight: .light))
            .foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: prefs.text("No matching ACP agents found", zh: "没有匹配的 ACP 智能体"))
            .font(.system(size: 13))
            .foregroundStyle(ChatPalette.secondaryText)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
      } else {
        ScrollView {
          LazyVStack(spacing: 10) {
            ForEach(filteredAgents) { entry in
              catalogAgentCard(entry)
            }
          }
          .padding(16)
        }
        .background(ChatPalette.canvas)
      }
    }
    .frame(width: 720, height: 580)
  }

  private func filterPill(_ value: Filter, title: String) -> some View {
    let selected = filter == value
    return Button {
      filter = value
    } label: {
      Text(verbatim: title)
        .font(.system(size: 11.5, weight: selected ? .semibold : .medium))
        .foregroundStyle(selected ? .white : ChatPalette.secondaryText)
        .padding(.horizontal, 11)
        .frame(height: 26)
        .background(
          selected ? Color.accentColor : ChatPalette.mutedSurface,
          in: Capsule()
        )
    }
    .buttonStyle(.plain)
  }

  private func catalogAgentCard(_ entry: ACPRegistryEntry) -> some View {
    let state = registry.installState(for: entry.id)
    let isInstalling = registry.installingAgentIDs.contains(entry.id) || state?.status == .installing
    let isReady = state?.status == .installed
    let hasError = state?.status == .error
    let dist = registry.preferredDistributionType(for: entry)

    return HStack(alignment: .top, spacing: 14) {
      ACPAgentIconView(agentId: entry.id, fallbackName: entry.name, size: 42, framed: true)

      VStack(alignment: .leading, spacing: 6) {
        HStack(alignment: .top, spacing: 10) {
          VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
              Text(verbatim: entry.name)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
              Text(verbatim: "v\(entry.version)")
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(ChatPalette.tertiaryText)
            }
            if let desc = entry.description, !desc.isEmpty {
              Text(verbatim: desc)
                .font(.system(size: 12))
                .foregroundStyle(ChatPalette.secondaryText)
                .lineLimit(2)
            }
          }

          Spacer(minLength: 8)

          if isReady {
            HStack(spacing: 5) {
              Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 11.5))
                .foregroundStyle(ChatPalette.success)
              Text(verbatim: prefs.text("Installed", zh: "已安装"))
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(ChatPalette.success)
            }
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(ChatPalette.success.opacity(0.12), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
          } else {
            DCPrimaryButton(
              title: isInstalling
                ? prefs.text("Installing…", zh: "安装中…")
                : hasError
                  ? prefs.text("Retry", zh: "重试")
                  : prefs.text("Install", zh: "安装"),
              icon: hasError ? "arrow.clockwise" : "arrow.down.circle",
              loading: isInstalling,
              disabled: dist == nil || isInstalling
            ) {
              Task { await registry.installRegistryAgent(entry, repair: hasError) }
            }
          }
        }

        HStack(spacing: 10) {
          Text(verbatim: "ID: \(entry.id)")
            .font(.system(size: 11, design: .monospaced))
            .foregroundStyle(ChatPalette.tertiaryText)
          if let dist {
            DCCapsuleBadge(
              text: dist.rawValue.uppercased(),
              tint: ChatPalette.secondaryText,
              bg: ChatPalette.mutedSurface
            )
          } else {
            DCCapsuleBadge(
              text: prefs.text("Unsupported Arch", zh: "不支持当前架构"),
              tint: ChatPalette.danger,
              bg: ChatPalette.dangerSoft
            )
          }
          if let repo = entry.repository, let url = URL(string: repo) {
            Link(destination: url) {
              HStack(spacing: 3) {
                Text(verbatim: prefs.text("Repository", zh: "仓库"))
                Image(systemName: "arrow.up.right.square").font(.system(size: 9.5))
              }
              .font(.system(size: 11))
              .foregroundStyle(ChatPalette.secondaryText)
            }
          }
        }

        if hasError, let err = state?.error, !err.isEmpty {
          Text(verbatim: err)
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.danger)
            .lineLimit(2)
        }
      }
    }
    .padding(14)
    .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 11, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
    }
  }
}

// MARK: - Custom / Manual ACP Agent Editor Sheet (Matches Electron manualDialog)

private struct ACPManualAgentEditorSheet: View {
  let existing: ACPManualAgent?
  @ObservedObject var prefs: AppPreferences
  let onSave: (ACPManualAgent) -> Void
  let onCancel: () -> Void

  @State private var name = ""
  @State private var command = ""
  @State private var argsText = ""
  @State private var envText = ""
  @State private var enabled = true
  @State private var validationError: String?

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      VStack(alignment: .leading, spacing: 3) {
        Text(verbatim: existing == nil
          ? prefs.text("Add Custom ACP Agent", zh: "添加自定义 ACP 智能体")
          : prefs.text("Edit Custom ACP Agent", zh: "编辑自定义 ACP 智能体"))
          .font(.system(size: 16, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        Text(verbatim: prefs.text(
          "Specify any local executable or runner command (such as npx / uvx) that communicates via ACP v1 over stdio.",
          zh: "填写支持通过 stdio 运行 ACP v1 协议的本地可执行程序或命令行启动方式（如 npx / uvx）。"
        ))
        .font(.system(size: 12))
        .foregroundStyle(ChatPalette.secondaryText)
      }

      ScrollView {
        VStack(alignment: .leading, spacing: 12) {
          DCField(
            label: prefs.text("Agent Name", zh: "智能体名称"),
            placeholder: prefs.text("e.g. Claude Code Local", zh: "例如：Claude Code 本地版"),
            text: $name
          )

          VStack(alignment: .leading, spacing: 5) {
            Text(verbatim: prefs.text("Command", zh: "启动命令"))
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(ChatPalette.text)
            HStack(spacing: 8) {
              TextField(
                prefs.text("e.g. npx, uvx, or /path/to/agent", zh: "例如 npx、uvx 或 /usr/local/bin/agent"),
                text: $command
              )
              .textFieldStyle(.plain)
              .font(.system(size: 12.5, design: .monospaced))
              .padding(.horizontal, 10)
              .frame(height: 32)
              .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 7.5, style: .continuous))
              .overlay {
                RoundedRectangle(cornerRadius: 7.5, style: .continuous)
                  .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
              }

              DCOutlineButton(title: prefs.text("Browse…", zh: "浏览…"), icon: "folder") {
                let panel = NSOpenPanel()
                panel.title = prefs.text("Choose ACP Executable", zh: "选择 ACP 可执行文件")
                panel.canChooseFiles = true
                panel.canChooseDirectories = false
                panel.allowsMultipleSelection = false
                if panel.runModal() == .OK, let url = panel.url {
                  command = url.path
                  if name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    name = url.lastPathComponent
                  }
                }
              }
            }
          }

          VStack(alignment: .leading, spacing: 5) {
            Text(verbatim: prefs.text("Arguments (one per line)", zh: "启动参数（每行一个参数）"))
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(ChatPalette.text)
            TextEditor(text: $argsText)
              .font(.system(size: 12, design: .monospaced))
              .frame(height: 76)
              .padding(6)
              .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
              .overlay {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                  .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
              }
          }

          VStack(alignment: .leading, spacing: 5) {
            Text(verbatim: prefs.text("Environment Variables (KEY=VALUE per line)", zh: "环境变量（每行 KEY=VALUE）"))
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(ChatPalette.text)
            TextEditor(text: $envText)
              .font(.system(size: 12, design: .monospaced))
              .frame(height: 82)
              .padding(6)
              .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
              .overlay {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                  .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
              }
          }

          HStack {
            Text(verbatim: prefs.text("Enabled", zh: "启用该智能体"))
              .font(.system(size: 12.5, weight: .medium))
              .foregroundStyle(ChatPalette.text)
            Spacer()
            Toggle("", isOn: $enabled)
              .labelsHidden()
              .toggleStyle(.switch)
              .controlSize(.small)
          }
          .padding(.horizontal, 12)
          .padding(.vertical, 8)
          .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          }

          if let validationError {
            Text(verbatim: validationError)
              .font(.system(size: 12))
              .foregroundStyle(ChatPalette.danger)
          }
        }
      }

      HStack {
        Spacer()
        DCOutlineButton(title: prefs.text("Cancel", zh: "取消"), action: onCancel)
        DCPrimaryButton(title: prefs.text("Save", zh: "保存"), icon: "checkmark", action: submit)
      }
    }
    .padding(20)
    .frame(width: 520, height: 520)
    .onAppear {
      if let existing {
        name = existing.name
        command = existing.command
        argsText = (existing.args ?? []).joined(separator: "\n")
        envText = ACPRegistryStore.formatEnvText(existing.env)
        enabled = existing.enabled
      }
    }
  }

  private func submit() {
    let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
    let trimmedCmd = command.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmedName.isEmpty else {
      validationError = prefs.text("Enter an agent name.", zh: "请输入智能体名称。")
      return
    }
    guard !trimmedCmd.isEmpty else {
      validationError = prefs.text("Enter a launch command.", zh: "请输入启动命令。")
      return
    }
    let parsedEnv = ACPRegistryStore.parseEnvText(envText)
    if let err = parsedEnv.error {
      validationError = err
      return
    }
    let args = ACPRegistryStore.parseArgsText(argsText)
    let draft = ACPManualAgent(
      id: existing?.id ?? "",
      name: trimmedName,
      command: trimmedCmd,
      args: args.isEmpty ? nil : args,
      env: parsedEnv.env.isEmpty ? nil : parsedEnv.env,
      enabled: enabled,
      description: existing?.description,
      icon: existing?.icon
    )
    onSave(draft)
  }
}
