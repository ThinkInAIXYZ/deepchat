import SwiftUI

/// The conversation rail. The caller supplies presentation data and owns selection and actions.
public struct ChatSidebar: View {
  public struct Row: Identifiable, Sendable {
    public enum Status: Sendable {
      case idle, working, completed, failed
    }

    public let id: String
    public let title: String
    public let icon: String?
    public let status: Status

    public init(id: String, title: String, icon: String? = nil, status: Status = .idle) {
      self.id = id
      self.title = title
      self.icon = icon
      self.status = status
    }
  }

  public struct Group: Identifiable, Sendable {
    public let id: String
    public let title: String
    public let icon: String?
    public let rows: [Row]

    public init(id: String, title: String, icon: String? = nil, rows: [Row]) {
      self.id = id
      self.title = title
      self.icon = icon
      self.rows = rows
    }
  }

  private let agent: String
  private let groups: [Group]
  @Binding private var selection: String?
  @ChatUsesGlass private var usesGlass
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  private let canCreate: Bool
  private let onNewChat: () -> Void
  private let rowActions: ((String) -> AnyView)?
  private let onSearch: (() -> Void)?
  private let onSettings: (() -> Void)?
  private let onAgent: (() -> Void)?

  public init(
    agent: String,
    groups: [Group],
    selection: Binding<String?>,
    onNewChat: @escaping () -> Void,
    onSearch: (() -> Void)? = nil,
    onSettings: (() -> Void)? = nil,
    onAgent: (() -> Void)? = nil,
    canCreate: Bool = true,
    rowActions: ((String) -> AnyView)? = nil
  ) {
    self.agent = agent
    self.groups = groups
    self._selection = selection
    self.onNewChat = onNewChat
    self.canCreate = canCreate
    self.rowActions = rowActions
    self.onSearch = onSearch
    self.onSettings = onSettings
    self.onAgent = onAgent
  }

  public var body: some View {
    VStack(spacing: 0) {
      VStack(spacing: 3) {
        if let onAgent {
          Button(action: onAgent) {
            HStack {
              agentLabel
              Image(systemName: "chevron.down")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(ChatPalette.secondaryText)
                .accessibilityHidden(true)
            }
          }
          .buttonStyle(SidebarControlStyle())
        } else {
          agentLabel.padding(.horizontal, 8).frame(height: 32)
        }

        Button(action: onNewChat) {
          controlLabel("New Chat", icon: "square.and.pencil", weight: .semibold)
        }
        .buttonStyle(SidebarControlStyle(outlined: true))
        .disabled(!canCreate)

        if let onSearch {
          Button(action: onSearch) {
            controlLabel("Search", icon: "magnifyingglass")
          }
          .buttonStyle(SidebarControlStyle())
        }
      }
      .padding(.horizontal, usesGlass ? 12 : 10)
      .padding(.top, usesGlass ? 12 : 10)
      .padding(.bottom, 8)

      if groups.allSatisfy({ $0.rows.isEmpty }) {
        VStack(spacing: 7) {
          Image(systemName: "bubble.left.and.bubble.right")
            .font(.system(size: 19))
            .foregroundStyle(ChatPalette.secondaryText)
            .accessibilityHidden(true)
          Text("No conversations yet").font(.subheadline.weight(.medium))
          Text("Start a new chat to see it here.")
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
            .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .padding(.horizontal, 16)
        .padding(.top, 24)
      } else if #available(macOS 13, *) {
        sessions.scrollContentBackground(.hidden)
      } else {
        sessions
      }

      if let onSettings {
        Divider()
        Button(action: onSettings) {
          controlLabel("Settings", icon: "gearshape")
        }
        .buttonStyle(SidebarControlStyle())
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
      }
    }
    .frame(maxHeight: .infinity)
    .background {
      if reduceTransparency {
        ChatPalette.mutedSurface
      } else {
        Rectangle().fill(.regularMaterial)
      }
    }
  }

