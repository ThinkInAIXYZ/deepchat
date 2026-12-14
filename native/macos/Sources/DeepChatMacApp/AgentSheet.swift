import DeepChatHostProtocol
import SwiftUI

struct AgentSheet: View {
  @ObservedObject var store: ChatStore
  @Environment(\.dismiss) private var dismiss
  private enum Editor: Equatable { case create, edit(String) }
  @State private var editing: Editor?
  @State private var name = ""
  @State private var summary = ""
  @State private var instructions = ""
  @State private var defaultModel: ChatModel?
  @State private var savedDefaultModel: ChatModel?
  @State private var showsACPCheck = false
  @State private var saving = false
  @State private var error: String?

  var body: some View {
    VStack(alignment: .leading, spacing: 15) {
      Text(editorTitle).font(.title2.weight(.semibold))
      if editing != nil { editor } else { directory }
      if let error { Text(verbatim: error).foregroundStyle(.secondary) }
      HStack {
        Button(editing == nil ? "Done" : "Back") {
          if editing != nil { editing = nil; error = nil } else { dismiss() }
        }
        .keyboardShortcut(.cancelAction)
        .disabled(saving)
        Spacer()
        if editing != nil {
          if saving { ProgressView().controlSize(.small) }
          Button(editing == .create ? "Create Agent" : "Save Changes", action: save)
            .keyboardShortcut(.defaultAction)
            .disabled(saving || !store.ready || store.busy
              || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        } else {
          if saving { ProgressView().controlSize(.small) }
          Button("Local ACP Agents…") { showsACPCheck = true }
            .disabled(saving)
          Button("New Agent…") {
            name = ""
            summary = ""
            instructions = ""
            error = nil
            editing = .create
          }
          .disabled(!store.ready || store.busy || saving)
        }
      }
    }
    .padding(20)
    .frame(width: 520, height: 400)
    .interactiveDismissDisabled(saving)
    .sheet(isPresented: $showsACPCheck) { ACPCheckSheet(chats: store.acp) }
  }

  private var editorTitle: LocalizedStringKey {
    switch editing {
    case .create: return "Create Agent"
    case .edit: return "Edit Agent"
    case nil: return "Agents"
    }
  }

  private var directory: some View {
    List {
      ForEach(store.agents) { agent in
        HStack {
          VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: agent.displayName).font(.headline)
            if !agent.isEnabled {
              Text("Disabled for new chats").font(.caption).foregroundStyle(.secondary)
            }
            if !agent.description.isEmpty {
              Text(verbatim: agent.description).font(.caption).foregroundStyle(.secondary)
                .lineLimit(2)
            }
          }
          Spacer(minLength: 0)
          if !agent.isDefault {
            Menu {
              Button("Edit…") { load(agent.id) }
              Button(agent.isEnabled ? "Disable for New Chats" : "Enable for New Chats") {
                changeAvailability(agent)
              }
            } label: {
              Label("Manage Agent", systemImage: "ellipsis").labelStyle(.iconOnly)
            }
            .menuStyle(.borderlessButton)
            .accessibilityLabel("Manage \(agent.displayName)")
            .disabled(saving || store.busy || !store.ready)
          }
        }
      }
    }
    .listStyle(.inset)
  }

  private var editor: some View {
    VStack(alignment: .leading, spacing: 8) {
      TextField("Agent Name", text: $name)
      TextField("Description (optional)", text: $summary)
      if case .edit = editing {
        Picker("Chat Model", selection: $defaultModel) {
          Text("Use App Default").tag(nil as ChatModel?)
          if let savedDefaultModel, !store.providers.contains(where: {
            $0.id == savedDefaultModel.providerId && $0.modelId == savedDefaultModel.modelId
          }) {
            Text("\(savedDefaultModel.modelId) (Unavailable)").tag(Optional(savedDefaultModel))
          }
          ForEach(store.providers, id: \.rowID) { provider in
            Text(verbatim: "\(provider.name) — \(provider.modelId)")
              .tag(Optional(ChatModel(providerId: provider.id, modelId: provider.modelId)))
          }
        }
        Text("New chats with this Agent start with this model. Existing chats keep their model.")
          .foregroundStyle(.secondary).font(.caption)
      }
      Text("Instructions").font(.subheadline.weight(.medium))
      TextEditor(text: $instructions)
        .font(.body)
        .border(.separator)
        .accessibilityLabel("Agent Instructions")
      Text("These instructions apply to new conversations. Existing conversations keep their instructions.")
        .foregroundStyle(.secondary).font(.caption)
    }
    .disabled(saving)
  }

  private func load(_ id: String) {
    perform {
      let profile = try await store.agentProfile(id)
      name = profile.agent.name
      summary = profile.agent.description
      instructions = profile.systemPrompt
      savedDefaultModel = profile.agent.defaultModel
      defaultModel = savedDefaultModel
      editing = .edit(id)
    }
  }

  private func changeAvailability(_ agent: ChatAgent) {
    perform { try await store.setAgentEnabled(agent.id, enabled: !agent.isEnabled) }
  }

  private func save() {
    guard let editing else { return }
    perform {
      switch editing {
      case .create:
        try await store.createAgent(name: name, description: summary, systemPrompt: instructions)
        dismiss()
      case .edit(let id):
        try await store.updateAgent(id, name: name, description: summary, systemPrompt: instructions,
          defaultModel: defaultModel)
        self.editing = nil
      }
    }
  }

  private func perform(_ action: @escaping @MainActor () async throws -> Void) {
    saving = true
    error = nil
    Task {
      defer { saving = false }
      do { try await action() }
      catch { self.error = ChatStore.describe(error) }
    }
  }
}

extension ChatAgent {
  var displayName: String { isDefault ? "DeepChat" : name }
}
