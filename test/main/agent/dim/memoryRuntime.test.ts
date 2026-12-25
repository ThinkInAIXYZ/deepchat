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

/**
 * Stands in for `MemoryService`: retrieval always answers from the current store, so the desktop
 * context sees exactly what the memory domain holds at the moment of each request.
 */
function fixture() {
  const state = {
    enabled: true,
    memories: [{ id: 'm1', content: 'remembered preference' }],
    directive: 'keep the answer short'
  }
  const port = {
    isEnabled: () => state.enabled,
    captureExecutionToken: (agentId: string) => ({ agentId, generation: 0 }),
    canContinueExecution: () => state.enabled,
    getInjectionTokenBudget: () => 4000,
    buildInjection: async () =>
      state.memories.length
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
      content: state.directive,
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
    authorize: () => {
      if (!state.enabled) throw new Error('Desktop agent is unavailable')
    },
    prepare: (scope, request, signal) => runtime.contribute(scope, request, signal)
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

  // The same turn and the same accepted input see the same block, which is what keeps the
  // outbound prefix byte-identical between tool steps.
  expect(await prepare(next(2))).toEqual(first)

  // Archiving the memory inside the turn reaches the very next request: the withdrawn content
  // and its receipt are gone, the untouched directive stays.
  state.memories = []
  const revoked = await prepare(next(3))
  expect(text(revoked)).not.toContain('remembered preference')
  expect(text(revoked)).toContain('keep the answer short')
  expect(revoked.receipts ?? []).toHaveLength(0)

  // Closing memory for the agent removes the rest of the contribution immediately.
  state.enabled = false
  await expect(prepare(next(4))).rejects.toThrow('Desktop agent is unavailable')
})
