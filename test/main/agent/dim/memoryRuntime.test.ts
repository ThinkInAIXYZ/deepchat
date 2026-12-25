import { expect, it, vi } from 'vitest'
import type { SessionDatabase } from '@/session/data/database'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import type { MemoryRuntimePort } from '@/memory/injection'
import { createDimMemoryRuntime } from '@/agent/dim/memoryRuntime'
import { DimProductContext } from '@/agent/dim/productContext'
import type { DimContent } from '@/agent/dim/content'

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
 * Stands in for `MemoryService`: a committed memory or directive mutation bumps the read
 * revision exactly like `markDomainMutationCommitted`, and an enablement change bumps the
 * execution generation exactly like `invalidateAgentOperations`.
 */
function fixture() {
  const state = {
    enabled: true,
    generation: 0,
    revision: 0,
    memories: [{ id: 'm1', content: 'remembered preference' }],
    directive: 'keep the answer short',
    fail: false,
    block: undefined as Promise<void> | undefined
  }
  const calls: string[] = []
  const port = {
    isEnabled: () => state.enabled,
    captureExecutionToken: (agentId: string) => ({ agentId, generation: state.generation }),
    canContinueExecution: (token: { generation: number }) =>
      state.enabled && token.generation === state.generation,
    captureReadRevision: () => state.revision,
    getInjectionTokenBudget: () => 4000,
    buildInjection: vi.fn(async () => {
      calls.push('inject')
      if (state.block) await state.block
      if (state.fail) {
        state.fail = false
        throw new Error('embedding temporarily unavailable')
      }
      if (!state.memories.length) return null
      return {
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
          selected: state.memories.map((memory) => ({ id: memory.id, kind: 'episodic' as const })),
          dropped: [],
          tokenBudget: 4000,
          estimatedTokens: 20
        }
      }
    }),
    buildDirectiveContribution: () => ({
      content: state.directive,
      manifest: null,
      anchorEntryId: null
    }),
    recordInjectionAccess: vi.fn(),
    extractAndStore: vi.fn(),
    maybeReflect: vi.fn(async () => null),
    maybeEvolvePersona: vi.fn(async () => null)
  } as unknown as MemoryRuntimePort
  const database = {
    dimSessionBindingsTable: { get: () => binding },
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
  return { runtime, state, calls }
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

it('reuses one contribution inside a turn and recomputes when its source changes', async () => {
  const { runtime, state, calls } = fixture()
  const signal = new AbortController().signal
  const first = await runtime.contribute(binding, request, signal)
  expect(text(first)).toContain('remembered preference')
  expect(first.receipts).toHaveLength(1)

  expect(text(await runtime.contribute(binding, next(2), signal))).toBe(text(first))
  expect(calls).toEqual(['inject'])

  // A committed change of the injected sources invalidates the block immediately: the next
  // step of the same turn must not resend the forgotten memory or its receipt.
  state.memories = []
  state.revision += 1
  const revoked = await runtime.contribute(binding, next(3), signal)
  expect(calls).toEqual(['inject', 'inject'])
  expect(text(revoked)).not.toContain('remembered preference')
  expect(revoked.receipts ?? []).toHaveLength(0)

  // A deleted directive is the same seam.
  state.directive = null
  state.revision += 1
  const withoutDirective = await runtime.contribute(binding, next(4), signal)
  expect(text(withoutDirective)).not.toContain('keep the answer short')
  expect(withoutDirective.messages).toHaveLength(0)
})

it('does not reuse a disabled, failed or newly worded turn', async () => {
  const { runtime, state, calls } = fixture()
  const signal = new AbortController().signal
  await runtime.contribute(binding, request, signal)

  // Closing memory for the agent bumps the execution generation.
  state.enabled = false
  state.generation += 1
  const disabled = await runtime.contribute(binding, next(2), signal)
  expect(disabled.messages).toHaveLength(0)
  state.enabled = true
  state.generation += 1

  // A steered input is a different accepted query.
  const steered = await runtime.contribute(binding, { ...next(3), query: 'revised' }, signal)
  expect(text(steered)).toContain('remembered preference')

  // A transient retrieval failure must not stick to the turn: the next step asks again.
  state.fail = true
  const failed = await runtime.contribute(binding, next(4), signal)
  expect(text(failed)).toContain('keep the answer short')
  const recovered = await runtime.contribute(binding, next(5), signal)
  expect(text(recovered)).toContain('remembered preference')
  expect(calls.filter((entry) => entry === 'inject').length).toBeGreaterThanOrEqual(4)

  // A new turn always computes again.
  const newTurn = await runtime.contribute(binding, { ...next(6), turnId: 'turn-2' }, signal)
  expect(text(newTurn)).toContain('remembered preference')
})

it('keeps parent and child native sessions in separate slots', async () => {
  const { runtime, calls } = fixture()
  const signal = new AbortController().signal
  const child = { ...request, sessionId: 'native-child' }
  const parentFirst = text(await runtime.contribute(binding, request, signal))
  expect(text(await runtime.contribute(binding, next(2), signal))).toBe(parentFirst)
  const childFirst = text(await runtime.contribute(binding, child, signal))
  expect(childFirst).toBe(parentFirst)
  expect(text(await runtime.contribute(binding, next(3), signal))).toBe(parentFirst)
  // The child asked once; the returning parent request reuses its own slot.
  expect(calls).toEqual(['inject', 'inject'])
})

it('ignores a contribution that settled after its session was closed', async () => {
  const { runtime, state, calls } = fixture()
  const signal = new AbortController().signal
  let release!: () => void
  state.block = new Promise<void>((resolve) => {
    release = resolve
  })
  const inflight = runtime.contribute(binding, request, signal)
  await vi.waitFor(() => expect(calls).toEqual(['inject']))
  runtime.closed('desktop')
  state.memories = [{ id: 'm2', content: 'memory written after the close' }]
  state.revision += 1
  state.block = undefined
  release()
  await inflight

  const reattached = await runtime.contribute(binding, request, signal)
  expect(text(reattached)).toContain('memory written after the close')
  expect(calls).toEqual(['inject', 'inject'])
})

it('injects through the desktop product context and drops a revoked memory mid-turn', async () => {
  const { runtime, state } = fixture()
  const latest = vi.fn<DimContent['latest']>(async () => ({
    through: '2',
    event: {
      id: 'event',
      sequence: '2',
      create_at: 1,
      type: 'model',
      name: 'start',
      data: { turn_id: 'turn-1', request_id: 'request-1' }
    }
  }))
  const context = new DimProductContext({
    database: {
      dimSessionBindingsTable: {
        get: () => binding,
        getByNative: (nativeId: string) => (nativeId === binding.dimSessionId ? binding : undefined)
      },
      dimScopeChangesTable: { get: () => undefined }
    } as unknown as SessionDatabase,
    content: { latest },
    authorize: () => {},
    prepare: (scope, incoming, signal) => runtime.contribute(scope, incoming, signal)
  })
  const signal = new AbortController().signal
  const first = await context.prepare({ ...request }, signal)
  expect(first.messages.map((message) => message.content).join('\n')).toContain(
    'remembered preference'
  )

  state.memories = []
  state.revision += 1
  latest.mockImplementation(async () => ({
    through: '3',
    event: {
      id: 'event',
      sequence: '3',
      create_at: 1,
      type: 'model',
      name: 'start',
      data: { turn_id: 'turn-1', request_id: 'request-2' }
    }
  }))
  const revoked = await context.prepare({ ...next(2) }, signal)
  expect(revoked.messages.map((message) => message.content).join('\n')).not.toContain(
    'remembered preference'
  )
  expect(revoked.receipts ?? []).toHaveLength(0)
})
