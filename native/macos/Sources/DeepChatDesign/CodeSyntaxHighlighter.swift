import Foundation
import SwiftUI

/// Lightweight, deterministic syntax highlighter that preserves exact character indices for search overlays.
public enum CodeSyntaxHighlighter {
  private static let maxHighlightBytes = 64 * 1024

  public static func displayLanguage(_ raw: String?) -> String {
    guard let key = raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(), !key.isEmpty else {
      return "Plain Text"
    }
    switch key {
    case "swift": return "Swift"
    case "ts", "typescript": return "TypeScript"
    case "tsx": return "TSX"
    case "js", "javascript": return "JavaScript"
    case "jsx": return "JSX"
    case "rs", "rust": return "Rust"
    case "py", "python": return "Python"
    case "json", "jsonc": return "JSON"
    case "sh", "bash", "zsh", "shell": return "Shell"
    case "go", "golang": return "Go"
    case "c": return "C"
    case "cpp", "c++", "cc", "cxx": return "C++"
    case "objc", "objective-c": return "Objective-C"
    case "java": return "Java"
    case "kt", "kotlin": return "Kotlin"
    case "rb", "ruby": return "Ruby"
    case "sql": return "SQL"
    case "html", "htm": return "HTML"
    case "xml", "plist": return "XML"
    case "css", "scss": return "CSS"
    case "yaml", "yml": return "YAML"
    case "toml": return "TOML"
    case "md", "markdown": return "Markdown"
    case "diff", "patch": return "Diff"
    case "vue": return "Vue"
    case "dockerfile", "docker": return "Dockerfile"
    default: return key.uppercased()
    }
  }

  public static func iconName(for raw: String?) -> String {
    guard let key = raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(), !key.isEmpty else {
      return "doc.plaintext"
    }
    switch key {
    case "sh", "bash", "zsh", "shell": return "terminal"
    case "json", "jsonc", "yaml", "yml", "toml": return "curlybraces"
    case "html", "htm", "xml", "vue": return "chevron.left.forwardslash.chevron.right"
    case "sql": return "cylinder"
    case "diff", "patch": return "plus.forwardslash.minus"
    case "md", "markdown": return "doc.richtext"
    default: return "chevron.left.forwardslash.chevron.right"
    }
  }

