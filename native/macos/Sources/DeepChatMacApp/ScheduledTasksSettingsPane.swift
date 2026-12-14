import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Two-level master-detail Scheduled Tasks pane matching Electron `CronJobsSettings.vue`,
/// `CronJobsTaskList.vue`, and `CronJobDetailPanel.vue`.
struct ScheduledTasksSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var scheduler = ScheduledTaskStore.shared
  var onOpenSession: ((String) -> Void)? = nil

  private enum Mode: Equatable {
    case view
    case create
    case edit(UUID)
  }

  @State private var selectedTaskID: UUID?
  @State private var mode: Mode = .view
  @State private var schedulerDetailsOpen = false
  @State private var deletingTask: ScheduledTask?

  // Draft editor fields
  @State private var draftName = ""
  @State private var draftDescription = ""
  @State private var draftEnabled = true
  @State private var scheduleKind: CronScheduleKind = .daily
  @State private var scheduleHour = 9
  @State private var scheduleMinute = 0
  @State private var scheduleWeekday = 1
  @State private var scheduleMonthDay = 1
  @State private var draftCronExpr = "0 9 * * *"
  @State private var draftTimezone = TimeZone.current.identifier
  @State private var draftAgentId: String? = nil
  @State private var draftPinnedModel: ChatModel? = nil
  @State private var draftWorkspacePath: String? = nil
  @State private var draftPrompt = ""
  @State private var draftSessionMode: ScheduledTask.SessionMode = .newSession
  @State private var draftReuseSessionId: String? = nil
  @State private var draftNotifyCompletion = true
  @State private var draftNotifyFailure = true
  @State private var formError: String?

  private var selectedTask: ScheduledTask? {
    guard let selectedTaskID else { return nil }
    return scheduler.tasks.first { $0.id == selectedTaskID }
  }

  private var enabledTasks: [ScheduledTask] {
    scheduler.tasks.filter(\.enabled)
  }

  private var disabledTasks: [ScheduledTask] {
    scheduler.tasks.filter { !$0.enabled }
  }

  private var effectiveDraftCronExpr: String {
    if scheduleKind == .custom {
      return draftCronExpr.trimmingCharacters(in: .whitespacesAndNewlines)
    }
    return CronScheduleDescriptor(
      kind: scheduleKind,
      minute: scheduleMinute,
      hour: scheduleHour,
      weekday: scheduleWeekday,
      monthDay: scheduleMonthDay,
      cronExpr: draftCronExpr
    ).builtCronExpr
  }

  private var parsedDraftCron: Result<CronExpression, Error> {
    Result { try CronExpression(effectiveDraftCronExpr) }
  }

  private var canSaveDraft: Bool {
    guard !draftName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
      !draftPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { return false }
    if case .success = parsedDraftCron { return true }
    return false
  }

  private var commonTimezones: [String] {
    var list = [
      TimeZone.current.identifier,
      "Asia/Shanghai",
      "Asia/Tokyo",
      "UTC",
      "America/Los_Angeles",
      "America/New_York",
      "Europe/London",
      "Europe/Berlin",
    ]
    if !list.contains(draftTimezone) { list.insert(draftTimezone, at: 0) }
    var seen = Set<String>()
    return list.filter { seen.insert($0).inserted }
  }

  var body: some View {
    HStack(spacing: 0) {
      masterColumn
        .frame(width: 300)
        .background(ChatPalette.canvas)

      Divider().opacity(0.65)

      detailColumn
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
    }
    .onAppear {
      if store.ready { scheduler.startScheduler(with: store) }
      if selectedTaskID == nil, let first = scheduler.tasks.first {
        selectedTaskID = first.id
      }
    }
    .alert(
      prefs.text("Delete Scheduled Task?", zh: "删除此定时任务？"),
      isPresented: Binding(get: { deletingTask != nil }, set: { if !$0 { deletingTask = nil } }),
      presenting: deletingTask
    ) { task in
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
      Button(prefs.text("Delete", zh: "删除"), role: .destructive) {
        scheduler.deleteTask(task.id)
        if selectedTaskID == task.id {
          selectedTaskID = scheduler.tasks.first?.id
        }
        if case .edit(let id) = mode, id == task.id {
          mode = .view
        }
      }
    } message: { task in
      Text(verbatim: prefs.text(
        "Delete “\(task.name)”? This cannot be undone and its run history will also be removed.",
        zh: "删除任务「\(task.name)」？删除后无法恢复，运行记录也会一并清除。"
      ))
    }
  }

  // MARK: - Left Master Column

  private var masterColumn: some View {
    VStack(alignment: .leading, spacing: 0) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(alignment: .top, spacing: 8) {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("Scheduled Tasks", zh: "定时任务"))
              .font(.system(size: 16, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
            Text(verbatim: prefs.text("Automate recurring agent tasks on schedule.", zh: "管理定时 Agent 任务与后台调度。"))
              .font(.system(size: 11.5))
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer(minLength: 4)
          DCPrimaryButton(title: prefs.text("New Task", zh: "新建任务"), icon: "plus") {
            beginCreate(template: nil)
          }
        }

        schedulerStatusCard
      }
      .padding(14)

      Divider().opacity(0.5)

      if scheduler.tasks.isEmpty {
        VStack(spacing: 8) {
          Image(systemName: "calendar.badge.clock")
            .font(.system(size: 22, weight: .light))
            .foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: prefs.text("No scheduled tasks yet.", zh: "暂无定时任务。"))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(16)
      } else {
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 14) {
            if !enabledTasks.isEmpty {
              taskGroupSection(
                title: prefs.text("Enabled", zh: "已启用"),
                tasks: enabledTasks
              )
            }
            if !disabledTasks.isEmpty {
              taskGroupSection(
                title: prefs.text("Disabled", zh: "已停用"),
                tasks: disabledTasks
              )
            }
          }
          .padding(10)
        }
      }
    }
  }

  private var schedulerStatusCard: some View {
    let badgeText: String
    let badgeTint: Color
    let badgeBg: Color
    switch scheduler.schedulerState {
    case .running:
      badgeText = prefs.text("Running", zh: "运行中")
      badgeTint = ChatPalette.success
      badgeBg = ChatPalette.success.opacity(0.14)
    case .idle:
      badgeText = prefs.text("Idle", zh: "空闲")
      badgeTint = ChatPalette.secondaryText
      badgeBg = ChatPalette.elevatedSurface
    case .stopped:
      badgeText = prefs.text("Stopped", zh: "已停止")
      badgeTint = ChatPalette.warning
      badgeBg = ChatPalette.warningSoft
    }

    return VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 6) {
        DCCapsuleBadge(text: badgeText, tint: badgeTint, bg: badgeBg)
        Text(verbatim: prefs.text("Enabled \(scheduler.enabledTaskCount)", zh: "已启用 \(scheduler.enabledTaskCount)"))
          .font(.system(size: 11))
          .foregroundStyle(ChatPalette.secondaryText)
        Spacer(minLength: 4)
        Button(prefs.text("Details", zh: "调度器详情")) {
          withAnimation(.easeInOut(duration: 0.16)) { schedulerDetailsOpen.toggle() }
        }
        .buttonStyle(.plain)
        .font(.system(size: 11, weight: .medium))
        .foregroundStyle(Color.accentColor)
      }

      if let next = scheduler.nextScheduledRunAt {
        HStack(spacing: 5) {
          Image(systemName: "timer")
            .font(.system(size: 10.5))
            .foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: prefs.text("Next run: \(formatTimestamp(next))", zh: "下次运行：\(formatTimestamp(next))"))
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(1)
        }
      }

      if schedulerDetailsOpen {
        Divider().opacity(0.55)
        VStack(alignment: .leading, spacing: 4) {
          detailMetaRow(
            prefs.text("Heartbeat", zh: "最近心跳"),
            scheduler.lastHeartbeatAt.map(formatTimestamp) ?? prefs.text("None", zh: "无")
          )
          detailMetaRow(
            prefs.text("Active Runs", zh: "正在运行"),
            "\(scheduler.runningTaskIDs.count)"
          )
          HStack {
            Spacer()
            Button {
              scheduler.reconcile()
            } label: {
              Label(prefs.text("Reconcile", zh: "重新同步"), systemImage: "arrow.clockwise")
                .font(.system(size: 11))
            }
            .controlSize(.small)
          }
          .padding(.top, 2)
        }
      }
    }
    .padding(10)
    .background(ChatPalette.mutedSurface.opacity(0.75), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 9, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder.opacity(0.75), lineWidth: 0.75)
    }
  }

  private func detailMetaRow(_ label: String, _ value: String) -> some View {
    HStack {
      Text(verbatim: label)
        .font(.system(size: 10.5))
        .foregroundStyle(ChatPalette.tertiaryText)
      Spacer()
      Text(verbatim: value)
        .font(.system(size: 10.5, design: .monospaced))
        .foregroundStyle(ChatPalette.secondaryText)
        .lineLimit(1)
    }
  }

  private func taskGroupSection(title: String, tasks: [ScheduledTask]) -> some View {
    VStack(alignment: .leading, spacing: 5) {
      HStack {
        Text(verbatim: title)
          .font(.system(size: 11, weight: .semibold))
          .foregroundStyle(ChatPalette.tertiaryText)
        Spacer()
        Text(verbatim: "\(tasks.count)")
          .font(.system(size: 11).monospacedDigit())
          .foregroundStyle(ChatPalette.tertiaryText)
      }
      .padding(.horizontal, 6)

      ForEach(tasks) { task in
        taskListRow(task)
      }
    }
  }

  private func taskListRow(_ task: ScheduledTask) -> some View {
    let selected = selectedTaskID == task.id && mode == .view
    let isRunning = scheduler.runningTaskIDs.contains(task.id)
    let latest = scheduler.latestRun(for: task.id)

    return HStack(alignment: .top, spacing: 8) {
      Button {
        selectedTaskID = task.id
        mode = .view
      } label: {
        VStack(alignment: .leading, spacing: 4) {
          Text(verbatim: task.name)
            .font(.system(size: 13, weight: selected ? .semibold : .medium))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)

          HStack(spacing: 4) {
            Image(systemName: "calendar.badge.clock")
              .font(.system(size: 10))
            Text(verbatim: CronScheduleDescriptor.humanDescription(for: task.cronExpr, isChinese: prefs.isChinese))
              .lineLimit(1)
          }
          .font(.system(size: 11))
          .foregroundStyle(ChatPalette.secondaryText)

          if let next = task.nextRunAt, task.enabled {
            HStack(spacing: 4) {
              Image(systemName: "timer")
                .font(.system(size: 10))
              Text(verbatim: formatTimestamp(next))
                .lineLimit(1)
            }
            .font(.system(size: 10.5))
            .foregroundStyle(ChatPalette.tertiaryText)
          }

          HStack(spacing: 5) {
            if let latest {
              runStatusBadge(latest.status)
            } else {
              DCCapsuleBadge(text: prefs.text("Never run", zh: "尚未运行"))
            }
            Text(verbatim: "· \(agentName(for: task.agentId))")
              .font(.system(size: 10.5))
              .foregroundStyle(ChatPalette.tertiaryText)
              .lineLimit(1)
          }
          .padding(.top, 1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)

      VStack(alignment: .trailing, spacing: 6) {
        Toggle("", isOn: Binding(
          get: { task.enabled },
          set: { scheduler.setEnabled(task.id, enabled: $0) }
        ))
        .labelsHidden()
        .toggleStyle(.switch)
        .controlSize(.mini)
        .disabled(isRunning)

        HStack(spacing: 2) {
          Button {
            scheduler.runNow(task.id, store: store)
            selectedTaskID = task.id
            mode = .view
          } label: {
            if isRunning {
              ProgressView().controlSize(.mini).scaleEffect(0.7).frame(width: 22, height: 22)
            } else {
              Image(systemName: "play.fill")
                .font(.system(size: 10))
                .foregroundStyle(ChatPalette.secondaryText)
                .frame(width: 22, height: 22)
                .contentShape(Rectangle())
            }
          }
          .buttonStyle(.plain)
          .disabled(isRunning || !store.ready)
          .help(prefs.text("Run Now", zh: "立即运行"))

          Menu {
            Button(prefs.text("Edit", zh: "编辑")) { beginEdit(task) }
            Divider()
            Button(prefs.text("Delete", zh: "删除"), role: .destructive) { deletingTask = task }
          } label: {
            Image(systemName: "ellipsis")
              .font(.system(size: 11))
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(width: 22, height: 22)
              .contentShape(Rectangle())
          }
          .menuStyle(.borderlessButton)
          .menuIndicator(.hidden)
          .fixedSize()
        }
      }
    }
    .padding(10)
    .background(selected ? ChatPalette.selection : ChatPalette.elevatedSurface.opacity(0.45), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 9, style: .continuous)
        .strokeBorder(selected ? ChatPalette.subtleBorder : .clear, lineWidth: 1)
    }
  }

  // MARK: - Right Detail / Editor Column

  @ViewBuilder private var detailColumn: some View {
    switch mode {
    case .create, .edit:
      editorView
    case .view:
      if scheduler.tasks.isEmpty {
        emptyTemplatesView
      } else if let task = selectedTask {
        taskDetailView(task)
      } else {
        VStack(spacing: 10) {
          Image(systemName: "calendar.badge.clock")
            .font(.system(size: 28, weight: .light))
            .foregroundStyle(ChatPalette.tertiaryText)
          Text(verbatim: prefs.text("Select a Task", zh: "选择一个任务"))
            .font(.system(size: 14, weight: .semibold))
          Text(verbatim: prefs.text(
            "Choose a task from the list to inspect its schedule, prompt, and run history.",
            zh: "从左侧列表选择任务，查看执行计划、任务内容与运行记录。"
          ))
          .font(.caption)
          .foregroundStyle(ChatPalette.secondaryText)
          .multilineTextAlignment(.center)
          .frame(maxWidth: 320)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
      }
    }
  }

  private var emptyTemplatesView: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 20) {
        DCSectionCard {
          VStack(spacing: 10) {
            ZStack {
              RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(ChatPalette.mutedSurface)
              Image(systemName: "calendar.badge.clock")
                .font(.system(size: 22, weight: .medium))
                .foregroundStyle(Color.accentColor)
            }
            .frame(width: 48, height: 48)

            Text(verbatim: prefs.text("No Scheduled Tasks Yet", zh: "还没有定时任务"))
              .font(.system(size: 16, weight: .semibold))
            Text(verbatim: prefs.text(
              "Scheduled tasks automatically run DeepChat agents on a cron schedule — summarizing news, compiling weekly PR digests, or tidying notes, with every result saved in run history.",
              zh: "定时任务会按设定的计划自动运行 Agent：汇总资讯、生成周报、整理资料，并把结果保留在运行记录与对话会话中。"
            ))
            .font(.system(size: 12.5))
            .foregroundStyle(ChatPalette.secondaryText)
            .multilineTextAlignment(.center)
            .frame(maxWidth: 460)

            DCPrimaryButton(title: prefs.text("Create First Task", zh: "创建第一个任务"), icon: "plus") {
              beginCreate(template: nil)
            }
            .padding(.top, 4)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 18)
        }

        DCSectionCard(
          prefs.text("Start from a Template", zh: "从示例开始"),
          subtitle: prefs.text("Pick a template to prefill the task editor — nothing is saved until you confirm.", zh: "选择示例会预填表单，确认创建后才会保存。")
        ) {
          LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)], spacing: 12) {
            ForEach(ScheduledTaskTemplate.all) { tpl in
              Button {
                beginCreate(template: tpl)
              } label: {
                VStack(alignment: .leading, spacing: 8) {
                  Image(systemName: tpl.icon)
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(Color.accentColor)
                  Text(verbatim: prefs.text(tpl.nameEn, zh: tpl.nameZh))
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(ChatPalette.text)
                    .lineLimit(1)
                  Text(verbatim: prefs.text(tpl.promptEn, zh: tpl.promptZh))
                    .font(.system(size: 11.5))
                    .foregroundStyle(ChatPalette.secondaryText)
                    .lineLimit(3)
                    .multilineTextAlignment(.leading)
                  Spacer(minLength: 4)
                  Text(verbatim: CronScheduleDescriptor.humanDescription(for: tpl.cronExpr, isChinese: prefs.isChinese))
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(ChatPalette.tertiaryText)
                }
                .padding(12)
                .frame(maxWidth: .infinity, minHeight: 136, alignment: .topLeading)
                .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .overlay {
                  RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                }
              }
              .buttonStyle(.plain)
            }
          }
        }
      }
      .frame(maxWidth: 780)
      .padding(24)
      .frame(maxWidth: .infinity)
    }
  }

  private func taskDetailView(_ task: ScheduledTask) -> some View {
    let isRunning = scheduler.runningTaskIDs.contains(task.id)
    let taskRuns = scheduler.runs(for: task.id)
    let upcoming: [Date] = (try? CronExpression(task.cronExpr))?.nextRuns(after: Date(), count: 3, in: task.resolvedTimeZone) ?? []

    return VStack(spacing: 0) {
      // Sticky Detail Header
      HStack(spacing: 12) {
        VStack(alignment: .leading, spacing: 3) {
          HStack(spacing: 8) {
            Text(verbatim: task.name)
              .font(.system(size: 17, weight: .semibold))
              .foregroundStyle(ChatPalette.text)
              .lineLimit(1)
            DCCapsuleBadge(
              text: task.enabled ? prefs.text("Enabled", zh: "已启用") : prefs.text("Disabled", zh: "已停用"),
              tint: task.enabled ? ChatPalette.success : ChatPalette.secondaryText,
              bg: task.enabled ? ChatPalette.success.opacity(0.14) : ChatPalette.mutedSurface
            )
          }
          Text(verbatim: "\(CronScheduleDescriptor.humanDescription(for: task.cronExpr, isChinese: prefs.isChinese)) · \(task.timezone)")
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.secondaryText)
            .lineLimit(1)
        }

        Spacer(minLength: 8)

        Toggle("", isOn: Binding(
          get: { task.enabled },
          set: { scheduler.setEnabled(task.id, enabled: $0) }
        ))
        .labelsHidden()
        .toggleStyle(.switch)
        .controlSize(.small)
        .disabled(isRunning)

        DCOutlineButton(
          title: isRunning ? prefs.text("Running…", zh: "运行中…") : prefs.text("Run Now", zh: "立即运行"),
          icon: "play.fill",
          disabled: isRunning || !store.ready
        ) {
          scheduler.runNow(task.id, store: store)
        }

        DCOutlineButton(title: prefs.text("Edit", zh: "编辑"), icon: "pencil") {
          beginEdit(task)
        }

        Button {
          deletingTask = task
        } label: {
          Image(systemName: "trash")
            .font(.system(size: 12.5))
            .foregroundStyle(ChatPalette.danger)
            .frame(width: 28, height: 28)
            .background(ChatPalette.dangerSoft.opacity(0.7), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
        }
        .buttonStyle(.plain)
        .help(prefs.text("Delete Task", zh: "删除任务"))
      }
      .padding(.horizontal, 22)
      .padding(.vertical, 14)
      .background(ChatPalette.canvas)

      Divider().opacity(0.6)

      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          if !task.description.isEmpty {
            Text(verbatim: task.description)
              .font(.system(size: 13))
              .foregroundStyle(ChatPalette.secondaryText)
          }

          DCSectionCard(prefs.text("Schedule", zh: "执行计划")) {
            VStack(alignment: .leading, spacing: 10) {
              HStack {
                kvBlock(prefs.text("Cron Expression", zh: "Cron 表达式"), "\(CronScheduleDescriptor.humanDescription(for: task.cronExpr, isChinese: prefs.isChinese))  (\(task.cronExpr))", mono: false)
                Spacer()
                kvBlock(prefs.text("Timezone", zh: "时区"), task.timezone, mono: true)
              }
              Divider().opacity(0.45)
              HStack {
                kvBlock(prefs.text("Next Run", zh: "下次运行"), task.enabled ? (task.nextRunAt.map(formatTimestamp) ?? prefs.text("None", zh: "无")) : prefs.text("Disabled", zh: "已停用"))
                Spacer()
                kvBlock(prefs.text("Last Run", zh: "最近运行"), task.lastRunAt.map(formatTimestamp) ?? prefs.text("Never", zh: "尚未运行"))
              }
              if task.enabled && !upcoming.isEmpty {
                Divider().opacity(0.45)
                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Upcoming Runs", zh: "即将执行"))
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(ChatPalette.tertiaryText)
                  HStack(spacing: 8) {
                    ForEach(upcoming, id: \.self) { date in
                      Text(verbatim: formatTimestamp(date))
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(ChatPalette.secondaryText)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                    }
                  }
                }
              }
            }
          }

          DCSectionCard(prefs.text("Task Prompt & Execution", zh: "任务内容与执行配置")) {
            VStack(alignment: .leading, spacing: 12) {
              Text(verbatim: task.taskPrompt)
                .font(.system(size: 13))
                .foregroundStyle(ChatPalette.text)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(10)
                .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay {
                  RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(ChatPalette.subtleBorder.opacity(0.75), lineWidth: 0.75)
                }

              HStack(alignment: .top, spacing: 24) {
                kvBlock(prefs.text("Agent", zh: "智能体"), agentName(for: task.agentId))
                kvBlock(prefs.text("Model", zh: "模型策略"), task.pinnedModel?.modelId ?? prefs.text("Follow Agent Default", zh: "跟随智能体默认"))
                kvBlock(
                  prefs.text("Session Mode", zh: "会话模式"),
                  task.sessionMode == .reuseSession
                    ? prefs.text("Reuse Session", zh: "复用同一会话")
                    : prefs.text("New Session Each Run", zh: "每次新建会话")
                )
              }

              if let path = task.workspacePath, !path.isEmpty {
                kvBlock(prefs.text("Workspace", zh: "工作区目录"), (path as NSString).abbreviatingWithTildeInPath, mono: true)
              }
            }
          }

          DCSectionCard(prefs.text("Run History (\(taskRuns.count))", zh: "运行记录 (\(taskRuns.count))")) {
            if taskRuns.isEmpty {
              Text(verbatim: prefs.text("No runs recorded yet. Click “Run Now” to test this task immediately.", zh: "暂无运行记录，可点击右上角「立即运行」进行测试。"))
                .font(.caption)
                .foregroundStyle(ChatPalette.secondaryText)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
            } else {
              VStack(alignment: .leading, spacing: 10) {
                ForEach(taskRuns.prefix(20)) { run in
                  runRow(run)
                  if run.id != taskRuns.prefix(20).last?.id {
                    Divider().opacity(0.45)
                  }
                }
              }
            }
          }
        }
        .frame(maxWidth: 780, alignment: .leading)
        .padding(22)
        .frame(maxWidth: .infinity, alignment: .center)
      }
    }
  }

  private func runRow(_ run: ScheduledTaskRun) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 8) {
        runStatusBadge(run.status)
        DCCapsuleBadge(
          text: run.reason == .manual
            ? prefs.text("Manual", zh: "手动触发")
            : prefs.text("Scheduled", zh: "定时触发")
        )
        Text(verbatim: formatTimestamp(run.startedAt))
          .font(.system(size: 11, design: .monospaced))
          .foregroundStyle(ChatPalette.secondaryText)
        if let dur = run.durationSeconds {
          Text(verbatim: formatDuration(dur))
            .font(.system(size: 11))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        Spacer()
        if let sid = run.sessionId, !sid.isEmpty, let onOpenSession {
          Button {
            onOpenSession(sid)
          } label: {
            Label(prefs.text("Open Chat", zh: "打开会话"), systemImage: "arrow.up.right.square")
              .font(.system(size: 11.5, weight: .medium))
          }
          .buttonStyle(.plain)
          .foregroundStyle(Color.accentColor)
        }
      }

      if let preview = run.outputPreview, !preview.isEmpty {
        Text(verbatim: preview)
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(3)
          .textSelection(.enabled)
      }
      if let err = run.error, !err.isEmpty {
        Text(verbatim: err)
          .font(.caption)
          .foregroundStyle(ChatPalette.danger)
          .textSelection(.enabled)
      }
    }
    .padding(.vertical, 2)
  }

  // MARK: - Create / Edit Form

  private var editorView: some View {
    let isCreating = mode == .create
    let previewDates: [Date] = (try? parsedDraftCron.get())?.nextRuns(
      after: Date(),
      count: 3,
      in: TimeZone(identifier: draftTimezone) ?? .current
    ) ?? []

    return VStack(spacing: 0) {
      HStack(spacing: 10) {
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: isCreating ? prefs.text("New Scheduled Task", zh: "新建定时任务") : prefs.text("Edit Scheduled Task", zh: "编辑定时任务"))
            .font(.system(size: 17, weight: .semibold))
          Text(verbatim: CronScheduleDescriptor.humanDescription(for: effectiveDraftCronExpr, isChinese: prefs.isChinese))
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.secondaryText)
        }
        Spacer()
        DCOutlineButton(title: prefs.text("Cancel", zh: "取消")) {
          mode = .view
          formError = nil
        }
        DCPrimaryButton(
          title: isCreating ? prefs.text("Create Task", zh: "创建任务") : prefs.text("Save Changes", zh: "保存修改"),
          icon: "checkmark",
          disabled: !canSaveDraft
        ) {
          saveDraft()
        }
      }
      .padding(.horizontal, 22)
      .padding(.vertical, 14)

      Divider().opacity(0.6)

      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          if let formError {
            Label(formError, systemImage: "exclamationmark.triangle.fill")
              .font(.caption)
              .foregroundStyle(ChatPalette.danger)
              .padding(10)
              .frame(maxWidth: .infinity, alignment: .leading)
              .background(ChatPalette.dangerSoft, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          }

          DCSectionCard(prefs.text("Basics", zh: "基本信息")) {
            VStack(alignment: .leading, spacing: 12) {
              DCField(
                label: prefs.text("Task Name", zh: "任务名称"),
                placeholder: prefs.text("e.g. Daily News Digest", zh: "例如：每日资讯摘要"),
                text: $draftName
              )
              DCField(
                label: prefs.text("Description (Optional)", zh: "简要说明（可选）"),
                placeholder: prefs.text("Short note about this automation", zh: "简单描述此定时任务的用途"),
                text: $draftDescription
              )
              Toggle(prefs.text("Enable immediately after saving", zh: "保存后立即启用"), isOn: $draftEnabled)
                .toggleStyle(.switch)
                .controlSize(.small)
            }
          }

          DCSectionCard(prefs.text("Schedule", zh: "执行计划")) {
            VStack(alignment: .leading, spacing: 12) {
              HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Frequency Preset", zh: "执行频率预设"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $scheduleKind) {
                    Text(verbatim: prefs.text("Every 5 Minutes", zh: "每 5 分钟")).tag(CronScheduleKind.every5Minutes)
                    Text(verbatim: prefs.text("Hourly", zh: "每小时")).tag(CronScheduleKind.hourly)
                    Text(verbatim: prefs.text("Daily", zh: "每天")).tag(CronScheduleKind.daily)
                    Text(verbatim: prefs.text("Weekdays (Mon–Fri)", zh: "工作日（周一至周五）")).tag(CronScheduleKind.weekdays)
                    Text(verbatim: prefs.text("Weekly", zh: "每周")).tag(CronScheduleKind.weekly)
                    Text(verbatim: prefs.text("Monthly", zh: "每月")).tag(CronScheduleKind.monthly)
                    Text(verbatim: prefs.text("Custom Cron", zh: "自定义 Cron")).tag(CronScheduleKind.custom)
                  }
                  .labelsHidden()
                  .onChange(of: scheduleKind) { kind in
                    if kind != .custom {
                      draftCronExpr = effectiveDraftCronExpr
                    }
                  }
                }

                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Timezone", zh: "时区"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $draftTimezone) {
                    ForEach(commonTimezones, id: \.self) { tz in
                      Text(verbatim: tz).tag(tz)
                    }
                  }
                  .labelsHidden()
                }
              }

              if scheduleKind == .hourly {
                HStack(spacing: 10) {
                  Text(verbatim: prefs.text("Minute of hour:", zh: "每小时的第几分钟："))
                    .font(.system(size: 12))
                    .foregroundStyle(ChatPalette.secondaryText)
                  Stepper(value: $scheduleMinute, in: 0...59) {
                    Text(verbatim: String(format: ":%02d", scheduleMinute))
                      .font(.system(size: 12.5, design: .monospaced))
                  }
                }
              } else if scheduleKind == .daily || scheduleKind == .weekdays || scheduleKind == .weekly || scheduleKind == .monthly {
                HStack(spacing: 16) {
                  if scheduleKind == .weekly {
                    VStack(alignment: .leading, spacing: 4) {
                      Text(verbatim: prefs.text("Weekday", zh: "星期"))
                        .font(.system(size: 12, weight: .medium))
                      Picker("", selection: $scheduleWeekday) {
                        Text(verbatim: prefs.text("Sunday", zh: "周日")).tag(0)
                        Text(verbatim: prefs.text("Monday", zh: "周一")).tag(1)
                        Text(verbatim: prefs.text("Tuesday", zh: "周二")).tag(2)
                        Text(verbatim: prefs.text("Wednesday", zh: "周三")).tag(3)
                        Text(verbatim: prefs.text("Thursday", zh: "周四")).tag(4)
                        Text(verbatim: prefs.text("Friday", zh: "周五")).tag(5)
                        Text(verbatim: prefs.text("Saturday", zh: "周六")).tag(6)
                      }
                      .labelsHidden()
                      .frame(width: 120)
                    }
                  }

                  if scheduleKind == .monthly {
                    VStack(alignment: .leading, spacing: 4) {
                      Text(verbatim: prefs.text("Day of Month", zh: "每月日期"))
                        .font(.system(size: 12, weight: .medium))
                      Stepper(value: $scheduleMonthDay, in: 1...31) {
                        Text(verbatim: prefs.text("Day \(scheduleMonthDay)", zh: "\(scheduleMonthDay) 日"))
                          .font(.system(size: 12.5).monospacedDigit())
                      }
                    }
                  }

                  VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: prefs.text("Hour", zh: "小时"))
                      .font(.system(size: 12, weight: .medium))
                    Stepper(value: $scheduleHour, in: 0...23) {
                      Text(verbatim: String(format: "%02d", scheduleHour))
                        .font(.system(size: 12.5, design: .monospaced))
                    }
                  }

                  VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: prefs.text("Minute", zh: "分钟"))
                      .font(.system(size: 12, weight: .medium))
                    Stepper(value: $scheduleMinute, in: 0...59) {
                      Text(verbatim: String(format: "%02d", scheduleMinute))
                        .font(.system(size: 12.5, design: .monospaced))
                    }
                  }
                }
              }

              if scheduleKind == .custom {
                DCField(
                  label: prefs.text("Cron Expression (5 fields: min hour day month weekday)", zh: "Cron 表达式（5 字段：分 时 日 月 周）"),
                  placeholder: "0 9 * * 1-5",
                  text: $draftCronExpr,
                  monospaced: true
                )
              } else {
                HStack(spacing: 6) {
                  Text(verbatim: prefs.text("Cron:", zh: "表达式："))
                    .font(.caption)
                    .foregroundStyle(ChatPalette.tertiaryText)
                  Text(verbatim: effectiveDraftCronExpr)
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(ChatPalette.secondaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                }
              }

              switch parsedDraftCron {
              case .failure(let err):
                Label(err.localizedDescription, systemImage: "exclamationmark.circle.fill")
                  .font(.caption)
                  .foregroundStyle(ChatPalette.danger)
              case .success:
                if !previewDates.isEmpty {
                  VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: prefs.text("Next 3 scheduled runs:", zh: "接下来 3 次运行时间预览："))
                      .font(.system(size: 11))
                      .foregroundStyle(ChatPalette.tertiaryText)
                    HStack(spacing: 6) {
                      ForEach(previewDates, id: \.self) { date in
                        Text(verbatim: formatTimestamp(date))
                          .font(.system(size: 10.5, design: .monospaced))
                          .foregroundStyle(ChatPalette.secondaryText)
                          .padding(.horizontal, 6)
                          .padding(.vertical, 2.5)
                          .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                      }
                    }
                  }
                }
              }
            }
          }

          DCSectionCard(prefs.text("Task Prompt & Agent", zh: "任务内容与执行对象")) {
            VStack(alignment: .leading, spacing: 12) {
              VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: prefs.text("Task Prompt", zh: "任务提示词"))
                  .font(.system(size: 12, weight: .medium))
                TextEditor(text: $draftPrompt)
                  .font(.system(size: 13))
                  .frame(minHeight: 110)
                  .padding(6)
                  .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                  .overlay {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                      .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                  }
              }

              HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Agent", zh: "执行智能体"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $draftAgentId) {
                    Text(verbatim: prefs.text("Default Agent (DeepChat)", zh: "默认智能体 (DeepChat)")).tag(nil as String?)
                    ForEach(store.agents.filter(\.isEnabled)) { agent in
                      Text(verbatim: agent.displayName).tag(Optional(agent.id))
                    }
                  }
                  .labelsHidden()
                }

                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Model Policy", zh: "模型策略"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $draftPinnedModel) {
                    Text(verbatim: prefs.text("Follow Agent / App Default", zh: "跟随智能体 / 默认模型")).tag(nil as ChatModel?)
                    ForEach(store.providers, id: \.rowID) { provider in
                      Text(verbatim: "\(provider.name) — \(provider.modelId)")
                        .tag(Optional(ChatModel(providerId: provider.id, modelId: provider.modelId)))
                    }
                  }
                  .labelsHidden()
                }
              }

              HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Workspace", zh: "工作区目录"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $draftWorkspacePath) {
                    Text(verbatim: prefs.text("Private Workspace", zh: "默认私有工作区")).tag(nil as String?)
                    ForEach((store.workspaces ?? []).filter { !$0.isArchived }) { ws in
                      Text(verbatim: ws.displayName).tag(Optional(ws.path))
                    }
                  }
                  .labelsHidden()
                }

                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Session Mode", zh: "会话模式"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $draftSessionMode) {
                    Text(verbatim: prefs.text("New session each run", zh: "每次新建会话")).tag(ScheduledTask.SessionMode.newSession)
                    Text(verbatim: prefs.text("Reuse same session", zh: "复用同一会话")).tag(ScheduledTask.SessionMode.reuseSession)
                  }
                  .labelsHidden()
                }
              }

              if draftSessionMode == .reuseSession {
                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: prefs.text("Target Session", zh: "复用目标会话"))
                    .font(.system(size: 12, weight: .medium))
                  Picker("", selection: $draftReuseSessionId) {
                    Text(verbatim: prefs.text("Create automatically on first run", zh: "首次运行时自动创建")).tag(nil as String?)
                    ForEach(store.sessions.filter { !$0.isArchived }.prefix(30)) { session in
                      Text(verbatim: session.displayTitle).tag(Optional(session.id))
                    }
                  }
                  .labelsHidden()
                }
              }

              HStack(spacing: 18) {
                Toggle(prefs.text("Notify when completed", zh: "完成时发送系统通知"), isOn: $draftNotifyCompletion)
                  .toggleStyle(.switch)
                  .controlSize(.small)
                Toggle(prefs.text("Notify on failure", zh: "失败时发送系统通知"), isOn: $draftNotifyFailure)
                  .toggleStyle(.switch)
                  .controlSize(.small)
              }
            }
          }
        }
        .frame(maxWidth: 760, alignment: .leading)
        .padding(22)
        .frame(maxWidth: .infinity, alignment: .center)
      }
    }
  }

  // MARK: - Actions & Formatters

  private func beginCreate(template: ScheduledTaskTemplate?) {
    formError = nil
    draftName = template.map { prefs.text($0.nameEn, zh: $0.nameZh) } ?? ""
    draftDescription = ""
    draftEnabled = true
    let expr = template?.cronExpr ?? "0 9 * * *"
    let desc = CronScheduleDescriptor.from(cronExpr: expr)
    scheduleKind = desc.kind
    scheduleHour = desc.hour
    scheduleMinute = desc.minute
    scheduleWeekday = desc.weekday
    scheduleMonthDay = desc.monthDay
    draftCronExpr = expr
    draftTimezone = TimeZone.current.identifier
    draftAgentId = nil
    draftPinnedModel = nil
    draftWorkspacePath = nil
    draftPrompt = template.map { prefs.text($0.promptEn, zh: $0.promptZh) } ?? ""
    draftSessionMode = .newSession
    draftReuseSessionId = nil
    draftNotifyCompletion = true
    draftNotifyFailure = true
    mode = .create
  }

  private func beginEdit(_ task: ScheduledTask) {
    formError = nil
    selectedTaskID = task.id
    draftName = task.name
    draftDescription = task.description
    draftEnabled = task.enabled
    let desc = CronScheduleDescriptor.from(cronExpr: task.cronExpr)
    scheduleKind = desc.kind
    scheduleHour = desc.hour
    scheduleMinute = desc.minute
    scheduleWeekday = desc.weekday
    scheduleMonthDay = desc.monthDay
    draftCronExpr = task.cronExpr
    draftTimezone = task.timezone
    draftAgentId = task.agentId
    draftPinnedModel = task.pinnedModel
    draftWorkspacePath = task.workspacePath
    draftPrompt = task.taskPrompt
    draftSessionMode = task.sessionMode
    draftReuseSessionId = task.reuseSessionId
    draftNotifyCompletion = task.notifyOnCompletion
    draftNotifyFailure = task.notifyOnFailure
    mode = .edit(task.id)
  }

  private func saveDraft() {
    let expr = effectiveDraftCronExpr
    do {
      switch mode {
      case .create:
        let created = try scheduler.createTask(
          name: draftName,
          description: draftDescription,
          enabled: draftEnabled,
          cronExpr: expr,
          timezone: draftTimezone,
          agentId: draftAgentId,
          pinnedModel: draftPinnedModel,
          workspacePath: draftWorkspacePath,
          taskPrompt: draftPrompt,
          sessionMode: draftSessionMode,
          reuseSessionId: draftReuseSessionId,
          notifyOnCompletion: draftNotifyCompletion,
          notifyOnFailure: draftNotifyFailure
        )
        selectedTaskID = created.id
        mode = .view
      case .edit(let id):
        guard var existing = scheduler.tasks.first(where: { $0.id == id }) else {
          mode = .view
          return
        }
        existing.name = draftName
        existing.description = draftDescription
        existing.enabled = draftEnabled
        existing.cronExpr = expr
        existing.timezone = draftTimezone
        existing.agentId = draftAgentId
        existing.pinnedModel = draftPinnedModel
        existing.workspacePath = draftWorkspacePath
        existing.taskPrompt = draftPrompt
        existing.sessionMode = draftSessionMode
        existing.reuseSessionId = draftSessionMode == .reuseSession ? draftReuseSessionId : nil
        existing.notifyOnCompletion = draftNotifyCompletion
        existing.notifyOnFailure = draftNotifyFailure
        try scheduler.updateTask(existing)
        selectedTaskID = existing.id
        mode = .view
      case .view:
        break
      }
      formError = nil
    } catch {
      formError = error.localizedDescription
    }
  }

  private func agentName(for id: String?) -> String {
    guard let id else { return store.agents.first(where: \.isDefault)?.displayName ?? "DeepChat" }
    return store.agents.first(where: { $0.id == id })?.displayName ?? id
  }

  private func kvBlock(_ label: String, _ value: String, mono: Bool = false) -> some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(verbatim: label)
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.tertiaryText)
      Text(verbatim: value)
        .font(mono ? .system(size: 12, design: .monospaced) : .system(size: 12.5, weight: .medium))
        .foregroundStyle(ChatPalette.text)
        .lineLimit(1)
        .truncationMode(.middle)
    }
  }

  @ViewBuilder private func runStatusBadge(_ status: ScheduledTaskRun.Status) -> some View {
    switch status {
    case .running:
      DCCapsuleBadge(text: prefs.text("Running", zh: "运行中"), tint: Color.accentColor, bg: ChatPalette.accentSoft)
    case .completed:
      DCCapsuleBadge(text: prefs.text("Completed", zh: "已完成"), tint: ChatPalette.success, bg: ChatPalette.success.opacity(0.14))
    case .failed:
      DCCapsuleBadge(text: prefs.text("Failed", zh: "失败"), tint: ChatPalette.danger, bg: ChatPalette.dangerSoft)
    case .cancelled:
      DCCapsuleBadge(text: prefs.text("Cancelled", zh: "已取消"), tint: ChatPalette.warning, bg: ChatPalette.warningSoft)
    }
  }

  private static let timestampFormatter: DateFormatter = {
    let f = DateFormatter()
    f.dateFormat = "MM-dd HH:mm"
    return f
  }()

  private func formatTimestamp(_ date: Date) -> String {
    Self.timestampFormatter.string(from: date)
  }

  private func formatDuration(_ seconds: TimeInterval) -> String {
    let total = Int(seconds.rounded())
    if total < 60 {
      return prefs.text("\(total)s", zh: "\(total) 秒")
    }
    let m = total / 60
    let s = total % 60
    return prefs.text("\(m)m \(s)s", zh: "\(m) 分 \(s) 秒")
  }
}
