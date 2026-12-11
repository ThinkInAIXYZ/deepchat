import DeepChatHostProtocol
import SwiftUI

struct AgentQuestionSheet: View {
  let pending: ChatPendingQuestion
  let respond: ([ChatQuestionAnswer]?) async throws -> Void
  @Environment(\.dismiss) private var dismiss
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
    VStack(alignment: .leading, spacing: 14) {
      Text("Agent Question").font(.title2.weight(.semibold))
      if pending.questions.isEmpty {
        Text("This question cannot be displayed. Decline it to continue.").foregroundStyle(.secondary)
      }
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          ForEach(pending.questions) { question in
            VStack(alignment: .leading, spacing: 8) {
              if let header = question.header, !header.isEmpty {
                Text(verbatim: header).font(.caption.weight(.semibold))
              }
              Text(verbatim: question.question).font(.headline).textSelection(.enabled)
              ForEach(question.options, id: \.label) { option in
                Toggle(isOn: Binding(
                  get: { selected[question.id, default: []].contains(option.label) },
                  set: { checked in
                    if checked {
                      if question.multiSelect { selected[question.id, default: []].insert(option.label) }
                      else { selected[question.id] = [option.label]; custom[question.id] = nil }
                    } else { selected[question.id, default: []].remove(option.label) }
                  }
                )) {
                  VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: option.label)
                    if let description = option.description {
                      Text(verbatim: description).font(.caption).foregroundStyle(.secondary)
                    }
                  }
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
        }
        .frame(maxWidth: .infinity, alignment: .leading)
      }
      .disabled(answering)
      if let error { Text(verbatim: error).foregroundStyle(.secondary) }
      HStack {
        Button("Later") { dismiss() }.keyboardShortcut(.cancelAction).disabled(answering)
        Spacer()
        if answering { ProgressView().controlSize(.small) }
        Button("Decline") { send(nil) }.disabled(answering)
        Button("Send Answer") { send(answers) }
          .keyboardShortcut(.defaultAction)
          .disabled(answering || answers.isEmpty || answers.contains { $0.selected.isEmpty && $0.custom == nil })
      }
    }
    .padding(20)
    .frame(width: 480, height: 350)
    .interactiveDismissDisabled(answering)
  }

  private func send(_ answers: [ChatQuestionAnswer]?) {
    answering = true
    error = nil
    Task {
      defer { answering = false }
      do {
        try await respond(answers)
        dismiss()
      } catch {
        self.error = ChatStore.describe(error)
      }
    }
  }
}
