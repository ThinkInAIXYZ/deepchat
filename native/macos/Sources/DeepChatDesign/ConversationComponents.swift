import SwiftUI

/// A compact workspace breadcrumb, conversation title, and caller-owned actions.
public struct ConversationHeader<Actions: View>: View {
  private let title: String
  private let workspace: String?
  private let workspaceHelp: String?
  private let actions: Actions
  @ChatUsesGlass private var usesGlass

  public init(title: String, workspace: String? = nil, workspaceHelp: String? = nil,
    @ViewBuilder actions: () -> Actions
  ) {
    self.title = title
    self.workspace = workspace
    self.workspaceHelp = workspaceHelp
    self.actions = actions()
  }

  public var body: some View {
    HStack(spacing: 12) {
      HStack(spacing: 7) {
        if let workspace, !workspace.isEmpty {
          Label {
            Text(verbatim: workspace).lineLimit(1)
          } icon: {
            Image(systemName: "folder").accessibilityHidden(true)
          }
          .font(.subheadline)
          .foregroundStyle(ChatPalette.secondaryText)
          .help(workspaceHelp ?? workspace)
          Image(systemName: "chevron.right")
            .font(.caption2.weight(.semibold))
            .foregroundStyle(ChatPalette.secondaryText)
            .accessibilityHidden(true)
        }
        Text(verbatim: title)
          .font(.body.weight(.semibold))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
          .layoutPriority(1)
          .accessibilityAddTraits(.isHeader)
          .help(title)
      }
      Spacer(minLength: 0)
      if Actions.self != EmptyView.self {
        actions.fixedSize(horizontal: true, vertical: false)
          .padding(.horizontal, usesGlass ? 10 : 0)
          .padding(.vertical, usesGlass ? 5 : 0)
          .chatGlass(in: Capsule(), interactive: true)
      }
    }
    .padding(.horizontal, 18)
    .padding(.vertical, 8)
    .frame(minHeight: 44)
    .background(ChatPalette.canvas)
  }
}

extension ConversationHeader where Actions == EmptyView {
  public init(title: String, workspace: String? = nil) {
    self.init(title: title, workspace: workspace) { EmptyView() }
  }
}

/// The two roles differ by alignment and surface, not by color alone.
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
  private let searchMatches: [ConversationSearchText.Match]
  private let activeMatch: ConversationSearchText.Match?

  public init(
    role: Role,
    name: String? = nil,
    text: String,
    timestamp: String? = nil,
    state: State = .complete,
    symbol: String? = nil,
    searchMatches: [ConversationSearchText.Match] = [],
    activeMatch: ConversationSearchText.Match? = nil
  ) {
    self.role = role
    self.name = name
    self.text = text
    self.timestamp = timestamp
    self.state = state
    self.symbol = symbol
    self.searchMatches = searchMatches
    self.activeMatch = activeMatch
  }

  public var body: some View {
    HStack(alignment: .top, spacing: 9) {
      if role == .assistant { avatar }
      if role == .user { Spacer(minLength: 52) }
      VStack(alignment: role == .user ? .trailing : .leading, spacing: 6) {
        metadata
        if !text.isEmpty {
          if role == .user {
            selectableText
              .padding(.horizontal, 12)
              .padding(.vertical, 9)
              .background(
                ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: ChatMetrics.bubbleRadius)
              )
          } else if state == .streaming {
            selectableText
          } else {
            AssistantMarkdown(source: text, searchMatches: searchMatches, activeMatch: activeMatch)
              .equatable()
              .font(.body)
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

  private var avatar: some View {
    Image(systemName: symbol ?? "sparkle")
      .font(.caption.weight(.semibold))
      .foregroundStyle(ChatPalette.secondaryText)
      .frame(width: 22, height: 22)
      .accessibilityHidden(true)
  }

  private var metadata: some View {
    HStack(spacing: 7) {
      if role == .user { time }
      Group {
        if let name, !name.isEmpty {
          Text(verbatim: name)
        } else {
          Text(role == .user ? LocalizedStringKey("You") : LocalizedStringKey("Assistant"))
        }
      }
      .font(.caption.weight(.semibold))
      .foregroundStyle(ChatPalette.text)
      .lineLimit(1)
      .layoutPriority(1)
      if role == .assistant { time }
    }
    .font(.caption)
    .frame(minHeight: 22)
  }

  @ViewBuilder private var time: some View {
    if let timestamp, !timestamp.isEmpty {
      Text(verbatim: timestamp)
        .foregroundStyle(ChatPalette.secondaryText)
        .lineLimit(1)
        .monospacedDigit()
    }
  }

  private var selectableText: some View {
    // User and model output are content, not localization keys.
    let rendered = searchMatches.isEmpty ? Text(verbatim: text) : Text(ConversationSearchText.marked(
      AttributedString(text), matches: searchMatches.filter { $0.part == .body }, active: activeMatch))
    return rendered
      .font(.body)
      .foregroundStyle(ChatPalette.text)
      .lineSpacing(3)
      .fixedSize(horizontal: false, vertical: true)
      .textSelection(.enabled)
  }

  @ViewBuilder private var status: some View {
    switch state {
    case .complete:
      EmptyView()
    case .streaming:
      HStack(spacing: 6) {
        ProgressView().controlSize(.small).accessibilityHidden(true)
        Text("Generating response…")
      }
      .font(.caption)
      .foregroundStyle(ChatPalette.secondaryText)
    case .stopped:
      Label("Response stopped", systemImage: "stop.circle")
        .font(.caption)
        .foregroundStyle(ChatPalette.secondaryText)
    case .failed(let explanation):
      Label {
        VStack(alignment: .leading, spacing: 3) {
          Text("Couldn’t generate a response").fontWeight(.medium)
          if !explanation.isEmpty {
            Text(verbatim: explanation).foregroundStyle(ChatPalette.secondaryText)
          }
        }
      } icon: {
        Image(systemName: "exclamationmark.circle").foregroundStyle(ChatPalette.danger)
      }
      .font(.caption)
    }
  }
}
