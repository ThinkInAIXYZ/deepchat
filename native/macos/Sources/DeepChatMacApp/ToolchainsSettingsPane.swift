import AppKit
import DeepChatDesign
import Foundation
import SwiftUI

// MARK: - Toolchain Runtime Store (Electron ToolchainsSettings.vue Parity)

enum ToolchainKind: String, CaseIterable, Identifiable, Codable, Sendable {
  case node
  case uv
  case python
  case git

  var id: String { rawValue }

  var defaultExecutable: String {
    switch self {
    case .node: return "npx"
    case .uv: return "uvx"
    case .python: return "python3"
    case .git: return "git"
    }
  }

  var companionExecutable: String? {
    switch self {
    case .node: return "node"
    case .uv: return "uv"
    case .python, .git: return nil
    }
  }

  var iconName: String {
    switch self {
    case .node: return "cube.box"
    case .uv: return "shippingbox"
    case .python: return "chevron.left.forwardslash.chevron.right"
    case .git: return "arrow.triangle.branch"
    }
  }

  func displayName(zh: Bool) -> String {
    switch self {
    case .node: return zh ? "Node.js / npx 运行时" : "Node.js / npx Runtime"
    case .uv: return zh ? "uv / uvx Python 运行时" : "uv / uvx Python Runtime"
    case .python: return zh ? "Python 3 解释器" : "Python 3 Interpreter"
    case .git: return zh ? "Git 版本控制" : "Git CLI"
    }
  }

  func subtitle(zh: Bool) -> String {
    switch self {
    case .node:
      return zh
        ? "用于启动 npx 分发的 ACP 智能体（如 Codex、Claude Code）和 Node MCP 服务器。"
        : "Used to run npx-distributed ACP agents (Codex, Claude Code) and Node MCP servers."
    case .uv:
      return zh
        ? "用于启动 uvx 分发的 Python ACP 智能体与 MCP 服务器，无需全局安装。"
        : "Used to run uvx-distributed Python ACP agents and MCP servers without global installs."
    case .python:
      return zh
        ? "用于执行本地脚本、技能辅助工具与终端自动化任务。"
        : "Used for local scripts, skill helpers, and terminal automation tasks."
    case .git:
      return zh
        ? "用于工作区仓库检测、版本状态与代码差异操作。"
        : "Used for workspace repository inspection, status, and diff operations."
    }
  }

  var installHintCommand: String {
    switch self {
    case .node: return "brew install node"
    case .uv: return "brew install uv"
    case .python: return "brew install python"
    case .git: return "xcode-select --install"
    }
  }
}

struct ToolchainDetection: Equatable, Sendable {
  let kind: ToolchainKind
  let resolvedPath: String?
  let companionPath: String?
  let version: String?
  let customOverride: String?
  let isAvailable: Bool

  var usesCustomOverride: Bool {
    customOverride?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
  }
}

private struct PersistedToolchainOverrides: Codable {
  var overrides: [String: String] = [:]
}

@MainActor
final class ToolchainStore: ObservableObject {
  static let shared = ToolchainStore()

  @Published private(set) var detections: [ToolchainKind: ToolchainDetection] = [:]
  @Published private(set) var overrides: [ToolchainKind: String] = [:]
  @Published private(set) var isProbing = false

  private var loaded = false

  private init() {
    loadOverrides()
  }

  private func configURL() -> URL? {
    try? LocalHost.profileURL().appendingPathComponent("toolchains.json", isDirectory: false)
  }

