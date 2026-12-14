import AppKit
import DeepChatDesign
import Foundation
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Prompt Library Store (Electron PromptSetting.vue Parity)

struct SystemPromptPreset: Identifiable, Codable, Equatable, Sendable {
  var id: String
  var name: String
  var content: String
  var isBuiltIn: Bool
}

struct CustomPromptTemplate: Identifiable, Codable, Equatable, Sendable {
  var id: String
  var name: String
  var description: String
  var content: String
  var enabled: Bool
  var updatedAt: Double

  init(
    id: String = "prompt-\(UUID().uuidString.lowercased().prefix(8))",
    name: String = "",
    description: String = "",
    content: String = "",
    enabled: Bool = true,
    updatedAt: Double = Date().timeIntervalSince1970
  ) {
    self.id = id
    self.name = name
    self.description = description
    self.content = content
    self.enabled = enabled
    self.updatedAt = updatedAt
  }

  /// Extracts unique `{{param}}` placeholder names in order of appearance.
  var extractedParameters: [String] {
    guard let regex = try? NSRegularExpression(pattern: #"\{\{\s*([A-Za-z0-9_.-]+)\s*\}\}"#) else {
      return []
    }
    let range = NSRange(content.startIndex..<content.endIndex, in: content)
    var seen = Set<String>()
    var result: [String] = []
    for match in regex.matches(in: content, range: range) {
      if let r = Range(match.range(at: 1), in: content) {
        let name = String(content[r])
        if seen.insert(name).inserted { result.append(name) }
      }
    }
    return result
  }
}

struct PersistedPromptLibrary: Codable, Equatable {
  var version: Int = 1
  var defaultSystemPromptID: String = "default"
  var systemPrompts: [SystemPromptPreset]
  var customPrompts: [CustomPromptTemplate]
}

@MainActor
final class PromptLibraryStore: ObservableObject {
  static let shared = PromptLibraryStore()

  static let defaultSystemContent = """
    You are DeepChat, a concise, accurate, and thoughtful AI assistant.
    Answer directly, verify facts carefully, and use clear Markdown formatting when helpful.
    """

  @Published private(set) var defaultSystemPromptID: String = "default"
  @Published private(set) var systemPrompts: [SystemPromptPreset] = []
  @Published private(set) var customPrompts: [CustomPromptTemplate] = []
  @Published var statusMessage: String? = nil

  private var loaded = false
  private let customStorageURL: URL?

  init(storageURL: URL? = nil) {
    self.customStorageURL = storageURL
    loadIfNeeded()
  }

  private func fileURL() -> URL? {
    if let customStorageURL { return customStorageURL }
    return try? LocalHost.profileURL().appendingPathComponent("prompts.json", isDirectory: false)
  }

  func loadIfNeeded() {
    guard !loaded else { return }
    loaded = true
    if let url = fileURL(),
      let data = try? Data(contentsOf: url),
      let decoded = try? JSONDecoder().decode(PersistedPromptLibrary.self, from: data)
    {
      defaultSystemPromptID = decoded.defaultSystemPromptID
      systemPrompts = decoded.systemPrompts
      customPrompts = decoded.customPrompts
      ensureBuiltInSystemPrompt()
      return
    }
    systemPrompts = [
      SystemPromptPreset(
        id: "default",
        name: "Default",
        content: Self.defaultSystemContent,
        isBuiltIn: true
      ),
    ]
    customPrompts = []
    defaultSystemPromptID = "default"
    persist()
  }

  private func ensureBuiltInSystemPrompt() {
    if !systemPrompts.contains(where: { $0.id == "default" }) {
      systemPrompts.insert(
        SystemPromptPreset(id: "default", name: "Default", content: Self.defaultSystemContent, isBuiltIn: true),
        at: 0
      )
    }
  }

  private func persist() {
    guard let url = fileURL() else { return }
    let payload = PersistedPromptLibrary(
      defaultSystemPromptID: defaultSystemPromptID,
      systemPrompts: systemPrompts,
      customPrompts: customPrompts
    )
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    guard let data = try? encoder.encode(payload) else { return }
    try? data.write(to: url, options: [.atomic])
  }

