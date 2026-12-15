import AppKit

// Exercise routing and event construction without posting input to the desktop.
@main
struct CuaInputChecks {
  @MainActor
  static func main() throws {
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
      } catch ComputerUseError.changed {}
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
      _ = try ComputerInput(request, windowID: 1, bounds: bounds, width: 300, height: 200)
      fatalError("Oversized grapheme accepted")
    } catch ComputerUseError.graphemeTooLong {}
  }
}