  func loadOverrides() {
    guard !loaded else { return }
    loaded = true
    guard let url = configURL(),
      let data = try? Data(contentsOf: url),
      let parsed = try? JSONDecoder().decode(PersistedToolchainOverrides.self, from: data)
    else { return }
    var map: [ToolchainKind: String] = [:]
    for (key, value) in parsed.overrides {
      if let kind = ToolchainKind(rawValue: key), !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
        map[kind] = value
      }
    }
    overrides = map
  }

  private func persistOverrides() {
    guard let url = configURL() else { return }
    var raw: [String: String] = [:]
    for (k, v) in overrides { raw[k.rawValue] = v }
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    guard let data = try? encoder.encode(PersistedToolchainOverrides(overrides: raw)) else { return }
    try? data.write(to: url, options: [.atomic])
  }

  func setCustomOverride(_ path: String?, for kind: ToolchainKind) {
    let trimmed = path?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    if trimmed.isEmpty {
      overrides.removeValue(forKey: kind)
    } else {
      overrides[kind] = trimmed
    }
    persistOverrides()
    Task { await probeAll() }
  }

  /// Thread-safe lookup for custom binary override (used by ACPRegistryStore.resolveLaunchSpec).
  nonisolated static func persistedOverride(for kind: ToolchainKind) -> String? {
    guard let url = try? LocalHost.profileURL().appendingPathComponent("toolchains.json", isDirectory: false),
      let data = try? Data(contentsOf: url),
      let parsed = try? JSONDecoder().decode(PersistedToolchainOverrides.self, from: data),
      let path = parsed.overrides[kind.rawValue]?.trimmingCharacters(in: .whitespacesAndNewlines),
      !path.isEmpty,
      FileManager.default.isExecutableFile(atPath: path)
    else { return nil }
    return path
  }

  func probeAll() async {
    guard !isProbing else { return }
    isProbing = true
    defer { isProbing = false }
    let currentOverrides = overrides
    let results = await Task.detached(priority: .userInitiated) {
      var out: [ToolchainKind: ToolchainDetection] = [:]
      let env = ACPRegistryStore.baseUserEnvironment()
      let pathEnv = env["PATH"] ?? ""
      for kind in ToolchainKind.allCases {
        out[kind] = Self.probeKind(kind, customOverride: currentOverrides[kind], pathEnv: pathEnv, env: env)
      }
      return out
    }.value
    detections = results
  }

  nonisolated static func probeKind(
    _ kind: ToolchainKind,
    customOverride: String?,
    pathEnv: String,
    env: [String: String]
  ) -> ToolchainDetection {
    let overridePath = customOverride?.trimmingCharacters(in: .whitespacesAndNewlines)
    let resolved: String?
    if let overridePath, !overridePath.isEmpty {
      resolved = FileManager.default.isExecutableFile(atPath: overridePath) ? overridePath : nil
    } else {
      resolved = ACPRegistryStore.resolveCommandInPath(kind.defaultExecutable, pathEnv: pathEnv)
    }
    let companion = kind.companionExecutable.flatMap {
      ACPRegistryStore.resolveCommandInPath($0, pathEnv: pathEnv)
    }
    let versionTarget: String? = (overridePath?.isEmpty == false ? resolved : (companion ?? resolved))
    let version = versionTarget.flatMap { Self.readVersion(executable: $0, env: env) }
    return ToolchainDetection(
      kind: kind,
      resolvedPath: resolved,
      companionPath: companion,
      version: version,
      customOverride: (overridePath?.isEmpty == false) ? overridePath : nil,
      isAvailable: resolved != nil
    )
  }

  nonisolated private static func readVersion(executable: String, env: [String: String]) -> String? {
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: executable)
    proc.arguments = ["--version"]
    proc.environment = env
    let pipe = Pipe()
    proc.standardOutput = pipe
    proc.standardError = pipe
    do {
      try proc.run()
    } catch {
      return nil
    }
    let deadline = Date().addingTimeInterval(2.5)
    while proc.isRunning && Date() < deadline {
      Thread.sleep(forTimeInterval: 0.03)
    }
    if proc.isRunning {
      proc.terminate()
      return nil
    }
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    let raw = String(decoding: data, as: UTF8.self)
      .split(whereSeparator: \.isNewline)
      .first
      .map { String($0).trimmingCharacters(in: .whitespacesAndNewlines) } ?? ""
    return raw.isEmpty ? nil : String(raw.prefix(64))
  }
}

// MARK: - Toolchains Settings Pane

struct ToolchainsSettingsPane: View {
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var store = ToolchainStore.shared
  @State private var copiedCommandKind: ToolchainKind?

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        HStack(alignment: .top) {
          SettingsPageHeader(
            title: prefs.text("Runtimes & Toolchains", zh: "运行时与工具链"),
            subtitle: prefs.text(
              "Inspect and configure local runtimes (Node.js/npx, uv/uvx, Python, Git) used by ACP agents, MCP servers, and terminal tasks.",
              zh: "检测并管理本地运行时（Node.js/npx、uv/uvx、Python、Git），供 ACP 智能体、MCP 服务与终端任务调用。"
            )
          )
          Spacer()
          DCOutlineButton(
            title: store.isProbing
              ? prefs.text("Detecting…", zh: "检测中…")
              : prefs.text("Re-detect", zh: "重新检测"),
            icon: "arrow.clockwise",
            disabled: store.isProbing
          ) {
            Task { await store.probeAll() }
          }
        }

        ForEach(ToolchainKind.allCases) { kind in
          toolchainCard(for: kind)
        }

