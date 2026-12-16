import AppKit

typealias JSON = [String: Any]

struct InputRequest: Decodable {
  enum Action: String, Decodable, CaseIterable {
    case check = "check_permissions", request = "request_permissions"
    case apps = "list_apps", launch = "launch_app", windows = "list_windows"
    case observe = "get_window_state"
    case click, doubleClick = "double_click", rightClick = "right_click", drag, scroll
    case type = "type_text", press = "press_key", hotkey

    private var definition: (description: String, required: [String], optional: [String]) {
      let target = ["pid", "window_id"]
      let input = target + ["snapshot_id"]
      let point = input + ["x", "y"]
      let image = ["include_screenshot"]
      switch self {
      case .check: return ("Check macOS permissions without prompting.", [], ["prompt"])
      case .request: return ("Request one macOS permission from the user.", ["permission"], [])
      case .apps: return ("List running desktop apps and their process IDs.", [], [])
      case .launch: return ("Open an installed app by bundle ID without activating it.", ["bundle_id"], [])
      case .windows: return ("List visible windows, optionally for one PID.", [], ["pid"])
      case .observe:
        return ("Inspect one window. Set include_screenshot to receive snapshot_id for one action. Coordinates are screenshot pixels measured from the top left.", target, image)
      case .click: return ("Click a snapshot pixel.", point, image)
      case .doubleClick: return ("Double-click a snapshot pixel.", point, image)
      case .rightClick: return ("Right-click a snapshot pixel.", point, image)
      case .drag: return ("Drag from (x,y) to (x2,y2) in snapshot pixels.", point + ["x2", "y2"], image)
      case .scroll:
        return ("Scroll by pixels at (x,y). Positive dx goes right and dy goes down.",
          point + ["dx", "dy"], image)
      case .type:
        return ("Type up to 2000 UTF-8 bytes into the focused control. Each grapheme is limited to 20 UTF-16 code units.",
          input + ["text"], image)
      case .press, .hotkey: return ("Press a key or chord, e.g. return or cmd+a.", input + ["keys"], image)
      }
    }

    private func property(_ name: String) -> JSON {
      switch name {
      case "permission": return ["type": "string", "enum": Permission.allCases.map(\.rawValue)]
      case "prompt": return ["type": "boolean", "enum": [false]]
      case "include_screenshot": return ["type": "boolean", "default": false]
      case "snapshot_id": return ["type": "string", "pattern": "^s[0-9a-f]{8}$"]
      case "bundle_id", "text", "keys": return ["type": "string", "minLength": 1]
      case "dx", "dy": return ["type": "integer", "minimum": -4096, "maximum": 4096]
      case "pid", "window_id": return ["type": "integer", "minimum": 1]
      default: return ["type": "integer", "minimum": 0]
      }
    }

    func descriptor(live: Bool) -> JSON {
      let (description, required, optional) = definition
      let properties = Dictionary(uniqueKeysWithValues: (required + optional).map { ($0, property($0)) })
      let schema: JSON = ["type": "object", "properties": properties, "required": required,
        "additionalProperties": false]
      let read = [Self.check, .apps, .windows, .observe].contains(self)
      var tool: JSON = ["name": rawValue, "description": description]
      if live {
        tool["inputSchema"] = schema
        tool["annotations"] = ["readOnlyHint": read, "destructiveHint": !read, "idempotentHint": read]
      } else {
        tool["input_schema"] = schema
        tool["read_only"] = read
        tool["destructive"] = !read
        tool["idempotent"] = read
      }
      return tool
    }

    func decode(_ args: JSON) throws -> InputRequest {
      let (_, required, optional) = definition
      guard Set(required).isSubset(of: args.keys), Set(args.keys).isSubset(of: required + optional),
        !args.values.contains(where: { $0 is NSNull })
      else { throw ComputerUseError.invalid }
      var data = args
      data["action"] = rawValue
      guard let request = try? JSONDecoder().decode(InputRequest.self,
        from: JSONSerialization.data(withJSONObject: data)),
        request.prompt != true, (request.pid ?? 1) > 0, request.window_id != 0
      else { throw ComputerUseError.invalid }
      return request
    }
  }

  enum Permission: String, Decodable, CaseIterable {
    case accessibility, screen = "screen_recording", input = "input_monitoring"
  }

  let action: Action
  let bundle_id: String?
  let pid: pid_t?
  let window_id: CGWindowID?
  let snapshot_id: String?
  let include_screenshot: Bool?
  let x, y, x2, y2, dx, dy: Int?
  let text, keys: String?
  let permission: Permission?
  let prompt: Bool?
}

struct PendingPreviewStore<Value> {
  private struct Entry {
    let created: ContinuousClock.Instant
    let value: Value
  }

  private var entries: [String: Entry] = [:]
  let ttl: Duration
  private let capacity: Int

  init(ttl: Duration = .seconds(15), capacity: Int = 8) {
    self.ttl = ttl
    self.capacity = capacity
  }

  mutating func prune(now: ContinuousClock.Instant = .now) {
    entries = entries.filter { $0.value.created.duration(to: now) < ttl }
  }

