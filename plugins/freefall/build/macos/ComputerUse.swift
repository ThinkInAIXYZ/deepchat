import AppKit

/// The Electron plugin starts exactly one stdio peer. Keep input on the main run loop and interrupt monitoring on its own run loop.
@main
@MainActor
final class ComputerUse {
  private static let version = "1.0.0"
  private static let maximumRequestBytes = 65_536
  private let tools = ComputerTools()
  private var initialized = false
  private var active: (id: NSObject, task: Task<Void, Never>, preview: Bool)?
  private var closing = false

  private static func write(_ object: JSON) {
    guard var data = try? JSONSerialization.data(withJSONObject: object, options: [.withoutEscapingSlashes])
    else { exit(1) }
    data.append(10)
    do { try FileHandle.standardOutput.write(contentsOf: data) } catch { exit(1) }
  }

  static func main() {
    signal(SIGPIPE, SIG_IGN)
    switch Array(CommandLine.arguments.dropFirst()) {
    case ["--version"]:
      print("DeepChat Freefall \(version)")
    case ["dump-docs", "--type", "mcp", "--pretty"]:
      write(["version": version, "tools": InputRequest.Action.allCases.map { $0.descriptor(live: false) }])
    case ["mcp", "--embedded"]:
      guard ProcessInfo.processInfo.environment["DEEPCHAT_PLUGIN_ID"] == "com.deepchat.plugins.freefall"
      else { exit(64) }
      // The accessory helper can show a nonactivating input marker without a Dock icon.
      NSApplication.shared.setActivationPolicy(.accessory)
      let server = ComputerUse()
      DispatchQueue.global().async {
        while let line = readLine() {
          DispatchQueue.main.sync { server.receive(line) }
        }
        DispatchQueue.main.async {
          server.closing = true
          guard let active = server.active else { exit(0) }
          active.task.cancel()
        }
      }
      NSApplication.shared.run()
    default: exit(64)
    }
  }

  private static func validRequestID(_ value: Any?) -> NSObject? {
    if let string = value as? NSString { return string }
    guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID(),
      number.doubleValue.isFinite, number.doubleValue.rounded() == number.doubleValue else { return nil }
    // Foundation preserves high-precision JSON numbers as decimals, even when Double loses the fraction.
    if let precise = number as? NSDecimalNumber {
      var decimal = precise.decimalValue
      var integral = Decimal()
      NSDecimalRound(&integral, &decimal, 0, .down)
      if integral != decimal { return nil }
    }
    return number
  }

  static func extractRequestID(from line: String) -> NSObject? {
    let bytes = Array(line.utf8)
    var index = 0
    func skipWhitespace() {
      while index < bytes.count, [0x20, 0x09, 0x0A, 0x0D].contains(bytes[index]) { index += 1 }
    }
    func readStringRange() -> Range<Int>? {
      guard index < bytes.count, bytes[index] == 0x22 else { return nil }
      let start = index
      index += 1
      while index < bytes.count {
        if bytes[index] == 0x5C { index += 2; continue }
        if bytes[index] == 0x22 { index += 1; return start..<index }
        index += 1
      }
      return nil
    }
    func isIDKey(_ range: Range<Int>) -> Bool {
      if range.count == 4, bytes[range.lowerBound + 1] == 0x69, bytes[range.lowerBound + 2] == 0x64 {
        return true
      }
      // Longest valid JSON encoding of "id" is "\u0069\u0064" (14 bytes).
      guard range.count <= 14, bytes[range].contains(0x5C) else { return false }
      return (try? JSONSerialization.jsonObject(
        with: Data(bytes[range]), options: .fragmentsAllowed)) as? String == "id"
    }
    skipWhitespace()
    guard index < bytes.count, bytes[index] == 0x7B else { return nil }
    index += 1
    var depth = 1
    var expectingKey = true
    while index < bytes.count, depth > 0 {
      skipWhitespace()
      guard index < bytes.count else { break }
      let byte = bytes[index]
      if depth == 1, expectingKey {
        if byte == 0x7D { return nil }
        guard let keyRange = readStringRange() else { return nil }
        skipWhitespace()
        guard index < bytes.count, bytes[index] == 0x3A else { return nil }
        index += 1
        skipWhitespace()
        expectingKey = false
        if isIDKey(keyRange) {
          guard index < bytes.count else { return nil }
          let valueStart = index
          if bytes[index] == 0x22 {
            guard let valueRange = readStringRange(), valueRange.count <= maximumRequestBytes else { return nil }
            let fragment = try? JSONSerialization.jsonObject(
              with: Data(bytes[valueRange]), options: .fragmentsAllowed)
            return validRequestID(fragment)
          }
          while index < bytes.count, ![0x2C, 0x7D, 0x20, 0x09, 0x0A, 0x0D].contains(bytes[index]) {
            index += 1
          }
          guard index > valueStart, index - valueStart <= maximumRequestBytes else { return nil }
          let fragment = try? JSONSerialization.jsonObject(
            with: Data(bytes[valueStart..<index]), options: .fragmentsAllowed)
          return validRequestID(fragment)
        }
        continue
      }
      if byte == 0x22 {
        guard readStringRange() != nil else { return nil }
      } else if byte == 0x7B || byte == 0x5B {
        depth += 1
        index += 1
      } else if byte == 0x7D || byte == 0x5D {
        depth -= 1
        index += 1
      } else if byte == 0x2C, depth == 1 {
        expectingKey = true
        index += 1
      } else {
        index += 1
      }
    }
    return nil
  }

