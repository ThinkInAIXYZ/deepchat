import DeepChatHostProtocol
import SwiftUI

struct ContextUsageIndicator: View {
  let usage: ChatContextUsage
  let isUpdating: Bool

  var body: some View {
    let ratio = Double(usage.estimatedInputTokens) / Double(usage.contextWindow)
    let percent = min(ratio, 1).formatted(.percent.precision(.fractionLength(0)))
    let shownPercent = ratio > 1 ? ">\(percent)" : percent
    let used = usage.estimatedInputTokens.formatted()
    let window = usage.contextWindow.formatted()
    let description: Text = isUpdating
      ? Text("Last estimated context: \(used) of \(window) tokens. Updates after the reply.")
      : Text("Estimated context: \(used) of \(window) tokens.")
    HStack(spacing: 5) {
      Image(systemName: isUpdating ? "clock" : "gauge")
      ProgressView(value: min(1, ratio))
        .progressViewStyle(.linear)
        .frame(width: 36)
      Text(verbatim: shownPercent).monospacedDigit()
    }
    .font(.caption2)
    .foregroundStyle(.secondary)
    .help(description)
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(description)
  }
}
