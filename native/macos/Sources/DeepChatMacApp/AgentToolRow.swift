import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

struct AgentToolRow: Equatable, Identifiable {
  struct ID: Hashable {
    let request: String
    let call: String
  }

  let id: ID
  let sequence: UInt64
  private(set) var name: String?
  private(set) var state: ChatToolActivity.Kind = .requested
  private(set) var inputSummary: String?
  private(set) var outputSummary: String?

  static func precedes(_ lhs: Self, _ rhs: Self) -> Bool {
    if lhs.sequence != rhs.sequence { return lhs.sequence < rhs.sequence }
    if lhs.id.request != rhs.id.request { return lhs.id.request < rhs.id.request }
    return lhs.id.call < rhs.id.call
  }

  mutating func apply(_ event: ChatToolActivity) {
    if let name = event.name, !name.isEmpty { self.name = name }
    if let input = event.inputSummary, !input.isEmpty { self.inputSummary = input }
    if let output = event.outputSummary, !output.isEmpty { self.outputSummary = output }
    switch state {
    case .succeeded, .failed: break
    case .running where event.kind == .requested: break
    default: state = event.kind
    }
  }

  mutating func applyACP(title: String?, kind: String, status: ChatToolActivity.Kind, detail: String?) {
    if let title, !title.isEmpty {
      self.name = title
    } else if self.name == nil || self.name?.isEmpty == true {
      self.name = kind
    }
    if let detail, !detail.isEmpty {
      if status == .succeeded || status == .failed {
        if inputSummary == nil {
          inputSummary = detail
        } else if inputSummary != detail {
          outputSummary = detail
        }
      } else {
        inputSummary = detail
      }
    }
    switch state {
    case .succeeded, .failed: break
    case .running where status == .requested: break
    default: state = status
    }
  }

  /// Semantic SF Symbol matching Electron `toolCallPresentation.ts` tool categories.
  var semanticIcon: String {
    let raw = (name ?? "").lowercased()
    if raw.contains("read") || raw.contains("view") || raw.contains("cat") || raw.contains("get_file") {
      return "doc.text"
    }
    if raw.contains("write") || raw.contains("edit") || raw.contains("patch") || raw.contains("replace") || raw.contains("create_file") {
      return "pencil.line"
    }
    if raw.contains("bash") || raw.contains("shell") || raw.contains("exec") || raw.contains("terminal") || raw.contains("command") || raw.contains("run") {
      return "terminal"
    }
    if raw.contains("grep") || raw.contains("search") || raw.contains("glob") || raw.contains("find") || raw.contains("ripgrep") {
      return "magnifyingglass"
    }
    if raw.contains("web") || raw.contains("fetch") || raw.contains("http") || raw.contains("url") || raw.contains("browser") {
      return "globe"
    }
    if raw.contains("ask") || raw.contains("question") {
      return "questionmark.bubble"
    }
    if raw.contains("list") || raw.contains("dir") || raw.contains("folder") || raw.contains("workspace") || raw.contains("tree") {
      return "folder"
    }
    if raw.contains("memory") || raw.contains("think") || raw.contains("plan") {
      return "brain"
    }
    if raw.contains("image") || raw.contains("screenshot") || raw.contains("vision") {
      return "photo"
    }
    return "puzzlepiece.extension"
  }

  var displayName: String {
    guard let raw = name, !raw.isEmpty else { return "tool" }
    // Clean MCP prefixed names like `mcp__server__tool` into readable `server / tool`
    if raw.hasPrefix("mcp__") {
      let stripped = String(raw.dropFirst(5))
      return stripped.replacingOccurrences(of: "__", with: " · ")
    }
    return raw
  }
}

/// Electron `MessageBlockToolCall.vue` parity:
/// Crisp `w-fit` inline pill with semantic tool icon, status label, and smooth expandable step drawer
/// (always clickable for both single and grouped tool calls).
struct AgentToolGroupView: View {
  let tools: [AgentToolRow]
  let generating: Bool
  var embedded: Bool = false

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var expanded = false
  @State private var hovering = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  private var isActive: Bool {
    generating && tools.contains { $0.state == .requested || $0.state == .running }
  }

  private var hasFailure: Bool {
    tools.contains { $0.state == .failed }
  }

  private var primaryIcon: String {
    if hasFailure { return "exclamationmark.circle.fill" }
    if tools.count == 1, let only = tools.first { return only.semanticIcon }
    if let active = tools.last(where: { $0.state == .running || $0.state == .requested }) {
      return active.semanticIcon
    }
    return tools.last?.semanticIcon ?? "puzzlepiece.extension"
  }

  private var headline: String {
    if tools.count == 1, let only = tools.first {
      return only.displayName
    }
    if isActive, let active = tools.last(where: { $0.state == .running || $0.state == .requested }) {
      return prefs.text("\(active.displayName) (\(tools.count) steps)", zh: "\(active.displayName)（共 \(tools.count) 步）")
    }
    return prefs.text("\(tools.count) tool calls", zh: "\(tools.count) 项工具调用")
  }

