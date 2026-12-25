import { expect, it, vi } from 'vitest'
import type { SessionDatabase } from '@/session/data/database'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import type { MemoryRuntimePort } from '@/memory/injection'
import { createDimMemoryRuntime } from '@/agent/dim/memoryRuntime'

const binding: DimSessionBinding = {
  sessionId: 'desktop',
  dimSessionId: 'native',
  branchId: 'main',
  generation: 1,
  cursor: '0',
  nextOrderSeq: 1,
  status: 'idle',
  activeTurnId: null,
  assistantMessageId: null
}

function fixture() {
  let revision = 0
  const buildInjection = vi.fn(async () => null)
  const buildDirectiveContribution = vi.fn(() => ({
    content: `directive revision ${++revision}`,
    manifest: null,
    anchorEntryId: null
  }))
  const recordInjectionAccess = vi.fn()
  const port = {
    isEnabled: () => true,
    captureExecutionToken: (agentId: string) => ({ agentId, generation: 1 }),
    canContinueExecution: () => true,
    getInjectionTokenBudget: () => 4000,
    buildInjection,
    buildDirectiveContribution,
    recordInjectionAccess,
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
    host: {} as never,
    port,
    identity: { getAgentId: () => 'agent', getSessionKind: () => null },
    transcript: { getNextOrderSeq: () => 1, getMessagesUpToOrderSeq: () => [] },
    cursors: {
      getMemoryCursorOrderSeq: () => null,
      updateMemoryCursorOrderSeq: () => {},
      rewindMemoryCursorOrderSeq: () => {}
    }
  })
  return { runtime, buildDirectiveContribution }
}

const request = {
  sessionId: 'native',
  turnId: 'turn-1',
  requestId: 'request-1',
  through: '1',
  providerId: 'provider',
  modelId: 'model',
  query: 'question'
}

it('reuses one memory contribution per turn and recomputes for a new accepted input', async () => {
  const { runtime, buildDirectiveContribution } = fixture()
  const signal = new AbortController().signal
  const first = await runtime.contribute(binding, request, signal)
  const second = await runtime.contribute(
    binding,
    { ...request, requestId: 'request-2', through: '2' },
    signal
  )
  expect(second).toBe(first)
  expect(buildDirectiveContribution).toHaveBeenCalledTimes(1)

  const steered = await runtime.contribute(
    binding,
    { ...request, requestId: 'request-3', query: 'revised question' },
    signal
  )
  expect(buildDirectiveContribution).toHaveBeenCalledTimes(2)
  expect(steered).not.toBe(first)

  const nextTurn = await runtime.contribute(
    binding,
    { ...request, turnId: 'turn-2', requestId: 'request-4' },
    signal
  )
  expect(buildDirectiveContribution).toHaveBeenCalledTimes(3)
  expect(nextTurn).not.toBe(first)
})
