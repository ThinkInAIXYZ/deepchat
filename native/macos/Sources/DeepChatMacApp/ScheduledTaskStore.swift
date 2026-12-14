import DeepChatHostProtocol
import Foundation

// MARK: - 5-Field Standard Cron Parser & Next-Run Calculator

struct CronExpression: Equatable, Sendable {
  enum ParseError: LocalizedError, Equatable {
    case invalidFieldCount
    case invalidField(String)
    case outOfRange(String)

    var errorDescription: String? {
      switch self {
      case .invalidFieldCount:
        return AppPreferences.localized(
          "Cron expression must have 5 fields (minute hour day month weekday).",
          zh: "Cron 表达式必须包含 5 个字段（分 时 日 月 周）。"
        )
      case .invalidField(let token):
        return AppPreferences.localized(
          "Invalid cron field: “\(token)”.",
          zh: "无效的 Cron 字段：“\(token)”。"
        )
      case .outOfRange(let token):
        return AppPreferences.localized(
          "Cron value out of range: “\(token)”.",
          zh: "Cron 数值超出允许范围：“\(token)”。"
        )
      }
    }
  }

  let raw: String
  let minutes: Set<Int>       // 0...59
  let hours: Set<Int>         // 0...23
  let daysOfMonth: Set<Int>   // 1...31
  let months: Set<Int>        // 1...12
  let daysOfWeek: Set<Int>    // 0...6 (0 = Sunday)
  let dayOfMonthWildcard: Bool
  let dayOfWeekWildcard: Bool

  init(_ expression: String) throws {
    let trimmed = expression.trimmingCharacters(in: .whitespacesAndNewlines)
    let parts = trimmed.split(whereSeparator: \.isWhitespace).map(String.init)
    guard parts.count == 5 else { throw ParseError.invalidFieldCount }

    raw = parts.joined(separator: " ")
    minutes = try Self.parseField(parts[0], range: 0...59)
    hours = try Self.parseField(parts[1], range: 0...23)
    daysOfMonth = try Self.parseField(parts[2], range: 1...31)
    months = try Self.parseField(parts[3], range: 1...12)
    daysOfWeek = try Self.parseField(parts[4], range: 0...7, mapSevenToZero: true)
    dayOfMonthWildcard = parts[2] == "*"
    dayOfWeekWildcard = parts[4] == "*"
  }

  private static func parseField(
    _ field: String,
    range: ClosedRange<Int>,
    mapSevenToZero: Bool = false
  ) throws -> Set<Int> {
    var result = Set<Int>()
    let segments = field.split(separator: ",", omittingEmptySubsequences: false).map(String.init)
    guard !segments.isEmpty else { throw ParseError.invalidField(field) }

    for segment in segments {
      guard !segment.isEmpty else { throw ParseError.invalidField(field) }
      let stepParts = segment.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
      guard stepParts.count <= 2 else { throw ParseError.invalidField(segment) }

      let base = stepParts[0]
      let step: Int
      if stepParts.count == 2 {
        guard let parsedStep = Int(stepParts[1]), parsedStep > 0 else {
          throw ParseError.invalidField(segment)
        }
        step = parsedStep
      } else {
        step = 1
      }

      let lower: Int
      let upper: Int
      if base == "*" {
        lower = range.lowerBound
        upper = mapSevenToZero ? 6 : range.upperBound
      } else if base.contains("-") {
        let bounds = base.split(separator: "-", omittingEmptySubsequences: false).map(String.init)
        guard bounds.count == 2, let a = Int(bounds[0]), let b = Int(bounds[1]) else {
          throw ParseError.invalidField(segment)
        }
        guard range.contains(a), range.contains(b), a <= b else {
          throw ParseError.outOfRange(segment)
        }
        lower = a
        upper = b
      } else {
        guard let single = Int(base) else { throw ParseError.invalidField(segment) }
        guard range.contains(single) else { throw ParseError.outOfRange(segment) }
        if stepParts.count == 2 {
          lower = single
          upper = mapSevenToZero ? 6 : range.upperBound
        } else {
          result.insert(mapSevenToZero && single == 7 ? 0 : single)
          continue
        }
      }

      var current = lower
      while current <= upper {
        result.insert(mapSevenToZero && current == 7 ? 0 : current)
        current += step
      }
    }

    guard !result.isEmpty else { throw ParseError.invalidField(field) }
    return result
  }