  var enabledCustomPrompts: [CustomPromptTemplate] {
    customPrompts.filter(\.enabled)
  }

  var activeSystemPrompt: SystemPromptPreset? {
    guard defaultSystemPromptID != "empty" else { return nil }
    return systemPrompts.first { $0.id == defaultSystemPromptID }
  }

  func selectDefaultSystemPrompt(id: String) {
    guard id == "empty" || systemPrompts.contains(where: { $0.id == id }) else { return }
    defaultSystemPromptID = id
    persist()
  }

  func saveSystemPrompt(_ preset: SystemPromptPreset) {
    var clean = preset
    clean.name = preset.name.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !clean.name.isEmpty else { return }
    if let idx = systemPrompts.firstIndex(where: { $0.id == clean.id }) {
      systemPrompts[idx] = clean
    } else {
      systemPrompts.append(clean)
      defaultSystemPromptID = clean.id
    }
    persist()
  }

  func updateSystemPromptContent(id: String, content: String) {
    guard let idx = systemPrompts.firstIndex(where: { $0.id == id }) else { return }
    systemPrompts[idx].content = content
    persist()
  }

  func resetDefaultSystemPrompt() {
    updateSystemPromptContent(id: "default", content: Self.defaultSystemContent)
  }

  func deleteSystemPrompt(id: String) {
    guard id != "default" else { return }
    systemPrompts.removeAll { $0.id == id }
    if defaultSystemPromptID == id { defaultSystemPromptID = "default" }
    persist()
  }

  func saveCustomPrompt(_ template: CustomPromptTemplate) {
    var clean = template
    clean.name = template.name.trimmingCharacters(in: .whitespacesAndNewlines)
    clean.description = template.description.trimmingCharacters(in: .whitespacesAndNewlines)
    clean.updatedAt = Date().timeIntervalSince1970
    guard !clean.name.isEmpty, !clean.content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
    if let idx = customPrompts.firstIndex(where: { $0.id == clean.id }) {
      customPrompts[idx] = clean
    } else {
      customPrompts.insert(clean, at: 0)
    }
    persist()
  }

  func setCustomPromptEnabled(id: String, enabled: Bool) {
    guard let idx = customPrompts.firstIndex(where: { $0.id == id }) else { return }
    customPrompts[idx].enabled = enabled
    customPrompts[idx].updatedAt = Date().timeIntervalSince1970
    persist()
  }

  func deleteCustomPrompt(id: String) {
    customPrompts.removeAll { $0.id == id }
    persist()
  }

  func exportCustomPromptsData() throws -> Data {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try encoder.encode(customPrompts)
  }

  @discardableResult
  func importCustomPrompts(from data: Data) throws -> Int {
    let imported: [CustomPromptTemplate]
    if let array = try? JSONDecoder().decode([CustomPromptTemplate].self, from: data) {
      imported = array
    } else if let wrapped = try? JSONDecoder().decode(PersistedPromptLibrary.self, from: data) {
      imported = wrapped.customPrompts
    } else {
      throw NSError(domain: "PromptImport", code: 1, userInfo: [
        NSLocalizedDescriptionKey: AppPreferences.localized(
          "Unsupported prompt JSON format.",
          zh: "无法识别的提示词 JSON 格式。"
        ),
      ])
    }
    var added = 0
    for item in imported {
      let cleanName = item.name.trimmingCharacters(in: .whitespacesAndNewlines)
      let cleanContent = item.content.trimmingCharacters(in: .whitespacesAndNewlines)
      guard !cleanName.isEmpty, !cleanContent.isEmpty else { continue }
      if let idx = customPrompts.firstIndex(where: { $0.id == item.id }) {
        customPrompts[idx] = item
      } else {
        customPrompts.append(item)
      }
      added += 1
    }
    persist()
    return added
  }
}

// MARK: - Prompt Settings Pane

struct PromptSettingsPane: View {
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var promptStore = PromptLibraryStore.shared

  @State private var systemPromptDraft = ""
  @State private var showsNewSystemPromptSheet = false
  @State private var newSystemName = ""
  @State private var newSystemContent = ""

