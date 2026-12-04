import { describe, expect, it } from 'vitest'

import {
  parseAgentMemorySourceEntryIds,
  serializeAgentMemorySourceEntryIds
} from '@shared/lib/agentMemoryLineage'

describe('agent memory lineage codec', () => {
  it('returns null for malformed or empty lineage', () => {
    expect(parseAgentMemorySourceEntryIds(null)).toBeNull()
    expect(parseAgentMemorySourceEntryIds('not-json')).toBeNull()
    expect(parseAgentMemorySourceEntryIds('{}')).toBeNull()
    expect(parseAgentMemorySourceEntryIds('[-1,"x"]')).toBeNull()
    expect(serializeAgentMemorySourceEntryIds([])).toBeNull()
  })
})

it('round-trips immutable native evidence views with full u64 precision alongside legacy references', () => {
  const source = {
    kind: 'dim',
    sessionId: 'native',
    branchId: 'main',
    through: '18446744073709551615',
    messageId: 'message'
  }
  const payload = serializeAgentMemorySourceEntryIds([
    7,
    source,
    { ...source },
    { ...source, through: '18446744073709551616' },
    { ...source, through: '01' }
  ])
  expect(parseAgentMemorySourceEntryIds(payload)).toEqual([7, source])
})
