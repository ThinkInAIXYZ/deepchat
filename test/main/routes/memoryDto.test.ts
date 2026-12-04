import { describe, expect, it } from 'vitest'

import { formatMemorySourceRecordContent, toMemoryItemDto } from '@/memory/routes'
import {
  createEmptyMemoryHealth,
  createEmptyMemoryRuntimeDiagnostics,
  memoryAddRoute,
  memoryApproveDirectiveRoute,
  memoryArchiveRoute,
  memoryCreateDirectiveRoute,
  memoryDeleteDirectiveRoute,
  memoryGetByIdsRoute,
  memoryGetHealthRoute,
  memoryGetLifecycleRoute,
  memoryGetStatusRoute,
  memoryListDirectivesRoute,
  memoryPageRoute,
  memoryRejectDirectiveRoute,
  memoryReindexRoute,
  memoryRestoreRoute,
  memorySearchRoute,
  memoryUpdateRoute
} from '@shared/contracts/routes'
import {
  AGENT_MEMORY_DIRECTIVE_CONTENT_MAX_CHARS,
  AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS,
  MEMORY_MAINTENANCE_BUDGET_STEPS,
  MEMORY_RECALL_LATENCY_STAGES,
  MEMORY_RETRIEVAL_DEGRADATION_CAUSES,
  MEMORY_RETRIEVAL_OUTCOMES,
  MEMORY_RETRIEVAL_PURPOSES
} from '@shared/types/agent-memory'
import { memoryUpdatedEvent } from '@shared/contracts/events/memory.events'
import type { AgentMemoryRow } from '@/memory/types'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import type { MemoryLifecycle } from '@shared/contracts/routes'

function makeRow(overrides: Partial<AgentMemoryRow> = {}): AgentMemoryRow {
  return {
    id: 'm1',
    agent_id: 'agent',
    user_scope: null,
    scope_type: 'agent',
    scope_id: null,
    kind: 'semantic',
    category: null,
    content: 'redis listens on 6379',
    importance: 0.5,
    lifecycle_state: 'active',
    embedding_state: 'ready',
    embedding_id: null,
    embedding_dim: null,
    embedding_model: null,
    source_session: null,
    provenance_key: null,
    is_anchor: 0,
    superseded_by: null,
    created_at: 1000,
    last_accessed: null,
    access_count: 0,
    decay_score: null,
    source_entry_ids: null,
    confidence: null,
    temporal_kind: 'atemporal',
    valid_from: null,
    valid_until: null,
    temporal_confidence: null,
    temporal_precision: null,
    temporal_timezone: null,
    last_consolidated_at: null,
    conflict_state: null,
    conflict_with: null,
    persona_state: null,
    decision_revision: 1,
    ...overrides
  }
}

function makeLifecycleRecall(): NonNullable<MemoryLifecycle['recall']> {
  return {
    weights: { similarity: 0.6, recency: 0.25, importance: 0.15 },
    similarity: 0.3,
    similaritySource: 'baseline',
    recency: 0.8,
    importance: 0.5,
    confidenceFactor: 1,
    importanceFloor: 0.075,
    final: 0.455,
    flooredByImportance: false,
    halfLifeMs: 14 * 24 * 60 * 60 * 1000
  }
}

function makeLifecycle(overrides: Partial<MemoryLifecycle> = {}): MemoryLifecycle {
  return {
    memoryId: 'm1',
    kind: 'semantic',
    status: 'embedded',
    recallable: true,
    decayTier: 'aging',
    recall: makeLifecycleRecall(),
    forget: {
      anchorAt: 1000,
      ageDays: 10,
      halfLifeDays: 45,
      decayScore: 0.8,
      materializedDecay: null,
      materializedStale: true
    },
    archiveEligibility: {
      eligible: false,
      oldEnough: false,
      decayedEnough: false,
      neverAccessed: true,
      active: true,
      exempt: false,
      exemptReasons: [],
      gaps: { daysUntilOldEnough: 80, decayAboveThresholdBy: 0.75 }
    },
    ...overrides
  }
}