  @State private var editingTemplate: CustomPromptTemplate?
  @State private var isCreatingTemplate = false
  @State private var expandedTemplateIDs: Set<String> = []
  @State private var deletingTemplate: CustomPromptTemplate?
  @State private var feedbackBanner: String?
  @State private var feedbackIsError = false

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        HStack(alignment: .top) {
          SettingsPageHeader(
            title: prefs.text("Prompts", zh: "提示词管理"),
            subtitle: prefs.text(
              "Configure your default system prompt presets and reusable custom prompt templates (usable via / in chat).",
              zh: "管理默认系统提示词预设与自定义提示词模板，启用的模板可在聊天输入框中输入 / 快速调用。"
            )
          )
          Spacer()
          HStack(spacing: 8) {
            DCOutlineButton(title: prefs.text("Export", zh: "导出"), icon: "square.and.arrow.up", disabled: promptStore.customPrompts.isEmpty) {
              exportPrompts()
            }
            DCOutlineButton(title: prefs.text("Import", zh: "导入"), icon: "square.and.arrow.down") {
              importPrompts()
            }
          }
        }

        if let feedbackBanner {
          HStack(spacing: 8) {
            Image(systemName: feedbackIsError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
              .foregroundStyle(feedbackIsError ? ChatPalette.danger : ChatPalette.success)
            Text(verbatim: feedbackBanner)
              .font(.system(size: 12))
              .foregroundStyle(feedbackIsError ? ChatPalette.danger : ChatPalette.text)
            Spacer()
            Button { self.feedbackBanner = nil } label: {
              Image(systemName: "xmark").font(.system(size: 10))
            }
            .buttonStyle(.plain)
          }
          .padding(.horizontal, 12)
          .padding(.vertical, 8)
          .background(
            (feedbackIsError ? ChatPalette.danger : ChatPalette.success).opacity(0.08),
            in: RoundedRectangle(cornerRadius: 8, style: .continuous)
          )
        }

        systemPromptSection
        customPromptsSection
      }
      .padding(24)
    }
    .onAppear { syncSystemPromptDraft() }
    .onChange(of: promptStore.defaultSystemPromptID) { _ in syncSystemPromptDraft() }
    .sheet(isPresented: $showsNewSystemPromptSheet) {
      newSystemPromptSheet
    }
    .sheet(item: $editingTemplate) { template in
      CustomPromptEditorSheet(
        initial: template,
        isCreating: isCreatingTemplate,
        prefs: prefs
      ) { saved in
        promptStore.saveCustomPrompt(saved)
        editingTemplate = nil
      }
    }
    .confirmationDialog(
      prefs.text("Delete Prompt Template?", zh: "删除此提示词模板？"),
      isPresented: Binding(get: { deletingTemplate != nil }, set: { if !$0 { deletingTemplate = nil } }),
      presenting: deletingTemplate
    ) { item in
      Button(prefs.text("Delete", zh: "删除"), role: .destructive) {
        promptStore.deleteCustomPrompt(id: item.id)
      }
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
    } message: { item in
      Text(verbatim: item.name)
    }
  }

  private var systemPromptSection: some View {
    DCSectionCard(prefs.text("Default System Prompt", zh: "默认系统提示词")) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: prefs.text("Active Preset", zh: "当前预设"))
              .font(.system(size: 13, weight: .medium))
            Text(verbatim: prefs.text("Used as the baseline system instruction preset.", zh: "作为默认系统提示词预设保存与复用。"))
              .font(.caption)
              .foregroundStyle(ChatPalette.secondaryText)
          }
          Spacer()
          Picker("", selection: Binding(
            get: { promptStore.defaultSystemPromptID },
            set: { promptStore.selectDefaultSystemPrompt(id: $0) }
          )) {
            Text(verbatim: prefs.text("Empty (None)", zh: "空（无默认提示词）")).tag("empty")
            ForEach(promptStore.systemPrompts) { preset in
              Text(verbatim: preset.id == "default" ? prefs.text("Default", zh: "默认提示词") : preset.name)
                .tag(preset.id)
            }
          }
          .labelsHidden()
          .frame(width: 190)

          DCOutlineButton(title: prefs.text("Add Preset", zh: "新增预设"), icon: "plus") {
            newSystemName = ""
            newSystemContent = ""
            showsNewSystemPromptSheet = true
          }
        }

        if promptStore.defaultSystemPromptID == "empty" {
          Text(verbatim: prefs.text("No baseline system prompt is active.", zh: "当前未设置默认系统提示词。"))
            .font(.system(size: 12))
            .foregroundStyle(ChatPalette.secondaryText)
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(ChatPalette.mutedSurface.opacity(0.5), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        } else if let active = promptStore.activeSystemPrompt {
          TextEditor(text: $systemPromptDraft)
            .font(.system(size: 12.5, design: .monospaced))
            .frame(minHeight: 130)
            .padding(6)
            .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay {
              RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
            }

          HStack(spacing: 8) {
            if active.id == "default" {
              DCOutlineButton(title: prefs.text("Reset to Default", zh: "恢复默认"), icon: "arrow.counterclockwise") {
                promptStore.resetDefaultSystemPrompt()
                syncSystemPromptDraft()
              }
            } else {
              Button(role: .destructive) {
                promptStore.deleteSystemPrompt(id: active.id)
              } label: {
                Label(prefs.text("Delete Preset", zh: "删除预设"), systemImage: "trash")
                  .font(.system(size: 12))
              }
              .buttonStyle(.bordered)
              .controlSize(.small)
            }
            Spacer()
            DCPrimaryButton(
              title: prefs.text("Save Prompt", zh: "保存提示词"),
              icon: "checkmark",
              disabled: systemPromptDraft == active.content
            ) {
              promptStore.updateSystemPromptContent(id: active.id, content: systemPromptDraft)
              feedbackIsError = false
              feedbackBanner = prefs.text("System prompt saved.", zh: "系统提示词已保存。")
            }
          }
        }
      }
    }
  }

  private var customPromptsSection: some View {
    DCSectionCard {
      VStack(alignment: .leading, spacing: 14) {
        HStack {
          HStack(spacing: 8) {
            Image(systemName: "text.book.closed")
              .font(.system(size: 14, weight: .semibold))
              .foregroundStyle(Color.accentColor)
            Text(verbatim: prefs.text("Custom Prompt Templates (\(promptStore.customPrompts.count))", zh: "自定义提示词模板（\(promptStore.customPrompts.count)）"))
              .font(.system(size: 14, weight: .semibold))
          }
          Spacer()
          DCPrimaryButton(title: prefs.text("New Prompt", zh: "新建模板"), icon: "plus") {
            isCreatingTemplate = true
            editingTemplate = CustomPromptTemplate()
          }
        }

        if promptStore.customPrompts.isEmpty {
          VStack(spacing: 8) {
            Image(systemName: "doc.text")
              .font(.system(size: 24, weight: .light))
              .foregroundStyle(ChatPalette.tertiaryText)
            Text(verbatim: prefs.text("No custom prompt templates yet.", zh: "还没有自定义提示词模板。"))
              .font(.system(size: 13.5, weight: .medium))
            Text(verbatim: prefs.text(
              "Create reusable templates with optional {{variables}} and insert them in chat with /.",
              zh: "创建支持 {{变量}} 占位符的常用提示词模板，在输入框中输入 / 即可一键插入。"
            ))
            .font(.caption)
            .foregroundStyle(ChatPalette.secondaryText)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 20)
        } else {
          LazyVGrid(columns: [GridItem(.adaptive(minimum: 260), spacing: 12)], spacing: 12) {
            ForEach(promptStore.customPrompts) { item in
              templateCard(item)
            }
          }
        }
      }
    }
  }

  private func templateCard(_ item: CustomPromptTemplate) -> some View {
    let expanded = expandedTemplateIDs.contains(item.id)
    let params = item.extractedParameters
    return VStack(alignment: .leading, spacing: 10) {
      HStack(alignment: .top, spacing: 8) {
        VStack(alignment: .leading, spacing: 3) {
          Text(verbatim: item.name)
            .font(.system(size: 13.5, weight: .semibold))
            .lineLimit(1)
          HStack(spacing: 6) {
            Button {
              promptStore.setCustomPromptEnabled(id: item.id, enabled: !item.enabled)
            } label: {
              DCCapsuleBadge(
                text: item.enabled ? prefs.text("Active", zh: "已启用") : prefs.text("Disabled", zh: "已停用"),
                tint: item.enabled ? ChatPalette.success : ChatPalette.tertiaryText,
                bg: (item.enabled ? ChatPalette.success : ChatPalette.tertiaryText).opacity(0.12)
              )
            }
            .buttonStyle(.plain)
            if !params.isEmpty {
              DCCapsuleBadge(
                text: prefs.text("\(params.count) vars", zh: "\(params.count) 个变量"),
                tint: Color.accentColor,
                bg: ChatPalette.accentSoft
              )
            }
          }
        }
        Spacer()
        HStack(spacing: 4) {
          Button {
            isCreatingTemplate = false
            editingTemplate = item
          } label: {
            Image(systemName: "pencil")
              .font(.system(size: 11.5))
              .frame(width: 24, height: 24)
          }
          .buttonStyle(.borderless)
          .help(prefs.text("Edit", zh: "编辑"))

          Button(role: .destructive) {
            deletingTemplate = item
          } label: {
            Image(systemName: "trash")
              .font(.system(size: 11.5))
              .frame(width: 24, height: 24)
          }
          .buttonStyle(.borderless)
          .help(prefs.text("Delete", zh: "删除"))
        }
      }

      if !item.description.isEmpty {
        Text(verbatim: item.description)
          .font(.system(size: 11.5))
          .foregroundStyle(ChatPalette.secondaryText)
          .lineLimit(2)
      }

      Text(verbatim: item.content)
        .font(.system(size: 11.5, design: .monospaced))
        .foregroundStyle(ChatPalette.secondaryText)
        .lineLimit(expanded ? nil : 3)
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 7, style: .continuous))

      HStack {
        Text(verbatim: "\(item.content.count) \(prefs.text("chars", zh: "字"))")
          .font(.system(size: 10.5).monospacedDigit())
          .foregroundStyle(ChatPalette.tertiaryText)
        Spacer()
        if item.content.count > 100 {
          Button(expanded ? prefs.text("Show Less", zh: "收起") : prefs.text("Show More", zh: "展开")) {
            if expanded { expandedTemplateIDs.remove(item.id) } else { expandedTemplateIDs.insert(item.id) }
          }
          .font(.system(size: 11, weight: .medium))
          .buttonStyle(.plain)
          .foregroundStyle(Color.accentColor)
        }
      }
    }
    .padding(12)
    .background(ChatPalette.mutedSurface.opacity(0.55), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    .overlay {
      RoundedRectangle(cornerRadius: 10, style: .continuous)
        .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
    }
  }

  private var newSystemPromptSheet: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        Text(verbatim: prefs.text("Add System Prompt Preset", zh: "新增系统提示词预设"))
          .font(.system(size: 16, weight: .semibold))
        Spacer()
        Button(prefs.text("Cancel", zh: "取消")) { showsNewSystemPromptSheet = false }
          .keyboardShortcut(.cancelAction)
      }
      DCField(
        label: prefs.text("Preset Name", zh: "预设名称"),
        placeholder: prefs.text("e.g. Concise Engineer", zh: "例如：极简代码助手"),
        text: $newSystemName
      )
      VStack(alignment: .leading, spacing: 5) {
        Text(verbatim: prefs.text("System Prompt Content", zh: "提示词内容"))
          .font(.system(size: 12, weight: .medium))
        TextEditor(text: $newSystemContent)
          .font(.system(size: 12.5, design: .monospaced))
          .frame(height: 160)
          .padding(6)
          .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          }
      }
      HStack {
        Spacer()
        DCPrimaryButton(
          title: prefs.text("Add Preset", zh: "创建预设"),
          icon: "checkmark",
          disabled: newSystemName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ) {
          let preset = SystemPromptPreset(
            id: "sys-\(UUID().uuidString.lowercased().prefix(8))",
            name: newSystemName,
            content: newSystemContent,
            isBuiltIn: false
          )
          promptStore.saveSystemPrompt(preset)
          showsNewSystemPromptSheet = false
        }
      }
    }
    .padding(20)
    .frame(width: 520)
  }

  private func syncSystemPromptDraft() {
    systemPromptDraft = promptStore.activeSystemPrompt?.content ?? ""
  }

  private func exportPrompts() {
    let panel = NSSavePanel()
    panel.title = prefs.text("Export Custom Prompts", zh: "导出自定义提示词")
    panel.allowedContentTypes = [.json]
    panel.nameFieldStringValue = "deepchat-prompts.json"
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do {
      let data = try promptStore.exportCustomPromptsData()
      try data.write(to: url, options: [.atomic])
      feedbackIsError = false
      feedbackBanner = prefs.text("Exported \(promptStore.customPrompts.count) prompts.", zh: "已导出 \(promptStore.customPrompts.count) 条提示词模板。")
    } catch {
      feedbackIsError = true
      feedbackBanner = error.localizedDescription
    }
  }

  private func importPrompts() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Import Custom Prompts JSON", zh: "导入提示词 JSON")
    panel.allowedContentTypes = [.json]
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do {
      let data = try Data(contentsOf: url)
      let count = try promptStore.importCustomPrompts(from: data)
      feedbackIsError = false
      feedbackBanner = prefs.text("Imported \(count) prompts.", zh: "已导入 \(count) 条提示词模板。")
    } catch {
      feedbackIsError = true
      feedbackBanner = error.localizedDescription
    }
  }
}

