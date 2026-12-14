import AppKit
import CryptoKit
import DeepChatDesign
import Foundation
import SwiftUI

// MARK: - ACP Registry & Configuration Models (Electron src/shared/types/acp.ts Parity)

struct ACPRegistryManifest: Codable, Equatable, Sendable {
  let version: String
  let agents: [ACPRegistryEntry]
}

struct ACPRegistryEntry: Codable, Equatable, Identifiable, Sendable {
  let id: String
  let name: String
  let version: String
  let description: String?
  let repository: String?
  let website: String?
  let authors: [String]?
  let license: String?
  let icon: String?
  let distribution: ACPRegistryDistribution
}

struct ACPRegistryDistribution: Codable, Equatable, Sendable {
  let binary: [String: ACPRegistryBinaryTarget]?
  let npx: ACPRegistryPackageTarget?
  let uvx: ACPRegistryPackageTarget?
}

struct ACPRegistryBinaryTarget: Codable, Equatable, Sendable {
  let archive: String
  let cmd: String
  let sha256: String?
  let args: [String]?
  let env: [String: String]?
}

struct ACPRegistryPackageTarget: Codable, Equatable, Sendable {
  let package: String
  let args: [String]?
  let env: [String: String]?
}

enum ACPDistributionType: String, Codable, Equatable, Sendable {
  case binary
  case npx
  case uvx
  case manual
}

enum ACPInstallStatus: String, Codable, Equatable, Sendable {
  case notInstalled = "not_installed"
  case installing
  case installed
  case error
}

struct ACPAgentInstallState: Codable, Equatable, Sendable {
  var status: ACPInstallStatus
  var distributionType: ACPDistributionType?
  var version: String?
  var installedAt: Double?
  var lastCheckedAt: Double?
  var installDir: String?
  var error: String?
}

struct ACPRegistryAgentState: Codable, Equatable, Sendable {
  var agentId: String
  var enabled: Bool
  var envOverride: [String: String]?
  var updatedAt: Double
}

struct ACPManualAgent: Codable, Equatable, Identifiable, Sendable {
  var id: String
  var name: String
  var command: String
  var args: [String]?
  var env: [String: String]?
  var enabled: Bool
  var description: String?
  var icon: String?
}

struct ACPPersistedStore: Codable, Equatable, Sendable {
  var enabled: Bool
  var version: String?
  var registryStates: [String: ACPRegistryAgentState]
  var installStates: [String: ACPAgentInstallState]
  var manualAgents: [ACPManualAgent]
  var sharedMcpSelections: [String]?

  init(
    enabled: Bool = true,
    version: String? = "2",
    registryStates: [String: ACPRegistryAgentState] = [:],
    installStates: [String: ACPAgentInstallState] = [:],
    manualAgents: [ACPManualAgent] = [],
    sharedMcpSelections: [String]? = nil
  ) {
    self.enabled = enabled
    self.version = version
    self.registryStates = registryStates
    self.installStates = installStates
    self.manualAgents = manualAgents
    self.sharedMcpSelections = sharedMcpSelections
  }

  init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    enabled = (try? c.decode(Bool.self, forKey: .enabled)) ?? false
    version = try? c.decode(String.self, forKey: .version)
    registryStates = (try? c.decode([String: ACPRegistryAgentState].self, forKey: .registryStates)) ?? [:]
    installStates = (try? c.decode([String: ACPAgentInstallState].self, forKey: .installStates)) ?? [:]
    manualAgents = (try? c.decode([ACPManualAgent].self, forKey: .manualAgents)) ?? []
    sharedMcpSelections = try? c.decode([String].self, forKey: .sharedMcpSelections)
  }
}

/// Resolved execution spec for starting or probing any Registry or Manual ACP agent.
struct ACPLaunchSpec: Equatable, Sendable {
  let agentId: String
  let stableUUID: UUID
  let name: String
  let iconAgentId: String?
  let distributionType: ACPDistributionType
  let command: String
  let args: [String]
  let env: [String: String]
  let cwd: String
}

/// Lightweight summary of an enabled ACP agent selectable in New Chat & Sidebar.
struct ACPSelectableAgent: Equatable, Identifiable, Sendable {
  let id: UUID
  let rawAgentId: String
  let name: String
  let iconAgentId: String?
  let subtitle: String
  let isRegistry: Bool
  let legacyExecutable: SelectedACPExecutable?

  var key: String { "acp-agent:" + id.uuidString.lowercased() }
}

enum ACPCheckProbeResult: Equatable, Sendable {
  case ready(agentName: String?, agentVersion: String?)
  case timedOut
  case cancelled
  case failed(String)
}

// MARK: - Official ACP Agent Icon Loader (47 Transparent Monochrome PNGs)

enum ACPAgentIconStore {
  private static var cache: [String: NSImage] = [:]

  static func icon(for agentId: String) -> NSImage? {
    let key = agentId.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    guard !key.isEmpty else { return nil }
    if let cached = cache[key] { return cached }
    let bundles: [Bundle] = [Bundle.main, Bundle.module]
    for bundle in bundles {
      if let url = bundle.url(forResource: key, withExtension: "png", subdirectory: "ACPRegistryIcons")
        ?? bundle.url(forResource: key, withExtension: "png"),
        let image = NSImage(contentsOf: url)
      {
        cache[key] = image
        return image
      }
    }
    return nil
  }
}

