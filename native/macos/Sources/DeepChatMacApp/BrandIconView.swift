import AppKit
import DeepChatDesign
import SwiftUI

/// Loads curated real brand PNG assets bundled from Electron's `llm-icons` and official DeepChat logos.
enum BrandIconStore {
  private struct Entry {
    let asset: String
    let isTemplate: Bool
  }

  private static var cache: [String: NSImage] = [:]

  /// Resolves the best brand icon for a model or provider ID (matches model prefix first, then provider ID, then driver).
  static func resolve(
    providerID: String,
    modelID: String? = nil,
    driverKind: String? = nil,
    isDark: Bool = false
  ) -> (image: NSImage, isTemplate: Bool)? {
    let candidates = [modelID, providerID, driverKind].compactMap { $0?.lowercased() }
    for raw in candidates {
      if let entry = match(raw, isDark: isDark), let image = loadImage(named: entry.asset) {
        return (image, entry.isTemplate)
      }
    }
    return nil
  }

  static func deepChatLogo(isDark: Bool) -> NSImage? {
    loadImage(named: isDark ? "deepchat-logo-dark" : "deepchat-logo-light")
  }

  private static func match(_ key: String, isDark: Bool) -> Entry? {
    if key.contains("deepseek") { return Entry(asset: "deepseek-color", isTemplate: false) }
    if key.contains("claude") { return Entry(asset: "claude-color", isTemplate: false) }
    if key.contains("anthropic") { return Entry(asset: "anthropic", isTemplate: true) }
    if key.contains("minimax") { return Entry(asset: "minimax-color", isTemplate: false) }
    if key.contains("kimi") { return Entry(asset: isDark ? "kimi-color-dark" : "kimi-color", isTemplate: false) }
    if key.contains("moonshot") { return Entry(asset: "moonshot", isTemplate: true) }
    if key.contains("step") { return Entry(asset: "stepfun-color", isTemplate: false) }
    if key.contains("zenmux") { return Entry(asset: "zenmux-color", isTemplate: true) }
    if key.contains("gemini") { return Entry(asset: "gemini-color", isTemplate: false) }
    if key.contains("vertex") { return Entry(asset: "vertexai-color", isTemplate: false) }
    if key.contains("google") { return Entry(asset: "google-color", isTemplate: false) }
    if key.contains("openrouter") { return Entry(asset: "openrouter", isTemplate: true) }
    if key.contains("openai") || key.hasPrefix("gpt-") || key.hasPrefix("o1") || key.hasPrefix("o3") || key.hasPrefix("o4") || key.contains("chatgpt") {
      return Entry(asset: "openai", isTemplate: true)
    }
    if key.contains("grok") { return Entry(asset: "grok", isTemplate: true) }
    if key.contains("xai") || key.contains("x-ai") { return Entry(asset: "xai", isTemplate: true) }
    if key.contains("ollama") { return Entry(asset: "ollama", isTemplate: true) }
    if key.contains("lmstudio") { return Entry(asset: "lmstudio", isTemplate: true) }
    if key.contains("silicon") { return Entry(asset: "siliconcloud-color", isTemplate: false) }
    if key.contains("qwen") || key.contains("qwq") || key.contains("dashscope") {
      return Entry(asset: "qwen-color", isTemplate: false)
    }
    if key.contains("alibaba") { return Entry(asset: "alibaba-color", isTemplate: false) }
    if key.contains("zhipu") || key.contains("glm-") || key.contains("z-ai") {
      return Entry(asset: "zhipu-color", isTemplate: false)
    }
    if key.contains("doubao") || key.contains("bytedance") { return Entry(asset: "doubao-color", isTemplate: false) }
    if key.contains("volc") { return Entry(asset: "volcengine-color", isTemplate: false) }
    if key.contains("groq") { return Entry(asset: "groq", isTemplate: true) }
    if key.contains("together") { return Entry(asset: "together-color", isTemplate: false) }
    if key.contains("github") { return Entry(asset: "github", isTemplate: true) }
    if key.contains("mistral") { return Entry(asset: "mistral-color", isTemplate: false) }
    if key.contains("perplexity") { return Entry(asset: "perplexity-color", isTemplate: false) }
    if key.contains("cohere") { return Entry(asset: "cohere-color", isTemplate: false) }
    if key.contains("bedrock") { return Entry(asset: "bedrock-color", isTemplate: false) }
    if key.contains("azure") { return Entry(asset: "azure-color", isTemplate: false) }
    if key.contains("nvidia") { return Entry(asset: "nvidia-color", isTemplate: false) }
    if key.contains("hunyuan") { return Entry(asset: "hunyuan-color", isTemplate: false) }
    if key.contains("baichuan") { return Entry(asset: "baichuan-color", isTemplate: false) }
    if key.contains("fireworks") { return Entry(asset: "fireworks-color", isTemplate: false) }
    return nil
  }

