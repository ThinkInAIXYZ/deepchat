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
