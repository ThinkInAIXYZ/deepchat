import AppKit
import DeepChatDesign
import Foundation
import ServiceManagement
import SwiftUI

public enum AppAppearanceMode: String, CaseIterable, Identifiable, Sendable {
  case system
  case light
  case dark

  public var id: String { rawValue }

  public var colorScheme: ColorScheme? {
    switch self {
    case .system: return nil
    case .light: return .light
    case .dark: return .dark
    }
  }
}

public enum AppLanguageMode: String, CaseIterable, Identifiable, Sendable {
  case system
  case zhHans = "zh-Hans"
  case en = "en"

  public var id: String { rawValue }

  public var isChinese: Bool {
    switch self {
    case .zhHans: return true
    case .en: return false
    case .system:
      return Locale.preferredLanguages.first?.lowercased().hasPrefix("zh") == true
    }
  }
}

public enum AppProxyMode: String, CaseIterable, Identifiable, Sendable {
  case system
  case none
  case custom

  public var id: String { rawValue }
}

public enum AppCommandShell: String, CaseIterable, Identifiable, Sendable {
  case auto
  case zsh
  case bash
  case fish

  public var id: String { rawValue }
}

@MainActor
final class AppPreferences: ObservableObject {
  static let shared = AppPreferences()

  private enum Key {
    static let appearance = "deepchat.mac.appearance"
    static let fontScale = "deepchat.mac.fontScale"
    static let fontFamily = "deepchat.mac.fontFamily"
    static let codeFontFamily = "deepchat.mac.codeFontFamily"
    static let language = "deepchat.mac.language"
    static let useLiquidGlass = "deepchat.mac.useLiquidGlass"
    static let returnSends = "deepchat.mac.returnSends"
    static let showMenuBarExtra = "deepchat.mac.showMenuBarExtra"
    static let enableNotifications = "deepchat.mac.enableNotifications"
    static let autoScrollEnabled = "deepchat.mac.autoScrollEnabled"
    static let copyWithCotEnabled = "deepchat.mac.copyWithCotEnabled"
    static let traceDebugEnabled = "deepchat.mac.traceDebugEnabled"
    static let loggingEnabled = "deepchat.mac.loggingEnabled"
    static let contentProtectionEnabled = "deepchat.mac.contentProtectionEnabled"
    static let launchAtLoginEnabled = "deepchat.mac.launchAtLoginEnabled"
    static let maxUploadFileSizeMB = "deepchat.mac.maxUploadFileSizeMB"
    static let proxyMode = "deepchat.mac.proxyMode"
    static let customProxyURL = "deepchat.mac.customProxyURL"
    static let commandShell = "deepchat.mac.commandShell"
    static let backupFolderPath = "deepchat.mac.backupFolderPath"
    static let lastBackupTimestamp = "deepchat.mac.lastBackupTimestamp"
  }

  private let defaults: UserDefaults

  @Published var appearance: AppAppearanceMode {
    didSet { defaults.set(appearance.rawValue, forKey: Key.appearance) }
  }

  @Published var fontScale: ChatFontScalePreset {
    didSet { defaults.set(fontScale.rawValue, forKey: Key.fontScale) }
  }

  @Published var fontFamily: String {
    didSet { defaults.set(fontFamily, forKey: Key.fontFamily) }
  }

  @Published var codeFontFamily: String {
    didSet { defaults.set(codeFontFamily, forKey: Key.codeFontFamily) }
  }

  @Published var language: AppLanguageMode {
    didSet { defaults.set(language.rawValue, forKey: Key.language) }
  }

  @Published var useLiquidGlass: Bool {
    didSet { defaults.set(useLiquidGlass, forKey: Key.useLiquidGlass) }
  }

  @Published var returnSends: Bool {
    didSet { defaults.set(returnSends, forKey: Key.returnSends) }
  }

  @Published var showMenuBarExtra: Bool {
    didSet { defaults.set(showMenuBarExtra, forKey: Key.showMenuBarExtra) }
  }

  @Published var enableNotifications: Bool {
    didSet { defaults.set(enableNotifications, forKey: Key.enableNotifications) }
  }

  @Published var autoScrollEnabled: Bool {
    didSet { defaults.set(autoScrollEnabled, forKey: Key.autoScrollEnabled) }
  }

  @Published var copyWithCotEnabled: Bool {
    didSet { defaults.set(copyWithCotEnabled, forKey: Key.copyWithCotEnabled) }
  }

  @Published var traceDebugEnabled: Bool {
    didSet { defaults.set(traceDebugEnabled, forKey: Key.traceDebugEnabled) }
  }

  @Published var loggingEnabled: Bool {
    didSet { defaults.set(loggingEnabled, forKey: Key.loggingEnabled) }
  }

  @Published var contentProtectionEnabled: Bool {
    didSet {
      defaults.set(contentProtectionEnabled, forKey: Key.contentProtectionEnabled)
      applyContentProtectionToAllWindows()
    }
  }

  @Published var launchAtLoginEnabled: Bool {
    didSet {
      defaults.set(launchAtLoginEnabled, forKey: Key.launchAtLoginEnabled)
      syncLaunchAtLogin()
    }
  }

