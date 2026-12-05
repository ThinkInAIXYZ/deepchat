export function canAttemptMessageJump(input: {
  attempt: number
  gestureSeqAtStart: number
  currentGestureSeq: number
}): boolean {
  return input.attempt === 0 || input.currentGestureSeq === input.gestureSeqAtStart
}

export function shouldRetryMessageJump(input: {
  attempt: number
  maxAttempts: number
  gestureSeqAtStart: number
  currentGestureSeq: number
}): boolean {
  if (input.attempt >= input.maxAttempts) return false
  return input.currentGestureSeq === input.gestureSeqAtStart
}

export function isSupersededMessageJump(input: {
  jumpSeqAtStart: number
  currentJumpSeq: number
}): boolean {
  return input.currentJumpSeq !== input.jumpSeqAtStart
}
