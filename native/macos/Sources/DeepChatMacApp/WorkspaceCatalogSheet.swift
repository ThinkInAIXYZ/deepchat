import AppKit
import SwiftUI

struct WorkspaceCatalogSheet: View {
  @ObservedObject var store: ChatStore
  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.dismiss) private var dismiss
  @State private var forgetting: WorkspaceCatalog.Entry?

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(verbatim: prefs.text("Saved Workspaces", zh: "已保存的工作区")).font(.title2.weight(.semibold)).accessibilityAddTraits(.isHeader)
      Text(verbatim: prefs.text(
        "These folders are shortcuts for new chats. Archiving or forgetting a shortcut does not change existing chats or files.",
        zh: "这些目录是新建对话时的快捷入口。归档或移除快捷方式不会修改现有对话或本地文件。"
      ))
        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      if let entries = store.workspaces {
        if entries.isEmpty {
          Text(verbatim: prefs.text("No saved workspaces.", zh: "暂无已保存的工作区。")).foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
          let active = entries.filter { !$0.isArchived }
          List {
            ForEach(active + entries.filter(\.isArchived)) { entry in
              HStack {
                VStack(alignment: .leading, spacing: 4) {
                  Text(verbatim: entry.displayName).lineLimit(1)
                  Text(verbatim: entry.path).font(.caption).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle)
                }
                .help(entry.path)
                Spacer()
                if entry.isArchived {
                  Text(verbatim: prefs.text("Archived", zh: "已归档")).font(.caption).foregroundStyle(.secondary)
                } else if entry.isDefault {
                  Text(verbatim: prefs.text("Default", zh: "默认")).font(.caption).foregroundStyle(.secondary)
                }
                Menu {
                  if !entry.isArchived {
                    Button(prefs.text("Move Up", zh: "上移")) { store.moveWorkspace(entry.id, up: true) }
                      .disabled(entry.id == active.first?.id)
                    Button(prefs.text("Move Down", zh: "下移")) { store.moveWorkspace(entry.id, up: false) }
                      .disabled(entry.id == active.last?.id)
                    Divider()
                    Button(entry.isDefault
                      ? prefs.text("Clear Default Workspace", zh: "取消默认工作区")
                      : prefs.text("Set as Default Workspace", zh: "设为默认工作区")) {
                      store.setDefaultWorkspace(entry.isDefault ? nil : entry.id)
                    }
                  }
                  Button(entry.isArchived
                    ? prefs.text("Restore Workspace", zh: "恢复工作区")
                    : prefs.text("Archive Workspace", zh: "归档工作区")) {
                    store.setWorkspaceArchived(!entry.isArchived, id: entry.id)
                  }
                  Button(prefs.text("Forget Saved Workspace…", zh: "移除工作区快捷方式…"), role: .destructive) { forgetting = entry }
                } label: {
                  Label(prefs.text("Workspace Actions", zh: "工作区操作"), systemImage: "ellipsis.circle").labelStyle(.iconOnly)
                }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                .accessibilityLabel(Text(verbatim: prefs.text("Actions for \(entry.displayName)", zh: "\(entry.displayName) 的操作")))
                .disabled(!store.ready || store.busy)
              }
              .padding(.vertical, 3)
            }
          }
        }
      } else {
        Text(verbatim: prefs.text("The saved workspace list could not be read.", zh: "无法读取已保存的工作区列表。")).foregroundStyle(.secondary)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      }
      if let error = store.workspaceError, store.workspaces != nil {
        Text(verbatim: error).font(.callout).foregroundStyle(.secondary)
      }
      HStack {
        Button(prefs.text("Add Folder…", zh: "添加本地目录…"), action: addFolder).disabled(!store.ready || store.busy || store.workspaces == nil)
        Spacer()
        Button(prefs.text("Done", zh: "完成")) { dismiss() }.keyboardShortcut(.defaultAction)
      }
    }
    .padding(20)
    .frame(width: 530, height: 350)
    .confirmationDialog(prefs.text("Forget this saved workspace?", zh: "移除该工作区快捷方式？"), isPresented: Binding(
      get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }
    ), titleVisibility: .visible, presenting: forgetting) { entry in
      Button(prefs.text("Forget Saved Workspace", zh: "移除快捷方式"), role: .destructive) { store.forgetWorkspace(entry.id) }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: { _ in
      Text(verbatim: prefs.text(
        "This removes the shortcut only. Existing chats, their working directories, and files are kept.",
        zh: "仅移除快捷方式，现有对话及其本地工作目录和文件均会保留。"
      ))
    }
  }

  private func addFolder() {
    let picker = NSOpenPanel()
    picker.title = prefs.text("Add a Workspace Folder", zh: "添加工作区目录")
    picker.prompt = prefs.text("Add", zh: "添加")
    picker.canChooseFiles = false
    picker.canChooseDirectories = true
    picker.allowsMultipleSelection = false
    if picker.runModal() == .OK, let url = picker.url { store.registerWorkspace(url) }
  }
}