  public static func highlight(_ code: String, language: String?) -> AttributedString {
    var result = AttributedString(code)
    result.foregroundColor = ChatPalette.text
    guard code.utf8.count <= maxHighlightBytes, !code.isEmpty else { return result }

    let lang = normalized(language)
    if lang == .diff {
      highlightDiff(code, into: &result)
      return result
    }

    let ns = code as NSString
    let fullRange = NSRange(location: 0, length: ns.length)

    // Track masked ranges (comments & strings) so keywords inside them are not recolored.
    var protectedRanges: [NSRange] = []

    func apply(_ pattern: String, options: NSRegularExpression.Options = [], color: Color, protect: Bool = false) {
      guard let regex = cachedRegex(pattern, options: options) else { return }
      regex.enumerateMatches(in: code, range: fullRange) { match, _, _ in
        guard let match, match.range.length > 0 else { return }
        let targetRange = match.numberOfRanges > 1 && match.range(at: 1).location != NSNotFound
          ? match.range(at: 1) : match.range
        if !protect, overlaps(targetRange, with: protectedRanges) { return }
        if let range = Range<AttributedString.Index>(targetRange, in: result) {
          result[range].foregroundColor = color
          if protect { protectedRanges.append(targetRange) }
        }
      }
    }

    // 1. Strings & comments first (protected).
    if lang.usesHashComments {
      apply("#[^\\n]*", color: ChatPalette.syntaxComment, protect: true)
    }
    if lang.usesSlashComments {
      apply("/\\*[\\s\\S]*?\\*/", color: ChatPalette.syntaxComment, protect: true)
      apply("//[^\\n]*", color: ChatPalette.syntaxComment, protect: true)
    }
    if lang == .sql {
      apply("--[^\\n]*", color: ChatPalette.syntaxComment, protect: true)
    }
    if lang == .markup {
      apply("<!--[\\s\\S]*?-->", color: ChatPalette.syntaxComment, protect: true)
    }

    // Double-quoted, single-quoted, and template strings
    apply("\"\"\"[\\s\\S]*?\"\"\"", color: ChatPalette.syntaxString, protect: true)
    apply("\"(?:\\\\.|[^\"\\\\\\n])*\"", color: ChatPalette.syntaxString, protect: true)
    if lang != .json {
      apply("'(?:\\\\.|[^'\\\\\\n])*'", color: ChatPalette.syntaxString, protect: true)
    }
    if lang == .jsLike || lang == .shell {
      apply("`(?:\\\\.|[^`\\\\])*`", color: ChatPalette.syntaxString, protect: true)
    }

    // 2. Language-specific highlights
    switch lang {
    case .json:
      apply("(\"(?:\\\\.|[^\"\\\\\\n])*\")\\s*:", color: ChatPalette.syntaxProperty, protect: false)
      // Re-color JSON keys cleanly by directly scanning keys
      if let regex = cachedRegex("\"(?:\\\\.|[^\"\\\\\\n])*\"(?=\\s*:)", options: []) {
        regex.enumerateMatches(in: code, range: fullRange) { match, _, _ in
          guard let match, let range = Range<AttributedString.Index>(match.range, in: result) else { return }
          result[range].foregroundColor = ChatPalette.syntaxProperty
        }
      }
      apply("\\b(?:true|false|null)\\b", color: ChatPalette.syntaxKeyword)
      apply("-?\\b\\d+(?:\\.\\d+)?(?:[eE][+-]?\\d+)?\\b", color: ChatPalette.syntaxNumber)

    case .markup:
      apply("</?([A-Za-z][A-Za-z0-9:-]*)", color: ChatPalette.syntaxKeyword)
      apply("\\b([A-Za-z_:][A-Za-z0-9_.:-]*)\\s*=", color: ChatPalette.syntaxProperty)

    case .yamlToml:
      apply("^[ \\t]*([A-Za-z0-9_.-]+)\\s*(?=:|=)", options: .anchorsMatchLines, color: ChatPalette.syntaxProperty)
      apply("^\\s*(\\[[^\\]]+\\])", options: .anchorsMatchLines, color: ChatPalette.syntaxType)
      apply("\\b(?:true|false|null|yes|no)\\b", color: ChatPalette.syntaxKeyword)
      apply("\\b\\d+(?:\\.\\d+)?\\b", color: ChatPalette.syntaxNumber)

    case .css:
      apply("([A-Za-z-]+)\\s*:", color: ChatPalette.syntaxProperty)
      apply("(#[0-9a-fA-F]{3,8})\\b", color: ChatPalette.syntaxNumber)
      apply("\\b\\d+(?:\\.\\d+)?(?:px|rem|em|%|vh|vw|pt|s|ms)?\\b", color: ChatPalette.syntaxNumber)
      apply("@[A-Za-z-]+", color: ChatPalette.syntaxKeyword)

    default:
      if !lang.keywords.isEmpty {
        let joined = lang.keywords.joined(separator: "|")
        apply("\\b(?:\(joined))\\b", options: lang == .sql ? .caseInsensitive : [], color: ChatPalette.syntaxKeyword)
      }
      if lang == .swift || lang == .rust || lang == .python {
        apply("@[A-Za-z_][A-Za-z0-9_]*", color: ChatPalette.syntaxProperty)
      }
      if lang == .rust {
        apply("\\b[A-Za-z_][A-Za-z0-9_]*!", color: ChatPalette.syntaxFunction)
      }
      if lang == .shell {
        apply("\\$\\{?[A-Za-z_][A-Za-z0-9_]*\\}?", color: ChatPalette.syntaxProperty)
      }
      // Numbers
      apply("\\b(?:0x[0-9a-fA-F_]+|0b[01_]+|\\d[\\d_]*(?:\\.\\d[\\d_]*)?)\\b", color: ChatPalette.syntaxNumber)
      // PascalCase Types (Swift/TS/Rust/Go/Java/Kotlin/Python)
      if lang != .shell && lang != .sql {
        apply("\\b[A-Z][A-Za-z0-9_]*\\b", color: ChatPalette.syntaxType)
        // Function call names
        apply("\\b([a-z_][A-Za-z0-9_]*)\\s*(?=\\()", color: ChatPalette.syntaxFunction)
      }
    }

    return result
  }

  private static func highlightDiff(_ code: String, into result: inout AttributedString) {
    let lines = code.split(separator: "\n", omittingEmptySubsequences: false)
    var offset = 0
    for line in lines {
      let len = (line as NSString).length
      if len > 0 {
        let nsRange = NSRange(location: offset, length: len)
        if let range = Range<AttributedString.Index>(nsRange, in: result) {
          if line.hasPrefix("+++") || line.hasPrefix("---") || line.hasPrefix("@@") {
            result[range].foregroundColor = ChatPalette.syntaxType
          } else if line.hasPrefix("+") {
            result[range].foregroundColor = ChatPalette.syntaxDiffAdded
          } else if line.hasPrefix("-") {
            result[range].foregroundColor = ChatPalette.syntaxDiffRemoved
          }
        }
      }
      offset += len + 1
    }
  }

  private enum LanguageGroup {
    case swift, jsLike, rust, python, json, shell, go, cLike, sql, markup, css, yamlToml, diff, generic

    var usesSlashComments: Bool {
      switch self {
      case .swift, .jsLike, .rust, .go, .cLike, .css, .generic: return true
      default: return false
      }
    }

    var usesHashComments: Bool {
      switch self {
      case .python, .shell, .yamlToml: return true
      default: return false
      }
    }

