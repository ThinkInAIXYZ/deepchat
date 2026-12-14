import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Pure parser for active `@` mention and `/` slash triggers at the end of a composer draft.
struct ComposerMentionTrigger: Equatable, Sendable {
  enum Kind: Equatable, Sendable {
    case at
    case slash
  }

  let kind: Kind
  let query: String
  let tokenRange: Range<String.Index>

  /// Detects a live `@query` (after start/space/newline) or `/query` (at start of final line)
  /// at the trailing edge of `draft`, ignoring mid-word emails (`a@b.com`) and URLs (`https://a/b`).
  static func detect(in draft: String) -> ComposerMentionTrigger? {
    guard !draft.isEmpty else { return nil }
    // If draft ends with whitespace or newline, no active incomplete mention token is open.
    if let last = draft.last, last.isWhitespace || last.isNewline {
      return nil
    }

    var tokenStart = draft.endIndex
    while tokenStart > draft.startIndex {
      let prev = draft.index(before: tokenStart)
      let ch = draft[prev]
      if ch.isWhitespace || ch.isNewline {
        break
      }
      tokenStart = prev
    }

    let token = draft[tokenStart...]
    guard let first = token.first else { return nil }

    if first == "@" {
      let query = String(token.dropFirst())
      // Ignore already-quoted session references or invalid control chars.
      guard !query.hasPrefix("\""),
        !query.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains)
      else { return nil }
      return ComposerMentionTrigger(kind: .at, query: query, tokenRange: tokenStart..<draft.endIndex)
    }

    if first == "/" {
      // Slash commands only trigger at the start of the final line (allowing leading spaces).
      let lineStart = draft[..<tokenStart].lastIndex(where: \.isNewline).map { draft.index(after: $0) } ?? draft.startIndex
      let beforeOnLine = draft[lineStart..<tokenStart]
      guard beforeOnLine.allSatisfy({ $0 == " " || $0 == "\t" }) else { return nil }
      let query = String(token.dropFirst())
      guard !query.contains("/") else { return nil }
      return ComposerMentionTrigger(kind: .slash, query: query, tokenRange: tokenStart..<draft.endIndex)
    }

    return nil
  }

  func replacing(in draft: String, with replacement: String) -> String {
    var result = draft
    result.replaceSubrange(tokenRange, with: replacement)
    return result
  }

  func removingToken(in draft: String) -> String {
    var prefix = String(draft[..<tokenRange.lowerBound])
    if kind == .slash {
      // Drop trailing newline when slash command occupied its own final line.
      while prefix.last == " " || prefix.last == "\t" { prefix.removeLast() }
      if prefix.last?.isNewline == true { prefix.removeLast() }
    }
    return prefix
  }
}

struct ComposerMentionItem: Identifiable {
  enum Category: String, CaseIterable {
    case file
    case session
    case skill
    case mcp
    case command
  }

  enum Payload {
    case workspaceFile(WorkspaceSnapshot.SearchHit, workspaceURL: URL)
    case session(ChatSession)
    case skill(SkillLibraryStore.SkillItem)
    case promptTemplate(CustomPromptTemplate)
    case mcpServer(ChatMCPServer)
    case browseSkillFile
    case compact
  }

  let id: String
  let category: Category
  let icon: String
  let title: String
  let subtitle: String
  let badge: String?
  let payload: Payload
}

@MainActor
final class ComposerMentionController: ObservableObject {
  @Published private(set) var workspaceFiles: [WorkspaceSnapshot.SearchHit] = []
  @Published private(set) var searchingFiles = false
  @Published private(set) var mcpServers: [ChatMCPServer] = []
  @Published var selectedIndex: Int = 0
  @Published var dismissedDraft: String?

  private var searchTask: Task<Void, Never>?
  private var lastFileSearchKey: String?
  private var loadedMCPForReady = false