  /// Computes the earliest strictly-future matching minute after `date` in `timeZone`.
  func nextRun(after date: Date, in timeZone: TimeZone = .current) -> Date? {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = timeZone

    // Start at the next whole minute boundary strictly after `date`.
    var startComps = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: date)
    startComps.second = 0
    startComps.nanosecond = 0
    guard let rounded = calendar.date(from: startComps),
      var candidate = calendar.date(byAdding: .minute, value: 1, to: rounded)
    else { return nil }

    let limitYear = (startComps.year ?? 2026) + 4
    var iterations = 0
    let maxIterations = 25_000

    while iterations < maxIterations {
      iterations += 1
      let comps = calendar.dateComponents([.year, .month, .day, .hour, .minute, .weekday], from: candidate)
      guard let year = comps.year, let month = comps.month, let day = comps.day,
        let hour = comps.hour, let minute = comps.minute, let calWeekday = comps.weekday,
        year <= limitYear
      else { return nil }

      if !months.contains(month) {
        let next = DateComponents(year: year, month: month, day: 1, hour: 0, minute: 0, second: 0)
        guard let monthStart = calendar.date(from: next),
          let advanced = calendar.date(byAdding: .month, value: 1, to: monthStart)
        else { return nil }
        candidate = advanced
        continue
      }

      // Gregorian Calendar weekday: 1 = Sunday ... 7 = Saturday -> Cron weekday: 0 = Sunday ... 6 = Saturday
      let cronWeekday = (calWeekday - 1) % 7
      let domMatch = daysOfMonth.contains(day)
      let dowMatch = daysOfWeek.contains(cronWeekday)
      let dayMatches: Bool
      if dayOfMonthWildcard && dayOfWeekWildcard {
        dayMatches = true
      } else if dayOfMonthWildcard {
        dayMatches = dowMatch
      } else if dayOfWeekWildcard {
        dayMatches = domMatch
      } else {
        dayMatches = domMatch || dowMatch
      }

      if !dayMatches {
        let dayStart = calendar.startOfDay(for: candidate)
        guard let nextDay = calendar.date(byAdding: .day, value: 1, to: dayStart) else { return nil }
        candidate = nextDay
        continue
      }

      if !hours.contains(hour) {
        let hourComps = DateComponents(year: year, month: month, day: day, hour: hour, minute: 0, second: 0)
        guard let hourStart = calendar.date(from: hourComps),
          let nextHour = calendar.date(byAdding: .hour, value: 1, to: hourStart)
        else { return nil }
        candidate = nextHour
        continue
      }

      if !minutes.contains(minute) {
        guard let nextMin = calendar.date(byAdding: .minute, value: 1, to: candidate) else { return nil }
        candidate = nextMin
        continue
      }

      return candidate
    }
    return nil
  }

  func nextRuns(after date: Date, count: Int, in timeZone: TimeZone = .current) -> [Date] {
    var results: [Date] = []
    var cursor = date
    for _ in 0..<max(0, count) {
      guard let next = nextRun(after: cursor, in: timeZone) else { break }
      results.append(next)
      cursor = next
    }
    return results
  }
}

// MARK: - Electron Cron Schedule Presets & Templates

enum CronScheduleKind: String, CaseIterable, Identifiable, Codable, Sendable {
  case every5Minutes
  case hourly
  case daily
  case weekdays
  case weekly
  case monthly
  case custom

  var id: String { rawValue }
}

struct CronScheduleDescriptor: Equatable, Sendable {
  var kind: CronScheduleKind
  var minute: Int
  var hour: Int
  var weekday: Int   // 0 = Sun ... 6 = Sat
  var monthDay: Int  // 1...31
  var cronExpr: String