  @Published var launchAtLoginError: String? = nil

  @Published var maxUploadFileSizeMB: Int {
    didSet {
      let clamped = min(max(maxUploadFileSizeMB, 1), 1024)
      if clamped != maxUploadFileSizeMB {
        maxUploadFileSizeMB = clamped
        return
      }
      defaults.set(clamped, forKey: Key.maxUploadFileSizeMB)
    }
  }

  @Published var proxyMode: AppProxyMode {
    didSet { defaults.set(proxyMode.rawValue, forKey: Key.proxyMode) }
  }

  @Published var customProxyURL: String {
    didSet { defaults.set(customProxyURL, forKey: Key.customProxyURL) }
  }

  @Published var commandShell: AppCommandShell {
    didSet { defaults.set(commandShell.rawValue, forKey: Key.commandShell) }
  }

  @Published var backupFolderPath: String {
    didSet { defaults.set(backupFolderPath, forKey: Key.backupFolderPath) }
  }

  @Published var lastBackupTimestamp: Double {
    didSet { defaults.set(lastBackupTimestamp, forKey: Key.lastBackupTimestamp) }
  }

  init(defaults: UserDefaults = .standard) {
    self.defaults = defaults
    self.appearance = defaults.string(forKey: Key.appearance).flatMap(AppAppearanceMode.init(rawValue:)) ?? .system
    self.fontScale = defaults.string(forKey: Key.fontScale).flatMap(ChatFontScalePreset.init(rawValue:)) ?? .standard
    self.fontFamily = defaults.string(forKey: Key.fontFamily) ?? ""
    self.codeFontFamily = defaults.string(forKey: Key.codeFontFamily) ?? ""
    self.language = defaults.string(forKey: Key.language).flatMap(AppLanguageMode.init(rawValue:)) ?? .system
    self.useLiquidGlass = defaults.object(forKey: Key.useLiquidGlass) as? Bool ?? true
    self.returnSends = defaults.object(forKey: Key.returnSends) as? Bool ?? true
    self.showMenuBarExtra = defaults.object(forKey: Key.showMenuBarExtra) as? Bool ?? false
    self.enableNotifications = defaults.object(forKey: Key.enableNotifications) as? Bool ?? true
    self.autoScrollEnabled = defaults.object(forKey: Key.autoScrollEnabled) as? Bool ?? true
    self.copyWithCotEnabled = defaults.object(forKey: Key.copyWithCotEnabled) as? Bool ?? false
    self.traceDebugEnabled = defaults.object(forKey: Key.traceDebugEnabled) as? Bool ?? false
    self.loggingEnabled = defaults.object(forKey: Key.loggingEnabled) as? Bool ?? false
    self.contentProtectionEnabled = defaults.object(forKey: Key.contentProtectionEnabled) as? Bool ?? false
    self.launchAtLoginEnabled = defaults.object(forKey: Key.launchAtLoginEnabled) as? Bool ?? false
    let savedMB = defaults.object(forKey: Key.maxUploadFileSizeMB) as? Int ?? 30
    self.maxUploadFileSizeMB = min(max(savedMB, 1), 1024)
    self.proxyMode = defaults.string(forKey: Key.proxyMode).flatMap(AppProxyMode.init(rawValue:)) ?? .system
    self.customProxyURL = defaults.string(forKey: Key.customProxyURL) ?? ""
    self.commandShell = defaults.string(forKey: Key.commandShell).flatMap(AppCommandShell.init(rawValue:)) ?? .auto
    self.backupFolderPath = defaults.string(forKey: Key.backupFolderPath)
      ?? FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("Documents/DeepChat Backups", isDirectory: true).path
    self.lastBackupTimestamp = defaults.double(forKey: Key.lastBackupTimestamp)
  }

  var isChinese: Bool { language.isChinese }

  func zoomIn() {
    let all = ChatFontScalePreset.allCases
    if let idx = all.firstIndex(of: fontScale), idx + 1 < all.count {
      fontScale = all[idx + 1]
    }
  }

  func zoomOut() {
    let all = ChatFontScalePreset.allCases
    if let idx = all.firstIndex(of: fontScale), idx > 0 {
      fontScale = all[idx - 1]
    }
  }

  func resetZoom() {
    fontScale = .standard
  }

  func resetTypography() {
    fontFamily = ""
    codeFontFamily = ""
    fontScale = .standard
  }

  func resetAllPreferences() {
    appearance = .system
    fontScale = .standard
    fontFamily = ""
    codeFontFamily = ""
    language = .system
    useLiquidGlass = true
    returnSends = true
    showMenuBarExtra = false
    enableNotifications = true
    autoScrollEnabled = true
    copyWithCotEnabled = false
    traceDebugEnabled = false
    loggingEnabled = false
    contentProtectionEnabled = false
    launchAtLoginEnabled = false
    maxUploadFileSizeMB = 30
    proxyMode = .system
    customProxyURL = ""
    commandShell = .auto
  }

