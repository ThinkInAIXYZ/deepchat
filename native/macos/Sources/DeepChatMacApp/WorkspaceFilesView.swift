import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Right-side macOS Inspector panel (Electron SidePanel parity):
/// Files browser with syntax preview & Quick Look, isolated HTML/SVG/Mermaid Artifact Preview,
/// user-initiated Workspace Terminal, and Session Details Inspector.
struct WorkspaceFilesView: View {
  enum InspectorTab: String, CaseIterable {
    case files
    case preview
    case terminal
    case info
  }

  let contextID: String
  let suggestedDirectory: URL?
  var sessionInfo: SessionInspectorInfo? = nil
  @Binding var activeTab: InspectorTab
  @Binding var artifact: ChatArtifactPreview?
  var isExpanded: Bool = false
  var leadingInset: CGFloat = 0
  var onToggleExpand: (() -> Void)? = nil
  var onOpenMemoryUsage: (() -> Void)? = nil
  var onInsertToChat: ((String) -> Void)? = nil
  let canAttach: Bool
  let onAttach: (String, ChatAttachmentDraft) -> Void
  let onClose: () -> Void

  struct SessionInspectorInfo {
    let title: String
    let agentName: String
    let modelName: String
    let workspacePath: String?
    let messageCount: Int
    let contextUsage: ChatContextUsage?
    let isArchived: Bool
  }

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var root: WorkspaceSnapshot?
  @State private var activeDirectoryURL: URL?
  private typealias Entry = WorkspaceSnapshot.Entry
  private typealias PathKey = [[UInt8]]
  @State private var listings: [PathKey: WorkspaceSnapshot.Listing] = [:]
  @State private var expanded: Set<PathKey> = []
  @State private var preview: Preview?
  @State private var error: String?
  @State private var autoSyncFailedPath: String?
  @State private var operation: UUID?

  static func resolvedWorkspaceDirectory(
    session: ChatSession?,
    newChatWorkspace: NewChatWorkspace,
    privateWorkspaceURL: URL?
  ) -> URL? {
    if let session {
      guard let path = session.projectPath, !path.isEmpty else { return nil }
      return URL(fileURLWithPath: path, isDirectory: true)
    }
    if let path = newChatWorkspace.path, !path.isEmpty {
      return URL(fileURLWithPath: path, isDirectory: true)
    }
    if newChatWorkspace == .privateWorkspace {
      return privateWorkspaceURL
    }
    return nil
  }

  private var isViewingCustomDirectory: Bool {
    guard let active = activeDirectoryURL?.standardizedFileURL.path,
      let suggested = suggestedDirectory?.standardizedFileURL.path
    else { return false }
    return active != suggested
  }

  private struct Preview {
    let name: String
    let attachment: ChatAttachmentDraft
  }

  private struct Row: Identifiable {
    enum Kind: Hashable { case entry, clipped }
    let path: [Entry]
    let kind: Kind
    var key: PathKey { path.map(\.id) }
    var id: ID { ID(key: key, kind: kind) }
    struct ID: Hashable {
      let key: PathKey
      let kind: Kind
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      inspectorHeader
      Divider().opacity(0.6)

