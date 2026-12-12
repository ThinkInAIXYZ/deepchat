import AppKit
import DeepChatDesign
import SwiftUI

/// A user-only file inspector. Opening the pane never reads a recorded workspace path.
struct WorkspaceFilesView: View {
  let contextID: String
  let suggestedDirectory: URL?
  let canAttach: Bool
  let onAttach: (String, ChatAttachmentDraft) -> Void
  let onClose: () -> Void

  @State private var root: WorkspaceSnapshot?
  private typealias Entry = WorkspaceSnapshot.Entry
  private typealias PathKey = [[UInt8]]
  @State private var listings: [PathKey: WorkspaceSnapshot.Listing] = [:]
  @State private var expanded: Set<PathKey> = []
  @State private var preview: Preview?
  @State private var error: String?
  @State private var operation: UUID?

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
      HStack {
        Label("Files", systemImage: "folder")
          .font(.headline)
          .accessibilityAddTraits(.isHeader)
        Spacer(minLength: 4)
        Button(action: onClose) {
          Label("Close Workspace Files", systemImage: "xmark").labelStyle(.iconOnly)
        }
        .buttonStyle(.borderless)
        .help("Close Workspace Files")
      }
      .padding(10)
      Divider()
      if let root {
        directoryBar(root)
      } else {
        VStack(alignment: .leading, spacing: 8) {
          if let suggestedDirectory, !suggestedDirectory.lastPathComponent.isEmpty {
            Text("Workspace: \(suggestedDirectory.lastPathComponent)").font(.subheadline)
              .lineLimit(1).truncationMode(.middle)
          }
          Text("Choose a folder to browse its files. The file browser doesn’t share them with the model.")
            .font(.caption)
            .foregroundStyle(.secondary)
          Button("Choose Folder…", action: chooseDirectory).disabled(operation != nil)
        }
        .padding(10)
      }
      if operation != nil {
        ProgressView("Reading Workspace…").controlSize(.small).padding(10)
      }
      if let error {
        Text(verbatim: error)
          .font(.caption)
          .foregroundStyle(.secondary)
          .padding(10)
      }
      if let preview {
        filePreview(preview)
      } else if let listing = listings[[]] {
        fileTree(listing)
      }
      Spacer(minLength: 0)
      if root != nil {
        Divider()
        Button("Choose Another Folder…", action: chooseDirectory)
          .disabled(operation != nil)
          .padding(10)
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(ChatPalette.surface)
    .onDisappear(perform: reset)
    .onChange(of: contextID) { _ in reset() }
  }

  private func directoryBar(_ root: WorkspaceSnapshot) -> some View {
    HStack(spacing: 8) {
      if preview != nil {
        Button {
          preview = nil
          error = nil
        } label: {
          Label("Back", systemImage: "chevron.left").labelStyle(.iconOnly)
        }
        .buttonStyle(.borderless)
        .help("Back")
        .disabled(operation != nil)
      }
      Text(verbatim: preview?.name ?? (root.name.isEmpty ? "/" : root.name))
        .font(.subheadline.weight(.medium))
        .lineLimit(1)
        .truncationMode(.middle)
      Spacer(minLength: 4)
      Button {
        do {
          let directory = try root.directoryForReveal()
          NSWorkspace.shared.activateFileViewerSelecting([directory])
        } catch {
          self.error = error.localizedDescription
        }
      } label: {
        Label("Reveal Workspace Folder in Finder", systemImage: "folder").labelStyle(.iconOnly)
      }
      .buttonStyle(.borderless)
      .help("Reveal Workspace Folder in Finder")
      .disabled(operation != nil)
      Button {
        refresh(root)
      } label: {
        Label("Refresh Files", systemImage: "arrow.clockwise").labelStyle(.iconOnly)
      }
      .buttonStyle(.borderless)
      .help("Refresh Files")
      .disabled(operation != nil)
    }
    .padding(.horizontal, 10)
    .padding(.vertical, 7)
  }

  private func fileTree(_ listing: WorkspaceSnapshot.Listing) -> some View {
    let rows = visibleRows(listing, under: [])
    return ScrollView {
      LazyVStack(alignment: .leading, spacing: 1) {
        if rows.isEmpty {
          Text("No visible files or folders.").font(.caption).foregroundStyle(.secondary).padding(8)
        }
        ForEach(rows) { row in
          if row.kind == .clipped {
            Text("Only some items are shown.")
              .font(.caption).foregroundStyle(.secondary)
              .padding(.leading, indent(row.path.count))
          } else if let entry = row.path.last {
            fileRow(entry, path: row.path, isExpanded: expanded.contains(row.key))
          }
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      .padding(.horizontal, 4)
    }
  }

  private func fileRow(_ entry: Entry, path: [Entry], isExpanded: Bool) -> some View {
    Button {
      open(entry, at: path)
    } label: {
      HStack(spacing: 6) {
        if entry.isDirectory {
          Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
            .font(.caption2).frame(width: 10).accessibilityHidden(true)
        } else {
          Color.clear.frame(width: 10, height: 1).accessibilityHidden(true)
        }
        Image(systemName: entry.isDirectory ? (isExpanded ? "folder.fill" : "folder") : "doc")
          .foregroundStyle(.secondary).accessibilityHidden(true)
        Text(verbatim: entry.name).lineLimit(1).truncationMode(.middle)
        Spacer(minLength: 2)
      }
      .font(.caption)
      .padding(.leading, indent(path.count - 1))
      .padding(.trailing, 5)
      .frame(minHeight: 24)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .help(Text(verbatim: entry.name))
    .accessibilityValue(entry.isDirectory ? (isExpanded ? Text("Expanded") : Text("Collapsed")) : Text(""))
    .disabled(operation != nil)
    .contextMenu {
      if !entry.isDirectory {
        Button("Attach Text to Draft") { open(entry, at: path, attach: true) }
          .disabled(!canAttach || operation != nil)
      }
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

  private func indent(_ level: Int) -> CGFloat { CGFloat(min(level, 10) * 12 + 5) }

  private func filePreview(_ preview: Preview) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      if let text = preview.attachment.document?.text {
        ScrollView {
          Text(verbatim: text)
            .font(.system(.caption, design: .monospaced))
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
      }
      Button("Attach Text to Draft") { onAttach(contextID, preview.attachment) }
        .disabled(!canAttach || operation != nil)
      Text("Sending a draft with this attachment shares the text with the model.")
        .font(.caption)
        .foregroundStyle(.secondary)
    }
    .padding(10)
  }

  private func chooseDirectory() {
    guard operation == nil else { return }
    let panel = NSOpenPanel()
    panel.title = NSLocalizedString("Choose a Folder to Browse", comment: "")
    panel.prompt = NSLocalizedString("Choose", comment: "")
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.allowsMultipleSelection = false
    panel.resolvesAliases = false
    guard panel.runModal() == .OK, let directory = panel.url else { return }
    reset()
    run({
      let snapshot = try WorkspaceSnapshot(directory: directory)
      return (snapshot, try snapshot.list([]))
    }) { snapshot, entries in
      root = snapshot
      listings[[]] = entries
    }
  }

  private func refresh(_ directory: WorkspaceSnapshot) {
    guard operation == nil else { return }
    preview = nil
    run({ try directory.list([]) }) { entries in
      listings = [[]: entries]
      expanded = []
    }
  }

  private func open(_ entry: Entry, at path: [Entry], attach: Bool = false) {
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
        error = NSLocalizedString("Refresh Files or choose a smaller folder to see more.", comment: "")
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
    listings = [:]
    expanded = []
    preview = nil
    error = nil
  }
}
