import AppKit
import SwiftUI

/// The neutral surface hierarchy from DeepChat, with native system focus and high-contrast labels.
public enum ChatPalette {
  public static let canvas = adaptive(0xffffff, 0x1e1e20)
  public static let surface = adaptive(0xffffff, 0x252527)
  public static let mutedSurface = adaptive(0xf4f4f5, 0x29292c)
  public static let selection = adaptive(0xeaeaec, 0x343438, highLight: 0xdcdce0, highDark: 0x45454a)
  public static let separator = adaptive(0xdedee1, 0x3d3d40, highLight: 0x949499, highDark: 0x75757b)
  public static let action = adaptive(0x252526, 0xf6f6f7)
  public static let onAction = adaptive(0xfcfcfc, 0x18181a)
  public static let text = Color.primary
  public static let secondaryText = Color.secondary
  public static let focus = Color(nsColor: .keyboardFocusIndicatorColor)
  public static let danger = adaptive(0xb13c42, 0xfa9295, highLight: 0x87252a, highDark: 0xffb5b8)

  private static func adaptive(
    _ light: UInt32, _ dark: UInt32, highLight: UInt32? = nil, highDark: UInt32? = nil
  ) -> Color {
    Color(nsColor: NSColor(name: nil) { appearance in
      let match = appearance.bestMatch(from: [.aqua, .darkAqua, .accessibilityHighContrastAqua,
        .accessibilityHighContrastDarkAqua])
      let rgb: UInt32
      switch match {
      case .darkAqua: rgb = dark
      case .accessibilityHighContrastDarkAqua: rgb = highDark ?? dark
      case .accessibilityHighContrastAqua: rgb = highLight ?? light
      default: rgb = light
      }
      return NSColor(srgbRed: CGFloat((rgb >> 16) & 0xff) / 255,
        green: CGFloat((rgb >> 8) & 0xff) / 255, blue: CGFloat(rgb & 0xff) / 255, alpha: 1)
    })
  }
}

public enum ChatMetrics {
  public static let sidebarWidth: CGFloat = 252
  public static let contentWidth: CGFloat = 720
  public static let bubbleRadius: CGFloat = 14
  public static let composerRadius: CGFloat = 14
}
