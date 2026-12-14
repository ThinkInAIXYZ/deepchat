import Foundation
import Testing

@testable import DeepChatMacApp

@Test func cronExpressionParsesValidAndRejectsInvalidExpressions() throws {
  let everyFive = try CronExpression("*/5 * * * *")
  #expect(everyFive.minutes.count == 12)
  #expect(everyFive.minutes.contains(0) && everyFive.minutes.contains(55))

  let sundaySeven = try CronExpression("30 8 * * 7")
  #expect(sundaySeven.daysOfWeek == [0])
  #expect(sundaySeven.hours == [8])
  #expect(sundaySeven.minutes == [30])

  let weekdays = try CronExpression("0 9 * * 1-5")
  #expect(weekdays.daysOfWeek == [1, 2, 3, 4, 5])

  #expect(throws: CronExpression.ParseError.invalidFieldCount) { try CronExpression("0 9 * *") }
  #expect(throws: CronExpression.ParseError.outOfRange("60")) { try CronExpression("60 9 * * *") }
  #expect(throws: CronExpression.ParseError.invalidField("*/0")) { try CronExpression("*/0 * * * *") }
}

@Test func cronExpressionComputesNextRunsAcrossWeekdaysAndTimezones() throws {
  let utc = TimeZone(secondsFromGMT: 0)!
  var cal = Calendar(identifier: .gregorian)
  cal.timeZone = utc

  // Friday 2026-12-11 09:00:00 UTC -> next weekday 09:00 must be Monday 2026-12-14 09:00:00 UTC
  let fridayNine = try #require(cal.date(from: DateComponents(year: 2026, month: 12, day: 11, hour: 9, minute: 0, second: 0)))
  let weekdays = try CronExpression("0 9 * * 1-5")
  let next = try #require(weekdays.nextRun(after: fridayNine, in: utc))
  let comps = cal.dateComponents([.year, .month, .day, .hour, .minute, .weekday], from: next)
  #expect(comps.year == 2026)
  #expect(comps.month == 12)
  #expect(comps.day == 14)
  #expect(comps.hour == 9)
  #expect(comps.minute == 0)
  #expect(comps.weekday == 2) // Monday

  let every5 = try CronExpression("*/5 * * * *")
  let three = every5.nextRuns(after: fridayNine, count: 3, in: utc)
  #expect(three.count == 3)
  #expect(cal.component(.minute, from: three[0]) == 5)
  #expect(cal.component(.minute, from: three[1]) == 10)
  #expect(cal.component(.minute, from: three[2]) == 15)
}

@Test func cronScheduleDescriptorRoundTripsPresets() {
  let cases: [(String, CronScheduleKind)] = [
    ("*/5 * * * *", .every5Minutes),
    ("15 * * * *", .hourly),
    ("30 9 * * *", .daily),
    ("0 9 * * 1-5", .weekdays),
    ("0 18 * * 5", .weekly),
    ("0 8 15 * *", .monthly),
    ("0 */2 * * *", .custom),
  ]
  for (expr, expectedKind) in cases {
    let descriptor = CronScheduleDescriptor.from(cronExpr: expr)
    #expect(descriptor.kind == expectedKind)
    #expect(descriptor.builtCronExpr == expr)
  }
}

@Test @MainActor func scheduledTaskStorePersistsCreateToggleUpdateAndDelete() throws {
  let tempDir = FileManager.default.temporaryDirectory
    .appendingPathComponent("dc-cron-test-\(UUID().uuidString)", isDirectory: true)
  try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
  defer { try? FileManager.default.removeItem(at: tempDir) }

  let store1 = ScheduledTaskStore(profile: tempDir)
  #expect(store1.tasks.isEmpty)

  let created = try store1.createTask(
    name: "Daily Digest",
    description: "Morning news",
    enabled: true,
    cronExpr: "0 9 * * *",
    timezone: "Asia/Shanghai",
    taskPrompt: "Summarize today's news.",
    sessionMode: .reuseSession
  )
  #expect(created.nextRunAt != nil)
  #expect(store1.enabledTaskCount == 1)

  store1.setEnabled(created.id, enabled: false)
  #expect(store1.enabledTaskCount == 0)
  #expect(store1.tasks.first?.nextRunAt == nil)

  var edited = try #require(store1.tasks.first)
  edited.name = "Weekday Digest"
  edited.cronExpr = "0 9 * * 1-5"
  edited.enabled = true
  try store1.updateTask(edited)

  // Reload from disk in a fresh store instance
  let store2 = ScheduledTaskStore(profile: tempDir)
  #expect(store2.tasks.count == 1)
  let reloaded = try #require(store2.tasks.first)
  #expect(reloaded.name == "Weekday Digest")
  #expect(reloaded.cronExpr == "0 9 * * 1-5")
  #expect(reloaded.enabled == true)
  #expect(reloaded.nextRunAt != nil)

  store2.deleteTask(reloaded.id)
  let store3 = ScheduledTaskStore(profile: tempDir)
  #expect(store3.tasks.isEmpty)
}
