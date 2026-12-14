import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

struct ContextUsageIndicator: View {
  let usage: ChatContextUsage
  let isUpdating: Bool
  @ObservedObject private var prefs = AppPreferences.shared

  var body: some View {
    let ratio = Double(usage.estimatedInputTokens) / Double(max(usage.contextWindow, 1))
    let clamped = min(max(ratio, 0), 1)
    let percent = clamped.formatted(.percent.precision(.fractionLength(0)))
    let shownPercent = ratio > 1 ? ">\(percent)" : percent
    let used = usage.estimatedInputTokens.formatted()
    let window = usage.contextWindow.formatted()
    let tint: Color = ratio >= 0.92 ? ChatPalette.danger : ratio >= 0.75 ? ChatPalette.warning : Color.accentColor
    let description = isUpdating
      ? prefs.text(
        "Last estimated context: \(used) of \(window) tokens. Updates after the reply.",
        zh: "上次估算上下文：\(used) / \(window) tokens，回复完成后更新。"
      )
      : prefs.text(
        "Estimated context: \(used) of \(window) tokens.",
        zh: "估算上下文占用：\(used) / \(window) tokens。"
      )

    HStack(spacing: 5) {
      ZStack {
        Circle()
          .stroke(ChatPalette.separator, lineWidth: 2)
        Circle()
          .trim(from: 0, to: clamped)
          .stroke(tint, style: StrokeStyle(lineWidth: 2, lineCap: .round))
          .rotationEffect(.degrees(-90))
      }
      .frame(width: 12, height: 12)
      .opacity(isUpdating ? 0.6 : 1)

      Text(verbatim: shownPercent)
        .font(.system(size: 10.5, weight: .medium).monospacedDigit())
        .foregroundStyle(ratio >= 0.75 ? tint : ChatPalette.secondaryText)
    }
    .padding(.horizontal, 7)
    .padding(.vertical, 3)
    .background(ChatPalette.hoverFill.opacity(0.55), in: Capsule())
    .help(description)
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(Text(verbatim: description))
  }
}
