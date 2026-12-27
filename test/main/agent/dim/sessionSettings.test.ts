import { afterEach, expect, it, vi } from 'vitest'
import type { LLM_PROVIDER, ModelConfig } from '@shared/types/provider'
import type { ReasoningEffort } from '@shared/types/model-db'
import type { ProviderSettingsPort } from '@/provider/settings'
import { PERSISTED_REASONING_EFFORT_RESET } from '@/session/data/contracts'
import { DesktopSessionState } from '@/session/desktopSessionState'
import { DimModelCatalog } from '@/agent/dim/modelCatalog'
import { DimSessionSettings } from '@/agent/dim/sessionSettings'
import { DimTranscriptMutations } from '@/agent/dim/transcriptMutations'
import { dimDatabase } from './fixtures/database'

const profile = { agentId: 'fixture-agent' }
const databases: ReturnType<typeof dimDatabase>[] = []
afterEach(() => {
  for (const database of databases.splice(0)) database.sqlite.close()
})

function createFixture(
  providerId: string,
  apiType: 'anthropic' | 'gemini',
  modelId: string,
  modelConfigOverrides: Partial<ModelConfig> = {},
  autoCompactionPercent: number | (() => number) = 80
) {
  const database = dimDatabase()
  databases.push(database)
  const provider: LLM_PROVIDER = {
    id: providerId,
    name: providerId,
    apiType,
    baseUrl: 'https://example.test/v1',
    apiKey: 'fixture-key',
    enable: true
  }
  const modelConfig = {
    contextLength: 128000,
    maxTokens: 4096,
    timeout: 60000,
    temperature: 0.7,
    topP: 0.9,
    functionCall: true,
    vision: false,
    reasoning: true,
    ...modelConfigOverrides
  } as ModelConfig
  const settings = {
    getProviderById: (id: string) => (id === providerId ? provider : undefined),
    getModelStatus: vi.fn(() => true),
    getModelConfig: () => modelConfig,
    getProviderModelRouteMetadata: () => undefined,
    getCapabilitySnapshot: () =>
      ({
        supportsAudioInput: false,
        supportsReasoning: true,
        supportsReasoningEffort: true,
        identity: { providerId },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        thinkingBudgetRange: {},
        reasoningEffortDefault: 'medium',
        reasoningPortrait: {
          mode: 'effort',
          supported: true,
          defaultEnabled: true,
          effort: 'medium',
          effortOptions: ['low', 'medium', 'high']
        }
      }) as ReturnType<ProviderSettingsPort['getCapabilitySnapshot']>
  }
  const nativeConfigure = vi.fn(async () => ({ providerId, modelId }))
  const controlsCall = vi.fn(async (operation: string) => {
    if (operation === 'agent') return profile
    if (operation === 'native_settings') return { providerId, modelId }
    if (operation === 'permission')
      return {
        version: 1,
        policy: { preset: 'workspace-write', allowedTools: [], disallowedTools: [] }
      }
    return { outcome: 'applied' }
  })
  const catalog = new DimModelCatalog({
    settings,
    models: { configure: nativeConfigure },
    grants: database.data.dimProviderGrantsTable,
    credential: async () => provider.apiKey
  })
  const state = new DesktopSessionState({
    database: database.data,
    providerSettings: settings,
    promptSettings: { getDefaultSystemPrompt: async () => 'fixture prompt' }
  })
  const profilesEnsure = vi.fn(async () => profile.agentId)
  const sessionSettings = new DimSessionSettings({
    state,
    database: database.data,
    profiles: { ensure: profilesEnsure } as never,
    models: catalog,
    controls: { call: controlsCall } as never,
    identity: async () => ({ name: 'Fixture', description: '', cwd: 'C:\\fixture' }),
    autoCompactionPercent: async () =>
      typeof autoCompactionPercent === 'function' ? autoCompactionPercent() : autoCompactionPercent,
    configurationChanged: async () => {}
  })
  return {
    database,
    settings,
    sessionSettings,
    controlsCall,
    nativeConfigure,
    profilesEnsure,
    provider,
    providerId,
    latestConfigureLimits: () => {
      const call = [...controlsCall.mock.calls]
        .reverse()
        .find(([operation]) => operation === 'native_configure')
      expect(call).toBeDefined()
      return (call![2] as { limits: Record<string, unknown> }).limits
    },
    latestConfigureConfig: () => {
      const call = [...controlsCall.mock.calls]
        .reverse()
        .find(([operation]) => operation === 'native_configure')
      expect(call).toBeDefined()
      return (call![2] as { config: Record<string, unknown> }).config
    },
    latestConfigureParams: () => {
      const call = [...controlsCall.mock.calls]
        .reverse()
        .find(([operation]) => operation === 'native_configure')
      expect(call).toBeDefined()
      return call![2] as Record<string, unknown>
    }
  }
}

