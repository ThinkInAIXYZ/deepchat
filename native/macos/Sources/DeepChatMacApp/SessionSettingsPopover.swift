import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Electron-parity per-chat generation & agent settings button + popover inside the Active Chat composer:
/// Reasoning Effort, Temperature, Top P, Max Output Tokens, Tool Mode, Permission Mode, and Compact Context.
struct SessionSettingsButton: View {
  let session: ChatSession
  @ObservedObject var store: ChatStore
  let disabled: Bool
  let canCompact: Bool
  let onCompact: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var showingPopover = false
  @State private var hovering = false
  @State private var loading = false
  @State private var saving = false
  @State private var error: String?

  // Editable draft controls
  @State private var reasoningEffort: String = ""
  @State private var useCustomTemperature = false
  @State private var temperature: Double = 0.7
  @State private var useCustomTopP = false
  @State private var topP: Double = 1.0
  @State private var maxTokensText = ""
  @State private var toolMode = "agent"
  @State private var permissionMode = "default"

  private var hasCustomBadge: Bool {
    guard let s = store.currentSessionSettings else { return false }
    return s.reasoningEffort != nil || s.temperature != nil || s.topP != nil
      || (s.toolMode != nil && s.toolMode != "agent")
      || (s.permissionMode != nil && s.permissionMode != "default")
  }

  private var compactLabel: String? {
    if let effort = store.currentSessionSettings?.reasoningEffort, !effort.isEmpty {
      return effortLabel(effort)
    }
    return nil
  }

  var body: some View {
    Button {
      showingPopover.toggle()
    } label: {
      HStack(spacing: 4) {
        Image(systemName: store.currentSessionSettings?.reasoningEffort != nil ? "brain" : "slider.horizontal.3")
          .font(.system(size: 11, weight: .medium))
          .foregroundStyle(hasCustomBadge ? Color.accentColor : (hovering && !disabled ? ChatPalette.text : ChatPalette.secondaryText))
        if let label = compactLabel {
          Text(verbatim: label)
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(Color.accentColor)
            .lineLimit(1)
        } else if hasCustomBadge {
          Circle()
            .fill(Color.accentColor)
            .frame(width: 5, height: 5)
        }
      }
      .padding(.horizontal, compactLabel != nil ? 8 : 7)
      .frame(height: 28)
      .background(
        (hovering || showingPopover) && !disabled
          ? ChatPalette.hoverFill
          : (hasCustomBadge ? ChatPalette.accentSoft.opacity(0.65) : .clear),
        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
      )
      .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
    }
    .buttonStyle(.plain)
    .disabled(disabled)
    .opacity(disabled ? 0.45 : 1)
    .onHover { hovering = $0 }
    .help(prefs.text("Generation & Agent Parameters (Reasoning, Temperature, Modes)", zh: "生成与智能体参数（推理强度、温度、工具与权限模式）"))
    .popover(isPresented: $showingPopover, arrowEdge: .top) {
      popoverBody
    }
  }

  private var popoverBody: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack {
        Label(prefs.text("Conversation Parameters", zh: "对话生成与行为设置"), systemImage: "slider.horizontal.3")
          .font(.system(size: 13, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        Spacer()
        if loading || saving {
          ProgressView().controlSize(.mini)
        }
      }
      .padding(.horizontal, 14)
      .padding(.vertical, 11)

      Divider().opacity(0.6)

      ScrollView {
        VStack(alignment: .leading, spacing: 14) {
          // Reasoning Effort
          VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: prefs.text("Reasoning Effort", zh: "推理思考强度"))
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(ChatPalette.secondaryText)
            HStack(spacing: 4) {
              effortChip("", title: prefs.text("Default", zh: "默认"))
              effortChip("none", title: prefs.text("Off", zh: "关闭"))
              effortChip("low", title: prefs.text("Low", zh: "低"))
              effortChip("medium", title: prefs.text("Med", zh: "中"))
              effortChip("high", title: prefs.text("High", zh: "高"))
              effortChip("max", title: prefs.text("Max", zh: "最大"))
            }
          }

          Divider().opacity(0.45)

          // Temperature
          VStack(alignment: .leading, spacing: 6) {
            HStack {
              Toggle(prefs.text("Temperature", zh: "温度 (Temperature)"), isOn: $useCustomTemperature)
                .font(.system(size: 12, weight: .medium))
              Spacer()
              Text(useCustomTemperature ? String(format: "%.2f", temperature) : prefs.text("Model Default", zh: "模型默认"))
                .font(.system(size: 11.5).monospacedDigit())
                .foregroundStyle(ChatPalette.secondaryText)
            }
            if useCustomTemperature {
              Slider(value: $temperature, in: 0.0...2.0, step: 0.05)
                .controlSize(.small)
            }
          }

          // Top P
          VStack(alignment: .leading, spacing: 6) {
            HStack {
              Toggle("Top P", isOn: $useCustomTopP)
                .font(.system(size: 12, weight: .medium))
              Spacer()
              Text(useCustomTopP ? String(format: "%.2f", topP) : prefs.text("Model Default", zh: "模型默认"))
                .font(.system(size: 11.5).monospacedDigit())
                .foregroundStyle(ChatPalette.secondaryText)
            }
            if useCustomTopP {
              Slider(value: $topP, in: 0.05...1.0, step: 0.05)
                .controlSize(.small)
            }
          }

          // Max Output Tokens
          HStack(spacing: 10) {
            Text(verbatim: prefs.text("Max Output Tokens", zh: "最大输出 Tokens"))
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(ChatPalette.text)
            Spacer()
            TextField(prefs.text("Default", zh: "默认"), text: $maxTokensText)
              .textFieldStyle(.roundedBorder)
              .controlSize(.small)
              .frame(width: 96)
          }

          Divider().opacity(0.45)

          // Tool Mode
          VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: prefs.text("Tool Mode", zh: "工具模式"))
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(ChatPalette.secondaryText)
            Picker("", selection: $toolMode) {
              Text(verbatim: prefs.text("Agent", zh: "智能体")).tag("agent")
              Text(verbatim: prefs.text("Code", zh: "编程")).tag("code")
              Text(verbatim: prefs.text("Minimal", zh: "精简")).tag("minimal")
            }
            .pickerStyle(.segmented)
            .labelsHidden()
          }

