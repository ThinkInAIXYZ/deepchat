import AppKit
import CryptoKit
import ImageIO
import ScreenCaptureKit

enum ComputerUseError: String, Error {
  case recording, accessibility, inputMonitoring, unavailable, changed, ambiguousScroll, invalid, interrupted
  case staleSnapshot, appearanceChanged, keyboardFocusChanged, editorChanged, userIntervened, previewExpired
  case graphemeTooLong = "type_text exceeds 20 UTF-16 code units in one grapheme"

  var guidance: String {
    switch self {
    case .staleSnapshot: return "The snapshot expired, was consumed, or belongs to a different target. Get a fresh window state."
    case .appearanceChanged: return "The window image changed since the snapshot. Inspect a fresh window state."
    case .keyboardFocusChanged: return "The same non-secure keyboard target could not be verified. Inspect a fresh window state and select the intended control."
    case .editorChanged: return "The observed editor content, selection or document could not be confirmed. Inspect the current insertion point before typing."
    case .changed: return "The target window or its ownership could not be verified. Inspect a fresh window state."
    case .userIntervened: return "Input in the target window conflicted with this action. Inspect the window after the user finishes there."
    case .interrupted: return "The request was interrupted. Wait for the user before continuing."
    case .inputMonitoring: return "Input monitoring is unavailable. Stop and check Input Monitoring access."
    case .recording: return "Screen capture is unavailable. Stop and check Screen Recording access."
    case .accessibility: return "Posting input is unavailable. Stop and check Accessibility access."
    case .previewExpired: return "The click preview expired."
    default: return "Verify state before any further input."
    }
  }
}

struct PartialInputDelivery: Error {
  let cause: Error
  let cleanupIncomplete: Bool
}

/// Pin both the window number and process start time. Never re-resolve an app by name.
struct ComputerWindow: Sendable {
  let id: CGWindowID
  let pid: pid_t
  private let launched: UInt64
  let title: String
  let bounds: CGRect

  init?(_ window: SCWindow) {
    guard let app = window.owningApplication, app.processID != getpid(),
      window.windowLayer == 0, window.isOnScreen, window.frame.width > 1, window.frame.height > 1,
      NSRunningApplication(processIdentifier: app.processID)?.activationPolicy == .regular,
      let start = Self.startTime(app.processID)
    else { return nil }
    pid = app.processID
    launched = start
    id = window.windowID
    title = [app.applicationName, window.title ?? "", "#\(id)"].filter { !$0.isEmpty }.joined(separator: " · ")
    bounds = window.frame
  }

  static func choices() async throws -> [Self] {
    guard CGPreflightScreenCaptureAccess() else {
      throw ComputerUseError.recording
    }
    let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
    return content.windows.compactMap(Self.init)
  }