describe('toMemoryItemDto sourceEntryIds passthrough', () => {
  it('enforces temporal persistence invariants on management and search DTOs', () => {
    const atemporal = toMemoryItemDto(makeRow())
    const temporal = {
      ...atemporal,
      temporalKind: 'state' as const,
      validFrom: 100,
      validUntil: 200,
      temporalConfidence: 0.9,
      temporalPrecision: 'exact' as const,
      temporalTimeZone: 'UTC'
    }

    expect(memoryPageRoute.output.safeParse({ items: [temporal], nextCursor: null }).success).toBe(
      true
    )
    expect(
      memorySearchRoute.output.safeParse({ results: [{ ...temporal, score: 0.8 }] }).success
    ).toBe(true)

    const malformed = [
      { ...atemporal, validFrom: 100 },
      { ...temporal, temporalConfidence: null },
      { ...temporal, temporalPrecision: null },
      { ...temporal, temporalTimeZone: null },
      { ...temporal, temporalTimeZone: '' },
      { ...temporal, temporalTimeZone: ' UTC ' },
      { ...temporal, validFrom: 200, validUntil: 200 },
      { ...temporal, validFrom: 300, validUntil: 200 }
    ]
    for (const memory of malformed) {
      expect(memoryPageRoute.output.safeParse({ items: [memory], nextCursor: null }).success).toBe(
        false
      )
      expect(
        memorySearchRoute.output.safeParse({ results: [{ ...memory, score: 0.8 }] }).success
      ).toBe(false)
    }
  })

  it('projects pre-migration row shapes as atemporal', () => {
    const {
      temporal_kind: _temporalKind,
      valid_from: _validFrom,
      valid_until: _validUntil,
      temporal_confidence: _temporalConfidence,
      temporal_precision: _temporalPrecision,
      temporal_timezone: _temporalTimeZone,
      ...legacyRow
    } = makeRow()

    expect(toMemoryItemDto(legacyRow as unknown as AgentMemoryRow)).toMatchObject({
      temporalKind: 'atemporal',
      validFrom: null,
      validUntil: null,
      temporalConfidence: null,
      temporalPrecision: null,
      temporalTimeZone: null
    })
  })
})

describe('memory.page route contract', () => {
  it('rejects malformed, unsupported, and oversized cursors instead of returning page one', () => {
    const unsupported = Buffer.from(
      JSON.stringify({ v: 2, createdAt: 1000, id: 'm1' }),
      'utf8'
    ).toString('base64url')
    const unsafeTimestamp = Buffer.from(
      JSON.stringify({ v: 1, createdAt: Number.MAX_SAFE_INTEGER + 1, id: 'm1' }),
      'utf8'
    ).toString('base64url')
    for (const cursor of ['not+base64', unsupported, unsafeTimestamp, 'a'.repeat(2049)]) {
      expect(memoryPageRoute.input.safeParse({ agentId: 'deepchat', cursor }).success).toBe(false)
    }
    expect(memoryPageRoute.input.safeParse({ agentId: 'deepchat', limit: 101 }).success).toBe(false)
  })
})

describe('memory.restore route contract round-trip', () => {
  it('round-trips a valid restore input and output', () => {
    const input = memoryRestoreRoute.input.parse({ agentId: 'deepchat-abc123', memoryId: 'mem-1' })
    expect(input).toEqual({ agentId: 'deepchat-abc123', memoryId: 'mem-1' })
    expect(memoryRestoreRoute.output.parse({ action: 'applied' })).toEqual({ action: 'applied' })
    expect(
      memoryRestoreRoute.output.parse({ action: 'rejected', reason: 'invalid-state' })
    ).toEqual({ action: 'rejected', reason: 'invalid-state' })
    expect(
      memoryRestoreRoute.output.safeParse({ action: 'rejected', reason: 'unexpected' }).success
    ).toBe(false)
  })
})

describe('memory.reindex route contract', () => {
  it('round-trips the reindex request and started response', () => {
    expect(memoryReindexRoute.input.parse({ agentId: 'deepchat-abc123' })).toEqual({
      agentId: 'deepchat-abc123'
    })
    expect(memoryReindexRoute.output.parse({ started: true })).toEqual({ started: true })
    expect(memoryReindexRoute.output.parse({ started: false })).toEqual({ started: false })
  })
})

