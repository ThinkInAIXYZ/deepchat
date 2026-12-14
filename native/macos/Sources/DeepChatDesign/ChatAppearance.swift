import SwiftUI

private struct ChatGlassAllowedKey: EnvironmentKey {
  static let defaultValue = true
}

private struct ChatFontScaleKey: EnvironmentKey {
  static let defaultValue: CGFloat = 1.0
}

private struct ChatBodyFontFamilyKey: EnvironmentKey {
  static let defaultValue: String = ""
}

private struct ChatCodeFontFamilyKey: EnvironmentKey {
  static let defaultValue: String = ""
}

private struct ChatIsChineseKey: EnvironmentKey {
  static let defaultValue: Bool = Locale.preferredLanguages.first?.lowercased().hasPrefix("zh") == true
}

public enum ChatFontScalePreset: String, CaseIterable, Identifiable, Sendable {
  case compact
  case standard
  case large
  case extraLarge

  public var id: String { rawValue }

  public var multiplier: CGFloat {
    switch self {
    case .compact: return 0.92
    case .standard: return 1.0
    case .large: return 1.08
    case .extraLarge: return 1.18
    }
  }
}

extension EnvironmentValues {
  fileprivate var chatGlassAllowed: Bool {
    get { self[ChatGlassAllowedKey.self] }
    set { self[ChatGlassAllowedKey.self] = newValue }
  }

  public var chatFontScale: CGFloat {
    get { self[ChatFontScaleKey.self] }
    set { self[ChatFontScaleKey.self] = newValue }
  }

  public var chatBodyFontFamily: String {
    get { self[ChatBodyFontFamilyKey.self] }
    set { self[ChatBodyFontFamilyKey.self] = newValue }
  }

  public var chatCodeFontFamily: String {
    get { self[ChatCodeFontFamilyKey.self] }
    set { self[ChatCodeFontFamilyKey.self] = newValue }
  }

  public var chatIsChinese: Bool {
    get { self[ChatIsChineseKey.self] }
    set { self[ChatIsChineseKey.self] = newValue }
  }
}

extension View {
  /// Lets a preview or preference opt into the pre-Tahoe material appearance without changing system settings.
  public func chatAllowsGlass(_ allowed: Bool) -> some View {
    environment(\.chatGlassAllowed, allowed)
  }

  /// Scales chat typography smoothly across transcript and composer surfaces.
  public func chatFontScale(_ scale: CGFloat) -> some View {
    environment(\.chatFontScale, scale)
  }

  /// Applies user-selected body and code font families across Markdown & code blocks.
  public func chatFontFamilies(body: String, code: String) -> some View {
    environment(\.chatBodyFontFamily, body)
      .environment(\.chatCodeFontFamily, code)
  }

  /// Propagates active app language into DeepChatDesign views so built-in labels match instantly.
  public func chatIsChinese(_ isChinese: Bool) -> some View {
    environment(\.chatIsChinese, isChinese)
  }

  /// Applies macOS 26 Liquid Glass strictly as a background lens so foreground text and icon contrast never degrades.
  public func chatGlass(in shape: some Shape, interactive: Bool = false) -> some View {
    modifier(ChatGlassModifier(shape: shape, interactive: interactive))
  }

  /// Tactile elevated card surface with guaranteed contrast, crisp hairline border, and soft depth
  /// (used for Composer, Command Palette, Slash Popover, and Approval Docks).
  public func chatFloatingSurface(in shape: some InsettableShape, interactive: Bool = false) -> some View {
    modifier(ChatElevatedCardModifier(shape: shape))
  }

  /// Translucent floating overlay pill (used for Jump to Latest and Floating Find Bar over scrolling content),
  /// combining Liquid Glass background lensing on macOS 26+ with a guaranteed-contrast tinted veil and border.
  public func chatGlassPill(in shape: some InsettableShape, interactive: Bool = false) -> some View {
    modifier(ChatGlassPillModifier(shape: shape, interactive: interactive))
  }
}

