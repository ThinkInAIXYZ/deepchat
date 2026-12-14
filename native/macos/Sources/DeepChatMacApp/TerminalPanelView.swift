import AppKit
import DeepChatDesign
import SwiftTerm
import SwiftUI

/// Full interactive PTY/VT100/xterm-256color native macOS terminal powered by SwiftTerm,
/// matching Electron `TerminalPanel.vue` (Ghostty) behavior & Light/Dark ANSI themes.
struct TerminalPanelView: View {
  let workingDirectory: URL?
  let onInsertToChat: ((String) -> Void)?

  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.colorScheme) private var colorScheme
  @StateObject private var controller = PTYTerminalController()

  private var resolvedDirectory: URL {
    if let workingDirectory, FileManager.default.fileExists(atPath: workingDirectory.path) {
      return workingDirectory
    }
    return FileManager.default.homeDirectoryForCurrentUser
  }

  private var workdirChanged: Bool {
    guard let runningDir = controller.runningDirectory else { return false }
    return runningDir.standardizedFileURL.path != resolvedDirectory.standardizedFileURL.path
  }

  private var shellDisplayName: String {
    URL(fileURLWithPath: controller.shellPath).lastPathComponent
  }

  private var terminalBackground: SwiftUI.Color {
    colorScheme == .dark
      ? SwiftUI.Color(red: 0x11 / 255.0, green: 0x13 / 255.0, blue: 0x18 / 255.0)
      : SwiftUI.Color(red: 0xFB / 255.0, green: 0xFB / 255.0, blue: 0xFC / 255.0)
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      headerBar
      Divider().opacity(0.55)

      ZStack {
        terminalBackground
        SwiftTermPTYRepresentable(
          controller: controller,
          directory: resolvedDirectory,
          isDark: colorScheme == .dark
        )
        .padding(.horizontal, 8)
        .padding(.top, 6)
        .padding(.bottom, 4)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)

      Divider().opacity(0.6)
      footerBar
    }
  }

  private var headerBar: some View {
    HStack(spacing: 6) {
      Circle()
        .fill(controller.isRunning ? ChatPalette.success : ChatPalette.tertiaryText)
        .frame(width: 6.5, height: 6.5)
      Text(verbatim: (resolvedDirectory.path as NSString).abbreviatingWithTildeInPath)
        .font(.system(size: 11, design: .monospaced))
        .foregroundStyle(ChatPalette.secondaryText)
        .lineLimit(1)
        .truncationMode(.middle)
        .help(resolvedDirectory.path)

      Spacer(minLength: 4)

      if let onInsertToChat {
        HeaderIconButton(
          systemImage: "arrow.uturn.left.circle",
          help: prefs.text("Insert selected terminal text into chat", zh: "将终端选中内容发送到对话输入框")
        ) {
          if let snippet = controller.selectedTextOrRecentBuffer(), !snippet.isEmpty {
            onInsertToChat("```\n\(snippet)\n```")
          }
        }
      }

      HeaderIconButton(
        systemImage: "arrow.clockwise",
        help: prefs.text("Restart shell", zh: "重启终端")
      ) {
        controller.restart(in: resolvedDirectory)
      }

      HeaderIconButton(
        systemImage: "macwindow",
        help: prefs.text("Open in Terminal.app", zh: "在系统终端中打开")
      ) {
        openInSystemTerminal(resolvedDirectory)
      }

      HeaderIconButton(
        systemImage: "trash",
        help: prefs.text("Clear screen", zh: "清屏")
      ) {
        controller.clearScreen()
      }
    }
    .padding(.horizontal, 10)
    .padding(.vertical, 5)
    .background(ChatPalette.canvas)
  }

  private var footerBar: some View {
    HStack(spacing: 8) {
      Text(verbatim: statusText)
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.secondaryText)
        .lineLimit(1)
        .truncationMode(.middle)
        .help(controller.runningDirectory?.path ?? resolvedDirectory.path)

      Spacer(minLength: 4)

      if workdirChanged {
        Button {
          controller.restart(in: resolvedDirectory)
        } label: {
          Text(verbatim: prefs.text("Switch cwd", zh: "切换目录"))
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(ChatPalette.warning)
        }
        .buttonStyle(.plain)
      }

      if controller.isRunning {
        Button {
          controller.terminate()
        } label: {
          Text(verbatim: prefs.text("Kill", zh: "终止"))
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(ChatPalette.hoverFill, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
        }
        .buttonStyle(.plain)
      } else {
        Button {
          controller.restart(in: resolvedDirectory)
        } label: {
          Text(verbatim: prefs.text("Restart", zh: "重启"))
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(SwiftUI.Color.accentColor)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(ChatPalette.accentSoft, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
        }
        .buttonStyle(.plain)
      }
    }
    .padding(.horizontal, 10)
    .frame(height: 28)
    .background(ChatPalette.canvas)
  }

  private var statusText: String {
    if controller.isRunning {
      let cwd = ((controller.runningDirectory ?? resolvedDirectory).path as NSString).abbreviatingWithTildeInPath
      return "\(shellDisplayName) · \(cwd)"
    }
    if let code = controller.exitCode {
      return prefs.text("Exited (\(code))", zh: "进程已退出（状态码 \(code)）")
    }
    return prefs.text("Starting shell…", zh: "正在启动终端…")
  }

  private func openInSystemTerminal(_ url: URL) {
    let terminalURL = URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app")
    let config = NSWorkspace.OpenConfiguration()
    NSWorkspace.shared.open([url], withApplicationAt: terminalURL, configuration: config) { _, _ in }
  }
}