        DCSectionCard(prefs.text("Active Login Shell", zh: "当前命令 Shell")) {
          let shellPath = AppPreferences.resolvedCommandShellPath(preference: prefs.commandShell)
          HStack(spacing: 12) {
            Image(systemName: "terminal")
              .font(.system(size: 16, weight: .medium))
              .foregroundStyle(Color.accentColor)
              .frame(width: 32, height: 32)
              .background(ChatPalette.accentSoft, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            VStack(alignment: .leading, spacing: 2) {
              Text(verbatim: prefs.text("Workspace Terminal & Command Shell", zh: "工作区终端与命令 Shell"))
                .font(.system(size: 13, weight: .semibold))
              Text(verbatim: shellPath)
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(ChatPalette.secondaryText)
            }
            Spacer()
            DCOutlineButton(title: prefs.text("Change in General →", zh: "前往通用设置修改 →")) {
              SettingsRouter.shared.open(.general)
            }
          }
        }
      }
      .padding(24)
    }
    .task {
      if store.detections.isEmpty {
        await store.probeAll()
      }
    }
  }

  private func toolchainCard(for kind: ToolchainKind) -> some View {
    let detection = store.detections[kind]
    let available = detection?.isAvailable ?? false
    return DCSectionCard {
      VStack(alignment: .leading, spacing: 12) {
        HStack(alignment: .top, spacing: 12) {
          Image(systemName: kind.iconName)
            .font(.system(size: 16, weight: .medium))
            .foregroundStyle(available ? Color.accentColor : ChatPalette.tertiaryText)
            .frame(width: 34, height: 34)
            .background(
              available ? ChatPalette.accentSoft : ChatPalette.mutedSurface,
              in: RoundedRectangle(cornerRadius: 8, style: .continuous)
            )

          VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 8) {
              Text(verbatim: kind.displayName(zh: prefs.isChinese))
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
              if let detection {
                DCCapsuleBadge(
                  text: detection.isAvailable
                    ? (detection.usesCustomOverride
                      ? prefs.text("Custom Binary", zh: "自定义路径")
                      : prefs.text("Detected", zh: "已就绪"))
                    : prefs.text("Not Found", zh: "未检测到"),
                  tint: detection.isAvailable ? ChatPalette.success : ChatPalette.warning,
                  bg: (detection.isAvailable ? ChatPalette.success : ChatPalette.warning).opacity(0.12)
                )
                if let version = detection.version {
                  Text(verbatim: version)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(ChatPalette.secondaryText)
                    .lineLimit(1)
                }
              } else {
                ProgressView().controlSize(.mini)
              }
            }

            Text(verbatim: kind.subtitle(zh: prefs.isChinese))
              .font(.system(size: 12))
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
        }

        if let detection {
          VStack(alignment: .leading, spacing: 6) {
            if let resolved = detection.resolvedPath {
              HStack(spacing: 8) {
                Text(verbatim: prefs.text("Executable:", zh: "可执行路径："))
                  .font(.system(size: 11.5))
                  .foregroundStyle(ChatPalette.tertiaryText)
                Text(verbatim: resolved)
                  .font(.system(size: 11.5, design: .monospaced))
                  .foregroundStyle(ChatPalette.text)
                  .textSelection(.enabled)
                  .lineLimit(1)
                  .truncationMode(.middle)
                Spacer()
              }
              .padding(.horizontal, 10)
              .padding(.vertical, 6)
              .background(ChatPalette.mutedSurface.opacity(0.65), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            } else {
              HStack(spacing: 8) {
                Image(systemName: "terminal")
                  .font(.system(size: 11))
                  .foregroundStyle(ChatPalette.warning)
                Text(verbatim: prefs.text("Install via Homebrew:", zh: "推荐安装命令："))
                  .font(.system(size: 11.5))
                  .foregroundStyle(ChatPalette.secondaryText)
                Text(verbatim: kind.installHintCommand)
                  .font(.system(size: 11.5, design: .monospaced))
                  .foregroundStyle(ChatPalette.text)
                  .textSelection(.enabled)
                Spacer()
                Button {
                  let pb = NSPasteboard.general
                  pb.clearContents()
                  pb.setString(kind.installHintCommand, forType: .string)
                  copiedCommandKind = kind
                } label: {
                  Text(verbatim: copiedCommandKind == kind ? prefs.text("Copied", zh: "已复制") : prefs.text("Copy", zh: "复制"))
                    .font(.system(size: 11, weight: .medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
              }
              .padding(.horizontal, 10)
              .padding(.vertical, 6)
              .background(ChatPalette.warning.opacity(0.08), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            }

            HStack(spacing: 8) {
              DCOutlineButton(
                title: prefs.text("Choose Custom Binary…", zh: "指定自定义可执行文件…"),
                icon: "folder"
              ) {
                pickCustomBinary(for: kind)
              }
              if detection.usesCustomOverride {
                DCOutlineButton(
                  title: prefs.text("Use System Default", zh: "恢复系统自动检测"),
                  icon: "arrow.uturn.backward"
                ) {
                  store.setCustomOverride(nil, for: kind)
                }
              }
              if let path = detection.resolvedPath {
                DCOutlineButton(
                  title: prefs.text("Reveal in Finder", zh: "在访达中显示"),
                  icon: "arrow.up.forward.square"
                ) {
                  NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                }
              }
              Spacer()
            }
          }
        }
      }
    }
  }

  private func pickCustomBinary(for kind: ToolchainKind) {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Select \(kind.defaultExecutable) Executable", zh: "选择 \(kind.defaultExecutable) 可执行文件")
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    panel.showsHiddenFiles = true
    guard panel.runModal() == .OK, let url = panel.url else { return }
    store.setCustomOverride(url.path, for: kind)
  }
}
