import { describe, expect, it, vi } from 'vitest'

import { buildMemoryProvenanceKey } from '@/memory/core/scoring'
import type { AgentMemoryRow, MemoryTemporalMetadata } from '@/memory/domain/types'
import { type AgentMemoryCategory } from '@shared/types/agent-memory'
import { enabledConfig, makePresenter, type FakeRepository } from './support/memoryFakes'

function insertMemory(
  repo: FakeRepository,
  input: {
    id: string
    content: string
    status?: AgentMemoryRow['status']
    category?: AgentMemoryCategory | null
    importance?: number
    provenanceKey?: string | null
    supersededBy?: string | null
    conflictState?: 'challenged' | null
    conflictWith?: string | null
    temporal?: MemoryTemporalMetadata
  }
) {
  repo.insert({
    id: input.id,
    agentId: 'deepchat',
    kind: 'semantic',
    content: input.content,
    category: input.category ?? null,
    importance: input.importance ?? 0.5,
    status: input.status ?? 'embedded',
    provenanceKey: input.provenanceKey ?? null,
    conflictWith: input.conflictWith ?? null,
    temporal: input.temporal
  })
  if (input.supersededBy !== undefined) repo.seedSupersededBy(input.id, input.supersededBy)
  if (input.conflictState !== undefined) repo.seedConflictState(input.id, input.conflictState)
}

describe('MemoryService.updateMemory', () => {
  it('folds into a live duplicate and applies exact metadata to the surviving row', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const duplicateKey = buildMemoryProvenanceKey('deepchat', 'semantic', 'user likes valkey')
    insertMemory(repo, {
      id: 'old',
      content: 'user likes redis',
      category: 'user_preference',
      importance: 0.8
    })
    insertMemory(repo, {
      id: 'owner',
      content: 'user likes valkey',
      category: 'project_fact',
      importance: 0.9,
      provenanceKey: duplicateKey
    })

    const result = presenter.updateMemory('deepchat', 'old', {
      content: 'user likes valkey',
      category: null,
      importance: 0.1
    })

    expect(result).toEqual({ action: 'folded', memoryId: 'owner', supersededId: 'old' })
    expect(repo.getById('old')?.superseded_by).toBe('owner')
    expect(repo.getById('owner')).toMatchObject({ category: null, importance: 0.1 })
    expect(repo.listDerivationsByChild('deepchat', 'owner')).toEqual([
      expect.objectContaining({
        parent_memory_id: 'old',
        child_memory_id: 'owner',
        derivation_kind: 'manual_edit'
      })
    ])
    expect(repo.listByAgent('deepchat', { includeSuperseded: true }).map((row) => row.id)).toEqual([
      'old',
      'owner'
    ])
  })

  it('folds into a live duplicate without overwriting metadata fields the patch omitted', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const duplicateKey = buildMemoryProvenanceKey('deepchat', 'semantic', 'user likes valkey')
    insertMemory(repo, {
      id: 'owner',
      content: 'user likes valkey',
      category: 'project_fact',
      importance: 0.9,
      provenanceKey: duplicateKey
    })
    insertMemory(repo, {
      id: 'edited',
      content: 'user likes redis',
      category: 'user_preference',
      importance: 0.5,
      temporal: {
        temporalKind: 'state',
        validFrom: 100,
        validUntil: 200,
        temporalConfidence: 0.8,
        temporalPrecision: 'exact',
        temporalTimeZone: 'UTC'
      }
    })

    const result = presenter.updateMemory('deepchat', 'edited', {
      content: 'user likes valkey'
    })

    expect(result).toEqual({ action: 'folded', memoryId: 'owner', supersededId: 'edited' })
    expect(repo.getById('edited')?.superseded_by).toBe('owner')
    expect(repo.getById('owner')).toMatchObject({
      content: 'user likes valkey',
      category: 'project_fact',
      importance: 0.9,
      temporal_kind: 'state',
      valid_from: 100,
      valid_until: 200,
      temporal_confidence: 0.8
    })
  })

  it('recovers from a concurrent-insert race with the same fold semantics as the primary path', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const duplicateKey = buildMemoryProvenanceKey('deepchat', 'semantic', 'user likes valkey')
    insertMemory(repo, {
      id: 'owner',
      content: 'user likes valkey',
      category: 'project_fact',
      importance: 0.9,
      provenanceKey: duplicateKey
    })
    insertMemory(repo, {
      id: 'edited',
      content: 'user likes redis',
      category: 'user_preference',
      importance: 0.5
    })

    // Simulate a concurrently-inserted owner: the primary provenance lookup misses it (pretends no
    // owner existed yet), so the code proceeds to insertMemory, which hits the real UNIQUE constraint
    // and falls back to the recovery branch's own lookup, which sees the real owner.
    const original = repo.getByProvenanceKey.bind(repo)
    const spy = vi
      .spyOn(repo, 'getByProvenanceKey')
      .mockImplementationOnce(() => undefined)
      .mockImplementation((agentId: string, key: string) => original(agentId, key))

    const result = presenter.updateMemory('deepchat', 'edited', {
      content: 'user likes valkey'
    })

    expect(result).toEqual({ action: 'folded', memoryId: 'owner', supersededId: 'edited' })
    expect(repo.getById('edited')?.superseded_by).toBe('owner')
    expect(repo.getById('owner')).toMatchObject({
      content: 'user likes valkey',
      category: 'project_fact',
      importance: 0.9
    })

    spy.mockRestore()
  })
})