  private static func startTime(_ pid: pid_t) -> UInt64? {
    var process = proc_bsdinfo()
    let bytes = Int32(MemoryLayout<proc_bsdinfo>.size)
    guard pid > 0, proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &process, bytes) == bytes,
      process.pbi_pid == UInt32(pid), process.pbi_start_tvsec > 0
    else { return nil }
    return process.pbi_start_tvsec * 1_000_000 + process.pbi_start_tvusec
  }

  var sameProcess: Bool { Self.startTime(pid) == launched }

  /// For a pointer event, also reject another window of this process covering the point.
  @discardableResult
  func checkIdentity(at point: CGPoint? = nil, scrolling: Bool = false, keyboard: Bool = false) throws -> [[String: Any]] {
    let single = point == nil && !keyboard
    let options: CGWindowListOption = single ? .optionIncludingWindow : .optionOnScreenOnly
    guard sameProcess,
      let windows = CGWindowListCopyWindowInfo(options, single ? id : kCGNullWindowID)
        as? [[String: Any]]
    else { throw ComputerUseError.changed }
    try Self.validate(windows, pid: pid, id: id, bounds: bounds, at: point, scrolling: scrolling, keyboard: keyboard)
    return windows
  }

  static func validate(_ windows: [[String: Any]], pid: pid_t, id: CGWindowID, bounds: CGRect,
    at point: CGPoint?, scrolling: Bool, keyboard: Bool = false) throws {
    let owned = windows.filter { $0[kCGWindowOwnerPID as String] as? pid_t == pid }
    // Scroll wheel events discard window-number fields. A process with two visible
    // windows could route the event to the other window even with a valid location.
    if scrolling, owned.contains(where: {
      $0[kCGWindowLayer as String] as? Int == 0 && $0[kCGWindowNumber as String] as? CGWindowID != id
    }) { throw ComputerUseError.ambiguousScroll }
    var found = false
    for row in owned {
      guard let raw = row[kCGWindowBounds as String] as? NSDictionary,
        let rect = CGRect(dictionaryRepresentation: raw)
      else { throw ComputerUseError.changed }
      if keyboard {
        if row[kCGWindowNumber as String] as? CGWindowID == id {
          found = rect == bounds && row[kCGWindowIsOnscreen as String] as? Bool == true
        } else if rect == bounds {
          throw ComputerUseError.changed
        }
        continue
      }
      if let point, !rect.contains(point) { continue }
      guard row[kCGWindowNumber as String] as? CGWindowID == id, rect == bounds,
        row[kCGWindowIsOnscreen as String] as? Bool == true
      else { throw ComputerUseError.changed }
      return
    }
    guard found else { throw ComputerUseError.changed }
  }

  // The release is window-local. Only the original window may receive it, even after a move.
  func checkMouseRelease(at local: CGPoint) throws {
    guard sameProcess,
      let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]]
    else { throw ComputerUseError.changed }
    try Self.validateRelease(windows, pid: pid, id: id, local: local)
  }

  static func validateRelease(_ windows: [[String: Any]], pid: pid_t, id: CGWindowID, local: CGPoint) throws {
    guard let target = windows.first(where: {
      $0[kCGWindowNumber as String] as? CGWindowID == id && $0[kCGWindowOwnerPID as String] as? pid_t == pid
    }), let raw = target[kCGWindowBounds as String] as? NSDictionary,
      let current = CGRect(dictionaryRepresentation: raw)
    else { throw ComputerUseError.changed }
    let point = CGPoint(x: current.minX + local.x, y: current.minY + local.y)
    try validate(windows, pid: pid, id: id, bounds: current, at: point, scrolling: false)
  }

  private func captureRaster(maxDimension: CGFloat, captureFocus: Bool, captureTextState: Bool) async throws
    -> (raster: CGImage, title: String?, focus: KeyboardFocus?) {
    guard CGPreflightScreenCaptureAccess() else { throw ComputerUseError.recording }
    try checkIdentity()
    let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
    guard let window = content.windows.first(where: { $0.windowID == id }),
      window.owningApplication?.processID == pid, window.frame == bounds
    else { throw ComputerUseError.unavailable }
    let filter = SCContentFilter(desktopIndependentWindow: window)
    let config = SCStreamConfiguration()
    let scale = min(CGFloat(filter.pointPixelScale), maxDimension / max(bounds.width, bounds.height))
    config.width = max(1, Int((bounds.width * scale).rounded()))
    config.height = max(1, Int((bounds.height * scale).rounded()))
    if #available(macOS 14.2, *) { config.includeChildWindows = false }
    config.ignoreShadowsSingleWindow = true
    config.showsCursor = false
    config.shouldBeOpaque = true
    let focusBefore = captureFocus ? (try? keyboardFocus(captureTextState: captureTextState)) : nil
    let raster = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
    try checkIdentity()
    let focusAfter = captureFocus ? (try? keyboardFocus(captureTextState: captureTextState)) : nil
    let capturedFocus: KeyboardFocus? =
      if let before = focusBefore, let after = focusAfter, before.matches(after),
        before.textState == after.textState { after } else { nil }
    return (raster, window.title, capturedFocus)
  }

  func capture(captureFocus: Bool = true, captureTextState: Bool = true, confirmAfterInput: Bool = false)
    async throws -> (frame: ComputerFrame, image: Data) {
    let (raster, title, focus) = try await captureRaster(maxDimension: 1280,
      captureFocus: captureFocus, captureTextState: captureTextState)
    guard let bytes = CFDataCreateMutable(nil, 0),
      let destination = CGImageDestinationCreateWithData(bytes, "public.jpeg" as CFString, 1, nil)
    else { throw ComputerUseError.unavailable }
    CGImageDestinationAddImage(destination, raster,
      [kCGImageDestinationLossyCompressionQuality: 0.88] as CFDictionary)
    guard CGImageDestinationFinalize(destination), CFDataGetLength(bytes) <= 1_048_576
    else { throw ComputerUseError.unavailable }
    let image = bytes as Data
    var observedTitle = title
    if confirmAfterInput {
      // Focus reads can outlast a window move or document switch. Keep the new image only for the
      // original window, and allow click feedback only when the title also survived capture.
      let current = try checkIdentity().first?[kCGWindowName as String] as? String
      if current != title { observedTitle = nil }
    }
    let frame = ComputerFrame(window: self, image: image, windowTitle: observedTitle,
      width: raster.width, height: raster.height, focus: focus)
    return (frame, image)
  }

  @MainActor
  func captureAfterInput(x: Int?, y: Int?, width: Int, height: Int, captureFocus: Bool = true,
    check: () throws -> Void) async throws -> (frame: ComputerFrame, image: Data) {
    var sample: (() async throws -> MotionSample)?
    if let x, let y {
      let center = CGPoint(x: (CGFloat(x) + 0.5) / CGFloat(width), y: (CGFloat(y) + 0.5) / CGFloat(height))
      sample = { try await self.sampleMotion(around: center) }
    }
    return try await ComputerFrame.captureAfterInput(check: check, sample: sample) {
      try await capture(captureFocus: captureFocus, confirmAfterInput: true)
    }
  }

  // Intermediate samples stay in memory. Read editor state and encode the JPEG only for the final image.
  private func sampleMotion(around center: CGPoint) async throws -> MotionSample {
    let (raster, title, _) = try await captureRaster(maxDimension: 320, captureFocus: false, captureTextState: false)
    return try MotionSample(raster, around: center, title: title)
  }

  struct TextState: Equatable {
    let digest: SHA256.Digest
    let selection: NSRange
    let document: String?
    let windowTitle: String?
  }

  struct KeyboardFocus: @unchecked Sendable {
    let element: AXUIElement
    let role: String
    let subrole: String?
    let textState: TextState?

    func matches(_ other: Self) -> Bool {
      role == other.role && subrole == other.subrole && CFEqual(element, other.element)
    }
  }

  /// Resolve a numberless keyboard event from this process's tap without reading its keys or text.
  func receivesKeyboardInput() -> Bool {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 0.1)
    guard let focused = app.child(kAXFocusedWindowAttribute) else { return false }
    AXUIElementSetMessagingTimeout(focused, 0.1)
    return focused.windowFrame == bounds && (try? checkIdentity(keyboard: true)) != nil
  }

  /// Keyboard events are addressed to a process. Require one unambiguous focused window
  /// and the same non-secure control for the entire action.
  func keyboardFocus(forDispatch: Bool = false, captureTextState: Bool = false) throws -> KeyboardFocus {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 0.5)
    var focusedPID: pid_t = 0
    guard let focused = app.child(kAXFocusedUIElementAttribute) else {
      throw ComputerUseError.keyboardFocusChanged
    }
    AXUIElementSetMessagingTimeout(focused, 0.5)
    guard AXUIElementGetPid(focused, &focusedPID) == .success, focusedPID == pid,
      let window = app.child(kAXFocusedWindowAttribute),
      CFEqual(focused, window) || focused.child(kAXWindowAttribute).map({ CFEqual($0, window) }) == true,
      let windows = app.attribute(kAXWindowsAttribute) as? [AXUIElement],
      let focusedIndex = windows.firstIndex(where: { CFEqual($0, window) })
    else { throw ComputerUseError.keyboardFocusChanged }
    var frames: [CGRect?] = []
    frames.reserveCapacity(windows.count)
    for item in windows {
      AXUIElementSetMessagingTimeout(item, 0.5)
      guard let frame = item.windowFrame else { throw ComputerUseError.keyboardFocusChanged }
      frames.append(frame)
    }
    try Self.validateFocus(frames, focused: focusedIndex, bounds: bounds)
    guard let role = focused.attribute(kAXRoleAttribute) as? String,
      !role.isEmpty, role != kAXSecureTextFieldSubrole,
      !CFEqual(focused, window) || role == kAXWindowRole
    else { throw ComputerUseError.keyboardFocusChanged }
    let subrole = try Self.validateSubrole(focused.rawAttribute(kAXSubroleAttribute))
    let textState = captureTextState && [kAXTextAreaRole, kAXTextFieldRole].contains(role)
      ? focused.textState(in: window) : nil
    if forDispatch { try checkIdentity(keyboard: true) }
    guard let currentWindow = app.child(kAXFocusedWindowAttribute), CFEqual(currentWindow, window),
      let current = app.child(kAXFocusedUIElementAttribute), CFEqual(current, focused)
    else { throw ComputerUseError.keyboardFocusChanged }
    return KeyboardFocus(element: current, role: role, subrole: subrole, textState: textState)
  }

  static func validateSubrole(_ lookup: (status: AXError, value: CFTypeRef?)) throws -> String? {
    switch lookup.status {
    case .success:
      guard let subrole = lookup.value as? String, subrole != kAXSecureTextFieldSubrole else {
        throw ComputerUseError.keyboardFocusChanged
      }
      return subrole
    case .attributeUnsupported, .noValue:
      return nil
    default:
      throw ComputerUseError.keyboardFocusChanged
    }
  }

  static func validateFocus(_ frames: [CGRect?], focused: Int?, bounds: CGRect) throws {
    // An unreadable AX window could be the selected Quartz window. Do not discard it.
    guard let focused, !frames.contains(nil), frames.indices.filter({ frames[$0] == bounds }) == [focused]
    else { throw ComputerUseError.keyboardFocusChanged }
  }
}

