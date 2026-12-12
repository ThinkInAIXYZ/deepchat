import AppKit
import SwiftUI

struct HistoryReplacementReview: View {
  let source: PendingHistoryReplacement.Source
  @ObservedObject var store: ChatStore
  let close: () -> Void
  @State var text: String

  private var isCurrent: Bool { store.canPublishHistoryReplacement(source) }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text(source.retry ? "Regenerate in This Chat?" : "Edit & Replace Message?").font(.headline)
      Text(source.retry
        ? "This removes the selected reply and all later messages from this chat."
        : "This removes the selected message and all later messages from this chat.")
      Text("Earlier messages and the ordinary chat draft stay unchanged. Nothing is sent until you choose to send the replacement.")
        .foregroundStyle(.secondary)
      if !source.retry {
        TextEditor(text: $text)
          .frame(minHeight: 120, idealHeight: 160)
          .accessibilityLabel("Replacement Message")
      }
      if !isCurrent {
        Text("The chat changed. Cancel and open this action again from the latest history.")
          .foregroundStyle(.secondary)
      } else if !source.retry && !PendingHistoryReplacement.canEdit(to: text) {
        Text("Enter a non-empty message up to 256 KB, not a compaction command.")
          .foregroundStyle(.secondary)
      }
      HStack {
        Spacer()
        Button("Cancel", action: close).keyboardShortcut(.cancelAction)
        Button("Replace History", role: .destructive) {
          let editedText = source.retry ? nil : text
          close()
          Task { await store.publishHistoryReplacement(source, text: editedText) }
        }
        .disabled(!isCurrent || (!source.retry && !PendingHistoryReplacement.canEdit(to: text)))
      }
    }
    .padding(20)
    .frame(width: 460)
  }
}

struct HistoryReplacementNotice: View {
  @ObservedObject var store: ChatStore
  let sessionID: String
  let discard: (UUID?) -> Void

  var body: some View {
    let pending = store.pendingHistoryReplacement
    let status = store.historyReplacementStatus
    VStack(alignment: .leading, spacing: 6) {
      Label { title } icon: { Image(systemName: "clock.arrow.circlepath") }
      if let text = pending?.text {
        Text(verbatim: text).lineLimit(2).foregroundStyle(.secondary)
      }
      HStack { buttons(pending, published: status?.status == .published) }
      .disabled(store.busy || store.checkingReplacement)
    }
    .font(.caption)
  }

  @ViewBuilder private var title: some View {
    if store.historyReplacementUnavailable {
      Text("The saved history replacement could not be read.")
    } else if let status = store.historyReplacementStatus, status.submissionReceipt != nil {
      Text("The replacement message was accepted. The saved copy could not be removed.")
    } else if store.pendingHistoryReplacement?.sendAttempted == true {
      Text("Replacement message not confirmed. Check its status; do not resend it.")
    } else {
      switch store.historyReplacementStatus?.status {
      case .published:
        if let generation = store.historyReplacementStatus?.generation,
          let session = store.selectedSession, (session.generation ?? 0) != generation {
          Text("The saved replacement is not in the currently displayed history.")
        } else {
          Text("History replaced. Nothing has been sent.")
        }
      case .abandoned:
        Text("The replacement was not published. The original history was not changed by this operation.")
      case .preparing:
        Text("The host has not confirmed publication. Check the status again before continuing.")
      case .unknown, nil:
        Text("History replacement not confirmed. Check its status before continuing.")
      }
    }
  }

  @ViewBuilder private func buttons(_ pending: PendingHistoryReplacement?, published: Bool) -> some View {
    if let pending {
      if published && !pending.sendAttempted && store.historyReplacementStatus?.submissionReceipt == nil {
        Button(pending.source.retry ? "Regenerate" : "Send Edited Message") {
          Task { await store.sendHistoryReplacement(sessionID, operationID: pending.operationID) }
        }
        .disabled(!store.canSendHistoryReplacement)
      }
      Button(store.checkingReplacement ? "Checking…" : "Check Status") {
        Task { await store.recheckHistoryReplacement(sessionID) }
      }
      .disabled(!store.historyReplacementSupported)
      if let text = pending.text {
        Button("Copy Saved Edit") {
          let pasteboard = NSPasteboard.general
          pasteboard.clearContents()
          _ = pasteboard.setString(text, forType: .string)
        }
      }
    }
    Button("Stop Tracking…") { discard(pending?.operationID) }
  }
}