  static let `default` = CronScheduleDescriptor(
    kind: .daily,
    minute: 0,
    hour: 9,
    weekday: 1,
    monthDay: 1,
    cronExpr: "0 9 * * *"
  )

  var builtCronExpr: String {
    switch kind {
    case .every5Minutes: return "*/5 * * * *"
    case .hourly: return "\(minute) * * * *"
    case .daily: return "\(minute) \(hour) * * *"
    case .weekdays: return "\(minute) \(hour) * * 1-5"
    case .weekly: return "\(minute) \(hour) * * \(weekday)"
    case .monthly: return "\(minute) \(hour) \(monthDay) * *"
    case .custom: return cronExpr.trimmingCharacters(in: .whitespacesAndNewlines)
    }
  }

  static func from(cronExpr: String) -> Self {
    let trimmed = cronExpr.trimmingCharacters(in: .whitespacesAndNewlines)
    let custom = CronScheduleDescriptor(kind: .custom, minute: 0, hour: 9, weekday: 1, monthDay: 1, cronExpr: trimmed)
    let parts = trimmed.split(whereSeparator: \.isWhitespace).map(String.init)
    guard parts.count == 5, parts[3] == "*" else { return custom }
    let (m, h, dom, _, dow) = (parts[0], parts[1], parts[2], parts[3], parts[4])

    if m == "*/5", h == "*", dom == "*", dow == "*" {
      return CronScheduleDescriptor(kind: .every5Minutes, minute: 0, hour: 9, weekday: 1, monthDay: 1, cronExpr: "*/5 * * * *")
    }
    guard let minute = Int(m), (0...59).contains(minute), String(minute) == m || (m.count == 2 && m.first == "0") else {
      return custom
    }
    if h == "*", dom == "*", dow == "*" {
      return CronScheduleDescriptor(kind: .hourly, minute: minute, hour: 9, weekday: 1, monthDay: 1, cronExpr: "\(minute) * * * *")
    }
    guard let hour = Int(h), (0...23).contains(hour) else { return custom }
    if dom == "*", dow == "1-5" {
      return CronScheduleDescriptor(kind: .weekdays, minute: minute, hour: hour, weekday: 1, monthDay: 1, cronExpr: "\(minute) \(hour) * * 1-5")
    }
    if dom == "*", dow == "*" {
      return CronScheduleDescriptor(kind: .daily, minute: minute, hour: hour, weekday: 1, monthDay: 1, cronExpr: "\(minute) \(hour) * * *")
    }
    if dom == "*", let weekday = Int(dow), (0...6).contains(weekday) {
      return CronScheduleDescriptor(kind: .weekly, minute: minute, hour: hour, weekday: weekday, monthDay: 1, cronExpr: "\(minute) \(hour) * * \(weekday)")
    }
    if dow == "*", let day = Int(dom), (1...31).contains(day) {
      return CronScheduleDescriptor(kind: .monthly, minute: minute, hour: hour, weekday: 1, monthDay: day, cronExpr: "\(minute) \(hour) \(day) * *")
    }
    return custom
  }

  static func humanDescription(for cronExpr: String, isChinese: Bool) -> String {
    let d = from(cronExpr: cronExpr)
    let time = String(format: "%02d:%02d", d.hour, d.minute)
    switch d.kind {
    case .every5Minutes:
      return isChinese ? "每 5 分钟" : "Every 5 minutes"
    case .hourly:
      return isChinese ? "每小时第 \(d.minute) 分钟" : String(format: "Hourly at :%02d", d.minute)
    case .daily:
      return isChinese ? "每天 \(time)" : "Daily at \(time)"
    case .weekdays:
      return isChinese ? "工作日 \(time)" : "Weekdays at \(time)"
    case .weekly:
      let zhDays = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"]
      let enDays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
      let dayName = isChinese ? zhDays[d.weekday % 7] : enDays[d.weekday % 7]
      return isChinese ? "每\(dayName) \(time)" : "Every \(dayName) at \(time)"
    case .monthly:
      return isChinese ? "每月 \(d.monthDay) 日 \(time)" : "Monthly on day \(d.monthDay) at \(time)"
    case .custom:
      return cronExpr
    }
  }
}

