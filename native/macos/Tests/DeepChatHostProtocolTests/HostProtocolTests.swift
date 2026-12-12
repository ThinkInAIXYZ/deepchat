import Foundation
import Testing

@testable import DeepChatHostProtocol

@Test func encodesRustCompatibleHandshake() throws {
  let request = HostRequest.handshake(
    HandshakeRequest(
      productVersion: "1.0.0", nonce: "nonce", capabilityScope: ["ping"], token: "secret"))
  let frame = try FrameCodec.encode(request)
  let json = try JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: Any]
  #expect(json?["kind"] as? String == "handshake")
  #expect(json?["protocolVersion"] as? Int == 1)
  #expect(json?["token"] as? String == "secret")
  #expect(try FrameCodec.decode(HostRequest.self, from: frame) == request)
  #expect(!String(describing: request).contains("secret"))
}

@Test func acpHistoryUsesScopedRequestsAndTypedTurns() throws {
  let legacy = HandshakeResponse(protocolVersion: 1, hostVersion: "test", capabilities: ["chat"], nonce: "n")
  var supported = legacy
  supported.capabilities.append("acp_history")
  let requests: [(ChatAction, [String: AnyHashable])] = [
    (.acpConversations(before: nil), ["type": "acpConversations"]),
    (.acpConversations(before: 9), ["type": "acpConversations", "before": 9]),
    (.acpTurns(conversationId: "c", after: 2), ["type": "acpTurns", "conversationId": "c", "after": 2]),
  ]
  for (action, fields) in requests {
    let request = HostRequest.chat(requestId: "r", action: action)
    let frame = try FrameCodec.encode(request)
    let json = try #require(JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: Any])
    #expect(json["action"] as? [String: AnyHashable] == fields)
    #expect(try FrameCodec.decode(HostRequest.self, from: frame) == request)
    #expect(!legacy.supportsChatAction(action, generation: nil))
    #expect(supported.supportsChatAction(action, generation: nil))
    #expect(!supported.supportsChatAction(action, generation: 0))
    #expect(throws: EncodingError.self) { try FrameCodec.encode(HostRequest.chat(requestId: "r", action: action, generation: 0)) }
  }
  let payload = #"{"kind":"chatResult","requestId":"r","resultKind":"acpTurns","result":[{"id":"t","sequence":1,"prompt":"test","status":"completed","reply":"done"}]}"#
  let response = try JSONDecoder().decode(HostResponse.self, from: Data(payload.utf8))
  guard case .chatResult(_, .acpTurns(let turns)) = response else { Issue.record("Expected ACP turns"); return }
  #expect(turns.first?.reply == "done")
  #expect(try FrameCodec.decode(HostResponse.self, from: FrameCodec.encode(response)) == response)
  for status in ["unknown", "cancelled", "invalid"] {
    let invalid = payload.replacingOccurrences(of: "completed", with: status)
    #expect(throws: DecodingError.self) { try JSONDecoder().decode(HostResponse.self, from: Data(invalid.utf8)) }
  }
}

@Test func generatesHexTokens() {
  let token = HostToken.generate()
  #expect(token.count == 64)
  #expect(token.allSatisfy { $0.isHexDigit && !$0.isUppercase })
  #expect(token != HostToken.generate())
}

@Test func roundTripsEventFrames() throws {
  let request = HostRequest.subscribe(
    requestId: "r1", sessionId: "s1", branchId: "b1", afterSequence: 41)
  #expect(try FrameCodec.decode(HostRequest.self, from: FrameCodec.encode(request)) == request)

  let event = HostResponse.event(
    subscriptionId: "sub1", sequence: 42,
    event: .object(["type": .string("message"), "done": .bool(false)]))
  #expect(try FrameCodec.decode(HostResponse.self, from: FrameCodec.encode(event)) == event)

  let gap = HostResponse.gap(subscriptionId: "sub1", fromSequence: 43, toSequence: 47)
  #expect(try FrameCodec.decode(HostResponse.self, from: FrameCodec.encode(gap)) == gap)
}
@Test func requestGenerationIsAnOptionalEnvelopeField() throws {
  let action = ChatAction.history(sessionId: "s1", branchId: "main", after: 41)
  let requests: [(HostRequest, UInt64?)] = [
    (.chat(requestId: "r1", action: action), nil),
    (.chat(requestId: "r1", action: action, generation: 0), 0),
    (.subscribe(requestId: "r2", sessionId: "s1", branchId: "main", afterSequence: 41), nil),
    (.subscribe(requestId: "r2", sessionId: "s1", branchId: "main", afterSequence: 41, generation: 7), 7),
  ]
  for (request, generation) in requests {
    let frame = try FrameCodec.encode(request)
    let json = try #require(JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: Any])
    if let generation {
      #expect((json["generation"] as? NSNumber)?.uint64Value == generation)
    } else {
      #expect(!json.keys.contains("generation"))
    }
    #expect((json["action"] as? [String: Any])?["generation"] == nil)
    #expect(try FrameCodec.decode(HostRequest.self, from: frame) == request)
  }
}