  private static func loadImage(named name: String) -> NSImage? {
    if let cached = cache[name] { return cached }
    let searchBundles: [Bundle] = [Bundle.main, Bundle.module]
    for bundle in searchBundles {
      if let url = bundle.url(forResource: name, withExtension: "png", subdirectory: "BrandIcons")
        ?? bundle.url(forResource: name, withExtension: "png"),
        let img = NSImage(contentsOf: url) {
        cache[name] = img
        return img
      }
    }
    return nil
  }
}

/// Crisp brand icon badge for Model Picker, Provider Catalog, and Session Metadata.
struct BrandIconView: View {
  let providerID: String
  var modelID: String? = nil
  var driverKind: String? = nil
  var size: CGFloat = 16
  var framed: Bool = false

  @Environment(\.colorScheme) private var colorScheme

  var body: some View {
    if let resolved = BrandIconStore.resolve(
      providerID: providerID,
      modelID: modelID,
      driverKind: driverKind,
      isDark: colorScheme == .dark
    ) {
      let baseImage: Image = resolved.isTemplate
        ? Image(nsImage: resolved.image).renderingMode(.template).resizable().interpolation(.high)
        : Image(nsImage: resolved.image).resizable().interpolation(.high)
      let glyph = baseImage.aspectRatio(contentMode: .fit)
      Group {
        if framed {
          ZStack {
            RoundedRectangle(cornerRadius: size * 0.28, style: .continuous)
              .fill(ChatPalette.mutedSurface)
            Group {
              if resolved.isTemplate {
                glyph.foregroundStyle(ChatPalette.text)
              } else {
                glyph
              }
            }
            .frame(width: size * 0.64, height: size * 0.64)
          }
          .frame(width: size, height: size)
          .overlay {
            RoundedRectangle(cornerRadius: size * 0.28, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75)
          }
        } else {
          Group {
            if resolved.isTemplate {
              glyph.foregroundStyle(ChatPalette.text.opacity(0.9))
            } else {
              glyph
            }
          }
          .frame(width: size, height: size)
        }
      }
    } else {
      fallbackIcon
    }
  }

  @ViewBuilder private var fallbackIcon: some View {
    let symbol: String = {
      switch driverKind {
      case "anthropic": return "bubble.left.and.text.bubble.right"
      case "gemini": return "wand.and.stars"
      case "deepseek": return "brain"
      default: return "cpu"
      }
    }()
    if framed {
      ZStack {
        RoundedRectangle(cornerRadius: size * 0.28, style: .continuous)
          .fill(ChatPalette.mutedSurface)
        Image(systemName: symbol)
          .font(.system(size: size * 0.46, weight: .medium))
          .foregroundStyle(ChatPalette.text.opacity(0.82))
      }
      .frame(width: size, height: size)
      .overlay {
        RoundedRectangle(cornerRadius: size * 0.28, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75)
      }
    } else {
      Image(systemName: symbol)
        .font(.system(size: size * 0.78, weight: .medium))
        .foregroundStyle(ChatPalette.secondaryText)
        .frame(width: size, height: size)
    }
  }
}

/// Official DeepChat logo rendered cleanly for Light & Dark appearances.
struct DeepChatLogoView: View {
  var size: CGFloat = 44
  @Environment(\.colorScheme) private var colorScheme

  var body: some View {
    if let img = BrandIconStore.deepChatLogo(isDark: colorScheme == .dark) {
      Image(nsImage: img)
        .resizable()
        .interpolation(.high)
        .aspectRatio(contentMode: .fit)
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: size * 0.24, style: .continuous))
    } else {
      ZStack {
        RoundedRectangle(cornerRadius: size * 0.26, style: .continuous)
          .fill(ChatPalette.accentSoft)
        Image(systemName: "sparkles")
          .font(.system(size: size * 0.46, weight: .semibold))
          .foregroundStyle(Color.accentColor)
      }
      .frame(width: size, height: size)
    }
  }
}
