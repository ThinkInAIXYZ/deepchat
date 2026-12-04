import { describe, expect, it } from 'vitest'

import { enabledConfig, makePresenter } from './support/memoryFakes'

describe('MemoryService management pagination', () => {
  it('keeps unavailable lineage sources nullable and rejects isolated or clearing roots', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    for (const [id, agentId] of [
      ['root', 'a'],
      ['visible-parent', 'a'],
      ['hidden-parent', 'a'],
      ['foreign-root', 'other']
    ] as const) {
      repo.insert({ id, agentId, kind: 'semantic', content: id, status: 'embedded' })
    }
    repo.seedSupersededBy('hidden-parent', 'visible-parent')
    repo.insertDerivations([
      {
        agentId: 'a',
        parentMemoryId: 'hidden-parent',
        childMemoryId: 'root',
        derivationKind: 'reflection',
        createdAt: 10
      },
      {
        agentId: 'a',
        parentMemoryId: 'visible-parent',
        childMemoryId: 'root',
        derivationKind: 'merge',
        createdAt: 20
      }
    ])

    expect(presenter.getLineage('a', 'root', 'parents', null, 20)).toEqual({
      items: [
        expect.objectContaining({ memoryId: 'hidden-parent', memory: null }),
        expect.objectContaining({
          memoryId: 'visible-parent',
          memory: expect.objectContaining({ id: 'visible-parent' })
        })
      ],
      nextCursor: null
    })
    expect(presenter.getLineage('a', 'foreign-root', 'parents', null, 20)).toBeNull()
    expect(presenter.getLineage('other', 'root', 'parents', null, 20)).toBeNull()

    const first = presenter.getLineage('a', 'root', 'parents', null, 1)!
    expect(first.items.map((item) => item.memoryId)).toEqual(['hidden-parent'])
    expect(first.nextCursor).toEqual({
      createdAt: 10,
      memoryId: 'hidden-parent',
      derivationKind: 'reflection'
    })
    repo.delete('visible-parent')
    expect(presenter.getLineage('a', 'root', 'parents', first.nextCursor, 1)).toEqual({
      items: [expect.objectContaining({ memoryId: 'visible-parent', memory: null })],
      nextCursor: null
    })

    repo.beginMemoryClear('a', 100)
    const { presenter: clearingPresenter } = makePresenter(enabledConfig, repo)
    expect(clearingPresenter.getLineage('a', 'root', 'parents', null, 20)).toBeNull()
  })

  it('pages only direct reflection impact and preserves sparse-page cursors and isolation', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    for (const [id, agentId] of [
      ['source', 'a'],
      ['hidden', 'a'],
      ['visible', 'a'],
      ['merge-child', 'a'],
      ['grandchild', 'a'],
      ['foreign', 'other']
    ] as const) {
      repo.insert({
        id,
        agentId,
        kind: id === 'source' ? 'semantic' : 'reflection',
        content: id,
        status: 'embedded'
      })
    }
    repo.seedArchived('hidden')
    repo.insertDerivations([
      {
        agentId: 'a',
        parentMemoryId: 'source',
        childMemoryId: 'hidden',
        derivationKind: 'reflection',
        createdAt: 10
      },
      {
        agentId: 'a',
        parentMemoryId: 'source',
        childMemoryId: 'visible',
        derivationKind: 'reflection',
        createdAt: 20
      },
      {
        agentId: 'a',
        parentMemoryId: 'source',
        childMemoryId: 'merge-child',
        derivationKind: 'merge',
        createdAt: 15
      },
      {
        agentId: 'a',
        parentMemoryId: 'visible',
        childMemoryId: 'grandchild',
        derivationKind: 'reflection',
        createdAt: 30
      },
      {
        agentId: 'other',
        parentMemoryId: 'source',
        childMemoryId: 'foreign',
        derivationKind: 'reflection',
        createdAt: 40
      }
    ])

    const first = presenter.getImpact('a', 'source', null, 1)!
    expect(first.items).toEqual([])
    expect(first.nextCursor).toEqual({
      createdAt: 10,
      memoryId: 'hidden',
      derivationKind: 'reflection'
    })
    expect(presenter.getImpact('a', 'source', first.nextCursor, 1)).toEqual({
      items: [
        {
          memory: expect.objectContaining({ id: 'visible' }),
          revision: repo.getById('visible')?.decision_revision
        }
      ],
      nextCursor: null
    })
    expect(presenter.getImpact('other', 'source', null, 20)).toBeNull()
  })
})
