import DeepChatDesign
import SwiftUI

/// Clean shadcn/Electron-aligned input, card, badge, and button primitives for native Settings views.
struct DCField: View {
  let label: String
  var placeholder: String = ""
  @Binding var text: String
  var monospaced: Bool = false
  var hint: String? = nil
  var disabled: Bool = false

  @FocusState private var focused: Bool

  var body: some View {
    VStack(alignment: .leading, spacing: 5) {
      Text(verbatim: label)
        .font(.system(size: 12, weight: .medium))
        .foregroundStyle(ChatPalette.text)

      TextField(placeholder, text: $text)
        .textFieldStyle(.plain)
        .font(monospaced ? .system(size: 12.5, design: .monospaced) : .system(size: 13))
        .foregroundStyle(ChatPalette.text)
        .focused($focused)
        .disabled(disabled)
        .padding(.horizontal, 10)
        .frame(height: 34)
        .background(
          disabled ? ChatPalette.mutedSurface.opacity(0.6) : ChatPalette.canvas,
          in: RoundedRectangle(cornerRadius: 8, style: .continuous)
        )
        .overlay {
          RoundedRectangle(cornerRadius: 8, style: .continuous)
            .strokeBorder(
              focused ? Color.accentColor.opacity(0.75) : ChatPalette.subtleBorder,
              lineWidth: focused ? 1.5 : 1
            )
        }

      if let hint, !hint.isEmpty {
        Text(verbatim: hint)
          .font(.system(size: 11))
          .foregroundStyle(ChatPalette.tertiaryText)
      }
    }
  }
}

struct DCSecureField: View {
  let label: String
  var placeholder: String = ""
  @Binding var text: String
  var hint: String? = nil
  var badge: String? = nil

  @State private var revealed = false
  @FocusState private var focused: Bool

  var body: some View {
    VStack(alignment: .leading, spacing: 5) {
      HStack(spacing: 6) {
        Text(verbatim: label)
          .font(.system(size: 12, weight: .medium))
          .foregroundStyle(ChatPalette.text)
        if let badge, !badge.isEmpty {
          DCCapsuleBadge(text: badge, tint: ChatPalette.success, bg: ChatPalette.success.opacity(0.12))
        }
        Spacer()
      }

      HStack(spacing: 6) {
        Group {
          if revealed {
            TextField(placeholder, text: $text)
          } else {
            SecureField(placeholder, text: $text)
          }
        }
        .textFieldStyle(.plain)
        .font(.system(size: 12.5, design: .monospaced))
        .foregroundStyle(ChatPalette.text)
        .focused($focused)

        Button {
          revealed.toggle()
        } label: {
          Image(systemName: revealed ? "eye.slash" : "eye")
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
            .frame(width: 24, height: 24)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
      }
      .padding(.leading, 10)
      .padding(.trailing, 6)
      .frame(height: 34)
      .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
      .overlay {
        RoundedRectangle(cornerRadius: 8, style: .continuous)
          .strokeBorder(
            focused ? Color.accentColor.opacity(0.75) : ChatPalette.subtleBorder,
            lineWidth: focused ? 1.5 : 1
          )
      }

      if let hint, !hint.isEmpty {
        Text(verbatim: hint)
          .font(.system(size: 11))
          .foregroundStyle(ChatPalette.tertiaryText)
      }
    }
  }
}

struct DCSearchField: View {
  let placeholder: String
  @Binding var text: String
  @FocusState private var focused: Bool

  var body: some View {
    HStack(spacing: 7) {
      Image(systemName: "magnifyingglass")
        .font(.system(size: 12, weight: .medium))
        .foregroundStyle(ChatPalette.tertiaryText)
      TextField(placeholder, text: $text)
        .textFieldStyle(.plain)
        .font(.system(size: 12.5))
        .foregroundStyle(ChatPalette.text)
        .focused($focused)
      if !text.isEmpty {
        Button { text = "" } label: {
          Image(systemName: "xmark.circle.fill")
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        .buttonStyle(.plain)
      }
    }
    .padding(.horizontal, 9)
    .frame(height: 32)
    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 8, style: .continuous)
        .strokeBorder(
          focused ? Color.accentColor.opacity(0.65) : ChatPalette.subtleBorder,
          lineWidth: focused ? 1.25 : 1
        )
    }
  }
}

struct DCSectionCard<HeaderTrailing: View, Content: View>: View {
  let title: String?
  let subtitle: String?
  let headerTrailing: HeaderTrailing
  let content: Content

