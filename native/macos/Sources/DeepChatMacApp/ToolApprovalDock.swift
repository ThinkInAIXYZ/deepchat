import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

struct WorkspaceApprovalDockID: Hashable {
  let sessionID: String
  let generation: UInt64
  let approvalID: String
}

/// Interactive tool approval dock above the composer with explicit review sheet before allowing once.
struct ToolApprovalDock: View {
  let approval: ChatPendingApproval
  let enabled: Bool
  let canReview: Bool
  let onReview: () async -> ChatWorkspaceApprovalReview?
  let onAllow: (ChatWorkspaceApprovalReview) async -> Void
  let onAllowTool: () -> Void
  let onDeny: () -> Void
  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var expanded = true
  @State private var review: ChatWorkspaceApprovalReview?

  var body: some View {
    let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
    VStack(alignment: .leading, spacing: 0) {
      Button {
        withAnimation(reduceMotion ? nil : ChatMotion.control) { expanded.toggle() }
      } label: {
        HStack(spacing: 8) {
          ZStack {
            RoundedRectangle(cornerRadius: 6, style: .continuous)
              .fill(ChatPalette.warningSoft)
            Image(systemName: "lock.shield.fill")
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(ChatPalette.warning)
          }
          .frame(width: 22, height: 22)

          Text(verbatim: prefs.text("Tool requires approval", zh: "工具需要审批"))
            .font(.system(size: 13, weight: .semibold))
          Spacer()
          Image(systemName: "chevron.right")
            .font(.system(size: 10, weight: .bold))
            .foregroundStyle(ChatPalette.tertiaryText)
            .rotationEffect(.degrees(expanded ? 90 : 0))
        }
        .padding(.horizontal, 13)
        .padding(.vertical, 10)
        .contentShape(Rectangle())
      }
      .buttonStyle(.plain)

      if expanded {
        Divider().opacity(0.65)
        HStack(spacing: 12) {
          VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: approval.toolName)
              .font(.system(size: 12.5, weight: .semibold, design: .monospaced))
              .lineLimit(1)
              .truncationMode(.middle)
            if !canReview {
              Text(verbatim: prefs.text(
                "Allow the agent to run this tool for the current step.",
                zh: "允许智能体在当前步骤调用此工具。"
              ))
                .font(.caption)
                .foregroundStyle(ChatPalette.secondaryText)
            }
          }
          Spacer()
          Button(prefs.text("Deny", zh: "拒绝"), action: onDeny)
            .controlSize(.small)
            .disabled(!enabled)
          if canReview {
            Button(prefs.text("Review…", zh: "审阅…")) {
              Task { review = await onReview() }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .disabled(!enabled)
          } else {
            Button(prefs.text("Allow", zh: "允许执行"), action: onAllowTool)
              .buttonStyle(.borderedProminent)
              .controlSize(.small)
              .disabled(!enabled)
          }
        }
        .padding(13)
      }
    }
    .chatFloatingSurface(in: shape)
    .sheet(isPresented: Binding(get: { review != nil }, set: { if !$0 { review = nil } })) {
      if let current = review {
        VStack(alignment: .leading, spacing: 14) {
          HStack(spacing: 10) {
            Image(systemName: "folder.badge.questionmark")
              .font(.title2)
              .foregroundStyle(ChatPalette.warning)
            Text(verbatim: prefs.text("List workspace names?", zh: "允许列出工作区名称？"))
              .font(.title3.weight(.semibold))
              .accessibilityAddTraits(.isHeader)
          }
          Text(verbatim: prefs.text(
            "The agent will receive up to 64 names from this folder. The tool reads names only, scans up to 256 entries at the top level, and skips names starting with a dot.",
            zh: "智能体将收到此文件夹中的最多 64 个名称。工具仅读取名称，最多扫描顶层的 256 项，并跳过以点号开头的名称。"
          ))
          .font(.callout)
          .foregroundStyle(ChatPalette.secondaryText)
          .fixedSize(horizontal: false, vertical: true)
          ScrollView {
            Text(verbatim: current.workspacePath)
              .font(.system(.callout, design: .monospaced))
              .textSelection(.enabled)
              .frame(maxWidth: .infinity, alignment: .leading)
              .padding(10)
          }
          .background(ChatPalette.codeBackground, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
              .strokeBorder(ChatPalette.codeBorder, lineWidth: 1)
          }
          HStack {
            Spacer()
            Button(prefs.text("Cancel", zh: "取消")) { review = nil }
              .keyboardShortcut(.cancelAction)
            Button(prefs.text("Allow Once", zh: "仅允许本次")) {
              guard review == current else { return }
              review = nil
              Task { await onAllow(current) }
            }
            .buttonStyle(.borderedProminent)
            .disabled(!enabled || !canReview)
          }
        }
        .padding(20)
        .frame(width: 460, height: 245)
      }
    }
  }
}