struct ACPAgentIconView: View {
  let agentId: String?
  let fallbackName: String
  var size: CGFloat = 28
  var framed: Bool = true

  var body: some View {
    let loaded = agentId.flatMap { ACPAgentIconStore.icon(for: $0) }
    if framed {
      ZStack {
        RoundedRectangle(cornerRadius: size * 0.26, style: .continuous)
          .fill(ChatPalette.mutedSurface)
        if let image = loaded {
          Image(nsImage: image)
            .renderingMode(.template)
            .resizable()
            .interpolation(.high)
            .aspectRatio(contentMode: .fit)
            .foregroundStyle(ChatPalette.text)
            .frame(width: size * 0.62, height: size * 0.62)
        } else {
          Image(systemName: "terminal")
            .font(.system(size: size * 0.44, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
        }
      }
      .frame(width: size, height: size)
      .overlay {
        RoundedRectangle(cornerRadius: size * 0.26, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder.opacity(0.85), lineWidth: 0.75)
      }
    } else if let image = loaded {
      Image(nsImage: image)
        .renderingMode(.template)
        .resizable()
        .interpolation(.high)
        .aspectRatio(contentMode: .fit)
        .foregroundStyle(ChatPalette.text.opacity(0.92))
        .frame(width: size, height: size)
    } else {
      Image(systemName: "terminal")
        .font(.system(size: size * 0.85, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: size, height: size)
    }
  }
}

// MARK: - ACP Registry, Installer, Config & Launch Spec Store

@MainActor
final class ACPRegistryStore: ObservableObject {
  static let shared = ACPRegistryStore()
  static let registryURL = URL(string: "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json")!
  static let registryLearnMoreURL = URL(string: "https://agentclientprotocol.com/get-started/registry")!

  @Published private(set) var manifestVersion: String = "1.0.0"
  @Published private(set) var catalog: [ACPRegistryEntry] = []
  @Published private(set) var config = ACPPersistedStore()
  @Published private(set) var isRefreshingRegistry = false
  @Published private(set) var installingAgentIDs: Set<String> = []
  @Published var statusError: String?

  private var loaded = false

  private init() {
    loadIfNeeded()
  }

  // MARK: - Public Computed Views

  var acpEnabled: Bool { config.enabled }

  var installedRegistryAgents: [ACPRegistryEntry] {
    catalog.filter { isInstalled($0) }
  }

  var manualAgents: [ACPManualAgent] {
    config.manualAgents
  }

  var enabledSelectableAgents: [ACPSelectableAgent] {
    guard config.enabled else { return [] }
    var result: [ACPSelectableAgent] = []
    for entry in catalog where isInstalled(entry) && isRegistryAgentEnabled(entry.id) {
      let preview = previewCommand(for: entry)
      result.append(ACPSelectableAgent(
        id: Self.stableUUID(for: "registry:\(entry.id)"),
        rawAgentId: entry.id,
        name: entry.name,
        iconAgentId: entry.id,
        subtitle: preview,
        isRegistry: true,
        legacyExecutable: nil
      ))
    }
    for manual in config.manualAgents where manual.enabled {
      let preview = ([manual.command] + (manual.args ?? [])).joined(separator: " ")
      result.append(ACPSelectableAgent(
        id: Self.stableUUID(for: "manual:\(manual.id)"),
        rawAgentId: manual.id,
        name: manual.name,
        iconAgentId: manual.icon,
        subtitle: preview,
        isRegistry: false,
        legacyExecutable: nil
      ))
    }
    return result
  }

  // MARK: - Lifecycle & Persistence

  func loadIfNeeded() {
    guard !loaded else { return }
    loaded = true
    loadManifest()
    loadConfig()
  }

  private func profileDirectory() throws -> URL {
    let dir = try LocalHost.profileURL()
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
  }

  private func registryCacheDirectory() throws -> URL {
    let dir = try profileDirectory().appendingPathComponent("acp-registry", isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
  }

  private func installRootDirectory() throws -> URL {
    let dir = try registryCacheDirectory().appendingPathComponent("agents", isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
  }

  private func configFileURL() throws -> URL {
    try profileDirectory().appendingPathComponent("acp_agents.json", isDirectory: false)
  }

  private func loadManifest() {
    // 1. Prefer cached refreshed manifest if valid, else bundled official registry.json
    if let cacheURL = try? registryCacheDirectory().appendingPathComponent("registry.json"),
      let data = try? Data(contentsOf: cacheURL),
      let parsed = try? JSONDecoder().decode(ACPRegistryManifest.self, from: data),
      !parsed.agents.isEmpty
    {
      manifestVersion = parsed.version
      catalog = parsed.agents
      return
    }
    let bundles: [Bundle] = [Bundle.main, Bundle.module]
    for bundle in bundles {
      if let url = bundle.url(forResource: "registry", withExtension: "json", subdirectory: "ACPRegistry")
        ?? bundle.url(forResource: "registry", withExtension: "json"),
        let data = try? Data(contentsOf: url),
        let parsed = try? JSONDecoder().decode(ACPRegistryManifest.self, from: data),
        !parsed.agents.isEmpty
      {
        manifestVersion = parsed.version
        catalog = parsed.agents
        return
      }
    }
  }

  private func loadConfig() {
    guard let url = try? configFileURL() else { return }
    if let data = try? Data(contentsOf: url),
      let decoded = try? JSONDecoder().decode(ACPPersistedStore.self, from: data)
    {
      config = decoded
      reconcileInstalledBinaries()
      return
    }
    // First-time read-only bootstrap from Electron's acp_agents.json if present (never mutates Electron data!)
    let electronConfig = FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent("Library/Application Support/DeepChat/acp_agents.json")
    if let data = try? Data(contentsOf: electronConfig),
      let imported = try? JSONDecoder().decode(ACPPersistedStore.self, from: data)
    {
      var next = imported
      // Default ACP toggle ON in native settings if Electron had it empty & untouched so users immediately see the catalog cleanly,
      // while preserving Electron's manual agents & registry states!
      if next.registryStates.isEmpty && next.manualAgents.isEmpty && next.installStates.isEmpty {
        next.enabled = true
      }
      config = next
      persistConfig()
      return
    }
    config = ACPPersistedStore(enabled: true)
    persistConfig()
  }

  private func reconcileInstalledBinaries() {
    var changed = false
    for entry in catalog {
      guard let state = config.installStates[entry.id], state.status == .installed else { continue }
      if state.distributionType == .binary, let installDir = state.installDir,
        let target = selectedBinaryTarget(for: entry)
      {
        if resolveInstalledBinaryPath(installDir: installDir, cmd: target.cmd) == nil {
          var broken = state
          broken.status = .error
          broken.error = AppPreferences.localized(
            "Installed binary is missing. Click Repair to reinstall.",
            zh: "已安装的二进制文件缺失，请点击修复重新安装。"
          )
          config.installStates[entry.id] = broken
          changed = true
        }
      }
    }
    if changed { persistConfig() }
  }

  private func persistConfig() {
    guard let url = try? configFileURL() else { return }
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    guard let data = try? encoder.encode(config) else { return }
    try? data.write(to: url, options: [.atomic])
  }

  // MARK: - Refresh Registry Online

  func refreshRegistry() async {
    guard !isRefreshingRegistry else { return }
    isRefreshingRegistry = true
    statusError = nil
    defer { isRefreshingRegistry = false }
    do {
      var req = URLRequest(url: Self.registryURL)
      req.timeoutInterval = 20
      req.cachePolicy = .reloadIgnoringLocalCacheData
      let (data, response) = try await URLSession.shared.data(for: req)
      guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
        throw NSError(domain: "ACPRegistry", code: 1, userInfo: [
          NSLocalizedDescriptionKey: AppPreferences.localized(
            "Could not fetch ACP Registry from cdn.agentclientprotocol.com.",
            zh: "无法从 cdn.agentclientprotocol.com 获取最新 ACP 商店列表。"
          ),
        ])
      }
      let parsed = try JSONDecoder().decode(ACPRegistryManifest.self, from: data)
      guard !parsed.agents.isEmpty else {
        throw NSError(domain: "ACPRegistry", code: 2, userInfo: [
          NSLocalizedDescriptionKey: AppPreferences.localized(
            "Downloaded ACP Registry manifest was empty.",
            zh: "获取到的 ACP 商店清单为空。"
          ),
        ])
      }
      let cacheURL = try registryCacheDirectory().appendingPathComponent("registry.json")
      try data.write(to: cacheURL, options: [.atomic])
      manifestVersion = parsed.version
      catalog = parsed.agents
    } catch {
      statusError = error.localizedDescription
    }
  }

  // MARK: - Global & Per-Agent State Mutations

  func setACPEnabled(_ enabled: Bool) {
    config.enabled = enabled
    persistConfig()
  }

  func installState(for agentId: String) -> ACPAgentInstallState? {
    config.installStates[agentId]
  }

  func isInstalled(_ entry: ACPRegistryEntry) -> Bool {
    if let state = config.installStates[entry.id] {
      return state.status == .installed || state.status == .installing || state.status == .error
    }
    return config.registryStates[entry.id] != nil
  }

  func isReadyInstalled(_ entry: ACPRegistryEntry) -> Bool {
    config.installStates[entry.id]?.status == .installed
  }

  func isRegistryAgentEnabled(_ agentId: String) -> Bool {
    config.registryStates[agentId]?.enabled ?? false
  }

  func envOverride(for agentId: String) -> [String: String] {
    config.registryStates[agentId]?.envOverride ?? [:]
  }

  func setRegistryAgentEnabled(_ entry: ACPRegistryEntry, enabled: Bool) {
    let now = Date().timeIntervalSince1970 * 1000
    var state = config.registryStates[entry.id]
      ?? ACPRegistryAgentState(agentId: entry.id, enabled: enabled, envOverride: nil, updatedAt: now)
    state.enabled = enabled
    state.updatedAt = now
    config.registryStates[entry.id] = state
    persistConfig()
  }

  func saveEnvOverride(for agentId: String, env: [String: String]) {
    let now = Date().timeIntervalSince1970 * 1000
    var state = config.registryStates[agentId]
      ?? ACPRegistryAgentState(agentId: agentId, enabled: true, envOverride: nil, updatedAt: now)
    state.envOverride = env.isEmpty ? nil : env
    state.updatedAt = now
    config.registryStates[agentId] = state
    persistConfig()
  }

  // MARK: - Distribution Selection (Matches Electron AcpLaunchSpecService)

  static var currentMacPlatformKey: String {
    #if arch(arm64)
    return "darwin-aarch64"
    #else
    return "darwin-x86_64"
    #endif
  }

  func selectedBinaryTarget(for entry: ACPRegistryEntry) -> ACPRegistryBinaryTarget? {
    entry.distribution.binary?[Self.currentMacPlatformKey]
  }

  func preferredDistributionType(for entry: ACPRegistryEntry) -> ACPDistributionType? {
    if selectedBinaryTarget(for: entry) != nil { return .binary }
    if entry.distribution.npx != nil { return .npx }
    if entry.distribution.uvx != nil { return .uvx }
    return nil
  }

  func previewCommand(for entry: ACPRegistryEntry) -> String {
    if let bin = selectedBinaryTarget(for: entry) {
      let args = bin.args ?? []
      return ([bin.cmd] + args).joined(separator: " ")
    }
    if let npx = entry.distribution.npx {
      let args = ["-y", npx.package] + (npx.args ?? [])
      return (["npx"] + args).joined(separator: " ")
    }
    if let uvx = entry.distribution.uvx {
      let args = [uvx.package] + (uvx.args ?? [])
      return (["uvx"] + args).joined(separator: " ")
    }
    return "unsupported"
  }

  // MARK: - Install / Repair / Uninstall Registry Agent

  func installRegistryAgent(_ entry: ACPRegistryEntry, repair: Bool = false) async {
    guard !installingAgentIDs.contains(entry.id) else { return }
    statusError = nil
    guard let distType = preferredDistributionType(for: entry) else {
      let now = Date().timeIntervalSince1970 * 1000
      config.installStates[entry.id] = ACPAgentInstallState(
        status: .error,
        distributionType: nil,
        version: entry.version,
        installedAt: nil,
        lastCheckedAt: now,
        installDir: nil,
        error: AppPreferences.localized(
          "No compatible macOS distribution found for \(Self.currentMacPlatformKey).",
          zh: "未找到适配当前架构（\(Self.currentMacPlatformKey)）的安装包。"
        )
      )
      persistConfig()
      return
    }

    let now = Date().timeIntervalSince1970 * 1000
    if distType == .npx || distType == .uvx {
      config.installStates[entry.id] = ACPAgentInstallState(
        status: .installed,
        distributionType: distType,
        version: entry.version,
        installedAt: config.installStates[entry.id]?.installedAt ?? now,
        lastCheckedAt: now,
        installDir: nil,
        error: nil
      )
      if config.registryStates[entry.id] == nil {
        config.registryStates[entry.id] = ACPRegistryAgentState(
          agentId: entry.id,
          enabled: true,
          envOverride: nil,
          updatedAt: now
        )
      } else {
        config.registryStates[entry.id]?.enabled = true
        config.registryStates[entry.id]?.updatedAt = now
      }
      persistConfig()
      return
    }

    // Binary distribution: download archive -> verify SHA256 -> extract -> chmod +x
    guard let binary = selectedBinaryTarget(for: entry) else { return }
    installingAgentIDs.insert(entry.id)
    config.installStates[entry.id] = ACPAgentInstallState(
      status: .installing,
      distributionType: .binary,
      version: entry.version,
      installedAt: config.installStates[entry.id]?.installedAt,
      lastCheckedAt: now,
      installDir: config.installStates[entry.id]?.installDir,
      error: nil
    )
    persistConfig()
    defer { installingAgentIDs.remove(entry.id) }

    do {
      let root = try installRootDirectory()
      let safeId = try Self.sanitizeSegment(entry.id)
      let safeVersion = try Self.sanitizeSegment(entry.version)
      let installDir = root
        .appendingPathComponent(safeId, isDirectory: true)
        .appendingPathComponent(safeVersion, isDirectory: true)

      let installedPath = try await Task.detached(priority: .userInitiated) {
        try Self.downloadAndExtractBinary(
          archiveURLString: binary.archive,
          expectedSHA256: binary.sha256,
          cmd: binary.cmd,
          installDir: installDir,
          repair: repair
        )
      }.value

      guard FileManager.default.isExecutableFile(atPath: installedPath) else {
        throw NSError(domain: "ACPInstall", code: 3, userInfo: [
          NSLocalizedDescriptionKey: AppPreferences.localized(
            "Extracted binary is not executable.",
            zh: "解压后的二进制文件缺少可执行权限。"
          ),
        ])
      }
      let finishedAt = Date().timeIntervalSince1970 * 1000
      config.installStates[entry.id] = ACPAgentInstallState(
        status: .installed,
        distributionType: .binary,
        version: entry.version,
        installedAt: finishedAt,
        lastCheckedAt: finishedAt,
        installDir: installDir.path,
        error: nil
      )
      if config.registryStates[entry.id] == nil {
        config.registryStates[entry.id] = ACPRegistryAgentState(
          agentId: entry.id,
          enabled: true,
          envOverride: nil,
          updatedAt: finishedAt
        )
      } else {
        config.registryStates[entry.id]?.enabled = true
        config.registryStates[entry.id]?.updatedAt = finishedAt
      }
      persistConfig()
    } catch {
      let failedAt = Date().timeIntervalSince1970 * 1000
      config.installStates[entry.id] = ACPAgentInstallState(
        status: .error,
        distributionType: .binary,
        version: entry.version,
        installedAt: config.installStates[entry.id]?.installedAt,
        lastCheckedAt: failedAt,
        installDir: config.installStates[entry.id]?.installDir,
        error: error.localizedDescription
      )
      statusError = error.localizedDescription
      persistConfig()
    }
  }

  func uninstallRegistryAgent(_ entry: ACPRegistryEntry) {
    if let root = try? installRootDirectory(),
      let installDirPath = config.installStates[entry.id]?.installDir,
      !installDirPath.isEmpty
    {
      let candidate = URL(fileURLWithPath: installDirPath).standardizedFileURL
      let rootStd = root.standardizedFileURL
      if candidate.path.hasPrefix(rootStd.path + "/") {
        try? FileManager.default.removeItem(at: candidate)
      }
    }
    if let root = try? installRootDirectory(), let safeId = try? Self.sanitizeSegment(entry.id) {
      let agentDir = root.appendingPathComponent(safeId, isDirectory: true)
      if let contents = try? FileManager.default.contentsOfDirectory(atPath: agentDir.path), contents.isEmpty {
        try? FileManager.default.removeItem(at: agentDir)
      }
    }
    config.installStates.removeValue(forKey: entry.id)
    config.registryStates.removeValue(forKey: entry.id)
    persistConfig()
  }

  // MARK: - Manual / Custom Agents CRUD

  func saveManualAgent(_ draft: ACPManualAgent) {
    var clean = draft
    clean.name = draft.name.trimmingCharacters(in: .whitespacesAndNewlines)
    clean.command = draft.command.trimmingCharacters(in: .whitespacesAndNewlines)
    if clean.id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
      clean.id = "custom-\(UUID().uuidString.lowercased().prefix(8))"
    }
    if let idx = config.manualAgents.firstIndex(where: { $0.id == clean.id }) {
      config.manualAgents[idx] = clean
    } else {
      config.manualAgents.append(clean)
    }
    persistConfig()
  }

  func setManualAgentEnabled(id: String, enabled: Bool) {
    guard let idx = config.manualAgents.firstIndex(where: { $0.id == id }) else { return }
    config.manualAgents[idx].enabled = enabled
    persistConfig()
  }

  func deleteManualAgent(id: String) {
    config.manualAgents.removeAll { $0.id == id }
    persistConfig()
  }

  // MARK: - Resolve Executable Launch Spec

  func resolveLaunchSpec(for selectable: ACPSelectableAgent, cwd: URL?) throws -> ACPLaunchSpec {
    if selectable.isRegistry, let entry = catalog.first(where: { $0.id == selectable.rawAgentId }) {
      return try resolveLaunchSpec(forRegistry: entry, cwd: cwd)
    }
    if let manual = config.manualAgents.first(where: { $0.id == selectable.rawAgentId }) {
      return try resolveLaunchSpec(forManual: manual, cwd: cwd)
    }
    throw NSError(domain: "ACPLaunch", code: 404, userInfo: [
      NSLocalizedDescriptionKey: AppPreferences.localized(
        "ACP agent configuration could not be found.",
        zh: "未找到该 ACP 智能体的配置。"
      ),
    ])
  }

  func resolveLaunchSpec(forRegistry entry: ACPRegistryEntry, cwd: URL?) throws -> ACPLaunchSpec {
    let resolvedCwd = Self.resolveWorkingDirectory(cwd)
    var env = Self.baseUserEnvironment()
    let overrides = config.registryStates[entry.id]?.envOverride ?? [:]

    if let binary = selectedBinaryTarget(for: entry) {
      guard let installDir = config.installStates[entry.id]?.installDir,
        let binPath = resolveInstalledBinaryPath(installDir: installDir, cmd: binary.cmd)
      else {
        throw NSError(domain: "ACPLaunch", code: 1, userInfo: [
          NSLocalizedDescriptionKey: AppPreferences.localized(
            "Agent binary is not installed yet. Install or repair it in Settings → ACP Agents.",
            zh: "该智能体尚未安装或二进制缺失，请在「设置 → ACP 智能体」中安装或修复。"
          ),
        ])
      }
      for (k, v) in binary.env ?? [:] { env[k] = v }
      for (k, v) in overrides { env[k] = v }
      return ACPLaunchSpec(
        agentId: entry.id,
        stableUUID: Self.stableUUID(for: "registry:\(entry.id)"),
        name: entry.name,
        iconAgentId: entry.id,
        distributionType: .binary,
        command: binPath,
        args: binary.args ?? [],
        env: env,
        cwd: resolvedCwd
      )
    }

    if let npx = entry.distribution.npx {
      let npxCmd = Self.resolveRuntimeCompanion(
        "npx",
        overridePath: ToolchainStore.persistedOverride(for: .node),
        env: &env
      )
      for (k, v) in npx.env ?? [:] { env[k] = v }
      for (k, v) in overrides { env[k] = v }
      return ACPLaunchSpec(
        agentId: entry.id,
        stableUUID: Self.stableUUID(for: "registry:\(entry.id)"),
        name: entry.name,
        iconAgentId: entry.id,
        distributionType: .npx,
        command: npxCmd,
        args: ["-y", npx.package] + (npx.args ?? []),
        env: env,
        cwd: resolvedCwd
      )
    }

    if let uvx = entry.distribution.uvx {
      let uvxCmd = Self.resolveRuntimeCompanion(
        "uvx",
        overridePath: ToolchainStore.persistedOverride(for: .uv),
        env: &env
      )
      for (k, v) in uvx.env ?? [:] { env[k] = v }
      for (k, v) in overrides { env[k] = v }
      return ACPLaunchSpec(
        agentId: entry.id,
        stableUUID: Self.stableUUID(for: "registry:\(entry.id)"),
        name: entry.name,
        iconAgentId: entry.id,
        distributionType: .uvx,
        command: uvxCmd,
        args: [uvx.package] + (uvx.args ?? []),
        env: env,
        cwd: resolvedCwd
      )
    }

    throw NSError(domain: "ACPLaunch", code: 2, userInfo: [
      NSLocalizedDescriptionKey: AppPreferences.localized(
        "This agent has no macOS distribution.",
        zh: "该智能体没有兼容 macOS 的分发方式。"
      ),
    ])
  }

  func resolveLaunchSpec(forManual agent: ACPManualAgent, cwd: URL?) throws -> ACPLaunchSpec {
    let trimmedCmd = agent.command.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmedCmd.isEmpty else {
      throw NSError(domain: "ACPLaunch", code: 3, userInfo: [
        NSLocalizedDescriptionKey: AppPreferences.localized("Command cannot be empty.", zh: "启动命令不能为空。"),
      ])
    }
    let resolvedCwd = Self.resolveWorkingDirectory(cwd)
    var env = Self.baseUserEnvironment()
    for (k, v) in agent.env ?? [:] { env[k] = v }
    let resolvedCmd: String
    if trimmedCmd.hasPrefix("/") {
      resolvedCmd = trimmedCmd
    } else if trimmedCmd.hasPrefix("~/") {
      resolvedCmd = (trimmedCmd as NSString).expandingTildeInPath
    } else {
      resolvedCmd = Self.resolveCommandInPath(trimmedCmd, pathEnv: env["PATH"] ?? "") ?? trimmedCmd
    }
    return ACPLaunchSpec(
      agentId: agent.id,
      stableUUID: Self.stableUUID(for: "manual:\(agent.id)"),
      name: agent.name,
      iconAgentId: agent.icon,
      distributionType: .manual,
      command: resolvedCmd,
      args: agent.args ?? [],
      env: env,
      cwd: resolvedCwd
    )
  }

  // MARK: - Helpers (Env Parsing, Stable UUID, Safe Archive Extract, Login PATH)

  nonisolated static func parseEnvText(_ text: String) -> (env: [String: String], error: String?) {
    var result: [String: String] = [:]
    let lines = text.components(separatedBy: .newlines)
    for (idx, rawLine) in lines.enumerated() {
      let line = rawLine.trimmingCharacters(in: .whitespaces)
      if line.isEmpty || line.hasPrefix("#") { continue }
      guard let eq = line.firstIndex(of: "=") else {
        return ([:], AppPreferences.localized(
          "Line \(idx + 1) must be in KEY=VALUE format.",
          zh: "第 \(idx + 1) 行格式不正确，需为 KEY=VALUE。"
        ))
      }
      let key = String(line[..<eq]).trimmingCharacters(in: .whitespaces)
      var value = String(line[line.index(after: eq)...]).trimmingCharacters(in: .whitespaces)
      if value.count >= 2,
        (value.hasPrefix("\"") && value.hasSuffix("\"")) || (value.hasPrefix("'") && value.hasSuffix("'"))
      {
        value = String(value.dropFirst().dropLast())
      }
      guard !key.isEmpty, key.range(of: #"^[A-Za-z_][A-Za-z0-9_]*$"#, options: .regularExpression) != nil else {
        return ([:], AppPreferences.localized(
          "Line \(idx + 1) has an invalid variable name: \(key)",
          zh: "第 \(idx + 1) 行的环境变量名无效：\(key)"
        ))
      }
      result[key] = value
    }
    return (result, nil)
  }

  nonisolated static func formatEnvText(_ env: [String: String]?) -> String {
    guard let env, !env.isEmpty else { return "" }
    return env.keys.sorted().map { "\($0)=\(env[$0] ?? "")" }.joined(separator: "\n")
  }

  nonisolated static func parseArgsText(_ text: String) -> [String] {
    text
      .components(separatedBy: .newlines)
      .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
      .filter { !$0.isEmpty }
  }

  nonisolated static func stableUUID(for seed: String) -> UUID {
    let digest = Array(SHA256.hash(data: Data(("deepchat.acp.agent:" + seed).utf8)))
    var bytes = Array(digest.prefix(16))
    bytes[6] = (bytes[6] & 0x0F) | 0x50 // version 5 style
    bytes[8] = (bytes[8] & 0x3F) | 0x80 // RFC 4122 variant
    return UUID(uuid: (
      bytes[0], bytes[1], bytes[2], bytes[3],
      bytes[4], bytes[5], bytes[6], bytes[7],
      bytes[8], bytes[9], bytes[10], bytes[11],
      bytes[12], bytes[13], bytes[14], bytes[15]
    ))
  }

  nonisolated private static func sanitizeSegment(_ value: String) throws -> String {
    let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty,
      trimmed.range(of: #"^[A-Za-z0-9._-]+$"#, options: .regularExpression) != nil,
      trimmed != ".", trimmed != ".."
    else {
      throw NSError(domain: "ACPInstall", code: 10, userInfo: [
        NSLocalizedDescriptionKey: "Unsafe ACP registry path segment: \(value)",
      ])
    }
    return trimmed
  }

  nonisolated private static func resolveWorkingDirectory(_ url: URL?) -> String {
    if let url, FileManager.default.fileExists(atPath: url.path) {
      var isDir: ObjCBool = false
      if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue {
        return url.path
      }
    }
    return FileManager.default.homeDirectoryForCurrentUser.path
  }

  /// Builds a clean user environment including Homebrew / mise / nvm / volta / uv / cargo paths
  /// so Finder-launched `.app` bundles can invoke `npx`, `uvx`, `node`, `claude`, `codex`, etc.
  nonisolated static func baseUserEnvironment() -> [String: String] {
    var env = ProcessInfo.processInfo.environment
    let home = FileManager.default.homeDirectoryForCurrentUser.path
    env["HOME"] = env["HOME"] ?? home
    env["TMPDIR"] = env["TMPDIR"] ?? NSTemporaryDirectory()
    env["LANG"] = env["LANG"] ?? "en_US.UTF-8"
    env["TERM"] = "xterm-256color"

    var pathParts: [String] = []
    if let existing = env["PATH"], !existing.isEmpty {
      pathParts.append(contentsOf: existing.split(separator: ":").map(String.init))
    }
    let extraDirs = [
      "\(home)/.local/share/mise/shims",
      "\(home)/.volta/bin",
      "\(home)/.asdf/shims",
      "\(home)/.local/bin",
      "\(home)/.cargo/bin",
      "\(home)/Library/pnpm",
      "/opt/homebrew/bin",
      "/opt/homebrew/sbin",
      "/usr/local/bin",
      "/usr/bin",
      "/bin",
      "/usr/sbin",
      "/sbin",
    ]
    // Also probe latest installed nvm node bin if present
    let nvmDir = "\(home)/.nvm/versions/node"
    if let versions = try? FileManager.default.contentsOfDirectory(atPath: nvmDir) {
      for v in versions.sorted().reversed().prefix(2) {
        let bin = "\(nvmDir)/\(v)/bin"
        if FileManager.default.fileExists(atPath: bin) {
          pathParts.append(bin)
        }
      }
    }
    for dir in extraDirs where FileManager.default.fileExists(atPath: dir) {
      if !pathParts.contains(dir) { pathParts.append(dir) }
    }
    env["PATH"] = pathParts.joined(separator: ":")
    AppPreferences.applyProxyEnvironment(to: &env)
    return env
  }

  nonisolated static func resolveCommandInPath(_ command: String, pathEnv: String) -> String? {
    for dir in pathEnv.split(separator: ":") {
      let candidate = "\(dir)/\(command)"
      if FileManager.default.isExecutableFile(atPath: candidate) {
        return candidate
      }
    }
    return nil
  }

  /// Resolves a companion launcher (`npx` alongside a `node` override, or `uvx` alongside a `uv` override)
  /// without ever mistakenly invoking `node` with `npx` arguments. Also prepends the override's bin directory
  /// onto `PATH` so the spawned launcher resolves the exact selected runtime.
  nonisolated static func resolveRuntimeCompanion(
    _ companion: String,
    overridePath: String?,
    env: inout [String: String]
  ) -> String {
    if let overridePath = overridePath?.trimmingCharacters(in: .whitespacesAndNewlines), !overridePath.isEmpty {
      let url = URL(fileURLWithPath: overridePath)
      let parentDir = url.deletingLastPathComponent().path
      if !parentDir.isEmpty {
        let existing = env["PATH"] ?? ""
        if !existing.split(separator: ":").contains(Substring(parentDir)) {
          env["PATH"] = existing.isEmpty ? parentDir : "\(parentDir):\(existing)"
        }
      }
      if url.lastPathComponent == companion, FileManager.default.isExecutableFile(atPath: url.path) {
        return url.path
      }
      let sibling = url.deletingLastPathComponent().appendingPathComponent(companion).path
      if FileManager.default.isExecutableFile(atPath: sibling) {
        return sibling
      }
    }
    return Self.resolveCommandInPath(companion, pathEnv: env["PATH"] ?? "") ?? companion
  }

  private func resolveInstalledBinaryPath(installDir: String, cmd: String) -> String? {
    Self.findInstalledBinary(in: URL(fileURLWithPath: installDir), cmd: cmd)
  }

  nonisolated private static func findInstalledBinary(in installDir: URL, cmd: String) -> String? {
    let trimmed = cmd.trimmingCharacters(in: .whitespacesAndNewlines)
      .replacingOccurrences(of: #"^\./+"#, with: "", options: .regularExpression)
    guard !trimmed.isEmpty, !trimmed.hasPrefix("/"), !trimmed.contains("..") else { return nil }
    let direct = installDir.appendingPathComponent(trimmed)
    if FileManager.default.fileExists(atPath: direct.path) {
      return direct.path
    }
    let basename = URL(fileURLWithPath: trimmed).lastPathComponent
    guard let enumerator = FileManager.default.enumerator(
      at: installDir,
      includingPropertiesForKeys: [.isRegularFileKey],
      options: [.skipsHiddenFiles]
    ) else { return nil }
    for case let fileURL as URL in enumerator {
      if fileURL.lastPathComponent == basename {
        return fileURL.path
      }
    }
    return nil
  }

  nonisolated private static func downloadAndExtractBinary(
    archiveURLString: String,
    expectedSHA256: String?,
    cmd: String,
    installDir: URL,
    repair: Bool
  ) throws -> String {
    guard let url = URL(string: archiveURLString), url.scheme?.lowercased() == "https" else {
      throw NSError(domain: "ACPInstall", code: 20, userInfo: [
        NSLocalizedDescriptionKey: "Only HTTPS archive URLs are allowed.",
      ])
    }
    if repair, FileManager.default.fileExists(atPath: installDir.path) {
      try FileManager.default.removeItem(at: installDir)
    }
    if !repair, let existing = findInstalledBinary(in: installDir, cmd: cmd) {
      try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: existing)
      return existing
    }

    let tempDir = FileManager.default.temporaryDirectory
      .appendingPathComponent("dc-acp-dl-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tempDir) }

    let semaphore = DispatchSemaphore(value: 0)
    var downloadedData: Data?
    var downloadError: Error?
    var request = URLRequest(url: url)
    request.timeoutInterval = 120
    URLSession.shared.dataTask(with: request) { data, response, err in
      defer { semaphore.signal() }
      if let err { downloadError = err; return }
      guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode), let data else {
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        downloadError = NSError(domain: "ACPInstall", code: 21, userInfo: [
          NSLocalizedDescriptionKey: "Archive download failed (HTTP \(code)).",
        ])
        return
      }
      downloadedData = data
    }.resume()
    semaphore.wait()

    if let downloadError { throw downloadError }
    guard let archiveData = downloadedData else {
      throw NSError(domain: "ACPInstall", code: 22, userInfo: [NSLocalizedDescriptionKey: "Empty archive response."])
    }

    if let expected = expectedSHA256?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(), !expected.isEmpty {
      let actual = SHA256.hash(data: archiveData).map { String(format: "%02x", $0) }.joined()
      guard actual == expected else {
        throw NSError(domain: "ACPInstall", code: 23, userInfo: [
          NSLocalizedDescriptionKey: "SHA-256 verification failed for downloaded ACP binary.",
        ])
      }
    }

    let fileName = url.lastPathComponent.isEmpty ? "archive.tar.gz" : url.lastPathComponent
    let archiveFile = tempDir.appendingPathComponent(fileName)
    try archiveData.write(to: archiveFile, options: [.atomic])
    try FileManager.default.createDirectory(at: installDir, withIntermediateDirectories: true)

    let lower = fileName.lowercased()
    let extract = Process()
    if lower.hasSuffix(".zip") {
      extract.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
      extract.arguments = ["-xk", archiveFile.path, installDir.path]
    } else if lower.hasSuffix(".tar.gz") || lower.hasSuffix(".tgz") || lower.hasSuffix(".tar.xz") || lower.hasSuffix(".tar.bz2") {
      extract.executableURL = URL(fileURLWithPath: "/usr/bin/tar")
      extract.arguments = ["-xf", archiveFile.path, "-C", installDir.path]
    } else {
      // Single bare executable binary download
      let dest = installDir.appendingPathComponent(URL(fileURLWithPath: cmd).lastPathComponent)
      try archiveData.write(to: dest, options: [.atomic])
      try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: dest.path)
      return dest.path
    }
    extract.standardOutput = FileHandle.nullDevice
    extract.standardError = FileHandle.nullDevice
    try extract.run()
    extract.waitUntilExit()
    guard extract.terminationStatus == 0 else {
      throw NSError(domain: "ACPInstall", code: 24, userInfo: [
        NSLocalizedDescriptionKey: "Failed to extract archive (\(fileName)).",
      ])
    }

    guard let found = findInstalledBinary(in: installDir, cmd: cmd) else {
      throw NSError(domain: "ACPInstall", code: 25, userInfo: [
        NSLocalizedDescriptionKey: "Extracted archive did not contain \(cmd).",
      ])
    }
    try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: found)
    return found
  }
}