struct ScheduledTaskTemplate: Identifiable, Sendable {
  let id: String
  let icon: String
  let nameEn: String
  let nameZh: String
  let promptEn: String
  let promptZh: String
  let cronExpr: String

  static let all: [ScheduledTaskTemplate] = [
    .init(
      id: "dailyDigest",
      icon: "newspaper",
      nameEn: "Daily News Digest",
      nameZh: "每日资讯摘要",
      promptEn: "Summarize today’s most relevant updates for me and my projects in 3–5 bullet points with concise takeaways.",
      promptZh: "汇总今天与我和我的项目相关的重要资讯，列出 3-5 条要点，并给出简短解读。",
      cronExpr: "0 9 * * *"
    ),
    .init(
      id: "repositoryDigest",
      icon: "arrow.triangle.pull",
      nameEn: "Weekly Repository PR Digest",
      nameZh: "仓库 PR 周报",
      promptEn: "Compile this week’s repository pull requests: opened, merged, pending review, and highlight any blockers.",
      promptZh: "整理本周仓库的 Pull Request：新增、已合并、待评审，列出需要关注的阻塞项。",
      cronExpr: "0 9 * * 1"
    ),
    .init(
      id: "knowledgeTidy",
      icon: "books.vertical",
      nameEn: "Tidy Knowledge Base",
      nameZh: "整理知识库",
      promptEn: "Review this week’s new notes and documents, group them by topic with tags, and point out missing information.",
      promptZh: "回顾本周新增的笔记与资料，按主题归类并补充标签，指出仍然缺失的信息。",
      cronExpr: "0 18 * * 5"
    ),
  ]
}

// MARK: - Scheduled Task Models

struct ScheduledTask: Identifiable, Codable, Equatable, Sendable {
  enum SessionMode: String, Codable, CaseIterable, Sendable {
    case newSession = "new_session"
    case reuseSession = "reuse_session"
  }

  let id: UUID
  var name: String
  var description: String
  var enabled: Bool
  var cronExpr: String
  var timezone: String
  var agentId: String?
  var pinnedModel: ChatModel?
  var workspacePath: String?
  var taskPrompt: String
  var sessionMode: SessionMode
  var reuseSessionId: String?
  var notifyOnCompletion: Bool
  var notifyOnFailure: Bool
  let createdAt: Date
  var updatedAt: Date
  var lastRunAt: Date?
  var nextRunAt: Date?

  var resolvedTimeZone: TimeZone {
    TimeZone(identifier: timezone) ?? .current
  }
}

struct ScheduledTaskRun: Identifiable, Codable, Equatable, Sendable {
  enum Status: String, Codable, Sendable {
    case running
    case completed
    case failed
    case cancelled
  }

  enum Reason: String, Codable, Sendable {
    case scheduled
    case manual
  }

  let id: UUID
  let taskId: UUID
  var sessionId: String?
  let reason: Reason
  var status: Status
  let startedAt: Date
  var completedAt: Date?
  var outputPreview: String?
  var error: String?

  var durationSeconds: TimeInterval? {
    guard let completedAt else { return nil }
    return max(0, completedAt.timeIntervalSince(startedAt))
  }
}

// MARK: - Persistent Store + Live Native Scheduler

@MainActor
final class ScheduledTaskStore: ObservableObject {
  enum SchedulerState: Equatable {
    case stopped
    case idle
    case running
  }

  private struct DiskPayload: Codable {
    var version: Int = 1
    var tasks: [ScheduledTask]
    var runs: [ScheduledTaskRun]
  }

  static let shared = ScheduledTaskStore()