  init(
    _ title: String? = nil,
    subtitle: String? = nil,
    @ViewBuilder headerTrailing: () -> HeaderTrailing,
    @ViewBuilder content: () -> Content
  ) {
    self.title = title
    self.subtitle = subtitle
    self.headerTrailing = headerTrailing()
    self.content = content()
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      if title != nil || subtitle != nil || HeaderTrailing.self != EmptyView.self {
        HStack(alignment: .top, spacing: 12) {
          VStack(alignment: .leading, spacing: 2) {
            if let title {
              Text(verbatim: title)
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
            }
            if let subtitle {
              Text(verbatim: subtitle)
                .font(.system(size: 11.5))
                .foregroundStyle(ChatPalette.secondaryText)
            }
          }
          Spacer(minLength: 8)
          headerTrailing
        }
      }
      content
    }
    .padding(16)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(ChatPalette.surface, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 11, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
    }
  }
}

extension DCSectionCard where HeaderTrailing == EmptyView {
  init(
    _ title: String? = nil,
    subtitle: String? = nil,
    @ViewBuilder content: () -> Content
  ) {
    self.init(title, subtitle: subtitle, headerTrailing: { EmptyView() }, content: content)
  }
}

struct DCCapsuleBadge: View {
  let text: String
  var tint: Color = ChatPalette.secondaryText
  var bg: Color = ChatPalette.mutedSurface

  var body: some View {
    Text(verbatim: text)
      .font(.system(size: 10, weight: .semibold))
      .foregroundStyle(tint)
      .padding(.horizontal, 6.5)
      .padding(.vertical, 2)
      .background(bg, in: Capsule())
  }
}

struct DCPrimaryButton: View {
  let title: String
  var icon: String? = nil
  var loading: Bool = false
  var disabled: Bool = false
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      HStack(spacing: 6) {
        if loading {
          ProgressView().controlSize(.mini)
        } else if let icon {
          Image(systemName: icon).font(.system(size: 11.5, weight: .semibold))
        }
        Text(verbatim: title)
          .font(.system(size: 12.5, weight: .medium))
      }
      .foregroundStyle(ChatPalette.onAction)
      .padding(.horizontal, 12)
      .frame(height: 30)
      .background(
        ChatPalette.action.opacity(hovering && !disabled ? 0.88 : 1),
        in: RoundedRectangle(cornerRadius: 7.5, style: .continuous)
      )
      .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
    }
    .buttonStyle(.plain)
    .disabled(disabled || loading)
    .opacity(disabled || loading ? 0.45 : 1)
    .onHover { hovering = $0 }
  }
}

struct DCOutlineButton: View {
  let title: String
  var icon: String? = nil
  var destructive: Bool = false
  var loading: Bool = false
  var disabled: Bool = false
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      HStack(spacing: 6) {
        if loading {
          ProgressView().controlSize(.mini)
        } else if let icon {
          Image(systemName: icon).font(.system(size: 11.5, weight: .medium))
        }
        Text(verbatim: title)
          .font(.system(size: 12.5, weight: .medium))
      }
      .foregroundStyle(destructive ? ChatPalette.danger : ChatPalette.text)
      .padding(.horizontal, 11)
      .frame(height: 30)
      .background(
        hovering && !disabled ? ChatPalette.hoverFill : ChatPalette.canvas,
        in: RoundedRectangle(cornerRadius: 7.5, style: .continuous)
      )
      .overlay {
        RoundedRectangle(cornerRadius: 7.5, style: .continuous)
          .strokeBorder(
            destructive ? ChatPalette.danger.opacity(0.35) : ChatPalette.subtleBorder,
            lineWidth: 1
          )
      }
      .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
    }
    .buttonStyle(.plain)
    .disabled(disabled || loading)
    .opacity(disabled || loading ? 0.45 : 1)
    .onHover { hovering = $0 }
  }
}

struct HeaderIconButton: View {
  let systemImage: String
  var isActive: Bool = false
  let help: String
  var disabled: Bool = false
  let action: () -> Void
  @State private var hovering = false

  var body: some View {
    Button(action: action) {
      Image(systemName: systemImage)
        .font(.system(size: 13, weight: .medium))
        .foregroundStyle(
          isActive
            ? Color.accentColor
            : (hovering && !disabled ? ChatPalette.text : ChatPalette.secondaryText)
        )
        .frame(width: 28, height: 28)
        .background(
          isActive
            ? ChatPalette.accentSoft
            : (hovering && !disabled ? ChatPalette.hoverFill : .clear),
          in: RoundedRectangle(cornerRadius: 7, style: .continuous)
        )
        .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
    }
    .buttonStyle(.plain)
    .disabled(disabled)
    .opacity(disabled ? 0.42 : 1)
    .onHover { hovering = $0 }
    .help(help)
    .accessibilityLabel(help)
  }
}

struct DCProviderIcon: View {
  let providerID: String
  let driverKind: String
  var size: CGFloat = 24

  var body: some View {
    BrandIconView(
      providerID: providerID,
      driverKind: driverKind,
      size: size,
      framed: true
    )
  }
}
