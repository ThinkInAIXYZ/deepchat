import SwiftUI

/// Like the Electron interaction dock, opens for a new request and can be collapsed in place.
struct ToolApprovalDock: View {
  let toolName: String
  let canDeny: Bool
  let onDeny: () -> Void
  @State private var expanded = true

  var body: some View {
    DisclosureGroup(isExpanded: $expanded) {
      HStack(spacing: 12) {
        VStack(alignment: .leading, spacing: 3) {
          Text(verbatim: toolName).lineLimit(1).truncationMode(.middle)
          Text("This request can’t be reviewed here.").foregroundStyle(.secondary)
        }
        .font(.caption)
        Spacer()
        Button("Deny", action: onDeny).disabled(!canDeny)
      }
      .padding(.top, 6)
    } label: {
      Label("Tool requires approval", systemImage: "lock.shield")
        .font(.subheadline)
    }
    .padding(10)
    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
  }
}