describe('memory.getHealth route contract', () => {
  it('keeps runtime required, enum-complete, and free of unknown sensitive fields', () => {
    const runtime = createEmptyMemoryRuntimeDiagnostics()
    expect(Object.keys(runtime.agent.retrieval)).toEqual(MEMORY_RETRIEVAL_PURPOSES)
    expect(Object.keys(runtime.agent.retrieval.recall.latencyMs)).toEqual(
      MEMORY_RECALL_LATENCY_STAGES
    )
    expect(Object.keys(runtime.agent.retrieval.recall.outcomeCounts)).toEqual(
      MEMORY_RETRIEVAL_OUTCOMES
    )
    expect(Object.keys(runtime.agent.retrieval.recall.degradationCounts)).toEqual(
      MEMORY_RETRIEVAL_DEGRADATION_CAUSES
    )
    expect(runtime.agent.queryEmbeddingCircuit).toEqual({
      state: 'closed',
      failures: 0,
      openCount: 0,
      skipped: 0
    })
    expect(Object.keys(runtime.agent.maintenance.budgetDeniedByStep)).toEqual(
      MEMORY_MAINTENANCE_BUDGET_STEPS
    )

    const healthWithoutRuntime = { ...createEmptyMemoryHealth() } as Record<string, unknown>
    delete healthWithoutRuntime.runtime
    expect(memoryGetHealthRoute.output.safeParse({ health: healthWithoutRuntime }).success).toBe(
      false
    )

    const marker = 'fixture-secret-marker'
    const parsed = memoryGetHealthRoute.output.parse({
      health: {
        ...createEmptyMemoryHealth(),
        runtime: {
          ...runtime,
          query: marker,
          process: { ...runtime.process, providerResponse: marker }
        }
      }
    })
    expect(JSON.stringify(parsed)).not.toContain(marker)
  })
})

describe('memory.getLifecycle route contract', () => {
  it('rejects lifecycle outputs that violate public lifecycle invariants', () => {
    const workingLifecycle = { ...makeLifecycle(), kind: 'working' }

    expect(memoryGetLifecycleRoute.output.safeParse({ lifecycle: workingLifecycle }).success).toBe(
      false
    )
    expect(
      memoryGetLifecycleRoute.output.safeParse({
        lifecycle: makeLifecycle({ kind: 'semantic', recall: null })
      }).success
    ).toBe(false)
    expect(
      memoryGetLifecycleRoute.output.safeParse({
        lifecycle: makeLifecycle({ kind: 'persona', recall: makeLifecycleRecall() })
      }).success
    ).toBe(false)
    expect(
      memoryGetLifecycleRoute.output.safeParse({
        lifecycle: makeLifecycle({ kind: 'persona', recall: null })
      }).success
    ).toBe(true)
  })
})

describe('memory.search route contract', () => {
  it('carries the retrieval score and source flags on a projected memory row', () => {
    const result = {
      ...toMemoryItemDto(makeRow({ id: 'm1' })),
      score: 0.83,
      sources: { fts: true },
      similarity: 0.42
    }
    const parsed = memorySearchRoute.output.parse({ results: [result] })
    expect(parsed.results[0].id).toBe('m1')
    expect(parsed.results[0].score).toBe(0.83)
    expect(parsed.results[0].sources).toEqual({ fts: true })
    expect(parsed.results[0].similarity).toBe(0.42)
    expect(
      memorySearchRoute.output.safeParse({
        results: [{ ...result, scopeType: 'session', scopeId: null }]
      }).success
    ).toBe(false)
    expect(
      memorySearchRoute.output.safeParse({
        results: [{ ...result, scopeType: 'session', scopeId: ' session-1 ' }]
      }).success
    ).toBe(false)
  })
})

describe('memory.add route contract', () => {
  it('round-trips input with optional kind/importance and rejects bad agentId or empty content', () => {
    expect(memoryAddRoute.input.parse({ agentId: 'deepchat', content: 'redis on 6379' })).toEqual({
      agentId: 'deepchat',
      content: 'redis on 6379'
    })
    const full = memoryAddRoute.input.parse({
      agentId: 'deepchat',
      content: 'redis on 6379',
      kind: 'episodic',
      category: 'project_fact',
      importance: 0.8,
      sessionId: 'session-1',
      scope: { type: 'project', id: ' project-1 ' }
    })
    expect(full.kind).toBe('episodic')
    expect(full.category).toBe('project_fact')
    expect(full.importance).toBe(0.8)
    expect(full.sessionId).toBe('session-1')
    expect(full.scope).toEqual({ type: 'project', id: 'project-1' })
    expect(memoryAddRoute.input.safeParse({ agentId: 'has space', content: 'x' }).success).toBe(
      false
    )
    expect(memoryAddRoute.input.safeParse({ agentId: 'deepchat', content: '' }).success).toBe(false)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: 'x',
        scope: { type: 'agent', id: 'unexpected' }
      }).success
    ).toBe(false)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: 'x',
        scope: { type: 'session', id: ' ' }
      }).success
    ).toBe(false)
    expect(
      memoryAddRoute.input.safeParse({ agentId: 'deepchat', content: 'x', importance: 2 }).success
    ).toBe(false)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: 'x'.repeat(AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS)
      }).success
    ).toBe(true)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: 'x'.repeat(AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS + 1)
      }).success
    ).toBe(false)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: '😀'.repeat(AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS)
      }).success
    ).toBe(true)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: '😀'.repeat(AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS + 1)
      }).success
    ).toBe(false)
    expect(
      memoryAddRoute.input.safeParse({
        agentId: 'deepchat',
        content: 'x',
        category: 'unknown'
      }).success
    ).toBe(false)
  })
})

