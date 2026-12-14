import AppKit
import DeepChatDesign
import Foundation
import SwiftUI

// MARK: - Notification Command Hooks Store (Electron NotificationsHooksSettings.vue Parity)

enum NotificationHookEvent: String, CaseIterable, Identifiable, Codable, Hashable, Sendable {
  case turnCompleted = "turn.completed"
  case turnFailed = "turn.failed"
  case approvalRequested = "approval.requested"
  case scheduledCompleted = "scheduled.completed"

  var id: String { rawValue }

  func title(zh: Bool) -> String {
    switch self {
    case .turnCompleted: return zh ? "回复完成" : "Response Completed"
    case .turnFailed: return zh ? "回复失败" : "Response Failed"
    case .approvalRequested: return zh ? "需要工具审批" : "Tool Approval Requested"
    case .scheduledCompleted: return zh ? "定时任务完成" : "Scheduled Task Finished"
    }
  }
}

struct NotificationHookItem: Identifiable, Codable, Equatable, Sendable {
  var id: String
  var name: String
  var enabled: Bool
  var command: String
  var events: [NotificationHookEvent]
  var timeoutSeconds: Int
  var updatedAt: Double

  init(
    id: String = "hook-\(UUID().uuidString.lowercased().prefix(8))",
    name: String = "",
    enabled: Bool = true,
    command: String = "",
    events: [NotificationHookEvent] = [.turnCompleted],
    timeoutSeconds: Int = 15,
    updatedAt: Double = Date().timeIntervalSince1970
  ) {
    self.id = id
    self.name = name
    self.enabled = enabled
    self.command = command
    self.events = events
    self.timeoutSeconds = min(max(timeoutSeconds, 2), 120)
    self.updatedAt = updatedAt
  }
}

struct NotificationHookTestResult: Equatable, Sendable {
  let succeeded: Bool
  let exitCode: Int32
  let output: String
  let durationMs: Int
}

struct NotificationHookPayload: Codable, Sendable {
  let event: String
  let title: String
  let sessionId: String
  let status: String
  let timestamp: String
}

private struct PersistedNotificationHooks: Codable {
  var version: Int = 1
  var hooks: [NotificationHookItem] = []
}

@MainActor
final class NotificationHookStore: ObservableObject {
  static let shared = NotificationHookStore()

  @Published private(set) var hooks: [NotificationHookItem] = []
  @Published private(set) var testingHookIDs: Set<String> = []
  @Published private(set) var testResults: [String: NotificationHookTestResult] = [:]

  private var loaded = false
  private let customStorageURL: URL?

  init(storageURL: URL? = nil) {
    self.customStorageURL = storageURL
    loadIfNeeded()
  }

  private func fileURL() -> URL? {
    if let customStorageURL { return customStorageURL }
    return try? LocalHost.profileURL().appendingPathComponent("notification-hooks.json", isDirectory: false)
  }

  func loadIfNeeded() {
    guard !loaded else { return }
    loaded = true
    guard let url = fileURL(),
      let data = try? Data(contentsOf: url),
      let parsed = try? JSONDecoder().decode(PersistedNotificationHooks.self, from: data)
    else { return }
    hooks = parsed.hooks
  }

  private func persist() {
    guard let url = fileURL() else { return }
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    guard let data = try? encoder.encode(PersistedNotificationHooks(hooks: hooks)) else { return }
    try? data.write(to: url, options: [.atomic])
  }

  func save(_ hook: NotificationHookItem) {
    var clean = hook
    clean.name = hook.name.trimmingCharacters(in: .whitespacesAndNewlines)
    clean.timeoutSeconds = min(max(hook.timeoutSeconds, 2), 120)
    clean.updatedAt = Date().timeIntervalSince1970
    if let idx = hooks.firstIndex(where: { $0.id == clean.id }) {
      hooks[idx] = clean
    } else {
      hooks.insert(clean, at: 0)
    }
    persist()
  }

  func setEnabled(id: String, enabled: Bool) {
    guard let idx = hooks.firstIndex(where: { $0.id == id }) else { return }
    hooks[idx].enabled = enabled
    hooks[idx].updatedAt = Date().timeIntervalSince1970
    persist()
  }

