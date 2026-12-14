import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Electron `ChatMinimap.vue` parity: subtle hover-reveal conversation outline / turn minimap
/// on the trailing edge of long transcripts for instant jump-to-turn navigation.
struct ChatMinimapView: View {
  let messages: [ChatMessage]
  let onJumpTo: (String) -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var hovering = false

  private var visibleTurns: [ChatMessage] {
    messages.filter { !$0.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
  }

  var body: some View {
    if visibleTurns.count >= 4 {
      ZStack(alignment: .trailing) {
        if hovering {
          expandedOutline
            .transition(.opacity.combined(with: .scale(scale: 0.96, anchor: .trailing)))
        } else {
          compactRail
            .transition(.opacity)
        }
      }
      .padding(.trailing, 8)
      .onHover { isHovering in
        withAnimation(ChatMotion.hover) { hovering = isHovering }
      }
    }
  }

  private var compactRail: some View {
    VStack(alignment: .trailing, spacing: 5) {
      ForEach(visibleTurns.suffix(24)) { msg in
        let isUser = msg.role == "user"
        Capsule()
          .fill(isUser ? Color.accentColor.opacity(0.65) : ChatPalette.tertiaryText.opacity(0.45))
          .frame(width: isUser ? 14 : 9, height: 3)
      }
    }
    .padding(.vertical, 8)
    .padding(.horizontal, 6)
    .contentShape(Rectangle())
    .accessibilityHidden(true)
  }

  private var expandedOutline: some View {
    let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
    return VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 5) {
        Image(systemName: "list.bullet.indent")
          .font(.system(size: 10.5, weight: .semibold))
          .foregroundStyle(ChatPalette.secondaryText)
        Text(verbatim: prefs.text("Conversation Outline (\(visibleTurns.count))", zh: "对话大纲（\(visibleTurns.count) 条）"))
          .font(.system(size: 11, weight: .semibold))
          .foregroundStyle(ChatPalette.secondaryText)
        Spacer()
      }
      .padding(.horizontal, 10)
      .padding(.vertical, 8)

      Divider().opacity(0.55)

      ScrollView {
        VStack(alignment: .leading, spacing: 2) {
          ForEach(Array(visibleTurns.enumerated()), id: \.element.id) { idx, msg in
            let isUser = msg.role == "user"
            Button {
              onJumpTo(msg.id)
            } label: {
              HStack(spacing: 6) {
                Circle()
                  .fill(isUser ? Color.accentColor : ChatPalette.tertiaryText)
                  .frame(width: 5.5, height: 5.5)
                Text(verbatim: Self.previewLine(msg.text))
                  .font(.system(size: 11.5, weight: isUser ? .medium : .regular))
                  .foregroundStyle(isUser ? ChatPalette.text : ChatPalette.secondaryText)
                  .lineLimit(1)
                Spacer(minLength: 4)
                Text("#\(idx + 1)")
                  .font(.system(size: 9.5).monospacedDigit())
                  .foregroundStyle(ChatPalette.tertiaryText)
              }
              .padding(.horizontal, 8)
              .padding(.vertical, 5)
              .contentShape(Rectangle())
            }
            .buttonStyle(MinimapRowButtonStyle())
          }
        }
        .padding(6)
      }
      .frame(maxHeight: 280)
    }
    .frame(width: 224)
    .chatFloatingSurface(in: shape)
  }

  private static func previewLine(_ text: String) -> String {
    let cleaned = text
      .replacingOccurrences(of: "\n", with: " ")
      .trimmingCharacters(in: .whitespacesAndNewlines)
    return cleaned.count > 44 ? String(cleaned.prefix(44)) + "…" : cleaned
  }
}

private struct MinimapRowButtonStyle: ButtonStyle {
  @State private var hovering = false

  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .background(
        hovering || configuration.isPressed ? ChatPalette.hoverFill : .clear,
        in: RoundedRectangle(cornerRadius: 6, style: .continuous)
      )
      .onHover { hovering = $0 }
  }
}
