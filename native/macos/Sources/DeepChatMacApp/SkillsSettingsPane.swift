import AppKit
import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI
import UniformTypeIdentifiers

/// Two-level master-detail Skills Library Settings pane matching Electron's control-center layout.
struct SkillsSettingsPane: View {
  @ObservedObject var prefs: AppPreferences
  @ObservedObject private var library = SkillLibraryStore.shared

  private enum Selection: Equatable {
    case skill(String)
    case newSkill
  }

  @State private var selection: Selection?
  @State private var searchQuery = ""
  @State private var titleInput = ""
  @State private var contentInput = ""
  @State private var previewMode = false
  @State private var error: String?
  @State private var banner: String?
  @State private var deletingSkill: SkillLibraryStore.SkillItem?

  private var filteredSkills: [SkillLibraryStore.SkillItem] {
    let q = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !q.isEmpty else { return library.skills }
    return library.skills.filter {
      $0.title.localizedStandardContains(q) || $0.id.localizedStandardContains(q)
        || $0.summary.localizedStandardContains(q)
    }
  }

  private var selectedSkill: SkillLibraryStore.SkillItem? {
    guard case .skill(let id) = selection else { return nil }
    return library.skills.first { $0.id == id }
  }

  private var currentBytes: Int { contentInput.utf8.count }
  private var isOverLimit: Bool { currentBytes > ChatSkillAttachment.maximumBytes }