      switch activeTab {
      case .files:
        filesPane
      case .preview:
        ArtifactPreviewView(artifact: artifact, onClear: { artifact = nil })
      case .terminal:
        TerminalPanelView(workingDirectory: activeDirectoryURL ?? suggestedDirectory, onInsertToChat: onInsertToChat)
      case .info:
        if let info = sessionInfo {
          sessionDetailsPane(info)
        } else {
          filesPane
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(ChatPalette.canvas)
    .onAppear { syncToSuggestedDirectory(force: true) }
    .onDisappear(perform: reset)
    .onChange(of: contextID) { _ in syncToSuggestedDirectory(force: true) }
    .onChange(of: suggestedDirectory?.standardizedFileURL.path) { _ in syncToSuggestedDirectory(force: true) }
  }

  private var inspectorHeader: some View {
    HStack(spacing: 6) {
      HStack(spacing: 2) {
        tabPill(.files, title: prefs.text("Files", zh: "文件"), icon: "folder")
        tabPill(.preview, title: prefs.text("Preview", zh: "预览"), icon: "play.rectangle", badge: artifact != nil)
        tabPill(.terminal, title: prefs.text("Terminal", zh: "终端"), icon: "terminal")
        if sessionInfo != nil {
          tabPill(.info, title: prefs.text("Info", zh: "详情"), icon: "info.circle")
        }
      }
      .padding(2.5)
      .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
      Spacer(minLength: 4)
      if let onToggleExpand {
        HeaderIconButton(
          systemImage: isExpanded ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right",
          help: isExpanded
            ? prefs.text("Restore Split View", zh: "还原分屏视图")
            : prefs.text("Expand Workspace", zh: "展开全屏工作区"),
          action: onToggleExpand
        )
      }
      HeaderIconButton(
        systemImage: "xmark",
        help: prefs.text("Close Workspace Panel (⌥⌘B)", zh: "关闭右侧面板 (⌥⌘B)"),
        action: onClose
      )
    }
    .padding(.leading, 10 + leadingInset)
    .padding(.trailing, 10)
    .frame(height: ChatMetrics.headerHeight)
    .background(WindowDragArea())
  }

  private func tabPill(_ tab: InspectorTab, title: String, icon: String, badge: Bool = false) -> some View {
    let selected = activeTab == tab
    return Button {
      activeTab = tab
    } label: {
      HStack(spacing: 3.5) {
        Image(systemName: icon)
          .font(.system(size: 10.5, weight: .medium))
        if selected || isExpanded {
          Text(verbatim: title)
            .font(.system(size: 11, weight: selected ? .semibold : .medium))
            .lineLimit(1)
        }
        if badge && !selected {
          Circle()
            .fill(Color.accentColor)
            .frame(width: 5, height: 5)
        }
      }
      .foregroundStyle(selected ? ChatPalette.text : ChatPalette.secondaryText)
      .padding(.horizontal, selected || isExpanded ? 7.5 : 7)
      .padding(.vertical, 4)
      .background(selected ? ChatPalette.elevatedSurface : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
      .overlay {
        if selected {
          RoundedRectangle(cornerRadius: 6, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75)
        }
      }
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .help(title)
  }

  private var filesPane: some View {
    VStack(alignment: .leading, spacing: 0) {
      if let root {
        directoryBar(root)
        Divider().opacity(0.55)
      } else if operation == nil {
        VStack(alignment: .leading, spacing: 11) {
          ZStack {
            RoundedRectangle(cornerRadius: 10, style: .continuous)
              .fill(ChatPalette.mutedSurface)
            Image(systemName: autoSyncFailedPath != nil ? "folder.badge.questionmark" : "folder.badge.gearshape")
              .font(.system(size: 18, weight: .medium))
              .foregroundStyle(autoSyncFailedPath != nil ? ChatPalette.warning : ChatPalette.secondaryText)
          }
          .frame(width: 38, height: 38)

          if let suggestedDirectory, !suggestedDirectory.lastPathComponent.isEmpty {
            VStack(alignment: .leading, spacing: 2) {
              Text(verbatim: prefs.text("Current Workspace", zh: "当前工作区"))
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(ChatPalette.tertiaryText)
              Text(verbatim: suggestedDirectory.lastPathComponent)
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(ChatPalette.text)
                .lineLimit(1)
                .truncationMode(.middle)
              Text(verbatim: (suggestedDirectory.path as NSString).abbreviatingWithTildeInPath)
                .font(.system(size: 10.5, design: .monospaced))
                .foregroundStyle(ChatPalette.tertiaryText)
                .lineLimit(1)
                .truncationMode(.middle)
            }
          }

          Text(verbatim: autoSyncFailedPath != nil
            ? prefs.text(
              "The session’s workspace folder could not be read locally (it may have been moved, removed, or restricted). Retry or choose another folder to browse.",
              zh: "无法读取当前会话的工作区目录（目录可能已被移动、删除或无访问权限）。你可以重试或手动选择其他目录浏览。"
            )
            : prefs.text(
              "This conversation has no workspace folder attached. Choose a folder to browse files locally with syntax preview and macOS Quick Look.",
              zh: "当前会话未绑定工作区目录。你可以选择一个本地目录以浏览文件、代码高亮预览或使用 macOS 快速查看。"
            ))
          .font(.caption)
          .foregroundStyle(ChatPalette.secondaryText)
          .fixedSize(horizontal: false, vertical: true)

          HStack(spacing: 8) {
            if suggestedDirectory != nil {
              Button {
                syncToSuggestedDirectory(force: true)
              } label: {
                Label(prefs.text("Retry", zh: "重试"), systemImage: "arrow.clockwise")
              }
              .controlSize(.regular)
              .disabled(operation != nil)
            }
            Button {
              chooseDirectory()
            } label: {
              Label(prefs.text("Choose Folder…", zh: "选择文件夹…"), systemImage: "folder.badge.plus")
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.regular)
            .disabled(operation != nil)
          }
        }
        .padding(14)
        .background(ChatPalette.elevatedSurface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 12, style: .continuous)
            .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
        }
        .padding(12)
      }

      if operation != nil {
        HStack(spacing: 8) {
          ProgressView().controlSize(.small)
          Text(verbatim: prefs.text("Reading Workspace…", zh: "正在同步工作区目录…"))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
        }
        .padding(12)
      }
      if let error {
        Text(verbatim: error)
          .font(.caption)
          .foregroundStyle(ChatPalette.danger)
          .padding(12)
      }
      if isExpanded, let listing = listings[[]], !listing.entries.isEmpty {
        HStack(spacing: 0) {
          fileTree(listing)
            .frame(width: 248)
          Divider().opacity(0.6)
          if let preview {
            filePreview(preview, showHeader: true)
              .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
          } else {
            VStack(spacing: 8) {
              Image(systemName: "doc.text.magnifyingglass")
                .font(.system(size: 24, weight: .light))
                .foregroundStyle(ChatPalette.tertiaryText)
              Text(verbatim: prefs.text("Select a file to preview", zh: "选择左侧文件进行预览"))
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(ChatPalette.secondaryText)
              Text(verbatim: prefs.text(
                "Syntax highlighting, Quick Look, and one-click attach to draft.",
                zh: "支持代码语法高亮、macOS 快速查看与一键附加到草稿。"
              ))
              .font(.caption)
              .foregroundStyle(ChatPalette.tertiaryText)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
          }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
      } else if let preview {
        filePreview(preview, showHeader: false)
      } else if let listing = listings[[]] {
        fileTree(listing)
      }
      Spacer(minLength: 0)
      if root != nil {
        Divider().opacity(0.6)
        HStack(spacing: 8) {
          Button(prefs.text("Choose Another Folder…", zh: "切换目录…"), action: chooseDirectory)
            .controlSize(.small)
            .disabled(operation != nil)
          if isViewingCustomDirectory {
            Button(prefs.text("Back to Workspace", zh: "回到当前工作区")) {
              syncToSuggestedDirectory(force: true)
            }
            .controlSize(.small)
            .disabled(operation != nil)
          }
          Spacer()
        }
        .padding(10)
      }
    }
  }

  private func sessionDetailsPane(_ info: SessionInspectorInfo) -> some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 12) {
        infoCard(title: prefs.text("Conversation", zh: "对话信息")) {
          infoRow(label: prefs.text("Title", zh: "标题"), value: info.title)
          infoRow(label: prefs.text("Agent", zh: "智能体"), value: info.agentName)
          infoRow(label: prefs.text("Model", zh: "模型"), value: info.modelName)
          infoRow(label: prefs.text("Messages", zh: "消息数"), value: "\(info.messageCount)")
          if info.isArchived {
            infoRow(label: prefs.text("Status", zh: "状态"), value: prefs.text("Archived", zh: "已归档"))
          }
        }

        if let path = info.workspacePath, !path.isEmpty {
          infoCard(title: prefs.text("Working Directory", zh: "工作目录")) {
            Text(verbatim: (path as NSString).abbreviatingWithTildeInPath)
              .font(.system(size: 11.5, design: .monospaced))
              .foregroundStyle(ChatPalette.secondaryText)
              .textSelection(.enabled)
              .frame(maxWidth: .infinity, alignment: .leading)
          }
        }

        if let usage = info.contextUsage {
          let ratio = Double(usage.estimatedInputTokens) / Double(max(usage.contextWindow, 1))
          infoCard(title: prefs.text("Context Window", zh: "上下文用量")) {
            VStack(alignment: .leading, spacing: 6) {
              ProgressView(value: min(max(ratio, 0), 1))
                .progressViewStyle(.linear)
              HStack {
                Text("\(usage.estimatedInputTokens.formatted()) tokens")
                Spacer()
                Text("\(usage.contextWindow.formatted()) max")
              }
              .font(.system(size: 11).monospacedDigit())
              .foregroundStyle(ChatPalette.secondaryText)
            }
          }
        }

        if let onOpenMemoryUsage {
          infoCard(title: prefs.text("Agent Memory", zh: "智能体记忆")) {
            HStack {
              Text(verbatim: prefs.text("Inspect memory records used in this chat.", zh: "查看本对话检索和命中的记忆条目。"))
                .font(.caption)
                .foregroundStyle(ChatPalette.secondaryText)
              Spacer()
              Button(prefs.text("Inspect…", zh: "查看…"), action: onOpenMemoryUsage)
                .controlSize(.small)
            }
          }
        }
      }
      .frame(maxWidth: isExpanded ? 680 : .infinity, alignment: .leading)
      .padding(12)
      .frame(maxWidth: .infinity, alignment: isExpanded ? .center : .leading)
    }
  }

  private func infoCard<Content: View>(title: String, @ViewBuilder content: () -> Content) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      Text(verbatim: title)
        .font(.system(size: 11, weight: .semibold))
        .foregroundStyle(ChatPalette.secondaryText)
      content()
    }
    .padding(11)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(ChatPalette.elevatedSurface, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 10, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
    }
  }

