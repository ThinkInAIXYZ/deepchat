import AppKit

/// A click-through marker immediately above the window receiving input. Its tip is in
/// the same Quartz screen coordinates as the delivered event, including on secondary displays.
@MainActor
final class AgentCursor {
  static let shared = AgentCursor()

  private let panel: NSPanel
  private let imageView = NSImageView()
  private static let ringRadius: CGFloat = 18
  private static let ringDuration: TimeInterval = 0.32
  private var clickRing: CAShapeLayer?
  static let pointerSize = CGSize(width: 29, height: 33)
  private static let tipInset: CGFloat = 2
  private var lastPointerImage: (hotspot: CGPoint, image: NSImage)?

  private func pointerImage(hotspot: CGPoint) -> NSImage {
    if let lastPointerImage, lastPointerImage.hotspot == hotspot { return lastPointerImage.image }
    let image = NSImage(size: Self.pointerSize, flipped: true) { _ in
      let dx: CGFloat = hotspot.x == Self.tipInset ? 1 : -1
      let dy: CGFloat = hotspot.y == Self.tipInset ? 1 : -1
      let path = NSBezierPath()
      path.move(to: hotspot)
      for offset in [CGPoint(x: 3, y: 24), CGPoint(x: 9, y: 16), CGPoint(x: 15, y: 28),
        CGPoint(x: 20, y: 25), CGPoint(x: 14, y: 14), CGPoint(x: 24, y: 14)] {
        path.line(to: CGPoint(x: hotspot.x + dx * offset.x, y: hotspot.y + dy * offset.y))
      }
      path.close()
      NSColor.systemBlue.setFill()
      path.fill()
      NSColor.white.setStroke()
      path.lineWidth = 2
      path.lineJoinStyle = .round
      path.stroke()
      return true
    }
    lastPointerImage = (hotspot, image)
    return image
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
  private var scope: String?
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
    panel.contentView?.wantsLayer = true
    imageView.wantsLayer = true
    panel.contentView?.addSubview(imageView)
  }

  static func layout(at point: CGPoint?, imageSize: CGSize, bounds: CGRect, screenTop: CGFloat,
    click: Bool = false)
    -> (panel: CGRect, image: CGRect, hotspot: CGPoint)? {
    // Near the right or bottom edge, turn the shaft into the window while keeping the tip on the event.
    var hotspot = CGPoint(x: tipInset, y: tipInset)
    if let point {
      if point.x > bounds.midX, point.x + imageSize.width - tipInset > bounds.maxX {
        hotspot.x = imageSize.width - tipInset
      }
      if point.y > bounds.midY, point.y + imageSize.height - tipInset > bounds.maxY {
        hotspot.y = imageSize.height - tipInset
      }
    }
    let origin = point.map { CGPoint(x: $0.x - hotspot.x, y: $0.y - hotspot.y) } ??
      CGPoint(x: bounds.maxX - imageSize.width - 8, y: bounds.minY + 8)
    let drawing = CGRect(origin: origin, size: imageSize)
    var occupied = drawing
    if click, let point {
      let radius = ringRadius
      occupied = occupied.union(CGRect(x: point.x - radius, y: point.y - radius,
        width: 2 * radius, height: 2 * radius))
    }
    let visible = occupied.intersection(bounds)
    guard !visible.isEmpty else { return nil }
    // Clip the image at the window edge without moving its hotspot.
    return (CGRect(x: visible.minX, y: screenTop - visible.maxY, width: visible.width, height: visible.height),
      CGRect(x: drawing.minX - visible.minX, y: visible.maxY - drawing.maxY,
        width: drawing.width, height: drawing.height), hotspot)
  }

