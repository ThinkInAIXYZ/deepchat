import AppKit
import DeepChatDesign
import SwiftUI

/// Compact crash-recovery strip shown ONLY when a host disconnect or interruption
/// left an unsent edited turn behind. Never appears during normal inline edit / retry.
struct HistoryReplacementNotice: View {
  @ObservedObject var store: ChatStore
  @ObservedObject private var prefs = AppPreferences.shared
  let sessionID: String
  let discard: (UUID?) -> Void

  var body: some View {
    let pending = store.pendingHistoryReplacement
    let status = store.historyReplacementStatus
    let canRetry = store.canSendHistoryReplacement
    let needsRefresh = pending != nil && !canRetry && status?.submissionReceipt == nil

    HStack(alignment: .center, spacing: 10) {
      Image(systemName: canRetry ? "arrow.uturn.backward.circle.fill" : "exclamationmark.circle.fill")
        .font(.system(size: 14))
        .foregroundStyle(canRetry ? Color.accentColor : ChatPalette.warning)

      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: headline(pending: pending, canRetry: canRetry))
          .font(.system(size: 12, weight: .semibold))
          .foregroundStyle(ChatPalette.text)
        if let text = pending?.text, !text.isEmpty {
          Text(verbatim: text)
            .font(.system(size: 11.5))
            .lineLimit(1)
            .foregroundStyle(ChatPalette.secondaryText)
        }
      }

      Spacer(minLength: 8)

      HStack(spacing: 6) {
        if let pending, canRetry {
          Button(pending.source.retry
            ? prefs.text("Retry", zh: "重试")
            : prefs.text("Retry Send", zh: "重试发送")) {
            Task { await store.sendHistoryReplacement(sessionID, operationID: pending.operationID) }
          }
          .buttonStyle(.borderedProminent)
        } else if needsRefresh {
          Button(store.checkingReplacement ? prefs.text("Checking…", zh: "检查中…") : prefs.text("Refresh", zh: "刷新")) {
            Task { await store.recheckHistoryReplacement(sessionID) }
          }
          .disabled(!store.historyReplacementSupported)
        }
        if let pending, let text = pending.text, !text.isEmpty {
          Button(prefs.text("Move to Input", zh: "移至输入框")) {
            store.moveHistoryReplacementToDraft(sessionID: sessionID, operationID: pending.operationID)
          }
        }
        Button {
          discard(pending?.operationID)
        } label: {
          Image(systemName: "xmark")
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(ChatPalette.secondaryText)
            .frame(width: 22, height: 22)
            .background(ChatPalette.hoverFill.opacity(0.6), in: Circle())
        }
        .buttonStyle(.plain)
        .help(prefs.text("Dismiss", zh: "关闭"))
        .accessibilityLabel(prefs.text("Dismiss", zh: "关闭"))
      }
      .controlSize(.small)
      .disabled(store.busy || store.checkingReplacement)
    }
    .padding(.horizontal, 12)
    .padding(.vertical, 9)
    .frame(maxWidth: .infinity, alignment: .leading)
    .chatFloatingSurface(in: RoundedRectangle(cornerRadius: 12, style: .continuous))
  }

  private func headline(pending: PendingHistoryReplacement?, canRetry: Bool) -> String {
    if store.historyReplacementUnavailable {
      return prefs.text("Could not restore the interrupted edit.", zh: "未能恢复上次中断的编辑内容。")
    }
    if canRetry {
      return pending?.source.retry == true
        ? prefs.text("Previous regenerate did not finish sending.", zh: "上次重新生成未能发出。")
        : prefs.text("Previous edit did not finish sending.", zh: "上次编辑的消息尚未发出。")
    }
    return prefs.text("Checking previous edit status…", zh: "正在确认上次编辑的发送状态。")
  }
}
