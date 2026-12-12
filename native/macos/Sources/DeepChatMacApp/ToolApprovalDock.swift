import DeepChatHostProtocol
import SwiftUI

struct WorkspaceApprovalDockID: Hashable {
  let sessionID: String
  let generation: UInt64
  let approvalID: String
}

/// Like the Electron interaction dock, opens for a new request and can be collapsed in place.
struct ToolApprovalDock: View {
  let approval: ChatPendingApproval
  let enabled: Bool
  let canReview: Bool
  let onReview: () async -> ChatWorkspaceApprovalReview?
  let onAllow: (ChatWorkspaceApprovalReview) async -> Void
  let onDeny: () -> Void
  @State private var expanded = true
  @State private var review: ChatWorkspaceApprovalReview?

  var body: some View {
    DisclosureGroup(isExpanded: $expanded) {
      HStack(spacing: 12) {
        VStack(alignment: .leading, spacing: 3) {
          Text(verbatim: approval.toolName).lineLimit(1).truncationMode(.middle)
          if !canReview {
            Text("This request can’t be reviewed here.").foregroundStyle(.secondary)
          }
        }
        .font(.caption)
        Spacer()
        Button("Deny", action: onDeny).disabled(!enabled)
        if canReview {
          Button("Review…") { Task { review = await onReview() } }.disabled(!enabled)
        }
      }
      .padding(.top, 6)
    } label: {
      Label("Tool requires approval", systemImage: "lock.shield")
        .font(.subheadline)
    }
    .padding(10)
    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
    .sheet(isPresented: Binding(get: { review != nil }, set: { if !$0 { review = nil } })) {
      if let current = review {
        VStack(alignment: .leading, spacing: 14) {
          Text("List workspace names?").font(.headline)
          Text("The agent will receive up to 64 names from this folder. The tool reads names only, scans up to 256 entries at the top level, and skips names starting with a dot.")
            .fixedSize(horizontal: false, vertical: true)
          ScrollView {
            Text(verbatim: current.workspacePath)
              .font(.system(.callout, design: .monospaced))
              .textSelection(.enabled)
              .frame(maxWidth: .infinity, alignment: .leading)
          }
          HStack {
            Spacer()
            Button("Cancel") { review = nil }.keyboardShortcut(.cancelAction)
            Button("Allow Once") {
              guard review == current else { return }
              review = nil
              Task { await onAllow(current) }
            }
            .disabled(!enabled || !canReview)
          }
        }
        .padding(20)
        .frame(width: 460, height: 245)
      }
    }
  }
}
