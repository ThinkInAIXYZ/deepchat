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
