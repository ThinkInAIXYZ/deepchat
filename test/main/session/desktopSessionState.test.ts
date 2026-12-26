import { afterEach, expect, it, vi } from 'vitest'
import type { ProviderModelResolutionPort } from '@/provider/settings'
import { DesktopSessionState } from '@/session/desktopSessionState'
import { dimDatabase } from '../agent/dim/fixtures/database'

const handles: Array<ReturnType<typeof dimDatabase>> = []
afterEach(() => {
  for (const db of handles.splice(0)) db.sqlite.close()
})

function fixture(
  modelConfig: { contextLength: number; maxTokens: number; derivedMaxTokens?: boolean } = {
    contextLength: 1_000_000,
    maxTokens: 32_000
  },
  modelConfigs: Record<
    string,
    { contextLength: number; maxTokens: number; derivedMaxTokens?: boolean }
  > = {}
) {
  const db = dimDatabase()
  handles.push(db)
  const providers = {
    getModelConfig: (modelId: string) => ({
      ...(modelConfigs[modelId] ?? modelConfig),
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

it('does not persist a rejected half of an invalid initial limit pair', async () => {
  const { data, state } = fixture()

  await state.initSession('invalid-pair', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default',
    generationSettings: { contextLength: 8192, maxTokens: 32000 }
  })

  expect(data.deepchatSessionsTable.get('invalid-pair')).toMatchObject({
    context_length: null,
    max_tokens: null
  })
  expect(await state.getGenerationSettings('invalid-pair')).toMatchObject({
    contextLength: 1_000_000,
    maxTokens: 32_000,
    persistedMaxTokens: null
  })
})

it('derives an expanded session window from the default output, not the model window', async () => {
  const { data, state } = fixture({
    contextLength: 8192,
    maxTokens: 4096,
    derivedMaxTokens: true
  })

  await state.initSession('expanded-default', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default',
    generationSettings: { contextLength: 48000 }
  })

  expect(data.deepchatSessionsTable.get('expanded-default')).toMatchObject({
    context_length: 48000,
    max_tokens: null
  })
  expect(await state.getGenerationSettings('expanded-default')).toMatchObject({
    contextLength: 48000,
    maxTokens: 24000,
    persistedMaxTokens: null
  })
  expect(
    await state.updateGenerationSettings('expanded-default', { contextLength: 32768 })
  ).toMatchObject({ contextLength: 32768, maxTokens: 16384, persistedMaxTokens: null })
  expect(await state.getGenerationSettings('expanded-default')).toMatchObject({
    contextLength: 32768,
    maxTokens: 16384
  })
})

it('keeps an explicit model output when its session window expands', async () => {
  const { data, state } = fixture({
    contextLength: 8192,
    maxTokens: 4096,
    derivedMaxTokens: false
  })

  await state.initSession('expanded-explicit', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default',
    generationSettings: { contextLength: 48000 }
  })

  expect(data.deepchatSessionsTable.get('expanded-explicit')).toMatchObject({
    context_length: 48000,
    max_tokens: null
  })
  expect(await state.getGenerationSettings('expanded-explicit')).toMatchObject({
    contextLength: 48000,
    maxTokens: 4096
  })
})

it.each([
  { contextLength: 8192, maxTokens: 32_000, expectedMaxTokens: 4096 },
  { contextLength: 2048, maxTokens: 8192, expectedMaxTokens: 1024 }
])(
  'caps a source-conflict model $contextLength/$maxTokens request to $expectedMaxTokens',
  async ({ contextLength, maxTokens, expectedMaxTokens }) => {
    const { state } = fixture({ contextLength, maxTokens })
    const sessionId = `source-conflict-${contextLength}`

    await state.initSession(sessionId, {
      providerId: 'openrouter',
      modelId: 'catalog-model',
      permissionMode: 'default'
    })

    expect(await state.getGenerationSettings(sessionId)).toMatchObject({
      contextLength,
      maxTokens: expectedMaxTokens
    })
  }
)

it('restores a legacy window-only row with the output derived from its window', async () => {
  const { data, state } = fixture()

  data.deepchatSessionsTable.create('legacy-window', 'ollama', 'unknown-local-model', 'default', {
    contextLength: 8192
  })

  expect(await state.getGenerationSettings('legacy-window')).toMatchObject({
    contextLength: 8192,
    maxTokens: 4096,
    persistedMaxTokens: null
  })
})

it('rejects a window that would silently rewrite an explicit output', async () => {
  const { data, state } = fixture()

  await state.initSession('explicit-too-large', {
    providerId: 'ollama',
    modelId: 'unknown-local-model',
    permissionMode: 'default',
    generationSettings: { maxTokens: 65000 }
  })
  expect(
    await state.updateGenerationSettings('explicit-too-large', { contextLength: 48000 })
  ).toMatchObject({ contextLength: 1_000_000, maxTokens: 65000, persistedMaxTokens: 65000 })
  expect(data.deepchatSessionsTable.get('explicit-too-large')).toMatchObject({
    context_length: null,
    max_tokens: 65000
  })
})

it('keeps the real session output across a switch to a small model and rejects an unfit window', async () => {
  const { data, state } = fixture(undefined, {
    'large-model': { contextLength: 1_000_000, maxTokens: 32_000 },
    'small-model': { contextLength: 8192, maxTokens: 4096 }
  })

  await state.initSession('only-output', {
    providerId: 'ollama',
    modelId: 'large-model',
    permissionMode: 'default',
    generationSettings: { maxTokens: 65000 }
  })
  expect(data.deepchatSessionsTable.get('only-output')).toMatchObject({
    context_length: null,
    max_tokens: 65000
  })

  data.deepchatSessionsTable.updateSessionModel('only-output', 'ollama', 'small-model')
  expect(await state.getGenerationSettings('only-output')).toMatchObject({
    contextLength: 8192,
    maxTokens: 4096,
    persistedMaxTokens: 65000
  })

  expect(
    await state.updateGenerationSettings('only-output', { contextLength: 6000 })
  ).toMatchObject({ contextLength: 8192, maxTokens: 4096, persistedMaxTokens: 65000 })
  expect(data.deepchatSessionsTable.get('only-output')).toMatchObject({
    context_length: null,
    max_tokens: 65000
  })

  expect(
    await state.updateGenerationSettings('only-output', { contextLength: 8192 })
  ).toMatchObject({ contextLength: 8192, maxTokens: 4096, persistedMaxTokens: 65000 })
  expect(data.deepchatSessionsTable.get('only-output')).toMatchObject({
    context_length: null,
    max_tokens: 65000
  })

  data.deepchatSessionsTable.updateSessionModel('only-output', 'ollama', 'large-model')
  expect(await state.getGenerationSettings('only-output')).toMatchObject({
    contextLength: 1_000_000,
    maxTokens: 65000,
    persistedMaxTokens: 65000
  })
})

it('accepts a window that fits the real session output and re-reads it', async () => {
  const { data, state } = fixture(undefined, {
    'large-model': { contextLength: 1_000_000, maxTokens: 32_000 },
    'small-model': { contextLength: 8192, maxTokens: 4096 }
  })

  await state.initSession('only-output-expand', {
    providerId: 'ollama',
    modelId: 'large-model',
    permissionMode: 'default',
    generationSettings: { maxTokens: 65000 }
  })
  data.deepchatSessionsTable.updateSessionModel('only-output-expand', 'ollama', 'small-model')

  expect(
    await state.updateGenerationSettings('only-output-expand', { contextLength: 100000 })
  ).toMatchObject({ contextLength: 100000, maxTokens: 65000, persistedMaxTokens: 65000 })
  expect(data.deepchatSessionsTable.get('only-output-expand')).toMatchObject({
    context_length: 100000,
    max_tokens: 65000
  })
  expect(await state.getGenerationSettings('only-output-expand')).toMatchObject({
    contextLength: 100000,
    maxTokens: 65000,
    persistedMaxTokens: 65000
  })
})
