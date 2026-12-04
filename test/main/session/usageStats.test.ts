import { describe, expect, it } from 'vitest'
import { buildCompactionUsageStatsRecord } from '../../../src/main/session/usageStats'

describe('usageStats', () => {
  it('scopes compaction projection identities to their session', () => {
    const event = {
      schemaVersion: 1 as const,
      compactionMessageId: 'message-1',
      compactionAttemptId: 'attempt-1',
      providerCallId: 'call-1',
      callSeq: 1,
      providerId: 'openai',
      modelId: 'gpt-5',
      status: 'completed' as const,
      usage: { inputTokens: 100, outputTokens: 20, totalTokens: 120 },
      startedAt: 10,
      completedAt: 20
    }

    const first = buildCompactionUsageStatsRecord({
      sessionId: 'session-1',
      event,
      source: 'live'
    })
    const second = buildCompactionUsageStatsRecord({
      sessionId: 'session-2',
      event,
      source: 'live'
    })

    expect(first.usageId).toBe('compaction:session-1:attempt-1:call-1')
    expect(second.usageId).toBe('compaction:session-2:attempt-1:call-1')
    expect(second.usageId).not.toBe(first.usageId)
  })
})