private extension AXUIElement {
  func rawAttribute(_ name: String) -> (status: AXError, value: CFTypeRef?) {
    var value: CFTypeRef?
    let status = AXUIElementCopyAttributeValue(self, name as CFString, &value)
    return (status, value)
  }

  func attribute(_ name: String) -> CFTypeRef? {
    let result = rawAttribute(name)
    guard result.status == .success else { return nil }
    return result.value
  }

  func child(_ name: String) -> AXUIElement? {
    guard let value = attribute(name), CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
    return (value as! AXUIElement)
  }

  // Only called for an identified, non-secure text control. Keep the fingerprint in memory
  // for this snapshot. Very large documents and multi-selection editors use visual verification.
  func textState(in window: AXUIElement) -> ComputerWindow.TextState? {
    guard let count = attribute(kAXNumberOfCharactersAttribute) as? Int, (0...65_536).contains(count),
      let value = attribute(kAXValueAttribute) as? String, value.utf16.count == count,
      let selection = attribute(kAXSelectedTextRangeAttribute),
      CFGetTypeID(selection) == AXValueGetTypeID() else { return nil }
    let ranges = rawAttribute(kAXSelectedTextRangesAttribute)
    switch ranges.status {
    case .success: guard (ranges.value as? [Any])?.count == 1 else { return nil }
    case .attributeUnsupported, .noValue: break
    default: return nil
    }
    var range = CFRange()
    guard AXValueGetValue(selection as! AXValue, .cfRange, &range),
      (0...count).contains(range.location), (0...(count - range.location)).contains(range.length)
    else { return nil }
    return ComputerWindow.TextState(digest: SHA256.hash(data: Data(value.utf8)),
      selection: NSRange(location: range.location, length: range.length),
      document: window.attribute(kAXDocumentAttribute) as? String,
      windowTitle: window.attribute(kAXTitleAttribute) as? String)
  }

