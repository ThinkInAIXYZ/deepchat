import { describe, expect, it } from 'vitest'
import {
  buildTapeProviderAttemptEvent,
  parseTapeProviderAttemptEvent
} from '@/tape/domain/providerAttempt'
import type { DeepChatTapeEntryRow } from '@/tape/domain/entry'

function completedAttempt() {
  return buildTapeProviderAttemptEvent({
    sessionId: 'session-1',
    messageId: 'message-1',
    logicalRound: 1,
    requestSeq: 1,
    physicalAttempt: 1,
    requestOrigin: 'chat',
    attemptOrigin: 'initial',
    providerId: 'provider-1',
    modelId: 'model-1',
    status: 'completed',
    stopReason: 'complete',
    failureClassification: null,
    retryDecision: 'none',
    httpStatus: null,
    errorCode: null,
    retryDelayMs: null,
    usage: {
      inputTokens: 1_001,
      outputTokens: 1,
      totalTokens: 1_002,
      cacheReadTokens: 900
    },
    contextPressure: {
      kind: 'successful_prompt_overflow',
      contextWindowTokens: 1_000,
      thresholdTokens: 1_000
    }
  })
}

function row(data: Record<string, unknown>): DeepChatTapeEntryRow {
  return {
    session_id: 'session-1',
    entry_id: 1,
    kind: 'event',
    name: 'provider/attempt_completed',
    source_type: 'runtime_event',
    source_id: 'message-1',
    source_seq: 1,
    provenance_key: 'provider-attempt:session-1:message-1:1:1',
    payload_json: JSON.stringify({ name: 'provider/attempt_completed', data }),
    meta_json: '{}',
    created_at: 1
  }
}

describe('provider attempt context pressure', () => {
  it.each([
    { contextPressure: undefined },
    { contextPressure: { kind: 'unknown', contextWindowTokens: 1_000, thresholdTokens: 1_000 } },
    {
      contextPressure: {
        kind: 'successful_prompt_overflow',
        contextWindowTokens: 0,
        thresholdTokens: 1_000
      }
    },
    {
      contextPressure: {
        kind: 'successful_prompt_overflow',
        contextWindowTokens: 1_000,
        thresholdTokens: 999
      }
    }
  ])(
    'ignores malformed schema v3 pressure data without discarding the attempt: %#',
    ({ contextPressure }) => {
      const malformed = { ...completedAttempt() } as Record<string, unknown>
      if (contextPressure === undefined) {
        delete malformed.contextPressure
      } else {
        malformed.contextPressure = contextPressure
      }

      expect(parseTapeProviderAttemptEvent(row(malformed))).toEqual({
        ...malformed,
        contextPressure: null
      })
    }
  )
})
