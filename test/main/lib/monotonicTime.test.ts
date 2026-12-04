import { describe, expect, it } from 'vitest'
import { readMonotonicNow } from '@/lib/monotonicTime'

describe('monotonic time diagnostics', () => {
  it.each([Number.NaN, Number.POSITIVE_INFINITY, -1])(
    'rejects an invalid reading without throwing: %s',
    (value) => {
      expect(readMonotonicNow(() => value)).toBeUndefined()
    }
  )
})