  private func infoRow(label: String, value: String) -> some View {
    HStack(alignment: .firstTextBaseline) {
      Text(verbatim: label)
        .font(.system(size: 11.5))
        .foregroundStyle(ChatPalette.secondaryText)
        .lineLimit(1)
        .layoutPriority(1)
      Spacer(minLength: 8)
      Text(verbatim: value)
        .font(.system(size: 11.5, weight: .medium))
        .foregroundStyle(ChatPalette.text)
        .lineLimit(1)
        .truncationMode(.middle)
    }
  }

  private func directoryBar(_ root: WorkspaceSnapshot) -> some View {
    let showingSinglePreview = !isExpanded && preview != nil
    return HStack(spacing: 6) {
      if showingSinglePreview {
        Button {
          preview = nil
          error = nil
        } label: {
          Image(systemName: "chevron.left")
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .frame(width: 22, height: 22)
            .background(ChatPalette.hoverFill.opacity(0.65), in: RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .help(prefs.text("Back to files", zh: "返回文件列表"))
        .disabled(operation != nil)
      } else {
        Image(systemName: "folder.fill")
          .font(.system(size: 11.5))
          .foregroundStyle(Color.accentColor.opacity(0.85))
      }
      VStack(alignment: .leading, spacing: 1) {
        Text(verbatim: showingSinglePreview ? (preview?.name ?? root.name) : (root.name.isEmpty ? "/" : root.name))
          .font(.system(size: 12.5, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
          .truncationMode(.middle)
        if !showingSinglePreview, let activeDirectoryURL {
          Text(verbatim: (activeDirectoryURL.path as NSString).abbreviatingWithTildeInPath)
            .font(.system(size: 10, design: .monospaced))
            .foregroundStyle(ChatPalette.tertiaryText)
            .lineLimit(1)
            .truncationMode(.middle)
        }
      }
      .help(activeDirectoryURL?.path ?? root.name)
      Spacer(minLength: 4)
      if showingSinglePreview, let preview {
        Button {
          QuickLookPreviewController.shared.preview(attachment: preview.attachment)
        } label: {
          Image(systemName: "eye")
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
            .frame(width: 22, height: 22)
        }
        .buttonStyle(.plain)
        .help(prefs.text("Quick Look", zh: "快速查看"))
      }
      Button {
        do {
          let directory = try root.directoryForReveal()
          NSWorkspace.shared.activateFileViewerSelecting([directory])
        } catch {
          self.error = error.localizedDescription
        }
      } label: {
        Image(systemName: "folder")
          .font(.system(size: 11.5, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 22, height: 22)
      }
      .buttonStyle(.plain)
      .help(prefs.text("Reveal in Finder", zh: "在访达中显示"))
      .disabled(operation != nil)
      Button {
        refresh(root)
      } label: {
        Image(systemName: "arrow.clockwise")
          .font(.system(size: 11.5, weight: .medium))
          .foregroundStyle(ChatPalette.secondaryText)
          .frame(width: 22, height: 22)
      }
      .buttonStyle(.plain)
      .help(prefs.text("Refresh Files", zh: "刷新文件"))
      .disabled(operation != nil)
    }
    .padding(.horizontal, 11)
    .padding(.vertical, 8)
  }

  private func fileTree(_ listing: WorkspaceSnapshot.Listing) -> some View {
    let rows = visibleRows(listing, under: [])
    return ScrollView {
      LazyVStack(alignment: .leading, spacing: 1) {
        if rows.isEmpty {
          VStack(spacing: 8) {
            Image(systemName: "folder")
              .font(.system(size: 22, weight: .light))
              .foregroundStyle(ChatPalette.tertiaryText)
            Text(verbatim: prefs.text("Workspace folder is empty", zh: "当前工作区目录为空"))
              .font(.system(size: 12, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
            if let activeDirectoryURL {
              Text(verbatim: (activeDirectoryURL.path as NSString).abbreviatingWithTildeInPath)
                .font(.system(size: 10.5, design: .monospaced))
                .foregroundStyle(ChatPalette.tertiaryText)
                .lineLimit(2)
                .multilineTextAlignment(.center)
                .truncationMode(.middle)
            }
            if let root {
              Button {
                do {
                  let directory = try root.directoryForReveal()
                  NSWorkspace.shared.activateFileViewerSelecting([directory])
                } catch {
                  self.error = error.localizedDescription
                }
              } label: {
                Label(prefs.text("Reveal in Finder", zh: "在访达中打开"), systemImage: "folder")
              }
              .controlSize(.small)
              .padding(.top, 2)
            }
          }
          .frame(maxWidth: .infinity)
          .padding(.horizontal, 16)
          .padding(.vertical, 32)
        }
        ForEach(rows) { row in
          if row.kind == .clipped {
            Text(verbatim: prefs.text("Only some items are shown.", zh: "仅显示部分条目。"))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
              .padding(.leading, indent(row.path.count))
              .padding(.vertical, 4)
          } else if let entry = row.path.last {
            WorkspaceTreeRow(
              entry: entry,
              depth: row.path.count - 1,
              isExpanded: expanded.contains(row.key),
              disabled: operation != nil,
              canAttach: canAttach,
              onOpen: { open(entry, at: row.path) },
              onAttach: { open(entry, at: row.path, attach: true) },
              onQuickLook: { open(entry, at: row.path, quickLook: true) }
            )
          }
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      .padding(.horizontal, 6)
      .padding(.vertical, 6)
    }
  }

  private func visibleRows(_ listing: WorkspaceSnapshot.Listing, under path: [Entry]) -> [Row] {
    var rows: [Row] = []
    for entry in listing.entries {
      let next = path + [entry]
      let row = Row(path: next, kind: .entry)
      rows.append(row)
      if expanded.contains(row.key), let children = listings[row.key] {
        rows.append(contentsOf: visibleRows(children, under: next))
      }
    }
    if listing.truncated { rows.append(Row(path: path, kind: .clipped)) }
    return rows
  }

  private func indent(_ level: Int) -> CGFloat { CGFloat(min(level, 10) * 14 + 6) }

  private func filePreview(_ preview: Preview, showHeader: Bool) -> some View {
    let ext = (preview.name as NSString).pathExtension.lowercased()
    return VStack(alignment: .leading, spacing: 10) {
      if showHeader {
        HStack(spacing: 8) {
          Image(systemName: "doc.text")
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.secondaryText)
          Text(verbatim: preview.name)
            .font(.system(size: 12.5, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
            .lineLimit(1)
            .truncationMode(.middle)
          Spacer()
          Button {
            self.preview = nil
            self.error = nil
          } label: {
            Image(systemName: "xmark")
              .font(.system(size: 10.5, weight: .medium))
              .foregroundStyle(ChatPalette.secondaryText)
              .frame(width: 22, height: 22)
              .contentShape(Rectangle())
          }
          .buttonStyle(.plain)
          .help(prefs.text("Close preview", zh: "关闭预览"))
        }
      }
      if let text = preview.attachment.document?.text {
        ScrollView([.vertical, .horizontal]) {
          Text(CodeSyntaxHighlighter.highlight(text, language: ext.isEmpty ? nil : ext))
            .font(.system(size: 11.5, design: .monospaced))
            .lineSpacing(3)
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(11)
        }
        .background(ChatPalette.codeBackground, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        .overlay {
          RoundedRectangle(cornerRadius: 9, style: .continuous)
            .strokeBorder(ChatPalette.codeBorder, lineWidth: 1)
        }
      }
      HStack(spacing: 8) {
        Button {
          onAttach(contextID, preview.attachment)
        } label: {
          Label(prefs.text("Attach to Draft", zh: "附加到草稿"), systemImage: "paperclip")
        }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
        .disabled(!canAttach || operation != nil)

        Button {
          QuickLookPreviewController.shared.preview(attachment: preview.attachment)
        } label: {
          Label(prefs.text("Quick Look", zh: "快速查看"), systemImage: "eye")
        }
        .controlSize(.small)
      }
      Text(verbatim: prefs.text(
        "Sending a draft with this attachment shares the text with the model.",
        zh: "发送带此附件的草稿时，会将文本内容共享给模型。"
      ))
      .font(.caption)
      .foregroundStyle(ChatPalette.secondaryText)
    }
    .padding(12)
  }

  private func syncToSuggestedDirectory(force: Bool) {
    guard let directory = suggestedDirectory else {
      reset()
      return
    }
    let normalized = directory.standardizedFileURL
    if !force, activeDirectoryURL?.standardizedFileURL.path == normalized.path, root != nil {
      return
    }
    loadDirectory(normalized, isAutoSync: true)
  }

  private func loadDirectory(_ directory: URL, isAutoSync: Bool) {
    reset()
    let targetURL = directory.standardizedFileURL
    let id = UUID()
    operation = id
    error = nil
    autoSyncFailedPath = nil
    Task { @MainActor in
      do {
        let (snapshot, entries) = try await Task.detached(priority: .userInitiated) {
          let snapshot = try WorkspaceSnapshot(directory: targetURL)
          return (snapshot, try snapshot.list([]))
        }.value
        guard operation == id else { return }
        operation = nil
        root = snapshot
        activeDirectoryURL = targetURL
        listings = [[]: entries]
      } catch {
        guard operation == id else { return }
        operation = nil
        if isAutoSync {
          autoSyncFailedPath = targetURL.path
        } else {
          self.error = error.localizedDescription
        }
      }
    }
  }

  private func chooseDirectory() {
    guard operation == nil else { return }
    let panel = NSOpenPanel()
    panel.title = prefs.text("Choose a Folder to Browse", zh: "选择要浏览的本地目录")
    panel.prompt = prefs.text("Choose", zh: "选择")
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    panel.directoryURL = activeDirectoryURL ?? suggestedDirectory
    guard panel.runModal() == .OK, let directory = panel.url else { return }
    loadDirectory(directory, isAutoSync: false)
  }

  private func refresh(_ directory: WorkspaceSnapshot) {
    guard operation == nil else { return }
    preview = nil
    run({ try directory.list([]) }) { entries in
      listings = [[]: entries]
      expanded = []
    }
  }

  private func open(_ entry: Entry, at path: [Entry], attach: Bool = false, quickLook: Bool = false) {
    guard let root, operation == nil, !attach || canAttach else { return }
    if entry.isDirectory {
      let key = path.map(\.id)
      error = nil
      if expanded.remove(key) != nil { return }
      if listings[key] != nil {
        expanded.insert(key)
        return
      }
      guard listings.count < 33 else {
        error = prefs.text("Refresh Files or choose a smaller folder to see more.", zh: "请刷新文件列表或选择较小的目录以查看更多内容。")
        return
      }
      run({ try root.list(path) }) { entries in
        listings[key] = entries
        expanded.insert(key)
      }
    } else {
      let parent = Array(path.dropLast())
      run({ try root.readDocument(entry, in: parent) }) { attachment in
        preview = Preview(name: entry.name, attachment: attachment)
        if attach { onAttach(contextID, attachment) }
        if quickLook { QuickLookPreviewController.shared.preview(attachment: attachment) }
      }
    }
  }

  private func run<Value: Sendable>(
    _ work: @escaping @Sendable () throws -> Value,
    receive: @escaping (Value) -> Void
  ) {
    let id = UUID()
    operation = id
    error = nil
    Task { @MainActor in
      do {
        let value = try await Task.detached(priority: .userInitiated, operation: work).value
        guard operation == id else { return }
        operation = nil
        receive(value)
      } catch {
        guard operation == id else { return }
        operation = nil
        self.error = error.localizedDescription
      }
    }
  }

  private func reset() {
    operation = nil
    root = nil
    activeDirectoryURL = nil
    listings = [:]
    expanded = []
    preview = nil
    error = nil
    autoSyncFailedPath = nil
  }
}

private struct WorkspaceTreeRow: View {
  let entry: WorkspaceSnapshot.Entry
  let depth: Int
  let isExpanded: Bool
  let disabled: Bool
  let canAttach: Bool
  let onOpen: () -> Void
  let onAttach: () -> Void
  let onQuickLook: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var hovering = false

  var body: some View {
    Button(action: onOpen) {
      HStack(spacing: 6) {
        if entry.isDirectory {
          Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
            .font(.system(size: 8.5, weight: .bold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .frame(width: 10)
            .accessibilityHidden(true)
        } else {
          Color.clear.frame(width: 10, height: 1).accessibilityHidden(true)
        }
        Image(systemName: iconName)
          .font(.system(size: 12))
          .foregroundStyle(entry.isDirectory ? Color.accentColor.opacity(0.85) : ChatPalette.secondaryText)
          .frame(width: 15)
          .accessibilityHidden(true)
        Text(verbatim: entry.name)
          .font(.system(size: 12))
          .foregroundStyle(ChatPalette.text)
          .lineLimit(1)
          .truncationMode(.middle)
        Spacer(minLength: 2)
      }
      .padding(.leading, CGFloat(min(depth, 10) * 14 + 6))
      .padding(.trailing, 8)
      .frame(minHeight: 26)
      .background(
        hovering ? ChatPalette.hoverFill : .clear,
        in: RoundedRectangle(cornerRadius: 6, style: .continuous)
      )
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .onHover { hovering = $0 }
    .help(Text(verbatim: entry.name))
    .accessibilityValue(
      entry.isDirectory
        ? Text(verbatim: isExpanded ? prefs.text("Expanded", zh: "已展开") : prefs.text("Collapsed", zh: "已收起"))
        : Text("")
    )
    .disabled(disabled)
    .contextMenu {
      if !entry.isDirectory {
        Button(prefs.text("Quick Look", zh: "快速查看"), action: onQuickLook)
          .disabled(disabled)
        Button(prefs.text("Attach Text to Draft", zh: "附加文本到草稿"), action: onAttach)
          .disabled(!canAttach || disabled)
      }
    }
  }

  private var iconName: String {
    if entry.isDirectory { return isExpanded ? "folder.fill" : "folder" }
    let ext = (entry.name as NSString).pathExtension.lowercased()
    switch ext {
    case "swift": return "swift"
    case "ts", "tsx", "js", "jsx", "vue", "rs", "py", "go", "c", "cpp", "h": return "chevron.left.forwardslash.chevron.right"
    case "json", "yaml", "yml", "toml": return "curlybraces"
    case "md", "markdown": return "doc.richtext"
    case "png", "jpg", "jpeg", "webp", "svg": return "photo"
    case "sh", "zsh", "bash": return "terminal"
    default: return "doc.text"
    }
  }
}