  @Published private(set) var tasks: [ScheduledTask] = []
  @Published private(set) var runs: [ScheduledTaskRun] = []
  @Published private(set) var schedulerState: SchedulerState = .stopped
  @Published private(set) var lastHeartbeatAt: Date?
  @Published private(set) var runningTaskIDs: Set<UUID> = []
  @Published var error: String?

  private let customProfile: URL?
  private var schedulerLoopTask: Task<Void, Never>?
  private weak var boundStore: ChatStore?

  init(profile: URL? = nil) {
    self.customProfile = profile
    load()
    recomputeNextRuns(reference: Date())
  }

  var enabledTaskCount: Int {
    tasks.filter(\.enabled).count
  }

  var nextScheduledRunAt: Date? {
    tasks.filter(\.enabled).compactMap(\.nextRunAt).min()
  }

  func runs(for taskId: UUID) -> [ScheduledTaskRun] {
    runs
      .filter { $0.taskId == taskId }
      .sorted { $0.startedAt > $1.startedAt }
  }

  func latestRun(for taskId: UUID) -> ScheduledTaskRun? {
    runs(for: taskId).first
  }

  // MARK: - Lifecycle

  func startScheduler(with store: ChatStore) {
    boundStore = store
    if schedulerLoopTask != nil {
      reconcile()
      return
    }
    recomputeNextRuns(reference: Date())
    updateSchedulerState()
    schedulerLoopTask = Task { @MainActor [weak self] in
      while !Task.isCancelled {
        guard let self else { break }
        self.lastHeartbeatAt = Date()
        self.checkDueTasks()
        self.updateSchedulerState()
        try? await Task.sleep(nanoseconds: 15_000_000_000)
      }
    }
  }

  func stopScheduler() {
    schedulerLoopTask?.cancel()
    schedulerLoopTask = nil
    schedulerState = .stopped
  }

  func reconcile() {
    recomputeNextRuns(reference: Date())
    lastHeartbeatAt = Date()
    updateSchedulerState()
    save()
  }

  // MARK: - CRUD

  @discardableResult
  func createTask(
    name: String,
    description: String = "",
    enabled: Bool = true,
    cronExpr: String,
    timezone: String = TimeZone.current.identifier,
    agentId: String? = nil,
    pinnedModel: ChatModel? = nil,
    workspacePath: String? = nil,
    taskPrompt: String,
    sessionMode: ScheduledTask.SessionMode = .newSession,
    reuseSessionId: String? = nil,
    notifyOnCompletion: Bool = true,
    notifyOnFailure: Bool = true
  ) throws -> ScheduledTask {
    let parsed = try CronExpression(cronExpr)
    let now = Date()
    let tz = TimeZone(identifier: timezone) ?? .current
    let next = enabled ? parsed.nextRun(after: now, in: tz) : nil
    let task = ScheduledTask(
      id: UUID(),
      name: name.trimmingCharacters(in: .whitespacesAndNewlines),
      description: description.trimmingCharacters(in: .whitespacesAndNewlines),
      enabled: enabled,
      cronExpr: parsed.raw,
      timezone: tz.identifier,
      agentId: agentId,
      pinnedModel: pinnedModel,
      workspacePath: workspacePath,
      taskPrompt: taskPrompt.trimmingCharacters(in: .whitespacesAndNewlines),
      sessionMode: sessionMode,
      reuseSessionId: sessionMode == .reuseSession ? reuseSessionId : nil,
      notifyOnCompletion: notifyOnCompletion,
      notifyOnFailure: notifyOnFailure,
      createdAt: now,
      updatedAt: now,
      lastRunAt: nil,
      nextRunAt: next
    )
    tasks.insert(task, at: 0)
    updateSchedulerState()
    save()
    return task
  }