  private func receive(_ line: String) {
    if line.utf8.count > Self.maximumRequestBytes {
      Self.write(["jsonrpc": "2.0", "id": Self.extractRequestID(from: line) ?? NSNull(),
        "error": ["code": -32600, "message": "Request exceeds maximum size"] as JSON])
      return
    }
    guard let object = try? JSONSerialization.jsonObject(with: Data(line.utf8), options: .fragmentsAllowed) else {
      Self.write(["jsonrpc": "2.0", "id": NSNull(),
        "error": ["code": -32700, "message": "Parse error"] as JSON])
      return
    }
    let message = object as? JSON
    let id = Self.validRequestID(message?["id"])
    guard let message, message["jsonrpc"] as? String == "2.0", let method = message["method"] as? String,
      message["id"] == nil || id != nil else {
      Self.write(["jsonrpc": "2.0", "id": id ?? NSNull(),
        "error": ["code": -32600, "message": "Invalid request"] as JSON])
      return
    }
    let params = message["params"] as? JSON ?? [:]
    guard let id else {
      if method == "notifications/cancelled", let active, let target = Self.validRequestID(params["requestId"]),
        active.id.isEqual(target) {
        active.task.cancel()
      }
      return
    }
    func reply(_ result: JSON) {
      Self.write(["jsonrpc": "2.0", "id": id, "result": result])
    }
    func fail(_ code: Int, _ reason: String) {
      Self.write(["jsonrpc": "2.0", "id": id, "error": ["code": code, "message": reason] as JSON])
    }
    switch method {
    case "initialize" where !initialized:
      initialized = true
      reply(["protocolVersion": "2025-06-18", "capabilities": ["tools": JSON()],
        "serverInfo": ["name": "freefall", "version": Self.version]])
    case "ping": reply([:])
    case "tools/list" where initialized:
      reply(["tools": InputRequest.Action.allCases.map { $0.descriptor(live: true) }])
    case "tools/call" where initialized:
      let preview = params["name"] as? String == InputRequest.Action.observe.rawValue &&
        (params["_meta"] as? JSON)?["deepchat.dev/preview"] as? Bool == true
      let previous = active
      if let previous {
        guard previous.preview, !preview, previous.id != id else { return fail(-32000, "Computer Use is busy") }
        previous.task.cancel()
      }
      active = (id, Task {
        await previous?.task.value
        defer {
          if active?.id == id {
            active = nil
            if closing { exit(0) }
          }
        }
        do {
          let result = try await tools.call(params)
          // A cancelled follow-up capture cannot undo an already posted action.
          if (result["structuredContent"] as? JSON)?["delivery"] == nil { try Task.checkCancellation() }
          reply(result)
        } catch {
          let partial = error as? PartialInputDelivery
          let reason = Task.isCancelled ? ComputerUseError.interrupted :
            ((partial?.cause ?? error) as? ComputerUseError ?? .unavailable)
          var detail = reason.guidance
          if let partial {
            detail = "Some input events were posted. Inspect the result before continuing. " + detail
            if partial.cleanupIncomplete { detail += " A key or mouse button may still be pressed." }
          } else if [.staleSnapshot, .appearanceChanged, .keyboardFocusChanged, .editorChanged, .userIntervened].contains(reason) {
            detail = "No input was posted. " + detail
          }
          reply(["isError": true, "content": [["type": "text",
            "text": "Computer Use failed (\(reason.rawValue)). \(detail)"]]])
        }
      }, preview)
    default: fail(-32601, "Unsupported method")
    }
  }
}