          // Permission Mode
          VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: prefs.text("Tool Approval Policy", zh: "工具审批策略"))
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(ChatPalette.secondaryText)
            Picker("", selection: $permissionMode) {
              Text(verbatim: prefs.text("Default", zh: "默认询问")).tag("default")
              Text(verbatim: prefs.text("Auto", zh: "自动批准")).tag("auto_approve")
              Text(verbatim: prefs.text("Full", zh: "完全放行")).tag("full_access")
            }
            .pickerStyle(.segmented)
            .labelsHidden()
          }

          if let error {
            Text(verbatim: error)
              .font(.caption)
              .foregroundStyle(ChatPalette.danger)
          }
        }
        .padding(14)
      }
      .frame(maxHeight: 370)

      Divider().opacity(0.6)

      HStack(spacing: 8) {
        if canCompact {
          Button {
            showingPopover = false
            onCompact()
          } label: {
            Label(prefs.text("Compact", zh: "压缩上下文"), systemImage: "arrow.down.right.and.arrow.up.left")
              .font(.system(size: 11.5))
          }
          .controlSize(.small)
        }
        Spacer()
        Button(prefs.text("Reset", zh: "恢复默认")) {
          Task { await resetDefaults() }
        }
        .controlSize(.small)
        .disabled(saving)

        Button(prefs.text("Apply", zh: "应用")) {
          Task { await apply() }
        }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
        .disabled(saving)
      }
      .padding(.horizontal, 14)
      .padding(.vertical, 10)
    }
    .frame(width: 344)
    .background(ChatPalette.elevatedSurface)
    .task {
      await loadCurrent()
    }
  }

  private func effortChip(_ value: String, title: String) -> some View {
    let selected = reasoningEffort == value
    return Button {
      reasoningEffort = value
    } label: {
      Text(verbatim: title)
        .font(.system(size: 11.5, weight: selected ? .semibold : .regular))
        .foregroundStyle(selected ? Color.accentColor : ChatPalette.secondaryText)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 5)
        .background(
          selected ? ChatPalette.accentSoft : ChatPalette.mutedSurface,
          in: RoundedRectangle(cornerRadius: 6.5, style: .continuous)
        )
        .overlay {
          RoundedRectangle(cornerRadius: 6.5, style: .continuous)
            .strokeBorder(selected ? Color.accentColor.opacity(0.45) : ChatPalette.subtleBorder, lineWidth: 0.75)
        }
    }
    .buttonStyle(.plain)
  }

  private func effortLabel(_ value: String) -> String {
    switch value {
    case "none": return prefs.text("Off", zh: "关思考")
    case "low": return prefs.text("Low", zh: "低推理")
    case "medium": return prefs.text("Med", zh: "中推理")
    case "high": return prefs.text("High", zh: "高推理")
    case "max": return prefs.text("Max", zh: "最大推理")
    default: return value
    }
  }

  private func loadCurrent() async {
    loading = true
    error = nil
    defer { loading = false }
    if let current = await store.loadSessionSettings(session) {
      applySnapshot(current)
    }
  }

  private func applySnapshot(_ s: ChatSessionSettings) {
    reasoningEffort = s.reasoningEffort ?? ""
    if let t = s.temperature {
      useCustomTemperature = true
      temperature = t
    } else {
      useCustomTemperature = false
      temperature = 0.7
    }
    if let p = s.topP {
      useCustomTopP = true
      topP = p
    } else {
      useCustomTopP = false
      topP = 1.0
    }
    maxTokensText = s.maxTokens.map(String.init) ?? ""
    toolMode = s.toolMode ?? "agent"
    permissionMode = s.permissionMode ?? "default"
  }

  private func apply() async {
    guard !saving else { return }
    let trimmedMax = maxTokensText.trimmingCharacters(in: .whitespacesAndNewlines)
    let parsedMax = UInt64(trimmedMax)
    if !trimmedMax.isEmpty && (parsedMax == nil || parsedMax == 0) {
      error = prefs.text("Max tokens must be a positive number.", zh: "最大输出 Tokens 须为正整数。")
      return
    }
    saving = true
    error = nil
    defer { saving = false }
    let patch = ChatSessionSettingsPatch(
      temperature: useCustomTemperature ? temperature : nil,
      topP: useCustomTopP ? topP : nil,
      maxTokens: parsedMax,
      reasoningEffort: reasoningEffort.isEmpty ? nil : reasoningEffort,
      toolMode: toolMode,
      permissionMode: permissionMode,
      replace: true
    )
    do {
      let updated = try await store.configureSession(session, patch: patch)
      applySnapshot(updated)
      showingPopover = false
    } catch {
      self.error = ChatStore.describe(error)
    }
  }

  private func resetDefaults() async {
    guard !saving else { return }
    saving = true
    error = nil
    defer { saving = false }
    let patch = ChatSessionSettingsPatch(
      toolMode: "agent",
      permissionMode: "default",
      replace: true
    )
    do {
      let updated = try await store.configureSession(session, patch: patch)
      applySnapshot(updated)
    } catch {
      self.error = ChatStore.describe(error)
    }
  }
}
