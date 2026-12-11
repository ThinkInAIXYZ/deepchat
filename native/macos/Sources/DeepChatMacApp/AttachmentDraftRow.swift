import AppKit
import SwiftUI

/// Shows only the snapshot selected for this draft; preview never reopens its source.
struct AttachmentDraftRow: View {
  let attachment: ChatAttachmentDraft
  let supportsImages: Bool
  let busy: Bool
  let remove: () -> Void

  @State private var showsPreview = false

  var body: some View {
    let image = attachment.image.flatMap { NSImage(data: $0.data) }
    let fallback = attachment.image == nil
      ? NSLocalizedString("Text file attached", comment: "") : NSLocalizedString("Image attached", comment: "")
    let name = attachment.name.flatMap { $0.isEmpty ? nil : $0 } ?? fallback
    VStack(alignment: .leading, spacing: 4) {
      HStack(spacing: 8) {
        Button {
          showsPreview = true
        } label: {
          HStack(spacing: 6) {
            if let image {
              Image(nsImage: image).resizable().scaledToFit().frame(width: 28, height: 28)
                .accessibilityHidden(true)
            } else {
              Image(systemName: attachment.skill != nil ? "sparkle" : "doc.text").accessibilityHidden(true)
            }
            Text(verbatim: name).lineLimit(1).truncationMode(.middle)
          }
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Preview attachment")
        .accessibilityLabel(Text("Preview attachment: \(name)"))
        .popover(isPresented: $showsPreview) {
          if let image {
            Image(nsImage: image).resizable().scaledToFit()
              .frame(maxWidth: 420, maxHeight: 320)
              .accessibilityLabel(Text(verbatim: name))
              .padding(12)
          } else if let text = attachment.textSnapshot {
            AttachmentTextPreview(text: text).frame(width: 360, height: 220)
          }
        }
        Button(action: remove) {
          Label("Remove attachment", systemImage: "xmark").labelStyle(.iconOnly)
        }
        .buttonStyle(.borderless)
        .disabled(busy)
      }
      if attachment.skill != nil {
        Text("Sending shares this copy with the model and keeps it in the chat’s context. No tools are enabled.")
          .foregroundStyle(.secondary)
      } else if attachment.document != nil {
        Text("Sending shares a copy with the model and keeps it in the chat’s context.")
          .foregroundStyle(.secondary)
      } else if !supportsImages {
        Text("Select a model that supports images or remove the attachment.")
          .foregroundStyle(.secondary)
      }
    }
    .font(.caption)
  }
}

struct AttachmentTextPreview: View {
  let text: String

  var body: some View {
    ScrollView {
      Text(verbatim: text).font(.system(.body, design: .monospaced))
        .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
    }
  }
}