  func sync(draft: String, workspaceURL: URL?, hostReady: Bool, fetchMCP: @escaping () async -> [ChatMCPServer]) {
    if dismissedDraft != nil && dismissedDraft != draft {
      dismissedDraft = nil
    }
    guard dismissedDraft != draft, let trigger = ComposerMentionTrigger.detect(in: draft) else {
      searchTask?.cancel()
      searchTask = nil
      searchingFiles = false
      selectedIndex = 0
      return
    }

    if hostReady && !loadedMCPForReady {
      loadedMCPForReady = true
      Task { @MainActor in
        let loaded = await fetchMCP()
        self.mcpServers = loaded
      }
    }

    guard trigger.kind == .at else {
      searchTask?.cancel()
      searchingFiles = false
      return
    }

    guard let workspaceURL else {
      searchTask?.cancel()
      workspaceFiles = []
      searchingFiles = false
      lastFileSearchKey = nil
      return
    }

    let normalizedURL = workspaceURL.standardizedFileURL
    let key = "\(normalizedURL.path)|\(trigger.query)"
    if key == lastFileSearchKey { return }
    lastFileSearchKey = key
    searchTask?.cancel()
    searchingFiles = true
    let query = trigger.query

    searchTask = Task { @MainActor in
      try? await Task.sleep(nanoseconds: 55_000_000)
      guard !Task.isCancelled else { return }
      let hits = await Task.detached(priority: .userInitiated) { () -> [WorkspaceSnapshot.SearchHit] in
        guard let snapshot = try? WorkspaceSnapshot(directory: normalizedURL) else { return [] }
        return (try? snapshot.searchFiles(query: query, limit: 8)) ?? []
      }.value
      guard !Task.isCancelled else { return }
      self.workspaceFiles = hits
      self.searchingFiles = false
      self.selectedIndex = 0
    }
  }

  func resetForContextChange() {
    searchTask?.cancel()
    searchTask = nil
    workspaceFiles = []
    searchingFiles = false
    selectedIndex = 0
    dismissedDraft = nil
    lastFileSearchKey = nil
  }

  func invalidateMCPCache() {
    loadedMCPForReady = false
  }

  func activeTrigger(in draft: String) -> ComposerMentionTrigger? {
    guard dismissedDraft != draft else { return nil }
    return ComposerMentionTrigger.detect(in: draft)
  }

  func items(
    for trigger: ComposerMentionTrigger,
    workspaceURL: URL?,
    sessions: [ChatSession],
    currentSessionID: String?,
    skills: [SkillLibraryStore.SkillItem],
    canAttachSkill: Bool,
    canCompact: Bool,
    prefs: AppPreferences
  ) -> [ComposerMentionItem] {
    let q = trigger.query.trimmingCharacters(in: .whitespacesAndNewlines)
    var list: [ComposerMentionItem] = []

    switch trigger.kind {
    case .at:
      if let workspaceURL {
        for hit in workspaceFiles.prefix(8) {
          list.append(ComposerMentionItem(
            id: "file:\(hit.relativePath)",
            category: .file,
            icon: Self.fileIcon(for: hit.name),
            title: hit.name,
            subtitle: hit.relativePath,
            badge: "@",
            payload: .workspaceFile(hit, workspaceURL: workspaceURL)
          ))
        }
      }

      let matchingSessions = sessions
        .filter { !$0.isArchived && $0.id != currentSessionID }
        .filter { session in
          guard !q.isEmpty else { return true }
          return session.displayTitle.localizedStandardContains(q)
            || (session.projectPath?.localizedStandardContains(q) == true)
        }
        .prefix(5)
      for session in matchingSessions {
        let subtitle: String
        if let path = session.projectPath, !path.isEmpty {
          subtitle = URL(fileURLWithPath: path).lastPathComponent
        } else {
          subtitle = prefs.text("Conversation", zh: "历史对话")
        }
        list.append(ComposerMentionItem(
          id: "session:\(session.id)",
          category: .session,
          icon: "bubble.left.and.text.bubble.right",
          title: session.displayTitle,
          subtitle: subtitle,
          badge: "↗",
          payload: .session(session)
        ))
      }

      if canAttachSkill {
        let matchingSkills = skills.filter { skill in
          guard !q.isEmpty else { return true }
          return skill.title.localizedStandardContains(q)
            || skill.id.localizedStandardContains(q)
            || skill.summary.localizedStandardContains(q)
        }.prefix(4)
        for skill in matchingSkills {
          list.append(ComposerMentionItem(
            id: "skill:\(skill.id)",
            category: .skill,
            icon: "wand.and.stars",
            title: skill.title,
            subtitle: skill.summary.isEmpty ? "/\(skill.id)" : skill.summary,
            badge: "SK",
            payload: .skill(skill)
          ))
        }
      }

      let matchingMCP = mcpServers
        .filter(\.enabled)
        .filter { server in
          guard !q.isEmpty else { return true }
          return server.id.localizedStandardContains(q)
        }
        .prefix(4)
      for server in matchingMCP {
        list.append(ComposerMentionItem(
          id: "mcp:\(server.id)",
          category: .mcp,
          icon: "server.rack",
          title: server.id,
          subtitle: prefs.text("MCP server (\(server.transport.rawValue))", zh: "MCP 工具服务（\(server.transport.rawValue)）"),
          badge: "MCP",
          payload: .mcpServer(server)
        ))
      }

    case .slash:
      if canAttachSkill {
        let matchingSkills = skills.filter { skill in
          guard !q.isEmpty else { return true }
          return skill.title.localizedStandardContains(q)
            || skill.id.localizedStandardContains(q)
            || skill.summary.localizedStandardContains(q)
        }.prefix(6)
        for skill in matchingSkills {
          list.append(ComposerMentionItem(
            id: "slash-skill:\(skill.id)",
            category: .skill,
            icon: "wand.and.stars",
            title: skill.title,
            subtitle: skill.summary.isEmpty ? prefs.text("Attach saved skill prompt", zh: "附加已保存的技能提示词") : skill.summary,
            badge: "/\(skill.id)",
            payload: .skill(skill)
          ))
        }

        if q.isEmpty || "skill".localizedStandardContains(q) {
          list.append(ComposerMentionItem(
            id: "cmd:skill",
            category: .command,
            icon: "sparkles",
            title: "/skill",
            subtitle: prefs.text("Browse local SKILL.md file from Finder…", zh: "从访达选择本地 SKILL.md 快照…"),
            badge: "↩",
            payload: .browseSkillFile
          ))
        }
      }

      let matchingPrompts = PromptLibraryStore.shared.enabledCustomPrompts.filter { template in
        guard !q.isEmpty else { return true }
        return template.name.localizedStandardContains(q)
          || template.description.localizedStandardContains(q)
      }.prefix(5)
      for template in matchingPrompts {
        list.append(ComposerMentionItem(
          id: "slash-prompt:\(template.id)",
          category: .command,
          icon: "text.book.closed",
          title: template.name,
          subtitle: template.description.isEmpty ? String(template.content.prefix(64)) : template.description,
          badge: prefs.text("Prompt", zh: "模板"),
          payload: .promptTemplate(template)
        ))
      }

      if canCompact, q.isEmpty || "compact".localizedStandardContains(q) {
        list.append(ComposerMentionItem(
          id: "cmd:compact",
          category: .command,
          icon: "arrow.down.right.and.arrow.up.left",
          title: "/compact",
          subtitle: prefs.text("Summarize earlier conversation context to free tokens", zh: "压缩总结较早对话上下文以释放 token 空间"),
          badge: nil,
          payload: .compact
        ))
      }
    }

    return list
  }

