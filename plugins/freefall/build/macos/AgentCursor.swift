import AppKit

/// A click-through marker immediately above the window receiving input. Its tip is in
/// the same Quartz screen coordinates as the delivered event, including on secondary displays.
@MainActor
final class AgentCursor {
  static let shared = AgentCursor()

  private let panel: NSPanel
  private let imageView = NSImageView()
  private let pointer = NSImage(size: NSSize(width: 23, height: 26), flipped: true) { _ in
    let path = NSBezierPath()
    path.move(to: CGPoint(x: 2, y: 2))
    for point in [CGPoint(x: 4, y: 21), CGPoint(x: 9, y: 15), CGPoint(x: 14, y: 24),
      CGPoint(x: 18, y: 22), CGPoint(x: 13, y: 13), CGPoint(x: 21, y: 13)] {
      path.line(to: point)
    }
    path.close()
    NSColor.systemBlue.setFill()
    path.fill()
    NSColor.white.setStroke()
    path.lineWidth = 1.75
    path.lineJoinStyle = .round
    path.stroke()
    return true
  }
  private let keyboard = NSImage(size: NSSize(width: 32, height: 24), flipped: false) { rect in
    NSColor.systemBlue.setFill()
    NSBezierPath(roundedRect: rect.insetBy(dx: 1, dy: 1), xRadius: 6, yRadius: 6).fill()
    let symbol = NSImage(systemSymbolName: "keyboard", accessibilityDescription: nil)?
      .withSymbolConfiguration(.init(paletteColors: [.white]))
    symbol?.draw(in: rect.insetBy(dx: 5, dy: 5))
    return true
  }
  private var expiry: Task<Void, Never>?
  private var lastPointer: (windowID: CGWindowID, bounds: CGRect, point: CGPoint)?

  private init() {
    panel = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel],
      backing: .buffered, defer: true)
    panel.level = .normal
    panel.isFloatingPanel = false
    panel.hidesOnDeactivate = false
    panel.ignoresMouseEvents = true
    panel.isOpaque = false
    panel.backgroundColor = .clear
    panel.hasShadow = false
    panel.animationBehavior = .none
    panel.collectionBehavior = [.transient, .ignoresCycle, .fullScreenAuxiliary]
    panel.contentView = NSView()
    panel.contentView?.addSubview(imageView)
  }

  static func layout(at point: CGPoint?, imageSize: CGSize, bounds: CGRect, screenTop: CGFloat)
    -> (panel: CGRect, image: CGRect)? {
    let origin = point.map { CGPoint(x: $0.x - 2, y: $0.y - 2) } ??
      CGPoint(x: bounds.maxX - imageSize.width - 8, y: bounds.minY + 8)
    let drawing = CGRect(origin: origin, size: imageSize)
    let visible = drawing.intersection(bounds)
    guard !visible.isEmpty else { return nil }
    // Clip the image at the window edge without moving its hotspot.
    return (CGRect(x: visible.minX, y: screenTop - visible.maxY, width: visible.width, height: visible.height),
      CGRect(x: drawing.minX - visible.minX, y: visible.maxY - drawing.maxY,
        width: drawing.width, height: drawing.height))
  }

  private func draw(at point: CGPoint?, windowID: CGWindowID, bounds: CGRect) {
    let image = point == nil ? keyboard : pointer
    guard let layout = Self.layout(at: point, imageSize: image.size, bounds: bounds,
      screenTop: CGDisplayBounds(CGMainDisplayID()).height) else { hide(); return }
    imageView.image = image
    imageView.imageScaling = .scaleNone
    if panel.frame != layout.panel { panel.setFrame(layout.panel, display: false) }
    imageView.frame = layout.image
    panel.order(.above, relativeTo: Int(windowID))
  }

  /// Travel in the target window's coordinate space. Only the panel moves.
  func move(to point: CGPoint, windowID: CGWindowID, bounds: CGRect, check: () throws -> Void) async throws {
    expiry?.cancel()
    expiry = nil
    let start: CGPoint
    if let lastPointer, lastPointer.windowID == windowID, lastPointer.bounds == bounds {
      start = lastPointer.point
    } else {
      // Approach the first target from inside the window, including when it is dead center.
      let dx = min(96, bounds.width / 3) * (point.x < bounds.midX ? 1 : -1)
      let dy = min(56, bounds.height / 3) * (point.y < bounds.midY ? 1 : -1)
      start = CGPoint(x: point.x + dx, y: point.y + dy)
    }
    let distance = hypot(point.x - start.x, point.y - start.y)
    let duration = min(0.40, max(0.16, distance / 1100))
    let began = ProcessInfo.processInfo.systemUptime
    while true {
      try check()
      let t = distance < 1 ? 1 : min(1, (ProcessInfo.processInfo.systemUptime - began) / duration)
      let progress = t * t * (3 - 2 * t)
      let current = CGPoint(x: start.x + (point.x - start.x) * progress,
        y: start.y + (point.y - start.y) * progress)
      draw(at: current, windowID: windowID, bounds: bounds)
      if t == 1 { return }
      try await Task.sleep(for: .milliseconds(16))
    }
  }

  /// `nil` marks keyboard delivery using a generic symbol without displaying the actual keys.
  func show(at point: CGPoint?, windowID: CGWindowID, bounds: CGRect, targetIsCurrent: @escaping () -> Bool) {
    guard targetIsCurrent() else { hide(); return }
    if let point { lastPointer = (windowID, bounds, point) }
    draw(at: point, windowID: windowID, bounds: bounds)
    let deadline = ContinuousClock.now.advanced(by: .milliseconds(1500))
    expiry?.cancel()
    expiry = Task { [weak self] in
      while !Task.isCancelled {
        do { try await Task.sleep(for: .milliseconds(65)) } catch { return }
        guard let self else { return }
        guard ContinuousClock.now < deadline, targetIsCurrent() else { hide(); return }
        panel.order(.above, relativeTo: Int(windowID))
      }
    }
  }

  func hide() {
    expiry?.cancel()
    expiry = nil
    panel.orderOut(nil)
  }
}