it('leaves history intact for a disabled retry model and retains the original question on retry', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5')
  await fixture.sessionSettings.initSession('session', {
    providerId: fixture.providerId,
    modelId: 'claude-fable-5'
  })
  const replace = vi.fn()
  const mutations = new DimTranscriptMutations({
    database: fixture.database.data,
    host: {} as never,
    settings: fixture.sessionSettings,
    transitions: { replace } as never,
    prepareHistory: async () => {},
    projectDir: () => null,
    invalidate: vi.fn()
  })
  const question = { messageId: 'question', orderSeq: 1, createdAt: 42 }
  fixture.settings.getModelStatus.mockReturnValue(false)
  await expect(mutations.commitRetryMessage('session', 1, question)).rejects.toThrow(
    'Model is disabled'
  )
  expect(replace).not.toHaveBeenCalled()

  fixture.settings.getModelStatus.mockReturnValue(true)
  await mutations.commitRetryMessage('session', 1, question)
  expect(replace).toHaveBeenCalledWith('session', expect.anything(), {
    kind: 'retry',
    messageId: 'question',
    fromOrderSeq: 1
  })
})

it('preserves creation model when provider is disabled and tolerates missing providers', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5')
  await fixture.sessionSettings.initSession('session', {
    providerId: fixture.providerId,
    modelId: 'claude-fable-5'
  })

  fixture.provider.enable = false
  await fixture.sessionSettings.creation('session')
  expect(fixture.profilesEnsure).toHaveBeenLastCalledWith(
    expect.objectContaining({
      model: { providerId: fixture.providerId, modelId: 'claude-fable-5' }
    })
  )

  await fixture.sessionSettings.initSession('missing-provider', {
    providerId: 'deleted-provider',
    modelId: 'claude-fable-5'
  })
  const scope = await fixture.sessionSettings.creation('missing-provider')
  expect(scope.agent).toBe(profile.agentId)
  expect(fixture.profilesEnsure.mock.lastCall![0]).not.toHaveProperty('model')

  fixture.nativeConfigure.mockRejectedValueOnce(new Error('host unavailable'))
  await expect(fixture.sessionSettings.creation('session')).rejects.toThrow('host unavailable')
})