  mutating func record(_ value: Value, for scope: String, now: ContinuousClock.Instant = .now) {
    prune(now: now)
    if entries[scope] == nil, entries.count >= capacity,
      let oldest = entries.min(by: { $0.value.created < $1.value.created }) {
      entries.removeValue(forKey: oldest.key)
    }
    entries[scope] = Entry(created: now, value: value)
  }

  mutating func consume(for scope: String, now: ContinuousClock.Instant = .now) -> Value? {
    prune(now: now)
    return entries.removeValue(forKey: scope)?.value
  }

  mutating func clear(for scope: String, now: ContinuousClock.Instant = .now) {
    prune(now: now)
    entries.removeValue(forKey: scope)
  }
}

@MainActor
final class ComputerTools {
  private struct Snapshot {
    let id = "s" + UUID().uuidString.prefix(8).lowercased()
    let created = ContinuousClock.now
    let frame: ComputerFrame
  }

  /// Keep only the click's provenance while the private preview is pending.
  private struct PreviewClick: Sendable {
    let window: ComputerWindow
    let x, y, width, height: Int
    private let snapshotID: String
    private let title: String?

    init?(request: InputRequest, source: ComputerFrame) {
      guard request.action == .click, let x = request.x, let y = request.y,
        let snapshotID = request.snapshot_id else { return nil }
      self.x = x
      self.y = y
      self.snapshotID = snapshotID
      window = source.window
      title = source.windowTitle
      width = source.width
      height = source.height
    }

    func metadata(for frame: ComputerFrame) -> JSON? {
      guard frame.window.id == window.id, frame.window.pid == window.pid, frame.window.bounds == window.bounds,
        frame.width == width, frame.height == height, let title, !title.isEmpty, frame.windowTitle == title
      else { return nil }
      return ["x": x, "y": y, "width": width, "height": height, "snapshot_id": snapshotID]
    }
  }

  private var snapshots: [String: Snapshot] = [:]
  private var pendingPreviews = PendingPreviewStore<(click: PreviewClick, monitor: ComputerInput.Monitor)>()

  private func result(_ fields: JSON, image: Data? = nil, previewClick: JSON? = nil) throws -> JSON {
    let text = try JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
    var content: [JSON] = [["type": "text", "text": String(decoding: text, as: UTF8.self)]]
    if let image {
      content.append(["type": "image", "mimeType": "image/jpeg", "data": image.base64EncodedString()])
    }
    var response: JSON = ["content": content, "structuredContent": fields]
    if let previewClick, image != nil { response["_meta"] = ["deepchat.dev/preview-click": previewClick] }
    return response
  }

  /// Called only after dispatch completed. A failed follow-up image must never cause an input replay.
  func resultAfterScreenshotFailure(_ fields: JSON, reason: ComputerUseError) throws -> JSON {
    var fields = fields
    fields["screenshot"] = ["status": "failed", "reason": reason.rawValue]
    let next: String
    switch reason {
    case .userIntervened, .interrupted:
      next = "Pause until the user resumes, then inspect the window before sending more input."
    case .recording, .accessibility, .inputMonitoring:
      next = "Stop and check permissions and input monitoring before continuing."
    default:
      next = "Call list_windows for this PID, then get_window_state with include_screenshot=true for the intended window. Continue only after verifying the result."
    }
    fields["message"] = "The requested input was posted once. The follow-up screenshot failed (\(reason.rawValue)). The app's result is unknown. Do not repeat the input. \(next)"
    return try result(fields)
  }

  func call(_ params: JSON) async throws -> JSON {
    guard let name = params["name"] as? String, let action = InputRequest.Action(rawValue: name),
      let args = (params["arguments"] ?? JSON()) as? JSON
    else { throw ComputerUseError.invalid }
    let request = try action.decode(args)
    let meta = params["_meta"] as? JSON
    let isPreview = meta?["deepchat.dev/preview"] as? Bool == true
    guard !isPreview || action == .observe else { throw ComputerUseError.invalid }
    try Task.checkCancellation()
    switch action {
    case .request, .check:
      switch request.permission {
      case .accessibility:
        let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        _ = AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
      case .screen: _ = CGRequestScreenCaptureAccess()
      case .input: _ = CGRequestListenEventAccess()
      case nil: break
      }
      return try result(["accessibility": AXIsProcessTrusted() && CGPreflightPostEventAccess(),
        "screen_recording": CGPreflightScreenCaptureAccess(),
        "input_monitoring": CGPreflightListenEventAccess()])
    case .apps:
      let apps: [JSON] = NSWorkspace.shared.runningApplications.compactMap { app in
        guard app.activationPolicy == .regular, let name = app.localizedName else { return nil }
        return ["name": name, "pid": app.processIdentifier, "bundle_id": app.bundleIdentifier ?? ""]
      }
      return try result(["apps": apps])
    case .launch:
      guard let identifier = request.bundle_id, !identifier.isEmpty,
        identifier != Bundle.main.bundleIdentifier,
        let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: identifier),
        url.isFileURL, url.pathExtension == "app", Bundle(url: url)?.bundleIdentifier == identifier
      else { throw ComputerUseError.unavailable }
      let config = NSWorkspace.OpenConfiguration()
      config.activates = false
      config.createsNewApplicationInstance = false
      let app = try await NSWorkspace.shared.openApplication(at: url, configuration: config)
      guard app.bundleIdentifier == identifier else { throw ComputerUseError.changed }
      return try result(["pid": app.processIdentifier, "bundle_id": identifier])
    case .windows:
      let windows: [JSON] = try await ComputerWindow.choices().compactMap { window in
        guard request.pid == nil || request.pid == window.pid else { return nil }
        return ["pid": window.pid, "window_id": window.id, "title": window.title]
      }
      return try result(["windows": windows])
    default: break
    }

