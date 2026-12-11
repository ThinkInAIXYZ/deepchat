import DeepChatHostProtocol
import Foundation

/// Per-composer snapshot; neither attachment is saved as a draft on disk.
enum ChatAttachmentDraft: Equatable, Sendable {
  case image(ChatImageAttachment, name: String)
  case document(ChatDocumentAttachment, name: String?)

  var name: String? {
    switch self {
    case .image(_, let name): return name
    case .document(_, let name): return name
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

  static func loadImage(_ url: URL) throws -> Self {
    let image = try SelectedChatImage.load(from: url)
    let format: ChatImageAttachment.Format = image.mediaType == "image/png" ? .png : .jpeg
    return .image(ChatImageAttachment(data: image.data, format: format), name: url.lastPathComponent)
  }

  static func loadDocument(_ url: URL) throws -> Self {
    let bytes: Data
    do {
      bytes = try SelectedAttachmentFile.read(url, maximumBytes: ChatDocumentAttachment.maximumBytes)
    } catch SelectedAttachmentFile.ReadError.tooLarge {
      throw DocumentError.tooLarge
    } catch {
      throw DocumentError.unreadable
    }
    return try textDocument(from: bytes, name: url.lastPathComponent)
  }

  static func textDocument(from bytes: Data, name: String? = nil) throws -> Self {
    guard bytes.count <= ChatDocumentAttachment.maximumBytes else { throw DocumentError.tooLarge }
    guard let text = String(data: bytes, encoding: .utf8), !text.utf8.contains(0),
      !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { throw DocumentError.invalidText }
    return .document(ChatDocumentAttachment(text: text), name: name)
  }

  enum DocumentError: LocalizedError {
    case tooLarge, unreadable, invalidText

    var errorDescription: String? {
      switch self {
      case .tooLarge: return NSLocalizedString("Choose a text file no larger than 8 KB.", comment: "")
      case .unreadable: return NSLocalizedString("Choose a readable local text file.", comment: "")
      case .invalidText: return NSLocalizedString("Choose a nonempty UTF-8 text file without null bytes.", comment: "")
      }
    }
  }
}