function createUnsetDefaultEffortFixture(options: {
  providerId: string
  providerName: string
  apiType: string
  baseUrl: string
  modelId: string
  effortOptions: ReasoningEffort[]
  defaultEnabled?: boolean
  initialModelEffort?: ReasoningEffort
}) {
  const database = dimDatabase()
  databases.push(database)
  const provider: LLM_PROVIDER = {
    id: options.providerId,
    name: options.providerName,
    apiType: options.apiType,
    baseUrl: options.baseUrl,
    apiKey: 'fixture-key',
    enable: true
  }
  const modelConfig = {
    contextLength: 128000,
    maxTokens: 4096,
    timeout: 60000,
    temperature: 0.7,
    topP: 0.9,
    functionCall: true,
    vision: false,
    reasoning: true,
    ...(options.initialModelEffort ? { reasoningEffort: options.initialModelEffort } : {})
  } as ModelConfig
  const settings = {
    getProviderById: (id: string) => (id === options.providerId ? provider : undefined),
    getModelStatus: () => true,
    getModelConfig: () => modelConfig,
    getProviderModelRouteMetadata: () => undefined,
    getCapabilitySnapshot: () =>
      ({
        supportsAudioInput: false,
        supportsReasoning: true,
        supportsReasoningEffort: true,
        identity: { providerId: options.providerId },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        thinkingBudgetRange: {},
        reasoningEffortDefault: undefined,
        reasoningPortrait: {
          mode: 'effort',
          supported: true,
          ...(options.defaultEnabled !== undefined
            ? { defaultEnabled: options.defaultEnabled }
            : {}),
          effortOptions: options.effortOptions
        }
      }) as ReturnType<ProviderSettingsPort['getCapabilitySnapshot']>
  }
  const nativeConfigure = vi.fn(async () => ({
    providerId: options.providerId,
    modelId: options.modelId
  }))
  const controlsCall = vi.fn(async (operation: string) => {
    if (operation === 'agent') return profile
    if (operation === 'native_settings') {
      return { providerId: options.providerId, modelId: options.modelId }
    }
    if (operation === 'permission') {
      return {
        version: 1,
        policy: { preset: 'workspace-write', allowedTools: [], disallowedTools: [] }
      }
    }
    return { outcome: 'applied' }
  })
  const catalog = new DimModelCatalog({
    settings,
    models: { configure: nativeConfigure },
    grants: database.data.dimProviderGrantsTable,
    credential: async () => provider.apiKey
  })
  const state = new DesktopSessionState({
    database: database.data,
    providerSettings: settings,
    promptSettings: { getDefaultSystemPrompt: async () => 'fixture prompt' }
  })
  const sessionSettings = new DimSessionSettings({
    state,
    database: database.data,
    profiles: { ensure: vi.fn(async () => profile.agentId) } as never,
    models: catalog,
    controls: { call: controlsCall } as never,
    identity: async () => ({ name: 'Fixture', description: '', cwd: 'C:\\fixture' }),
    autoCompactionPercent: async () => 80,
    configurationChanged: async () => {}
  })

  const latestConfigureConfig = () => {
    const call = [...controlsCall.mock.calls]
      .reverse()
      .find(([operation]) => operation === 'native_configure')
    expect(call).toBeDefined()
    return (call![2] as { config: Record<string, unknown> }).config
  }

  const latestConfigureLimits = () => {
    const call = [...controlsCall.mock.calls]
      .reverse()
      .find(([operation]) => operation === 'native_configure')
    expect(call).toBeDefined()
    return (call![2] as { limits: Record<string, unknown> }).limits
  }

  const persistedReasoningEffort = (sessionId: string) =>
    database.sqlite
      .prepare('SELECT reasoning_effort AS value FROM deepchat_sessions WHERE id = ?')
      .get(sessionId)?.value

  return {
    database,
    modelConfig,
    sessionSettings,
    latestConfigureConfig,
    latestConfigureLimits,
    persistedReasoningEffort
  }
}

