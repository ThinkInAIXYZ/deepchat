import AppKit

@main
@MainActor
final class FreefallKeyboardWindow: NSObject, NSApplicationDelegate {
  private var openedEditor = false
  private var clicks = 0
  private var animateNextClick = false
  private var window = NSWindow(contentRect: CGRect(x: 100, y: 140, width: 430, height: 200),
    styleMask: [.titled, .closable], backing: .buffered, defer: false)
  private let editor = NSTextView(frame: CGRect(x: 0, y: 0, width: 400, height: 200))
  private let decoration = NSView(frame: CGRect(x: 402, y: 155, width: 22, height: 22))
  private let alternate = NSTextField(frame: CGRect(x: 402, y: 10, width: 24, height: 30))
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

    let other = CommandLine.arguments.contains("--other-editor")
    window.title = other ? "Freefall concurrent editor" : "Freefall keyboard smoke test"
    if other { window.setFrameOrigin(CGPoint(x: 550, y: 140)) }
    window.contentView?.addSubview(editor)
    editor.insertionPointColor = .clear
    caret.wantsLayer = true
    caret.layer?.backgroundColor = NSColor.systemBlue.cgColor
    window.makeKeyAndOrderFront(nil)
    window.makeFirstResponder(other ? editor : nil)
    NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { event in
      if event.windowNumber == self.window.windowNumber {
        self.clicks += 1
        if self.animateNextClick {
          self.animateNextClick = false
          self.animatePatch(at: event.locationInWindow)
        }
      }
      return event
    }
    send("window \(window.windowNumber)")