  private var statusLabel: String {
    if isActive {
      return prefs.text("Running…", zh: "执行中…")
    }
    if hasFailure {
      return prefs.text("Failed", zh: "失败")
    }
    if tools.contains(where: { $0.state == .requested || $0.state == .running }) {
      return prefs.text("Incomplete", zh: "未完成")
    }
    return prefs.text("Done", zh: "已完成")
  }

  private var statusColor: Color {
    if isActive { return Color.accentColor }
    if hasFailure { return ChatPalette.danger }
    return ChatPalette.tertiaryText
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      Button {
        withAnimation(reduceMotion ? nil : ChatMotion.control) { expanded.toggle() }
      } label: {
        HStack(spacing: 7) {
          Group {
            if isActive {
              ProgressView().controlSize(.mini).scaleEffect(0.68)
            } else {
              Image(systemName: primaryIcon)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(hasFailure ? ChatPalette.danger : ChatPalette.secondaryText)
            }
          }
          .frame(width: 14, height: 14)
          .accessibilityHidden(true)

          Text(verbatim: headline)
            .font(.system(size: 12.5, weight: .medium))
            .foregroundStyle(ChatPalette.text.opacity(0.9))
            .lineLimit(1)
            .truncationMode(.middle)

          Text(verbatim: statusLabel)
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(statusColor)
            .fixedSize()

          Image(systemName: "chevron.right")
            .font(.system(size: 9, weight: .bold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .rotationEffect(.degrees(expanded ? 90 : 0))
            .accessibilityHidden(true)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5.5)
        .background(
          hovering ? ChatPalette.hoverFill : ChatPalette.surface,
          in: RoundedRectangle(cornerRadius: 8, style: .continuous)
        )
        .overlay {
          RoundedRectangle(cornerRadius: 8, style: .continuous)
            .strokeBorder(
              hasFailure ? ChatPalette.danger.opacity(0.35) : ChatPalette.subtleBorder,
              lineWidth: 1
            )
            .allowsHitTesting(false)
        }
        .contentShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
      }
      .buttonStyle(.plain)
      .onHover { hovering = $0 }

      if expanded {
        VStack(alignment: .leading, spacing: 5) {
          ForEach(tools) { tool in
            AgentToolStatusView(tool: tool, generating: generating)
          }
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 9, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
            .allowsHitTesting(false)
        }
        .transition(.opacity.combined(with: .move(edge: .top)))
      }
    }
    .padding(.leading, embedded ? 0 : 32)
  }
}

struct AgentToolStatusView: View {
  let tool: AgentToolRow
  let generating: Bool
  @ObservedObject private var prefs = AppPreferences.shared

  private var statusText: String {
    switch tool.state {
    case .requested: return generating ? prefs.text("Queued", zh: "排队中") : prefs.text("Incomplete", zh: "未完成")
    case .running: return generating ? prefs.text("Running", zh: "执行中") : prefs.text("Incomplete", zh: "未完成")
    case .succeeded: return prefs.text("Done", zh: "已完成")
    case .failed: return prefs.text("Failed", zh: "失败")
    }
  }

  private var icon: String {
    switch tool.state {
    case .requested: return "clock"
    case .running: return "bolt.circle"
    case .succeeded: return "checkmark.circle.fill"
    case .failed: return "exclamationmark.circle.fill"
    }
  }

  private var tint: Color {
    switch tool.state {
    case .requested, .running: return Color.accentColor
    case .succeeded: return ChatPalette.success
    case .failed: return ChatPalette.danger
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      HStack(spacing: 8) {
        Image(systemName: tool.semanticIcon)
          .font(.system(size: 11, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 14)
          .accessibilityHidden(true)

        Text(verbatim: tool.displayName)
          .font(.system(size: 11.5, weight: .medium, design: .monospaced))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
          .truncationMode(.middle)

        Spacer(minLength: 8)

        HStack(spacing: 4) {
          Image(systemName: icon)
            .font(.system(size: 10.5))
            .foregroundStyle(tint)
          Text(verbatim: statusText)
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(tool.state == .failed ? ChatPalette.danger : ChatPalette.secondaryText)
        }
      }
      if let input = tool.inputSummary, !input.isEmpty {
        Text(verbatim: input)
          .font(.system(size: 10.5, design: .monospaced))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(2)
          .textSelection(.enabled)
          .padding(.leading, 22)
      }
      if let output = tool.outputSummary, !output.isEmpty, output != tool.inputSummary {
        Text(verbatim: output)
          .font(.system(size: 10.5, design: .monospaced))
          .foregroundStyle(ChatPalette.tertiaryText)
          .lineLimit(2)
          .textSelection(.enabled)
          .padding(.leading, 22)
      }
    }
    .padding(.vertical, 2)
  }
}
