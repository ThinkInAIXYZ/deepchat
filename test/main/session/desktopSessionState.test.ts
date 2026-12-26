import { afterEach, expect, it, vi } from 'vitest'
import type { ProviderModelResolutionPort } from '@/provider/settings'
import { DesktopSessionState } from '@/session/desktopSessionState'
import { dimDatabase } from '../agent/dim/fixtures/database'

const handles: Array<ReturnType<typeof dimDatabase>> = []
afterEach(() => {
  for (const db of handles.splice(0)) db.sqlite.close()
})

function fixture(
  modelConfig: { contextLength: number; maxTokens: number } = {
    contextLength: 1_000_000,
    maxTokens: 32_000
  }
) {
  const db = dimDatabase()
  handles.push(db)
  const providers = {
    getModelConfig: () => ({
      ...modelConfig,
      temperature: 0.7,
      timeout: 60_000
    }),
    getCapabilitySnapshot: () => ({
      identity: { providerId: 'acp' },
      mediaSettings: { image: false, video: false },
      requestPolicy: {
        temperature: { mode: 'passthrough' },
        topP: { mode: 'passthrough' },
        reasoning: { mode: 'passthrough' }
      },
      supportsReasoning: false,
      reasoningPortrait: null,
      thinkingBudgetRange: {},
      supportsReasoningEffort: false
    })
  } as unknown as ProviderModelResolutionPort
  const prompts = { getDefaultSystemPrompt: vi.fn().mockResolvedValue('desktop defaults') }
  return {
    ...db,
    prompts,
    state: new DesktopSessionState({
      database: db.data,
      providerSettings: providers,
      promptSettings: prompts
    })
  }
}

it('persists ACP settings without hydrating a built-in harness, dim session or Tape', async () => {
  const { data, sqlite, state } = fixture()
  await state.initSession('acp-session', {
    providerId: 'acp',
    modelId: 'external',
    permissionMode: 'default'
  })
  await state.setPermissionMode('acp-session', 'full_access')
  await state.updateGenerationSettings('acp-session', { maxTokens: 1000 })
  expect(await state.getSessionState('acp-session')).toEqual({
    status: 'idle',
    providerId: 'acp',
    modelId: 'external',
    permissionMode: 'full_access'
  })
  expect(await state.getGenerationSettings('acp-session')).toMatchObject({
    maxTokens: 1000,
    systemPrompt: 'desktop defaults'
  })
  expect(data.dimSessionBindingsTable.get('acp-session')).toBeNull()
  expect(sqlite.prepare("SELECT name FROM sqlite_master WHERE name LIKE '%tape%'").all()).toEqual(
    []
  )
  await state.destroySession('acp-session')
  expect(await state.getSessionState('acp-session')).toBeNull()
})

it.each([
  [8192, 4096],
  [32768, 16384],
  [48000, 24000]
] as const)(
  'keeps a window-only session at %i and derives %i output',
  async (contextLength, maxTokens) => {
    const { data, state } = fixture()

    await state.initSession('window-only', {
      providerId: 'ollama',
      modelId: 'unknown-local-model',
      permissionMode: 'default',
      generationSettings: { contextLength }
    })

    expect(data.deepchatSessionsTable.get('window-only')).toMatchObject({
      context_length: contextLength,
      max_tokens: null
    })
    expect(await state.getGenerationSettings('window-only')).toMatchObject({
      contextLength,
      maxTokens
    })
  }
)

it.each([
  [8192, 4096],
  [32768, 16384],
  [48000, 24000]
] as const)(
  'derives a default session at %i to %i output on a context-only update',
  async (contextLength, maxTokens) => {
    const { data, state } = fixture()

    await state.initSession('default-session', {
      providerId: 'ollama',
      modelId: 'unknown-local-model',
      permissionMode: 'default'
    })
    expect(data.deepchatSessionsTable.get('default-session')).toMatchObject({
      context_length: null,
      max_tokens: null
    })

    expect(
      await state.updateGenerationSettings('default-session', { contextLength })
    ).toMatchObject({ contextLength, maxTokens })
    expect(data.deepchatSessionsTable.get('default-session')).toMatchObject({
      context_length: contextLength,
      max_tokens: null
    })
  }
)

it('keeps an untouched context unset when only the output is updated', async () => {
  const { data, state } = fixture()

  await state.initSession('max-only', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default'
  })
  expect(await state.updateGenerationSettings('max-only', { maxTokens: 2000 })).toMatchObject({
    contextLength: 1_000_000,
    maxTokens: 2000
  })
  expect(data.deepchatSessionsTable.get('max-only')).toMatchObject({
    context_length: null,
    max_tokens: 2000
  })
})

it('preserves an explicit output that still fits a smaller context', async () => {
  const { data, state } = fixture()

  await state.initSession('explicit-output', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default',
    generationSettings: { maxTokens: 30000 }
  })
  expect(
    await state.updateGenerationSettings('explicit-output', { contextLength: 32768 })
  ).toMatchObject({ contextLength: 32768, maxTokens: 30000 })
  expect(data.deepchatSessionsTable.get('explicit-output')).toMatchObject({
    context_length: 32768,
    max_tokens: 30000
  })
})

it('restores a legacy window-only row with the output derived from its window', async () => {
  const { data, state } = fixture()

  data.deepchatSessionsTable.create('legacy-window', 'ollama', 'unknown-local-model', 'default', {
    contextLength: 8192
  })

  expect(await state.getGenerationSettings('legacy-window')).toMatchObject({
    contextLength: 8192,
    maxTokens: 4096
  })
})

it('persists the capped output when an explicit output no longer fits the context', async () => {
  const { data, state } = fixture()

  await state.initSession('explicit-too-large', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default',
    generationSettings: { maxTokens: 65000 }
  })
  expect(
    await state.updateGenerationSettings('explicit-too-large', { contextLength: 48000 })
  ).toMatchObject({ contextLength: 48000, maxTokens: 48000 })
  expect(data.deepchatSessionsTable.get('explicit-too-large')).toMatchObject({
    context_length: 48000,
    max_tokens: 48000
  })
  expect(await state.getGenerationSettings('explicit-too-large')).toMatchObject({
    contextLength: 48000,
    maxTokens: 48000
  })
})
