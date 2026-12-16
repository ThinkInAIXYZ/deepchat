import AppKit

@main
@MainActor
final class FreefallKeyboardWindow: NSObject, NSApplicationDelegate, NSTextViewDelegate {
  private let window = NSWindow(contentRect: CGRect(x: 100, y: 140, width: 430, height: 200),
    styleMask: [.titled, .closable], backing: .buffered, defer: false)
  private let editor = NSTextView(frame: CGRect(x: 0, y: 0, width: 430, height: 200))
  private let caret = NSView(frame: CGRect(x: 55, y: 61, width: 1, height: 12))

  static func main() {
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    let fixture = FreefallKeyboardWindow()
    app.delegate = fixture
    withExtendedLifetime(fixture) { app.run() }
  }

  private func send(_ line: String) {
    FileHandle.standardOutput.write(Data("\(line)\n".utf8))
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    let file = NSMenuItem()
    file.submenu = NSMenu(title: "File")
    let new = NSMenuItem(title: "New", action: #selector(newDocument), keyEquivalent: "n")
    new.target = self
    file.submenu?.addItem(new)
    let menu = NSMenu()
    menu.addItem(file)
    NSApp.mainMenu = menu

    window.title = "Freefall keyboard smoke test"
    window.contentView?.addSubview(editor)
    editor.delegate = self
    editor.insertionPointColor = .clear
    caret.wantsLayer = true
    caret.layer?.backgroundColor = NSColor.systemBlue.cgColor
    window.makeKeyAndOrderFront(nil)
    window.makeFirstResponder(nil)
    send("window \(window.windowNumber)")

    DispatchQueue.global().async {
      while let command = readLine() {
        DispatchQueue.main.async { self.handle(command) }
      }
    }
  }

  private func handle(_ command: String) {
    switch command {
    case "show":
      window.contentView?.addSubview(caret, positioned: .above, relativeTo: editor)
      window.displayIfNeeded()
      send("caret shown")
    case "blink":
      DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(400)) {
        self.caret.removeFromSuperview()
        self.window.displayIfNeeded()
        self.send("caret hidden")
      }
    default: break
    }
  }

  @objc private func newDocument() {
    send(caret.superview == nil ? "new document" : "unexpected input while changed")
    editor.string = ""
    window.makeFirstResponder(editor)
  }

  func textDidChange(_ notification: Notification) {
    if editor.string == "Freefall 临时测试中文笔记" { send("text confirmed") }
  }
}
