import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI
import UniformTypeIdentifiers

private struct CustomDriverOption: Identifiable {
  let id: String
  let label: String

  static let all: [CustomDriverOption] = [
    .init(id: "openai-compatible", label: "OpenAI Compatible"),
    .init(id: "openai-responses", label: "OpenAI Responses"),
    .init(id: "anthropic", label: "Anthropic Claude"),
    .init(id: "gemini", label: "Google Gemini"),
    .init(id: "deepseek", label: "DeepSeek"),
    .init(id: "xai", label: "xAI Grok"),
  ]

  static func displayLabel(for kind: String) -> String {
    all.first { $0.id == kind }?.label ?? kind
  }
}

/// Electron `ModelProviderSettings.vue` parity:
/// Two-level master-detail view with searchable Configured + 120+ Built-in Catalog sidebar on the left
/// and Connection + Live Model Manager on the right.
struct ProvidersSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences

  private enum Selection: Equatable {
    case provider(String)
    case newCustom
  }

  @State private var selection: Selection?
  @State private var loadingCatalog = false
  @State private var providerSearch = ""
  @State private var modelSearch = ""

  // Selected existing provider connection form
  @State private var editName = ""
  @State private var editBaseURL = ""
  @State private var editAPIKey = ""

  init(store: ChatStore, prefs: AppPreferences) {
    self.store = store
    self.prefs = prefs
    if let initial = store.providerCatalog.first(where: \.enabled) ?? store.providerCatalog.first {
      _selection = State(initialValue: .provider(initial.id))
      _editName = State(initialValue: initial.name)
      _editBaseURL = State(initialValue: initial.baseURL)
    }
  }
  @State private var savingConnection = false
  @State private var refreshingModels = false
  @State private var togglingModelID: String?
  @State private var connectionMessage: String?
  @State private var connectionError: String?

  // Inline "Add custom model" on selected provider
  @State private var showAddModel = false
  @State private var newModelID = ""
  @State private var newModelContext = "128000"
  @State private var newModelVision = false
  @State private var newModelTools = true
  @State private var addingModel = false

  // New custom provider form
  @State private var customName = ""
  @State private var customDriver = "openai-compatible"
  @State private var customBaseURL = "https://api.openai.com/v1"
  @State private var customAPIKey = ""
  @State private var customModelID = ""
  @State private var customContextWindow = "128000"
  @State private var customVision = false
  @State private var customTools = true
  @State private var probingCustom = false
  @State private var probedModels: [ChatProbedModel] = []
  @State private var creatingCustom = false

  // Backup import & delete confirmations
  @State private var backupCandidates: [ProviderBackupCandidate] = []
  @State private var showBackupSheet = false
  @State private var deletingProvider: ChatCatalogProvider?
  @State private var deletingModel: (providerId: String, modelId: String)?

  private var filteredCatalog: [ChatCatalogProvider] {
    let q = providerSearch.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !q.isEmpty else { return store.providerCatalog }
    return store.providerCatalog.filter {
      $0.name.localizedStandardContains(q) || $0.id.localizedStandardContains(q)
        || $0.driverKind.localizedStandardContains(q)
    }
  }

  private var enabledProviders: [ChatCatalogProvider] {
    filteredCatalog.filter(\.enabled)
  }

  private var otherProviders: [ChatCatalogProvider] {
    filteredCatalog.filter { !$0.enabled }
  }

  private var selectedProvider: ChatCatalogProvider? {
    guard case .provider(let id) = selection else { return nil }
    return store.providerCatalog.first { $0.id == id }
  }

  var body: some View {
    HStack(spacing: 0) {
      providerListColumn
        .frame(width: 262)
        .background(ChatPalette.canvas)

      Divider().opacity(0.65)

      detailColumn
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
    }
    .onAppear {
      if selection == nil,
        let initial = store.providerCatalog.first(where: \.enabled) ?? store.providerCatalog.first {
        selection = .provider(initial.id)
        syncEditForm(from: initial)
      }
    }
    .task(id: store.ready) {
      await loadCatalogIfNeeded()
    }
    .onChange(of: selection) { newSelection in
      connectionError = nil
      connectionMessage = nil
      showAddModel = false
      modelSearch = ""
      if case .provider(let id) = newSelection,
        let item = store.providerCatalog.first(where: { $0.id == id }) {
        syncEditForm(from: item)
      }
    }
    .alert(
      prefs.text("Delete Custom Provider?", zh: "删除自定义服务商？"),
      isPresented: Binding(get: { deletingProvider != nil }, set: { if !$0 { deletingProvider = nil } }),
      presenting: deletingProvider
    ) { item in
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
      Button(prefs.text("Delete", zh: "删除"), role: .destructive) {
        Task { await performDeleteProvider(item) }
      }
    } message: { item in
      Text(verbatim: prefs.text(
        "Remove “\(item.name)” and all of its configured models? Existing chats remain intact.",
        zh: "将删除自定义服务商「\(item.name)」及其模型配置，已有对话记录不受影响。"
      ))
    }
    .alert(
      prefs.text("Remove Model?", zh: "移除此模型？"),
      isPresented: Binding(get: { deletingModel != nil }, set: { if !$0 { deletingModel = nil } }),
      presenting: deletingModel
    ) { pair in
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
      Button(prefs.text("Remove", zh: "移除"), role: .destructive) {
        Task { await performDeleteModel(providerId: pair.providerId, modelId: pair.modelId) }
      }
    } message: { pair in
      Text(verbatim: prefs.text("Remove model “\(pair.modelId)”?", zh: "确认移除模型「\(pair.modelId)」？"))
    }
    .sheet(isPresented: $showBackupSheet) {
      backupImportSheet
    }
  }

  // MARK: - Left Sub-Column (Level 2 Master List)

  private var providerListColumn: some View {
    VStack(alignment: .leading, spacing: 0) {
      VStack(alignment: .leading, spacing: 10) {
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: prefs.text("Model Providers", zh: "模型服务商"))
            .font(.system(size: 16, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: prefs.text("Enable providers and choose models for chat.", zh: "启用服务商并勾选可用于对话的模型。"))
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.secondaryText)
        }
        DCSearchField(
          placeholder: prefs.text("Search providers…", zh: "搜索服务商…"),
          text: $providerSearch
        )
      }
      .padding(14)

      Divider().opacity(0.5)

      if !store.ready {
        VStack(spacing: 8) {
          Image(systemName: "bolt.slash").font(.title3).foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: prefs.text("Connect to host to manage providers.", zh: "宿主连接后即可管理服务商。"))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
            .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(16)
      } else if loadingCatalog && store.providerCatalog.isEmpty {
        VStack(spacing: 8) {
          ProgressView().controlSize(.small)
          Text(verbatim: prefs.text("Loading provider catalog…", zh: "正在载入服务商目录…"))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 14) {
            if !enabledProviders.isEmpty {
              VStack(alignment: .leading, spacing: 3) {
                sectionHeader(prefs.text("Enabled (\(enabledProviders.count))", zh: "已启用 (\(enabledProviders.count))"))
                ForEach(enabledProviders) { provider in
                  providerRow(provider)
                }
              }
            }

            if !otherProviders.isEmpty {
              VStack(alignment: .leading, spacing: 3) {
                sectionHeader(prefs.text("Provider Catalog (\(otherProviders.count))", zh: "服务商目录 (\(otherProviders.count))"))
                ForEach(otherProviders) { provider in
                  providerRow(provider)
                }
              }
            }

            if enabledProviders.isEmpty && otherProviders.isEmpty {
              Text(verbatim: prefs.text("No matching providers.", zh: "未找到匹配的服务商。"))
                .font(.caption)
                .foregroundStyle(ChatPalette.tertiaryText)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 24)
            }
          }
          .padding(10)
        }
      }

      Divider().opacity(0.6)

      VStack(spacing: 6) {
        Button {
          selection = .newCustom
        } label: {
          HStack(spacing: 6) {
            Image(systemName: "plus")
              .font(.system(size: 11.5, weight: .semibold))
            Text(verbatim: prefs.text("Add Custom Provider", zh: "添加自定义服务商"))
              .font(.system(size: 12.5, weight: .medium))
            Spacer()
          }
          .foregroundStyle(selection == .newCustom ? ChatPalette.text : ChatPalette.secondaryText)
          .padding(.horizontal, 10)
          .frame(height: 32)
          .background(
            selection == .newCustom ? ChatPalette.selection : ChatPalette.mutedSurface.opacity(0.7),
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

        Button {
          chooseElectronBackup()
        } label: {
          HStack(spacing: 6) {
            Image(systemName: "square.and.arrow.down")
              .font(.system(size: 11, weight: .medium))
            Text(verbatim: prefs.text("Import from Electron Backup…", zh: "从 Electron 备份导入…"))
              .font(.system(size: 11.5, weight: .medium))
            Spacer()
          }
          .foregroundStyle(ChatPalette.secondaryText)
          .padding(.horizontal, 10)
          .frame(height: 28)
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!store.ready)
      }
      .padding(10)
    }
  }

  private func sectionHeader(_ text: String) -> some View {
    Text(verbatim: text)
      .font(.system(size: 11, weight: .semibold))
      .foregroundStyle(ChatPalette.tertiaryText)
      .padding(.horizontal, 8)
      .padding(.bottom, 2)
  }

  private func providerRow(_ provider: ChatCatalogProvider) -> some View {
    let selected = selection == .provider(provider.id)
    return ProviderMasterRow(
      provider: provider,
      selected: selected,
      onSelect: { selection = .provider(provider.id) }
    )
  }

  // MARK: - Right Detail Column

  @ViewBuilder private var detailColumn: some View {
    switch selection {
    case .newCustom:
      newCustomProviderView
    case .provider:
      if let provider = selectedProvider {
        providerDetailView(provider)
      } else {
        emptyDetailPlaceholder
      }
    case nil:
      emptyDetailPlaceholder
    }
  }

  private var emptyDetailPlaceholder: some View {
    VStack(spacing: 10) {
      Image(systemName: "cpu")
        .font(.system(size: 26, weight: .light))
        .foregroundStyle(ChatPalette.tertiaryText)
      Text(verbatim: prefs.text("Select a Provider", zh: "请选择一个模型服务商"))
        .font(.system(size: 14, weight: .semibold))
        .foregroundStyle(ChatPalette.text)
      Text(verbatim: prefs.text(
        "Pick OpenAI, Anthropic, DeepSeek, Ollama, or any built-in provider on the left to enter your API key and enable models.",
        zh: "在左侧选择 OpenAI、Anthropic、DeepSeek、Ollama 等内置服务商，填写 API Key 并启用模型后即可在对话中直接选用。"
      ))
      .font(.caption)
      .foregroundStyle(ChatPalette.secondaryText)
      .multilineTextAlignment(.center)
      .frame(maxWidth: 320)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private func providerDetailView(_ provider: ChatCatalogProvider) -> some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        // Header Card (matching Electron ProviderSettingsShell)
        DCSectionCard {
          HStack(alignment: .center, spacing: 12) {
            DCProviderIcon(providerID: provider.id, driverKind: provider.driverKind, size: 38)
            VStack(alignment: .leading, spacing: 3) {
              HStack(spacing: 8) {
                Text(verbatim: provider.name)
                  .font(.system(size: 17, weight: .semibold))
                  .foregroundStyle(ChatPalette.text)
                DCCapsuleBadge(text: CustomDriverOption.displayLabel(for: provider.driverKind))
                if provider.isCustom {
                  DCCapsuleBadge(text: prefs.text("Custom", zh: "自定义"), tint: Color.accentColor, bg: ChatPalette.accentSoft)
                }
              }
              Text(verbatim: provider.baseURL.isEmpty ? prefs.text("No API URL configured", zh: "未配置 API 地址") : provider.baseURL)
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(ChatPalette.secondaryText)
                .lineLimit(1)
                .truncationMode(.middle)
            }
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 6) {
              HStack(spacing: 8) {
                DCCapsuleBadge(
                  text: provider.enabled
                    ? prefs.text("\(provider.enabledModelCount) enabled", zh: "已启用 \(provider.enabledModelCount) 个模型")
                    : prefs.text("Disabled · \(provider.models.count) models", zh: "未启用 · 内置 \(provider.models.count) 个模型"),
                  tint: provider.enabled ? ChatPalette.success : ChatPalette.secondaryText,
                  bg: provider.enabled ? ChatPalette.success.opacity(0.12) : ChatPalette.mutedSurface
                )
                Toggle("", isOn: Binding(
                  get: { provider.enabled },
                  set: { flag in Task { await toggleProviderEnabled(provider, enabled: flag) } }
                ))
                .labelsHidden()
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(savingConnection)
              }
              if provider.isCustom {
                Button(role: .destructive) {
                  deletingProvider = provider
                } label: {
                  Label(prefs.text("Delete Provider", zh: "删除服务商"), systemImage: "trash")
                    .font(.system(size: 11))
                    .foregroundStyle(ChatPalette.danger)
                }
                .buttonStyle(.plain)
              }
            }
          }
        }

        // Connection Card
        DCSectionCard(
          prefs.text("Connection", zh: "连接配置"),
          subtitle: prefs.text(
            "API keys are saved in the local native host and never shown back in plain text.",
            zh: "API 密钥仅保存在本地原生宿主，不会以明文回显。"
          )
        ) {
          VStack(alignment: .leading, spacing: 12) {
            if provider.isCustom {
              DCField(
                label: prefs.text("Display Name", zh: "服务商名称"),
                placeholder: prefs.text("My Provider", zh: "我的自定义服务商"),
                text: $editName
              )
            }

            DCField(
              label: prefs.text("API Base URL", zh: "API 地址 (Base URL)"),
              placeholder: "https://api.openai.com/v1",
              text: $editBaseURL,
              monospaced: true
            )

            if provider.requiresApiKey {
              DCSecureField(
                label: "API Key",
                placeholder: provider.credentialConfigured
                  ? prefs.text("Leave blank to keep saved key", zh: "留空则保留已保存密钥")
                  : "sk-…",
                text: $editAPIKey,
                hint: provider.credentialConfigured
                  ? prefs.text("A key is already stored. Enter a new key to replace it.", zh: "已配置密钥。输入新密钥将覆盖原密钥。")
                  : prefs.text("Required to enable this provider and fetch models.", zh: "启用该服务商及拉取模型前请填写密钥。"),
                badge: provider.credentialConfigured ? prefs.text("Saved", zh: "已保存") : nil
              )
            }

            if let connectionError {
              Label(connectionError, systemImage: "exclamationmark.triangle.fill")
                .font(.caption)
                .foregroundStyle(ChatPalette.danger)
            }
            if let connectionMessage {
              Label(connectionMessage, systemImage: "checkmark.circle.fill")
                .font(.caption)
                .foregroundStyle(ChatPalette.success)
            }

            HStack(spacing: 8) {
              DCPrimaryButton(
                title: provider.enabled
                  ? prefs.text("Save Connection", zh: "保存连接配置")
                  : prefs.text("Save & Enable", zh: "保存并启用"),
                icon: "checkmark",
                loading: savingConnection,
                disabled: provider.isCustom && editBaseURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              ) {
                Task { await saveConnection(for: provider, autoEnable: !provider.enabled) }
              }

              DCOutlineButton(
                title: prefs.text("Fetch Remote Models", zh: "刷新远端模型"),
                icon: "arrow.clockwise",
                loading: refreshingModels,
                disabled: savingConnection || (!provider.credentialConfigured && provider.requiresApiKey && editAPIKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
              ) {
                Task { await refreshModels(for: provider) }
              }

              Spacer()

              if provider.credentialConfigured && provider.requiresApiKey {
                DCOutlineButton(
                  title: prefs.text("Clear Key", zh: "清除密钥"),
                  destructive: true,
                  disabled: savingConnection
                ) {
                  Task { await clearKey(for: provider) }
                }
              }
            }
          }
        }

        // Models Manager Card
        DCSectionCard(
          prefs.text("Models", zh: "模型列表"),
          subtitle: provider.enabled
            ? prefs.text(
              "\(provider.enabledModelCount) of \(provider.models.count) models enabled for chat selection",
              zh: "已启用 \(provider.enabledModelCount) / 共 \(provider.models.count) 个模型，开启后即可在对话输入框选用"
            )
            : prefs.text(
              "\(provider.models.count) bundled models · enable provider above to pick models in chat",
              zh: "内置 \(provider.models.count) 个模型 · 启用服务商后即可单独开关并在对话中选用"
            )
        ) {
          DCOutlineButton(
            title: showAddModel ? prefs.text("Close", zh: "收起") : prefs.text("Add Model", zh: "添加模型"),
            icon: showAddModel ? "xmark" : "plus"
          ) {
            showAddModel.toggle()
          }
        } content: {
          VStack(alignment: .leading, spacing: 12) {
            if !provider.enabled && !provider.models.isEmpty {
              HStack(spacing: 7) {
                Image(systemName: "info.circle")
                  .font(.system(size: 11.5))
                  .foregroundStyle(ChatPalette.secondaryText)
                Text(verbatim: prefs.text(
                  "Save & enable this provider above to toggle individual models for chat.",
                  zh: "在上方保存并启用该服务商后，即可自由开关下方模型并在对话输入框中选用。"
                ))
                .font(.caption)
                .foregroundStyle(ChatPalette.secondaryText)
              }
              .padding(.horizontal, 10)
              .padding(.vertical, 7)
              .frame(maxWidth: .infinity, alignment: .leading)
              .background(ChatPalette.mutedSurface.opacity(0.6), in: RoundedRectangle(cornerRadius: 7.5, style: .continuous))
            }

            if showAddModel {
              addModelInlineForm(for: provider)
            }

            if provider.models.count > 5 {
              DCSearchField(
                placeholder: prefs.text("Filter models…", zh: "筛选模型名称或 ID…"),
                text: $modelSearch
              )
            }

            let visibleModels = filteredModels(for: provider)
            if visibleModels.isEmpty {
              VStack(spacing: 6) {
                Text(verbatim: provider.models.isEmpty
                  ? prefs.text("No models listed yet. Click “Fetch Remote Models” or “Add Model”.", zh: "暂无模型。点击「刷新远端模型」或「添加模型」即可添加。")
                  : prefs.text("No matching models.", zh: "未找到匹配的模型。"))
                  .font(.caption)
                  .foregroundStyle(ChatPalette.secondaryText)
              }
              .frame(maxWidth: .infinity)
              .padding(.vertical, 18)
            } else {
              VStack(spacing: 4) {
                ForEach(visibleModels) { model in
                  modelRow(model, in: provider)
                }
              }
            }
          }
        }
      }
      .padding(20)
    }
  }

  private func addModelInlineForm(for provider: ChatCatalogProvider) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 10) {
        DCField(
          label: prefs.text("Model ID", zh: "模型 ID"),
          placeholder: "gpt-4.1 / deepseek-chat / claude-sonnet-4",
          text: $newModelID,
          monospaced: true
        )
        DCField(
          label: prefs.text("Context Window", zh: "上下文窗口"),
          placeholder: "128000",
          text: $newModelContext,
          monospaced: true
        )
        .frame(width: 140)
      }
      HStack(spacing: 16) {
        Toggle(prefs.text("Tool Calling", zh: "支持工具调用"), isOn: $newModelTools)
          .font(.system(size: 12))
        Toggle(prefs.text("Image Input (Vision)", zh: "支持图片视觉"), isOn: $newModelVision)
          .font(.system(size: 12))
          .onChange(of: newModelVision) { on in
            if on && newModelContext.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
              newModelContext = "128000"
            }
          }
        Spacer()
        DCPrimaryButton(
          title: prefs.text("Save Model", zh: "保存模型"),
          icon: "plus",
          loading: addingModel,
          disabled: newModelID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ) {
          Task { await addCustomModel(to: provider) }
        }
      }
    }
    .padding(12)
    .background(ChatPalette.mutedSurface.opacity(0.65), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 9, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
    }
  }

  private func modelRow(_ model: ChatCatalogModel, in provider: ChatCatalogProvider) -> some View {
    HStack(spacing: 10) {
      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: model.label)
          .font(.system(size: 12.5, weight: .medium))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
        if model.label != model.modelId {
          Text(verbatim: model.modelId)
            .font(.system(size: 10.5, design: .monospaced))
            .foregroundStyle(ChatPalette.tertiaryText)
            .lineLimit(1)
        }
      }
      Spacer(minLength: 8)
      if model.supportsReasoning {
        DCCapsuleBadge(text: prefs.text("Reasoning", zh: "推理"), tint: ChatPalette.warning, bg: ChatPalette.warningSoft)
      }
      if model.supportsImageInput {
        DCCapsuleBadge(text: prefs.text("Vision", zh: "视觉"), tint: Color.accentColor, bg: ChatPalette.accentSoft)
      }
      if model.supportsToolCalling {
        DCCapsuleBadge(text: prefs.text("Tools", zh: "工具"))
      }
      if let ctx = model.contextWindow, ctx > 0 {
        Text("\(ctx / 1000)k")
          .font(.system(size: 10.5).monospacedDigit())
          .foregroundStyle(ChatPalette.tertiaryText)
          .frame(minWidth: 32, alignment: .trailing)
      }
      if model.source == "user" || provider.isCustom {
        Button {
          deletingModel = (provider.id, model.modelId)
        } label: {
          Image(systemName: "trash")
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.tertiaryText)
            .frame(width: 24, height: 24)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(prefs.text("Remove Model", zh: "移除模型"))
      }
      Toggle("", isOn: Binding(
        get: { provider.enabled && model.enabled },
        set: { enabled in Task { await toggleModel(model, enabled: enabled, in: provider) } }
      ))
      .labelsHidden()
      .toggleStyle(.switch)
      .controlSize(.mini)
      .disabled(togglingModelID != nil || !provider.enabled)
    }
    .padding(.horizontal, 10)
    .padding(.vertical, 7)
    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 8, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder.opacity(0.75), lineWidth: 0.75)
    }
  }

  // MARK: - Create Custom Provider Form

  private var newCustomProviderView: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        VStack(alignment: .leading, spacing: 3) {
          Text(verbatim: prefs.text("Add Custom Provider", zh: "添加自定义模型服务商"))
            .font(.system(size: 18, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: prefs.text(
            "Connect any OpenAI-compatible, Anthropic, Gemini, DeepSeek, or local Ollama/vLLM server.",
            zh: "接入任意 OpenAI 兼容、Anthropic、Gemini、DeepSeek 或本地 Ollama / vLLM 接口。"
          ))
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.secondaryText)
        }

        DCSectionCard(prefs.text("Endpoint & Credentials", zh: "接口与认证")) {
          VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 12) {
              DCField(
                label: prefs.text("Provider Name", zh: "服务商名称"),
                placeholder: "e.g. Company Gateway / Ollama",
                text: $customName
              )
              VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: prefs.text("API Protocol", zh: "接口协议"))
                  .font(.system(size: 12, weight: .medium))
                  .foregroundStyle(ChatPalette.text)
                Picker("", selection: $customDriver) {
                  ForEach(CustomDriverOption.all) { opt in
                    Text(verbatim: opt.label).tag(opt.id)
                  }
                }
                .labelsHidden()
                .frame(height: 34)
              }
              .frame(width: 190)
            }

            DCField(
              label: prefs.text("Base URL", zh: "接口地址 (Base URL)"),
              placeholder: "https://api.openai.com/v1",
              text: $customBaseURL,
              monospaced: true
            )

            DCSecureField(
              label: "API Key",
              placeholder: prefs.text("sk-… (optional for local Ollama/LM Studio)", zh: "sk-…（本地 Ollama / LM Studio 可留空）"),
              text: $customAPIKey
            )

            HStack(spacing: 10) {
              DCField(
                label: prefs.text("Initial Model ID", zh: "初始模型 ID"),
                placeholder: "gpt-4.1 / claude-sonnet-4 / llama3.2",
                text: $customModelID,
                monospaced: true
              )
              DCField(
                label: prefs.text("Context Window", zh: "上下文窗口"),
                placeholder: "128000",
                text: $customContextWindow,
                monospaced: true
              )
              .frame(width: 140)
            }

            HStack(spacing: 16) {
              Toggle(prefs.text("Supports Tool Calling", zh: "支持工具调用"), isOn: $customTools)
                .font(.system(size: 12.5))
              Toggle(prefs.text("Supports Image Input (Vision)", zh: "支持视觉图片输入"), isOn: $customVision)
                .font(.system(size: 12.5))
                .onChange(of: customVision) { on in
                  if on && customContextWindow.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    customContextWindow = "128000"
                  }
                }
              Spacer()
            }

            if !probedModels.isEmpty {
              VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: prefs.text("Discovered \(probedModels.count) models — click one to use:", zh: "探测到 \(probedModels.count) 个远端模型，点击填入："))
                  .font(.caption.weight(.medium))
                  .foregroundStyle(ChatPalette.success)
                ScrollView(.horizontal, showsIndicators: false) {
                  HStack(spacing: 6) {
                    ForEach(probedModels.prefix(24)) { item in
                      Button {
                        customModelID = item.modelId
                        customVision = item.supportsImageInput
                        if let ctx = item.contextWindow, ctx > 0 { customContextWindow = String(ctx) }
                      } label: {
                        Text(verbatim: item.modelId)
                          .font(.system(size: 11, design: .monospaced))
                          .foregroundStyle(ChatPalette.text)
                          .padding(.horizontal, 8)
                          .padding(.vertical, 4)
                          .background(ChatPalette.mutedSurface, in: Capsule())
                          .overlay { Capsule().strokeBorder(ChatPalette.subtleBorder, lineWidth: 0.75) }
                      }
                      .buttonStyle(.plain)
                    }
                  }
                }
              }
            }

            if let connectionError {
              Label(connectionError, systemImage: "exclamationmark.triangle.fill")
                .font(.caption)
                .foregroundStyle(ChatPalette.danger)
            }

            HStack(spacing: 8) {
              DCOutlineButton(
                title: prefs.text("Test & Probe Models", zh: "测试连接并探测模型"),
                icon: "waveform.path.ecg",
                loading: probingCustom,
                disabled: customBaseURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              ) {
                Task { await probeCustomEndpoint() }
              }
              Spacer()
              DCPrimaryButton(
                title: prefs.text("Create Provider", zh: "创建服务商"),
                icon: "checkmark",
                loading: creatingCustom,
                disabled: [customName, customBaseURL, customModelID].contains {
                  $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                }
              ) {
                Task { await createCustomProvider() }
              }
            }
          }
        }
      }
      .padding(20)
    }
  }

  private var backupImportSheet: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text(verbatim: prefs.text("Import Provider from Electron Backup", zh: "从 Electron 备份导入服务商"))
        .font(.headline)
      if backupCandidates.isEmpty {
        Text(verbatim: prefs.text("No compatible provider entries were found in the selected backup.", zh: "所选备份中未找到可导入的服务商条目。"))
          .font(.callout)
          .foregroundStyle(ChatPalette.secondaryText)
      } else {
        ScrollView {
          VStack(spacing: 6) {
            ForEach(backupCandidates) { candidate in
              HStack {
                VStack(alignment: .leading, spacing: 2) {
                  Text(verbatim: "\(candidate.name) — \(candidate.modelId)")
                    .font(.system(size: 13, weight: .medium))
                  Text(verbatim: candidate.baseURL)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(ChatPalette.secondaryText)
                }
                Spacer()
                DCOutlineButton(title: prefs.text("Fill into Custom", zh: "填入表单")) {
                  customName = candidate.name
                  customBaseURL = candidate.baseURL
                  customModelID = candidate.modelId
                  selection = .newCustom
                  showBackupSheet = false
                }
              }
              .padding(10)
              .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            }
          }
        }
        .frame(maxHeight: 280)
      }
      HStack {
        Spacer()
        DCOutlineButton(title: prefs.text("Close", zh: "关闭")) { showBackupSheet = false }
      }
    }
    .padding(20)
    .frame(width: 480)
  }

  // MARK: - Actions

  private func filteredModels(for provider: ChatCatalogProvider) -> [ChatCatalogModel] {
    let q = modelSearch.trimmingCharacters(in: .whitespacesAndNewlines)
    let list = q.isEmpty ? provider.models : provider.models.filter {
      $0.modelId.localizedStandardContains(q) || $0.label.localizedStandardContains(q)
    }
    return list.sorted { left, right in
      if left.enabled != right.enabled { return left.enabled }
      return left.label.localizedStandardCompare(right.label) == .orderedAscending
    }
  }

  private func loadCatalogIfNeeded() async {
    guard store.ready else { return }
    loadingCatalog = true
    defer { loadingCatalog = false }
    if let catalog = try? await store.loadProviderCatalog() {
      if selection == nil, let first = catalog.first(where: \.enabled) ?? catalog.first {
        selection = .provider(first.id)
        syncEditForm(from: first)
      }
    }
  }

  private func syncEditForm(from provider: ChatCatalogProvider) {
    editName = provider.name
    editBaseURL = provider.baseURL
    editAPIKey = ""
  }

  private func toggleProviderEnabled(_ provider: ChatCatalogProvider, enabled: Bool) async {
    savingConnection = true
    connectionError = nil
    connectionMessage = nil
    defer { savingConnection = false }
    do {
      let updated = try await store.updateProviderConfig(ChatProviderConfigPatch(
        id: provider.id,
        apiKey: editAPIKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : editAPIKey,
        enabled: enabled
      ))
      editAPIKey = ""
      syncEditForm(from: updated)
      connectionMessage = enabled
        ? prefs.text("Provider enabled. Enabled models are now selectable in chat.", zh: "服务商已启用，已勾选的模型现在可在对话中选择。")
        : prefs.text("Provider disabled.", zh: "服务商已停用。")
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func saveConnection(for provider: ChatCatalogProvider, autoEnable: Bool) async {
    savingConnection = true
    connectionError = nil
    connectionMessage = nil
    defer { savingConnection = false }
    let trimmedKey = editAPIKey.trimmingCharacters(in: .whitespacesAndNewlines)
    let trimmedURL = editBaseURL.trimmingCharacters(in: .whitespacesAndNewlines)
    let effectiveURL: String? = (provider.isCustom || !trimmedURL.isEmpty || !provider.baseURL.isEmpty) ? trimmedURL : nil
    do {
      let updated = try await store.updateProviderConfig(ChatProviderConfigPatch(
        id: provider.id,
        name: provider.isCustom ? editName : nil,
        baseURL: effectiveURL,
        apiKey: trimmedKey.isEmpty ? nil : trimmedKey,
        enabled: autoEnable ? true : nil
      ))
      editAPIKey = ""
      syncEditForm(from: updated)
      connectionMessage = autoEnable
        ? prefs.text("Connection saved & provider enabled.", zh: "连接配置已保存并启用服务商。")
        : prefs.text("Connection configuration saved.", zh: "连接配置已保存。")
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func clearKey(for provider: ChatCatalogProvider) async {
    savingConnection = true
    connectionError = nil
    connectionMessage = nil
    defer { savingConnection = false }
    do {
      let updated = try await store.updateProviderConfig(ChatProviderConfigPatch(
        id: provider.id,
        clearApiKey: true,
        enabled: false
      ))
      syncEditForm(from: updated)
      connectionMessage = prefs.text("Saved API key removed.", zh: "已清除保存的密钥。")
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func refreshModels(for provider: ChatCatalogProvider) async {
    refreshingModels = true
    connectionError = nil
    connectionMessage = nil
    defer { refreshingModels = false }
    let trimmedKey = editAPIKey.trimmingCharacters(in: .whitespacesAndNewlines)
    do {
      if !trimmedKey.isEmpty || editBaseURL.trimmingCharacters(in: .whitespacesAndNewlines) != provider.baseURL {
        _ = try await store.updateProviderConfig(ChatProviderConfigPatch(
          id: provider.id,
          baseURL: editBaseURL,
          apiKey: trimmedKey.isEmpty ? nil : trimmedKey
        ))
        editAPIKey = ""
      }
      let updated = try await store.refreshProviderModels(providerId: provider.id)
      syncEditForm(from: updated)
      connectionMessage = prefs.text(
        "Fetched \(updated.models.count) models from remote endpoint.",
        zh: "已从远端拉取 \(updated.models.count) 个模型。"
      )
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func toggleModel(_ model: ChatCatalogModel, enabled: Bool, in provider: ChatCatalogProvider) async {
    togglingModelID = model.modelId
    connectionError = nil
    defer { togglingModelID = nil }
    var nextIDs = provider.models.filter(\.enabled).map(\.modelId)
    if enabled {
      if !nextIDs.contains(model.modelId) { nextIDs.append(model.modelId) }
    } else {
      nextIDs.removeAll { $0 == model.modelId }
    }
    do {
      _ = try await store.setProviderEnabledModels(providerId: provider.id, modelIds: nextIDs)
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func addCustomModel(to provider: ChatCatalogProvider) async {
    addingModel = true
    connectionError = nil
    defer { addingModel = false }
    let ctx = UInt64(newModelContext.trimmingCharacters(in: .whitespacesAndNewlines))
    do {
      try await store.saveProvider(ChatProviderDraft(
        id: provider.id,
        name: provider.name,
        driverKind: provider.driverKind,
        baseURL: provider.baseURL,
        modelId: newModelID.trimmingCharacters(in: .whitespacesAndNewlines),
        supportsImageInput: newModelVision,
        supportsToolCalling: newModelTools,
        contextWindow: ctx
      ))
      newModelID = ""
      showAddModel = false
      connectionMessage = prefs.text("Model added.", zh: "已添加自定义模型。")
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func probeCustomEndpoint() async {
    probingCustom = true
    connectionError = nil
    defer { probingCustom = false }
    do {
      let result = try await store.probeProvider(
        driverKind: customDriver,
        baseURL: customBaseURL,
        apiKey: customAPIKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : customAPIKey
      )
      probedModels = result.models
      if customModelID.isEmpty, let first = result.models.first {
        customModelID = first.modelId
        customVision = first.supportsImageInput
      }
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func createCustomProvider() async {
    creatingCustom = true
    connectionError = nil
    defer { creatingCustom = false }
    let ctx = UInt64(customContextWindow.trimmingCharacters(in: .whitespacesAndNewlines))
    do {
      try await store.saveProvider(ChatProviderDraft(
        name: customName,
        driverKind: customDriver,
        baseURL: customBaseURL,
        modelId: customModelID,
        apiKey: customAPIKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : customAPIKey,
        supportsImageInput: customVision,
        supportsToolCalling: customTools,
        contextWindow: ctx
      ))
      let catalog = try await store.loadProviderCatalog()
      if let created = catalog.first(where: { $0.isCustom && $0.name == customName.trimmingCharacters(in: .whitespacesAndNewlines) }) {
        selection = .provider(created.id)
        syncEditForm(from: created)
      }
      customName = ""
      customAPIKey = ""
      customModelID = ""
      probedModels = []
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func performDeleteProvider(_ item: ChatCatalogProvider) async {
    do {
      try await store.deleteProvider(id: item.id)
      let catalog = try await store.loadProviderCatalog()
      selection = catalog.first.map { .provider($0.id) }
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func performDeleteModel(providerId: String, modelId: String) async {
    do {
      try await store.deleteProviderModel(providerId: providerId, modelId: modelId)
      _ = try? await store.loadProviderCatalog()
    } catch {
      connectionError = ChatStore.describe(error)
    }
  }

  private func chooseElectronBackup() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Choose Electron DeepChat Backup", zh: "选择 Electron DeepChat 备份文件")
    panel.allowedContentTypes = [.zip, .json]
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    Task {
      let found = (try? await Task.detached(priority: .userInitiated) {
        try ProviderBackup.read(from: url)
      }.value) ?? []
      backupCandidates = found
      showBackupSheet = true
    }
  }
}

private struct ProviderMasterRow: View {
  let provider: ChatCatalogProvider
  let selected: Bool
  let onSelect: () -> Void
  @ObservedObject private var prefs = AppPreferences.shared
  @State private var hovering = false

  var body: some View {
    Button(action: onSelect) {
      HStack(spacing: 9) {
        DCProviderIcon(providerID: provider.id, driverKind: provider.driverKind, size: 24)
        VStack(alignment: .leading, spacing: 1) {
          Text(verbatim: provider.name)
            .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
          if provider.enabled {
            Text(verbatim: prefs.text("\(provider.enabledModelCount) models", zh: "\(provider.enabledModelCount) 个模型"))
              .font(.system(size: 10.5))
              .foregroundStyle(ChatPalette.secondaryText)
          }
        }
        Spacer(minLength: 4)
        Circle()
          .fill(provider.enabled ? ChatPalette.success : ChatPalette.tertiaryText.opacity(0.3))
          .frame(width: 6.5, height: 6.5)
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 6.5)
      .background(
        selected ? ChatPalette.selection : (hovering ? ChatPalette.hoverFill.opacity(0.65) : .clear),
        in: RoundedRectangle(cornerRadius: 7.5, style: .continuous)
      )
      .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
    }
    .buttonStyle(.plain)
    .onHover { hovering = $0 }
  }
}
