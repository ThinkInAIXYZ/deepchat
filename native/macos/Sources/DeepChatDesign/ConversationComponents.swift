import SwiftUI

/// Unified native header with workspace breadcrumb, inline click-to-rename title, and crisp ghost actions.
/// Leaves its background transparent so a parent `WindowDragArea` can handle dragging across empty space.
public struct ConversationHeader<Actions: View>: View {
  private let title: String
  private let workspace: String?
  private let workspaceHelp: String?
  private let leadingInset: CGFloat
  private let onRename: ((String) -> Void)?
  private let onWorkspaceTap: (() -> Void)?
  private let actions: Actions
  @State private var editing = false
  @State private var draftTitle = ""
  @State private var hoveringTitle = false
  @FocusState private var titleFieldFocused: Bool
  @Environment(\.chatIsChinese) private var isChinese

  public init(
    title: String,
    workspace: String? = nil,
    workspaceHelp: String? = nil,
    leadingInset: CGFloat = 0,
    onRename: ((String) -> Void)? = nil,
    onWorkspaceTap: (() -> Void)? = nil,
    @ViewBuilder actions: () -> Actions
  ) {
    self.title = title
    self.workspace = workspace
    self.workspaceHelp = workspaceHelp
    self.leadingInset = leadingInset
    self.onRename = onRename
    self.onWorkspaceTap = onWorkspaceTap
    self.actions = actions()
  }

