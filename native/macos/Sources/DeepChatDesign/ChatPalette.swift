import AppKit
import SwiftUI

/// Refined neutral & semantic macOS palette matching DeepChat's calm visual hierarchy
/// across Light, Dark, and High-Contrast modes.
public enum ChatPalette {
  // Primary surfaces matched to DeepChat Electron design tokens
  // Light: #FFFFFF card on #F7F7F8 shell with #DEDEE1 border; Dark: #1E1E20 card on #151516 shell with #3D3D40 border
  public static let canvas = adaptive(0xffffff, 0x1e1e20)
  public static let surface = adaptive(0xffffff, 0x222225)
  public static let elevatedSurface = adaptive(0xffffff, 0x26262a)
  public static let sidebarSurface = adaptive(0xf7f7f8, 0x151516)
  public static let mutedSurface = adaptive(0xf4f4f5, 0x252527)

  // Interactive states
  public static let hoverFill = adaptive(0xebebed, 0x343438, highLight: 0xe0e0e6, highDark: 0x3e3e46)
  public static let selection = adaptive(0xeaeaec, 0x333337, highLight: 0xd5d6df, highDark: 0x454552)
  public static let separator = adaptive(0xe4e4e7, 0x38383d, highLight: 0x94949c, highDark: 0x757580)
  public static let subtleBorder = adaptive(0xdedee1, 0x3d3d40, highLight: 0x9d9da6, highDark: 0x6f6f79)

  // Primary CTA
  public static let action = adaptive(0x252526, 0xf6f6f7)
  public static let onAction = adaptive(0xfcfcfc, 0x18181a)

  // Typography
  public static let text = Color.primary
  public static let secondaryText = Color.secondary
  public static let tertiaryText = Color(nsColor: .tertiaryLabelColor)
  public static let focus = Color(nsColor: .keyboardFocusIndicatorColor)

  // Message & code surfaces
  public static let userBubble = adaptive(0xf3f4f6, 0x2b2b32, highLight: 0xe8e9ee, highDark: 0x34343d)
  public static let userBubbleBorder = adaptive(0xe6e7ec, 0x383842, highLight: 0xb2b3bc, highDark: 0x60606b)
  public static let codeBackground = adaptive(0xf8f8fa, 0x151518)
  public static let codeHeader = adaptive(0xf0f0f4, 0x1e1e23)
  public static let codeBorder = adaptive(0xe5e5ea, 0x2e2e36, highLight: 0xa2a2ac, highDark: 0x62626e)
  public static let inlineCodeBackground = adaptive(0xefeff3, 0x2c2c34)
  public static let tableStripe = adaptive(0xfafafc, 0x222227)
  public static let thinkingBackground = adaptive(0xf8f8fb, 0x232329)
  public static let thinkingBorder = adaptive(0xe8e8ef, 0x32323c)

  // Semantic accents
  public static let success = adaptive(0x1e8e4c, 0x4ade80, highLight: 0x146c38, highDark: 0x86efac)
  public static let warning = adaptive(0xb86e00, 0xfbbf24, highLight: 0x8a5100, highDark: 0xfde68a)
  public static let warningSoft = adaptive(0xfff7e6, 0x2d2412)
  public static let danger = adaptive(0xc2353d, 0xf87171, highLight: 0x991b22, highDark: 0xfca5a5)
  public static let dangerSoft = adaptive(0xfef2f2, 0x2d181a)
  public static let accentSoft = Color.accentColor.opacity(0.14)

  // Shadows
  public static let ambientShadow = adaptiveAlpha(
    light: (0x000000, 0.06),
    dark: (0x000000, 0.34)
  )
  public static let subtleShadow = adaptiveAlpha(
    light: (0x000000, 0.04),
    dark: (0x000000, 0.22)
  )

  // Syntax highlighting tokens (Xcode-inspired light + vibrant restrained dark)
  public static let syntaxKeyword = adaptive(0x9b2393, 0xfc5fa3)
  public static let syntaxString = adaptive(0xc41a16, 0xfc6a5d)
  public static let syntaxComment = adaptive(0x5d6c79, 0x7f8c98)
  public static let syntaxNumber = adaptive(0x1c00cf, 0xd0bf69)
  public static let syntaxType = adaptive(0x0b4f79, 0x5dd8ff)
  public static let syntaxFunction = adaptive(0x326d74, 0x67b7a4)
  public static let syntaxProperty = adaptive(0x3900a0, 0xa167e6)
  public static let syntaxDiffAdded = adaptive(0x16794b, 0x4ade80)
  public static let syntaxDiffRemoved = adaptive(0xc2353d, 0xf87171)

  /// Native NSColor matching `sidebarSurface` for seamless NSWindow background sync.
  public static var sidebarNSColor: NSColor {
    adaptiveNSColor(0xf7f7f8, 0x151516)
  }

  /// Native NSColor matching `canvas` for Settings/secondary NSWindow background sync.
  public static var canvasNSColor: NSColor {
    adaptiveNSColor(0xffffff, 0x1e1e20)
  }

  private static func adaptive(
    _ light: UInt32, _ dark: UInt32, highLight: UInt32? = nil, highDark: UInt32? = nil
  ) -> Color {
    Color(nsColor: adaptiveNSColor(light, dark, highLight: highLight, highDark: highDark))
  }

  private static func adaptiveNSColor(
    _ light: UInt32, _ dark: UInt32, highLight: UInt32? = nil, highDark: UInt32? = nil
  ) -> NSColor {
    NSColor(name: nil) { appearance in
      let match = appearance.bestMatch(from: [
        .aqua, .darkAqua, .accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua,
      ])
      let rgb: UInt32
      switch match {
      case .darkAqua: rgb = dark
      case .accessibilityHighContrastDarkAqua: rgb = highDark ?? dark
      case .accessibilityHighContrastAqua: rgb = highLight ?? light
      default: rgb = light
      }
      return NSColor(
        srgbRed: CGFloat((rgb >> 16) & 0xff) / 255,
        green: CGFloat((rgb >> 8) & 0xff) / 255,
        blue: CGFloat(rgb & 0xff) / 255,
        alpha: 1
      )
    }
  }

  private static func adaptiveAlpha(
    light: (UInt32, CGFloat),
    dark: (UInt32, CGFloat)
  ) -> Color {
    Color(nsColor: NSColor(name: nil) { appearance in
      let match = appearance.bestMatch(from: [.aqua, .darkAqua])
      let (rgb, alpha) = match == .darkAqua ? dark : light
      return NSColor(
        srgbRed: CGFloat((rgb >> 16) & 0xff) / 255,
        green: CGFloat((rgb >> 8) & 0xff) / 255,
        blue: CGFloat(rgb & 0xff) / 255,
        alpha: alpha
      )
    })
  }
}

public enum ChatMetrics {
  public static let sidebarWidth: CGFloat = 260
  public static let contentWidth: CGFloat = 780
  public static let bubbleRadius: CGFloat = 16
  public static let composerRadius: CGFloat = 14
  public static let headerHeight: CGFloat = 48
  public static let collapsedLeadingInset: CGFloat = 76
}
