import Foundation

public enum HostSubscriptionError: Error, Equatable {
  case unsupported
  case invalidCursor
  case rejected(code: HostErrorCode, message: String)
  case unexpectedFrame
}

public enum HostEventUpdate: Equatable, Sendable {
  case event(sequence: UInt64, payload: AnyCodableValue)
  /// Inclusive sequence range. Reload this range from the timeline before applying later events.
  case gap(fromSequence: UInt64, toSequence: UInt64)
}

/// Blocking reader for a dedicated, authenticated subscription socket.
/// Perform blocking reads off the UI thread. Closing the stream wakes any pending read.
public final class HostEventSubscription: @unchecked Sendable {
  public let id: String
  private let connection: HostConnection
  private let readLock = NSLock()
  private var nextSequence: UInt64?

  init(id: String, nextSequence: UInt64, connection: HostConnection) {
    self.id = id
    self.nextSequence = nextSequence
    self.connection = connection
  }

  public func close() { connection.close() }

  /// An idle timeout is safe to retry. If the timeout interrupted a frame, the
  /// next read throws `closed`; reconnect using the last sequence you applied.
  public func next(timeout: TimeInterval? = nil) throws -> HostEventUpdate {
    readLock.lock()
    defer { readLock.unlock() }
    let response = try connection.receive(timeout: timeout)
    switch response {
    case .event(let id, let sequence, let payload)
      where id == self.id && sequence == nextSequence:
      advance(after: sequence)
      return .event(sequence: sequence, payload: payload)
    case .gap(let id, let from, let to)
      where id == self.id && from == nextSequence && to >= from:
      advance(after: to)
      return .gap(fromSequence: from, toSequence: to)
    case .error(let code, let message):
      close()
      throw HostSubscriptionError.rejected(code: code, message: message)
    default:
      close()
      throw HostSubscriptionError.unexpectedFrame
    }
  }

  private func advance(after sequence: UInt64) {
    nextSequence = sequence == UInt64.max ? nil : sequence + 1
  }
}