  private func showRing(at center: CGPoint) {
    let ring = CAShapeLayer()
    let diameter = 2 * Self.ringRadius
    ring.bounds = CGRect(x: 0, y: 0, width: diameter, height: diameter)
    ring.position = center
    ring.path = CGPath(ellipseIn: ring.bounds.insetBy(dx: 2, dy: 2), transform: nil)
    ring.fillColor = nil
    ring.strokeColor = NSColor.systemBlue.cgColor
    ring.lineWidth = 2.5
    ring.shadowColor = NSColor.white.cgColor
    ring.shadowOffset = .zero
    ring.shadowOpacity = 0.9
    ring.shadowRadius = 0.8
    panel.contentView?.layer?.insertSublayer(ring, at: 0)
    clickRing = ring
    guard !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else { return }
    let scale = CABasicAnimation(keyPath: "transform.scale")
    scale.duration = Self.ringDuration
    scale.fromValue = 0.4
    scale.toValue = 1
    let fade = CABasicAnimation(keyPath: "opacity")
    fade.duration = Self.ringDuration
    fade.fromValue = 1
    fade.toValue = 0
    let pulse = CAAnimationGroup()
    pulse.animations = [scale, fade]
    pulse.duration = Self.ringDuration
    pulse.timingFunction = CAMediaTimingFunction(name: .easeOut)
    pulse.fillMode = .forwards
    pulse.isRemovedOnCompletion = false
    ring.add(pulse, forKey: "click")
  }

  private func draw(at point: CGPoint?, windowID: CGWindowID, bounds: CGRect, click: Bool = false) {
    clickRing?.removeFromSuperlayer()
    clickRing = nil
    let size = point == nil ? keyboard.size : Self.pointerSize
    guard let layout = Self.layout(at: point, imageSize: size, bounds: bounds,
      screenTop: CGDisplayBounds(CGMainDisplayID()).height, click: click) else { hide(); return }
    imageView.image = point == nil ? keyboard : pointerImage(hotspot: layout.hotspot)
    imageView.imageScaling = .scaleNone
    if panel.frame != layout.panel { panel.setFrame(layout.panel, display: false) }
    imageView.frame = layout.image
    if click {
      showRing(at: CGPoint(x: layout.image.minX + layout.hotspot.x, y: layout.image.maxY - layout.hotspot.y))
    }
    panel.order(.above, relativeTo: Int(windowID))
  }

  func begin(scope: String) {
    guard self.scope != scope else { return }
    hide()
    lastPointer = nil
    self.scope = scope
  }

  private func previousPoint(for windowID: CGWindowID, bounds: CGRect) -> CGPoint? {
    guard let lastPointer, lastPointer.windowID == windowID, lastPointer.bounds == bounds else { return nil }
    return lastPointer.point
  }

  /// An observation parks the arrow without posting input or replaying a click animation.
  func observe(windowID: CGWindowID, bounds: CGRect, targetIsCurrent: @escaping () -> Bool) -> CGPoint? {
    let previous = previousPoint(for: windowID, bounds: bounds)
    if let previous, clickRing != nil, panel.isVisible, targetIsCurrent() { return previous }
    let point = previous ?? CGPoint(x: bounds.midX, y: bounds.midY)
    show(at: point, windowID: windowID, bounds: bounds, click: false, targetIsCurrent: targetIsCurrent)
    return panel.isVisible ? point : nil
  }

  /// Travel in the target window's coordinate space. Only the panel moves.
  func move(to point: CGPoint, windowID: CGWindowID, bounds: CGRect, check: () throws -> Void) async throws {
    expiry?.cancel()
    expiry = nil
    if NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
      try check()
      draw(at: point, windowID: windowID, bounds: bounds)
      return
    }
    let start: CGPoint
    if let previous = previousPoint(for: windowID, bounds: bounds) {
      start = previous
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
  func show(at point: CGPoint?, windowID: CGWindowID, bounds: CGRect, click: Bool,
    targetIsCurrent: @escaping () -> Bool) {
    guard targetIsCurrent() else { hide(); return }
    if let point { lastPointer = (windowID, bounds, point) }
    draw(at: point, windowID: windowID, bounds: bounds, click: click)
    let now = ContinuousClock.now
    let ringDeadline = now.advanced(by: .seconds(Self.ringDuration))
    let deadline = now.advanced(by: .milliseconds(1500))
    expiry?.cancel()
    expiry = Task { [weak self] in
      while !Task.isCancelled {
        do { try await Task.sleep(for: .milliseconds(65)) } catch { return }
        guard let self else { return }
        guard ContinuousClock.now < deadline, targetIsCurrent() else { hide(); return }
        if clickRing != nil, ContinuousClock.now >= ringDeadline {
          draw(at: point, windowID: windowID, bounds: bounds)
        } else {
          panel.order(.above, relativeTo: Int(windowID))
        }
      }
    }
  }

  func hide() {
    expiry?.cancel()
    expiry = nil
    panel.orderOut(nil)
  }
}
