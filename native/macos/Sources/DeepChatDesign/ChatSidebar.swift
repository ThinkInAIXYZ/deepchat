import SwiftUI

/// Native macOS conversation sidebar with unified vertical alignment, crisp card selection,
/// hover quick-actions (Pin / Delete / Menu), collapsible groups, and status footer.
public struct ChatSidebar: View {
  public enum HostStatus: Equatable, Sendable {
    case hidden
    case connected(String)
    case connecting(String)
    case disconnected(String)
  }

  public struct Row: Identifiable, Sendable {
    public enum Status: Sendable {
      case idle, working, completed, failed
    }

    public let id: String
    public let title: String
    public let icon: String?
    public let status: Status
    public let isPinned: Bool
    public let isArchived: Bool
    public let shortcutHint: String?
    public let subtitle: String?
    public let allowsActions: Bool

    public init(
      id: String,
      title: String,
      icon: String? = nil,
      status: Status = .idle,
      isPinned: Bool = false,
      isArchived: Bool = false,
      shortcutHint: String? = nil,
      subtitle: String? = nil,
      allowsActions: Bool = true
    ) {
      self.id = id
      self.title = title
      self.icon = icon
      self.status = status
      self.isPinned = isPinned
      self.isArchived = isArchived
      self.shortcutHint = shortcutHint
      self.subtitle = subtitle
      self.allowsActions = allowsActions
    }
  }

  public struct Group: Identifiable, Sendable {
    public let id: String
    public let title: String
    public let icon: String?
    public let rows: [Row]
    public let workspacePath: String?

    public init(
      id: String,
      title: String,
      icon: String? = nil,
      rows: [Row],
      workspacePath: String? = nil
    ) {
      self.id = id
      self.title = title
      self.icon = icon
      self.rows = rows
      self.workspacePath = workspacePath
    }
  }