  var windowFrame: CGRect? {
    var rect = CGRect.zero
    guard let position = attribute(kAXPositionAttribute), CFGetTypeID(position) == AXValueGetTypeID(),
      let size = attribute(kAXSizeAttribute), CFGetTypeID(size) == AXValueGetTypeID(),
      AXValueGetValue(position as! AXValue, .cgPoint, &rect.origin),
      AXValueGetValue(size as! AXValue, .cgSize, &rect.size)
    else { return nil }
    return rect
  }
}

/// A coarse visual comparison only for choosing when to take a follow-up observation.
struct MotionSample {
  private let title: String?
  private let size: CGSize
  private let pixels: [UInt8]

  init(_ image: CGImage, around center: CGPoint, title: String?) throws {
    self.title = title
    size = CGSize(width: image.width, height: image.height)
    let frame = CGRect(origin: .zero, size: size)
    let width = min(96, size.width * 0.6), height = min(96, size.height * 0.6)
    let region = CGRect(x: center.x * size.width - width / 2, y: center.y * size.height - height / 2,
      width: width, height: height).integral.intersection(frame)
    guard let crop = image.cropping(to: region) else { throw ComputerUseError.unavailable }
    let side = 48
    var grayscale = [UInt8](repeating: 0, count: side * side)
    try grayscale.withUnsafeMutableBytes { raw in
      guard let context = CGContext(data: raw.baseAddress, width: side, height: side,
        bitsPerComponent: 8, bytesPerRow: side, space: CGColorSpaceCreateDeviceGray(),
        bitmapInfo: CGImageAlphaInfo.none.rawValue) else { throw ComputerUseError.unavailable }
      context.interpolationQuality = .medium
      context.draw(crop, in: CGRect(x: 0, y: 0, width: side, height: side))
    }
    pixels = grayscale
  }

