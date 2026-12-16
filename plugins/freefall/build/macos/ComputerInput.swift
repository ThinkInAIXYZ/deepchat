import AppKit
import Carbon.HIToolbox
import os

/// One approved action. Build all events before delivering any of them.
final class ComputerInput: @unchecked Sendable {
  /// Dedicated run loop so synchronous AX/Quartz calls on the main actor cannot starve interrupt observation.
  final class Monitor {
    private let tap: CFMachPort
    private let runLoop: CFRunLoop
    private let stopped = DispatchSemaphore(value: 0)
    private let stopping = OSAllocatedUnfairLock(initialState: false)
    private let owner: ComputerInput
    private var previewDeadline: ContinuousClock.Instant?
    private var expiry: Task<Void, Never>?

    static let monitoredEventTypes: [CGEventType] = [
      .keyDown, .keyUp, .flagsChanged,
      .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp,
      .leftMouseDragged, .rightMouseDragged, .otherMouseDragged, .scrollWheel
    ]

    init(owner: ComputerInput) throws {
      self.owner = owner
      let mask = Self.monitoredEventTypes.reduce(CGEventMask(0)) { $0 | (1 << $1.rawValue) }
      let ready = DispatchSemaphore(value: 0)
      let signaled = OSAllocatedUnfairLock(initialState: false)
      func signalReady() {
        let shouldSignal = signaled.withLock { already in
          if already { return false }
          already = true
          return true
        }
        if shouldSignal { ready.signal() }
      }
      let created = OSAllocatedUnfairLock<(tap: CFMachPort?, runLoop: CFRunLoop?)>(initialState: (nil, nil))
      let stopped = self.stopped
      let stopping = self.stopping
      let thread = Thread {
        let loop = CFRunLoopGetCurrent()!
        // WindowServer has already routed events to this process. Input in another app is unrelated.
        guard let tap = CGEvent.tapCreateForPid(pid: owner.targetPID, place: .tailAppendEventTap,
          options: .listenOnly, eventsOfInterest: mask, callback: { _, type, event, context in
            if let context {
              Unmanaged<ComputerInput>.fromOpaque(context).takeUnretainedValue().observe(type, event)
            }
            return Unmanaged.passUnretained(event)
          }, userInfo: Unmanaged.passUnretained(owner).toOpaque()),
          let source = CFMachPortCreateRunLoopSource(nil, tap, 0)
        else {
          signalReady()
          stopped.signal()
          return
        }
        CFRunLoopAddSource(loop, source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        created.withLock { $0 = (tap, loop) }
        CFRunLoopPerformBlock(loop, CFRunLoopMode.commonModes.rawValue) {
          signalReady()
        }
        CFRunLoopRun()
        if !stopping.withLock({ $0 }) {
          owner.interrupt(with: .inputMonitoring)
        }
        CGEvent.tapEnable(tap: tap, enable: false)
        CFRunLoopRemoveSource(loop, source, .commonModes)
        CFMachPortInvalidate(tap)
        signalReady()
        stopped.signal()
      }
      thread.name = "deepchat.freefall.input-monitor"
      thread.qualityOfService = .userInteractive
      thread.start()
      ready.wait()
      let result = created.withLock { $0 }
      guard let tap = result.tap, let runLoop = result.runLoop else {
        stopped.wait()
        throw ComputerUseError.inputMonitoring
      }
      self.tap = tap
      self.runLoop = runLoop
    }

    @MainActor
    func check() throws {
      if Task.isCancelled { throw ComputerUseError.interrupted }
      if let reason = owner.interruptionReason { throw reason }
      if let previewDeadline, ContinuousClock.now >= previewDeadline { throw ComputerUseError.previewExpired }
      guard CGEvent.tapIsEnabled(tap: tap) else { throw ComputerUseError.inputMonitoring }
      guard CGPreflightScreenCaptureAccess() else { throw ComputerUseError.recording }
      guard CGPreflightPostEventAccess() else { throw ComputerUseError.accessibility }
    }

    @MainActor
    func stopAfterPreviewDeadline(_ deadline: ContinuousClock.Instant) {
      previewDeadline = deadline
      // The host may never request its preview. Release the event tap even if the helper stays idle.
      expiry = Task { [weak self] in
        do { try await Task.sleep(until: deadline, clock: .continuous) } catch { return }
        self?.stop()
      }
    }

    func stop() {
      let shouldStop = stopping.withLock { already in
        if already { return false }
        already = true
        return true
      }
      guard shouldStop else { return }
      // Disable the tap on its own thread after the loop stops. Disabling it here can enqueue
      // tapDisabledByUserInput in the live callback and invalidate successful input feedback.
      let loop = runLoop
      CFRunLoopPerformBlock(loop, CFRunLoopMode.commonModes.rawValue) {
        CFRunLoopStop(loop)
      }
      CFRunLoopWakeUp(loop)
      CFRunLoopStop(loop)
      stopped.wait()
    }

    deinit {
      expiry?.cancel()
      stop()
    }
  }

