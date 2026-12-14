import AppKit
import DeepChatDesign
import SwiftUI

/// Shows only the snapshot selected for this draft; supports both inline popover and macOS native Quick Look.
struct AttachmentDraftRow: View {
  let attachment: ChatAttachmentDraft
  let supportsImages: Bool
  let busy: Bool
  let remove: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @State private var showsPreview = false

  var body: some View {
    let image = attachment.image.flatMap { NSImage(data: $0.data) }
    let fallback = attachment.image == nil
      ? prefs.text("Text file attached", zh: "已附加文本文件")
      : prefs.text("Image attached", zh: "已附加图片")
    let name = attachment.name.flatMap { $0.isEmpty ? nil : $0 } ?? fallback

    VStack(alignment: .leading, spacing: 5) {
      HStack(spacing: 8) {
        Button {
          showsPreview = true
        } label: {
          HStack(spacing: 8) {
            if let image {
              Image(nsImage: image)
                .resizable()
                .scaledToFill()
                .frame(width: 30, height: 30)
                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                .overlay {
                  RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .strokeBorder(ChatPalette.subtleBorder, lineWidth: 0.75)
                }
                .accessibilityHidden(true)
            } else {
              ZStack {
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                  .fill(attachment.skill != nil ? ChatPalette.accentSoft : ChatPalette.hoverFill)
                Image(systemName: attachment.skill != nil ? "sparkles" : "doc.text")
                  .font(.system(size: 12.5, weight: .semibold))
                  .foregroundStyle(attachment.skill != nil ? Color.accentColor : ChatPalette.secondaryText)
              }
              .frame(width: 28, height: 28)
              .accessibilityHidden(true)
            }

            VStack(alignment: .leading, spacing: 1) {
              Text(verbatim: name)
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(ChatPalette.text)
                .lineLimit(1)
                .truncationMode(.middle)
              Text(verbatim: typeCaption)
                .font(.system(size: 10.5))
                .foregroundStyle(ChatPalette.secondaryText)
            }
          }
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(prefs.text("Preview attachment", zh: "预览附件"))
        .accessibilityLabel(Text(verbatim: prefs.text("Preview attachment: \(name)", zh: "预览附件：\(name)")))
        .popover(isPresented: $showsPreview) {
          if let image {
            Image(nsImage: image)
              .resizable()
              .scaledToFit()
              .frame(maxWidth: 440, maxHeight: 340)
              .accessibilityLabel(Text(verbatim: name))
              .padding(12)
          } else if let text = attachment.textSnapshot {
            AttachmentTextPreview(text: text).frame(width: 400, height: 260)
          }
        }

        Button {
          QuickLookPreviewController.shared.preview(attachment: attachment)
        } label: {
          Image(systemName: "eye")
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
            .frame(width: 22, height: 22)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(prefs.text("Quick Look (macOS)", zh: "使用 macOS 快速查看"))

        Button(action: remove) {
          Image(systemName: "xmark.circle.fill")
            .font(.system(size: 13))
            .foregroundStyle(ChatPalette.tertiaryText)
        }
        .buttonStyle(.plain)
        .disabled(busy)
        .help(prefs.text("Remove attachment", zh: "移除附件"))
      }
      .padding(.horizontal, 9)
      .padding(.vertical, 6)
      .background(ChatPalette.mutedSurface, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
      .overlay {
        RoundedRectangle(cornerRadius: 10, style: .continuous)
          .strokeBorder(ChatPalette.subtleBorder, lineWidth: 1)
          .allowsHitTesting(false)
      }

      if attachment.skill != nil {
        Text(verbatim: prefs.text(
          "Sending shares this copy with the model and keeps it in the chat’s context. No tools are enabled.",
          zh: "发送时会将这份技能文本共享给模型并保留在当前对话上下文中，不会自动授予工具权限。"
        ))
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.secondaryText)
      } else if attachment.document != nil {
        Text(verbatim: prefs.text(
          "Sending shares a copy with the model and keeps it in the chat’s context.",
          zh: "发送时会将文本副本共享给模型并保留在对话上下文中。"
        ))
        .font(.system(size: 11))
        .foregroundStyle(ChatPalette.secondaryText)
      } else if !supportsImages {
        Label(
          prefs.text("Select a model that supports images or remove the attachment.", zh: "请选择支持图片输入的模型，或移除此图片附件。"),
          systemImage: "exclamationmark.triangle.fill"
        )
        .font(.system(size: 11, weight: .medium))
        .foregroundStyle(ChatPalette.warning)
      }
    }
  }

  private var typeCaption: String {
    if let image = attachment.image {
      let kb = max(1, image.data.count / 1024)
      let fmt = image.format == .png ? "PNG" : "JPEG"
      return "\(fmt) · \(kb) KB"
    }
    if let skill = attachment.skill {
      let kb = max(1, skill.text.utf8.count / 1024)
      return prefs.text("Skill · \(kb) KB", zh: "技能 · \(kb) KB")
    }
    if let doc = attachment.document {
      let kb = max(1, doc.text.utf8.count / 1024)
      return prefs.text("Text · \(kb) KB", zh: "文本 · \(kb) KB")
    }
    return ""
  }
}

struct AttachmentTextPreview: View {
  let text: String

  var body: some View {
    ScrollView {
      Text(verbatim: text)
        .font(.system(.callout, design: .monospaced))
        .lineSpacing(3)
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(14)
    }
  }
}
