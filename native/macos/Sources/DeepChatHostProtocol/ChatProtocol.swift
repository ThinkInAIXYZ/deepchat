import Foundation

enum ChatOperation: String, Codable {
  case listProviders, saveProvider, listSessions, createSession, history, submit, stop
}

public enum ChatAction: Equatable, Sendable, Codable, CustomDebugStringConvertible {
  case listProviders
  case saveProvider(ChatProviderDraft)
  case listSessions
  case createSession(cwd: String, model: ChatModel?)
  case history(sessionId: String, branchId: String, after: UInt64)
  case submit(sessionId: String, branchId: String, text: String)
  case stop(sessionId: String, branchId: String)

  var kind: ChatOperation {
    switch self {
    case .listProviders: return .listProviders
    case .saveProvider: return .saveProvider
    case .listSessions: return .listSessions
    case .createSession: return .createSession
    case .history: return .history
    case .submit: return .submit
    case .stop: return .stop
    }
  }

  public var debugDescription: String { "ChatAction(\(kind.rawValue))" }

  private enum Key: String, CodingKey {
    case type, id, name, baseUrl, modelId, apiKey, cwd, model, sessionId, branchId, after, text
  }

  public init(from decoder: Decoder) throws {
    let wire = try decoder.container(keyedBy: Key.self)
    switch try wire.decode(ChatOperation.self, forKey: .type) {
    case .listProviders: self = .listProviders
    case .listSessions: self = .listSessions
    case .saveProvider:
      self = .saveProvider(ChatProviderDraft(
        id: try wire.decodeIfPresent(String.self, forKey: .id),
        name: try wire.decode(String.self, forKey: .name),
        baseURL: try wire.decode(String.self, forKey: .baseUrl),
        modelId: try wire.decode(String.self, forKey: .modelId),
        apiKey: try wire.decodeIfPresent(String.self, forKey: .apiKey)))
    case .createSession:
      self = .createSession(
        cwd: try wire.decode(String.self, forKey: .cwd),
        model: try wire.decodeIfPresent(ChatModel.self, forKey: .model))
    case .history:
      self = .history(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        after: try wire.decode(UInt64.self, forKey: .after))
    case .submit:
      self = .submit(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId),
        text: try wire.decode(String.self, forKey: .text))
    case .stop:
      self = .stop(
        sessionId: try wire.decode(String.self, forKey: .sessionId),
        branchId: try wire.decode(String.self, forKey: .branchId))
    }
  }

  public func encode(to encoder: Encoder) throws {
    var wire = encoder.container(keyedBy: Key.self)
    try wire.encode(kind, forKey: .type)
    switch self {
    case .listProviders, .listSessions: break
    case .saveProvider(let draft):
      try wire.encodeIfPresent(draft.id, forKey: .id)
      try wire.encode(draft.name, forKey: .name)
      try wire.encode(draft.baseURL, forKey: .baseUrl)
      try wire.encode(draft.modelId, forKey: .modelId)
      try wire.encodeIfPresent(draft.apiKey, forKey: .apiKey)
    case .createSession(let cwd, let model):
      try wire.encode(cwd, forKey: .cwd)
      try wire.encodeIfPresent(model, forKey: .model)
    case .history(let sessionId, let branchId, let after):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(after, forKey: .after)
    case .submit(let sessionId, let branchId, let text):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
      try wire.encode(text, forKey: .text)
    case .stop(let sessionId, let branchId):
      try wire.encode(sessionId, forKey: .sessionId)
      try wire.encode(branchId, forKey: .branchId)
    }
  }
}

public enum ChatResult: Equatable, Sendable {
  case listProviders([ChatProvider])
  case saveProvider(ChatProvider)
  case listSessions([ChatSession])
  case createSession(ChatSession)
  case history(ChatHistory)
  case submit
  case stop

  var kind: ChatOperation {
    switch self {
    case .listProviders: return .listProviders
    case .saveProvider: return .saveProvider
    case .listSessions: return .listSessions
    case .createSession: return .createSession
    case .history: return .history
    case .submit: return .submit
    case .stop: return .stop
    }
  }

  init(kind: ChatOperation, from decoder: Decoder) throws {
    let value = try decoder.singleValueContainer()
    switch kind {
    case .listProviders: self = .listProviders(try value.decode([ChatProvider].self))
    case .saveProvider: self = .saveProvider(try value.decode(ChatProvider.self))
    case .listSessions: self = .listSessions(try value.decode([ChatSession].self))
    case .createSession: self = .createSession(try value.decode(ChatSession.self))
    case .history: self = .history(try value.decode(ChatHistory.self))
    case .submit, .stop:
      guard value.decodeNil() else {
        throw DecodingError.dataCorruptedError(in: value, debugDescription: "Expected null result")
      }
      self = kind == .submit ? .submit : .stop
    }
  }

  func encode(to encoder: Encoder) throws {
    var value = encoder.singleValueContainer()
    switch self {
    case .listProviders(let providers): try value.encode(providers)
    case .saveProvider(let provider): try value.encode(provider)
    case .listSessions(let sessions): try value.encode(sessions)
    case .createSession(let session): try value.encode(session)
    case .history(let history): try value.encode(history)
    case .submit, .stop: try value.encodeNil()
    }
  }
}
