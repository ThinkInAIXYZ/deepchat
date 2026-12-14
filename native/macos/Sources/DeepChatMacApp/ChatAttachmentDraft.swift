import CoreGraphics
import DeepChatHostProtocol
import Foundation

/// Per-composer snapshot; attachment contents are not saved as drafts on disk.
enum ChatAttachmentDraft: Equatable, Sendable {
  case image(ChatImageAttachment, name: String)
  case document(ChatDocumentAttachment, name: String?)
  case skill(ChatSkillAttachment)

  var name: String? {
    switch self {
    case .image(_, let name): return name
    case .document(_, let name): return name
    case .skill: return NSLocalizedString("Skill attached", comment: "Selected skill draft")
    }
  }

  var image: ChatImageAttachment? {
    if case .image(let value, _) = self { return value }
    return nil
  }

  var document: ChatDocumentAttachment? {
    if case .document(let value, _) = self { return value }
    return nil
  }

  var skill: ChatSkillAttachment? {
    if case .skill(let value) = self { return value }
    return nil
  }

  var textSnapshot: String? { document?.text ?? skill?.text }

  /// The suggestion occupies the final line; attaching removes only that line.
  static func captionBeforeSkillCommand(_ draft: String) -> String? {
    let separator = draft.lastIndex(where: \.isNewline)
    let start = separator.map { draft.index(after: $0) } ?? draft.startIndex
    let command = draft[start...].trimmingCharacters(in: .whitespaces)
    guard command == "/" || command == "/skill" else { return nil }
    return separator.map { String(draft[..<$0]) } ?? ""
  }

  static func loadSkill(_ url: URL) throws -> Self {
    guard url.lastPathComponent == "SKILL.md" else { throw DocumentError.notSkill }
    let text = try readText(url, maximumBytes: ChatSkillAttachment.maximumBytes)
    return .skill(ChatSkillAttachment(text: text))
  }

  static func loadImage(_ url: URL) throws -> Self {
    let image = try SelectedChatImage.load(from: url)
    let format: ChatImageAttachment.Format = image.mediaType == "image/png" ? .png : .jpeg
    return .image(ChatImageAttachment(data: image.data, format: format), name: url.lastPathComponent)
  }

  static func loadPastedImage(_ cgImage: CGImage) throws -> Self {
    let image = try SelectedChatImage.load(cgImage: cgImage)
    let format: ChatImageAttachment.Format = image.mediaType == "image/png" ? .png : .jpeg
    let ext = format == .png ? "png" : "jpg"
    return .image(ChatImageAttachment(data: image.data, format: format), name: "Pasted Image.\(ext)")
  }

  static func loadDocument(_ url: URL) throws -> Self {
    let text = try readText(url, maximumBytes: ChatDocumentAttachment.maximumBytes)
    return .document(ChatDocumentAttachment(text: text), name: url.lastPathComponent)
  }

  static func textDocument(from bytes: Data, name: String? = nil) throws -> Self {
    return .document(ChatDocumentAttachment(text: try boundedText(bytes,
      maximumBytes: ChatDocumentAttachment.maximumBytes)), name: name)
  }

  private static func readText(_ url: URL, maximumBytes: Int) throws -> String {
    let bytes: Data
    do { bytes = try SelectedAttachmentFile.read(url, maximumBytes: maximumBytes) }
    catch SelectedAttachmentFile.ReadError.tooLarge { throw DocumentError.tooLarge }
    catch { throw DocumentError.unreadable }
    return try boundedText(bytes, maximumBytes: maximumBytes)
  }

  private static func boundedText(_ bytes: Data, maximumBytes: Int) throws -> String {
    guard bytes.count <= maximumBytes else { throw DocumentError.tooLarge }
    guard let text = String(data: bytes, encoding: .utf8), !text.utf8.contains(0),
      !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { throw DocumentError.invalidText }
    return text
  }

  enum DocumentError: LocalizedError {
    case tooLarge, unreadable, invalidText, notSkill

    var errorDescription: String? {
      switch self {
      case .tooLarge: return NSLocalizedString("Choose a text file no larger than 8 KB.", comment: "")
      case .unreadable: return NSLocalizedString("Choose a readable local text file.", comment: "")
      case .invalidText: return NSLocalizedString("Choose a nonempty UTF-8 text file without null bytes.", comment: "")
      case .notSkill: return NSLocalizedString("Choose a local file named SKILL.md.", comment: "")
      }
    }
  }
}