  func updateTask(_ updated: ScheduledTask) throws {
    let parsed = try CronExpression(updated.cronExpr)
    guard let idx = tasks.firstIndex(where: { $0.id == updated.id }) else { return }
    var copy = updated
    copy.name = updated.name.trimmingCharacters(in: .whitespacesAndNewlines)
    copy.description = updated.description.trimmingCharacters(in: .whitespacesAndNewlines)
    copy.taskPrompt = updated.taskPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
    copy.cronExpr = parsed.raw
    copy.updatedAt = Date()
    if copy.sessionMode == .newSession { copy.reuseSessionId = nil }
    copy.nextRunAt = copy.enabled ? parsed.nextRun(after: Date(), in: copy.resolvedTimeZone) : nil
    tasks[idx] = copy
    updateSchedulerState()
    save()
  }

  func setEnabled(_ taskId: UUID, enabled: Bool) {
    guard let idx = tasks.firstIndex(where: { $0.id == taskId }) else { return }
    tasks[idx].enabled = enabled
    tasks[idx].updatedAt = Date()
    if enabled, let parsed = try? CronExpression(tasks[idx].cronExpr) {
      tasks[idx].nextRunAt = parsed.nextRun(after: Date(), in: tasks[idx].resolvedTimeZone)
    } else {
      tasks[idx].nextRunAt = nil
    }
    updateSchedulerState()
    save()
  }

  func deleteTask(_ taskId: UUID) {
    tasks.removeAll { $0.id == taskId }
    runs.removeAll { $0.taskId == taskId }
    updateSchedulerState()
    save()
  }

  // MARK: - Execution

  func runNow(_ taskId: UUID, store: ChatStore? = nil) {
    guard let chatStore = store ?? boundStore else { return }
    guard let task = tasks.first(where: { $0.id == taskId }) else { return }
    triggerExecution(task, reason: .manual, store: chatStore)
  }

  private func checkDueTasks() {
    guard let store = boundStore, store.ready else { return }
    let now = Date()
    for idx in tasks.indices {
      guard tasks[idx].enabled, let next = tasks[idx].nextRunAt, next <= now else { continue }
      let task = tasks[idx]
      // Advance nextRunAt immediately before launching so misfires never double-fire.
      if let parsed = try? CronExpression(task.cronExpr) {
        tasks[idx].nextRunAt = parsed.nextRun(after: now, in: task.resolvedTimeZone)
      } else {
        tasks[idx].nextRunAt = nil
      }
      save()
      triggerExecution(task, reason: .scheduled, store: store)
    }
  }

