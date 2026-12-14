import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Electron `ModelChooser.vue` parity + native macOS keyboard selection:
/// Searchable grouped model picker with real brand icons, capability badges, and instant keyboard confirm.
struct ModelPickerButton: View {
  let providers: [ChatProvider]
  let selectedModel: ChatModel?
  let disabled: Bool
  let onSelect: (ChatProvider) -> Void
  let onManageProviders: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var showingPopover = false
  @State private var hovering = false
  @State private var searchQuery = ""
  @State private var highlightedRowID: String?
  @FocusState private var searchFocused: Bool

  private var currentProvider: ChatProvider? {
    guard let selectedModel else { return nil }
    return providers.first { $0.id == selectedModel.providerId && $0.modelId == selectedModel.modelId }
  }

  private var buttonLabel: String {
    if let currentProvider { return currentProvider.modelId }
    if let selectedModel { return selectedModel.modelId }
    return prefs.text("Choose a Model", zh: "选择模型")
  }

  private var compactButtonLabel: String {
    let raw = buttonLabel
    guard raw.count > 28 else { return raw }
    return "\(raw.prefix(16))…\(raw.suffix(10))"
  }

  private var groupedProviders: [(providerID: String, providerName: String, driverKind: String, items: [ChatProvider])] {
    let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    let filtered = q.isEmpty ? providers : providers.filter {
      $0.modelId.localizedStandardContains(q)
        || $0.name.localizedStandardContains(q)
        || $0.id.localizedStandardContains(q)
    }
    var order: [String] = []
    var map: [String: (id: String, name: String, driver: String, items: [ChatProvider])] = [:]
    for item in filtered {
      if map[item.id] == nil {
        order.append(item.id)
        map[item.id] = (item.id, item.name, item.driverKind ?? "", [])
      }
      map[item.id]?.items.append(item)
    }
    return order.compactMap { key in
      guard let entry = map[key] else { return nil }
      return (entry.id, entry.name, entry.driver, entry.items)
    }
  }

  private var flatFilteredItems: [ChatProvider] {
    groupedProviders.flatMap(\.items)
  }

  var body: some View {
    Button {
      showingPopover.toggle()
    } label: {
      HStack(spacing: 5.5) {
        if let current = currentProvider {
          BrandIconView(
            providerID: current.id,
            modelID: current.modelId,
            driverKind: current.driverKind,
            size: 14
          )
        } else if let selectedModel {
          BrandIconView(
            providerID: selectedModel.providerId,
            modelID: selectedModel.modelId,
            size: 14
          )
        } else {
          Image(systemName: "cpu")
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(hovering && !disabled ? ChatPalette.text : ChatPalette.secondaryText)
            .accessibilityHidden(true)
        }

        Text(verbatim: compactButtonLabel)
          .font(.system(size: 12, weight: .medium))
          .foregroundStyle(selectedModel == nil ? ChatPalette.secondaryText : ChatPalette.text)
          .lineLimit(1)
          .truncationMode(.middle)

        Image(systemName: "chevron.down")
          .font(.system(size: 8.5, weight: .semibold))
          .foregroundStyle(ChatPalette.tertiaryText)
          .accessibilityHidden(true)
      }
      .padding(.horizontal, 8)
      .frame(height: 28)
      .background(
        (hovering || showingPopover) && !disabled ? ChatPalette.hoverFill : .clear,
        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
      )
      .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
    }
    .buttonStyle(.plain)
    .disabled(disabled)
    .opacity(disabled ? 0.5 : 1)
    .onHover { hovering = $0 }
    .help(currentProvider.map { "\($0.name) — \($0.modelId)" } ?? prefs.text("Switch model", zh: "切换模型"))
    .accessibilityLabel(prefs.text("Model", zh: "模型"))
    .popover(isPresented: $showingPopover, arrowEdge: .top) {
      popoverContent
    }
  }