@Test func legacyHandshakeOnlySupportsInitialChatGeneration() throws {
  let legacy = #"{"kind":"handshake","protocolVersion":1,"hostVersion":"old","capabilities":["chat","events.subscribe"],"nonce":"n"}"#
  let current = legacy.replacingOccurrences(of: #""events.subscribe""#, with: #""events.subscribe","chat_generation""#)
  for (payload, supportsNonZeroGeneration) in [(legacy, false), (current, true)] {
    let response = try JSONDecoder().decode(HostResponse.self, from: Data(payload.utf8))
    guard case .handshake(let handshake) = response else {
      Issue.record("Expected a handshake")
      return
    }
    #expect(handshake.supportsChatGeneration(nil))
    #expect(handshake.supportsChatGeneration(0))
    #expect(handshake.supportsChatGeneration(1) == supportsNonZeroGeneration)
  }
}

@Test func historyReplacementRequestsUseExplicitGenerationsAndCanonicalOperationIDs() throws {
  let operationID = try #require(UUID(uuidString: "95ab461d-b181-45ad-8625-f24e13d821bb"))
  let operation = operationID.uuidString.lowercased()
  let session = "f120e545-c84b-4e3a-bc27-a099078a3b6e"
  let message = "6015d381-69e5-4783-bd3b-c88a989d66e5"
  let edit = ChatAction.replaceHistory(sessionId: session, operationID: operationID,
    expectedHead: 41, messageId: message, text: "Edited message")
  let status = ChatAction.historyReplacementStatus(sessionId: session, operationID: operationID)
  let submit = ChatAction.submitHistoryReplacement(sessionId: session, operationID: operationID, text: nil)
  let requests: [(ChatAction, UInt64?, String?)] = [(edit, 0, "Edited message"), (status, nil, nil), (submit, 1, nil)]
  for (action, generation, text) in requests {
    let request = HostRequest.chat(requestId: "request", action: action, generation: generation)
    let frame = try FrameCodec.encode(request)
    let json = try #require(JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: Any])
    let fields = try #require(json["action"] as? [String: Any])
    #expect(fields["type"] as? String == action.kind.rawValue)
    #expect(fields["sessionId"] as? String == session)
    #expect(fields["operationId"] as? String == operation)
    #expect(fields["text"] as? String == text)
    #expect(!fields.keys.contains("generation"))
    #expect((json["generation"] as? NSNumber)?.uint64Value == generation)
    #expect(try FrameCodec.decode(HostRequest.self, from: frame) == request)
  }
  for action in [edit, submit] {
    #expect(throws: EncodingError.self) { try JSONEncoder().encode(HostRequest.chat(requestId: "r", action: action)) }
  }
  #expect(throws: EncodingError.self) {
    try JSONEncoder().encode(HostRequest.chat(requestId: "r", action: status, generation: 0))
  }
  let missingGeneration = """
    {"kind":"chat","requestId":"r","action":{"type":"replaceHistory","sessionId":"\(session)",
    "messageId":"\(message)","operationId":"\(operation)","expectedHead":41}}
    """
  #expect(throws: DecodingError.self) {
    try JSONDecoder().decode(HostRequest.self, from: Data(missingGeneration.utf8))
  }
}

