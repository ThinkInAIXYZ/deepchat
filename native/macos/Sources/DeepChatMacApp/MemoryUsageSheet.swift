import DeepChatHostProtocol
import SwiftUI

struct MemoryUsageSheet: View {
  let host: LocalHost
  @ObservedObject var prefs: AppPreferences
  let agentID: String
  let session: ChatSession
  @Environment(\.dismiss) private var dismiss
  @State private var views: [ChatMemoryView]?
  @State private var failed = false
  @State private var attempt = 0

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack {
        Text(verbatim: prefs.text("Memory Usage", zh: "记忆使用记录")).font(.title2.bold())
        Spacer()
        Button(prefs.text("Done", zh: "完成")) { dismiss() }.keyboardShortcut(.cancelAction)
      }
      Text(verbatim: session.displayTitle).lineLimit(1).foregroundStyle(.secondary)
      Divider()
      if failed {
        Text(verbatim: prefs.text("Couldn’t read memory usage for this conversation.", zh: "无法读取此对话的记忆使用记录。"))
        Button(prefs.text("Try Again", zh: "重试")) { attempt += 1 }
      } else if let views {
        if views.isEmpty {
          Text(verbatim: prefs.text("No memory usage has been recorded for this conversation.", zh: "此对话暂无记忆使用记录。"))
        } else {
          if views.count == 10 {
            Text(verbatim: prefs.text("Showing the ten most recent records.", zh: "显示最近十条记录。"))
              .font(.caption).foregroundStyle(.secondary)
          }
          ScrollView {
            VStack(alignment: .leading, spacing: 12) {
              ForEach(views) { view in
                VStack(alignment: .leading, spacing: 4) {
                  Text(Date(timeIntervalSince1970: Double(view.createdAt) / 1_000), format: .dateTime
                    .year().month().day().hour().minute().second()).font(.headline)
                  Text(verbatim: prefs.text(
                    "Selected \(display(view.selectedCount)) · Dropped \(display(view.droppedCount))",
                    zh: "选中 \(display(view.selectedCount)) 条 · 舍弃 \(display(view.droppedCount)) 条"))
                  Text(verbatim: prefs.text(
                    "Estimated tokens \(display(view.estimatedTokens)) · Budget \(display(view.tokenBudget))",
                    zh: "预估 token 数 \(display(view.estimatedTokens)) · 预算 \(display(view.tokenBudget))"))
                }
                Divider()
              }
            }.frame(maxWidth: .infinity, alignment: .leading)
          }
        }
      } else {
        ProgressView()
      }
      Spacer(minLength: 0)
    }
    .padding(20)
    .frame(width: 460, height: 340)
    .task(id: attempt) {
      failed = false
      do {
        let result = try await host.withClient { client, _ in
          try client.memoryViews(agentId: agentID, sessionId: session.id, generation: session.generation ?? 0)
        }
        try Task.checkCancellation()
        views = result
      } catch {
        if !Task.isCancelled { failed = true }
      }
    }
  }

  private func display(_ count: UInt64?) -> String {
    count.map { $0.formatted() } ?? "—"
  }
}
