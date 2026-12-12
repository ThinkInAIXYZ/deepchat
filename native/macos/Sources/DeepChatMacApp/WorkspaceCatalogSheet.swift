import AppKit
import SwiftUI

struct WorkspaceCatalogSheet: View {
  @ObservedObject var store: ChatStore
  @Environment(\.dismiss) private var dismiss
  @State private var forgetting: WorkspaceCatalog.Entry?

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text("Saved Workspaces").font(.title2.weight(.semibold)).accessibilityAddTraits(.isHeader)
      Text("These folders are shortcuts for new chats. Archiving or forgetting a shortcut does not change existing chats or files.")
        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      if let entries = store.workspaces {
        if entries.isEmpty {
          Text("No saved workspaces.").foregroundStyle(.secondary)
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
                  Text("Archived").font(.caption).foregroundStyle(.secondary)
                } else if entry.isDefault {
                  Text("Default").font(.caption).foregroundStyle(.secondary)
                }
                Menu {
                  if !entry.isArchived {
                    Button("Move Up") { store.moveWorkspace(entry.id, up: true) }
                      .disabled(entry.id == active.first?.id)
                    Button("Move Down") { store.moveWorkspace(entry.id, up: false) }
                      .disabled(entry.id == active.last?.id)
                    Divider()
                    Button(entry.isDefault ? "Clear Default Workspace" : "Set as Default Workspace") {
                      store.setDefaultWorkspace(entry.isDefault ? nil : entry.id)
                    }
                  }
                  Button(entry.isArchived ? "Restore Workspace" : "Archive Workspace") {
                    store.setWorkspaceArchived(!entry.isArchived, id: entry.id)
                  }
                  Button("Forget Saved Workspace…", role: .destructive) { forgetting = entry }
                } label: {
                  Label("Workspace Actions", systemImage: "ellipsis.circle").labelStyle(.iconOnly)
                }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                .accessibilityLabel(Text("Actions for \(entry.displayName)"))
                .disabled(!store.ready || store.busy)
              }
              .padding(.vertical, 3)
            }
          }
        }
      } else {
        Text("The saved workspace list could not be read.").foregroundStyle(.secondary)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      }
      if let error = store.workspaceError, store.workspaces != nil {
        Text(verbatim: error).font(.callout).foregroundStyle(.secondary)
      }
      HStack {
        Button("Add Folder…", action: addFolder).disabled(!store.ready || store.busy || store.workspaces == nil)
        Spacer()
        Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
      }
    }
    .padding(20)
    .frame(width: 530, height: 350)
    .confirmationDialog("Forget this saved workspace?", isPresented: Binding(
      get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }
    ), titleVisibility: .visible, presenting: forgetting) { entry in
      Button("Forget Saved Workspace", role: .destructive) { store.forgetWorkspace(entry.id) }
      Button("Cancel", role: .cancel) {}
    } message: { _ in
      Text("This removes the shortcut only. Existing chats, their working directories, and files are kept.")
    }
  }

  private func addFolder() {
    let picker = NSOpenPanel()
    picker.title = NSLocalizedString("Add a Workspace Folder", comment: "")
    picker.prompt = NSLocalizedString("Add", comment: "")
    picker.canChooseFiles = false
    picker.canChooseDirectories = true
    picker.allowsMultipleSelection = false
    if picker.runModal() == .OK, let url = picker.url { store.registerWorkspace(url) }
  }
}
