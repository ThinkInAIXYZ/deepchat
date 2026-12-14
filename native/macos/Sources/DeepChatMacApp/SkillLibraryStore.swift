import DeepChatHostProtocol
import Foundation

/// Local reusable Skills Library (`<profile>/skills/*.md`) so users can manage, edit, and 1-click attach
/// skills via `/skill` in the composer without repeatedly picking files from Finder.
@MainActor
final class SkillLibraryStore: ObservableObject {
  struct SkillItem: Identifiable, Equatable, Sendable {
    let id: String // filename stem, e.g. "code-review"
    let title: String
    let summary: String
    let content: String
    let modifiedAt: Date

    var byteCount: Int { content.utf8.count }
  }

  static let shared = SkillLibraryStore()

  @Published private(set) var skills: [SkillItem] = []
  @Published var error: String?

  private let customProfile: URL?

  init(profile: URL? = nil) {
    self.customProfile = profile
    reload()
  }

  private func skillsDirectory() throws -> URL {
    let root = try customProfile ?? LocalHost.profileURL()
    let dir = root.appendingPathComponent("skills", isDirectory: true)
    let fm = FileManager.default
    if !fm.fileExists(atPath: dir.path) {
      try fm.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    }
    return dir
  }

  func reload() {
    do {
      let dir = try skillsDirectory()
      let fm = FileManager.default
      let entries = try fm.contentsOfDirectory(
        at: dir,
        includingPropertiesForKeys: [.isRegularFileKey, .isSymbolicLinkKey, .contentModificationDateKey],
        options: [.skipsHiddenFiles]
      )
      var loaded: [SkillItem] = []
      for url in entries where url.pathExtension.lowercased() == "md" {
        let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .contentModificationDateKey])
        guard values?.isRegularFile == true, values?.isSymbolicLink != true else { continue }
        guard let data = try? Data(contentsOf: url),
          data.count <= ChatSkillAttachment.maximumBytes,
          let content = String(data: data, encoding: .utf8),
          !content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { continue }
        let id = url.deletingPathExtension().lastPathComponent
        let (title, summary) = Self.parseMetadata(content, fallbackTitle: id)
        loaded.append(SkillItem(
          id: id,
          title: title,
          summary: summary,
          content: content,
          modifiedAt: values?.contentModificationDate ?? .distantPast
        ))
      }
      skills = loaded.sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
      error = nil
    } catch {
      self.error = error.localizedDescription
    }
  }

  func save(id: String? = nil, title: String, content: String) throws {
    let trimmedTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
    let trimmedContent = content.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmedTitle.isEmpty, !trimmedContent.isEmpty else {
      throw SkillError.empty
    }
    guard content.utf8.count <= ChatSkillAttachment.maximumBytes else {
      throw SkillError.tooLarge
    }
    let dir = try skillsDirectory()
    let slug = id.map(Self.sanitizeSlug) ?? Self.sanitizeSlug(trimmedTitle)
    guard !slug.isEmpty else { throw SkillError.invalidName }
    let fileURL = dir.appendingPathComponent("\(slug).md")
    try content.write(to: fileURL, atomically: true, encoding: .utf8)
    reload()
  }

  func importFromDisk(_ url: URL) throws {
    let bytes: Data
    do { bytes = try SelectedAttachmentFile.read(url, maximumBytes: ChatSkillAttachment.maximumBytes) }
    catch SelectedAttachmentFile.ReadError.tooLarge { throw SkillError.tooLarge }
    catch { throw SkillError.empty }
    guard let content = String(data: bytes, encoding: .utf8), !content.utf8.contains(0),
      !content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
      throw SkillError.empty
    }
    let stem = url.deletingPathExtension().lastPathComponent
    let (title, _) = Self.parseMetadata(content, fallbackTitle: stem)
    try save(id: stem, title: title, content: content)
  }

  func delete(id: String) throws {
    let slug = Self.sanitizeSlug(id)
    guard !slug.isEmpty else { return }
    let dir = try skillsDirectory()
    let fileURL = dir.appendingPathComponent("\(slug).md")
    if FileManager.default.fileExists(atPath: fileURL.path) {
      try FileManager.default.removeItem(at: fileURL)
    }
    reload()
  }

  func attachment(for skill: SkillItem) -> ChatAttachmentDraft {
    .skill(ChatSkillAttachment(text: skill.content))
  }

  static func parseMetadata(_ markdown: String, fallbackTitle: String) -> (String, String) {
    let lines = markdown.components(separatedBy: .newlines).map { $0.trimmingCharacters(in: .whitespaces) }
    var title = fallbackTitle
    var summary = ""
    var inFrontmatter = false
    for (idx, line) in lines.enumerated() {
      if idx == 0 && line == "---" {
        inFrontmatter = true
        continue
      }
      if inFrontmatter {
        if line == "---" { inFrontmatter = false; continue }
        if line.lowercased().hasPrefix("name:") {
          let val = line.dropFirst(5).trimmingCharacters(in: .whitespacesAndNewlines.union(.init(charactersIn: "\"'")))
          if !val.isEmpty { title = val }
        } else if line.lowercased().hasPrefix("description:") {
          let val = line.dropFirst(12).trimmingCharacters(in: .whitespacesAndNewlines.union(.init(charactersIn: "\"'")))
          if !val.isEmpty { summary = val }
        }
        continue
      }
      if line.hasPrefix("# ") && title == fallbackTitle {
        let heading = String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces)
        if !heading.isEmpty { title = heading; continue }
      }
      if summary.isEmpty && !line.isEmpty && !line.hasPrefix("#") && !line.hasPrefix("```") {
        summary = line
      }
    }
    return (title, summary)
  }

  static func sanitizeSlug(_ raw: String) -> String {
    let allowed = CharacterSet.alphanumerics.union(.init(charactersIn: "-_"))
    let mapped = raw.lowercased().unicodeScalars.map { allowed.contains($0) ? Character($0) : "-" }
    let collapsed = String(mapped).replacingOccurrences(of: "--+", with: "-", options: .regularExpression)
    return collapsed.trimmingCharacters(in: .init(charactersIn: "-_"))
  }

  enum SkillError: LocalizedError {
    case empty, tooLarge, invalidName
    var errorDescription: String? {
      switch self {
      case .empty: return "Enter both a skill title and instructions."
      case .tooLarge: return "Skill instructions must be 8 KiB or smaller."
      case .invalidName: return "Choose a valid skill name."
      }
    }
  }

  static let starterTemplates: [(title: String, summary: String, content: String)] = [
    (
      "Code Reviewer",
      "Strict PR review for correctness, security, and maintainability",
      """
      ---
      name: Code Reviewer
      description: Strict PR review for correctness, edge cases, and maintainability
      ---
      # Code Review Instructions

      When reviewing code:
      1. Prioritize correctness bugs, race conditions, security boundaries, and data loss risks.
      2. Suggest the smallest root-cause fix rather than speculative rewrites.
      3. Cite exact file paths, symbols, and concrete reproduction scenarios.
      """
    ),
    (
      "SwiftUI macOS Engineer",
      "Native macOS SwiftUI + AppKit architecture & HIG guidelines",
      """
      ---
      name: SwiftUI macOS Engineer
      description: Native macOS SwiftUI + AppKit craft and performance guidance
      ---
      # SwiftUI macOS Guidelines

      - Prefer idiomatic SwiftUI with AppKit bridges only where needed (NSTextView, NSWindow, QLPreviewPanel).
      - Guard newer macOS APIs cleanly with #available checks.
      - Respect Reduce Motion, Reduce Transparency, keyboard shortcuts, and IME composition.
      """
    ),
    (
      "Technical Writer",
      "Crisp RFCs, architecture docs, and changelogs without fluff",
      """
      ---
      name: Technical Writer
      description: Clear, structured engineering docs and bilingual release notes
      ---
      # Technical Writing Style

      - Lead with decisions, constraints, and concrete trade-offs.
      - Use short tables and Mermaid diagrams instead of dense walls of prose.
      - Avoid marketing fluff and vague qualifiers.
      """
    ),
  ]
}
