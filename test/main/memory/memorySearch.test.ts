import { describe, expect, it } from 'vitest'

import { enabledConfig, makePresenter } from './support/memoryFakes'

function seed(content: string, id: string) {
  return {
    id,
    agentId: 'deepchat',
    kind: 'semantic' as const,
    content,
    status: 'embedded' as const,
    importance: 0.8
  }
}

describe('MemoryService.searchMemories (read-only facade)', () => {
  it('keeps expired states visible as evidence in management search', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    repo.insert({
      ...seed('the user previously operated redis', 'expired'),
      temporal: {
        temporalKind: 'state',
        validFrom: 0,
        validUntil: 1,
        temporalConfidence: 0.95,
        temporalPrecision: 'exact',
        temporalTimeZone: 'UTC'
      }
    })

    const hits = await presenter.searchMemories('deepchat', 'redis')

    expect(hits.map((hit) => hit.row.id)).toContain('expired')
  })
})