// MARK: - Native AppKit PTY TerminalView backed by SwiftTerm.LocalProcess

final class DeepChatPTYTerminalView: TerminalView, TerminalViewDelegate, LocalProcessDelegate {
  private var process: LocalProcess!
  var onTitleChange: ((String) -> Void)?
  var onDirectoryChange: ((URL) -> Void)?
  var onProcessTerminated: ((Int32?) -> Void)?

  override init(frame: CGRect) {
    super.init(frame: frame)
    setup()
  }

  required init?(coder: NSCoder) {
    super.init(coder: coder)
    setup()
  }

  deinit {
    process?.terminate()
  }

  private func setup() {
    terminalDelegate = self
    process = LocalProcess(delegate: self)
  }

  override func viewDidMoveToWindow() {
    super.viewDidMoveToWindow()
    layer?.backgroundColor = nativeBackgroundColor.cgColor
    setNeedsDisplay(bounds)
  }

  func launch(executable: String, args: [String], environment: [String], execName: String, directory: String) {
    if process.running {
      process.terminate()
      process = LocalProcess(delegate: self)
    }
    process.startProcess(
      executable: executable,
      args: args,
      environment: environment,
      execName: execName,
      currentDirectory: directory
    )
  }

  func stopProcess() {
    process?.terminate()
  }

  // MARK: TerminalViewDelegate

  func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
    guard process.running else { return }
    var size = getWindowSize()
    _ = PseudoTerminalHelpers.setWinSize(masterPtyDescriptor: process.childfd, windowSize: &size)
  }

  func setTerminalTitle(source: TerminalView, title: String) {
    onTitleChange?(title)
  }

  func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {
    guard let directory, let url = URL(string: directory), url.isFileURL else { return }
    onDirectoryChange?(url)
  }

  func send(source: TerminalView, data: ArraySlice<UInt8>) {
    process.send(data: data)
  }

  func scrolled(source: TerminalView, position: Double) {}
  func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

  func clipboardCopy(source: TerminalView, content: Data) {
    if let str = String(bytes: content, encoding: .utf8) {
      let pb = NSPasteboard.general
      pb.clearContents()
      pb.writeObjects([str as NSString])
    }
  }

  // MARK: LocalProcessDelegate

  func processTerminated(_ source: LocalProcess, exitCode: Int32?) {
    onProcessTerminated?(exitCode)
  }

  func dataReceived(slice: ArraySlice<UInt8>) {
    feed(byteArray: slice)
  }

  func getWindowSize() -> winsize {
    let f = self.frame
    return winsize(
      ws_row: UInt16(max(terminal.rows, 1)),
      ws_col: UInt16(max(terminal.cols, 1)),
      ws_xpixel: UInt16(max(f.width, 0)),
      ws_ypixel: UInt16(max(f.height, 0))
    )
  }
}