  private let agent: String
  private let groups: [Group]
  @Binding private var selection: String?
  @State private var collapsedGroupIDs: Set<String> = []
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.chatIsChinese) private var isChinese
  private let canCreate: Bool
  private let newChatTitle: String
  private let searchTitle: String
  private let emptyTitle: String
  private let emptyDescription: String
  private let topSafeInset: CGFloat
  private let hostStatus: HostStatus
  private let onNewChat: () -> Void
  private let onNewWorkspaceChat: ((String) -> Void)?
  private let onTogglePin: ((String) -> Void)?
  private let onQuickRename: ((String) -> Void)?
  private let onQuickDelete: ((String) -> Void)?
  private let rowActions: ((String) -> AnyView)?
  private let onSearch: (() -> Void)?
  private let navigationFooter: AnyView?
  private let settingsMenu: AnyView?
  private let agentMenu: AnyView?

  public init(
    agent: String,
    groups: [Group],
    selection: Binding<String?>,
    onNewChat: @escaping () -> Void,
    onSearch: (() -> Void)? = nil,
    navigationFooter: AnyView? = nil,
    settingsMenu: AnyView? = nil,
    agentMenu: AnyView? = nil,
    canCreate: Bool = true,
    onNewWorkspaceChat: ((String) -> Void)? = nil,
    rowActions: ((String) -> AnyView)? = nil,
    onTogglePin: ((String) -> Void)? = nil,
    onQuickRename: ((String) -> Void)? = nil,
    onQuickDelete: ((String) -> Void)? = nil,
    topSafeInset: CGFloat = 0,
    hostStatus: HostStatus = .hidden,
    newChatTitle: String = "New Chat",
    searchTitle: String = "Search",
    emptyTitle: String = "No conversations yet",
    emptyDescription: String = "Start a new chat to see it here."
  ) {
    self.agent = agent
    self.groups = groups
    self._selection = selection
    self.onNewChat = onNewChat
    self.canCreate = canCreate
    self.onNewWorkspaceChat = onNewWorkspaceChat
    self.rowActions = rowActions
    self.onTogglePin = onTogglePin
    self.onQuickRename = onQuickRename
    self.onQuickDelete = onQuickDelete
    self.onSearch = onSearch
    self.navigationFooter = navigationFooter
    self.settingsMenu = settingsMenu
    self.agentMenu = agentMenu
    self.topSafeInset = topSafeInset
    self.hostStatus = hostStatus
    self.newChatTitle = newChatTitle
    self.searchTitle = searchTitle
    self.emptyTitle = emptyTitle
    self.emptyDescription = emptyDescription
  }

  public var body: some View {
    VStack(spacing: 0) {
      if topSafeInset > 0 {
        Color.clear.frame(height: topSafeInset)
      }

      // Top rail: Agent filter + New Chat + Command Search (all aligned to exact 10pt outer / 9pt inner rail)
      VStack(spacing: 6) {
        if let agentMenu {
          agentMenu
            .frame(maxWidth: .infinity, alignment: .leading)
            .frame(height: 30)
        } else {
          agentLabel
            .padding(.horizontal, 9)
            .frame(height: 30)
        }

        VStack(spacing: 5) {
          Button(action: onNewChat) {
            HStack(spacing: 8) {
              Image(systemName: "square.and.pencil")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
                .frame(width: 16)
                .accessibilityHidden(true)
              Text(verbatim: newChatTitle)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
                .lineLimit(1)
              Spacer(minLength: 4)
              ShortcutCap("⌘N")
            }
          }
          .buttonStyle(SidebarControlStyle(outlined: true))
          .disabled(!canCreate)

          if let onSearch {
            Button(action: onSearch) {
              HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                  .font(.system(size: 12.5, weight: .medium))
                  .foregroundStyle(ChatPalette.secondaryText)
                  .frame(width: 16)
                  .accessibilityHidden(true)
                Text(verbatim: searchTitle)
                  .font(.system(size: 12.5, weight: .regular))
                  .foregroundStyle(ChatPalette.secondaryText)
                  .lineLimit(1)
                Spacer(minLength: 4)
                ShortcutCap("⌘K")
              }
            }
            .buttonStyle(SidebarControlStyle(outlined: false))
          }
        }
      }
      .padding(.horizontal, 10)
      .padding(.top, topSafeInset > 0 ? 2 : 10)
      .padding(.bottom, 8)

      // Session list or calm empty state
      if groups.allSatisfy({ $0.rows.isEmpty && ($0.workspacePath == nil || onNewWorkspaceChat == nil) }) {
        VStack(spacing: 9) {
          ZStack {
            Circle()
              .fill(ChatPalette.mutedSurface)
              .frame(width: 42, height: 42)
            Image(systemName: "bubble.left.and.bubble.right")
              .font(.system(size: 17, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
          }
          .accessibilityHidden(true)
          Text(verbatim: emptyTitle)
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: emptyDescription)
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
            .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .padding(.horizontal, 20)
        .padding(.top, 36)
      } else {
        sessions
      }

      // Footer rail matching Electron WindowSideBar.vue: Plugins + Theme + Settings & Status
      if navigationFooter != nil || settingsMenu != nil || hostStatus != .hidden {
        Divider().opacity(0.6)
        VStack(spacing: 4) {
          if let navigationFooter {
            navigationFooter
          }
          if settingsMenu != nil || hostStatus != .hidden {
            HStack(spacing: 8) {
              if let settingsMenu {
                settingsMenu
              }
              Spacer(minLength: 4)
              statusPill
            }
          }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
      }
    }
    .frame(maxHeight: .infinity)
    .background(ChatPalette.sidebarSurface)
  }

  @ViewBuilder private var statusPill: some View {
    switch hostStatus {
    case .hidden:
      EmptyView()
    case .connected(let label):
      HStack(spacing: 5) {
        Circle()
          .fill(ChatPalette.success)
          .frame(width: 6.5, height: 6.5)
        Text(verbatim: label)
          .font(.system(size: 11, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(1)
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 3.5)
      .background(ChatPalette.hoverFill.opacity(0.75), in: Capsule())
      .help(label)
    case .connecting(let label):
      HStack(spacing: 5) {
        ProgressView().controlSize(.mini).scaleEffect(0.7)
        Text(verbatim: label)
          .font(.system(size: 11, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(1)
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 3.5)
      .background(ChatPalette.hoverFill.opacity(0.75), in: Capsule())
    case .disconnected(let label):
      HStack(spacing: 5) {
        Circle()
          .fill(ChatPalette.danger)
          .frame(width: 6.5, height: 6.5)
        Text(verbatim: label)
          .font(.system(size: 11, weight: .medium))
          .foregroundStyle(ChatPalette.danger)
          .lineLimit(1)
      }
      .padding(.horizontal, 8)
      .padding(.vertical, 3.5)
      .background(ChatPalette.dangerSoft, in: Capsule())
      .help(label)
    }
  }

  private var sessions: some View {
    ScrollView {
      LazyVStack(alignment: .leading, spacing: 10) {
        ForEach(groups) { group in
          let collapsed = collapsedGroupIDs.contains(group.id)
          VStack(alignment: .leading, spacing: 2) {
            SidebarSectionHeader(
              group: group,
              collapsed: collapsed,
              canCreate: canCreate,
              onToggle: {
                let animation = reduceMotion ? nil : ChatMotion.control
                withAnimation(animation) {
                  if collapsed { collapsedGroupIDs.remove(group.id) }
                  else { collapsedGroupIDs.insert(group.id) }
                }
              },
              onNewWorkspaceChat: onNewWorkspaceChat
            )

            if !collapsed {
              ForEach(group.rows) { row in
                let isSelected = selection == row.id
                let item = SidebarSessionRow(
                  row: row,
                  isSelected: isSelected,
                  onSelect: { selection = row.id },
                  onTogglePin: (row.allowsActions && !row.isArchived && onTogglePin != nil)
                    ? { onTogglePin?(row.id) } : nil,
                  onQuickDelete: (row.allowsActions && onQuickDelete != nil)
                    ? { onQuickDelete?(row.id) } : nil,
                  menuContent: row.allowsActions ? rowActions.map { builder in { builder(row.id) } } : nil
                )
                if row.allowsActions, let rowActions {
                  item
                    .contextMenu { rowActions(row.id) }
                    .simultaneousGesture(TapGesture(count: 2).onEnded {
                      onQuickRename?(row.id)
                    })
                } else {
                  item
                }
              }
            }
          }
        }
      }
      .padding(.horizontal, 10)
      .padding(.top, 2)
      .padding(.bottom, 12)
    }
    .onChange(of: selectedGroupID) { id in
      if let id { collapsedGroupIDs.remove(id) }
    }
    .onChange(of: selection) { _ in
      if let id = selectedGroupID { collapsedGroupIDs.remove(id) }
    }
    .onChange(of: groups.map(\.id)) { ids in
      collapsedGroupIDs.formIntersection(ids)
    }
    .accessibilityLabel(isChinese ? "对话列表" : "Conversations")
  }

  private var selectedGroupID: String? {
    guard let selection else { return nil }
    return groups.first(where: { $0.rows.contains(where: { $0.id == selection }) })?.id
  }

  private var agentLabel: some View {
    HStack(spacing: 8) {
      Image(systemName: "square.stack.3d.up")
        .font(.system(size: 13, weight: .semibold))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: 16)
        .accessibilityHidden(true)
      Text(verbatim: agent)
        .font(.system(size: 13, weight: .semibold))
        .foregroundStyle(ChatPalette.text)
        .lineLimit(1)
      Spacer(minLength: 0)
    }
  }
}

private struct SidebarSectionHeader: View {
  let group: ChatSidebar.Group
  let collapsed: Bool
  let canCreate: Bool
  let onToggle: () -> Void
  let onNewWorkspaceChat: ((String) -> Void)?
  @Environment(\.chatIsChinese) private var isChinese
  @State private var hovering = false

  var body: some View {
    HStack(spacing: 6) {
      Button(action: onToggle) {
        HStack(spacing: 5) {
          Image(systemName: "chevron.right")
            .font(.system(size: 8.5, weight: .bold))
            .rotationEffect(.degrees(collapsed ? 0 : 90))
            .foregroundStyle(ChatPalette.tertiaryText)
            .frame(width: 10)
            .accessibilityHidden(true)
          if let icon = group.icon {
            Image(systemName: icon)
              .font(.system(size: 10.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .accessibilityHidden(true)
          }
          Text(verbatim: group.title)
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(1)
          if collapsed && !group.rows.isEmpty {
            Text("\(group.rows.count)")
              .font(.system(size: 10, weight: .medium).monospacedDigit())
              .foregroundStyle(ChatPalette.tertiaryText)
              .padding(.horizontal, 5)
              .padding(.vertical, 1)
              .background(ChatPalette.hoverFill.opacity(0.75), in: Capsule())
          }
          Spacer(minLength: 0)
        }
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .accessibilityValue(collapsed ? Text(verbatim: isChinese ? "已折叠" : "Collapsed") : Text(verbatim: isChinese ? "已展开" : "Expanded"))
      .disabled(group.rows.isEmpty)

      if let path = group.workspacePath, let onNewWorkspaceChat {
        Button { onNewWorkspaceChat(path) } label: {
          Image(systemName: "plus")
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(hovering ? ChatPalette.text : ChatPalette.secondaryText)
            .frame(width: 20, height: 20)
            .background(hovering ? ChatPalette.hoverFill : .clear, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
        }
        .buttonStyle(.plain)
        .opacity(hovering || group.rows.isEmpty ? 1 : 0.45)
        .help(isChinese ? "在「\(group.title)」中新建对话" : "New Chat in \(group.title)")
        .accessibilityLabel(isChinese ? "在「\(group.title)」中新建对话" : "New Chat in \(group.title)")
        .disabled(!canCreate)
      }
    }
    .padding(.horizontal, 9)
    .padding(.vertical, 3)
    .onHover { hovering = $0 }
  }
}

private struct SidebarSessionRow: View {
  let row: ChatSidebar.Row
  let isSelected: Bool
  let onSelect: () -> Void
  let onTogglePin: (() -> Void)?
  let onQuickDelete: (() -> Void)?
  let menuContent: (() -> AnyView)?
  @Environment(\.colorScheme) private var colorScheme
  @Environment(\.chatIsChinese) private var isChinese
  @State private var hovering = false

  private var hasActions: Bool {
    onTogglePin != nil || onQuickDelete != nil || menuContent != nil
  }

  private var hasSubtitle: Bool {
    if let subtitle = row.subtitle, !subtitle.isEmpty { return true }
    return false
  }

  private var rowBackgroundColor: Color {
    if isSelected {
      return colorScheme == .dark ? ChatPalette.selection : ChatPalette.elevatedSurface
    }
    if hovering {
      return ChatPalette.hoverFill.opacity(0.85)
    }
    return .clear
  }

  private var actionsSlotWidth: CGFloat {
    var count = 0
    if onTogglePin != nil { count += 1 }
    if onQuickDelete != nil { count += 1 }
    if menuContent != nil { count += 1 }
    return CGFloat(count) * 24 + 10
  }

  var body: some View {
    let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
    let showActions = hovering && hasActions
    HStack(spacing: 8) {
      if let icon = row.icon {
        Image(systemName: icon)
          .font(.system(size: 12, weight: .medium))
          .foregroundStyle(isSelected ? ChatPalette.text : ChatPalette.secondaryText)
          .frame(width: 16)
          .accessibilityHidden(true)
      }

      VStack(alignment: .leading, spacing: 1.5) {
        Text(verbatim: row.title)
          .lineLimit(1)
          .font(.system(size: 13, weight: isSelected ? .medium : .regular))
          .foregroundStyle(isSelected ? ChatPalette.text : ChatPalette.text.opacity(0.88))
        if let subtitle = row.subtitle, !subtitle.isEmpty {
          Text(verbatim: subtitle)
            .lineLimit(1)
            .font(.system(size: 10.5))
            .foregroundStyle(ChatPalette.secondaryText)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      .mask {
        if showActions {
          HStack(spacing: 0) {
            Rectangle().fill(Color.black)
            LinearGradient(colors: [.black, .clear], startPoint: .leading, endPoint: .trailing)
              .frame(width: 22)
            Color.clear.frame(width: max(actionsSlotWidth - 8, 0))
          }
        } else {
          Rectangle().fill(Color.black)
        }
      }

      HStack(spacing: 5) {
        if let hint = row.shortcutHint, !hint.isEmpty {
          Text(verbatim: hint)
            .font(.system(size: 10, weight: .medium, design: .rounded))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        statusIcon.accessibilityHidden(true)
      }
      .opacity(showActions ? 0 : 1)
    }
    .padding(.horizontal, 9)
    .frame(maxWidth: .infinity, alignment: .leading)
    .frame(height: hasSubtitle ? 44 : 32)
    .background {
      shape.fill(rowBackgroundColor)
    }
    .overlay(alignment: .trailing) {
      if showActions {
        HStack(spacing: 2) {
          if let onTogglePin {
            SidebarRowActionButton(
              systemImage: row.isPinned ? "pin.slash" : "pin",
              help: row.isPinned
                ? (isChinese ? "取消置顶" : "Unpin Chat")
                : (isChinese ? "置顶对话" : "Pin Chat"),
              action: onTogglePin
            )
          }
          if let onQuickDelete {
            SidebarRowActionButton(
              systemImage: "trash",
              help: isChinese ? "删除对话" : "Delete Chat",
              isDestructive: true,
              action: onQuickDelete
            )
          }
          if let menuContent {
            Menu {
              menuContent()
            } label: {
              Image(systemName: "ellipsis")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(ChatPalette.secondaryText)
                .frame(width: 22, height: 22)
                .contentShape(Rectangle())
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
          }
        }
        .padding(.trailing, 6)
      }
    }
    .overlay {
      if isSelected {
        shape.strokeBorder(
          colorScheme == .dark ? ChatPalette.separator.opacity(0.8) : ChatPalette.subtleBorder,
          lineWidth: 1
        )
        .allowsHitTesting(false)
      }
    }
    .shadow(
      color: isSelected && colorScheme == .light ? ChatPalette.subtleShadow : .clear,
      radius: 2,
      y: 1
    )
    .contentShape(shape)
    .onTapGesture(perform: onSelect)
    .onHover { hovering = $0 }
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(Text(verbatim: row.title))
    .accessibilityValue(Text(verbatim: statusDescription))
    .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : .isButton)
  }

  @ViewBuilder private var statusIcon: some View {
    switch row.status {
    case .idle:
      EmptyView()
    case .working:
      SidebarPulseDot()
    case .completed:
      Image(systemName: "checkmark.circle.fill")
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.success.opacity(0.85))
    case .failed:
      Image(systemName: "exclamationmark.circle.fill")
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.danger)
    }
  }

  private var statusDescription: String {
    switch row.status {
    case .idle: return ""
    case .working: return isChinese ? "正在生成回复" : "Generating response"
    case .completed: return isChinese ? "回复已完成" : "Response complete"
    case .failed: return isChinese ? "回复失败" : "Response failed"
    }
  }
}

private struct SidebarRowActionButton: View {
  let systemImage: String
  let help: String
  var isDestructive: Bool = false
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      Image(systemName: systemImage)
        .font(.system(size: 10.5, weight: .medium))
        .foregroundStyle(
          hovering
            ? (isDestructive ? ChatPalette.danger : ChatPalette.text)
            : ChatPalette.secondaryText
        )
        .frame(width: 22, height: 22)
        .background(
          hovering ? ChatPalette.hoverFill : .clear,
          in: RoundedRectangle(cornerRadius: 5, style: .continuous)
        )
        .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .onHover { hovering = $0 }
    .help(help)
  }
}

private struct SidebarPulseDot: View {
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var pulsing = false

  var body: some View {
    Circle()
      .fill(Color.accentColor)
      .frame(width: 7, height: 7)
      .scaleEffect(pulsing ? 1.25 : 0.78)
      .opacity(pulsing ? 1.0 : 0.45)
      .onAppear {
        guard !reduceMotion else { return }
        withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) {
          pulsing = true
        }
      }
  }
}

public struct ShortcutCap: View {
  let keys: String

  public init(_ keys: String) {
    self.keys = keys
  }

  public var body: some View {
    Text(verbatim: keys)
      .font(.system(size: 10, weight: .medium, design: .rounded))
      .foregroundStyle(ChatPalette.tertiaryText)
      .padding(.horizontal, 5)
      .padding(.vertical, 1.5)
      .background(ChatPalette.hoverFill.opacity(0.85), in: RoundedRectangle(cornerRadius: 4.5, style: .continuous))
  }
}

private struct SidebarControlStyle: ButtonStyle {
  @Environment(\.isEnabled) private var isEnabled
  @Environment(\.colorScheme) private var colorScheme
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.chatIsChinese) private var isChinese
  @State private var hovering = false
  var outlined = false

  func makeBody(configuration: Configuration) -> some View {
    let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
    configuration.label
      .foregroundStyle(ChatPalette.text)
      .padding(.horizontal, 9)
      .frame(height: 32)
      .frame(maxWidth: .infinity, alignment: .leading)
      .contentShape(shape)
      .background {
        shape.fill(
          isEnabled && configuration.isPressed
            ? ChatPalette.selection
            : isEnabled && hovering
              ? ChatPalette.hoverFill
              : outlined ? ChatPalette.elevatedSurface : ChatPalette.hoverFill.opacity(0.45)
        )
      }
      .overlay {
        if outlined {
          shape.strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
        }
      }
      .shadow(
        color: outlined && colorScheme == .light ? ChatPalette.subtleShadow : .clear,
        radius: 2,
        y: 1
      )
      .scaleEffect(!reduceMotion && configuration.isPressed ? 0.985 : 1)
      .animation(!reduceMotion ? ChatMotion.control : nil, value: configuration.isPressed)
      .opacity(isEnabled ? 1 : 0.5)
      .onHover { hovering = $0 }
  }
}