  private var popoverContent: some View {
    VStack(spacing: 0) {
      HStack(spacing: 7) {
        Image(systemName: "magnifyingglass")
          .font(.system(size: 12, weight: .medium))
          .foregroundStyle(ChatPalette.tertiaryText)
        TextField(prefs.text("Search models or providers…", zh: "搜索模型或服务商…"), text: $searchQuery)
          .textFieldStyle(.plain)
          .font(.system(size: 12.5))
          .foregroundStyle(ChatPalette.text)
          .focused($searchFocused)
          .onSubmit {
            let items = flatFilteredItems
            if let highlightedRowID, let target = items.first(where: { $0.rowID == highlightedRowID }) {
              selectAndClose(target)
            } else if let first = items.first {
              selectAndClose(first)
            }
          }
        if !searchQuery.isEmpty {
          Button { searchQuery = "" } label: {
            Image(systemName: "xmark.circle.fill")
              .font(.system(size: 11))
              .foregroundStyle(ChatPalette.tertiaryText)
          }
          .buttonStyle(.plain)
        }
      }
      .padding(.horizontal, 11)
      .padding(.vertical, 9)

      Divider().opacity(0.6)

      if groupedProviders.isEmpty {
        VStack(spacing: 10) {
          Image(systemName: "cpu")
            .font(.system(size: 20, weight: .light))
            .foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: providers.isEmpty
            ? prefs.text("No models enabled yet", zh: "尚未启用任何模型")
            : prefs.text("No matching models", zh: "未找到匹配的模型"))
            .font(.system(size: 12.5, weight: .medium))
            .foregroundStyle(ChatPalette.text)
          if providers.isEmpty {
            Text(verbatim: prefs.text(
              "Enable OpenAI, Anthropic, DeepSeek, or Ollama in Settings to start chatting.",
              zh: "在设置中启用 OpenAI、Anthropic、DeepSeek 或本地 Ollama 后即可选用模型。"
            ))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 16)
            DCPrimaryButton(title: prefs.text("Configure Model Providers →", zh: "去配置模型服务商 →")) {
              showingPopover = false
              onManageProviders()
            }
          }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 22)
      } else {
        ScrollViewReader { proxy in
          ScrollView {
            LazyVStack(alignment: .leading, spacing: 10) {
              ForEach(groupedProviders, id: \.providerID) { group in
                VStack(alignment: .leading, spacing: 2) {
                  HStack(spacing: 6) {
                    BrandIconView(
                      providerID: group.providerID,
                      driverKind: group.driverKind,
                      size: 13
                    )
                    Text(verbatim: group.providerName)
                      .font(.system(size: 11, weight: .semibold))
                      .foregroundStyle(ChatPalette.secondaryText)
                    Spacer()
                    Text("\(group.items.count)")
                      .font(.system(size: 10).monospacedDigit())
                      .foregroundStyle(ChatPalette.tertiaryText)
                  }
                  .padding(.horizontal, 8)
                  .padding(.top, 2)
                  .padding(.bottom, 1)

                  ForEach(group.items, id: \.rowID) { item in
                    let isSelected = selectedModel?.providerId == item.id && selectedModel?.modelId == item.modelId
                    ModelPickerRow(
                      provider: item,
                      isSelected: isSelected,
                      isHighlighted: highlightedRowID == item.rowID
                    ) {
                      selectAndClose(item)
                    }
                    .id(item.rowID)
                  }
                }
              }
            }
            .padding(7)
          }
          .frame(maxHeight: 320)
          .onAppear {
            if let current = currentProvider {
              highlightedRowID = current.rowID
              proxy.scrollTo(current.rowID, anchor: .center)
            } else {
              highlightedRowID = flatFilteredItems.first?.rowID
            }
          }
          .onChange(of: searchQuery) { _ in
            highlightedRowID = flatFilteredItems.first?.rowID
          }
        }
      }

      Divider().opacity(0.6)

      HStack {
        Button {
          showingPopover = false
          onManageProviders()
        } label: {
          HStack(spacing: 6) {
            Image(systemName: "slider.horizontal.3")
              .font(.system(size: 11.5, weight: .medium))
            Text(verbatim: prefs.text("Manage Model Providers…", zh: "管理模型服务商…"))
              .font(.system(size: 12, weight: .medium))
            Spacer()
          }
          .foregroundStyle(ChatPalette.secondaryText)
          .padding(.horizontal, 10)
          .padding(.vertical, 8)
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
      }
    }
    .frame(width: 340)
    .background(ChatPalette.elevatedSurface)
    .onAppear {
      searchQuery = ""
      DispatchQueue.main.async { searchFocused = true }
    }
  }

  private func selectAndClose(_ provider: ChatProvider) {
    onSelect(provider)
    showingPopover = false
  }
}

private struct ModelPickerRow: View {
  let provider: ChatProvider
  let isSelected: Bool
  let isHighlighted: Bool
  let action: () -> Void
  @ObservedObject private var prefs = AppPreferences.shared
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      HStack(spacing: 8) {
        BrandIconView(
          providerID: provider.id,
          modelID: provider.modelId,
          driverKind: provider.driverKind,
          size: 15
        )

        Text(verbatim: provider.modelId)
          .font(.system(size: 12.5, weight: isSelected ? .semibold : .regular))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
          .truncationMode(.middle)

        Spacer(minLength: 4)

        if provider.supportsImageInput {
          Text(verbatim: prefs.text("Vision", zh: "视觉"))
            .font(.system(size: 9.5, weight: .semibold))
            .foregroundStyle(Color.accentColor)
            .padding(.horizontal, 5)
            .padding(.vertical, 1.5)
            .background(ChatPalette.accentSoft, in: Capsule())
        }
        if let ctx = provider.contextWindow, ctx > 0 {
          Text("\(ctx / 1000)k")
            .font(.system(size: 10).monospacedDigit())
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        Image(systemName: "checkmark")
          .font(.system(size: 10.5, weight: .bold))
          .foregroundStyle(Color.accentColor)
          .opacity(isSelected ? 1 : 0)
          .frame(width: 13)
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 6.5)
      .background(
        isSelected
          ? ChatPalette.selection
          : ((hovering || isHighlighted) ? ChatPalette.hoverFill : .clear),
        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
      )
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .onHover { hovering = $0 }
  }
}

private extension ChatProvider {
  var rowID: String { "\(id)::\(modelId)" }
}
