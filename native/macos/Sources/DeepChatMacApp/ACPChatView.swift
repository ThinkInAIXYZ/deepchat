import DeepChatDesign
import SwiftUI

struct ACPChatView<SenderMenu: View, WorkspaceMenu: View, CollapsedLeading: View>: View {
  @ObservedObject var chats: ACPChatStore
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  let conversation: ACPChatStore.Conversation?
  var workspaceURL: URL? = nil
  var showsSidebar: Bool = true
  @Binding var showsFind: Bool
  @State private var forgetting: String?
  let findFocusRequest: UInt64
  @ViewBuilder let collapsedLeading: () -> CollapsedLeading
  @ViewBuilder let senderMenu: () -> SenderMenu
  @ViewBuilder let workspaceMenu: () -> WorkspaceMenu

  var body: some View {
    if let chat = conversation {
      let state = chats.states[chat.id] ?? .init()
      let isSpecAgent = chats.selectableAgents.first(where: { $0.id == chat.agentID })?.legacyExecutable == nil
      VStack(spacing: 0) {
        ConversationHeader(
          title: chat.title,
          workspace: chats.agentName(chat.agentID),
          leadingInset: showsSidebar ? 0 : 124
        ) {
          if chats.connected(chat.id) {
            HStack(spacing: 6) {
              Button {
                chats.toggleAutoApproveTools(chat.id)
              } label: {
                Label(
                  state.autoApproveTools
                    ? prefs.text("Auto-Approve On", zh: "已开启自动授权")
                    : prefs.text("Ask Permission", zh: "逐项确认权限"),
                  systemImage: state.autoApproveTools ? "checkmark.shield.fill" : "shield"
                )
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(state.autoApproveTools ? Color.accentColor : ChatPalette.secondaryText)
              }
              .buttonStyle(.bordered)
              .controlSize(.small)
              .help(prefs.text(
                "Toggle automatic approval for ACP tool permission requests in this conversation.",
                zh: "切换是否自动批准当前 ACP 对话中的工具权限请求。"
              ))

              Button(prefs.text("Disconnect", zh: "断开连接")) { chats.close(chat.id) }
                .controlSize(.small)
                .disabled(state.pending != nil)
            }
          } else if chats.selectableAgents.contains(where: { $0.id == chat.agentID }), chats.available {
            Button(prefs.text("Reconnect", zh: "重新连接")) {
              chats.reconnect(chat, cwd: workspaceURL, store: store)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
          }
        }
        .background(WindowDragArea())
        .overlay(alignment: .leading) {
          if !showsSidebar {
            collapsedLeading()
              .padding(.leading, 72)
          }
        }
        Divider().opacity(0.6)

        ChatTranscriptView(messages: state.messages, tools: state.tools, toolActivityTruncated: false,
          liveText: state.live, generating: !state.opening && state.pending != nil, failure: nil,
          agentName: chats.agentName(chat.agentID), turnNotes: state.notes, onFork: nil, onBranch: nil,
          onEditMessage: nil, onRegenerate: nil, showsFind: $showsFind, findFocusRequest: findFocusRequest)
        if state.loading { ProgressView().controlSize(.small) }
        if let notice = state.notice {
          Text(verbatim: notice)
            .font(.callout)
            .foregroundStyle(ChatPalette.secondaryText)
            .padding(.horizontal, 28)
            .padding(.vertical, 6)
        }
        if chats.connected(chat.id) {
          if let permission = state.pendingPermission {
            acpPermissionCard(permission, conversationID: chat.id)
              .padding(.horizontal, 28)
              .padding(.top, 8)
          }
          if state.opening || state.stopping {
            Text(verbatim: state.stopping ? prefs.text("Stopping…", zh: "正在停止…") : prefs.text("Opening local Agent…", zh: "正在连接本地智能体…"))
              .font(.caption).foregroundStyle(ChatPalette.secondaryText)
              .padding(.top, 4)
          }
          composer(
            key: chat.key,
            name: chats.agentName(chat.agentID),
            running: state.opening || state.pending != nil,
            isSpec: isSpecAgent,
            send: { chats.send(chat) },
            stop: { chats.stop(chat.id) }
          )
        } else {
          if let saved = chats.savedDraft(for: chat.id) {
            VStack(alignment: .leading) {
              Text(verbatim: prefs.text("Saved draft", zh: "已保存的草稿")).font(.caption)
              ScrollView { Text(verbatim: saved).textSelection(.enabled) }.frame(maxHeight: 70)
            }
            .padding(.horizontal, 28)
          }
          HStack(spacing: 10) {
            Text(verbatim: prefs.text("This connection has ended.", zh: "此对话的连接已结束。"))
              .font(.callout)
              .foregroundStyle(ChatPalette.secondaryText)
            Button(state.nextSequence == nil ? prefs.text("Read Saved History", zh: "读取已保存的历史") : prefs.text("Load More Messages", zh: "载入更多消息")) {
              Task { await chats.loadHistory(chat.id, host: store.host, after: state.nextSequence ?? 0) }
            }
            .controlSize(.small)
            .disabled(state.loading || !chats.available)
            if chats.canForget(chat.id) {
              Button(prefs.text("Forget Unconfirmed Turn…", zh: "忘记未确认的消息…")) { forgetting = chat.id }
                .controlSize(.small)
            }
            if let agent = chats.selectableAgents.first(where: { $0.id == chat.agentID }), chats.available {
              Button(prefs.text("Reconnect", zh: "重新连接")) {
                chats.reconnect(chat, cwd: workspaceURL, store: store)
              }
              .buttonStyle(.borderedProminent)
              .controlSize(.small)

              Button(prefs.text("New Chat", zh: "新建对话")) { chats.selectSender(agent); chats.selectedID = nil }
                .controlSize(.small)
            }
          }
          .padding(.horizontal, 28)
          .padding(.vertical, 14)
        }
      }
      .confirmationDialog(prefs.text("Forget this turn’s tracking information?", zh: "忘记此轮的跟踪记录？"),
        isPresented: Binding(get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }), presenting: forgetting) { id in
        Button(prefs.text("Forget Tracking", zh: "忘记记录"), role: .destructive) { chats.forgetUnconfirmed(id) }
      } message: { _ in
        Text(verbatim: prefs.text("The draft will be available to edit. The Agent may have received the earlier message.", zh: "草稿将可以编辑。智能体可能已收到之前的消息。"))
      }
    } else if let agent = chats.selectedSender {
      VStack(spacing: 0) {
        HStack(spacing: 6) {
          if !showsSidebar {
            Color.clear.frame(width: 58, height: 1)
            collapsedLeading()
          }
          Spacer()
        }
        .padding(.horizontal, 14)
        .frame(height: ChatMetrics.headerHeight)
        .background(WindowDragArea())

        GeometryReader { geo in
          ScrollView {
            VStack(spacing: 0) {
              Spacer(minLength: 24)

              VStack(spacing: 8) {
                ACPAgentIconView(agentId: agent.iconAgentId, fallbackName: agent.name, size: 48, framed: true)
                  .shadow(color: ChatPalette.ambientShadow, radius: 8, y: 3)

                Text(verbatim: agent.name)
                  .font(.system(size: 24, weight: .bold))
                  .foregroundStyle(ChatPalette.text)
                  .multilineTextAlignment(.center)
                Text(verbatim: agent.subtitle)
                  .font(.caption.monospaced())
                  .foregroundStyle(ChatPalette.tertiaryText)
                  .textSelection(.enabled)
                  .multilineTextAlignment(.center)
                  .lineLimit(2)
                if let workspaceURL {
                  Label(
                    (workspaceURL.path as NSString).abbreviatingWithTildeInPath,
                    systemImage: "folder"
                  )
                  .font(.system(size: 11.5))
                  .foregroundStyle(ChatPalette.secondaryText)
                  .padding(.horizontal, 10)
                  .padding(.vertical, 4)
                  .background(ChatPalette.mutedSurface, in: Capsule())
                } else {
                  Text(verbatim: prefs.text("Runs this ACP agent over stdio with your selected workspace.", zh: "将在工作目录中通过 ACP v1 协议启动此智能体。"))
                    .font(.callout)
                    .foregroundStyle(ChatPalette.secondaryText)
                    .multilineTextAlignment(.center)
                }

                acpWarmStatusPill(for: agent)
                  .padding(.top, 4)
              }
              .padding(.bottom, 22)

              VStack(alignment: .leading, spacing: 10) {
                composer(
                  key: agent.key,
                  name: agent.name,
                  running: false,
                  isSpec: agent.legacyExecutable == nil,
                  send: { chats.startChat(agent, cwd: workspaceURL, store: store) },
                  stop: {}
                )
                HStack(spacing: 8) {
                  senderMenu()
                  workspaceMenu()
                  Spacer()
                }
              }
              .frame(maxWidth: 680)

              Spacer(minLength: 48)
            }
            .padding(.horizontal, 28)
            .frame(maxWidth: .infinity, minHeight: geo.size.height)
          }
        }
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .task(id: warmTaskID(for: agent)) {
        chats.ensureWarmSession(for: agent, cwd: workspaceURL, store: store)
      }
    }
  }

  private func warmTaskID(for agent: ACPSelectableAgent) -> String {
    "\(agent.id.uuidString)|\(ACPChatStore.resolvedWorkingDirectory(workspaceURL))|\(chats.available)|\(store.ready)"
  }

  @ViewBuilder
  private func acpWarmStatusPill(for agent: ACPSelectableAgent) -> some View {
    let cwd = ACPChatStore.resolvedWorkingDirectory(workspaceURL)
    switch chats.warmStatus {
    case .initializing(let aid, let activeCwd) where aid == agent.id && activeCwd == cwd:
      HStack(spacing: 6) {
        ProgressView()
          .controlSize(.mini)
        Text(verbatim: prefs.text("Initializing \(agent.name)…", zh: "正在初始化 \(agent.name)…"))
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.secondaryText)
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 4)
      .background(ChatPalette.mutedSurface, in: Capsule())
    case .ready(let aid, let activeCwd, let name, let version) where aid == agent.id && activeCwd == cwd:
      let label: String = {
        let base = (name?.isEmpty == false ? name! : agent.name)
        if let version, !version.isEmpty {
          return prefs.text("\(base) \(version) · Ready", zh: "\(base) \(version) · 已就绪")
        }
        return prefs.text("\(base) · Ready", zh: "\(base) · 已就绪")
      }()
      HStack(spacing: 6) {
        Circle()
          .fill(ChatPalette.success)
          .frame(width: 6, height: 6)
        Text(verbatim: label)
          .font(.system(size: 11.5, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 4)
      .background(ChatPalette.mutedSurface, in: Capsule())
    case .failed(let aid, let activeCwd, let message) where aid == agent.id && activeCwd == cwd:
      HStack(spacing: 8) {
        Circle()
          .fill(ChatPalette.danger)
          .frame(width: 6, height: 6)
        Text(verbatim: message)
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.danger)
          .lineLimit(2)
        Button(prefs.text("Retry", zh: "重试")) {
          chats.ensureWarmSession(for: agent, cwd: workspaceURL, store: store, force: true)
        }
        .buttonStyle(.bordered)
        .controlSize(.mini)
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 5)
      .background(ChatPalette.danger.opacity(0.08), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    default:
      EmptyView()
    }
  }

  private func acpPermissionCard(
    _ permission: ACPChatStore.PendingPermission,
    conversationID: String
  ) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 8) {
        Image(systemName: "shield.lefthalf.filled")
          .font(.system(size: 13, weight: .semibold))
          .foregroundStyle(Color.accentColor)
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: prefs.text("Agent Requests Permission", zh: "智能体请求操作授权"))
            .font(.system(size: 12.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: permission.title)
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(2)
        }
        Spacer(minLength: 8)
      }