    var keywords: [String] {
      switch self {
      case .swift:
        return [
          "import", "struct", "class", "enum", "protocol", "extension", "func", "init", "deinit",
          "let", "var", "if", "else", "guard", "switch", "case", "default", "for", "while", "repeat",
          "in", "return", "throw", "throws", "rethrows", "try", "catch", "async", "await", "actor",
          "public", "private", "fileprivate", "internal", "open", "static", "final", "override",
          "mutating", "weak", "unowned", "some", "any", "where", "as", "is", "nil", "true", "false",
          "self", "Self", "super", "defer", "do", "break", "continue", "typealias", "associatedtype",
        ]
      case .jsLike:
        return [
          "import", "export", "from", "default", "const", "let", "var", "function", "async", "await",
          "return", "if", "else", "switch", "case", "break", "continue", "for", "while", "do", "of", "in",
          "try", "catch", "finally", "throw", "new", "class", "extends", "implements", "interface", "type",
          "enum", "public", "private", "protected", "readonly", "as", "typeof", "keyof", "void",
          "null", "undefined", "true", "false", "this", "super", "yield",
        ]
      case .rust:
        return [
          "use", "mod", "pub", "crate", "super", "self", "Self", "fn", "let", "mut", "const", "static",
          "struct", "enum", "trait", "impl", "type", "where", "for", "in", "while", "loop", "if", "else",
          "match", "return", "break", "continue", "async", "await", "move", "ref", "as", "unsafe",
          "extern", "dyn", "true", "false",
        ]
      case .python:
        return [
          "import", "from", "as", "def", "class", "return", "yield", "if", "elif", "else", "for", "in",
          "while", "break", "continue", "pass", "try", "except", "finally", "raise", "with", "async",
          "await", "lambda", "and", "or", "not", "is", "None", "True", "False", "global", "nonlocal",
          "assert", "del", "match", "case",
        ]
      case .shell:
        return [
          "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case", "esac",
          "function", "return", "exit", "export", "local", "set", "unset", "echo", "printf", "cd", "pwd",
          "true", "false",
        ]
      case .go:
        return [
          "package", "import", "func", "var", "const", "type", "struct", "interface", "map", "chan",
          "if", "else", "switch", "case", "default", "for", "range", "return", "break", "continue",
          "defer", "go", "select", "nil", "true", "false", "make", "new",
        ]
      case .cLike:
        return [
          "include", "define", "if", "else", "switch", "case", "default", "for", "while", "do",
          "return", "break", "continue", "struct", "enum", "union", "class", "public", "private",
          "protected", "const", "static", "extern", "void", "auto", "nullptr", "NULL", "true", "false",
          "namespace", "template", "typename", "virtual", "override", "final", "new", "delete", "sizeof",
          "try", "catch", "throw", "using", "typedef",
        ]
      case .sql:
        return [
          "SELECT", "FROM", "WHERE", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "ON", "GROUP", "BY",
          "ORDER", "ASC", "DESC", "LIMIT", "OFFSET", "INSERT", "INTO", "VALUES", "UPDATE", "SET",
          "DELETE", "CREATE", "TABLE", "INDEX", "ALTER", "DROP", "AS", "AND", "OR", "NOT", "NULL",
          "IS", "IN", "EXISTS", "DISTINCT", "UNION", "ALL", "HAVING", "PRIMARY", "KEY", "DEFAULT",
        ]
      default:
        return [
          "if", "else", "for", "while", "return", "func", "function", "def", "class", "struct",
          "let", "var", "const", "import", "true", "false", "null", "nil", "async", "await",
        ]
      }
    }
  }

  private static func normalized(_ raw: String?) -> LanguageGroup {
    guard let key = raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(), !key.isEmpty else {
      return .generic
    }
    switch key {
    case "swift": return .swift
    case "ts", "typescript", "tsx", "js", "javascript", "jsx", "vue": return .jsLike
    case "rs", "rust": return .rust
    case "py", "python": return .python
    case "json", "jsonc": return .json
    case "sh", "bash", "zsh", "shell": return .shell
    case "go", "golang": return .go
    case "c", "cpp", "c++", "cc", "cxx", "h", "hpp", "objc", "objective-c", "java", "kt", "kotlin": return .cLike
    case "sql": return .sql
    case "html", "htm", "xml", "plist", "svg": return .markup
    case "css", "scss": return .css
    case "yaml", "yml", "toml": return .yamlToml
    case "diff", "patch": return .diff
    default: return .generic
    }
  }

  private static let regexLock = NSLock()
  private static var regexCache: [String: NSRegularExpression] = [:]

  private static func cachedRegex(_ pattern: String, options: NSRegularExpression.Options) -> NSRegularExpression? {
    let key = "\(options.rawValue):\(pattern)"
    regexLock.lock()
    defer { regexLock.unlock() }
    if let existing = regexCache[key] { return existing }
    guard let compiled = try? NSRegularExpression(pattern: pattern, options: options) else { return nil }
    regexCache[key] = compiled
    return compiled
  }

  private static func overlaps(_ candidate: NSRange, with protectedRanges: [NSRange]) -> Bool {
    let start = candidate.location
    let end = NSMaxRange(candidate)
    for range in protectedRanges {
      if start < NSMaxRange(range) && end > range.location { return true }
    }
    return false
  }
}
