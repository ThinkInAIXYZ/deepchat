import DeepChatDesign
import DeepChatHostProtocol
import SwiftUI

/// Interactive agent question dock above the composer; opens smoothly and collapses cleanly in place.
struct AgentQuestionDock: View {
  let pending: ChatPendingQuestion
  let canAnswer: Bool
  let respond: ([ChatQuestionAnswer]) async throws -> Void
  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var expanded = true
  @State private var selected: [String: Set<String>] = [:]
  @State private var custom: [String: String] = [:]
  @State private var answering = false
  @State private var error: String?

  private func customResponse(_ question: ChatQuestion) -> String? {
    guard question.allowCustom else { return nil }
    let text = (custom[question.id] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    return text.isEmpty ? nil : text
  }

  private var answers: [ChatQuestionAnswer] {
    pending.questions.map { question in
      let custom = customResponse(question)
      let choices = selected[question.id] ?? []
      let labels = question.options.map(\.label).filter { choices.contains($0) }
      return ChatQuestionAnswer(
        questionId: question.id,
        selected: custom != nil && !question.multiSelect ? [] : labels,
        custom: custom
      )
    }
  }

  var body: some View {
    let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
    VStack(alignment: .leading, spacing: 0) {
      Button {
        withAnimation(reduceMotion ? nil : ChatMotion.control) { expanded.toggle() }
      } label: {
        HStack(spacing: 8) {
          ZStack {
            RoundedRectangle(cornerRadius: 6, style: .continuous)
              .fill(ChatPalette.accentSoft)
            Image(systemName: "questionmark.bubble.fill")
              .font(.system(size: 11.5, weight: .semibold))
              .foregroundStyle(Color.accentColor)
          }
          .frame(width: 22, height: 22)

          Text(verbatim: prefs.text("Agent Question", zh: "智能体提问"))
            .font(.system(size: 13, weight: .semibold))
          if !pending.questions.isEmpty {
            Text("\(pending.questions.count)")
              .font(.system(size: 10.5, weight: .semibold).monospacedDigit())
              .foregroundStyle(Color.accentColor)
              .padding(.horizontal, 6)
              .padding(.vertical, 1.5)
              .background(ChatPalette.accentSoft, in: Capsule())
          }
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
        VStack(alignment: .leading, spacing: 10) {
          if pending.questions.isEmpty {
            Text(verbatim: prefs.text(
              "This question cannot be displayed. Use Stop to cancel the request.",
              zh: "无法显示此问题，请点击停止以取消请求。"
            ))
            .foregroundStyle(ChatPalette.secondaryText)
          } else {
            ScrollView {
              VStack(alignment: .leading, spacing: 12) {
                ForEach(pending.questions, content: questionFields)
              }
              .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 170)
            .disabled(answering || !canAnswer)

            if let error {
              Text(verbatim: error)
                .font(.caption)
                .foregroundStyle(ChatPalette.danger)
                .textSelection(.enabled)
            }

            HStack {
              Spacer()
              if answering { ProgressView().controlSize(.small) }
              Button {
                send(answers)
              } label: {
                Text(verbatim: prefs.text("Confirm Answer", zh: "确认回答"))
                  .font(.system(size: 12, weight: .semibold))
                  .padding(.horizontal, 12)
                  .padding(.vertical, 5)
              }
              .buttonStyle(.borderedProminent)
              .controlSize(.small)
              .disabled(answering || !canAnswer || answers.contains { $0.selected.isEmpty && $0.custom == nil })
            }
          }
        }
        .font(.callout)
        .padding(13)
      }
    }
    .chatFloatingSurface(in: shape)
  }

  private func questionFields(_ question: ChatQuestion) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(verbatim: question.question)
        .font(.system(size: 13, weight: .semibold))
        .textSelection(.enabled)
      ForEach(question.options) { option in
        if question.multiSelect {
          let checked = selected[question.id, default: []].contains(option.label)
          Button {
            if checked { selected[question.id, default: []].remove(option.label) }
            else { selected[question.id, default: []].insert(option.label) }
          } label: {
            optionRow(option, icon: checked ? "checkmark.square.fill" : "square", checked: checked)
          }
          .buttonStyle(.plain)
          .accessibilityAddTraits(checked ? .isSelected : [])
        } else {
          let checked = selected[question.id, default: []].contains(option.label)
          Button {
            selected[question.id] = [option.label]
            custom[question.id] = nil
          } label: {
            optionRow(option, icon: checked ? "largecircle.fill.circle" : "circle", checked: checked)
          }
          .buttonStyle(.plain)
          .accessibilityAddTraits(checked ? .isSelected : [])
        }
      }
      if question.allowCustom {
        TextField(
          prefs.text("Type a custom answer…", zh: "输入自定义回答…"),
          text: Binding(
            get: { custom[question.id] ?? "" },
            set: { text in
              custom[question.id] = text
              if !question.multiSelect, customResponse(question) != nil { selected[question.id] = [] }
            }
          )
        )
        .textFieldStyle(.roundedBorder)
        .padding(.top, 2)
      }
    }
  }

  private func optionRow(_ option: ChatQuestionOption, icon: String, checked: Bool) -> some View {
    HStack(alignment: .top, spacing: 8) {
      Image(systemName: icon)
        .font(.system(size: 13))
        .foregroundStyle(checked ? Color.accentColor : ChatPalette.tertiaryText)
        .padding(.top, 1)
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 2) {
        Text(verbatim: option.label)
          .font(.system(size: 12.5, weight: checked ? .medium : .regular))
        if let description = option.description {
          Text(verbatim: description)
            .font(.system(size: 11.5))
            .foregroundStyle(ChatPalette.secondaryText)
        }
      }
      Spacer(minLength: 0)
    }
    .padding(.horizontal, 9)
    .padding(.vertical, 6)
    .background(
      checked ? ChatPalette.accentSoft : ChatPalette.mutedSurface.opacity(0.6),
      in: RoundedRectangle(cornerRadius: 8, style: .continuous)
    )
    .overlay {
      RoundedRectangle(cornerRadius: 8, style: .continuous)
        .strokeBorder(checked ? Color.accentColor.opacity(0.35) : .clear, lineWidth: 1)
    }
    .contentShape(Rectangle())
  }

  private func send(_ answers: [ChatQuestionAnswer]) {
    guard canAnswer, !answering else { return }
    answering = true
    error = nil
    Task {
      defer { answering = false }
      do { try await respond(answers) }
      catch { self.error = ChatStore.describe(error) }
    }
  }
}