  func resembles(_ other: Self) -> Bool {
    guard title == other.title, size == other.size else { return false }
    var difference = 0
    for i in pixels.indices {
      difference += abs(Int(pixels[i]) - Int(other.pixels[i]))
      if difference > pixels.count { return false }
    }
    return true
  }
}

struct ComputerFrame: Sendable {
  let window: ComputerWindow
  let image: Data
  let windowTitle: String?
  let width: Int
  let height: Int
  let focus: ComputerWindow.KeyboardFocus?

  /// A distant repaint may coexist with an unchanged click destination. Require every pixel of
  /// the destination tile and its eight neighbors to match, and bound changes elsewhere to 1/8
  /// of the frame. Decoding is only necessary when the two bounded JPEGs differ.
  static func sameClickRegion(_ observed: Data, _ current: Data, width: Int, height: Int,
    x: Int, y: Int, tile: Int) -> Bool {
    guard (1...1280).contains(width), (1...1280).contains(height), (0..<width).contains(x),
      (0..<height).contains(y), tile > 0, let color = CGColorSpace(name: CGColorSpace.sRGB)
    else { return false }
    let stride = width * 4
    func pixels(_ jpeg: Data) -> Data? {
      guard let source = CGImageSourceCreateWithData(jpeg as CFData, nil),
        let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
        image.width == width, image.height == height else { return nil }
      var data = Data(count: stride * height)
      let drawn = data.withUnsafeMutableBytes { raw in
        guard let ctx = CGContext(data: raw.baseAddress, width: width, height: height,
          bitsPerComponent: 8, bytesPerRow: stride, space: color,
          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return true
      }
      return drawn ? data : nil
    }
    guard let left = pixels(observed), let right = pixels(current) else { return false }
    return left.withUnsafeBytes { a in right.withUnsafeBytes { b in
      var changedArea = 0
      for top in Swift.stride(from: 0, to: height, by: tile) {
        let bottom = min(top + tile, height)
        for start in Swift.stride(from: 0, to: width, by: tile) {
          let columns = min(tile, width - start)
          let changed = (top..<bottom).contains { row in
            let offset = row * stride + start * 4
            return memcmp(a.baseAddress! + offset, b.baseAddress! + offset, columns * 4) != 0
          }
          if changed {
            if abs(start / tile - x / tile) <= 1, abs(top / tile - y / tile) <= 1 { return false }
            changedArea += columns * (bottom - top)
            if changedArea > width * height / 8 { return false }
          }
        }
      }
      return true
    } }
  }

  static func validateCapturedFocus<T>(captured: T?, current: T?, matches: (T, T) -> Bool) throws {
    guard let captured, let current, matches(captured, current) else {
      throw ComputerUseError.keyboardFocusChanged
    }
  }

  @MainActor
  func apply(_ request: InputRequest, recordClick: (ComputerInput.Monitor) -> Void) async throws
    -> Result<(frame: ComputerFrame, image: Data), Error>? {
    let cursor = AgentCursor.shared
    var delivered = 0
    defer { if delivered == 0 { cursor.hide() } }
    let input = try ComputerInput(request, windowID: window.id, bounds: window.bounds,
      width: width, height: height, receivesKeyboardInput: { [window] in window.receivesKeyboardInput() })
    guard AXIsProcessTrusted(), CGPreflightPostEventAccess()
    else { throw ComputerUseError.accessibility }
    guard CGPreflightListenEventAccess() else { throw ComputerUseError.inputMonitoring }
    let monitor = try input.monitor()
    var retainedForPreview = false
    defer { if !retainedForPreview { monitor.stop() } }

    try monitor.check()
    let isKeyboard = [.type, .press, .hotkey].contains(request.action)
    func screenPoint(_ event: CGEvent) -> CGPoint {
      if event.type == .scrollWheel { return event.location }
      return CGPoint(x: window.bounds.minX + event.location.x, y: window.bounds.minY + event.location.y)
    }
    if !isKeyboard, let first = input.events.first {
      let point = screenPoint(first)
      try window.checkIdentity(at: point, scrolling: request.action == .scroll)
      try await cursor.move(to: point, windowID: window.id, bounds: window.bounds) {
        try monitor.check()
        try window.checkIdentity()
      }
    }
    // AppKit can make the window itself first responder for menu shortcuts. Text and
    // plain keys still need a verified child control to receive them.
    if isKeyboard, focus?.role == kAXWindowRole, !input.isCommandShortcut {
      throw ComputerUseError.keyboardFocusChanged
    }
    let textState = request.action == .type ? focus?.textState : nil
    if textState == nil {
      // For coordinate actions, shortcuts and opaque editors the observed pixels are the evidence.
      // Give a blinking caret time to return to the captured phase for keyboard input.
      let deadline = ContinuousClock.now.advanced(by: .seconds(1))
      while true {
        let fresh = try await window.capture(captureFocus: isKeyboard, captureTextState: false).frame
        try monitor.check()
        guard fresh.width == width, fresh.height == height else { throw ComputerUseError.appearanceChanged }
        if isKeyboard {
          try Self.validateCapturedFocus(captured: focus, current: fresh.focus) { $0.matches($1) }
        }
        if fresh.image == image { break }
        if [.click, .doubleClick, .rightClick].contains(request.action), let x = request.x, let y = request.y,
          let windowTitle, !windowTitle.isEmpty, fresh.windowTitle == windowTitle,
          Self.sameClickRegion(image, fresh.image, width: width, height: height, x: x, y: y,
            tile: max(64, Int(ceil(64 * CGFloat(width) / window.bounds.width)))) { break }
        guard isKeyboard, ContinuousClock.now < deadline else { throw ComputerUseError.appearanceChanged }
        try await Task.sleep(for: .milliseconds(125))
        try monitor.check()
      }
    }

    var releasing = false
    do {
      for event in input.events {
        try monitor.check()
        switch event.type {
        case .keyDown, .keyUp, .flagsChanged:
          if request.action == .type || event.type == .keyDown || !releasing {
            // Typing goes to the editor. Changes to unrelated chrome, other windows and the
            // caret's blink phase do not change a verified insertion point.
            let verifyText = delivered == 0 && textState != nil
            let current = try window.keyboardFocus(forDispatch: true, captureTextState: verifyText)
            try Self.validateCapturedFocus(captured: focus, current: current) { $0.matches($1) }
            if verifyText, current.textState != textState { throw ComputerUseError.editorChanged }
          } else {
            try window.checkIdentity(keyboard: true)
          }
          if request.action != .type, event.type == .keyDown {
            releasing = true
          }
        default:
          try window.checkIdentity(at: screenPoint(event), scrolling: request.action == .scroll)
        }
        try monitor.check()
        event.postToPid(window.pid)
        delivered += 1
        switch event.type {
        case .keyDown, .leftMouseDown, .rightMouseDown, .leftMouseDragged, .scrollWheel:
          let click = [.click, .doubleClick, .rightClick].contains(request.action)
          cursor.show(at: isKeyboard ? nil : screenPoint(event), windowID: window.id, bounds: window.bounds,
            click: click) {
            !input.interrupted && (try? window.checkIdentity()) != nil
          }
        default: break
        }
        if request.action == .drag, event.type == .leftMouseDown || event.type == .leftMouseDragged {
          try await Task.sleep(for: .milliseconds(event.type == .leftMouseDown ? 50 : 12))
        } else {
          await Task.yield()
        }
      }
    } catch let cause {
      cursor.hide()
      do {
        for release in try input.releases(after: delivered) {
          guard window.sameProcess else { throw ComputerUseError.changed }
          if release.type == .leftMouseUp || release.type == .rightMouseUp {
            try window.checkMouseRelease(at: release.location)
          }
          release.postToPid(window.pid)
        }
      } catch {
        throw PartialInputDelivery(cause: cause, cleanupIncomplete: true)
      }
      if delivered > 0 { throw PartialInputDelivery(cause: cause, cleanupIncomplete: false) }
      throw cause
    }
    guard request.include_screenshot == true else {
      if Task.isCancelled || input.interrupted { cursor.hide() }
      if request.action == .click, (try? monitor.check()) != nil {
        recordClick(monitor)
        retainedForPreview = true
      }
      return nil
    }
    do {
      let after = try await window.captureAfterInput(x: request.x2 ?? request.x, y: request.y2 ?? request.y,
        width: width, height: height, check: monitor.check)
      return .success(after)
    } catch {
      cursor.hide()
      return .failure(error)
    }
  }

  @MainActor
  static func captureAfterInput<Value>(clock: some Clock<Duration> = ContinuousClock(),
    check: () throws -> Void, sample: (() async throws -> MotionSample)? = nil,
    capture: () async throws -> Value) async throws -> Value {
    if let sample {
      let deadline = clock.now.advanced(by: .milliseconds(750))
      try await clock.sleep(for: .milliseconds(120))
      var previous: MotionSample?
      var quietIntervals = 0
      // Allow time for a menu or scrolling animation to start. A busy window still yields a fresh observation.
      while clock.now < deadline {
        try check()
        let current = try await sample()
        try check()
        quietIntervals = previous.map { current.resembles($0) } == true ? quietIntervals + 1 : 0
        if quietIntervals >= 2 || clock.now.advanced(by: .milliseconds(90)) >= deadline { break }
        previous = current
        try await clock.sleep(for: .milliseconds(90))
      }
    } else {
      try await clock.sleep(for: .milliseconds(220))
    }
    try check()
    let value = try await capture()
    try check()
    return value
  }
}
