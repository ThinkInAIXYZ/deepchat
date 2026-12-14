import AppKit
import SwiftUI

struct ACPCheckSheet: View {
  @ObservedObject var chats: ACPChatStore
  @Environment(\.dismiss) private var dismiss
  @State private var selection: SelectedACPExecutable?
  @State private var running: Progress?
  @State private var status: LocalizedStringKey?

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text("Local ACP Agents").font(.title2.weight(.semibold))
      Text("Choose an Agent executable that accepts ACP over standard input and output without arguments.")
      ForEach(chats.agents) { agent in
        HStack {
          Text(verbatim: agent.executable.url.path).lineLimit(2).textSelection(.enabled)
          Spacer()
          Button("Remove") {
            do { try chats.remove(agent); status = "Agent removed from New Chat." }
            catch { status = "Could not remove this Agent." }
          }
          .disabled(running != nil || !chats.available)
        }
      }
      Button(selection == nil ? "Choose Executable…" : "Change Executable…", action: choose)
        .disabled(running != nil)
      if let selection {
        Text(verbatim: selection.url.path).font(.callout).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
        Text("Check Connection runs this program now. Add to New Chat saves it for use when you select this Agent and send a message. The program runs with your macOS user permissions and can access files and the network.")
      }
      if let status { Text(status).foregroundStyle(.secondary) }
      HStack {
        Button("Done") { dismiss() }.keyboardShortcut(.cancelAction)
          .disabled(running != nil)
        Spacer()
        if let running {
          ProgressView().controlSize(.small).accessibilityLabel("Checking connection")
          Button("Cancel Check") { running.cancel() }
        } else {
          Button("Check Connection", action: check).disabled(selection == nil)
          Button("Add to New Chat") {
            guard let selection else { return }
            do { try chats.register(selection); self.selection = nil; status = "Agent added. Select it in New Chat to start a conversation." }
            catch { status = "Could not save the Agent. Choose its executable again." }
          }
          .disabled(selection == nil || !chats.available)
        }
      }
    }
    .padding(20)
    .frame(width: 460)
    .interactiveDismissDisabled(running != nil)
    .onDisappear { running?.cancel() }
  }

  private func choose() {
    let panel = NSOpenPanel()
    panel.title = NSLocalizedString("Choose Local ACP Executable", comment: "")
    panel.canChooseDirectories = false
    panel.canChooseFiles = true
    panel.allowsMultipleSelection = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do {
      selection = try SelectedACPExecutable(url)
      status = nil
    } catch {
      selection = nil
      status = "Choose a local executable file with standard user privileges."
    }
  }

  private func check() {
    guard let selection, running == nil else { return }
    status = nil
    running = LocalACPCheck.start(selection) { result in
      running = nil
      switch result {
      case .success: status = "The program supports ACP v1. Connection closed."
      case .failure(.cancelled): status = "Connection check cancelled."
      case .failure(.timedOut): status = "The program did not respond in time."
      case .failure(.invalidSelection):
        self.selection = nil
        status = "The executable changed or is unavailable. Choose it again."
      case .failure(.failed): status = "Could not establish an ACP v1 connection."
      }
    }
  }
}
