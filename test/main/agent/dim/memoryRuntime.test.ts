import { expect, it } from 'vitest'
import type { SessionDatabase } from '@/session/data/database'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import type { MemoryRuntimePort } from '@/memory/injection'
import { createDimMemoryRuntime } from '@/agent/dim/memoryRuntime'
import { DimProductContext } from '@/agent/dim/productContext'
import type { DimContent } from '@/agent/dim/content'
import type { DimProductContextRequest } from '@/agent/dim/productGateway'

const binding: DimSessionBinding = {
  sessionId: 'desktop',
  dimSessionId: 'native-parent',
  branchId: 'main',
  generation: 1,
  cursor: '0',
  nextOrderSeq: 1,
  status: 'idle',
  activeTurnId: null,
  assistantMessageId: null
}

/** A root read that the test can hold open while the memory state changes. */
type Gate = { started: () => void; wait: Promise<void> }

function gate(): { gate: Gate; release: () => void; reading: Promise<void> } {
  let started!: () => void
  let release!: () => void
  const reading = new Promise<void>((resolve) => {
    started = resolve
  })
  const wait = new Promise<void>((resolve) => {
    release = resolve
  })
  return { gate: { started, wait }, release, reading }
}

/**
 * Stands in for `MemoryService`: retrieval always answers from the current store, so the desktop
 * context sees exactly what the memory domain holds at the moment of each request.
 */
function fixture(hold?: Gate) {
  const state = {
    enabled: true,
    agentDisabled: false,
    memories: [{ id: 'm1', content: 'remembered preference' }],
    directive: 'keep the answer short'
  }
  const port = {
    isEnabled: () => state.enabled,
    captureExecutionToken: (agentId: string) => ({ agentId, generation: 0 }),
    canContinueExecution: () => state.enabled,
    getInjectionTokenBudget: () => 4000,
    buildInjection: async () =>
      state.enabled && state.memories.length
        ? {
            payload: {
              selfModel: null,
              memories: state.memories.map((memory) => ({
                id: memory.id,
                kind: 'episodic' as const,
                content: memory.content
              }))
            },
            manifest: {
              policyVersion: 1,
              selected: state.memories.map((memory) => ({
                id: memory.id,
                kind: 'episodic' as const
              })),
              dropped: [],
              tokenBudget: 4000,
              estimatedTokens: 20
            }
          }
        : null,
    buildDirectiveContribution: () => ({
      content: state.enabled ? state.directive : null,
      manifest: null,
      anchorEntryId: null
    }),
    recordInjectionAccess: () => {},
    extractAndStore: async () => ({ ok: true, createdIds: [] }),
    maybeReflect: async () => null,
    maybeEvolvePersona: async () => null
  } as unknown as MemoryRuntimePort
  const database = {
    dimSessionBindingsTable: {
      get: () => binding,
      getByNative: (nativeId: string) => (nativeId === binding.dimSessionId ? binding : undefined)
    },
    deepchatSessionsTable: { get: () => ({ provider_id: 'provider', model_id: 'model' }) },
    dimScopeChangesTable: { get: () => undefined }
  } as unknown as SessionDatabase
  const runtime = createDimMemoryRuntime({
    database,
    // The audit anchor is the only native call this path makes; it has no memory content.
    host: { start: async () => ({ call: async () => ({ entryId: null }) }) } as never,
    port,
    identity: { getAgentId: () => 'agent', getSessionKind: () => null },
    transcript: { getNextOrderSeq: () => 1, getMessagesUpToOrderSeq: () => [] },
    cursors: {
      getMemoryCursorOrderSeq: () => null,
      updateMemoryCursorOrderSeq: () => {},
      rewindMemoryCursorOrderSeq: () => {}
    }
  })
  let last: DimProductContextRequest | null = null
  const context = new DimProductContext({
    database,
    content: {
      latest: (async () => ({
        through: last?.through ?? '0',
        event: {
          id: 'event',
          sequence: last?.through ?? '0',
          create_at: 1,
          type: 'model',
          name: 'start',
          data: { turn_id: last?.turnId, request_id: last?.requestId }
        }
      })) as DimContent['latest']
    },
    // Only the Agent is gated here; memory has its own enabled state.
    authorize: () => {
      if (state.agentDisabled) throw new Error('Desktop agent is unavailable')
    },
    // Skill and hook contributions, published before the root read, exactly like the real ones.
    prepare: async () => ({
      messages: [{ role: 'user' as const, content: 'skills context' }],
      receipts: [{ kind: 'skill', name: 'published' }]
    }),
    memory: (scope, request, signal) => runtime.contribute(scope, request, signal),
    ownedPaths: async () => {
      if (!hold) return []
      hold.started()
      await hold.wait
      return []
    }
  })
  const prepare = (request: DimProductContextRequest) => {
    last = request
    return context.prepare(request, new AbortController().signal)
  }
  return { prepare, state }
}

const request = {
  sessionId: 'native-parent',
  turnId: 'turn-1',
  requestId: 'request-1',
  through: '1',
  providerId: 'provider',
  modelId: 'model',
  query: 'question'
}

const next = (index: number) => ({
  ...request,
  requestId: `request-${index}`,
  through: String(index)
})

const text = (reply: { messages: Array<{ content: string }> }) =>
  reply.messages.map((message) => message.content).join('\n')

it('keeps one turn stably injected and applies a revoked memory to the next request', async () => {
  const { prepare, state } = fixture()
  const first = await prepare(request)
  expect(text(first)).toContain('remembered preference')
  expect(text(first)).toContain('keep the answer short')
  expect(first.receipts).toHaveLength(2)

  // The same turn and the same accepted input see the same block, which is what keeps the
  // outbound prefix byte-identical between tool steps.
  expect(await prepare(next(2))).toEqual(first)

  // Archiving the memory inside the turn reaches the very next request: the withdrawn content
  // and its receipt are gone, the untouched directive stays.
  state.memories = []
  const revoked = await prepare(next(3))
  expect(text(revoked)).not.toContain('remembered preference')
  expect(text(revoked)).toContain('keep the answer short')
  expect(revoked.receipts).toHaveLength(1)

  // Closing memory while the Agent stays enabled removes the rest of it at once.
  state.enabled = false
  const closed = await prepare(next(4))
  expect(text(closed)).not.toContain('keep the answer short')
  expect(closed.receipts).toHaveLength(1)
})

it('reads memory after the root read, so a change during it is not returned', async () => {
  const held = gate()
  const { prepare, state } = fixture(held.gate)
  const pending = prepare(request)
  await held.reading
  // The Agent stays enabled and the root read is still in flight; only memory closes.
  state.enabled = false
  held.release()
  const closed = await pending
  expect(text(closed)).toContain('skills context')
  expect(text(closed)).not.toContain('remembered preference')
  expect(text(closed)).not.toContain('keep the answer short')
  expect(closed.receipts).toHaveLength(1)

  // The same read with only the selected memory archived keeps the directive.
  const again = gate()
  const second = fixture(again.gate)
  const pendingAgain = second.prepare(request)
  await again.reading
  second.state.memories = []
  again.release()
  const archived = await pendingAgain
  expect(text(archived)).toContain('keep the answer short')
  expect(text(archived)).not.toContain('remembered preference')
  expect(archived.receipts).toHaveLength(1)
})
