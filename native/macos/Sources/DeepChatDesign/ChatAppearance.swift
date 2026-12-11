import SwiftUI

private struct ChatGlassAllowed: EnvironmentKey {
  static let defaultValue = true
}

extension EnvironmentValues {
  fileprivate var chatGlassAllowed: Bool {
    get { self[ChatGlassAllowed.self] }
    set { self[ChatGlassAllowed.self] = newValue }
  }
}

extension View {
  /// Lets a preview show the older appearance without changing system settings.
  public func chatAllowsGlass(_ allowed: Bool) -> some View {
    environment(\.chatGlassAllowed, allowed)
  }

  func chatGlass(in shape: some Shape, interactive: Bool = false) -> some View {
    modifier(ChatGlassModifier(shape: shape, interactive: interactive))
  }
}

@propertyWrapper
struct ChatUsesGlass: DynamicProperty {
  @Environment(\.chatGlassAllowed) private var allowed
  @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
  @Environment(\.colorSchemeContrast) private var contrast

  var wrappedValue: Bool {
    #if compiler(>=6.2)
    if #available(macOS 26, *) {
      return allowed && !reduceTransparency && contrast != .increased
    }
    #endif
    return false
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
      content.glassEffect(.regular.interactive(interactive && !reduceMotion), in: shape)
    } else {
      content
    }
    #else
    content
    #endif
  }
}

enum ChatMotion {
  static var control: Animation {
    if #available(macOS 14, *) { return .spring(duration: 0.28, bounce: 0.18) }
    return .easeOut(duration: 0.12)
  }

  static var transition: Animation {
    if #available(macOS 14, *) { return .spring(duration: 0.42, bounce: 0.16) }
    return .easeInOut(duration: 0.16)
  }
}