  private(set) var events: [CGEvent] = []
  private(set) var isCommandShortcut = false
  private let interruptState = OSAllocatedUnfairLock<ComputerUseError?>(initialState: nil)
  private let targetPID: pid_t
  private let windowID: CGWindowID
  private let receivesKeyboardInput: @Sendable () -> Bool
  var interruptionReason: ComputerUseError? { interruptState.withLock { $0 } }
  var interrupted: Bool { interruptionReason != nil }
  private let action: InputRequest.Action
  private let tag = Int64.random(in: 1...Int64.max)

  @MainActor
  init(_ request: InputRequest, windowID: CGWindowID, bounds: CGRect, width: Int, height: Int,
    receivesKeyboardInput: @escaping @Sendable () -> Bool) throws {
    guard let pid = request.pid, pid > 0, windowID != kCGNullWindowID, !bounds.isEmpty, width > 0, height > 0,
      let source = CGEventSource(stateID: .privateState)
    else { throw ComputerUseError.invalid }
    targetPID = pid
    self.windowID = windowID
    self.receivesKeyboardInput = receivesKeyboardInput
    action = request.action
    source.userData = tag
    source.localEventsSuppressionInterval = 0

    func point(_ x: Int?, _ y: Int?) throws -> CGPoint {
      guard let x, let y, (0..<width).contains(x), (0..<height).contains(y)
      else { throw ComputerUseError.invalid }
      // Both coordinate systems start at the top left. Aim at the pixel center.
      return CGPoint(x: bounds.minX + (CGFloat(x) + 0.5) * bounds.width / CGFloat(width),
        y: bounds.minY + (CGFloat(y) + 0.5) * bounds.height / CGFloat(height))
    }

    func mouse(_ type: NSEvent.EventType, at location: CGPoint, clicks: Int = 0) throws {
      // A PID-targeted CGEvent alone arrives with windowNumber 0. Give AppKit the
      // destination window and preserve its local point when bridging to Quartz.
      let local = CGPoint(x: location.x - bounds.minX, y: location.y - bounds.minY)
      let point = CGPoint(x: local.x, y: CGDisplayBounds(CGMainDisplayID()).height - local.y)
      guard let event = NSEvent.mouseEvent(with: type, location: point, modifierFlags: [],
        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: Int(windowID), context: nil,
        eventNumber: 0, clickCount: clicks, pressure: 0)?.cgEvent?.copy(),
        abs(event.location.x - local.x) < 0.5, abs(event.location.y - local.y) < 0.5
      else { throw ComputerUseError.invalid }
      event.setSource(source)
      event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
      event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
        value: Int64(windowID))
      events.append(event)
    }

    func key(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = [], text: [UniChar]? = nil) throws {
      guard let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)
      else { throw ComputerUseError.invalid }
      event.flags = flags
      if let text {
        event.keyboardSetUnicodeString(stringLength: text.count, unicodeString: text)
      }
      events.append(event)
    }