@Test func queueMoveFramesBindTurnOrderAndExplicitGeneration() throws {
  let id = UUID()
  let requestId = id.uuidString.lowercased()
  let move = try ChatQueueMove(turnId: "turn", expectedSuffix: ["a", "b", "c"], order: ["b", "a", "c"])
  let mutate = ChatAction.moveQueuedText(sessionId: "s", move: move)
  let lookup = ChatAction.queuedMoveStatus(sessionId: "s", move: move, operationID: id)
  for action in [mutate, lookup] {
    let envelope = HostRequest.chat(requestId: requestId, action: action, generation: 0)
    let frame = try FrameCodec.encode(envelope)
    let json = try #require(JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: Any])
    let fields = try #require(json["action"] as? [String: Any])
    #expect(json["generation"] as? Int == 0)
    #expect(fields["turnId"] as? String == move.turnId)
    #expect(fields["expectedSuffix"] as? [String] == move.expectedSuffix)
    #expect(fields["order"] as? [String] == move.order)
    #expect(fields["operationId"] as? String == (action == lookup ? requestId : nil))
    #expect(try FrameCodec.decode(HostRequest.self, from: frame) == envelope)
    #expect(throws: EncodingError.self) { try FrameCodec.encode(HostRequest.chat(requestId: requestId, action: action)) }
    for capabilities in [["chat_generation"], ["chat_queue_reorder"], ["chat_generation", "chat_queue_reorder"]] {
      let handshake = HandshakeResponse(protocolVersion: 1, hostVersion: "test", capabilities: capabilities, nonce: "n")
      #expect(handshake.supportsChatAction(action, generation: 0) == (capabilities.count == 2))
    }
  }
  #expect(throws: EncodingError.self) { try FrameCodec.encode(HostRequest.chat(requestId: "invalid", action: mutate, generation: 0)) }
  for order in [["a", "c", "b"], ["b", "b", "a"], ["b", "a"]] {
    #expect(throws: HostLauncherError.self) { try ChatQueueMove(turnId: "turn", expectedSuffix: move.expectedSuffix, order: order) }
  }
  for (kind, status) in [("moveQueuedText", "unknown"), ("queuedMoveStatus", "conflicted")] {
    let json = """
      {"kind":"chatResult","requestId":"r","resultKind":"\(kind)","result":{"status":"\(status)"}}
      """
    #expect(throws: DecodingError.self) { try JSONDecoder().decode(HostResponse.self, from: Data(json.utf8)) }
  }
}

@Test func queueSteerFramesBindReleaseAndLookupToOneTurnAndGeneration() throws {
  let id = UUID()
  let requestId = id.uuidString.lowercased()
  let target = try ChatQueueSteer(turnId: "turn", inputId: "held")
  let mutate = ChatAction.steerQueuedText(sessionId: "s", target: target)
  let lookup = ChatAction.queuedSteerStatus(sessionId: "s", target: target, operationID: id)
  for action in [mutate, lookup] {
    let envelope = HostRequest.chat(requestId: requestId, action: action, generation: 0)
    let frame = try FrameCodec.encode(envelope)
    let json = try #require(JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: Any])
    let fields = try #require(json["action"] as? [String: String])
    var expected = ["type": action.kind.rawValue, "sessionId": "s", "turnId": "turn", "inputId": "held"]
    if action == lookup { expected["operationId"] = requestId }
    #expect(fields == expected)
    #expect(json["generation"] as? Int == 0)
    #expect(try FrameCodec.decode(HostRequest.self, from: frame) == envelope)
    #expect(throws: EncodingError.self) { try FrameCodec.encode(HostRequest.chat(requestId: requestId, action: action)) }
    for capabilities in [["chat_queue_steer"], ["chat_generation"], ["chat_generation", "chat_queue_steer"]] {
      let peer = HandshakeResponse(protocolVersion: 1, hostVersion: "test", capabilities: capabilities, nonce: "n")
      #expect(peer.supportsChatAction(action, generation: 0) == (capabilities.count == 2))
    }
  }
  #expect(throws: EncodingError.self) { try FrameCodec.encode(HostRequest.chat(requestId: "invalid", action: mutate, generation: 0)) }
  #expect(throws: HostLauncherError.self) { try ChatQueueSteer(turnId: "", inputId: "a") }
  for (kind, status) in [("steerQueuedText", "unknown"), ("queuedSteerStatus", "conflicted")] {
    let json = """
      {"kind":"chatResult","requestId":"r","resultKind":"\(kind)","result":{"status":"\(status)"}}
      """
    #expect(throws: DecodingError.self) { try JSONDecoder().decode(HostResponse.self, from: Data(json.utf8)) }
  }
}

