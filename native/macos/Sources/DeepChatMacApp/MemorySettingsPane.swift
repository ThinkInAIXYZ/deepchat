import DeepChatDesign
import DeepChatHostProtocol
import Foundation
import SwiftUI

// MARK: - Per-Agent Persistent Memory & Directives Store (Electron MemorySettings.vue Parity)

enum AgentMemoryKind: String, CaseIterable, Identifiable, Codable, Sendable {
  case memory
  case directive

  var id: String { rawValue }
}

struct AgentMemoryNote: Identifiable, Codable, Equatable, Sendable {
  var id: String
  var kind: AgentMemoryKind
  var content: String
  var pinned: Bool
  var updatedAt: Double

  init(
    id: String = "mem-\(UUID().uuidString.lowercased().prefix(8))",
    kind: AgentMemoryKind = .memory,
    content: String,
    pinned: Bool = false,
    updatedAt: Double = Date().timeIntervalSince1970
  ) {
    self.id = id
    self.kind = kind
    self.content = content
    self.pinned = pinned
    self.updatedAt = updatedAt
  }
}

struct AgentMemoryProfile: Codable, Equatable, Sendable {
  var enabled: Bool = true
  var tokenBudget: Int = 2000
  var autoCaptureDirectives: Bool = false
  var notes: [AgentMemoryNote] = []
}

private struct PersistedAgentMemories: Codable {
  var version: Int = 1
  var profiles: [String: AgentMemoryProfile] = [:]
}

@MainActor
final class AgentMemoryStore: ObservableObject {
  static let shared = AgentMemoryStore()

  @Published private(set) var profiles: [String: AgentMemoryProfile] = [:]

  private var loaded = false
  private let customStorageURL: URL?

  init(storageURL: URL? = nil) {
    self.customStorageURL = storageURL
    loadIfNeeded()
  }

  private func fileURL() -> URL? {
    if let customStorageURL { return customStorageURL }
    return try? LocalHost.profileURL().appendingPathComponent("agent-memory.json", isDirectory: false)
  }

  func loadIfNeeded() {
    guard !loaded else { return }
    loaded = true
    guard let url = fileURL(),
      let data = try? Data(contentsOf: url),
      let decoded = try? JSONDecoder().decode(PersistedAgentMemories.self, from: data)
    else { return }
    profiles = decoded.profiles
  }

  private func persist() {
    guard let url = fileURL() else { return }
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    guard let data = try? encoder.encode(PersistedAgentMemories(profiles: profiles)) else { return }
    try? data.write(to: url, options: [.atomic])
  }

  func profile(for agentID: String) -> AgentMemoryProfile {
    profiles[agentID] ?? AgentMemoryProfile()
  }

  func updateConfig(for agentID: String, enabled: Bool, tokenBudget: Int, autoCaptureDirectives: Bool) {
    var p = profile(for: agentID)
    p.enabled = enabled
    p.tokenBudget = min(max(tokenBudget, 500), 16_000)
    p.autoCaptureDirectives = autoCaptureDirectives
    profiles[agentID] = p
    persist()
  }

  func addNote(for agentID: String, kind: AgentMemoryKind, content: String, pinned: Bool = false) {
    let trimmed = content.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    var p = profile(for: agentID)
    p.notes.insert(AgentMemoryNote(kind: kind, content: trimmed, pinned: pinned), at: 0)
    profiles[agentID] = p
    persist()
  }

  func togglePin(for agentID: String, noteID: String) {
    var p = profile(for: agentID)
    guard let idx = p.notes.firstIndex(where: { $0.id == noteID }) else { return }
    p.notes[idx].pinned.toggle()
    p.notes[idx].updatedAt = Date().timeIntervalSince1970
    profiles[agentID] = p
    persist()
  }

  func deleteNote(for agentID: String, noteID: String) {
    var p = profile(for: agentID)
    p.notes.removeAll { $0.id == noteID }
    profiles[agentID] = p
    persist()
  }

  func clearNotes(for agentID: String, kind: AgentMemoryKind) {
    var p = profile(for: agentID)
    p.notes.removeAll { $0.kind == kind }
    profiles[agentID] = p
    persist()
  }
}

// MARK: - Memory Settings Pane

