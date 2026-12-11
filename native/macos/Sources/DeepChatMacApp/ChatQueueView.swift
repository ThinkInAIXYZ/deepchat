import DeepChatHostProtocol
import SwiftUI

struct ChatQueueView: View {
  let inputs: [ChatQueuedInput]
  let capacity: Int?
  let canRemove: Bool
  let remove: (String) -> Void

  var body: some View {
    if !inputs.isEmpty {
      VStack(alignment: .leading, spacing: 7) {
        Group {
          if let capacity {
            Label("Queued \(inputs.count)/\(capacity)", systemImage: "text.badge.clock")
          } else {
            Label("Queued Messages", systemImage: "text.badge.clock")
          }
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(.secondary)
        .accessibilityAddTraits(.isHeader)
        ScrollView {
          VStack(alignment: .leading, spacing: 4) {
            ForEach(inputs) { input in
              HStack(spacing: 8) {
                Text(verbatim: input.text)
                  .font(.callout)
                  .lineLimit(2)
                  .frame(maxWidth: .infinity, alignment: .leading)
                if input.isRemovable {
                  Button {
                    remove(input.id)
                  } label: {
                    Image(systemName: "xmark.circle")
                  }
                  .buttonStyle(.borderless)
                  .disabled(!canRemove)
                  .help("Remove queued message")
                  .accessibilityLabel("Remove queued message: \(input.text)")
                } else {
                  Text("Starting…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
              }
              .padding(.vertical, 3)
            }
          }
        }
        .frame(maxHeight: 120)
        .fixedSize(horizontal: false, vertical: true)
        if let capacity, inputs.count >= capacity {
          Text("Waiting lane is full (max \(capacity)).")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
      }
      .padding(10)
      .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
    }
  }
}
