import DeepChatHostProtocol
import Foundation
import UniformTypeIdentifiers

enum TranscriptFormat: String {
  case markdown = "md"
  case text = "txt"
  case html

  var contentType: UTType {
    switch self {
    case .markdown: return UTType(filenameExtension: rawValue, conformingTo: .text) ?? .plainText
    case .text: return .plainText
    case .html: return .html
    }
  }

  func render(title: String, messages: [ChatMessage]) -> String {
    let sections = messages.map { message in
      let author = message.role == "user"
        ? NSLocalizedString("You", comment: "Transcript author")
        : NSLocalizedString("Assistant", comment: "Transcript author")
      switch self {
      case .markdown: return "## \(author)\n\n\(message.text)"
      case .text: return "\(author)\n\(message.text)"
      case .html:
        return "<section><h2>\(Self.htmlText(author))</h2><p>\(Self.htmlText(message.text))</p></section>"
      }
    }
    switch self {
    case .markdown:
      let heading = title.split(whereSeparator: \.isNewline).joined(separator: " ")
      return (["# \(heading)"] + sections).joined(separator: "\n\n")
    case .text: return ([title] + sections).joined(separator: "\n\n")
    case .html:
      let heading = Self.htmlText(title)
      return """
        <!DOCTYPE html>
        <html><head><meta charset="utf-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <title>\(heading)</title>
        <style>
        :root { color-scheme: light dark; }
        body { font: 1rem/1.55 system-ui, sans-serif; max-width: 50rem; margin: 2rem auto; padding: 0 1rem; overflow-wrap: anywhere; }
        h2 { font-size: 1.1rem; } p { white-space: pre-wrap; }
        </style></head><body><main><h1>\(heading)</h1>
        \(sections.joined(separator: "\n"))
        </main></body></html>
        """
    }
  }

  private static func htmlText(_ text: String) -> String {
    text.replacingOccurrences(of: "&", with: "&amp;")
      .replacingOccurrences(of: "<", with: "&lt;")
      .replacingOccurrences(of: ">", with: "&gt;")
  }
}