  func delete(id: String) {
    hooks.removeAll { $0.id == id }
    testResults.removeValue(forKey: id)
    persist()
  }

  func testHook(_ hook: NotificationHookItem) async {
    guard !testingHookIDs.contains(hook.id) else { return }
    testingHookIDs.insert(hook.id)
    defer { testingHookIDs.remove(hook.id) }
    let payload = NotificationHookPayload(
      event: (hook.events.first ?? .turnCompleted).rawValue,
      title: "DeepChat Hook Test",
      sessionId: "test-session",
      status: "ok",
      timestamp: ISO8601DateFormatter().string(from: Date())
    )
    let result = await Task.detached(priority: .userInitiated) {
      Self.executeCommand(command: hook.command, payload: payload, timeoutSeconds: hook.timeoutSeconds)
    }.value
    testResults[hook.id] = result
  }

  func dispatch(event: NotificationHookEvent, title: String, sessionId: String, status: String = "ok") {
    let matching = hooks.filter { $0.enabled && $0.events.contains(event) && !$0.command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    guard !matching.isEmpty else { return }
    let payload = NotificationHookPayload(
      event: event.rawValue,
      title: title,
      sessionId: sessionId,
      status: status,
      timestamp: ISO8601DateFormatter().string(from: Date())
    )
    for hook in matching {
      Task.detached(priority: .utility) {
        _ = Self.executeCommand(command: hook.command, payload: payload, timeoutSeconds: hook.timeoutSeconds)
      }
    }
  }

  /// Safely interpolates `{{placeholder}}` tokens using POSIX single-quote escaping.
  nonisolated static func interpolateCommand(_ template: String, payload: NotificationHookPayload) -> String {
    func shellQuote(_ value: String) -> String {
      "'" + value.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }
    return template
      .replacingOccurrences(of: "{{event}}", with: shellQuote(payload.event))
      .replacingOccurrences(of: "{{title}}", with: shellQuote(payload.title))
      .replacingOccurrences(of: "{{sessionId}}", with: shellQuote(payload.sessionId))
      .replacingOccurrences(of: "{{status}}", with: shellQuote(payload.status))
      .replacingOccurrences(of: "{{timestamp}}", with: shellQuote(payload.timestamp))
  }

  nonisolated static func executeCommand(
    command: String,
    payload: NotificationHookPayload,
    timeoutSeconds: Int
  ) -> NotificationHookTestResult {
    let started = Date()
    let trimmed = command.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      return NotificationHookTestResult(succeeded: false, exitCode: 2, output: "Command is empty.", durationMs: 0)
    }

    let rendered = interpolateCommand(trimmed, payload: payload)
    let shell = AppPreferences.resolvedCommandShellPath()
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: shell)
    proc.arguments = ["-c", rendered]

    var env = ACPRegistryStore.baseUserEnvironment()
    env["DEEPCHAT_HOOK_EVENT"] = payload.event
    env["DEEPCHAT_HOOK_TITLE"] = payload.title
    env["DEEPCHAT_SESSION_ID"] = payload.sessionId
    env["DEEPCHAT_HOOK_STATUS"] = payload.status
    env["DEEPCHAT_HOOK_TIMESTAMP"] = payload.timestamp
    proc.environment = env

    let stdinPipe = Pipe()
    let outPipe = Pipe()
    proc.standardInput = stdinPipe
    proc.standardOutput = outPipe
    proc.standardError = outPipe

    do {
      try proc.run()
    } catch {
      return NotificationHookTestResult(
        succeeded: false,
        exitCode: 127,
        output: error.localizedDescription,
        durationMs: Int(Date().timeIntervalSince(started) * 1000)
      )
    }

    if let jsonData = try? JSONEncoder().encode(payload) {
      stdinPipe.fileHandleForWriting.write(jsonData)
    }
    try? stdinPipe.fileHandleForWriting.close()