private struct CustomPromptEditorSheet: View {
  @State var draft: CustomPromptTemplate
  let isCreating: Bool
  @ObservedObject var prefs: AppPreferences
  let onSave: (CustomPromptTemplate) -> Void
  @Environment(\.dismiss) private var dismiss

  init(initial: CustomPromptTemplate, isCreating: Bool, prefs: AppPreferences, onSave: @escaping (CustomPromptTemplate) -> Void) {
    self._draft = State(initialValue: initial)
    self.isCreating = isCreating
    self.prefs = prefs
    self.onSave = onSave
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        Text(verbatim: isCreating
          ? prefs.text("New Prompt Template", zh: "新建提示词模板")
          : prefs.text("Edit Prompt Template", zh: "编辑提示词模板"))
          .font(.system(size: 16, weight: .semibold))
        Spacer()
        Button(prefs.text("Cancel", zh: "取消")) { dismiss() }
          .keyboardShortcut(.cancelAction)
      }

      DCField(
        label: prefs.text("Name", zh: "模板名称"),
        placeholder: prefs.text("e.g. Code Review Checklist", zh: "例如：代码审查清单"),
        text: $draft.name
      )

      DCField(
        label: prefs.text("Description", zh: "简要说明"),
        placeholder: prefs.text("Optional short description shown in slash suggestions", zh: "可选描述，将在 / 提示列表中显示"),
        text: $draft.description
      )

      VStack(alignment: .leading, spacing: 5) {
        HStack {
          Text(verbatim: prefs.text("Prompt Content", zh: "模板内容"))
            .font(.system(size: 12, weight: .medium))
          Spacer()
          let vars = draft.extractedParameters
          if !vars.isEmpty {
            Text(verbatim: prefs.text("Variables: ", zh: "检测到变量：") + vars.map { "{{\($0)}}" }.joined(separator: ", "))
              .font(.system(size: 11, design: .monospaced))
              .foregroundStyle(Color.accentColor)
          }
        }
        TextEditor(text: $draft.content)
          .font(.system(size: 12.5, design: .monospaced))
          .frame(height: 170)
          .padding(6)
          .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          }
      }

      HStack {
        Toggle(prefs.text("Enabled in / slash menu", zh: "在 / 快捷命令菜单中启用"), isOn: $draft.enabled)
          .font(.system(size: 12.5))
        Spacer()
        DCPrimaryButton(
          title: prefs.text("Save Template", zh: "保存模板"),
          icon: "checkmark",
          disabled: draft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || draft.content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        ) {
          onSave(draft)
        }
      }
    }
    .padding(20)
    .frame(width: 560)
  }
}
