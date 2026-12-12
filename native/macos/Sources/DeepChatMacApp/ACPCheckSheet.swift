import AppKit
import SwiftUI

struct ACPCheckSheet: View {
  @Environment(\.dismiss) private var dismiss
  @State private var selection: SelectedACPExecutable?
  @State private var running: Progress?
  @State private var status: LocalizedStringKey?

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text("Check Local ACP Agent").font(.title2.weight(.semibold))
      Text("Choose an Agent executable that accepts ACP over standard input and output without arguments.")
      Button(selection == nil ? "Choose Executable…" : "Change Executable…", action: choose)
        .disabled(running != nil)
      if let selection {
        Text(verbatim: selection.url.path).font(.callout).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
        Text("Check Connection runs this program with your macOS user permissions. It can read or change files and access the network. Only run a program you trust.")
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