it('keeps cleared reasoning effort unset across reload while preserving untouched-chat model inheritance', async () => {
  const providerId = 'uncensoredlabs'
  const modelId = 'deepseek-v4.1-flash-abliterated-fast'
  const fixture = createUnsetDefaultEffortFixture({
    providerId,
    providerName: 'UncensoredLabs',
    apiType: 'openai-completions',
    baseUrl: 'https://uncensoredlabs.dev/v1',
    modelId,
    effortOptions: ['none', 'low', 'high', 'max']
  })

  await fixture.sessionSettings.initSession('untouched-session', { providerId, modelId })
  expect(fixture.persistedReasoningEffort('untouched-session')).toBeNull()
  expect(
    (await fixture.sessionSettings.getGenerationSettings('untouched-session'))?.reasoningEffort
  ).toBeUndefined()
  const untouchedBinding = fixture.database.data.dimSessionBindingsTable.bind(
    'untouched-session',
    'native-untouched-session'
  )
  await fixture.sessionSettings.prepare(untouchedBinding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')

  await fixture.sessionSettings.updateGenerationSettings('untouched-session', { temperature: 0.5 })
  expect(fixture.persistedReasoningEffort('untouched-session')).toBeNull()

  fixture.modelConfig.reasoningEffort = 'high'
  expect(
    (await fixture.sessionSettings.getGenerationSettings('untouched-session'))?.reasoningEffort
  ).toBe('high')
  await fixture.sessionSettings.prepare(untouchedBinding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })

  await fixture.sessionSettings.initSession('session', { providerId, modelId })
  expect((await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort).toBe(
    'high'
  )
  const binding = fixture.database.data.dimSessionBindingsTable.bind('session', 'native-session')
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })

  const noneSettings = await fixture.sessionSettings.updateGenerationSettings('session', {
    reasoningEffort: 'none'
  })
  expect(noneSettings.reasoningEffort).toBe('none')
  expect((await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort).toBe(
    'none'
  )
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'none' } })

  const resetSettings = await fixture.sessionSettings.updateGenerationSettings('session', {
    reasoningEffort: undefined
  })
  expect(resetSettings.reasoningEffort).toBeUndefined()
  expect(fixture.persistedReasoningEffort('session')).toBe(PERSISTED_REASONING_EFFORT_RESET)
  expect(
    fixture.database.data.deepchatSessionsTable.getGenerationSettings('session')?.reasoningEffort
  ).toBeUndefined()
  expect(
    (await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort
  ).toBeUndefined()
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')

  await fixture.sessionSettings.updateGenerationSettings('session', { temperature: 0.4 })
  expect(fixture.persistedReasoningEffort('session')).toBe(PERSISTED_REASONING_EFFORT_RESET)
  expect(
    (await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort
  ).toBeUndefined()
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')

  await fixture.sessionSettings.initSession('cleared-draft-session', {
    providerId,
    modelId,
    generationSettings: { reasoningEffort: undefined }
  })
  expect(fixture.persistedReasoningEffort('cleared-draft-session')).toBe(
    PERSISTED_REASONING_EFFORT_RESET
  )
  expect(
    (await fixture.sessionSettings.getGenerationSettings('cleared-draft-session'))?.reasoningEffort
  ).toBeUndefined()
  const draftBinding = fixture.database.data.dimSessionBindingsTable.bind(
    'cleared-draft-session',
    'native-draft-session'
  )
  await fixture.sessionSettings.prepare(draftBinding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')
})

it('applies a window-only session budget to the native configuration', async () => {
  const providerId = 'anthropic'
  const modelId = 'claude-window-only'
  const fixture = createFixture(providerId, 'anthropic', modelId)
  const modelConfig = fixture.settings.getModelConfig() as ModelConfig
  modelConfig.contextLength = 1_000_000
  modelConfig.maxTokens = 32_000

  await fixture.sessionSettings.initSession('window-only', {
    providerId,
    modelId,
    generationSettings: { contextLength: 8192 }
  })
  const binding = fixture.database.data.dimSessionBindingsTable.bind(
    'window-only',
    'native-window-only'
  )
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureLimits()).toEqual({ contextWindow: 8192, maxOutputTokens: 4096 })

  await fixture.sessionSettings.updateGenerationSettings('window-only', {
    contextLength: 32768
  })
  expect(fixture.latestConfigureLimits()).toEqual({
    contextWindow: 32768,
    maxOutputTokens: 16384
  })

  await fixture.sessionSettings.updateGenerationSettings('window-only', {
    contextLength: 48000
  })
  expect(fixture.latestConfigureLimits()).toEqual({
    contextWindow: 48000,
    maxOutputTokens: 24000
  })

  await fixture.sessionSettings.updateGenerationSettings('window-only', {
    contextLength: 2048
  })
  expect(fixture.latestConfigureLimits()).toEqual({
    contextWindow: 2048,
    maxOutputTokens: 1024
  })
})