    DispatchQueue.global().async {
      while let command = readLine() {
        DispatchQueue.main.async { self.handle(command) }
      }
    }
  }

  // Sample the helper's actual panel in WindowServer, including its order relative to this window.
  private func watchPointer(of helper: pid_t) async throws {
    var foreground = NSWorkspace.shared.frontmostApplication?.processIdentifier
    // The operator can use the physical mouse during this opt-in smoke. A position change
    // without any corresponding hardware movement would indicate a programmatic cursor warp.
    let movementEvents: [CGEventType] = [.mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged]
    func hardwareMoves() -> UInt64 {
      movementEvents.reduce(0) { $0 + UInt64(CGEventSource.counterForEventType(.hidSystemState, eventType: $1)) }
    }
    var previousMoves = hardwareMoves()
    var systemPointer = NSEvent.mouseLocation
    var positions: [CGFloat] = []
    var clickRings: [CGFloat] = []
    let clicksAtStart = clicks
    var keptFocus = true
    var keptPointer = true
    let until = ContinuousClock.now.advanced(by: .seconds(1))
    send("watching pointer")
    repeat {
      let rows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
      let above = rows.prefix { $0[kCGWindowNumber as String] as? Int != window.windowNumber }
      if above.count < rows.count, let panel = above.first(where: {
        $0[kCGWindowOwnerPID as String] as? pid_t == helper && $0[kCGWindowLayer as String] as? Int == 0
      }), let raw = panel[kCGWindowBounds as String] as? NSDictionary, let frame = CGRect(dictionaryRepresentation: raw) {
        if frame.width > 32 {
          if clicks > clicksAtStart { clickRings.append((frame.midX - window.frame.minX) / window.frame.width) }
        } else {
          positions.append((frame.minX + 2 - window.frame.minX) / window.frame.width)
        }
      }
      let currentApp = NSWorkspace.shared.frontmostApplication?.processIdentifier
      if currentApp != foreground {
        // An operator may switch to another application during sampling. Only consult elapsed
        // idle time from all hardware input combined; never inspect keyboard events or content.
        let idle = CGEventSource.secondsSinceLastEventType(.hidSystemState,
          eventType: CGEventType(rawValue: ~UInt32(0))!)
        keptFocus = keptFocus && idle < 0.5 && currentApp != helper && currentApp != getpid()
        foreground = currentApp
      }
      let location = NSEvent.mouseLocation
      let moves = hardwareMoves()
      if moves == previousMoves, location != systemPointer {
        // AppKit and the HID counter can publish a physical move on adjacent sampling ticks.
        keptPointer = keptPointer && movementEvents.contains {
          CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: $0) < 0.025
        }
      }
      previousMoves = moves
      systemPointer = location
      try await Task.sleep(for: .milliseconds(12))
    } while ContinuousClock.now < until
    let result: [String: Any] = ["positions": positions, "clickRings": clickRings, "keptFocus": keptFocus,
      "keptPointer": keptPointer, "reduceMotion": NSWorkspace.shared.accessibilityDisplayShouldReduceMotion]
    send(String(decoding: try JSONSerialization.data(withJSONObject: result), as: UTF8.self))
  }

  private func animatePatch(at point: CGPoint) {
    let patch = NSView(frame: CGRect(x: point.x - 32, y: point.y - 32, width: 64, height: 64))
    patch.wantsLayer = true
    let green = NSColor(srgbRed: 0, green: 1, blue: 0, alpha: 1).cgColor
    patch.layer?.backgroundColor = green
    window.contentView?.addSubview(patch)
    let transition = CABasicAnimation(keyPath: "backgroundColor")
    transition.fromValue = NSColor.black.cgColor
    transition.toValue = green
    transition.duration = 0.48
    patch.layer?.add(transition, forKey: "color")
  }

  private func handle(_ command: String) {
    if command.hasPrefix("watch-pointer "), let helper = pid_t(command.dropFirst("watch-pointer ".count)) {
      Task {
        do { try await watchPointer(of: helper) } catch { send("Pointer sampling failed: \(error)") }
      }
      return
    }
    switch command {
    case "read-text":
      send(Data(editor.string.utf8).base64EncodedString())
    case "decorate":
      decoration.wantsLayer = true
      decoration.layer?.backgroundColor = NSColor.systemOrange.cgColor
      window.contentView?.addSubview(decoration)
      window.displayIfNeeded()
      send("decorated")
    case "undecorate":
      decoration.removeFromSuperview()
      window.displayIfNeeded()
      send("decoration removed")
    case "animate-click":
      animateNextClick = true
      send("animation armed")
    case "click-count": send(String(clicks))
    case "change-text":
      editor.insertText("!", replacementRange: NSRange(location: editor.string.utf16.count, length: 0))
      send("text changed")
    case "change-selection":
      editor.setSelectedRange(NSRange(location: 0, length: 1))
      send("selection changed")
    case "change-focus":
      window.contentView?.addSubview(alternate)
      window.makeFirstResponder(alternate)
      send("focus changed")
    case "reset-editor":
      window.makeFirstResponder(editor)
      alternate.removeFromSuperview()
      decoration.removeFromSuperview()
      editor.string = ""
      window.displayIfNeeded()
      send("editor reset")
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
    if openedEditor {
      window.makeFirstResponder(editor)
      return
    }
    openedEditor = true
    // Replace the launcher after the entire shortcut arrives, before its follow-up capture.
    var monitor: Any?
    monitor = NSEvent.addLocalMonitorForEvents(matching: .flagsChanged) { event in
      guard !event.modifierFlags.contains(.command), let token = monitor else { return event }
      NSEvent.removeMonitor(token)
      monitor = nil
      let frame = self.window.contentRect(forFrameRect: self.window.frame)
      self.window.orderOut(nil)
      self.window = NSWindow(contentRect: frame, styleMask: self.window.styleMask,
        backing: .buffered, defer: false)
      self.window.title = "Freefall keyboard smoke editor"
      self.window.contentView?.addSubview(self.editor)
      self.window.makeKeyAndOrderFront(nil)
      self.window.makeFirstResponder(self.editor)
      return event
    }
  }
}