  func handleKey(
    _ key: ComposerNavigationKey,
    draft: String,
    items: [ComposerMentionItem],
    onSelect: (ComposerMentionItem) -> Void
  ) -> Bool {
    guard activeTrigger(in: draft) != nil else { return false }
    switch key {
    case .dismiss:
      dismissedDraft = draft
      return true
    case .up:
      guard !items.isEmpty else { return false }
      let clamped = min(max(selectedIndex, 0), items.count - 1)
      selectedIndex = (clamped + items.count - 1) % items.count
      return true
    case .down:
      guard !items.isEmpty else { return false }
      let clamped = min(max(selectedIndex, 0), items.count - 1)
      selectedIndex = (clamped + 1) % items.count
      return true
    case .accept:
      guard !items.isEmpty else { return false }
      let clamped = min(max(selectedIndex, 0), items.count - 1)
      onSelect(items[clamped])
      return true
    }
  }

  private static func fileIcon(for name: String) -> String {
    let ext = (name as NSString).pathExtension.lowercased()
    switch ext {
    case "swift": return "swift"
    case "ts", "tsx", "js", "jsx", "vue", "rs", "py", "go", "c", "cpp", "h":
      return "chevron.left.forwardslash.chevron.right"
    case "json", "yaml", "yml", "toml": return "curlybraces"
    case "md", "markdown": return "doc.richtext"
    case "png", "jpg", "jpeg", "webp", "svg": return "photo"
    case "sh", "zsh", "bash": return "terminal"
    default: return "doc.text"
    }
  }
}

/// Floating autocomplete popover above the composer for `@` references (files / sessions / skills / MCP)
/// and `/` commands, matching Electron `SuggestionList.vue`.
struct ComposerMentionPopover: View {
  let trigger: ComposerMentionTrigger
  let items: [ComposerMentionItem]
  let searchingFiles: Bool
  let hasWorkspace: Bool
  @Binding var selectedIndex: Int
  @ObservedObject var prefs: AppPreferences
  let onSelect: (ComposerMentionItem) -> Void
  let onManagePluginsHub: (PluginsHubTab) -> Void

  private func groupTitle(for category: ComposerMentionItem.Category) -> String {
    switch category {
    case .file: return prefs.text("Workspace Files", zh: "工作区文件")
    case .session: return prefs.text("Conversations", zh: "历史对话")
    case .skill: return prefs.text("Skills", zh: "技能")
    case .mcp: return prefs.text("MCP Servers", zh: "MCP 工具服务")
    case .command: return prefs.text("Commands", zh: "命令")
    }
  }

