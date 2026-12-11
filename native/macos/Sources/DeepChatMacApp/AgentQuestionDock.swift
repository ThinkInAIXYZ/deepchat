import DeepChatHostProtocol
import SwiftUI

/// A current request stays above the composer and can be collapsed without answering.
struct AgentQuestionDock: View {
  let pending: ChatPendingQuestion
  let canAnswer: Bool
  let respond: ([ChatQuestionAnswer]) async throws -> Void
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
      return ChatQuestionAnswer(questionId: question.id,
        selected: custom != nil && !question.multiSelect ? [] : labels, custom: custom)
    }
  }

  var body: some View {
    DisclosureGroup(isExpanded: $expanded) {
      VStack(alignment: .leading, spacing: 8) {
        if pending.questions.isEmpty {
          Text("This question cannot be displayed. Use Stop to cancel the request.")
            .foregroundStyle(.secondary)
        } else {
          ScrollView {
            VStack(alignment: .leading, spacing: 12) {
              ForEach(pending.questions, content: questionFields)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
          }
          .frame(maxHeight: 156)
          .disabled(answering || !canAnswer)
          if let error { Text(verbatim: error).foregroundStyle(.secondary).textSelection(.enabled) }
          HStack {
            Button("Confirm") { send(answers) }
              .disabled(answering || !canAnswer || answers.contains { $0.selected.isEmpty && $0.custom == nil })
            if answering { ProgressView().controlSize(.small) }
          }
        }
      }
      .font(.callout)
      .padding(.top, 8)
    } label: {
      Label("Agent Question", systemImage: "questionmark.bubble").font(.subheadline)
    }
    .padding(10)
    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
  }

  private func questionFields(_ question: ChatQuestion) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(verbatim: question.question).font(.headline).textSelection(.enabled)
      ForEach(question.options) { option in
        if question.multiSelect {
          Toggle(isOn: Binding(
            get: { selected[question.id, default: []].contains(option.label) },
            set: { checked in
              if checked { selected[question.id, default: []].insert(option.label) }
              else { selected[question.id, default: []].remove(option.label) }
            }
          )) { optionLabel(option) }
        } else {
          let checked = selected[question.id, default: []].contains(option.label)
          Button {
            selected[question.id] = [option.label]
            custom[question.id] = nil
          } label: {
            HStack(alignment: .top, spacing: 6) {
              Image(systemName: checked ? "largecircle.fill.circle" : "circle")
                .foregroundStyle(checked ? Color.accentColor : Color.secondary)
                .accessibilityHidden(true)
              optionLabel(option)
            }
            .contentShape(Rectangle())
          }
          .buttonStyle(.plain)
          .accessibilityAddTraits(checked ? .isSelected : [])
        }
      }
      if question.allowCustom {
        TextField("Your Answer", text: Binding(
          get: { custom[question.id] ?? "" },
          set: { text in
            custom[question.id] = text
            if !question.multiSelect, customResponse(question) != nil { selected[question.id] = [] }
          }))
      }
    }
  }

  private func optionLabel(_ option: ChatQuestionOption) -> some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(verbatim: option.label)
      if let description = option.description {
        Text(verbatim: description).font(.caption).foregroundStyle(.secondary)
      }
    }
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
