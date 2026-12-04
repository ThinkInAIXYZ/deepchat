import { describe, expect, it } from 'vitest'

import { createMemoryTopicSuppressionPolicy } from '@/memory/core/directivePolicy'
import { AGENT_MEMORY_DIRECTIVE_TOPIC_MAX_CHARS } from '@shared/types/agent-memory'

describe('memory directive suppression policy', () => {
  it('deduplicates bounded topics and ignores malformed persisted values', () => {
    const policy = createMemoryTopicSuppressionPolicy([
      null,
      '',
      ' Alpha ',
      'alpha',
      'x'.repeat(AGENT_MEMORY_DIRECTIVE_TOPIC_MAX_CHARS + 1)
    ])

    expect(policy.topics).toEqual(['alpha'])
  })
})