@propertyWrapper
public struct ChatUsesGlass: DynamicProperty {
  @Environment(\.chatGlassAllowed) private var allowed
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  @Environment(\.colorSchemeContrast) private var contrast

  public init() {}

  public var wrappedValue: Bool {
    #if compiler(>=6.2)
    if #available(macOS 26, *) {
      return allowed && !reduceTransparency && contrast != .increased
    }
    #endif
    return false
  }
}

/// Groups sibling Liquid Glass controls on macOS 26+ so lenses merge cleanly, falling back seamlessly on earlier macOS.
public struct ChatGlassGroup<Content: View>: View {
  @ChatUsesGlass private var usesGlass
  private let spacing: CGFloat
  private let content: Content

  public init(spacing: CGFloat = 8, @ViewBuilder content: () -> Content) {
    self.spacing = spacing
    self.content = content()
  }

  public var body: some View {
    #if compiler(>=6.2)
    if #available(macOS 26, *), usesGlass {
      GlassEffectContainer(spacing: spacing) {
        content
      }
    } else {
      content
    }
    #else
    content
    #endif
  }
}

private struct ChatGlassModifier<S: Shape>: ViewModifier {
  @ChatUsesGlass private var usesGlass
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  let shape: S
  let interactive: Bool

  @ViewBuilder func body(content: Content) -> some View {
    #if compiler(>=6.2)
    if #available(macOS 26, *), usesGlass {
      content
        .background {
          Color.clear
            .glassEffect(.regular.interactive(interactive && !reduceMotion), in: shape)
        }
    } else {
      content
    }
    #else
    content
    #endif
  }
}

private struct ChatElevatedCardModifier<S: InsettableShape>: ViewModifier {
  @Environment(\.colorScheme) private var colorScheme
  let shape: S

  func body(content: Content) -> some View {
    content
      .background {
        shape.fill(ChatPalette.elevatedSurface)
      }
      .overlay {
        shape.strokeBorder(ChatPalette.separator, lineWidth: 1)
          .allowsHitTesting(false)
      }
      .shadow(color: ChatPalette.subtleShadow, radius: 2, y: 1)
      .shadow(
        color: ChatPalette.ambientShadow,
        radius: colorScheme == .dark ? 16 : 12,
        y: colorScheme == .dark ? 6 : 4
      )
  }
}

private struct ChatGlassPillModifier<S: InsettableShape>: ViewModifier {
  @ChatUsesGlass private var usesGlass
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.colorScheme) private var colorScheme
  let shape: S
  let interactive: Bool

  func body(content: Content) -> some View {
    content
      .background {
        #if compiler(>=6.2)
        if #available(macOS 26, *), usesGlass {
          shape.fill(ChatPalette.elevatedSurface.opacity(colorScheme == .dark ? 0.80 : 0.86))
            .background {
              Color.clear
                .glassEffect(.regular.interactive(interactive && !reduceMotion), in: shape)
            }
        } else {
          materialBackdrop
        }
        #else
        materialBackdrop
        #endif
      }
      .overlay {
        shape.strokeBorder(ChatPalette.separator, lineWidth: 1)
          .allowsHitTesting(false)
      }
      .shadow(color: ChatPalette.ambientShadow, radius: 10, y: 3)
  }

  @ViewBuilder private var materialBackdrop: some View {
    if reduceTransparency {
      shape.fill(ChatPalette.elevatedSurface)
    } else {
      shape.fill(.regularMaterial)
        .overlay(shape.fill(ChatPalette.elevatedSurface.opacity(colorScheme == .dark ? 0.62 : 0.78)))
    }
  }
}

public enum ChatMotion {
  public static var control: Animation {
    if #available(macOS 14, *) { return .spring(duration: 0.22, bounce: 0.14) }
    return .easeOut(duration: 0.12)
  }

  public static var transition: Animation {
    if #available(macOS 14, *) { return .spring(duration: 0.30, bounce: 0.10) }
    return .easeInOut(duration: 0.16)
  }

  public static var hover: Animation {
    .easeOut(duration: 0.13)
  }
}