describe('memory.update route contract', () => {
  it('round-trips editable patches and rejects empty patches', () => {
    expect(
      memoryUpdateRoute.input.parse({
        agentId: 'deepchat',
        memoryId: 'm1',
        patch: { content: 'redis on 6379', category: null, importance: 0.2 }
      })
    ).toEqual({
      agentId: 'deepchat',
      memoryId: 'm1',
      patch: { content: 'redis on 6379', category: null, importance: 0.2 }
    })
    expect(
      memoryUpdateRoute.input.safeParse({ agentId: 'deepchat', memoryId: 'm1', patch: {} }).success
    ).toBe(false)
    expect(
      memoryUpdateRoute.input.safeParse({
        agentId: 'deepchat',
        memoryId: 'm1',
        patch: { content: 'x'.repeat(AGENT_MEMORY_MANUAL_CONTENT_MAX_CHARS + 1) }
      }).success
    ).toBe(false)
    expect(
      memoryUpdateRoute.output.parse({
        result: { action: 'noop', reason: 'content-too-large' }
      }).result.reason
    ).toBe('content-too-large')
    expect(
      memoryUpdateRoute.input.safeParse({
        agentId: 'bad/id',
        memoryId: 'm1',
        patch: { importance: 0.2 }
      }).success
    ).toBe(false)
    expect(
      memoryUpdateRoute.input.safeParse({
        agentId: 'deepchat',
        memoryId: 'm1',
        patch: { category: 'unknown' }
      }).success
    ).toBe(false)
    expect(
      memoryUpdateRoute.input.parse({
        agentId: 'deepchat',
        memoryId: 'm1',
        patch: { content: '' }
      }).patch.content
    ).toBe('')
  })
})

describe('memory.getStatus route contract', () => {
  it('requires the extended visible-count fields', () => {
    const status = {
      total: 3,
      pendingEmbedding: 1,
      hasPersona: true,
      activeMemoryCount: 3,
      archivedMemoryCount: 2,
      conflictCount: 1,
      personaDraftCount: 1,
      personaVersionCount: 4,
      directiveDraftCount: 2,
      activeDirectiveCount: 3,
      reindexing: false
    }

    expect(memoryGetStatusRoute.output.parse({ status }).status).toEqual(status)
    expect(
      memoryGetStatusRoute.output.parse({
        status: {
          total: 3,
          pendingEmbedding: 1,
          hasPersona: true,
          activeMemoryCount: 3,
          archivedMemoryCount: 2,
          conflictCount: 1,
          personaDraftCount: 1,
          personaVersionCount: 4,
          reindexing: false
        }
      }).status
    ).toMatchObject({ directiveDraftCount: 0, activeDirectiveCount: 0 })
    expect(
      memoryGetStatusRoute.output.safeParse({
        status: { total: 3, pendingEmbedding: 1, hasPersona: true }
      }).success
    ).toBe(false)
  })
})

describe('memory.getByIds route contract', () => {
  it('round-trips input and rejects oversized batches', () => {
    expect(
      memoryGetByIdsRoute.input.parse({ agentId: 'deepchat', memoryIds: ['m2', 'm1'] })
    ).toEqual({
      agentId: 'deepchat',
      memoryIds: ['m2', 'm1']
    })
    expect(
      memoryGetByIdsRoute.input.safeParse({ agentId: 'deepchat', memoryIds: [] }).success
    ).toBe(false)
    expect(
      memoryGetByIdsRoute.input.safeParse({
        agentId: 'deepchat',
        memoryIds: Array.from({ length: 51 }, (_, index) => `m${index}`)
      }).success
    ).toBe(false)
    expect(
      memoryGetByIdsRoute.output.parse({
        memories: [toMemoryItemDto(makeRow({ id: 'm1', lifecycle_state: 'archived' }))]
      }).memories[0].status
    ).toBe('archived')
  })
})

describe('memory.archive route contract', () => {
  it('round-trips archive input and output', () => {
    expect(memoryArchiveRoute.input.parse({ agentId: 'deepchat', memoryId: 'm1' })).toEqual({
      agentId: 'deepchat',
      memoryId: 'm1'
    })
    expect(memoryArchiveRoute.output.parse({ action: 'applied' })).toEqual({ action: 'applied' })
    expect(memoryArchiveRoute.output.parse({ action: 'rejected', reason: 'not-found' })).toEqual({
      action: 'rejected',
      reason: 'not-found'
    })
    expect(memoryArchiveRoute.input.safeParse({ agentId: 'bad/id', memoryId: 'm1' }).success).toBe(
      false
    )
  })
})