      if let detail = permission.detail, !detail.isEmpty {
        Text(verbatim: detail)
          .font(.system(size: 11, design: .monospaced))
          .foregroundStyle(ChatPalette.text.opacity(0.9))
          .textSelection(.enabled)
          .lineLimit(4)
          .frame(maxWidth: .infinity, alignment: .leading)
          .padding(.horizontal, 10)
          .padding(.vertical, 7)
          .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
      }

      HStack(spacing: 8) {
        ForEach(permission.options) { option in
          let isAllow = option.kind == "allow_once" || option.kind == "allow_always"
          if option.kind == "allow_once" {
            Button(option.name) {
              chats.respondPermission(conversationID: conversationID, optionID: option.optionId)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
          } else {
            Button(option.name) {
              chats.respondPermission(conversationID: conversationID, optionID: option.optionId)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .tint(isAllow ? Color.accentColor : nil)
          }
        }
        Spacer(minLength: 0)
        Button(prefs.text("Cancel", zh: "取消")) {
          chats.respondPermission(conversationID: conversationID, optionID: nil)
        }
        .buttonStyle(.plain)
        .font(.system(size: 11.5))
        .foregroundStyle(ChatPalette.secondaryText)
      }
    }
    .padding(12)
    .frame(maxWidth: ChatMetrics.contentWidth, alignment: .leading)
    .background(ChatPalette.elevatedSurface, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 11, style: .continuous)
        .strokeBorder(Color.accentColor.opacity(0.35), lineWidth: 1)
    }
  }

  private func composer(key: String, name: String, running: Bool, isSpec: Bool = true,
    send: @escaping () -> Void, stop: @escaping () -> Void) -> some View {
    let draft = chats.drafts[key] ?? ""
    let maxBytes = isSpec ? LocalACPSession.maximumSpecPromptBytes : LocalACPSession.maximumPromptBytes
    return VStack(alignment: .leading, spacing: 6) {
      ChatComposer(text: Binding(get: { chats.drafts[key] ?? "" }, set: { chats.updateDraft($0, key: key) }),
        placeholder: LocalizedStringKey(prefs.text("Message \(name)…", zh: "向 \(name) 发消息…")),
        state: running ? .streaming : .ready, focusOnAppear: true, returnSends: prefs.returnSends,
        allowsEditing: !running && chats.available && !chats.draftHeld(key),
        allowsSend: chats.available && !chats.draftHeld(key) && ACPChatStore.canSend(draft, isSpec: isSpec),
        allowsAttachment: false, onSend: send, onStop: stop)
        .id(key)
      if chats.draftHeld(key) {
        Text(verbatim: prefs.text("This draft belongs to an unconfirmed turn. Open its chat to check the saved history.", zh: "草稿关联了一条未确认的消息。打开对应对话可检查已保存的历史。"))
          .font(.caption).foregroundStyle(ChatPalette.secondaryText)
      }
      if draft.utf8.count > maxBytes {
        Text(verbatim: prefs.text(
          "Shorten this message to \(maxBytes / 1024) KiB or less.",
          zh: "请将消息缩短至 \(maxBytes / 1024) KiB 以内。"
        ))
          .font(.caption).foregroundStyle(ChatPalette.secondaryText)
      }
    }
    .frame(maxWidth: ChatMetrics.contentWidth)
    .padding(.horizontal, conversation == nil ? 0 : 28)
    .padding(.vertical, conversation == nil ? 0 : 12)
  }
}