// MARK: - SwiftTerm PTY Controller & NSViewRepresentable

@MainActor
final class PTYTerminalController: ObservableObject {
  @Published private(set) var isRunning = false
  @Published private(set) var exitCode: Int32?
  @Published private(set) var runningDirectory: URL?
  @Published private(set) var title = ""

  var shellPath: String {
    AppPreferences.resolvedCommandShellPath()
  }
  weak var terminalView: DeepChatPTYTerminalView?

  init() {}

  func attach(_ view: DeepChatPTYTerminalView, directory: URL, isDark: Bool) {
    self.terminalView = view
    view.onTitleChange = { [weak self] newTitle in
      Task { @MainActor in self?.title = newTitle }
    }
    view.onDirectoryChange = { [weak self] newDir in
      Task { @MainActor in self?.runningDirectory = newDir }
    }
    view.onProcessTerminated = { [weak self] code in
      Task { @MainActor in
        self?.isRunning = false
        self?.exitCode = code ?? 0
      }
    }
    applyTheme(to: view, isDark: isDark)
    if !isRunning && exitCode == nil {
      startShell(in: directory)
    }
  }

  private static func preferredTerminalFont(size: CGFloat) -> NSFont {
    let customCodeFont = UserDefaults.standard.string(forKey: "deepchat.mac.codeFontFamily")?
      .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    if !customCodeFont.isEmpty,
      let custom = NSFontManager.shared.font(withFamily: customCodeFont, traits: [], weight: 5, size: size)
        ?? NSFont(name: customCodeFont, size: size)
    {
      return custom
    }
    let candidates = [
      "MesloLGS Nerd Font Mono",
      "MesloLGS NF",
      "JetBrainsMono Nerd Font Mono",
      "JetBrainsMonoNFM-Regular",
      "FiraCode Nerd Font Mono",
      "Hack Nerd Font Mono",
      "CaskaydiaCove Nerd Font Mono",
    ]
    for name in candidates {
      if let font = NSFont(name: name, size: size) {
        return font
      }
    }
    if let family = NSFontManager.shared.availableFontFamilies.first(where: {
      $0.localizedCaseInsensitiveContains("Nerd Font Mono")
    }),
      let font = NSFontManager.shared.font(withFamily: family, traits: [], weight: 5, size: size)
    {
      return font
    }
    return NSFont.monospacedSystemFont(ofSize: size, weight: .regular)
  }

  func applyTheme(to view: DeepChatPTYTerminalView, isDark: Bool) {
    view.font = Self.preferredTerminalFont(size: 12.5)
    view.caretColor = isDark
      ? NSColor(srgbRed: 0.90, green: 0.91, blue: 0.92, alpha: 1)
      : NSColor(srgbRed: 0.12, green: 0.14, blue: 0.16, alpha: 1)
    view.selectedTextBackgroundColor = isDark
      ? NSColor(srgbRed: 0.23, green: 0.26, blue: 0.32, alpha: 1)
      : NSColor(srgbRed: 0.81, green: 0.85, blue: 0.89, alpha: 1)

    let bg: NSColor
    if isDark {
      bg = NSColor(srgbRed: 0x11 / 255.0, green: 0x13 / 255.0, blue: 0x18 / 255.0, alpha: 1)
      view.nativeBackgroundColor = bg
      view.nativeForegroundColor = NSColor(srgbRed: 0xE5 / 255.0, green: 0xE7 / 255.0, blue: 0xEB / 255.0, alpha: 1)
      view.installColors(Self.darkPalette)
    } else {
      bg = NSColor(srgbRed: 0xFB / 255.0, green: 0xFB / 255.0, blue: 0xFC / 255.0, alpha: 1)
      view.nativeBackgroundColor = bg
      view.nativeForegroundColor = NSColor(srgbRed: 0x1F / 255.0, green: 0x23 / 255.0, blue: 0x28 / 255.0, alpha: 1)
      view.installColors(Self.lightPalette)
    }
    view.wantsLayer = true
    view.layer?.backgroundColor = bg.cgColor
    view.setNeedsDisplay(view.bounds)
  }