  func applyContentProtectionToAllWindows() {
    guard NSApp != nil else { return }
    let sharing: NSWindow.SharingType = contentProtectionEnabled ? .none : .readOnly
    for window in NSApp.windows {
      window.sharingType = sharing
    }
  }

  private func syncLaunchAtLogin() {
    launchAtLoginError = nil
    guard Bundle.main.bundleURL.pathExtension == "app" else { return }
    if #available(macOS 13.0, *) {
      do {
        if launchAtLoginEnabled {
          try SMAppService.mainApp.register()
        } else {
          try SMAppService.mainApp.unregister()
        }
      } catch {
        launchAtLoginError = error.localizedDescription
      }
    }
  }

  nonisolated static func validateProxyURL(_ raw: String) -> Bool {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return true }
    guard let url = URL(string: trimmed),
      let scheme = url.scheme?.lowercased(),
      ["http", "https", "socks5", "socks5h"].contains(scheme),
      let host = url.host,
      !host.isEmpty
    else { return false }
    return true
  }

  nonisolated static func resolvedCommandShellPath(
    preference: AppCommandShell? = nil,
    envShell: String? = ProcessInfo.processInfo.environment["SHELL"]
  ) -> String {
    let chosen: AppCommandShell = preference ?? (
      UserDefaults.standard.string(forKey: Key.commandShell).flatMap(AppCommandShell.init(rawValue:)) ?? .auto
    )
    let candidates: [String]
    switch chosen {
    case .auto:
      candidates = [envShell ?? "/bin/zsh", "/bin/zsh", "/bin/bash", "/bin/sh"]
    case .zsh:
      candidates = ["/opt/homebrew/bin/zsh", "/bin/zsh", "/usr/bin/zsh"]
    case .bash:
      candidates = ["/opt/homebrew/bin/bash", "/usr/local/bin/bash", "/bin/bash"]
    case .fish:
      candidates = ["/opt/homebrew/bin/fish", "/usr/local/bin/fish", "/usr/bin/fish", "/bin/zsh"]
    }
    for path in candidates where FileManager.default.isExecutableFile(atPath: path) {
      return path
    }
    return "/bin/zsh"
  }

  /// Applies saved proxy preference onto child-process environment maps (ACP, MCP, hooks).
  nonisolated static func applyProxyEnvironment(
    to env: inout [String: String],
    defaults: UserDefaults = .standard
  ) {
    let mode = defaults.string(forKey: Key.proxyMode).flatMap(AppProxyMode.init(rawValue:)) ?? .system
    switch mode {
    case .system:
      return
    case .none:
      for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
        env.removeValue(forKey: k)
      }
      env["NO_PROXY"] = "*"
      env["no_proxy"] = "*"
    case .custom:
      let raw = (defaults.string(forKey: Key.customProxyURL) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
      guard !raw.isEmpty, validateProxyURL(raw) else { return }
      if env["NO_PROXY"] == "*" { env.removeValue(forKey: "NO_PROXY") }
      if env["no_proxy"] == "*" { env.removeValue(forKey: "no_proxy") }
      env["HTTP_PROXY"] = raw
      env["HTTPS_PROXY"] = raw
      env["ALL_PROXY"] = raw
      env["http_proxy"] = raw
      env["https_proxy"] = raw
      env["all_proxy"] = raw
    }
  }

  /// Concise bilingual lookup so UI updates instantaneously when switching language in Settings.
  func text(_ en: String, zh: String) -> String {
    isChinese ? zh : en
  }

  /// Thread-safe bilingual lookup for non-MainActor error types & helpers.
  nonisolated static func localized(_ en: String, zh: String) -> String {
    let raw = UserDefaults.standard.string(forKey: Key.language)
    let mode = raw.flatMap(AppLanguageMode.init(rawValue:)) ?? .system
    return mode.isChinese ? zh : en
  }
}

/// Shared router so any button, menu item, or shortcut (`⌘,`) opens the full two-level Settings view in-window,
/// or routes directly to the main-window Plugins Hub (Plugins / Skills / MCP) matching Electron's architecture.
@MainActor
final class SettingsRouter: ObservableObject {
  enum Pane: String, CaseIterable, Identifiable, Hashable {
    case overview
    case general
    case appearance
    case workspaces
    case providers
    case agents
    case acp
    case toolchains
    case notificationsHooks
    case scheduledTasks
    case prompts
    case memory
    case data
    case shortcuts
    case about

    var id: String { rawValue }
  }

  static let shared = SettingsRouter()
  @Published var isPresented: Bool = false
  @Published var selectedPane: Pane = .overview
  @Published var activePluginsHubTab: PluginsHubTab? = nil

  func open(_ pane: Pane = .overview) {
    selectedPane = pane
    isPresented = true
    NSApp.activate(ignoringOtherApps: true)
  }

  func openPluginsHub(_ tab: PluginsHubTab = .plugins) {
    isPresented = false
    activePluginsHubTab = tab
    NSApp.activate(ignoringOtherApps: true)
  }

  func closePluginsHub() {
    activePluginsHubTab = nil
  }

  func close() {
    isPresented = false
  }
}
