import DeepChatHostProtocol
import SwiftUI

struct AgentToolRow: Equatable, Identifiable {
  struct ID: Hashable {
    let request: String
    let call: String
  }

  let id: ID
  let sequence: UInt64
  private(set) var name: String?
  private(set) var state: ChatToolActivity.Kind = .requested

  static func precedes(_ lhs: Self, _ rhs: Self) -> Bool {
    if lhs.sequence != rhs.sequence { return lhs.sequence < rhs.sequence }
    if lhs.id.request != rhs.id.request { return lhs.id.request < rhs.id.request }
    return lhs.id.call < rhs.id.call
  }

  mutating func apply(_ event: ChatToolActivity) {
    if let name = event.name, !name.isEmpty { self.name = name }
    switch state {
    case .succeeded, .failed: break
    case .running where event.kind == .requested: break
    default: state = event.kind
    }
  }
}

struct AgentToolStatusView: View {
  let tool: AgentToolRow
  let generating: Bool

  private var status: LocalizedStringKey {
    switch tool.state {
    case .requested: return generating ? "Requested" : "Not finished"
    case .running: return generating ? "Running" : "Not finished"
    case .succeeded: return "Completed"
    case .failed: return "Failed"
    }
  }

  private var icon: String {
    switch tool.state {
    case .requested: return "hammer"
    case .running: return "ellipsis.circle"
    case .succeeded: return "checkmark.circle"
    case .failed: return "exclamationmark.circle"
    }
  }

  var body: some View {
    HStack(spacing: 8) {
      Image(systemName: icon).accessibilityHidden(true)
      Text(verbatim: tool.name ?? NSLocalizedString("Agent tool", comment: ""))
        .fontWeight(.medium).lineLimit(1)
      Text(status).foregroundStyle(.secondary)
    }
    .font(.caption)
    .padding(.horizontal, 10)
    .padding(.vertical, 7)
    .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
    .accessibilityElement(children: .combine)
  }
}
