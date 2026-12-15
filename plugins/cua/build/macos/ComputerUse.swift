import AppKit

/// The Electron plugin starts exactly one stdio peer. Keep input and event taps on the main run loop.
@main
@MainActor
final class ComputerUse {
  private static let version = "1.0.0"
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
      print("DeepChat Computer Use \(version)")
    case ["dump-docs", "--type", "mcp", "--pretty"]:
      write(["version": version, "tools": InputRequest.Action.allCases.map { $0.descriptor(live: false) }])
    case ["mcp", "--embedded"]:
      guard ProcessInfo.processInfo.environment["DEEPCHAT_PLUGIN_ID"] == "com.deepchat.plugins.cua"
      else { exit(64) }
      NSApplication.shared.setActivationPolicy(.prohibited)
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

  private func receive(_ line: String) {
    guard line.utf8.count <= 65536,
      let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? JSON,
      message["jsonrpc"] as? String == "2.0", let method = message["method"] as? String
    else {
      Self.write(["jsonrpc": "2.0", "id": NSNull(),
        "error": ["code": -32600, "message": "Invalid request"] as JSON])
      return
    }
    let params = message["params"] as? JSON ?? [:]
    guard let id = message["id"] as? NSObject, id is NSString || id is NSNumber else {
      if method == "notifications/cancelled", let active, active.id.isEqual(params["requestId"]) {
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
        "serverInfo": ["name": "deepchat-computer-use", "version": Self.version]])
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
          let cleanup = error as? IncompleteInputCleanup
          let cause = cleanup?.cause ?? error
          let code = Task.isCancelled ? "interrupted" : (cause as? ComputerUseError)?.rawValue ?? "unavailable"
          let warning = cleanup == nil ? "" : " Input cleanup incomplete. A key or mouse button may still be pressed."
          reply(["isError": true, "content": [["type": "text",
            "text": "Computer Use failed (\(code)).\(warning) Verify state before any further input."]]])
        }
      }, preview)
    default: fail(-32601, "Unsupported method")
    }
  }
}