  private var sessions: some View {
    List(selection: $selection) {
      ForEach(groups) { group in
        Section {
          ForEach(group.rows) { row in
            if let rowActions {
              SidebarSessionRow(row: row)
                .contextMenu { rowActions(row.id) }
                .tag(row.id)
            } else {
              SidebarSessionRow(row: row)
                .tag(row.id)
            }
          }
        } header: {
          if let icon = group.icon {
            Label(group.title, systemImage: icon).textCase(nil)
          } else {
            Text(verbatim: group.title).textCase(nil)
          }
        }
      }
    }
    .listStyle(.sidebar)
    .environment(\.defaultMinListRowHeight, 30)
    .accessibilityLabel("Conversations")
  }

  private var agentLabel: some View {
    HStack(spacing: 9) {
      Image(systemName: "square.stack")
        .font(.system(size: 14, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: 16)
        .accessibilityHidden(true)
      Text(verbatim: agent)
        .font(.system(size: 13, weight: .semibold))
        .lineLimit(1)
      Spacer(minLength: 0)
    }
  }

  private func controlLabel(
    _ title: LocalizedStringKey, icon: String, weight: Font.Weight = .regular
  ) -> some View {
    HStack(spacing: 9) {
      Image(systemName: icon)
        .font(.system(size: 14, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: 16)
        .accessibilityHidden(true)
      Text(title).font(.system(size: 13, weight: weight)).lineLimit(1)
      Spacer(minLength: 0)
    }
  }
}

private struct SidebarSessionRow: View {
  let row: ChatSidebar.Row

  var body: some View {
    HStack(spacing: 7) {
      if let icon = row.icon {
        Image(systemName: icon)
          .font(.system(size: 12, weight: .medium))
          .accessibilityHidden(true)
      }
      Text(verbatim: row.title)
        .lineLimit(1)
        .font(.system(size: 13))
      Spacer(minLength: 4)
      statusIcon.accessibilityHidden(true)
    }
    .font(.system(size: 11, weight: .medium))
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(Text(verbatim: row.title))
    .accessibilityValue(Text(statusDescription))
  }

  @ViewBuilder private var statusIcon: some View {
    switch row.status {
    case .idle:
      EmptyView()
    case .working:
      ProgressView().controlSize(.small).frame(width: 14, height: 14)
    case .completed:
      Image(systemName: "checkmark").foregroundStyle(.secondary)
    case .failed:
      Image(systemName: "exclamationmark.circle").foregroundStyle(ChatPalette.danger)
    }
  }

  private var statusDescription: LocalizedStringKey {
    switch row.status {
    case .idle: ""
    case .working: "Generating response"
    case .completed: "Response complete"
    case .failed: "Response failed"
    }
  }
}

private struct SidebarControlStyle: ButtonStyle {
  @Environment(\.isEnabled) private var isEnabled
  @ChatUsesGlass private var usesGlass
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var hovering = false
  var outlined = false

  func makeBody(configuration: Configuration) -> some View {
    let glass = outlined && usesGlass
    let shape = RoundedRectangle(cornerRadius: glass ? 16 : 7, style: .continuous)
    configuration.label
      .foregroundStyle(ChatPalette.text)
      .padding(.horizontal, 8)
      .frame(height: glass ? 36 : 32)
      .contentShape(shape)
      .background {
        if !glass {
          shape.fill(
            isEnabled && (configuration.isPressed || hovering)
              ? ChatPalette.selection : outlined ? ChatPalette.surface : .clear
          )
        }
      }
      .overlay {
        if outlined && !glass { shape.strokeBorder(ChatPalette.separator, lineWidth: 1) }
      }
      .modifier(SidebarGlassControl(shape: shape, glass: glass, interactive: isEnabled && !reduceMotion))
      .scaleEffect(glass && !reduceMotion && configuration.isPressed ? 0.985 : 1)
      .animation(glass && !reduceMotion ? ChatMotion.control : nil, value: configuration.isPressed)
      .opacity(isEnabled ? 1 : 0.55)
      .onHover { hovering = $0 }
  }
}

private struct SidebarGlassControl: ViewModifier {
  let shape: RoundedRectangle
  let glass: Bool
  let interactive: Bool

  func body(content: Content) -> some View {
    if glass {
      content.chatGlass(in: shape, interactive: interactive)
    } else {
      content
    }
  }
}