struct MemorySettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var memoryStore = AgentMemoryStore.shared

  private enum Tab: String, CaseIterable, Identifiable {
    case memories
    case directives
    case diagnostics
    var id: String { rawValue }
  }

  @State private var selectedAgentID: String = ""
  @State private var activeTab: Tab = .memories
  @State private var showConfigPanel = false
  @State private var searchText = ""
  @State private var newNoteDraft = ""

  @State private var loadingAudits = false
  @State private var auditRows: [(session: ChatSession, views: [ChatMemoryView])] = []

  private var resolvedAgentID: String {
    if !selectedAgentID.isEmpty, store.agents.contains(where: { $0.id == selectedAgentID }) {
      return selectedAgentID
    }
    return store.agents.first(where: \.isDefault)?.id ?? store.agents.first?.id ?? "deepchat"
  }

  private var currentProfile: AgentMemoryProfile {
    memoryStore.profile(for: resolvedAgentID)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        SettingsPageHeader(
          title: prefs.text("Memory", zh: "记忆管理"),
          subtitle: prefs.text(
            "Manage long-term memory notes, behavioral directives, and host memory recall audits per agent.",
            zh: "按智能体管理长期记忆条目、持久行为指令，并查看宿主引擎的会话记忆召回审计记录。"
          )
        )

        agentStatusBar

        if showConfigPanel {
          memoryConfigCard
        }

        Picker("", selection: $activeTab) {
          Text(verbatim: prefs.text("Memories", zh: "长期记忆")).tag(Tab.memories)
          Text(verbatim: prefs.text("Directives", zh: "行为指令")).tag(Tab.directives)
          Text(verbatim: prefs.text("Diagnostics & Audits", zh: "诊断与召回审计")).tag(Tab.diagnostics)
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .frame(maxWidth: 420)

        switch activeTab {
        case .memories:
          notesSection(kind: .memory)
        case .directives:
          notesSection(kind: .directive)
        case .diagnostics:
          diagnosticsSection
        }
      }
      .padding(24)
    }
    .onAppear {
      if selectedAgentID.isEmpty {
        selectedAgentID = store.agents.first(where: \.isDefault)?.id ?? store.agents.first?.id ?? ""
      }
    }
    .task(id: "\(resolvedAgentID)|\(activeTab.rawValue)|\(store.ready)") {
      if activeTab == .diagnostics {
        await loadSessionAudits()
      }
    }
  }

  private var agentStatusBar: some View {
    let profile = currentProfile
    let memoryCount = profile.notes.filter { $0.kind == .memory }.count
    let directiveCount = profile.notes.filter { $0.kind == .directive }.count
    return DCSectionCard {
      HStack(spacing: 12) {
        HStack(spacing: 8) {
          Text(verbatim: prefs.text("Agent", zh: "智能体"))
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
          Picker("", selection: Binding(
            get: { resolvedAgentID },
            set: { selectedAgentID = $0 }
          )) {
            ForEach(store.agents) { agent in
              Text(verbatim: agent.displayName).tag(agent.id)
            }
          }
          .labelsHidden()
          .frame(width: 170)
        }

        Divider().frame(height: 18).opacity(0.5)

        HStack(spacing: 6) {
          Circle()
            .fill(profile.enabled ? ChatPalette.success : ChatPalette.tertiaryText)
            .frame(width: 7, height: 7)
          Text(verbatim: profile.enabled
            ? prefs.text("Enabled", zh: "已启用")
            : prefs.text("Disabled", zh: "已停用"))
            .font(.system(size: 12.5, weight: .medium))
          Text("·").foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: prefs.text(
            "\(memoryCount) memories · \(directiveCount) directives",
            zh: "\(memoryCount) 条记忆 · \(directiveCount) 条指令"
          ))
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.secondaryText)
        }

        Spacer()

        DCOutlineButton(
          title: showConfigPanel
            ? prefs.text("Hide Config", zh: "收起配置")
            : prefs.text("Configure", zh: "配置"),
          icon: "slider.horizontal.3"
        ) {
          showConfigPanel.toggle()
        }
      }
    }
  }

  private var memoryConfigCard: some View {
    let profile = currentProfile
    return DCSectionCard(prefs.text("Memory Configuration", zh: "记忆参数配置")) {
      VStack(alignment: .leading, spacing: 12) {
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("Enable Long-Term Memory", zh: "启用长期记忆"))
              .font(.system(size: 13, weight: .medium))
            Text(verbatim: prefs.text("Store and organize persistent context for this agent.", zh: "为此智能体保留并整理跨会话长期记忆与规则。"))
              .font(.caption).foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          Toggle("", isOn: Binding(
            get: { profile.enabled },
            set: { memoryStore.updateConfig(for: resolvedAgentID, enabled: $0, tokenBudget: profile.tokenBudget, autoCaptureDirectives: profile.autoCaptureDirectives) }
          ))
          .labelsHidden()
          .toggleStyle(.switch)
          .controlSize(.small)
        }
        Divider().opacity(0.45)
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("Recall Token Budget", zh: "召回 Token 预算"))
              .font(.system(size: 13, weight: .medium))
            Text(verbatim: prefs.text("Maximum estimated tokens allocated to memory context per turn.", zh: "每轮对话用于注入记忆上下文的最大估算 Token 数。"))
              .font(.caption).foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          Stepper(
            value: Binding(
              get: { profile.tokenBudget },
              set: { memoryStore.updateConfig(for: resolvedAgentID, enabled: profile.enabled, tokenBudget: $0, autoCaptureDirectives: profile.autoCaptureDirectives) }
            ),
            in: 500...16_000,
            step: 500
          ) {
            Text(verbatim: "\(profile.tokenBudget) tokens")
              .font(.system(size: 12.5).monospacedDigit())
          }
        }
      }
    }
  }

  private func notesSection(kind: AgentMemoryKind) -> some View {
    let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
    let allOfKind = currentProfile.notes
      .filter { $0.kind == kind }
      .sorted { lhs, rhs in
        if lhs.pinned != rhs.pinned { return lhs.pinned }
        return lhs.updatedAt > rhs.updatedAt
      }
    let filtered = q.isEmpty ? allOfKind : allOfKind.filter { $0.content.localizedStandardContains(q) }

    return VStack(alignment: .leading, spacing: 12) {
      DCSectionCard {
        VStack(alignment: .leading, spacing: 10) {
          HStack(spacing: 8) {
            TextField(
              kind == .memory
                ? prefs.text("Add a memory note (e.g. prefers SwiftUI over AppKit when possible)…", zh: "添加记忆条目（例如：偏好简洁直接的中文回复、使用 pnpm）…")
                : prefs.text("Add a behavioral directive (e.g. always include unit tests for parser changes)…", zh: "添加行为指令（例如：修改核心逻辑时始终补充单元测试）…"),
              text: $newNoteDraft
            )
            .textFieldStyle(.roundedBorder)
            .onSubmit { addNote(kind: kind) }

            DCPrimaryButton(
              title: prefs.text("Add", zh: "添加"),
              icon: "plus",
              disabled: newNoteDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ) {
              addNote(kind: kind)
            }
          }

          if allOfKind.count > 3 {
            DCSearchField(
              placeholder: prefs.text("Filter entries…", zh: "筛选条目…"),
              text: $searchText
            )
          }
        }
      }

      if filtered.isEmpty {
        DCSectionCard {
          VStack(spacing: 8) {
            Image(systemName: kind == .memory ? "brain" : "list.bullet.rectangle")
              .font(.system(size: 24, weight: .light))
              .foregroundStyle(ChatPalette.tertiaryText)
            Text(verbatim: kind == .memory
              ? prefs.text("No memory notes yet for this agent.", zh: "该智能体暂无保存的长期记忆。")
              : prefs.text("No behavioral directives yet for this agent.", zh: "该智能体暂无行为指令。"))
              .font(.system(size: 13.5, weight: .medium))
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 20)
        }
      } else {
        DCSectionCard {
          VStack(spacing: 8) {
            ForEach(filtered) { note in
              HStack(alignment: .top, spacing: 10) {
                Button {
                  memoryStore.togglePin(for: resolvedAgentID, noteID: note.id)
                } label: {
                  Image(systemName: note.pinned ? "pin.fill" : "pin")
                    .font(.system(size: 11.5))
                    .foregroundStyle(note.pinned ? Color.accentColor : ChatPalette.tertiaryText)
                    .frame(width: 22, height: 22)
                }
                .buttonStyle(.plain)
                .help(note.pinned ? prefs.text("Unpin", zh: "取消置顶") : prefs.text("Pin", zh: "置顶"))

                VStack(alignment: .leading, spacing: 3) {
                  Text(verbatim: note.content)
                    .font(.system(size: 13))
                    .foregroundStyle(ChatPalette.text)
                    .textSelection(.enabled)
                  Text(Date(timeIntervalSince1970: note.updatedAt), format: .dateTime.year().month().day().hour().minute())
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChatPalette.tertiaryText)
                }
                Spacer()
                Button(role: .destructive) {
                  memoryStore.deleteNote(for: resolvedAgentID, noteID: note.id)
                } label: {
                  Image(systemName: "trash")
                    .font(.system(size: 11.5))
                }
                .buttonStyle(.borderless)
              }
              .padding(.vertical, 4)
              if note.id != filtered.last?.id { Divider().opacity(0.45) }
            }
          }
        }
      }
    }
  }

  private var diagnosticsSection: some View {
    VStack(alignment: .leading, spacing: 12) {
      DCSectionCard(prefs.text("Host Engine Memory Audit", zh: "本地引擎记忆召回审计")) {
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: store.memoryViewsSupported
              ? prefs.text("Memory Audit Active", zh: "记忆召回审计已就绪")
              : prefs.text("Host Disconnected or Unsupported", zh: "宿主未连接或暂不支持记忆审计"))
              .font(.system(size: 13, weight: .semibold))
            Text(verbatim: prefs.text(
              "Shows recent memory view assembly stats (selected, dropped, token budget) recorded in conversations for this agent.",
              zh: "展示该智能体近期会话中记录的记忆视图装配统计（命中条数、舍弃条数与 Token 预算）。"
            ))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          DCOutlineButton(title: prefs.text("Refresh", zh: "刷新"), icon: "arrow.clockwise", disabled: loadingAudits || !store.ready) {
            Task { await loadSessionAudits() }
          }
        }
      }

      if loadingAudits {
        ProgressView().frame(maxWidth: .infinity).padding(.vertical, 24)
      } else if auditRows.isEmpty {
        DCSectionCard {
          Text(verbatim: prefs.text(
            "No memory recall audit entries recorded for this agent’s recent conversations yet.",
            zh: "该智能体近期对话中暂无记忆召回审计记录。"
          ))
          .font(.callout)
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(maxWidth: .infinity, alignment: .center)
          .padding(.vertical, 16)
        }
      } else {
        DCSectionCard {
          VStack(alignment: .leading, spacing: 10) {
            ForEach(auditRows, id: \.session.id) { item in
              VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: item.session.displayTitle)
                  .font(.system(size: 13, weight: .semibold))
                ForEach(item.views.prefix(3)) { view in
                  HStack(spacing: 10) {
                    Text(Date(timeIntervalSince1970: Double(view.createdAt) / 1000), format: .dateTime.month().day().hour().minute())
                      .font(.system(size: 11).monospacedDigit())
                      .foregroundStyle(ChatPalette.tertiaryText)
                    Text(verbatim: prefs.text(
                      "Selected \(view.selectedCount.map(String.init) ?? "—") · Dropped \(view.droppedCount.map(String.init) ?? "—")",
                      zh: "命中 \(view.selectedCount.map(String.init) ?? "—") · 舍弃 \(view.droppedCount.map(String.init) ?? "—")"
                    ))
                    .font(.system(size: 11.5))
                    Spacer()
                    Text(verbatim: "\(view.estimatedTokens.map(String.init) ?? "—") / \(view.tokenBudget.map(String.init) ?? "—") tok")
                      .font(.system(size: 11, design: .monospaced))
                      .foregroundStyle(ChatPalette.secondaryText)
                  }
                }
              }
              if item.session.id != auditRows.last?.session.id { Divider().opacity(0.45) }
            }
          }
        }
      }
    }
  }

  private func addNote(kind: AgentMemoryKind) {
    memoryStore.addNote(for: resolvedAgentID, kind: kind, content: newNoteDraft)
    newNoteDraft = ""
  }

  private func loadSessionAudits() async {
    guard store.ready, store.memoryViewsSupported else {
      auditRows = []
      return
    }
    loadingAudits = true
    defer { loadingAudits = false }
    let agentID = resolvedAgentID
    let targetSessions = store.sessions
      .filter { store.owner(of: $0) == agentID && !$0.isArchived }
      .prefix(12)
    var collected: [(session: ChatSession, views: [ChatMemoryView])] = []
    for session in targetSessions {
      let sessionID = session.id
      let generation = session.generation ?? 0
      if let views = try? await store.host.withClient({ client, _ in
        try client.memoryViews(agentId: agentID, sessionId: sessionID, generation: generation)
      }), !views.isEmpty {
        collected.append((session, views))
      }
    }
    auditRows = collected
  }
}
