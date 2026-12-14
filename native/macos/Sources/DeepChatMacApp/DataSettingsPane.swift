import AppKit
import DeepChatDesign
import Foundation
import SwiftUI

// MARK: - Local Backup & Storage Helpers (Electron DataSettings.vue Parity)

struct LocalBackupEntry: Identifiable, Equatable, Sendable {
  let id: String
  let url: URL
  let fileName: String
  let createdAt: Date
  let sizeBytes: Int64
}

struct LocalStorageSnapshot: Equatable, Sendable {
  let chatDatabaseBytes: Int64
  let acpHistoryBytes: Int64
  let skillsBytes: Int64
  let totalProfileBytes: Int64
}

enum LocalDataMaintenance {
  static func directorySize(_ url: URL) -> Int64 {
    let fm = FileManager.default
    var isDir: ObjCBool = false
    guard fm.fileExists(atPath: url.path, isDirectory: &isDir) else { return 0 }
    if !isDir.boolValue {
      return (try? fm.attributesOfItem(atPath: url.path)[.size] as? Int64) ?? 0
    }
    guard let enumerator = fm.enumerator(
      at: url,
      includingPropertiesForKeys: [.isRegularFileKey, .fileSizeKey],
      options: [.skipsPackageDescendants]
    ) else { return 0 }
    var total: Int64 = 0
    for case let fileURL as URL in enumerator {
      if let values = try? fileURL.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
        values.isRegularFile == true
      {
        total += Int64(values.fileSize ?? 0)
      }
    }
    return total
  }

  static func inspectStorage(profileURL: URL) -> LocalStorageSnapshot {
    let chatDB = directorySize(profileURL.appendingPathComponent("state/dimcode.sqlite"))
      + directorySize(profileURL.appendingPathComponent("state/dimcode.sqlite-wal"))
    let acpDB = directorySize(profileURL.appendingPathComponent("profile/native-acp-history.sqlite"))
    let skills = directorySize(profileURL.appendingPathComponent("skills"))
    let total = directorySize(profileURL)
    return LocalStorageSnapshot(
      chatDatabaseBytes: chatDB,
      acpHistoryBytes: acpDB,
      skillsBytes: skills,
      totalProfileBytes: total
    )
  }

  static func listBackups(in folder: URL) -> [LocalBackupEntry] {
    let fm = FileManager.default
    guard let items = try? fm.contentsOfDirectory(
      at: folder,
      includingPropertiesForKeys: [.contentModificationDateKey, .fileSizeKey, .isRegularFileKey],
      options: [.skipsHiddenFiles]
    ) else { return [] }
    return items.compactMap { url -> LocalBackupEntry? in
      guard url.pathExtension.lowercased() == "zip",
        url.lastPathComponent.hasPrefix("deepchat-native-backup-")
      else { return nil }
      let vals = try? url.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey, .isRegularFileKey])
      guard vals?.isRegularFile == true else { return nil }
      return LocalBackupEntry(
        id: url.lastPathComponent,
        url: url,
        fileName: url.lastPathComponent,
        createdAt: vals?.contentModificationDate ?? Date.distantPast,
        sizeBytes: Int64(vals?.fileSize ?? 0)
      )
    }
    .sorted { $0.createdAt > $1.createdAt }
  }

  /// Creates a safe configuration & library backup zip (excludes credential/lock files).
  static func createConfigBackup(profileURL: URL, destinationFolder: URL) throws -> URL {
    let fm = FileManager.default
    try fm.createDirectory(at: destinationFolder, withIntermediateDirectories: true)

    let stage = fm.temporaryDirectory.appendingPathComponent("dc-backup-\(UUID().uuidString)", isDirectory: true)
    try fm.createDirectory(at: stage, withIntermediateDirectories: true)
    defer { try? fm.removeItem(at: stage) }

    let safeItems = [
      "acp_agents.json",
      "prompts.json",
      "agent-memory.json",
      "notification-hooks.json",
      "scheduled-tasks.json",
      "toolchains.json",
      "workspace-catalog-v1.json",
      "skills",
    ]
    for name in safeItems {
      let src = profileURL.appendingPathComponent(name)
      if fm.fileExists(atPath: src.path) {
        try? fm.copyItem(at: src, to: stage.appendingPathComponent(name))
      }
    }

    let formatter = DateFormatter()
    formatter.dateFormat = "yyyyMMdd-HHmmss"
    let zipName = "deepchat-native-backup-\(formatter.string(from: Date())).zip"
    let outURL = destinationFolder.appendingPathComponent(zipName)

    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
    proc.arguments = ["-c", "-k", "--sequesterRsrc", "--keepParent", stage.path, outURL.path]
    proc.standardOutput = FileHandle.nullDevice
    proc.standardError = FileHandle.nullDevice
    try proc.run()
    proc.waitUntilExit()
    guard proc.terminationStatus == 0 else {
      throw NSError(domain: "DeepChatBackup", code: 1, userInfo: [
        NSLocalizedDescriptionKey: AppPreferences.localized("Could not create backup archive.", zh: "创建备份压缩包失败。"),
      ])
    }
    return outURL
  }

  static func formatBytes(_ bytes: Int64) -> String {
    ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
  }
}