    guard let pid = request.pid, let id = request.window_id,
      let scope = meta?["deepchat.dev/scope"] as? String,
      scope.utf8.count == 64, scope.allSatisfy(\.isHexDigit)
    else { throw ComputerUseError.invalid }
    // A private preview can only read the window just clicked in this scope. It cannot issue a snapshot.
    if isPreview {
      guard let preview = pendingPreviews.consume(for: scope) else { throw ComputerUseError.changed }
      defer { preview.monitor.stop() }
      let click = preview.click
      guard request.include_screenshot == true, click.window.pid == pid, click.window.id == id
      else { throw ComputerUseError.changed }
      let frame = try await withTaskCancellationHandler {
        try await click.window.captureAfterInput(x: click.x, y: click.y, width: click.width, height: click.height,
          captureFocus: false, check: preview.monitor.check).frame
      } onCancel: {
        preview.monitor.stop()
      }
      return try result(["pid": pid, "window_id": id], image: frame.image, previewClick: click.metadata(for: frame))
    }
    pendingPreviews.clear(for: scope)
    snapshots = snapshots.filter { $0.value.created.duration(to: .now) < .seconds(120) }
    let previous = snapshots.removeValue(forKey: scope)
    var fields: JSON = ["pid": pid, "window_id": id]
    let capture: (frame: ComputerFrame, image: Data)
    let previewClick: PreviewClick?
    if action == .observe {
      previewClick = nil
      guard let window = try await ComputerWindow.choices().first(where: { $0.pid == pid && $0.id == id })
      else { throw ComputerUseError.unavailable }
      fields["title"] = window.title
      guard request.include_screenshot == true else { return try result(fields) }
      capture = try await window.capture()
    } else {
      guard let previous, previous.id == request.snapshot_id, previous.frame.window.pid == pid,
        previous.frame.window.id == id else { throw ComputerUseError.staleSnapshot }
      previewClick = PreviewClick(request: request, source: previous.frame)
      AgentCursor.shared.begin(scope: scope)
      let outcome = try await previous.frame.apply(request) { monitor in
        guard let previewClick else { return }
        let now = ContinuousClock.now
        monitor.stopAfterPreviewDeadline(now.advanced(by: pendingPreviews.ttl))
        pendingPreviews.record((previewClick, monitor), for: scope, now: now)
      }
      fields["effect"] = "unverifiable"
      fields["message"] = "Input events were posted. Verify the effect with a fresh window snapshot before further input."
      fields["route"] = "synthetic_events"
      fields["delivery"] = ["status": "posted", "mode": "background", "delivered_count": 1] as JSON
      switch outcome {
      case .success(let after): capture = after
      case .failure(let error):
        let reason: ComputerUseError = error is CancellationError || Task.isCancelled ? .interrupted :
          (error as? ComputerUseError ?? .unavailable)
        return try resultAfterScreenshotFailure(fields, reason: reason)
      case nil: return try result(fields)
      }
    }

    if action == .observe {
      try Task.checkCancellation()
    } else if Task.isCancelled {
      return try resultAfterScreenshotFailure(fields, reason: .interrupted)
    }
    let (frame, image) = capture
    if snapshots.count >= 8, let oldest = snapshots.min(by: { $0.value.created < $1.value.created }) {
      snapshots.removeValue(forKey: oldest.key)
    }
    let snapshot = Snapshot(frame: frame)
    snapshots[scope] = snapshot
    fields["snapshot_id"] = snapshot.id
    fields["coordinate_space"] = "snapshot_pixels"
    fields["width"] = frame.width
    fields["height"] = frame.height
    var response = try result(fields, image: image, previewClick: previewClick?.metadata(for: frame))
    if action == .observe {
      let window = frame.window
      let bounds = window.bounds
      let cursor = AgentCursor.shared
      cursor.begin(scope: scope)
      if let point = cursor.observe(windowID: window.id, bounds: bounds, targetIsCurrent: {
        (try? window.checkIdentity()) != nil
      }) {
        // The isolated capture excludes our panel. Project its actual hotspot into this preview only.
        let x = Int((point.x - bounds.minX) * CGFloat(frame.width) / bounds.width)
        let y = Int((point.y - bounds.minY) * CGFloat(frame.height) / bounds.height)
        response["_meta"] = ["deepchat.dev/preview-pointer": ["snapshot_id": snapshot.id, "x": x, "y": y] as JSON]
      }
    }
    return response
  }
}