    let deadline = Date().addingTimeInterval(TimeInterval(min(max(timeoutSeconds, 2), 120)))
    while proc.isRunning && Date() < deadline {
      Thread.sleep(forTimeInterval: 0.04)
    }
    var timedOut = false
    if proc.isRunning {
      timedOut = true
      proc.terminate()
      Thread.sleep(forTimeInterval: 0.1)
    }

    let rawData = outPipe.fileHandleForReading.readDataToEndOfFile()
    let rawText = String(decoding: rawData.prefix(4096), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
    let durationMs = Int(Date().timeIntervalSince(started) * 1000)
    if timedOut {
      return NotificationHookTestResult(
        succeeded: false,
        exitCode: 124,
        output: rawText.isEmpty ? "Command timed out after \(timeoutSeconds)s." : rawText,
        durationMs: durationMs
      )
    }
    let code = proc.terminationStatus
    return NotificationHookTestResult(
      succeeded: code == 0,
      exitCode: code,
      output: rawText,
      durationMs: durationMs
    )
  }
}

// MARK: - Notifications & Hooks Settings Pane

struct NotificationsHooksSettingsPane: View {
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var hookStore = NotificationHookStore.shared
  @State private var guideExpanded = false
  @State private var editingHook: NotificationHookItem?
  @State private var isCreating = false

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        HStack(alignment: .top) {
          SettingsPageHeader(
            title: prefs.text("Notifications & Hooks", zh: "通知与 Hook"),
            subtitle: prefs.text(
              "Configure macOS notifications and custom command hooks triggered when responses finish, fail, or need approval.",
              zh: "配置系统通知与自定义命令行 Hook，在回复完成、失败、需要工具审批或定时任务结束时自动触发。"
            )
          )
          Spacer()
          DCPrimaryButton(title: prefs.text("New Hook", zh: "新建 Hook"), icon: "plus") {
            isCreating = true
            editingHook = NotificationHookItem(
              name: prefs.text("Desktop Alert Hook", zh: "桌面提醒 Hook"),
              command: #"osascript -e 'display notification "Event: '"$DEEPCHAT_HOOK_EVENT"'" with title "DeepChat"'"#
            )
          }
        }

        DCSectionCard(prefs.text("System Notifications", zh: "系统通知")) {
          HStack {
            VStack(alignment: .leading, spacing: 2) {
              Text(verbatim: prefs.text("macOS Notification Center Alerts", zh: "启用 macOS 桌面通知"))
                .font(.system(size: 13, weight: .medium))
              Text(verbatim: prefs.text(
                "Deliver native banners when background turns or scheduled tasks complete.",
                zh: "后台对话完成、需要工具审批或定时任务执行完毕时发送系统横幅提醒。"
              ))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
            }
            Spacer()
            Toggle("", isOn: $prefs.enableNotifications)
              .labelsHidden()
              .toggleStyle(.switch)
              .controlSize(.small)
          }
        }