// MARK: - Data & Privacy Settings Pane

struct DataSettingsPane: View {
  @ObservedObject var store: ChatStore
  @ObservedObject var prefs: AppPreferences

  @State private var storage: LocalStorageSnapshot?
  @State private var backups: [LocalBackupEntry] = []
  @State private var backingUp = false
  @State private var backupFeedback: String?
  @State private var backupError: String?

  @State private var importingElectron = false
  @State private var importSummary: String?
  @State private var importError: String?

  @State private var showsTranscriptsSheet = false
  @State private var confirmsResetPrefs = false

  private var defaultElectronDir: URL {
    FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent("Library/Application Support/DeepChat", isDirectory: true)
  }

  private var hasElectronProfile: Bool {
    FileManager.default.fileExists(atPath: defaultElectronDir.appendingPathComponent("app_db/agent.db").path)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        SettingsPageHeader(
          title: prefs.text("Data & Privacy", zh: "数据与隐私"),
          subtitle: prefs.text(
            "Back up local settings, import Electron DeepChat data, browse read-only transcripts, and inspect local storage.",
            zh: "备份本地配置与提示词/技能库、从 Electron 版只读导入数据、管理只读历史记录并查看磁盘占用。"
          )
        )

        backupSection
        electronImportSection
        readOnlyTranscriptsSection
        storageDiagnosticsSection
      }
      .padding(24)
    }
    .task { await reloadAll() }
    .sheet(isPresented: $showsTranscriptsSheet) {
      ImportedTranscriptsSheet(profile: Result { try LocalHost.profileURL() })
    }
    .confirmationDialog(
      prefs.text("Reset App Preferences?", zh: "重置所有界面与偏好设置？"),
      isPresented: $confirmsResetPrefs
    ) {
      Button(prefs.text("Reset Preferences", zh: "确认重置"), role: .destructive) {
        prefs.resetAllPreferences()
      }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: {
      Text(verbatim: prefs.text(
        "Resets theme, fonts, proxy, shell, and display toggles to defaults. Your chats, providers, skills, and workspaces are untouched.",
        zh: "仅将外观、字体、代理、Shell 与交互开关恢复默认值，不会删除任何对话、服务商、技能或工作区数据。"
      ))
    }
  }

  private var backupSection: some View {
    let folderURL = URL(fileURLWithPath: prefs.backupFolderPath, isDirectory: true)
    return DCSectionCard(prefs.text("Local Config & Library Backup", zh: "本地配置与资源备份")) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("Backup Folder", zh: "备份目录"))
              .font(.system(size: 13, weight: .medium))
            Text(verbatim: (prefs.backupFolderPath as NSString).abbreviatingWithTildeInPath)
              .font(.system(size: 11.5, design: .monospaced))
              .foregroundStyle(ChatPalette.secondaryText)
              .lineLimit(1)
              .truncationMode(.middle)
          }
          Spacer()
          DCOutlineButton(title: prefs.text("Choose…", zh: "选择目录…"), icon: "folder") {
            chooseBackupFolder()
          }
          DCOutlineButton(title: prefs.text("Open", zh: "打开"), icon: "arrow.up.forward.square") {
            try? FileManager.default.createDirectory(at: folderURL, withIntermediateDirectories: true)
            NSWorkspace.shared.open(folderURL)
          }
        }

        Divider().opacity(0.45)

        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("Last Backup", zh: "上次备份时间"))
              .font(.system(size: 13, weight: .medium))
            Text(verbatim: prefs.lastBackupTimestamp > 0
              ? Date(timeIntervalSince1970: prefs.lastBackupTimestamp).formatted(date: .abbreviated, time: .shortened)
              : prefs.text("Never backed up", zh: "从未备份"))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          DCPrimaryButton(
            title: backingUp ? prefs.text("Backing Up…", zh: "正在备份…") : prefs.text("Backup Now", zh: "立即备份"),
            icon: "externaldrive.badge.plus",
            loading: backingUp
          ) {
            runBackup()
          }
        }

        if let backupFeedback {
          Label(backupFeedback, systemImage: "checkmark.circle.fill")
            .font(.caption)
            .foregroundStyle(ChatPalette.success)
        }
        if let backupError {
          Label(backupError, systemImage: "exclamationmark.triangle.fill")
            .font(.caption)
            .foregroundStyle(ChatPalette.danger)
        }

        if !backups.isEmpty {
          Divider().opacity(0.45)
          VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: prefs.text("Recent Backups (\(backups.count))", zh: "近期备份（\(backups.count)）"))
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(ChatPalette.tertiaryText)
            ForEach(backups.prefix(5)) { entry in
              HStack(spacing: 8) {
                Image(systemName: "doc.zipper")
                  .font(.system(size: 12))
                  .foregroundStyle(ChatPalette.secondaryText)
                Text(verbatim: entry.fileName)
                  .font(.system(size: 11.5, design: .monospaced))
                  .lineLimit(1)
                Spacer()
                Text(verbatim: LocalDataMaintenance.formatBytes(entry.sizeBytes))
                  .font(.system(size: 11).monospacedDigit())
                  .foregroundStyle(ChatPalette.tertiaryText)
                Button(prefs.text("Reveal", zh: "定位")) {
                  NSWorkspace.shared.activateFileViewerSelecting([entry.url])
                }
                .controlSize(.mini)
              }
            }
          }
        }
      }
    }
  }

  private var electronImportSection: some View {
    DCSectionCard(prefs.text("Import From Electron DeepChat", zh: "从本地 Electron 版 DeepChat 导入")) {
      VStack(alignment: .leading, spacing: 10) {
        Text(verbatim: prefs.text(
          "Read-only import of providers, models, MCP servers, agents, recent chats, workspaces, and skills. Never modifies Electron’s original files.",
          zh: "以只读方式导入 Electron 版服务商、模型、MCP、智能体、历史对话、工作区与技能，绝不修改原版数据。"
        ))
        .font(.system(size: 12))
        .foregroundStyle(ChatPalette.secondaryText)

        HStack(spacing: 8) {
          if hasElectronProfile {
            DCPrimaryButton(
              title: importingElectron
                ? prefs.text("Importing…", zh: "导入中…")
                : prefs.text("Import Local DeepChat Data", zh: "一键导入本机数据"),
              icon: "tray.and.arrow.down.fill",
              loading: importingElectron,
              disabled: !store.ready || importingElectron
            ) {
              Task { await importFromElectron(folder: defaultElectronDir) }
            }
          }
          DCOutlineButton(
            title: prefs.text("Choose Folder…", zh: "选择数据目录…"),
            icon: "folder",
            disabled: !store.ready || importingElectron
          ) {
            let panel = NSOpenPanel()
            panel.canChooseFiles = false
            panel.canChooseDirectories = true
            guard panel.runModal() == .OK, let folder = panel.url else { return }
            Task { await importFromElectron(folder: folder) }
          }
        }

        if let importSummary {
          Label(importSummary, systemImage: "checkmark.circle.fill")
            .font(.caption)
            .foregroundStyle(ChatPalette.success)
        }
        if let importError {
          Label(importError, systemImage: "exclamationmark.triangle.fill")
            .font(.caption)
            .foregroundStyle(ChatPalette.danger)
        }
      }
    }
  }

  private var readOnlyTranscriptsSection: some View {
    DCSectionCard(prefs.text("Read-Only Imported Transcripts", zh: "只读历史记录库")) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: prefs.text("Markdown / HTML Transcript Archive", zh: "本地只读导出档案"))
            .font(.system(size: 13, weight: .medium))
          Text(verbatim: prefs.text(
            "Keep exported Markdown or HTML chat transcripts for local reference without mixing them into active history.",
            zh: "保存并查阅外部导出的 Markdown / HTML 对话记录，不会混入当前活跃对话或发送给模型。"
          ))
          .font(.caption)
          .foregroundStyle(ChatPalette.secondaryText)
        }
        Spacer()
        DCOutlineButton(title: prefs.text("Open Library…", zh: "打开记录库…"), icon: "doc.text.magnifyingglass") {
          showsTranscriptsSheet = true
        }
      }
    }
  }

  private var storageDiagnosticsSection: some View {
    DCSectionCard(prefs.text("Local Storage & Maintenance", zh: "本地存储与维护")) {
      VStack(alignment: .leading, spacing: 10) {
        if let storage {
          storageRow(prefs.text("Chat & Engine Database (dimcode.sqlite)", zh: "对话与引擎数据库 (dimcode.sqlite)"), bytes: storage.chatDatabaseBytes)
          Divider().opacity(0.45)
          storageRow(prefs.text("Local ACP History (native-acp-history.sqlite)", zh: "本地 ACP 历史 (native-acp-history.sqlite)"), bytes: storage.acpHistoryBytes)
          Divider().opacity(0.45)
          storageRow(prefs.text("Skills Library", zh: "技能库目录"), bytes: storage.skillsBytes)
          Divider().opacity(0.45)
          storageRow(prefs.text("Total Native Profile Size", zh: "原生配置目录总计"), bytes: storage.totalProfileBytes, bold: true)
        } else {
          ProgressView().controlSize(.small)
        }

        Divider().opacity(0.45)

        HStack(spacing: 8) {
          DCOutlineButton(title: prefs.text("Reveal Data Folder", zh: "打开数据目录"), icon: "folder") {
            if let url = try? LocalHost.profileURL() {
              NSWorkspace.shared.activateFileViewerSelecting([url])
            }
          }
          DCOutlineButton(title: prefs.text("Open Logs Folder", zh: "打开日志目录"), icon: "doc.text") {
            let logsDir = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs", isDirectory: true)
            NSWorkspace.shared.open(logsDir)
          }
          Spacer()
          Button(prefs.text("Reset Preferences…", zh: "重置偏好设置…"), role: .destructive) {
            confirmsResetPrefs = true
          }
          .controlSize(.small)
        }
      }
    }
  }

  private func storageRow(_ label: String, bytes: Int64, bold: Bool = false) -> some View {
    HStack {
      Text(verbatim: label)
        .font(.system(size: 12.5, weight: bold ? .semibold : .regular))
        .foregroundStyle(bold ? ChatPalette.text : ChatPalette.secondaryText)
      Spacer()
      Text(verbatim: LocalDataMaintenance.formatBytes(bytes))
        .font(.system(size: 12.5, weight: bold ? .semibold : .medium).monospacedDigit())
        .foregroundStyle(ChatPalette.text)
    }
  }

  private func chooseBackupFolder() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Choose Backup Folder", zh: "选择备份目录")
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.canCreateDirectories = true
    guard panel.runModal() == .OK, let url = panel.url else { return }
    prefs.backupFolderPath = url.path
    backups = LocalDataMaintenance.listBackups(in: url)
  }

  private func runBackup() {
    guard !backingUp else { return }
    backingUp = true
    backupFeedback = nil
    backupError = nil
    let dest = URL(fileURLWithPath: prefs.backupFolderPath, isDirectory: true)
    Task {
      defer { backingUp = false }
      do {
        let profile = try LocalHost.profileURL()
        let zipURL = try await Task.detached(priority: .userInitiated) {
          try LocalDataMaintenance.createConfigBackup(profileURL: profile, destinationFolder: dest)
        }.value
        prefs.lastBackupTimestamp = Date().timeIntervalSince1970
        backups = LocalDataMaintenance.listBackups(in: dest)
        backupFeedback = prefs.text("Saved \(zipURL.lastPathComponent)", zh: "已保存备份：\(zipURL.lastPathComponent)")
      } catch {
        backupError = error.localizedDescription
      }
    }
  }

  private func importFromElectron(folder: URL) async {
    importingElectron = true
    importSummary = nil
    importError = nil
    defer { importingElectron = false }
    do {
      let summary = try await store.importElectronData(sourceDir: folder)
      let r = summary.report
      importSummary = prefs.text(
        "Imported \(r.providersImported) providers, \(r.modelsImported) models, \(r.agentsImported) agents, \(r.sessionsImported) chats, \(summary.workspacesRegistered) workspaces, and \(summary.skillsImported) skills.",
        zh: "已导入 \(r.providersImported) 个服务商、\(r.modelsImported) 个模型、\(r.agentsImported) 个智能体、\(r.sessionsImported) 个对话、\(summary.workspacesRegistered) 个工作区与 \(summary.skillsImported) 个技能。"
      )
      await reloadAll()
    } catch {
      importError = ChatStore.describe(error)
    }
  }

  private func reloadAll() async {
    let backupDir = URL(fileURLWithPath: prefs.backupFolderPath, isDirectory: true)
    let profileURL = try? LocalHost.profileURL()
    let (snap, foundBackups) = await Task.detached(priority: .utility) {
      let s = profileURL.map(LocalDataMaintenance.inspectStorage(profileURL:))
      let b = LocalDataMaintenance.listBackups(in: backupDir)
      return (s, b)
    }.value
    storage = snap
    backups = foundBackups
  }
}