  func startShell(in directory: URL) {
    guard let view = terminalView else { return }
    var envMap = ProcessInfo.processInfo.environment
    envMap["TERM"] = "xterm-256color"
    envMap["COLORTERM"] = "truecolor"
    envMap["TERM_PROGRAM"] = "DeepChat"
    if envMap["LANG"] == nil { envMap["LANG"] = "en_US.UTF-8" }
    let envList = envMap.map { "\($0.key)=\($0.value)" }
    let execName = "-" + URL(fileURLWithPath: shellPath).lastPathComponent
    runningDirectory = directory
    exitCode = nil
    isRunning = true
    view.launch(
      executable: shellPath,
      args: ["-l"],
      environment: envList,
      execName: execName,
      directory: directory.path
    )
    view.window?.makeFirstResponder(view)
  }

  func restart(in directory: URL) {
    terminalView?.stopProcess()
    terminalView?.getTerminal().resetToInitialState()
    isRunning = false
    exitCode = nil
    startShell(in: directory)
  }

  func terminate() {
    terminalView?.stopProcess()
    isRunning = false
  }

  func clearScreen() {
    guard let view = terminalView else { return }
    if isRunning {
      view.send(data: ArraySlice([0x0C]))
    } else {
      view.getTerminal().resetToInitialState()
    }
  }

  func selectedTextOrRecentBuffer() -> String? {
    guard let view = terminalView else { return nil }
    if let selected = view.getSelection(), !selected.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
      return selected.trimmingCharacters(in: .whitespacesAndNewlines)
    }
    let data = view.getTerminal().getBufferAsData()
    let raw = String(decoding: data, as: UTF8.self)
    let lines = raw.components(separatedBy: .newlines).suffix(25)
    let joined = lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    return joined.isEmpty ? nil : joined
  }

  // MARK: - Electron TerminalPanel.vue Exact ANSI Palettes

  private static func ansiColor(_ hex: UInt32) -> SwiftTerm.Color {
    let r = UInt16((hex >> 16) & 0xFF) * 257
    let g = UInt16((hex >> 8) & 0xFF) * 257
    let b = UInt16(hex & 0xFF) * 257
    return SwiftTerm.Color(red: r, green: g, blue: b)
  }

  private static let lightPalette: [SwiftTerm.Color] = [
    ansiColor(0x24292F), ansiColor(0xCF222E), ansiColor(0x116329), ansiColor(0x7D4E00),
    ansiColor(0x0969DA), ansiColor(0x8250DF), ansiColor(0x1B7C83), ansiColor(0x6E7781),
    ansiColor(0x57606A), ansiColor(0xA40E26), ansiColor(0x1A7F37), ansiColor(0x633C01),
    ansiColor(0x218BFF), ansiColor(0xA475F9), ansiColor(0x3192AA), ansiColor(0x8C959F),
  ]

  private static let darkPalette: [SwiftTerm.Color] = [
    ansiColor(0x1F2329), ansiColor(0xF87171), ansiColor(0x4ADE80), ansiColor(0xFBBF24),
    ansiColor(0x60A5FA), ansiColor(0xC084FC), ansiColor(0x22D3EE), ansiColor(0xD1D5DB),
    ansiColor(0x6B7280), ansiColor(0xFCA5A5), ansiColor(0x86EFAC), ansiColor(0xFDE68A),
    ansiColor(0x93C5FD), ansiColor(0xD8B4FE), ansiColor(0x67E8F9), ansiColor(0xF9FAFB),
  ]
}

private struct SwiftTermPTYRepresentable: NSViewRepresentable {
  let controller: PTYTerminalController
  let directory: URL
  let isDark: Bool

  func makeNSView(context: Context) -> DeepChatPTYTerminalView {
    let view = DeepChatPTYTerminalView(frame: CGRect(x: 0, y: 0, width: 460, height: 420))
    view.wantsLayer = true
    controller.attach(view, directory: directory, isDark: isDark)
    return view
  }

  func updateNSView(_ nsView: DeepChatPTYTerminalView, context: Context) {
    controller.applyTheme(to: nsView, isDark: isDark)
  }
}
