import { describe, expect, it } from 'vitest'

import { createFakeRepository } from './support/memoryFakes'

describe('memory repository fakes', () => {
  it('matches durable lineage and generation-checked dirty work behavior', () => {
    const repo = createFakeRepository()
    const parent = repo.insert({
      id: 'parent',
      agentId: 'a',
      kind: 'semantic',
      content: 'source claim',
      status: 'embedded',
      createdAt: 1_000
    })
    repo.insert({
      id: 'child',
      agentId: 'a',
      kind: 'reflection',
      content: 'derived claim',
      createdAt: 1_100
    })
    const edge = {
      agentId: 'a',
      parentMemoryId: parent.id,
      childMemoryId: 'child',
      derivationKind: 'reflection' as const,
      createdAt: 1_100
    }

    expect(
      repo.insertDerivations([
        edge,
        edge,
        {
          ...edge,
          parentMemoryId: 'child'
        }
      ])
    ).toBe(1)
    expect(repo.listDerivationsByChild('a', 'child')).toHaveLength(1)
    const staleSeed = repo.listDirtySeeds('a', 10)[0]
    expect(
      repo.updateUserMetadataIfRevision({
        agentId: 'a',
        id: parent.id,
        expectedRevision: parent.decision_revision,
        importance: 0.9,
        lastAccessedAt: 2_000
      })
    ).toBe(true)
    const currentSeed = repo.listDirtySeeds('a', 10).find((seed) => seed.memoryId === parent.id)!
    expect(currentSeed.generation).toBe(staleSeed.generation + 1)
    expect(repo.deferDirtySeeds('a', [staleSeed], 2_500)).toBe(0)
    expect(repo.deferDirtySeeds('a', [currentSeed], 2_500)).toBe(1)
    expect(repo.listDirtySeeds('a', 10).find((seed) => seed.memoryId === parent.id)).toEqual({
      ...currentSeed,
      enqueuedAt: 2_500
    })
    expect(repo.settleDirtySeeds('a', [staleSeed])).toBe(0)
    expect(repo.settleDirtySeeds('a', [currentSeed])).toBe(1)

    repo.delete(parent.id)
    expect(repo.listDerivationsByParent('a', parent.id)).toHaveLength(1)
    expect(repo.countDirtySeeds('a')).toBe(2)
    expect(repo.retireAgentMemoryNamespace('a')).toBe(1)
    expect(repo.listDerivationsByChild('a', 'child')).toEqual([])
    expect(repo.countDirtySeeds('a')).toBe(0)
  })
})