        DCSectionCard {
          DisclosureGroup(isExpanded: $guideExpanded) {
            VStack(alignment: .leading, spacing: 10) {
              Divider().opacity(0.45)
              Text(verbatim: prefs.text(
                "Hooks receive a JSON payload on stdin, environment variables ($DEEPCHAT_HOOK_EVENT, $DEEPCHAT_HOOK_TITLE, $DEEPCHAT_SESSION_ID, $DEEPCHAT_HOOK_STATUS), and shell-safe placeholders ({{event}}, {{title}}, {{sessionId}}, {{status}}).",
                zh: "每个 Hook 执行时会通过 stdin 接收 JSON 载荷，同时注入环境变量（$DEEPCHAT_HOOK_EVENT、$DEEPCHAT_HOOK_TITLE、$DEEPCHAT_SESSION_ID、$DEEPCHAT_HOOK_STATUS）与安全转义占位符（{{event}}、{{title}}、{{sessionId}}、{{status}}）。"
              ))
              .font(.system(size: 12))
              .foregroundStyle(ChatPalette.secondaryText)

              VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: prefs.text("Example — macOS Notification", zh: "示例 — macOS 弹窗提醒"))
                  .font(.system(size: 11, weight: .semibold))
                  .foregroundStyle(ChatPalette.tertiaryText)
                Text(verbatim: #"osascript -e "display notification \"$DEEPCHAT_HOOK_TITLE\" with title \"DeepChat ($DEEPCHAT_HOOK_EVENT)\"""#)
                  .font(.system(size: 11.5, design: .monospaced))
                  .textSelection(.enabled)
                  .padding(8)
                  .frame(maxWidth: .infinity, alignment: .leading)
                  .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
              }
            }
            .padding(.top, 6)
          } label: {
            HStack(spacing: 8) {
              Image(systemName: "book.pages")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(Color.accentColor)
              VStack(alignment: .leading, spacing: 1) {
                Text(verbatim: prefs.text("Command Hook Payload & Examples", zh: "命令 Hook 参数格式与示例"))
                  .font(.system(size: 13, weight: .semibold))
                Text(verbatim: prefs.text("JSON stdin, environment variables, and shell placeholders.", zh: "查看 stdin JSON、环境变量与占位符说明。"))
                  .font(.caption)
                  .foregroundStyle(ChatPalette.secondaryText)
              }
            }
          }
        }

        if hookStore.hooks.isEmpty {
          DCSectionCard {
            VStack(spacing: 8) {
              Image(systemName: "bell.badge")
                .font(.system(size: 24, weight: .light))
                .foregroundStyle(ChatPalette.tertiaryText)
              Text(verbatim: prefs.text("No command hooks configured yet.", zh: "尚未配置任何命令 Hook。"))
                .font(.system(size: 13.5, weight: .medium))
              Text(verbatim: prefs.text(
                "Create a hook to trigger scripts, webhooks, or macOS Shortcuts automatically.",
                zh: "点击右上角「新建 Hook」即可在任务完成后自动运行脚本、Webhook 或 macOS 快捷指令。"
              ))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 20)
          }
        } else {
          VStack(spacing: 12) {
            ForEach(hookStore.hooks) { hook in
              hookCard(hook)
            }
          }
        }
      }
      .padding(24)
    }
    .sheet(item: $editingHook) { draft in
      NotificationHookEditorSheet(
        initial: draft,
        isCreating: isCreating,
        prefs: prefs
      ) { saved in
        hookStore.save(saved)
        editingHook = nil
      }
    }
  }

  private func hookCard(_ hook: NotificationHookItem) -> some View {
    let testing = hookStore.testingHookIDs.contains(hook.id)
    let result = hookStore.testResults[hook.id]
    return DCSectionCard {
      VStack(alignment: .leading, spacing: 10) {
        HStack(spacing: 10) {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: hook.name.isEmpty ? hook.id : hook.name)
              .font(.system(size: 14, weight: .semibold))
            Text(verbatim: hook.events.map { $0.title(zh: prefs.isChinese) }.joined(separator: " · "))
              .font(.system(size: 11.5))
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          Toggle("", isOn: Binding(
            get: { hook.enabled },
            set: { hookStore.setEnabled(id: hook.id, enabled: $0) }
          ))
          .labelsHidden()
          .toggleStyle(.switch)
          .controlSize(.small)

          DCOutlineButton(
            title: testing ? prefs.text("Testing…", zh: "测试中…") : prefs.text("Test", zh: "测试"),
            icon: "play.fill",
            disabled: testing || hook.command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
          ) {
            Task { await hookStore.testHook(hook) }
          }
          DCOutlineButton(title: prefs.text("Edit", zh: "编辑"), icon: "pencil") {
            isCreating = false
            editingHook = hook
          }
          Button(role: .destructive) {
            hookStore.delete(id: hook.id)
          } label: {
            Image(systemName: "trash")
              .font(.system(size: 12))
          }
          .buttonStyle(.borderless)
          .help(prefs.text("Delete Hook", zh: "删除 Hook"))
        }

        Text(verbatim: hook.command)
          .font(.system(size: 11.5, design: .monospaced))
          .foregroundStyle(ChatPalette.text)
          .textSelection(.enabled)
          .lineLimit(3)
          .padding(8)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(ChatPalette.mutedSurface.opacity(0.6), in: RoundedRectangle(cornerRadius: 7, style: .continuous))

        if let result {
          HStack(spacing: 8) {
            Image(systemName: result.succeeded ? "checkmark.circle.fill" : "xmark.circle.fill")
              .foregroundStyle(result.succeeded ? ChatPalette.success : ChatPalette.danger)
            Text(verbatim: result.succeeded
              ? prefs.text("Exited 0 in \(result.durationMs)ms", zh: "执行成功（退出码 0，耗时 \(result.durationMs)ms）")
              : prefs.text("Exited \(result.exitCode) in \(result.durationMs)ms", zh: "执行失败（退出码 \(result.exitCode)，耗时 \(result.durationMs)ms）"))
              .font(.system(size: 11.5, weight: .medium))
              .foregroundStyle(result.succeeded ? ChatPalette.success : ChatPalette.danger)
            if !result.output.isEmpty {
              Text(verbatim: result.output)
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(ChatPalette.secondaryText)
                .lineLimit(1)
            }
          }
        }
      }
    }
  }
}

