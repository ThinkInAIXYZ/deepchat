const DEFAULT_INBOUND_DEDUP_LIMIT = 500
const DEFAULT_INBOUND_DEDUP_TTL_MS = 10 * 60 * 1000

export class InboundMessageDeduplicator {
  private readonly entries = new Map<string, { receivedAt: number; eventId: string | null }>()
  private readonly eventToMessage = new Map<string, string>()

  constructor(
    private readonly limit = DEFAULT_INBOUND_DEDUP_LIMIT,
    private readonly ttlMs = DEFAULT_INBOUND_DEDUP_TTL_MS
  ) {}

  remember(messageKey: string, eventId?: string): 'eventId' | 'messageId' | null {
    const now = Date.now()
    this.prune(now)

    if (this.entries.has(messageKey)) {
      return 'messageId'
    }

    const normalizedEventId = eventId?.trim() || null
    if (normalizedEventId && this.eventToMessage.has(normalizedEventId)) {
      return 'eventId'
    }

    this.entries.set(messageKey, { receivedAt: now, eventId: normalizedEventId })
    if (normalizedEventId) {
      this.eventToMessage.set(normalizedEventId, messageKey)
    }

    while (this.entries.size > this.limit) {
      const oldestKey = this.entries.keys().next().value
      if (!oldestKey) {
        break
      }
      this.delete(oldestKey)
    }

    return null
  }

  clear(): void {
    this.entries.clear()
    this.eventToMessage.clear()
  }

  private prune(now: number): void {
    for (const [messageKey, entry] of this.entries.entries()) {
      if (now - entry.receivedAt <= this.ttlMs) {
        break
      }
      this.delete(messageKey)
    }
  }

  private delete(messageKey: string): void {
    const entry = this.entries.get(messageKey)
    if (!entry) {
      return
    }

    this.entries.delete(messageKey)
    if (entry.eventId) {
      this.eventToMessage.delete(entry.eventId)
    }
  }
}
