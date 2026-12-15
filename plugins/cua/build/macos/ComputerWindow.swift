import AppKit
import CryptoKit
import ImageIO
import ScreenCaptureKit

enum ComputerUseError: String, Error {
  case recording, accessibility, inputMonitoring, unavailable, changed, ambiguousScroll, invalid, interrupted
  case graphemeTooLong = "type_text exceeds 20 UTF-16 code units in one grapheme"
}

struct IncompleteInputCleanup: Error {
  let cause: Error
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
  func checkIdentity(at point: CGPoint? = nil, scrolling: Bool = false, keyboard: Bool = false) throws {
    let single = point == nil && !keyboard
    let options: CGWindowListOption = single ? .optionIncludingWindow : .optionOnScreenOnly
    guard sameProcess,
      let windows = CGWindowListCopyWindowInfo(options, single ? id : kCGNullWindowID)
        as? [[String: Any]]
    else { throw ComputerUseError.changed }
    try Self.validate(windows, pid: pid, id: id, bounds: bounds, at: point, scrolling: scrolling, keyboard: keyboard)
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

  func capture() async throws -> (frame: ComputerFrame, image: Data) {
    guard CGPreflightScreenCaptureAccess() else { throw ComputerUseError.recording }
    try checkIdentity()
    let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
    guard let window = content.windows.first(where: { $0.windowID == id }),
      window.owningApplication?.processID == pid, window.frame == bounds
    else { throw ComputerUseError.unavailable }
    let filter = SCContentFilter(desktopIndependentWindow: window)
    let config = SCStreamConfiguration()
    let scale = min(CGFloat(filter.pointPixelScale), 1280 / max(bounds.width, bounds.height))
    config.width = max(1, Int((bounds.width * scale).rounded()))
    config.height = max(1, Int((bounds.height * scale).rounded()))
    if #available(macOS 14.2, *) { config.includeChildWindows = false }
    config.ignoreShadowsSingleWindow = true
    config.showsCursor = false
    config.shouldBeOpaque = true
    let raster = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
    try checkIdentity()
    guard let bytes = CFDataCreateMutable(nil, 0),
      let destination = CGImageDestinationCreateWithData(bytes, "public.jpeg" as CFString, 1, nil)
    else { throw ComputerUseError.unavailable }
    CGImageDestinationAddImage(destination, raster,
      [kCGImageDestinationLossyCompressionQuality: 0.88] as CFDictionary)
    guard CGImageDestinationFinalize(destination), CFDataGetLength(bytes) <= 1_048_576
    else { throw ComputerUseError.unavailable }
    let image = bytes as Data
    let frame = ComputerFrame(window: self, digest: SHA256.hash(data: image),
      width: raster.width, height: raster.height)
    return (frame, image)
  }

  /// Keyboard events are addressed to a process. Require one unambiguous focused window
  /// and the same non-secure control for the entire action.
  func keyboardFocus() throws -> AXUIElement {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 0.5)
    var focusedPID: pid_t = 0
    guard let focused = app.child(kAXFocusedUIElementAttribute),
      AXUIElementGetPid(focused, &focusedPID) == .success, focusedPID == pid,
      let role = focused.attribute(kAXRoleAttribute) as? String,
      !role.isEmpty, role != kAXSecureTextFieldSubrole,
      focused.attribute(kAXSubroleAttribute) as? String != kAXSecureTextFieldSubrole,
      let window = app.child(kAXFocusedWindowAttribute),
      let parent = focused.child(kAXWindowAttribute), CFEqual(parent, window),
      let windows = app.attribute(kAXWindowsAttribute) as? [AXUIElement]
    else { throw ComputerUseError.changed }
    try Self.validateFocus(windows.map(\.windowFrame), focused: windows.firstIndex { CFEqual($0, window) },
      bounds: bounds)
    return focused
  }

  static func validateFocus(_ frames: [CGRect?], focused: Int?, bounds: CGRect) throws {
    // An unreadable AX window could be the selected Quartz window. Do not discard it.
    guard let focused, !frames.contains(nil), frames.indices.filter({ frames[$0] == bounds }) == [focused]
    else { throw ComputerUseError.changed }
  }
}

private extension AXUIElement {
  func attribute(_ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(self, name as CFString, &value) == .success else { return nil }
    return value
  }

  func child(_ name: String) -> AXUIElement? {
    guard let value = attribute(name), CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
    return (value as! AXUIElement)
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

struct ComputerFrame: Sendable {
  let window: ComputerWindow
  let digest: SHA256.Digest
  let width: Int
  let height: Int

  @MainActor
  func apply(_ request: InputRequest) async throws -> Result<(frame: ComputerFrame, image: Data), Error>? {
    let input = try ComputerInput(request, windowID: window.id, bounds: window.bounds,
      width: width, height: height)
    guard AXIsProcessTrusted(), CGPreflightPostEventAccess()
    else { throw ComputerUseError.accessibility }
    guard CGPreflightListenEventAccess() else { throw ComputerUseError.inputMonitoring }
    let tap = try input.monitor()
    defer { withExtendedLifetime(input) { CFMachPortInvalidate(tap) } }
    func check() throws {
      guard !Task.isCancelled, !input.interrupted, CGEvent.tapIsEnabled(tap: tap),
        CGPreflightScreenCaptureAccess(), CGPreflightPostEventAccess()
      else { throw ComputerUseError.interrupted }
    }

    try check()
    let fresh = try await window.capture().frame
    guard fresh.width == width, fresh.height == height, fresh.digest == digest
    else { throw ComputerUseError.changed }

    var focus: AXUIElement?
    var delivered = 0
    func screenPoint(_ event: CGEvent) -> CGPoint {
      if event.type == .scrollWheel { return event.location }
      return CGPoint(x: window.bounds.minX + event.location.x, y: window.bounds.minY + event.location.y)
    }
    do {
      for event in input.events {
        try check()
        switch event.type {
        case .keyDown, .keyUp, .flagsChanged:
          if event.type == .keyDown || focus == nil {
            let current = try window.keyboardFocus()
            if let focus, !CFEqual(focus, current) { throw ComputerUseError.changed }
            focus = current
          }
          try window.checkIdentity(keyboard: true)
        default:
          try window.checkIdentity(at: screenPoint(event), scrolling: request.action == .scroll)
        }
        try check()
        event.postToPid(window.pid)
        delivered += 1
        if request.action == .drag, event.type == .leftMouseDown || event.type == .leftMouseDragged {
          try await Task.sleep(for: .milliseconds(event.type == .leftMouseDown ? 50 : 12))
        } else {
          await Task.yield()
        }
      }
    } catch let cause {
      do {
        for release in try input.releases(after: delivered) {
          guard window.sameProcess else { throw ComputerUseError.changed }
          if release.type == .leftMouseUp || release.type == .rightMouseUp {
            try window.checkMouseRelease(at: release.location)
          }
          release.postToPid(window.pid)
        }
      } catch {
        throw IncompleteInputCleanup(cause: cause)
      }
      throw cause
    }
    guard request.include_screenshot == true else { return nil }
    do {
      try await Task.sleep(for: .milliseconds(220))
      try check()
      let after = try await window.capture()
      try check()
      return .success(after)
    } catch {
      return .failure(error)
    }
  }
}
