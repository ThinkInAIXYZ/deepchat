import { describe, expect, it } from 'vitest'
import {
  canAttemptMessageJump,
  isSupersededMessageJump,
  shouldRetryMessageJump
} from '@/features/chat-page/model/messageJumpRetry'

describe('shouldRetryMessageJump', () => {
  it('refuses to retry once the user has gestured since the jump started', () => {
    // This is the wheel-stealing case: a retry would re-issue an explicit navigation that the
    // controller accepts unconditionally, overriding the gesture's own cancellation.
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
    // The newer jump clears the retry timers it can see, but the older jump may still be awaiting the
    // DOM and would otherwise register a fresh timer for its own message after that clear.
    expect(isSupersededMessageJump({ jumpSeqAtStart: 7, currentJumpSeq: 8 })).toBe(true)
  })
})