  var body: some View {
    HStack(spacing: 0) {
      masterColumn
        .frame(width: 262)
        .background(ChatPalette.canvas)

      Divider().opacity(0.65)

      detailColumn
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChatPalette.canvas)
    }
    .onAppear {
      library.reload()
      if selection == nil, let first = library.skills.first {
        openSkill(first)
      }
    }
    .alert(
      prefs.text("Delete Skill?", zh: "删除此技能？"),
      isPresented: Binding(get: { deletingSkill != nil }, set: { if !$0 { deletingSkill = nil } }),
      presenting: deletingSkill
    ) { item in
      Button(prefs.text("Cancel", zh: "取消"), role: .cancel) {}
      Button(prefs.text("Delete", zh: "删除"), role: .destructive) {
        try? library.delete(id: item.id)
        selection = library.skills.first.map { .skill($0.id) }
        if let first = library.skills.first { openSkill(first) }
      }
    } message: { item in
      Text(verbatim: prefs.text("Remove skill “\(item.title)” from your library?", zh: "确认从技能库移除「\(item.title)」？"))
    }
  }

  private var masterColumn: some View {
    VStack(alignment: .leading, spacing: 0) {
      VStack(alignment: .leading, spacing: 10) {
        VStack(alignment: .leading, spacing: 2) {
          Text(verbatim: prefs.text("Skills Library", zh: "技能库"))
            .font(.system(size: 16, weight: .semibold))
            .foregroundStyle(ChatPalette.text)
          Text(verbatim: prefs.text("Reusable Markdown prompts for /skill.", zh: "管理可复用的 /skill 提示词技能。"))
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.secondaryText)
        }
        DCSearchField(placeholder: prefs.text("Search skills…", zh: "搜索技能…"), text: $searchQuery)
      }
      .padding(14)

      Divider().opacity(0.5)

      ScrollView {
        LazyVStack(alignment: .leading, spacing: 14) {
          if !filteredSkills.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
              Text(verbatim: prefs.text("Installed (\(filteredSkills.count))", zh: "已安装 (\(filteredSkills.count))"))
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(ChatPalette.tertiaryText)
                .padding(.horizontal, 8)
              ForEach(filteredSkills) { item in
                let selected = selection == .skill(item.id)
                Button {
                  openSkill(item)
                } label: {
                  HStack(spacing: 9) {
                    ZStack {
                      RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .fill(ChatPalette.mutedSurface)
                      Image(systemName: "wand.and.stars")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(selected ? Color.accentColor : ChatPalette.secondaryText)
                    }
                    .frame(width: 24, height: 24)
                    VStack(alignment: .leading, spacing: 1) {
                      Text(verbatim: item.title)
                        .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
                        .foregroundStyle(ChatPalette.text)
                        .lineLimit(1)
                      Text("/\(item.id)")
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(ChatPalette.tertiaryText)
                        .lineLimit(1)
                    }
                    Spacer()
                  }
                  .padding(.horizontal, 8)
                  .padding(.vertical, 6.5)
                  .background(selected ? ChatPalette.selection : .clear, in: RoundedRectangle(cornerRadius: 7.5, style: .continuous))
                  .contentShape(RoundedRectangle(cornerRadius: 7.5, style: .continuous))
                }
                .buttonStyle(.plain)
              }
            }
          }

          VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: prefs.text("Starter Templates", zh: "推荐技能模板"))
              .font(.system(size: 11, weight: .semibold))
              .foregroundStyle(ChatPalette.tertiaryText)
              .padding(.horizontal, 8)
            ForEach(SkillLibraryStore.starterTemplates, id: \.title) { tpl in
              let slug = SkillLibraryStore.sanitizeSlug(tpl.title)
              let installed = library.skills.contains { $0.id == slug }
              Button {
                installTemplate(id: slug, title: tpl.title, content: tpl.content)
              } label: {
                HStack(spacing: 8) {
                  Image(systemName: installed ? "checkmark.circle.fill" : "plus.circle")
                    .font(.system(size: 12))
                    .foregroundStyle(installed ? ChatPalette.success : ChatPalette.secondaryText)
                  Text(verbatim: tpl.title)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChatPalette.text)
                    .lineLimit(1)
                  Spacer()
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
                .contentShape(Rectangle())
              }
              .buttonStyle(.plain)
              .disabled(installed)
              .opacity(installed ? 0.6 : 1)
            }
          }
        }
        .padding(10)
      }

      Divider().opacity(0.6)

      VStack(spacing: 6) {
        Button {
          beginNewSkill()
        } label: {
          HStack(spacing: 6) {
            Image(systemName: "plus").font(.system(size: 11.5, weight: .semibold))
            Text(verbatim: prefs.text("New Skill", zh: "新建技能"))
              .font(.system(size: 12.5, weight: .medium))
            Spacer()
          }
          .foregroundStyle(selection == .newSkill ? ChatPalette.text : ChatPalette.secondaryText)
          .padding(.horizontal, 10)
          .frame(height: 32)
          .background(
            selection == .newSkill ? ChatPalette.selection : ChatPalette.mutedSurface.opacity(0.7),
            in: RoundedRectangle(cornerRadius: 8, style: .continuous)
          )
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          }
        }
        .buttonStyle(.plain)

        Button(action: importFromDisk) {
          HStack(spacing: 6) {
            Image(systemName: "square.and.arrow.down").font(.system(size: 11))
            Text(verbatim: prefs.text("Import Markdown (.md)…", zh: "导入本地 .md 文件…"))
              .font(.system(size: 11.5, weight: .medium))
            Spacer()
          }
          .foregroundStyle(ChatPalette.secondaryText)
          .padding(.horizontal, 10)
          .frame(height: 28)
        }
        .buttonStyle(.plain)
      }
      .padding(10)
    }
  }

  @ViewBuilder private var detailColumn: some View {
    if selection != nil {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          DCSectionCard {
            HStack(spacing: 12) {
              VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: selectedSkill?.title ?? prefs.text("New Skill", zh: "新建技能"))
                  .font(.system(size: 16, weight: .semibold))
                  .foregroundStyle(ChatPalette.text)
                Text(verbatim: prefs.text("Type / or /skill in any chat composer to attach this skill in one click.", zh: "在任意对话输入框中键入 / 或 /skill 即可一键附加此技能。"))
                  .font(.system(size: 11.5))
                  .foregroundStyle(ChatPalette.secondaryText)
              }
              Spacer()
              if let item = selectedSkill {
                DCOutlineButton(title: prefs.text("Delete", zh: "删除"), icon: "trash", destructive: true) {
                  deletingSkill = item
                }
              }
            }
          }

          DCSectionCard(prefs.text("Skill Definition", zh: "技能内容")) {
            Picker("", selection: $previewMode) {
              Text(verbatim: prefs.text("Edit", zh: "编辑")).tag(false)
              Text(verbatim: prefs.text("Preview", zh: "预览")).tag(true)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 132)
          } content: {
            VStack(alignment: .leading, spacing: 12) {
              DCField(
                label: prefs.text("Title", zh: "技能名称"),
                placeholder: prefs.text("e.g. Strict Code Reviewer", zh: "例如：代码审查专家"),
                text: $titleInput
              )

              VStack(alignment: .leading, spacing: 6) {
                HStack {
                  Text(verbatim: prefs.text("Markdown Instructions", zh: "Markdown 提示词指令"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChatPalette.text)
                  Spacer()
                  Text("\(currentBytes) / \(ChatSkillAttachment.maximumBytes) B")
                    .font(.system(size: 11).monospacedDigit())
                    .foregroundStyle(isOverLimit ? ChatPalette.danger : ChatPalette.tertiaryText)
                }

                if previewMode {
                  ScrollView {
                    AssistantMarkdown(source: contentInput)
                      .frame(maxWidth: .infinity, alignment: .leading)
                      .padding(12)
                  }
                  .frame(minHeight: 240)
                  .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                  .overlay {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                      .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
                  }
                } else {
                  TextEditor(text: $contentInput)
                    .font(.system(size: 12.5, design: .monospaced))
                    .frame(minHeight: 240)
                    .padding(6)
                    .background(ChatPalette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .overlay {
                      RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(
                          isOverLimit ? ChatPalette.danger.opacity(0.6) : ChatPalette.subtleBorder,
                          lineWidth: 1
                        )
                    }
                }
              }

              if let error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                  .font(.caption)
                  .foregroundStyle(ChatPalette.danger)
              }
              if let banner {
                Label(banner, systemImage: "checkmark.circle.fill")
                  .font(.caption)
                  .foregroundStyle(ChatPalette.success)
              }

              HStack {
                Spacer()
                DCPrimaryButton(
                  title: prefs.text("Save Skill", zh: "保存技能"),
                  icon: "checkmark",
                  disabled: titleInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || contentInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || isOverLimit
                ) {
                  saveCurrentSkill()
                }
              }
            }
          }
        }
        .padding(20)
      }
    } else {
      VStack(spacing: 10) {
        Image(systemName: "wand.and.stars")
          .font(.system(size: 26, weight: .light))
          .foregroundStyle(ChatPalette.tertiaryText)
        Text(verbatim: prefs.text("Select or Create a Skill", zh: "选择或新建技能"))
          .font(.system(size: 14, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        Text(verbatim: prefs.text("Pick a starter template on the left or create your own reusable Markdown prompt.", zh: "点击左侧推荐模板快速安装，或新建自定义 Markdown 技能。"))
          .font(.caption)
          .foregroundStyle(ChatPalette.secondaryText)
          .multilineTextAlignment(.center)
          .frame(maxWidth: 300)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
  }

  private func openSkill(_ item: SkillLibraryStore.SkillItem) {
    selection = .skill(item.id)
    titleInput = item.title
    contentInput = item.content
    previewMode = false
    error = nil
    banner = nil
  }

  private func beginNewSkill() {
    selection = .newSkill
    titleInput = ""
    contentInput = "# Skill Title\n\nDescribe the step-by-step instructions and output style.\n"
    previewMode = false
    error = nil
    banner = nil
  }

  private func installTemplate(id: String, title: String, content: String) {
    do {
      try library.save(id: id, title: title, content: content)
      if let saved = library.skills.first(where: { $0.id == id }) {
        openSkill(saved)
        banner = prefs.text("Template installed.", zh: "已安装技能模板。")
      }
    } catch {
      self.error = error.localizedDescription
    }
  }

  private func saveCurrentSkill() {
    error = nil
    banner = nil
    do {
      let existingID = selectedSkill?.id
      try library.save(id: existingID, title: titleInput, content: contentInput)
      let slug = existingID ?? SkillLibraryStore.sanitizeSlug(titleInput)
      if let saved = library.skills.first(where: { $0.id == slug }) {
        selection = .skill(saved.id)
      }
      banner = prefs.text("Skill saved.", zh: "技能已保存。")
    } catch {
      self.error = error.localizedDescription
    }
  }

  private func importFromDisk() {
    let panel = NSOpenPanel()
    panel.title = prefs.text("Import Skill Markdown", zh: "导入技能 Markdown 文件")
    panel.allowedContentTypes = [.plainText] + (UTType(filenameExtension: "md").map { [$0] } ?? [])
    panel.canChooseFiles = true
    panel.canChooseDirectories = false
    panel.resolvesAliases = false
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do {
      try library.importFromDisk(url)
      if let newest = library.skills.first(where: { $0.id == SkillLibraryStore.sanitizeSlug(url.deletingPathExtension().lastPathComponent) }) {
        openSkill(newest)
      }
      banner = prefs.text("Skill imported.", zh: "技能已导入。")
    } catch {
      self.error = error.localizedDescription
    }
  }
}
