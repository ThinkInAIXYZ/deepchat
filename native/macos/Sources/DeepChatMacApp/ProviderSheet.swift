import DeepChatHostProtocol
import SwiftUI

struct ProviderSheet: View {
  @ObservedObject var store: ChatStore
  @Environment(\.dismiss) private var dismiss
  @State private var providerRowID: String?
  @State private var name = ""
  @State private var baseURL = "https://api.openai.com/v1"
  @State private var modelID = ""
  @State private var apiKey = ""
  @State private var error: String?
  @State private var saving = false

  var body: some View {
    let selectedProvider = store.providers.first { $0.rowID == providerRowID }
    return VStack(alignment: .leading, spacing: 14) {
      Text("Model Providers").font(.title2.weight(.semibold))
      Text("Connect an OpenAI-compatible endpoint and choose the model for new chats.")
        .foregroundStyle(.secondary)
      Form {
        Picker("Provider and Model", selection: $providerRowID) {
          Text("Add a provider").tag(String?.none)
          ForEach(store.providers, id: \.rowID) { provider in
            Text("\(provider.name) — \(provider.modelId)").tag(Optional(provider.rowID))
          }
        }
        .onChange(of: providerRowID) { id in
          let provider = store.providers.first { $0.rowID == id }
          name = provider?.name ?? ""
          baseURL = provider?.baseURL ?? "https://api.openai.com/v1"
          modelID = provider?.modelId ?? ""
          apiKey = ""
          error = nil
        }
        TextField("Display Name", text: $name)
        TextField("Base URL", text: $baseURL)
          .help("Use HTTPS for remote providers and the API base path, such as /v1.")
        TextField("Model ID", text: $modelID)
        SecureField(
          "API Key", text: $apiKey,
          prompt: selectedProvider == nil ? nil : Text("Leave blank to keep the key at the same endpoint"))
      }
      .disabled(saving)
      if let error { Text(verbatim: error).foregroundStyle(.secondary) }
      HStack {
        if saving { ProgressView().controlSize(.small) }
        Spacer()
        Button("Close") { dismiss() }.keyboardShortcut(.cancelAction).disabled(saving)
        Button("Save") { Task { await save() } }
          .keyboardShortcut(.defaultAction)
          .disabled(saving || [name, baseURL, modelID].contains { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty })
      }
    }
    .padding(20)
    .frame(width: 480)
    .interactiveDismissDisabled(saving)
    .onDisappear { apiKey = "" }
  }

  private func save() async {
    guard !saving else { return }
    let url = baseURL.trimmingCharacters(in: .whitespacesAndNewlines)
    let model = modelID.trimmingCharacters(in: .whitespacesAndNewlines)
    let label = name.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !label.isEmpty, !model.isEmpty else { return }
    guard let endpoint = URLComponents(string: url), let host = endpoint.host?.lowercased(), !host.isEmpty,
      endpoint.user == nil, endpoint.password == nil, endpoint.query == nil, endpoint.fragment == nil,
      endpoint.scheme?.lowercased() == "https"
        || endpoint.scheme?.lowercased() == "http" && ["localhost", "127.0.0.1", "[::1]", "::1"].contains(host)
    else {
      error = NSLocalizedString("Enter an HTTPS API base URL or a local HTTP endpoint, without credentials, query parameters or a fragment.", comment: "")
      return
    }
    let previous = store.providers.first { $0.rowID == providerRowID }
    if let previous, previous.baseURL != url, apiKey.isEmpty {
      error = NSLocalizedString("Enter an API key for the new endpoint, or add it as a separate provider.", comment: "")
      return
    }
    saving = true
    error = nil
    defer { saving = false }
    do {
      try await store.saveProvider(ChatProviderDraft(
        id: previous?.id, name: label, baseURL: url, modelId: model, apiKey: apiKey.isEmpty ? nil : apiKey))
      apiKey = ""
      dismiss()
    } catch {
      apiKey = ""
      self.error = ChatStore.describe(error)
    }
  }
}