  private func showGroupHeader(at index: Int) -> Bool {
    guard items.indices.contains(index) else { return false }
    if index == 0 { return true }
    return items[index - 1].category != items[index].category
  }

  var body: some View {
    let safeIndex = items.isEmpty ? 0 : min(max(selectedIndex, 0), items.count - 1)
    VStack(alignment: .leading, spacing: 0) {
      if items.isEmpty {
        HStack(spacing: 8) {
          if searchingFiles {
            ProgressView().controlSize(.small).scaleEffect(0.75)
            Text(verbatim: prefs.text("Searching workspace files…", zh: "正在搜索工作区文件…"))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
          } else {
            Image(systemName: trigger.kind == .at ? "at" : "command")
              .font(.system(size: 12))
              .foregroundStyle(ChatPalette.tertiaryText)
            Text(verbatim: trigger.kind == .at
              ? (hasWorkspace
                ? prefs.text("No matching workspace files, chats, skills, or MCP servers.", zh: "未找到匹配的工作区文件、对话、技能或 MCP 服务。")
                : prefs.text("No workspace attached and no matching chats or skills.", zh: "当前未绑定工作区，且无匹配的对话或技能。"))
              : prefs.text("No matching commands or skills.", zh: "未找到匹配的命令或技能。"))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
      } else {
        ScrollViewReader { proxy in
          ScrollView {
            LazyVStack(alignment: .leading, spacing: 2) {
              ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                if showGroupHeader(at: index) {
                  HStack {
                    Text(verbatim: groupTitle(for: item.category))
                      .font(.system(size: 10.5, weight: .semibold))
                      .foregroundStyle(ChatPalette.tertiaryText)
                    if item.category == .file && searchingFiles {
                      ProgressView().controlSize(.mini).scaleEffect(0.65)
                    }
                    Spacer()
                  }
                  .padding(.horizontal, 10)
                  .padding(.top, index == 0 ? 4 : 8)
                  .padding(.bottom, 2)
                }

                let isSelected = index == safeIndex
                Button {
                  onSelect(item)
                } label: {
                  HStack(spacing: 9) {
                    Image(systemName: item.icon)
                      .font(.system(size: 12, weight: .medium))
                      .foregroundStyle(isSelected ? Color.accentColor : ChatPalette.secondaryText)
                      .frame(width: 18)

                    VStack(alignment: .leading, spacing: 1) {
                      Text(verbatim: item.title)
                        .font(.system(size: 12.5, weight: isSelected ? .semibold : .medium))
                        .foregroundStyle(ChatPalette.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                      if !item.subtitle.isEmpty {
                        Text(verbatim: item.subtitle)
                          .font(.system(size: 10.5, design: item.category == .file ? .monospaced : .default))
                          .foregroundStyle(ChatPalette.secondaryText)
                          .lineLimit(1)
                          .truncationMode(.middle)
                      }
                    }

                    Spacer(minLength: 6)

                    if let badge = item.badge {
                      Text(verbatim: badge)
                        .font(.system(size: 10, weight: .medium, design: .monospaced))
                        .foregroundStyle(ChatPalette.tertiaryText)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 2)
                        .background(ChatPalette.mutedSurface.opacity(0.8), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                    }
                  }
                  .padding(.horizontal, 9)
                  .padding(.vertical, 6)
                  .background(
                    isSelected ? ChatPalette.selection : .clear,
                    in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                  )
                  .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .id(item.id)
                .onHover { hovering in
                  if hovering { selectedIndex = index }
                }
              }
            }
            .padding(6)
          }
          .frame(maxHeight: 248)
          .onChange(of: safeIndex) { idx in
            if items.indices.contains(idx) {
              proxy.scrollTo(items[idx].id)
            }
          }
        }
      }

      Divider().opacity(0.55)

      HStack(spacing: 10) {
        Text(verbatim: prefs.text("↑↓ Navigate · ↩ / Tab Select · Esc Dismiss", zh: "↑↓ 选择 · ↩ / Tab 确认 · Esc 关闭"))
          .font(.system(size: 10.5))
          .foregroundStyle(ChatPalette.tertiaryText)
          .lineLimit(1)
        Spacer()
        Button(prefs.text("Plugins & Skills…", zh: "管理插件与技能…")) {
          onManagePluginsHub(trigger.kind == .slash ? .skills : .plugins)
        }
        .buttonStyle(.plain)
        .font(.system(size: 10.5, weight: .medium))
        .foregroundStyle(Color.accentColor)
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 6)
      .background(ChatPalette.sidebarSurface.opacity(0.45))
    }
    .chatFloatingSurface(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
  }
}
