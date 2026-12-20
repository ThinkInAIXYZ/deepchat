import AppKit
import ImageIO
import os

// Advance only by requested delays so runner load cannot exhaust the sampling budget.
private struct SamplingClock: Clock {
  private let time = OSAllocatedUnfairLock(initialState: ContinuousClock.now)
  var now: ContinuousClock.Instant { time.withLock { $0 } }
  var minimumResolution: Duration { .nanoseconds(1) }

  func sleep(until deadline: ContinuousClock.Instant, tolerance: Duration?) async throws {
    try Task.checkCancellation()
    time.withLock { $0 = max($0, deadline) }
  }
}

// Exercise routing and event construction without posting input to the desktop.
@main
struct FreefallInputChecks {
  @MainActor
  static func main() async throws {
    // The cursor stays inside a target on a secondary display, even at its first or last pixel.
    let secondary = CGRect(x: -640, y: -300, width: 600, height: 200)
    let imageSize = AgentCursor.pointerSize
    for point in [CGPoint(x: secondary.minX, y: secondary.minY),
      CGPoint(x: secondary.maxX - 1, y: secondary.minY),
      CGPoint(x: secondary.minX, y: secondary.maxY - 1),
      CGPoint(x: secondary.maxX - 1, y: secondary.maxY - 1)] {
      for click in [false, true] {
        let layout = AgentCursor.layout(at: point, imageSize: imageSize, bounds: secondary, screenTop: 900, click: click)!
        let clipped = CGRect(x: layout.panel.minX, y: 900 - layout.panel.maxY,
          width: layout.panel.width, height: layout.panel.height)
        precondition(secondary.contains(clipped))
        precondition(clipped.width >= imageSize.width - 2 && clipped.height >= imageSize.height - 2)
        precondition(layout.panel.minX + layout.image.minX + layout.hotspot.x == point.x)
        precondition(900 - layout.panel.minY - layout.image.maxY + layout.hotspot.y == point.y)
      }
    }

    // Encode the same top-left-oriented screenshot pixels the driver receives. A distant caret
    // repaint is benign for a click, while a changed control, its neighbors or a new page is not.
    func screenshot(change: CGRect = .zero) -> Data {
      let ctx = CGContext(data: nil, width: 640, height: 512, bitsPerComponent: 8, bytesPerRow: 640 * 4,
        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
      ctx.setFillColor(CGColor(gray: 1, alpha: 1))
      ctx.fill(CGRect(x: 0, y: 0, width: 640, height: 512))
      ctx.setFillColor(CGColor(gray: 0, alpha: 1))
      ctx.fill(CGRect(x: change.minX, y: 512 - change.maxY, width: change.width, height: change.height))
      let bytes = NSMutableData()
      let output = CGImageDestinationCreateWithData(bytes, "public.jpeg" as CFString, 1, nil)!
      CGImageDestinationAddImage(output, ctx.makeImage()!, nil)
      precondition(CGImageDestinationFinalize(output))
      return bytes as Data
    }
    let observed = screenshot()
    func accepts(_ changed: Data, _ x: Int, _ y: Int) -> Bool {
      ComputerFrame.sameClickRegion(observed, changed, width: 640, height: 512, x: x, y: y, tile: 64)
    }
    let blinking = screenshot(change: CGRect(x: 72, y: 72, width: 2, height: 16))
    precondition(accepts(blinking, 72, 440))
    precondition(!accepts(blinking, 72, 72) && !accepts(blinking, 0, 0))
    precondition(!accepts(screenshot(change: CGRect(x: 320, y: 0, width: 320, height: 512)), 0, 0))
    precondition(!accepts(Data(), 0, 0))

    let bounds = CGRect(x: 10, y: 20, width: 300, height: 200)
    func row(_ id: CGWindowID, _ rect: CGRect) -> JSON {
      [kCGWindowOwnerPID as String: pid_t(42), kCGWindowNumber as String: id,
       kCGWindowBounds as String: rect.dictionaryRepresentation, kCGWindowIsOnscreen as String: true]
    }

    try ComputerWindow.validateFocus([bounds], focused: 0, bounds: bounds)
    for frames: [CGRect?] in [[nil, bounds], [bounds, bounds]] {
      do {
        try ComputerWindow.validateFocus(frames, focused: 1, bounds: bounds)
        fatalError("Ambiguous focus accepted")
      } catch ComputerUseError.keyboardFocusChanged {}
    }
    do {
      try ComputerWindow.validate([row(1, bounds), row(2, bounds)], pid: 42, id: 1,
        bounds: bounds, at: nil, scrolling: false, keyboard: true)
      fatalError("Overlapping windows accepted for keyboard input")
    } catch ComputerUseError.changed {}

    let moved = bounds.offsetBy(dx: 500, dy: 200)
    let point = CGPoint(x: 25, y: 25)
    try ComputerWindow.validateRelease([row(1, moved)], pid: 42, id: 1, local: point)
    for windows in [[row(2, moved)], [row(2, moved), row(1, moved)]] {
      do {
        try ComputerWindow.validateRelease(windows, pid: 42, id: 1, local: point)
        fatalError("Mouse-up routed to a replacement or covering window")
      } catch ComputerUseError.changed {}
    }

    let request = try InputRequest.Action.type.decode([
      "pid": 42, "window_id": 1, "snapshot_id": "s00000000",
      "text": "a" + String(repeating: "\u{0301}", count: 20)
    ])
    do {
      _ = try ComputerInput(request, windowID: 1, bounds: bounds, width: 300, height: 200) { true }
      fatalError("Oversized grapheme accepted")
    } catch ComputerUseError.graphemeTooLong {}

    // Subrole lookup: absent attributes pass, secure fields and AX errors fail closed.
    let searchSubrole = try ComputerWindow.validateSubrole((.success, "AXSearchField" as CFString))
    precondition(searchSubrole == "AXSearchField")
    let unsupportedSubrole = try ComputerWindow.validateSubrole((.attributeUnsupported, nil))
    precondition(unsupportedSubrole == nil)
    let emptySubrole = try ComputerWindow.validateSubrole((.noValue, nil))
    precondition(emptySubrole == nil)
    for bad: (AXError, CFTypeRef?) in [
      (.success, kAXSecureTextFieldSubrole as CFString),
      (.success, nil),
      (.success, NSNumber(value: 1)),
      (.cannotComplete, nil),
      (.apiDisabled, nil),
      (.invalidUIElement, nil),
      (.failure, nil)
    ] {
      do {
        _ = try ComputerWindow.validateSubrole(bad)
        fatalError("Unsafe subrole lookup accepted: \(bad.0.rawValue)")
      } catch ComputerUseError.keyboardFocusChanged {}
    }

    // Captured keyboard focus must be present at capture time and match at dispatch.
    try ComputerFrame.validateCapturedFocus(captured: "field-a", current: "field-a", matches: ==)
    for pair: (String?, String?) in [(nil, "field-a"), ("field-a", nil), ("field-a", "field-b")] {
      do {
        try ComputerFrame.validateCapturedFocus(captured: pair.0, current: pair.1, matches: ==)
        fatalError("Unverified or mismatched focus accepted")
      } catch ComputerUseError.keyboardFocusChanged {}
    }

    // Target-window key and mouse releases can take over an action. Pointer movement never does.
    precondition(!ComputerInput.Monitor.monitoredEventTypes.contains(.mouseMoved))
    for requiredType: CGEventType in [.keyUp, .leftMouseUp, .rightMouseUp, .otherMouseUp] {
      precondition(ComputerInput.Monitor.monitoredEventTypes.contains(requiredType))
    }

    // type_text key-up and cleanup release events must not carry Unicode text payload.
    let typeRequest = try InputRequest.Action.type.decode([
      "pid": 42, "window_id": 1, "snapshot_id": "s00000000", "text": "hello"
    ])
    let typeInput = try ComputerInput(typeRequest, windowID: 1, bounds: bounds, width: 300, height: 200) { true }
    precondition(typeInput.events.count == 2)
    func unicodeLength(_ event: CGEvent) -> Int {
      var length = 0
      var chars = [UniChar](repeating: 0, count: 16)
      event.keyboardGetUnicodeString(maxStringLength: chars.count, actualStringLength: &length, unicodeString: &chars)
      return length
    }
    precondition(unicodeLength(typeInput.events[0]) == 5)
    precondition(typeInput.events[1].type == .keyUp && unicodeLength(typeInput.events[1]) == 0)
    let cleanup = try typeInput.releases(after: 1)
    precondition(cleanup.count == 1 && cleanup[0].type == .keyUp && unicodeLength(cleanup[0]) == 0)

    // Other windows of the same process can receive input without cancelling the target action.
    let otherWindow = try ComputerInput(typeRequest, windowID: 1, bounds: bounds, width: 300, height: 200) { false }
    let foreignKey = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)!
    otherWindow.observe(.keyDown, foreignKey)
    let wheel = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: 3, wheel2: 0, wheel3: 0)!
    otherWindow.observe(.scrollWheel, wheel)
    let clickUp = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: .zero, mouseButton: .left)!
    clickUp.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: 2)
    otherWindow.observe(.leftMouseUp, clickUp)
    precondition(!otherWindow.interrupted)
    clickUp.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: 1)
    otherWindow.observe(.leftMouseUp, clickUp)
    precondition(otherWindow.interruptionReason == .userIntervened)

    // Helper-tagged release event does not interrupt; untagged user release in the target interrupts.
    typeInput.observe(.keyUp, typeInput.events[1])
    precondition(!typeInput.interrupted)
    if let userRelease = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false) {
      typeInput.observe(.keyUp, userRelease)
    }
    precondition(typeInput.interruptionReason == .userIntervened)
    typeInput.observe(.tapDisabledByTimeout, typeInput.events[1])
    precondition(typeInput.interruptionReason == .userIntervened)

    // Losing visibility of input stops the action, even for a helper-tagged event.
    for reason: CGEventType in [.tapDisabledByTimeout, .tapDisabledByUserInput] {
      let monitorLost = try ComputerInput(typeRequest, windowID: 1, bounds: bounds, width: 300, height: 200) { true }
      monitorLost.observe(reason, monitorLost.events[0])
      precondition(monitorLost.interruptionReason == .inputMonitoring)
    }

    // Interrupt state must be observable from a background thread while the main thread blocks.
    let clickRequest = try InputRequest.Action.click.decode([
      "pid": 42, "window_id": 1, "snapshot_id": "s00000000", "x": 10, "y": 10
    ])
    let input = try ComputerInput(clickRequest, windowID: 1, bounds: bounds, width: 300, height: 200) { true }
    precondition(!input.interrupted)
    func observeWhileBlocked() {
      let posted = DispatchSemaphore(value: 0)
      DispatchQueue.global(qos: .userInteractive).async {
        if let mouseUp = CGEvent(
          mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: .zero, mouseButton: .left
        ) {
          mouseUp.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: 1)
          input.observe(.leftMouseUp, mouseUp)
        }
        posted.signal()
      }
      posted.wait()
    }
    observeWhileBlocked()
    precondition(input.interrupted)

    // A key during the delay prevents capture; a key during capture prevents returning the image.
    for duringCapture in [false, true] {
      let click = try ComputerInput(clickRequest, windowID: 1, bounds: bounds, width: 300, height: 200) { true }
      let userKey = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)!
      if !duringCapture { Task { @MainActor in click.observe(.keyDown, userKey) } }
      var captured = false
      do {
        _ = try await ComputerFrame.captureAfterInput(check: {
          if let reason = click.interruptionReason { throw reason }
        }) {
          captured = true
          if duringCapture { click.observe(.keyDown, userKey) }
          return Data([1])
        }
        fatalError("Interrupted preview returned an image")
      } catch ComputerUseError.userIntervened {}
      precondition(captured == duringCapture)
    }

    // Only local motion delays the observation. Pixel coordinates start at the top left.
    let top = CGPoint(x: 0.05, y: 0.05)
    func sample(_ jpeg: Data, at center: CGPoint) throws -> MotionSample {
      let source = CGImageSourceCreateWithData(jpeg as CFData, nil)!
      return try MotionSample(CGImageSourceCreateImageAtIndex(source, 0, nil)!, around: center, title: "fixture")
    }
    let changed = screenshot(change: CGRect(x: 0, y: 0, width: 120, height: 120))
    let before = try sample(observed, at: top)
    let after = try sample(changed, at: top)
    let distant = try sample(changed, at: CGPoint(x: 0.05, y: 0.95))
    precondition(!before.resembles(after) && before.resembles(distant))
    let clock = SamplingClock()
    var samples = 0
    let frameNumber = try await ComputerFrame.captureAfterInput(clock: clock, check: {}, sample: {
      samples += 1
      return samples == 1 ? before : after
    }) { samples }
    precondition(frameNumber == 4)

    // Continuous motion still yields one fresh final capture. Failed samples never stand in for that image.
    samples = 0
    var finalCaptures = 0
    _ = try await ComputerFrame.captureAfterInput(clock: clock, check: {}, sample: {
      samples += 1
      return samples.isMultiple(of: 2) ? before : after
    }) { finalCaptures += 1 }
    // Samples at 120, 210, ..., 660 ms. The next would land on the 750 ms deadline.
    precondition(samples == 7 && finalCaptures == 1)

    // A slow sample can also use up the budget before the window settles.
    samples = 0
    let lateFrame = try await ComputerFrame.captureAfterInput(clock: clock, check: {}, sample: {
      samples += 1
      try await clock.sleep(for: .seconds(1))
      return before
    }) { samples }
    precondition(lateFrame == 1)

    samples = 0
    do {
      _ = try await ComputerFrame.captureAfterInput(clock: clock, check: {}, sample: {
        samples += 1
        if samples == 1 { return before }
        throw ComputerUseError.changed
      }) { finalCaptures += 1 }
      fatalError("Ignored failed follow-up sample")
    } catch ComputerUseError.changed {}
    var interrupted = false
    do {
      _ = try await ComputerFrame.captureAfterInput(clock: clock, check: {
        if interrupted { throw ComputerUseError.userIntervened }
      }, sample: {
        interrupted = true
        return before
      }) { finalCaptures += 1 }
      fatalError("Returned an observation after user intervention")
    } catch ComputerUseError.userIntervened {}
    precondition(finalCaptures == 1)

    // Losing a follow-up screenshot preserves completed delivery but cannot authorize another action.
    let delivered: JSON = ["delivery": ["mode": "background", "delivered_count": 1] as JSON, "effect": "unverifiable"]
    for (reason, next): (ComputerUseError, String) in [(.userIntervened, "Pause until the user resumes"),
      (.interrupted, "Pause until the user resumes"), (.inputMonitoring, "Stop and check permissions"),
      (.changed, "Call list_windows")] {
      let result = try ComputerTools().resultAfterScreenshotFailure(delivered, reason: reason)
      let fields = result["structuredContent"] as! JSON
      precondition((fields["delivery"] as? JSON)?["delivered_count"] as? Int == 1)
      precondition(fields["effect"] as? String == "unverifiable" && fields["snapshot_id"] == nil)
      precondition((fields["screenshot"] as? [String: String]) == ["status": "failed", "reason": reason.rawValue])
      precondition((fields["message"] as? String)?.contains(next) == true)
      precondition((result["content"] as? [JSON])?.compactMap { $0["type"] as? String } == ["text"])
    }

    // Preview eligibility is keyed by scope, single-use, and expires after TTL.
    var previews = PendingPreviewStore<Int>(ttl: .seconds(5), capacity: 8)
    let t0 = ContinuousClock.now
    previews.record(101, for: "scope-a", now: t0)
    previews.record(202, for: "scope-b", now: t0)
    previews.clear(for: "scope-b", now: t0)
    precondition(previews.consume(for: "scope-b", now: t0) == nil)
    precondition(previews.consume(for: "scope-a", now: t0) == 101)
    precondition(previews.consume(for: "scope-a", now: t0) == nil)
    previews.record(303, for: "scope-c", now: t0)
    precondition(previews.consume(for: "scope-c", now: t0.advanced(by: .seconds(6))) == nil)
  }
}