    switch request.action {
    case .check, .request, .apps, .launch, .windows, .observe:
      throw ComputerUseError.invalid
    case .type:
      guard let text = request.text, !text.isEmpty, !text.utf8.contains(0), text.utf8.count <= 2000
      else { throw ComputerUseError.invalid }
      // Keep composed characters intact within the Unicode payload of a keyboard event.
      var buffer: [UniChar] = []
      func flush() throws {
        guard !buffer.isEmpty else { return }
        try key(0, down: true, text: buffer)
        try key(0, down: false, text: [])
        buffer.removeAll(keepingCapacity: true)
      }
      for character in text {
        // AppKit can interpret an event beginning with a newline as a single editing command,
        // discarding every following character in that event. CRLF represents one paragraph break.
        if character == "\n" || character == "\r" || character == "\r\n" {
          try flush()
          try key(0, down: true, text: [0x0A])
          try key(0, down: false, text: [])
          continue
        }
        let units = character.utf16
        guard units.count <= 20 else { throw ComputerUseError.graphemeTooLong }
        if buffer.count + units.count > 20 { try flush() }
        buffer.append(contentsOf: units)
      }
      try flush()
    case .press, .hotkey:
      var names = (request.keys ?? "").lowercased().components(separatedBy: "+")
      if names.count >= 3, names.suffix(2).allSatisfy(\.isEmpty) {
        names.removeLast(2)
        names.append("=")
      }
      guard names.count <= 5, let name = names.popLast(), let code = Self.keyCode(name)
      else { throw ComputerUseError.invalid }
      var flags = CGEventFlags()
      var modifiers: [(CGKeyCode, CGEventFlags)] = []
      for name in names {
        guard let (keyCode, flag) = Self.modifier(name), !flags.contains(flag)
        else { throw ComputerUseError.invalid }
        modifiers.append((keyCode, flags))
        flags.insert(flag)
        try key(keyCode, down: true, flags: flags)
      }
      isCommandShortcut = flags.contains(.maskCommand)
      try key(code, down: true, flags: flags)
      try key(code, down: false, flags: flags)
      for (code, previous) in modifiers.reversed() { try key(code, down: false, flags: previous) }
    case .click, .rightClick, .doubleClick:
      let start = try point(request.x, request.y)
      let right = request.action == .rightClick
      try mouse(.mouseMoved, at: start)
      for count in 1...(request.action == .doubleClick ? 2 : 1) {
        try mouse(right ? .rightMouseDown : .leftMouseDown, at: start, clicks: count)
        try mouse(right ? .rightMouseUp : .leftMouseUp, at: start, clicks: count)
      }
    case .drag:
      let start = try point(request.x, request.y)
      let end = try point(request.x2, request.y2)
      try mouse(.mouseMoved, at: start)
      try mouse(.leftMouseDown, at: start, clicks: 1)
      let steps = max(4, min(24, Int(ceil(hypot(end.x - start.x, end.y - start.y) / 32))))
      for i in 1...steps {
        let fraction = CGFloat(i) / CGFloat(steps)
        try mouse(.leftMouseDragged, at: CGPoint(x: start.x + (end.x - start.x) * fraction,
          y: start.y + (end.y - start.y) * fraction))
      }
      try mouse(.leftMouseUp, at: end, clicks: 1)
    case .scroll:
      let start = try point(request.x, request.y)
      guard let dx = request.dx, let dy = request.dy, dx != 0 || dy != 0,
        (-4096...4096).contains(dx), (-4096...4096).contains(dy)
      else { throw ComputerUseError.invalid }
      try mouse(.mouseMoved, at: start)
      guard let wheel = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2,
        wheel1: -Int32(dy), wheel2: -Int32(dx), wheel3: 0) else { throw ComputerUseError.invalid }
      wheel.location = start
      wheel.flags = []
      events.append(wheel)
    }
  }

  /// A shortcut releases its keys in reverse order, including flagsChanged events.
  /// Unicode chunks are independent down/up pairs. Never finish an interrupted drag.
  func releases(after count: Int) throws -> [CGEvent] {
    guard count > 0, count < events.count else { return [] }
    switch action {
    case .press, .hotkey:
      return Array(events.suffix(min(count, events.count - count)))
    case .type:
      return count.isMultiple(of: 2) ? [] : [events[count]]
    default:
      let last = events[count - 1]
      guard [.leftMouseDown, .rightMouseDown, .leftMouseDragged].contains(last.type) else { return [] }
      guard let release = last.copy() else { throw ComputerUseError.unavailable }
      release.type = last.type == .rightMouseDown ? .rightMouseUp : .leftMouseUp
      return [release]
    }
  }

  private static func modifier(_ name: String) -> (CGKeyCode, CGEventFlags)? {
    switch name {
    case "cmd", "command", "meta", "super", "win": return (CGKeyCode(kVK_Command), .maskCommand)
    case "ctrl", "control", "ctl": return (CGKeyCode(kVK_Control), .maskControl)
    case "option", "opt", "alt": return (CGKeyCode(kVK_Option), .maskAlternate)
    case "shift": return (CGKeyCode(kVK_Shift), .maskShift)
    case "fn": return (CGKeyCode(kVK_Function), .maskSecondaryFn)
    case "rightcmd": return (CGKeyCode(kVK_RightCommand), .maskCommand)
    case "rightshift": return (CGKeyCode(kVK_RightShift), .maskShift)
    case "rightoption": return (CGKeyCode(kVK_RightOption), .maskAlternate)
    case "rightcontrol": return (CGKeyCode(kVK_RightControl), .maskControl)
    default: return nil
    }
  }

  private static let special: [String: Int] = [
    "return": kVK_Return, "enter": kVK_Return, "ret": kVK_Return, "tab": kVK_Tab,
    "esc": kVK_Escape, "escape": kVK_Escape, "space": kVK_Space, "spacebar": kVK_Space,
    "backspace": kVK_Delete, "bksp": kVK_Delete, "delete": kVK_Delete, "del": kVK_ForwardDelete,
    "forwarddelete": kVK_ForwardDelete, "home": kVK_Home, "end": kVK_End, "help": kVK_Help,
    "pageup": kVK_PageUp, "pgup": kVK_PageUp, "page_up": kVK_PageUp,
    "pagedown": kVK_PageDown, "pgdn": kVK_PageDown, "page_down": kVK_PageDown,
    "left": kVK_LeftArrow, "right": kVK_RightArrow, "up": kVK_UpArrow, "down": kVK_DownArrow,
    "arrowleft": kVK_LeftArrow, "arrowright": kVK_RightArrow,
    "arrowup": kVK_UpArrow, "arrowdown": kVK_DownArrow,
    "f1": kVK_F1, "f2": kVK_F2, "f3": kVK_F3, "f4": kVK_F4, "f5": kVK_F5, "f6": kVK_F6,
    "f7": kVK_F7, "f8": kVK_F8, "f9": kVK_F9, "f10": kVK_F10, "f11": kVK_F11, "f12": kVK_F12,
    "capslock": kVK_CapsLock, "volumeup": kVK_VolumeUp, "volumedown": kVK_VolumeDown, "mute": kVK_Mute,
  ]

  /// Resolve printable keys against the current input layout before pressing any modifiers.
  @MainActor
  private static func keyCode(_ name: String) -> CGKeyCode? {
    if let code = special[name] { return CGKeyCode(code) }
    let punctuation = ["minus": "-", "plus": "=", "equal": "=", "equals": "=", "comma": ",",
      "period": ".", "slash": "/", "backslash": "\\", "semicolon": ";", "quote": "'",
      "backtick": "`", "grave": "`"]
    let character = punctuation[name] ?? name
    guard character.utf8.count == 1, let ascii = character.utf8.first, (33...126).contains(ascii),
      let layout = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
      let raw = TISGetInputSourceProperty(layout, kTISPropertyUnicodeKeyLayoutData)
    else { return nil }
    let data = Unmanaged<CFData>.fromOpaque(raw).takeUnretainedValue() as Data
    return data.withUnsafeBytes { bytes -> CGKeyCode? in
      guard let base = bytes.baseAddress else { return nil }
      let keyboard = base.assumingMemoryBound(to: UCKeyboardLayout.self)
      let kind = UInt32(LMGetKbdType())
      for code in CGKeyCode(0)..<128 {
        var deadKey: UInt32 = 0
        var unit: UniChar = 0
        var length = 0
        if UCKeyTranslate(keyboard, code, UInt16(kUCKeyActionDown), 0, kind,
          OptionBits(kUCKeyTranslateNoDeadKeysMask), &deadKey, 1, &length, &unit) == noErr,
          length == 1, unit == UniChar(ascii) { return code }
      }
      return nil
    }
  }

  /// Track intervention through input dispatch and its follow-up capture on a dedicated run loop.
  func monitor() throws -> Monitor {
    try Monitor(owner: self)
  }

  private func interrupt(with reason: ComputerUseError) {
    interruptState.withLock { if $0 == nil { $0 = reason } }
  }

  func observe(_ type: CGEventType, _ event: CGEvent) {
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
      interrupt(with: .inputMonitoring)
      return
    }
    guard Monitor.monitoredEventTypes.contains(type), !interrupted,
      event.getIntegerValueField(.eventSourceUserData) != tag else { return }
    if let destination = NSEvent(cgEvent: event)?.windowNumber, destination > 0 {
      if destination == Int(windowID) { interrupt(with: .userIntervened) }
      return
    }
    if type == .keyDown || type == .keyUp || type == .flagsChanged {
      // Raw keyboard events can arrive without an AppKit window number.
      if receivesKeyboardInput() { interrupt(with: .userIntervened) }
      return
    }
    let annotated = event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent)
    if annotated > 0 {
      if annotated == Int64(windowID) { interrupt(with: .userIntervened) }
      return
    }
    // For a wheel or mouse event without a window number, use this process's front-to-back
    // window stack at the event point, not just the rectangle of our window behind it.
    guard let rows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]],
      let hit = rows.first(where: { row in
        guard row[kCGWindowOwnerPID as String] as? pid_t == targetPID,
          let raw = row[kCGWindowBounds as String] as? NSDictionary,
          let frame = CGRect(dictionaryRepresentation: raw) else { return false }
        return frame.contains(event.location)
      }), hit[kCGWindowNumber as String] as? CGWindowID == windowID else { return }
    interrupt(with: .userIntervened)
  }
}
