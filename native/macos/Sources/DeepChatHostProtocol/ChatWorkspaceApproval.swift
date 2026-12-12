import Foundation

/// Identity captured from the directory descriptor at opt-in, independent of the display path.
public struct ChatWorkspaceListingIdentity: Codable, Equatable, Sendable {
  public let device: UInt64
  public let inode: UInt64
  public let birthSeconds: Int64
  public let birthNanos: Int64

  public init(device: UInt64, inode: UInt64, birthSeconds: Int64, birthNanos: Int64) {
    self.device = device
    self.inode = inode
    self.birthSeconds = birthSeconds
    self.birthNanos = birthNanos
  }
}

public struct ChatWorkspaceApprovalReview: Codable, Equatable, Sendable, CustomDebugStringConvertible {
  public let reviewId: String
  public let workspacePath: String
  public var debugDescription: String { "ChatWorkspaceApprovalReview(<redacted>)" }
}