  public var body: some View {
    HStack(spacing: 10) {
      if leadingInset > 0 {
        Color.clear.frame(width: leadingInset, height: 1)
      }

      HStack(spacing: 6) {
        if let workspace, !workspace.isEmpty {
          workspacePill(workspace)
          Image(systemName: "chevron.right")
            .font(.system(size: 9, weight: .bold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .accessibilityHidden(true)
        }

        if editing, onRename != nil {
          inlineTitleEditor
        } else {
          titleButton
        }
      }
      .frame(minWidth: 0, alignment: .leading)

      Spacer(minLength: 8)

      if Actions.self != EmptyView.self {
        actions
          .foregroundStyle(ChatPalette.secondaryText)
          .fixedSize(horizontal: true, vertical: false)
      }
    }
    .padding(.horizontal, 14)
    .frame(height: ChatMetrics.headerHeight)
    .onChange(of: title) { _ in
      if editing { editing = false }
    }
  }

  @ViewBuilder private func workspacePill(_ name: String) -> some View {
    let label = HStack(spacing: 5) {
      Image(systemName: "folder")
        .font(.system(size: 11.5, weight: .medium))
        .accessibilityHidden(true)
      Text(verbatim: name).lineLimit(1)
    }
    .font(.system(size: 12, weight: .medium))
    .foregroundStyle(ChatPalette.secondaryText)
    .padding(.horizontal, 6)
    .padding(.vertical, 4)
    .contentShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
    .help(workspaceHelp ?? name)

    if let onWorkspaceTap {
      Button(action: onWorkspaceTap) { label }
        .buttonStyle(.plain)
    } else {
      label
    }
  }

  @ViewBuilder private var titleButton: some View {
    if onRename != nil {
      Button {
        draftTitle = title
        editing = true
        DispatchQueue.main.async { titleFieldFocused = true }
      } label: {
        HStack(spacing: 5) {
          Text(verbatim: title)
            .font(.system(size: 13.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
            .layoutPriority(1)
          if hoveringTitle {
            Image(systemName: "pencil")
              .font(.system(size: 10.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .transition(.opacity)
          }
        }
        .padding(.horizontal, 7)
        .padding(.vertical, 4)
        .background(
          hoveringTitle ? ChatPalette.hoverFill : .clear,
          in: RoundedRectangle(cornerRadius: 7, style: .continuous)
        )
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .onHover { hoveringTitle = $0 }
      .accessibilityAddTraits(.isHeader)
      .help(isChinese ? "点击重命名对话" : "Click to rename conversation")
    } else {
      Text(verbatim: title)
        .font(.system(size: 13.5, weight: .semibold))
        .foregroundStyle(ChatPalette.text)
        .lineLimit(1)
        .layoutPriority(1)
        .accessibilityAddTraits(.isHeader)
        .help(title)
    }
  }

  private var inlineTitleEditor: some View {
    HStack(spacing: 4) {
      TextField(isChinese ? "对话标题" : "Conversation title", text: $draftTitle)
        .textFieldStyle(.plain)
        .font(.system(size: 13.5, weight: .semibold))
        .foregroundStyle(ChatPalette.text)
        .focused($titleFieldFocused)
        .onSubmit(commitRename)
        .onExitCommand { editing = false }
        .frame(minWidth: 140, maxWidth: 320)
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 7, style: .continuous)
            .strokeBorder(Color.accentColor.opacity(0.65), lineWidth: 1.5)
        }

      Button(action: commitRename) {
        Image(systemName: "checkmark")
          .font(.system(size: 10.5, weight: .bold))
          .foregroundStyle(Color.accentColor)
          .frame(width: 24, height: 24)
          .background(ChatPalette.hoverFill, in: Circle())
      }
      .buttonStyle(.plain)
      .disabled(draftTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

      Button { editing = false } label: {
        Image(systemName: "xmark")
          .font(.system(size: 10.5, weight: .semibold))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 24, height: 24)
          .background(ChatPalette.hoverFill.opacity(0.75), in: Circle())
      }
      .buttonStyle(.plain)
    }
  }

  private func commitRename() {
    let trimmed = draftTitle.trimmingCharacters(in: .whitespacesAndNewlines)
    editing = false
    guard !trimmed.isEmpty, trimmed != title else { return }
    onRename?(trimmed)
  }
}

extension ConversationHeader where Actions == EmptyView {
  public init(title: String, workspace: String? = nil) {
    self.init(title: title, workspace: workspace) { EmptyView() }
  }
}

/// Editorial conversation turn row with refined user bubble, rich assistant Markdown,
/// live streaming formatting, and mathematically aligned 22pt avatar/header row.
public struct ConversationMessageRow: View {
  public enum Role {
    case user, assistant
  }

  public enum State: Equatable {
    case complete, streaming, stopped, failed(String)
  }

  private let role: Role
  private let name: String?
  private let text: String
  private let timestamp: String?
  private let state: State
  private let symbol: String?
  private let avatarContent: AnyView?
  private let searchMatches: [ConversationSearchText.Match]
  private let activeMatch: ConversationSearchText.Match?
  @Environment(\.chatFontScale) private var fontScale
  @Environment(\.chatIsChinese) private var isChinese

  public init(
    role: Role,
    name: String? = nil,
    text: String,
    timestamp: String? = nil,
    state: State = .complete,
    symbol: String? = nil,
    avatarContent: AnyView? = nil,
    searchMatches: [ConversationSearchText.Match] = [],
    activeMatch: ConversationSearchText.Match? = nil
  ) {
    self.role = role
    self.name = name
    self.text = text
    self.timestamp = timestamp
    self.state = state
    self.symbol = symbol
    self.avatarContent = avatarContent
    self.searchMatches = searchMatches
    self.activeMatch = activeMatch
  }

  public var body: some View {
    HStack(alignment: .top, spacing: 10) {
      if role == .assistant { avatar }
      if role == .user { Spacer(minLength: 64) }
      VStack(alignment: role == .user ? .trailing : .leading, spacing: 6) {
        if role == .assistant || (timestamp != nil && !timestamp!.isEmpty) || (name != nil && !name!.isEmpty) {
          metadata
        }
        if !text.isEmpty {
          if role == .user {
            selectableText
              .padding(.horizontal, 14)
              .padding(.vertical, 10)
              .background(
                ChatPalette.userBubble,
                in: RoundedRectangle(cornerRadius: ChatMetrics.bubbleRadius, style: .continuous)
              )
              .overlay {
                RoundedRectangle(cornerRadius: ChatMetrics.bubbleRadius, style: .continuous)
                  .strokeBorder(ChatPalette.userBubbleBorder, lineWidth: 0.75)
                  .allowsHitTesting(false)
              }
          } else {
            AssistantMarkdown(
              source: text,
              searchMatches: searchMatches,
              activeMatch: activeMatch,
              isStreaming: state == .streaming
            )
            .equatable()
            .foregroundStyle(ChatPalette.text)
          }
        }
        status
      }
      .frame(
        maxWidth: role == .user ? 560 : .infinity,
        alignment: role == .user ? .trailing : .leading
      )
    }
    .frame(maxWidth: .infinity, alignment: role == .user ? .trailing : .leading)
  }

  @ViewBuilder private var avatar: some View {
    if let avatarContent {
      avatarContent
        .frame(width: 22, height: 22)
        .accessibilityHidden(true)
    } else {
      ZStack {
        RoundedRectangle(cornerRadius: 7, style: .continuous)
          .fill(ChatPalette.mutedSurface)
          .overlay {
            RoundedRectangle(cornerRadius: 7, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 0.75)
          }
        Image(systemName: symbol ?? "sparkles")
          .font(.system(size: 11, weight: .semibold))
          .foregroundStyle(state == .streaming ? Color.accentColor : ChatPalette.secondaryText)
      }
      .frame(width: 22, height: 22)
      .accessibilityHidden(true)
    }
  }

  private var metadata: some View {
    HStack(spacing: 7) {
      if role == .user { time }
      Group {
        if let name, !name.isEmpty {
          Text(verbatim: name)
        } else {
          Text(verbatim: role == .user ? (isChinese ? "我" : "You") : "DeepChat")
        }
      }
      .font(.system(size: 12.5, weight: .semibold))
      .foregroundStyle(ChatPalette.secondaryText)
      .lineLimit(1)
      .layoutPriority(1)
      if role == .assistant && state == .streaming && text.isEmpty {
        StreamingHeaderBadge(isChinese: isChinese)
      }
      if role == .assistant { time }
    }
    .frame(height: 22)
  }

  @ViewBuilder private var time: some View {
    if let timestamp, !timestamp.isEmpty {
      Text(verbatim: timestamp)
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.tertiaryText)
        .lineLimit(1)
        .monospacedDigit()
    }
  }

  private var selectableText: some View {
    // User and model output are content, not localization keys.
    let rendered = searchMatches.isEmpty ? Text(verbatim: text) : Text(ConversationSearchText.marked(
      AttributedString(text), matches: searchMatches.filter { $0.part == .body }, active: activeMatch))
    return rendered
      .font(.system(size: 14 * fontScale))
      .foregroundStyle(ChatPalette.text)
      .lineSpacing(4)
      .fixedSize(horizontal: false, vertical: true)
      .textSelection(.enabled)
  }

  @ViewBuilder private var status: some View {
    switch state {
    case .complete:
      EmptyView()
    case .streaming:
      if text.isEmpty {
        StreamingDotsIndicator(isChinese: isChinese)
          .padding(.top, 2)
      }
    case .stopped:
      HStack(spacing: 5) {
        Image(systemName: "stop.circle.fill")
          .font(.system(size: 11))
        Text(verbatim: isChinese ? "已停止生成" : "Response stopped")
      }
      .font(.system(size: 11.5, weight: .medium))
      .foregroundStyle(ChatPalette.secondaryText)
      .padding(.horizontal, 9)
      .padding(.vertical, 4)
      .background(ChatPalette.mutedSurface, in: Capsule())
    case .failed(let explanation):
      ConversationFailureBanner(explanation: explanation)
    }
  }
}

public struct ConversationFailureBanner: View {
  public let explanation: String
  @Environment(\.chatIsChinese) private var isChinese

  public init(explanation: String) {
    self.explanation = explanation
  }

  public var body: some View {
    HStack(alignment: .top, spacing: 9) {
      Image(systemName: "exclamationmark.triangle.fill")
        .font(.system(size: 13))
        .foregroundStyle(ChatPalette.danger)
        .padding(.top, 1)
      VStack(alignment: .leading, spacing: 3) {
        Text(verbatim: isChinese ? "未能生成回复" : "Couldn’t generate a response")
          .font(.system(size: 12.5, weight: .semibold))
          .foregroundStyle(ChatPalette.danger)
        if !explanation.isEmpty {
          Text(verbatim: explanation)
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.secondaryText)
            .textSelection(.enabled)
        }
      }
    }
    .padding(.horizontal, 12)
    .padding(.vertical, 10)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(ChatPalette.dangerSoft, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 10, style: .continuous)
        .strokeBorder(ChatPalette.danger.opacity(0.28), lineWidth: 1)
    }
  }
}

private struct StreamingHeaderBadge: View {
  let isChinese: Bool
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var pulse = false

  var body: some View {
    HStack(spacing: 4) {
      Circle()
        .fill(Color.accentColor)
        .frame(width: 5, height: 5)
        .opacity(reduceMotion ? 0.85 : (pulse ? 1.0 : 0.3))
      Text(verbatim: isChinese ? "生成中" : "Streaming")
        .font(.system(size: 10.5, weight: .medium))
        .foregroundStyle(ChatPalette.tertiaryText)
    }
    .padding(.horizontal, 6)
    .padding(.vertical, 2)
    .background(ChatPalette.mutedSurface, in: Capsule())
    .onAppear {
      guard !reduceMotion else { return }
      withAnimation(.easeInOut(duration: 0.85).repeatForever(autoreverses: true)) {
        pulse = true
      }
    }
  }
}

private struct StreamingDotsIndicator: View {
  let isChinese: Bool
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var phase = 0

  var body: some View {
    HStack(spacing: 6) {
      HStack(spacing: 3.5) {
        ForEach(0..<3, id: \.self) { index in
          Circle()
            .fill(Color.accentColor.opacity(reduceMotion ? 0.65 : (phase == index ? 0.95 : 0.28)))
            .frame(width: 5.5, height: 5.5)
            .scaleEffect(reduceMotion ? 1 : (phase == index ? 1.15 : 0.85))
        }
      }
      .accessibilityHidden(true)
      Text(verbatim: isChinese ? "正在思考…" : "Thinking…")
        .font(.system(size: 12, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
    }
    .task {
      guard !reduceMotion else { return }
      while !Task.isCancelled {
        try? await Task.sleep(nanoseconds: 300_000_000)
        withAnimation(.easeInOut(duration: 0.25)) {
          phase = (phase + 1) % 3
        }
      }
    }
  }
}
