import AppKit
import DeepChatHostProtocol
import SwiftUI
import UniformTypeIdentifiers

struct ProviderSheet: View {
  @ObservedObject var store: ChatStore
  @Environment(\.dismiss) private var dismiss
  @State private var providerRowID: String?
  @State private var name = ""
  @State private var baseURL = "https://api.openai.com/v1"
  @State private var modelID = ""
  @State private var apiKey = ""
  @State private var supportsImageInput = false
  @State private var contextWindow = ""
  @State private var error: String?
  @State private var saving = false
  @State private var readingBackup = false
  @State private var candidates: [ProviderBackupCandidate] = []
  @State private var candidateID: String?
  @State private var pendingCandidate: ProviderBackupCandidate?

  var body: some View {
    let selectedProvider = store.providers.first { $0.rowID == providerRowID }
    return VStack(alignment: .leading, spacing: 14) {
      Text("Model Providers").font(.title2.weight(.semibold))
      Text("Connect an OpenAI-compatible endpoint and choose the model for new chats.")
        .foregroundStyle(.secondary)
      HStack {
        Button("Preview Configuration Backup…", action: chooseBackup)
          .disabled(saving || readingBackup)
        if readingBackup { ProgressView().controlSize(.small) }
      }
      if !candidates.isEmpty {
        Picker("Backup Provider and Model", selection: $candidateID) {
          Text("Choose a model").tag(String?.none)
          ForEach(candidates) { candidate in
            Text("\(candidate.name) — \(candidate.modelId)").tag(Optional(candidate.id))
          }
        }
        if let candidate = candidates.first(where: { $0.id == candidateID }) {
          Text(verbatim: candidate.baseURL).font(.caption).textSelection(.enabled)
          Button("Use Selected Configuration") { applyCandidate(candidate) }.disabled(saving)
        }
        Text("API keys are not imported. Review the endpoint and enter a key if required before saving.")
          .font(.caption).foregroundStyle(.secondary)
      }
      Form {
        Picker("Provider and Model", selection: $providerRowID) {
          Text("Add a provider").tag(String?.none)
          ForEach(store.providers, id: \.rowID) { provider in
            Text("\(provider.name) — \(provider.modelId)").tag(Optional(provider.rowID))
          }
        }
        .onChange(of: providerRowID) { id in
          if let pendingCandidate {
            self.pendingCandidate = nil
            fill(pendingCandidate)
            return
          }
          let provider = store.providers.first { $0.rowID == id }
          name = provider?.name ?? ""
          baseURL = provider?.baseURL ?? "https://api.openai.com/v1"
          modelID = provider?.modelId ?? ""
          supportsImageInput = provider?.supportsImageInput ?? false
          contextWindow = provider?.contextWindow.map(String.init) ?? ""
          apiKey = ""
          error = nil
        }
        TextField("Display Name", text: $name)
        TextField("Base URL", text: $baseURL)
          .help("Use HTTPS for remote providers and the API base path, such as /v1.")
        TextField("Model ID", text: $modelID)
        Toggle("Model Supports Image Input", isOn: $supportsImageInput)
          .help("Enable only if this endpoint and model accept images. Existing chats may need to select the model again.")
        TextField("Model Context Window", text: $contextWindow, prompt: Text("Tokens"))
          .help("Use the context window supported by your model. Image input requires sufficient context; reselect the model in an existing chat after changing this setting.")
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

  private func chooseBackup() {
    let panel = NSOpenPanel()
    panel.title = NSLocalizedString("Choose a Closed, Unencrypted DeepChat Configuration Backup", comment: "")
    panel.canChooseDirectories = false
    panel.allowsMultipleSelection = false
    if let sqlite = UTType(filenameExtension: "db") { panel.allowedContentTypes = [sqlite] }
    guard panel.runModal() == .OK, let url = panel.url else { return }
    error = nil
    candidates = []
    candidateID = nil
    readingBackup = true
    Task {
      defer { readingBackup = false }
      do {
        candidates = try await Task.detached(priority: .userInitiated) {
          try ProviderBackup.read(from: url)
        }.value
        candidateID = candidates.first?.id
        if candidates.isEmpty {
          error = NSLocalizedString("No supported enabled models were found in this backup.", comment: "")
        }
      } catch {
        self.error = ChatStore.describe(error)
      }
    }
  }

  private func applyCandidate(_ candidate: ProviderBackupCandidate) {
    let endpoint = candidate.baseURL.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
    if store.providers.contains(where: {
      $0.modelId == candidate.modelId
        && $0.baseURL.trimmingCharacters(in: CharacterSet(charactersIn: "/")) == endpoint
    }) {
      error = NSLocalizedString("This endpoint and model are already configured. Select the existing provider to edit it.", comment: "")
      return
    }
    if providerRowID == nil {
      fill(candidate)
    } else {
      pendingCandidate = candidate
      providerRowID = nil
    }
  }

  private func fill(_ candidate: ProviderBackupCandidate) {
    name = candidate.name
    baseURL = candidate.baseURL
    modelID = candidate.modelId
    supportsImageInput = false
    contextWindow = ""
    apiKey = ""
    error = nil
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
    let windowText = contextWindow.trimmingCharacters(in: .whitespacesAndNewlines)
    let tokens = UInt64(windowText)
    guard windowText.isEmpty || (tokens ?? 0) > 0 else {
      error = NSLocalizedString("Enter the model context window as a positive whole number of tokens.", comment: "")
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
        id: previous?.id, name: label, baseURL: url, modelId: model,
        apiKey: apiKey.isEmpty ? nil : apiKey, supportsImageInput: supportsImageInput,
        contextWindow: tokens))
      apiKey = ""
      dismiss()
    } catch {
      apiKey = ""
      self.error = ChatStore.describe(error)
    }
  }
}