describe('memory directive route contracts', () => {
  it('enforces closed directive inputs and bounded identifiers', () => {
    expect(
      memoryCreateDirectiveRoute.input.parse({
        agentId: 'deepchat',
        directive: {
          kind: 'suppress_topic',
          content: 'Do not mention Project Saffron.',
          topic: 'Project Saffron'
        }
      })
    ).toEqual({
      agentId: 'deepchat',
      directive: {
        kind: 'suppress_topic',
        content: 'Do not mention Project Saffron.',
        topic: 'Project Saffron'
      }
    })
    expect(
      memoryCreateDirectiveRoute.input.safeParse({
        agentId: 'deepchat',
        directive: {
          kind: 'instruction',
          content: '😀'.repeat(AGENT_MEMORY_DIRECTIVE_CONTENT_MAX_CHARS)
        }
      }).success
    ).toBe(true)
    expect(
      memoryCreateDirectiveRoute.input.safeParse({
        agentId: 'deepchat',
        directive: { kind: 'instruction', content: 'Be concise.', topic: 'unexpected' }
      }).success
    ).toBe(false)
    expect(
      memoryCreateDirectiveRoute.input.safeParse({
        agentId: 'deepchat',
        directive: { kind: 'suppress_topic', content: 'Hide it.' }
      }).success
    ).toBe(false)
    expect(
      memoryCreateDirectiveRoute.input.safeParse({
        agentId: 'deepchat',
        directive: {
          kind: 'instruction',
          content: '😀'.repeat(AGENT_MEMORY_DIRECTIVE_CONTENT_MAX_CHARS + 1)
        }
      }).success
    ).toBe(false)
    expect(
      memoryListDirectivesRoute.input.parse({
        agentId: 'deepchat',
        statuses: ['draft', 'active']
      })
    ).toEqual({ agentId: 'deepchat', statuses: ['draft', 'active'], limit: 200 })
    for (const route of [
      memoryApproveDirectiveRoute,
      memoryRejectDirectiveRoute,
      memoryDeleteDirectiveRoute
    ]) {
      expect(
        route.input.safeParse({ agentId: 'deepchat', directiveId: 'x'.repeat(129) }).success
      ).toBe(false)
    }
  })
})

describe('memory.updated event contract', () => {
  it('keeps createdIds optional and capped at the memory detail batch limit', () => {
    expect(
      memoryUpdatedEvent.payload.parse({
        agentId: 'deepchat',
        reason: 'extract',
        version: 1000
      })
    ).toEqual({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1000
    })

    expect(
      memoryUpdatedEvent.payload.safeParse({
        agentId: 'deepchat',
        reason: 'extract',
        version: 1000,
        memoryId: 'm1',
        sessionId: 'session-1',
        createdIds: Array.from({ length: 50 }, (_, index) => `m${index}`)
      }).success
    ).toBe(true)

    expect(
      memoryUpdatedEvent.payload.safeParse({
        agentId: 'deepchat',
        reason: 'extract',
        version: 1000,
        createdIds: Array.from({ length: 51 }, (_, index) => `m${index}`)
      }).success
    ).toBe(false)
  })
})

describe('formatMemorySourceRecordContent', () => {
  const record = (role: ChatMessageRecord['role'], content: string): ChatMessageRecord => ({
    id: 'msg-1',
    sessionId: 's',
    role,
    content,
    createdAt: 1000,
    updatedAt: 1000,
    status: 'sent',
    orderSeq: 1,
    isContextEdge: 0,
    metadata: null
  })

  it('returns readable text for user and assistant JSON records', () => {
    expect(formatMemorySourceRecordContent(record('user', JSON.stringify({ text: 'hello' })))).toBe(
      'hello'
    )
    expect(
      formatMemorySourceRecordContent(
        record(
          'assistant',
          JSON.stringify([
            { type: 'content', content: 'answer body' },
            { type: 'reasoning', text: 'reasoning note' },
            { type: 'reasoning_content', content: 'reasoning block' },
            { reasoning_content: 'legacy reasoning field' },
            { type: 'tool_call', content: '{"raw":true}' }
          ])
        )
      )
    ).toBe('answer body')
  })

  it('returns empty text for malformed or unsupported records', () => {
    expect(formatMemorySourceRecordContent(record('user', '{bad json'))).toBe('')
    expect(
      formatMemorySourceRecordContent(record('assistant', JSON.stringify({ tool: true })))
    ).toBe('')
  })
})