it('configures an expanded window from the derived default output, not the model window', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'derived-window', {
    contextLength: 8192,
    maxTokens: 4096,
    derivedMaxTokens: true
  })
  await fixture.sessionSettings.initSession('derived-window', {
    providerId: fixture.providerId,
    modelId: 'derived-window',
    generationSettings: { contextLength: 48000 }
  })
  const binding = fixture.database.data.dimSessionBindingsTable.bind(
    'derived-window',
    'native-derived-window'
  )
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureLimits()).toEqual({
    contextWindow: 48000,
    maxOutputTokens: 24000
  })
  expect(fixture.latestConfigureConfig().maxTokens).toBe(24000)

  await fixture.sessionSettings.updateGenerationSettings('derived-window', {
    contextLength: 32768
  })
  expect(fixture.latestConfigureLimits()).toEqual({
    contextWindow: 32768,
    maxOutputTokens: 16384
  })
  expect(fixture.latestConfigureConfig().maxTokens).toBe(16384)
})

it.each([
  { contextLength: 8192, maxTokens: 32_000, expectedMaxTokens: 4096 },
  { contextLength: 2048, maxTokens: 8192, expectedMaxTokens: 1024 }
])(
  'configures a source-conflict model $contextLength/$maxTokens request as $expectedMaxTokens',
  async ({ contextLength, maxTokens, expectedMaxTokens }) => {
    const fixture = createFixture('anthropic', 'anthropic', 'source-conflict', {
      contextLength,
      maxTokens
    })
    await fixture.sessionSettings.initSession('source-conflict', {
      providerId: fixture.providerId,
      modelId: 'source-conflict'
    })
    const binding = fixture.database.data.dimSessionBindingsTable.bind(
      'source-conflict',
      `native-source-conflict-${contextLength}`
    )
    await fixture.sessionSettings.prepare(binding)

    expect(fixture.latestConfigureLimits()).toEqual({
      contextWindow: contextLength,
      maxOutputTokens: expectedMaxTokens
    })
    expect(fixture.latestConfigureConfig().maxTokens).toBe(expectedMaxTokens)
    expect(fixture.settings.getModelConfig()).toMatchObject({ contextLength, maxTokens })
  }
)

it('keeps an explicit model output when an expanded window is configured', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'explicit-window', {
    contextLength: 8192,
    maxTokens: 4096,
    derivedMaxTokens: false
  })
  await fixture.sessionSettings.initSession('explicit-window', {
    providerId: fixture.providerId,
    modelId: 'explicit-window',
    generationSettings: { contextLength: 48000 }
  })
  const binding = fixture.database.data.dimSessionBindingsTable.bind(
    'explicit-window',
    'native-explicit-window'
  )
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureLimits()).toEqual({
    contextWindow: 48000,
    maxOutputTokens: 4096
  })
  expect(fixture.latestConfigureConfig().maxTokens).toBe(4096)
})

it('reads the current auto compaction trigger on every prepare', async () => {
  let percent = 50
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5', {}, () => percent)
  await fixture.sessionSettings.initSession('compaction-current', {
    providerId: fixture.providerId,
    modelId: 'claude-fable-5'
  })
  const binding = fixture.database.data.dimSessionBindingsTable.bind(
    'compaction-current',
    'native-compaction-current'
  )
  const latest = () =>
    [...fixture.controlsCall.mock.calls]
      .reverse()
      .find(([operation]) => operation === 'native_compaction')?.[2] as
      | { autoCompactionTriggerPercent: number }
      | undefined

  await fixture.sessionSettings.prepare(binding)
  expect(latest()).toMatchObject({ autoCompactionTriggerPercent: 50 })
  percent = 80
  await fixture.sessionSettings.prepare(binding)
  expect(latest()).toMatchObject({ autoCompactionTriggerPercent: 80 })
})

it('passes the resolved auto compaction trigger to the native store', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5', {}, 50)
  await fixture.sessionSettings.initSession('compaction', {
    providerId: fixture.providerId,
    modelId: 'claude-fable-5'
  })
  const binding = fixture.database.data.dimSessionBindingsTable.bind(
    'compaction',
    'native-compaction'
  )
  await fixture.sessionSettings.prepare(binding)
  const call = [...fixture.controlsCall.mock.calls]
    .reverse()
    .find(([operation]) => operation === 'native_compaction')
  expect(call).toBeDefined()
  expect(call![2]).toMatchObject({ autoCompactionTriggerPercent: 50 })
})