  private func triggerExecution(_ task: ScheduledTask, reason: ScheduledTaskRun.Reason, store: ChatStore) {
    guard !runningTaskIDs.contains(task.id) else { return }
    guard store.ready else {
      recordImmediateFailure(
        task: task,
        reason: reason,
        message: AppPreferences.localized("DeepChat host is offline.", zh: "DeepChat 本地宿主未连接。")
      )
      return
    }
    let prompt = task.taskPrompt.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !prompt.isEmpty else {
      recordImmediateFailure(
        task: task,
        reason: reason,
        message: AppPreferences.localized("Task prompt is empty.", zh: "任务内容为空。")
      )
      return
    }

    let resolvedModel = resolveModel(for: task, in: store)
    guard let resolvedModel else {
      recordImmediateFailure(
        task: task,
        reason: reason,
        message: AppPreferences.localized("No enabled model provider available.", zh: "没有可用的已启用模型。")
      )
      return
    }

    let runID = UUID()
    let startedAt = Date()
    let initialRun = ScheduledTaskRun(
      id: runID,
      taskId: task.id,
      sessionId: task.sessionMode == .reuseSession ? task.reuseSessionId : nil,
      reason: reason,
      status: .running,
      startedAt: startedAt,
      completedAt: nil,
      outputPreview: nil,
      error: nil
    )
    runningTaskIDs.insert(task.id)
    if let idx = tasks.firstIndex(where: { $0.id == task.id }) {
      tasks[idx].lastRunAt = startedAt
    }
    runs.insert(initialRun, at: 0)
    trimRuns()
    save()

    Task { @MainActor [weak self] in
      guard let self else { return }
      defer { self.runningTaskIDs.remove(task.id) }

      do {
        let session = try await self.prepareSession(for: task, model: resolvedModel, store: store)
        self.updateRun(runID) { $0.sessionId = session.id }
        if task.sessionMode == .reuseSession, let idx = self.tasks.firstIndex(where: { $0.id == task.id }) {
          self.tasks[idx].reuseSessionId = session.id
          self.save()
        }

        // Submit the scheduled prompt to the real host engine.
        try await store.host.withClient { client, _ in
          try client.submit(
            sessionId: session.id,
            text: prompt,
            generation: session.generation
          )
        }

        try? await store.refreshSessions()

        // Poll gently until the agent finishes generating (max 15 minutes).
        let deadline = Date().addingTimeInterval(15 * 60)
        var finalPreview: String?
        var finalFailure: String?
        while Date() < deadline {
          try await Task.sleep(nanoseconds: 1_500_000_000)
          let history = try await store.host.withClient { client, _ in
            try client.history(sessionId: session.id, after: 0, generation: session.generation)
          }
          if let lastAssistant = history.messages.last(where: { $0.role == "assistant" }) {
            let trimmed = lastAssistant.text.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
              finalPreview = trimmed.count > 320 ? String(trimmed.prefix(320)) + "…" : trimmed
            }
          }
          if !history.isRunning {
            finalFailure = history.failure
            break
          }
        }

        try? await store.refreshSessions()

        if let finalFailure, !finalFailure.isEmpty {
          self.updateRun(runID) {
            $0.status = .failed
            $0.completedAt = Date()
            $0.outputPreview = finalPreview
            $0.error = finalFailure
          }
          if task.notifyOnFailure {
            DesktopNotificationCenter.shared.notifyIfInactive(
              title: AppPreferences.localized("Scheduled task failed: \(task.name)", zh: "定时任务失败：\(task.name)"),
              body: finalFailure,
              sessionID: session.id
            )
          }
          NotificationHookStore.shared.dispatch(event: .turnFailed, title: task.name, sessionId: session.id, status: "failed")
        } else {
          self.updateRun(runID) {
            $0.status = .completed
            $0.completedAt = Date()
            $0.outputPreview = finalPreview
          }
          if task.notifyOnCompletion {
            DesktopNotificationCenter.shared.notifyIfInactive(
              title: AppPreferences.localized("Scheduled task completed: \(task.name)", zh: "定时任务已完成：\(task.name)"),
              body: finalPreview ?? AppPreferences.localized("View output in conversation.", zh: "点击查看对话输出。"),
              sessionID: session.id
            )
          }
          NotificationHookStore.shared.dispatch(event: .scheduledCompleted, title: task.name, sessionId: session.id, status: "completed")
        }
      } catch {
        let message = ChatStore.describe(error)
        self.updateRun(runID) {
          $0.status = .failed
          $0.completedAt = Date()
          $0.error = message
        }
        if task.notifyOnFailure {
          DesktopNotificationCenter.shared.notifyIfInactive(
            title: AppPreferences.localized("Scheduled task failed: \(task.name)", zh: "定时任务失败：\(task.name)"),
            body: message,
            sessionID: ""
          )
        }
      }
    }
  }

  private func resolveModel(for task: ScheduledTask, in store: ChatStore) -> ChatModel? {
    if let pinned = task.pinnedModel,
      store.providers.contains(where: { $0.id == pinned.providerId && $0.modelId == pinned.modelId })
    {
      return pinned
    }
    if let agentId = task.agentId,
      let agent = store.agents.first(where: { $0.id == agentId }),
      let agentModel = agent.defaultModel,
      store.providers.contains(where: { $0.id == agentModel.providerId && $0.modelId == agentModel.modelId })
    {
      return agentModel
    }
    if let defaultAgent = store.agents.first(where: \.isDefault),
      let defaultModel = defaultAgent.defaultModel,
      store.providers.contains(where: { $0.id == defaultModel.providerId && $0.modelId == defaultModel.modelId })
    {
      return defaultModel
    }
    return store.providers.first.map { ChatModel(providerId: $0.id, modelId: $0.modelId) }
  }

  private func prepareSession(
    for task: ScheduledTask,
    model: ChatModel,
    store: ChatStore
  ) async throws -> ChatSession {
    if task.sessionMode == .reuseSession,
      let existingID = task.reuseSessionId,
      let existing = store.sessions.first(where: { $0.id == existingID && !$0.isArchived })
    {
      return existing
    }

    let preferredWorkspace = task.workspacePath
    let agentID = task.agentId ?? store.agents.first(where: \.isDefault)?.id
    let titlePrefix = AppPreferences.localized("[Scheduled]", zh: "[定时]")
    let targetTitle = "\(titlePrefix) \(task.name)"

    return try await store.host.withClient { client, defaultWorkspace in
      let cwd = (preferredWorkspace?.isEmpty == false ? preferredWorkspace! : defaultWorkspace)
      let created = try client.createSession(
        cwd: cwd,
        model: model,
        agentId: agentID,
        allowsQuestions: false,
        workspaceListing: nil
      )
      return (try? client.renameSession(sessionId: created.id, title: targetTitle, generation: created.generation)) ?? created
    }
  }

  private func recordImmediateFailure(task: ScheduledTask, reason: ScheduledTaskRun.Reason, message: String) {
    let now = Date()
    let run = ScheduledTaskRun(
      id: UUID(),
      taskId: task.id,
      sessionId: nil,
      reason: reason,
      status: .failed,
      startedAt: now,
      completedAt: now,
      outputPreview: nil,
      error: message
    )
    runs.insert(run, at: 0)
    trimRuns()
    save()
  }

  private func updateRun(_ id: UUID, mutate: (inout ScheduledTaskRun) -> Void) {
    guard let idx = runs.firstIndex(where: { $0.id == id }) else { return }
    mutate(&runs[idx])
    save()
  }

  private func trimRuns() {
    if runs.count > 200 {
      runs = Array(runs.prefix(200))
    }
  }

  private func recomputeNextRuns(reference: Date) {
    for idx in tasks.indices {
      guard tasks[idx].enabled else {
        tasks[idx].nextRunAt = nil
        continue
      }
      if let parsed = try? CronExpression(tasks[idx].cronExpr) {
        tasks[idx].nextRunAt = parsed.nextRun(after: reference, in: tasks[idx].resolvedTimeZone)
      } else {
        tasks[idx].nextRunAt = nil
      }
    }
  }

  private func updateSchedulerState() {
    guard schedulerLoopTask != nil else {
      schedulerState = .stopped
      return
    }
    schedulerState = enabledTaskCount > 0 ? .running : .idle
  }

  // MARK: - Persistence

  private func storageURL() throws -> URL {
    let root = try customProfile ?? LocalHost.profileURL()
    return root.appendingPathComponent("scheduled-tasks.json")
  }

  private func load() {
    do {
      let url = try storageURL()
      guard FileManager.default.fileExists(atPath: url.path) else { return }
      let data = try Data(contentsOf: url)
      let decoder = JSONDecoder()
      decoder.dateDecodingStrategy = .iso8601
      let payload = try decoder.decode(DiskPayload.self, from: data)
      tasks = payload.tasks
      // Any run left in .running from a previous crash becomes .cancelled on restart.
      runs = payload.runs.map { run in
        guard run.status == .running else { return run }
        var copy = run
        copy.status = .cancelled
        copy.completedAt = copy.completedAt ?? Date()
        return copy
      }
    } catch {
      self.error = error.localizedDescription
    }
  }

  private func save() {
    do {
      let url = try storageURL()
      try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
      let encoder = JSONEncoder()
      encoder.dateEncodingStrategy = .iso8601
      encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
      let data = try encoder.encode(DiskPayload(tasks: tasks, runs: runs))
      try data.write(to: url, options: [.atomic])
      try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
      error = nil
    } catch {
      self.error = error.localizedDescription
    }
  }
}