@Test func historyReplacementCapabilityIsRequiredEvenForGenerationZeroAndStatus() throws {
  let id = UUID()
  let edit = ChatAction.replaceHistory(sessionId: "s", operationID: id, expectedHead: 1, messageId: "m", text: "Edit")
  let status = ChatAction.historyReplacementStatus(sessionId: "s", operationID: id)
  let submit = ChatAction.submitHistoryReplacement(sessionId: "s", operationID: id, text: "Edit")
  let legacy = HandshakeResponse(protocolVersion: 1, hostVersion: "old", capabilities: ["chat", "chat_generation"], nonce: "n")
  #expect(!legacy.supportsChatAction(edit, generation: 0))
  #expect(!legacy.supportsChatAction(status, generation: nil))
  #expect(!legacy.supportsChatAction(submit, generation: 1))
  var current = legacy
  current.capabilities.append("chat_history_replacement")
  #expect(current.supportsChatAction(edit, generation: 0))
  #expect(!current.supportsChatAction(edit, generation: nil))
  #expect(current.supportsChatAction(status, generation: nil))
  #expect(!current.supportsChatAction(status, generation: 0))
  #expect(current.supportsChatAction(submit, generation: 1))
}

@Test func historyReplacementStatusRequiresCompletePublishedIdentityAndChecksReceipt() throws {
  let operation = "95ab461d-b181-45ad-8625-f24e13d821bb"
  let message = "6015d381-69e5-4783-bd3b-c88a989d66e5"
  let submission = "deepchat-native-history:\(message):\(operation)"
  let payload = """
    {"kind":"chatResult","requestId":"r","resultKind":"historyReplacementStatus","result":{
    "operationId":"\(operation)","status":"published","generation":1,
    "messageId":"\(message)","submissionId":"\(submission)","submissionReceipt":{"inputId":"actual-input","sequence":8}}}
    """
  let response = try JSONDecoder().decode(HostResponse.self, from: Data(payload.utf8))
  guard case .chatResult(_, .historyReplacementStatus(let receipt)) = response else {
    Issue.record("Expected a history replacement status")
    return
  }
  #expect(receipt.operationID.uuidString.lowercased() == operation)
  #expect(receipt.status == .published)
  #expect(receipt.generation == 1)
  #expect(receipt.messageId == message)
  #expect(receipt.submissionId == submission)
  #expect(receipt.submissionReceipt?.sequence == 8)
  #expect(try FrameCodec.decode(HostResponse.self, from: FrameCodec.encode(response)) == response)
  for invalid in [
    payload.replacingOccurrences(of: #""generation":1,"#, with: ""),
    payload.replacingOccurrences(of: submission, with: message),
    payload.replacingOccurrences(of: #""sequence":8"#, with: #""sequence":0"#),
    payload.replacingOccurrences(of: #""published""#, with: #""unknown""#),
  ] {
    #expect(throws: DecodingError.self) {
      try JSONDecoder().decode(HostResponse.self, from: Data(invalid.utf8))
    }
  }
  let acknowledgement = #"{"kind":"chatResult","requestId":"r","resultKind":"submitHistoryReplacement","result":null}"#
  #expect(try JSONDecoder().decode(HostResponse.self, from: Data(acknowledgement.utf8))
    == .chatResult(requestId: "r", result: .submitHistoryReplacement))
}

@Test func readsSessionRowsWithAndWithoutGeneration() throws {
  let legacy = #"{"kind":"chatResult","requestId":"r1","resultKind":"listSessions","result":[{"id":"s1","title":"Chat","cwd":"/tmp","isArchived":false}]}"#
  let current = legacy.replacingOccurrences(of: #""isArchived":false"#, with: #""isArchived":false,"generation":2"#)
  for (payload, generation) in [(legacy, nil as UInt64?), (current, 2)] {
    let response = try JSONDecoder().decode(HostResponse.self, from: Data(payload.utf8))
    guard case .chatResult(_, .listSessions(let rows)) = response else {
      Issue.record("Expected a session list")
      return
    }
    #expect(rows.map(\.id) == ["s1"])
    #expect(rows.first?.generation == generation)
  }
}

@Test func decodesErrorResponse() throws {
  let payload = #"{"kind":"error","code":"unsupported_version","message":"no"}"#
  var frame = Data([0, 0, 0, UInt8(payload.utf8.count)])
  frame.append(Data(payload.utf8))
  #expect(
    try FrameCodec.decode(HostResponse.self, from: frame)
      == .error(code: .unsupportedVersion, message: "no"))
}


@Test func rejectsTruncatedFrame() {
  #expect(throws: FrameError.truncated) {
    try FrameCodec.decode(HostResponse.self, from: Data([0, 0, 0, 2, 123]))
  }
}
