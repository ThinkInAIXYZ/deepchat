import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct ImportedTranscriptsSheet: View {
  let profile: Result<URL, Error>

  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.dismiss) private var dismiss
  @State private var entries: [ImportedTranscripts.Entry] = []
  @State private var selection: String?
  @State private var transcript: String?
  @State private var error: String?
  @State private var changing = false
  @State private var confirmingRemoval = false

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(verbatim: prefs.text("Imported Transcripts", zh: "导入的只读记录")).font(.title2.weight(.semibold))
      Text(verbatim: prefs.text(
        "Keep read-only copies of DeepChat Markdown or text exports. They aren’t used as chat history or sent to a model.",
        zh: "用于离线保存导出的 Markdown 或纯文本对话副本，不会作为聊天历史发送给模型。"
      ))
        .foregroundStyle(.secondary)
        .fixedSize(horizontal: false, vertical: true)
      HSplitView {
        List(selection: $selection) {
          ForEach(entries) { entry in
            VStack(alignment: .leading, spacing: 2) {
              if entry.title.isEmpty {
                Text(verbatim: prefs.text("Untitled Transcript", zh: "未命名记录"))
              } else {
                Text(verbatim: entry.title)
              }
              Text(entry.addedAt, style: .date).font(.caption).foregroundStyle(.secondary)
            }
            .lineLimit(2)
            .tag(entry.id)
          }
        }
        .frame(minWidth: 160, idealWidth: 200)
        .accessibilityLabel(prefs.text("Imported Transcripts", zh: "导入的只读记录"))
        if let transcript, let selection {
          LiteralTranscriptView(text: transcript).id(selection)
            .frame(minWidth: 340, maxWidth: .infinity, maxHeight: .infinity)
        } else {
          Text(verbatim: entries.isEmpty
            ? prefs.text("No imported transcripts", zh: "暂无导入记录")
            : prefs.text("Select a transcript", zh: "请选择一条记录"))
            .foregroundStyle(.secondary)
            .frame(minWidth: 340, maxWidth: .infinity, maxHeight: .infinity)
        }
      }
      .frame(minHeight: 300)
      if let error { Text(verbatim: error).foregroundStyle(.secondary) }
      HStack {
        Button(prefs.text("Import Transcript…", zh: "导入记录…"), action: chooseTranscript).disabled(changing)
        Button(prefs.text("Remove Copy…", zh: "移除副本…")) { confirmingRemoval = true }.disabled(selection == nil || changing)
        if changing { ProgressView().controlSize(.small) }
        Spacer()
        Button(prefs.text("Done", zh: "完成")) { dismiss() }.keyboardShortcut(.cancelAction).disabled(changing)
      }
    }
    .padding(20)
    .frame(minWidth: 640, idealWidth: 720, minHeight: 450)
    .task {
      await change { try $0.entries() }
      selection = entries.first?.id
    }
    .task(id: selection) {
      transcript = nil
      guard let id = selection, let entry = entries.first(where: { $0.id == id }) else { return }
      do {
        let url = try profile.get()
        let text = try await Task.detached(priority: .userInitiated) {
          try ImportedTranscripts(profile: url).text(for: entry)
        }.value
        if !Task.isCancelled, selection == id { transcript = text }
      } catch {
        if !Task.isCancelled, selection == id { self.error = error.localizedDescription }
      }
    }
    .confirmationDialog(prefs.text("Remove this imported copy?", zh: "移除这条导入副本？"), isPresented: $confirmingRemoval, titleVisibility: .visible) {
      Button(prefs.text("Remove Copy", zh: "移除副本"), role: .destructive) { Task { await removeSelection() } }
    } message: {
      Text(verbatim: prefs.text("The original file and any chats in DeepChat are unchanged.", zh: "原始文件以及 DeepChat 中的对话都不会受到影响。"))
    }
    .interactiveDismissDisabled(changing)
  }

  private func chooseTranscript() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Choose a DeepChat Transcript Export", zh: "选择导出的 DeepChat 记录文件")
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    panel.allowedContentTypes = [.plainText] + ["md", "markdown"].compactMap { UTType(filenameExtension: $0) }
    guard panel.runModal() == .OK, let url = panel.url else { return }
    Task {
      await change(selectFirst: true) { library in
        let added = try library.add(from: url)
        return [added] + (try library.entries()).filter { $0 != added }
      }
    }
  }

  private func removeSelection() async {
    guard let selected = entries.first(where: { $0.id == selection }) else { return }
    await change(selectFirst: true) { library in
      try library.remove(selected)
      return try library.entries()
    }
  }

  @MainActor
  private func change(
    selectFirst: Bool = false,
    _ update: @escaping @Sendable (ImportedTranscripts) throws -> [ImportedTranscripts.Entry]
  ) async {
    guard !changing else { return }
    changing = true
    error = nil
    defer { changing = false }
    do {
      let url = try profile.get()
      entries = try await Task.detached(priority: .userInitiated) {
        try update(ImportedTranscripts(profile: url))
      }.value
      if selectFirst { selection = entries.first?.id }
    } catch {
      self.error = error.localizedDescription
    }
  }
}

/// Show the exact export as selectable text, not interpreted Markdown or HTML. AppKit link and
/// attachment detection are disabled so URLs and file references remain inert.
private struct LiteralTranscriptView: NSViewRepresentable {
  let text: String

  func makeNSView(context: Context) -> NSScrollView {
    let scroll = NSTextView.scrollableTextView()
    guard let viewer = scroll.documentView as? NSTextView else { return scroll }
    viewer.isEditable = false
    viewer.isSelectable = true
    viewer.isRichText = false
    viewer.importsGraphics = false
    viewer.isAutomaticLinkDetectionEnabled = false
    viewer.isAutomaticDataDetectionEnabled = false
    viewer.font = NSFont.monospacedSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
    viewer.textContainerInset = NSSize(width: 10, height: 10)
    viewer.setAccessibilityLabel(AppPreferences.localized("Transcript Text", zh: "对话记录正文"))
    viewer.string = text
    return scroll
  }

  func updateNSView(_ scroll: NSScrollView, context: Context) {
    if let viewer = scroll.documentView as? NSTextView, viewer.string != text {
      viewer.string = text
    }
  }
}
