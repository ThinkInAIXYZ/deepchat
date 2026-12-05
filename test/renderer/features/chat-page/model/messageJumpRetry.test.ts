import { describe, expect, it } from 'vitest'
import {
  canAttemptMessageJump,
  isSupersededMessageJump,
  shouldRetryMessageJump
} from '@/features/chat-page/model/messageJumpRetry'

describe('shouldRetryMessageJump', () => {
  it('refuses to retry once the user has gestured since the jump started', () => {
    expect(
      shouldRetryMessageJump({
        attempt: 0,
        maxAttempts: 8,
        gestureSeqAtStart: 4,
        currentGestureSeq: 5
      })
    ).toBe(false)
  })
})

describe('canAttemptMessageJump', () => {
  it('allows a retry while the user has stayed out of the way', () => {
    expect(canAttemptMessageJump({ attempt: 3, gestureSeqAtStart: 4, currentGestureSeq: 4 })).toBe(
      true
    )
  })
})

describe('isSupersededMessageJump', () => {
  it('stops a jump that a newer one took over', () => {
    expect(isSupersededMessageJump({ jumpSeqAtStart: 7, currentJumpSeq: 8 })).toBe(true)
  })
})