private struct NotificationHookEditorSheet: View {
  @State var draft: NotificationHookItem
  let isCreating: Bool
  @ObservedObject var prefs: AppPreferences
  let onSave: (NotificationHookItem) -> Void
  @Environment(\.dismiss) private var dismiss

  init(initial: NotificationHookItem, isCreating: Bool, prefs: AppPreferences, onSave: @escaping (NotificationHookItem) -> Void) {
    self._draft = State(initialValue: initial)
    self.isCreating = isCreating
    self.prefs = prefs
    self.onSave = onSave
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        Text(verbatim: isCreating
          ? prefs.text("New Command Hook", zh: "新建命令 Hook")
          : prefs.text("Edit Command Hook", zh: "编辑命令 Hook"))
          .font(.system(size: 16, weight: .semibold))
        Spacer()
        Button(prefs.text("Cancel", zh: "取消")) { dismiss() }
          .keyboardShortcut(.cancelAction)
      }

      DCField(
        label: prefs.text("Hook Name", zh: "名称"),
        placeholder: prefs.text("e.g. Webhook / macOS Shortcut", zh: "例如：Webhook 推送 / 快捷指令"),
        text: $draft.name
      )

      VStack(alignment: .leading, spacing: 6) {
        Text(verbatim: prefs.text("Trigger Events", zh: "触发时机"))
          .font(.system(size: 12, weight: .medium))
        HStack(spacing: 8) {
          ForEach(NotificationHookEvent.allCases) { ev in
            let selected = draft.events.contains(ev)
            Button {
              if selected {
                if draft.events.count > 1 { draft.events.removeAll { $0 == ev } }
              } else {
                draft.events.append(ev)
              }
            } label: {
              Text(verbatim: ev.title(zh: prefs.isChinese))
                .font(.system(size: 11.5, weight: selected ? .semibold : .regular))
                .foregroundStyle(selected ? ChatPalette.onAction : ChatPalette.text)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(selected ? ChatPalette.action : ChatPalette.mutedSurface, in: Capsule())
            }
            .buttonStyle(.plain)
          }
        }
      }

      VStack(alignment: .leading, spacing: 5) {
        Text(verbatim: prefs.text("Shell Command", zh: "执行命令"))
          .font(.system(size: 12, weight: .medium))
        TextEditor(text: $draft.command)
          .font(.system(size: 12.5, design: .monospaced))
          .frame(height: 110)
          .padding(6)
          .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          }
      }

      HStack {
        Stepper(
          value: $draft.timeoutSeconds,
          in: 2...120
        ) {
          Text(verbatim: prefs.text("Timeout: \(draft.timeoutSeconds)s", zh: "超时限制：\(draft.timeoutSeconds) 秒"))
            .font(.system(size: 12.5))
        }
        Spacer()
        DCPrimaryButton(
          title: prefs.text("Save Hook", zh: "保存 Hook"),
          icon: "checkmark",
          disabled: draft.command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ) {
          onSave(draft)
        }
      }
    }
    .padding(20)
    .frame(width: 560)
  }
}
