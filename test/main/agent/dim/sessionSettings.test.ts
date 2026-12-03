import { afterEach, expect, it, vi } from 'vitest'
import type { LLM_PROVIDER, ModelConfig } from '@shared/types/provider'
import type { ReasoningEffort } from '@shared/types/model-db'
import type { ProviderSettingsPort } from '@/provider/settings'
import { PERSISTED_REASONING_EFFORT_RESET } from '@/session/data/contracts'
import { DesktopSessionState } from '@/session/desktopSessionState'
import { DimModelCatalog } from '@/agent/dim/modelCatalog'
import { DimSessionSettings } from '@/agent/dim/sessionSettings'
import { dimDatabase } from './fixtures/database'

const profile = { agentId: 'fixture-agent' }
const databases: ReturnType<typeof dimDatabase>[] = []
afterEach(() => {
  for (const database of databases.splice(0)) database.sqlite.close()
})

function createFixture(providerId: string, apiType: 'anthropic' | 'gemini', modelId: string) {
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
    reasoning: true
  } as ModelConfig
  const settings = {
    getProviderById: (id: string) => (id === providerId ? provider : undefined),
    getModelStatus: () => true,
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
    configurationChanged: async () => {}
  })
  return {
    database,
    sessionSettings,
    controlsCall,
    nativeConfigure,
    profilesEnsure,
    provider,
    providerId
  }
}

async function prepare(
  fixture: ReturnType<typeof createFixture>,
  modelId: string,
  generationSettings: Record<string, unknown>
) {
  await fixture.sessionSettings.initSession('session', {
    providerId: fixture.providerId,
    modelId,
    generationSettings
  })
  const binding = fixture.database.data.dimSessionBindingsTable.bind('session', 'native-session')
  await fixture.sessionSettings.prepare(binding)
  const configure = fixture.controlsCall.mock.calls.find(
    ([operation]) => operation === 'native_configure'
  )
  expect(configure).toBeDefined()
  return configure![2] as { config: Record<string, unknown> }
}

it('prepares Anthropic native config from an always-enabled portrait', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5')
  const payload = await prepare(fixture, 'claude-fable-5', {
    reasoningEffort: 'none',
    thinkingBudget: 2048
  })

  expect(payload.config).toMatchObject({
    providerOptions: { anthropic: { thinking: { type: 'adaptive' } } },
    reasoning: { effort: 'medium' }
  })
  expect(payload.config).not.toMatchObject({
    providerOptions: { anthropic: { thinking: { type: 'disabled' } } }
  })
  expect(payload.config).not.toMatchObject({
    providerOptions: { anthropic: { thinking: { budgetTokens: expect.anything() } } }
  })
})

it('retains retired database values without exposing or sending them to native', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5')
  await fixture.sessionSettings.initSession('session', {
    providerId: fixture.providerId,
    modelId: 'claude-fable-5',
    generationSettings: { ...{ forceInterleavedThinkingCompat: true }, temperature: 0.6 }
  })
  const legacyValue = () =>
    fixture.database.sqlite
      .prepare(
        'SELECT force_interleaved_thinking_compat AS value FROM deepchat_sessions WHERE id = ?'
      )
      .get('session')?.value
  expect(legacyValue()).toBeNull()
  fixture.database.sqlite
    .prepare('UPDATE deepchat_sessions SET force_interleaved_thinking_compat = 1 WHERE id = ?')
    .run('session')

  expect(await fixture.sessionSettings.getGenerationSettings('session')).not.toHaveProperty(
    'forceInterleavedThinkingCompat'
  )
  expect(
    fixture.database.data.deepchatSessionsTable.getGenerationSettings('session')
  ).not.toHaveProperty('forceInterleavedThinkingCompat')
  await fixture.sessionSettings.updateGenerationSettings('session', { temperature: 0.5 })
  const binding = fixture.database.data.dimSessionBindingsTable.bind('session', 'native-session')
  await fixture.sessionSettings.prepare(binding)
  const configure = fixture.controlsCall.mock.calls.find(
    ([operation]) => operation === 'native_configure'
  )
  expect(configure).toBeDefined()
  expect(configure![2]).not.toHaveProperty('config.reasoning.interleavedThinking')
  expect(legacyValue()).toBe(1)
})

it('prepares Gemini effort without leaking its budget', async () => {
  const fixture = createFixture('gemini', 'gemini', 'gemini-3-flash')
  const payload = await prepare(fixture, 'gemini-3-flash', {
    reasoningEffort: 'high',
    thinkingBudget: 2048
  })

  expect(payload.config).toMatchObject({ reasoning: { effort: 'high' } })
  expect(payload.config).not.toMatchObject({ reasoning: { budgetTokens: expect.anything() } })
})

it('includes the configured native model when ensuring agent profiles', async () => {
  const fixture = createFixture('anthropic', 'anthropic', 'claude-fable-5')
  await fixture.sessionSettings.initSession('session', {
    providerId: fixture.providerId,
    modelId: 'claude-fable-5'
  })

  await fixture.sessionSettings.creation('session')
  expect(fixture.profilesEnsure).toHaveBeenLastCalledWith(
    expect.objectContaining({
      name: 'Fixture',
      model: { providerId: fixture.providerId, modelId: 'claude-fable-5' }
    })
  )

  const binding = fixture.database.data.dimSessionBindingsTable.bind('session', 'native-session')
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.profilesEnsure).toHaveBeenLastCalledWith(
    expect.objectContaining({
      name: 'Fixture',
      model: { providerId: fixture.providerId, modelId: 'claude-fable-5' }
    })
  )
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
    configurationChanged: async () => {}
  })

  const latestConfigureConfig = () => {
    const call = [...controlsCall.mock.calls]
      .reverse()
      .find(([operation]) => operation === 'native_configure')
    expect(call).toBeDefined()
    return (call![2] as { config: Record<string, unknown> }).config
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

  // Start an untouched chat while the model reasoning effort is unset.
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

  // Updating an unrelated setting keeps reasoning_effort NULL (untouched).
  await fixture.sessionSettings.updateGenerationSettings('untouched-session', { temperature: 0.5 })
  expect(fixture.persistedReasoningEffort('untouched-session')).toBeNull()

  // Later saving High in model settings is inherited by the untouched chat on reopen.
  fixture.modelConfig.reasoningEffort = 'high'
  expect(
    (await fixture.sessionSettings.getGenerationSettings('untouched-session'))?.reasoningEffort
  ).toBe('high')
  await fixture.sessionSettings.prepare(untouchedBinding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })

  // Opening a new chat with High saved in model settings starts with high.
  await fixture.sessionSettings.initSession('session', { providerId, modelId })
  expect((await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort).toBe(
    'high'
  )
  const binding = fixture.database.data.dimSessionBindingsTable.bind('session', 'native-session')
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })

  // Choosing None explicitly sends none.
  const noneSettings = await fixture.sessionSettings.updateGenerationSettings('session', {
    reasoningEffort: 'none'
  })
  expect(noneSettings.reasoningEffort).toBe('none')
  expect((await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort).toBe(
    'none'
  )
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'none' } })

  // Choosing Use default persists an explicit reset, stays unset after reload,
  // and omits reasoning.effort in the runtime parameter builder.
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

  // Updating an unrelated setting preserves the explicit reset across reload.
  await fixture.sessionSettings.updateGenerationSettings('session', { temperature: 0.4 })
  expect(fixture.persistedReasoningEffort('session')).toBe(PERSISTED_REASONING_EFFORT_RESET)
  expect(
    (await fixture.sessionSettings.getGenerationSettings('session'))?.reasoningEffort
  ).toBeUndefined()
  await fixture.sessionSettings.prepare(binding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')

  // A fresh session created with an explicit draft clear also stays unset after reload.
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

it('preserves model-setting inheritance for untouched Groq gpt-oss-20b chats while honoring explicit reset', async () => {
  const providerId = 'groq'
  const modelId = 'openai/gpt-oss-20b'
  const fixture = createUnsetDefaultEffortFixture({
    providerId,
    providerName: 'Groq',
    apiType: 'groq',
    baseUrl: 'https://api.groq.com/openai/v1',
    modelId,
    defaultEnabled: true,
    effortOptions: ['low', 'medium', 'high']
  })

  // Start two untouched chats while Groq openai/gpt-oss-20b reasoning effort is unset.
  await fixture.sessionSettings.initSession('untouched-groq', { providerId, modelId })
  await fixture.sessionSettings.initSession('reset-groq', { providerId, modelId })
  expect(fixture.persistedReasoningEffort('untouched-groq')).toBeNull()
  expect(fixture.persistedReasoningEffort('reset-groq')).toBeNull()

  const untouchedBinding = fixture.database.data.dimSessionBindingsTable.bind(
    'untouched-groq',
    'native-untouched-groq'
  )
  const resetBinding = fixture.database.data.dimSessionBindingsTable.bind(
    'reset-groq',
    'native-reset-groq'
  )
  await fixture.sessionSettings.prepare(untouchedBinding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')

  // Save High in model settings later and reopen the untouched chat: it must inherit high.
  fixture.modelConfig.reasoningEffort = 'high'
  expect(
    (await fixture.sessionSettings.getGenerationSettings('untouched-groq'))?.reasoningEffort
  ).toBe('high')
  await fixture.sessionSettings.prepare(untouchedBinding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })

  // Explicitly selecting Use default in a chat persists the reset and omits reasoning on reload,
  // without affecting untouched chats.
  const resetSettings = await fixture.sessionSettings.updateGenerationSettings('reset-groq', {
    reasoningEffort: undefined
  })
  expect(resetSettings.reasoningEffort).toBeUndefined()
  expect(fixture.persistedReasoningEffort('reset-groq')).toBe(PERSISTED_REASONING_EFFORT_RESET)
  expect(
    (await fixture.sessionSettings.getGenerationSettings('reset-groq'))?.reasoningEffort
  ).toBeUndefined()
  await fixture.sessionSettings.prepare(resetBinding)
  expect(fixture.latestConfigureConfig()).not.toHaveProperty('reasoning')

  expect(
    (await fixture.sessionSettings.getGenerationSettings('untouched-groq'))?.reasoningEffort
  ).toBe('high')
  await fixture.sessionSettings.prepare(untouchedBinding)
  expect(fixture.latestConfigureConfig()).toMatchObject({ reasoning: { effort: 'high' } })

  // Verify fork-settings resolution omits reasoningEffort for untouched NULL sessions and
  // explicitly includes reasoningEffort: undefined for explicitly reset sessions.
  fixture.modelConfig.reasoningEffort = undefined
  const untouchedForkSettings =
    await fixture.sessionSettings.getForkGenerationSettings('untouched-groq')
  expect(untouchedForkSettings).not.toBeNull()
  expect(untouchedForkSettings).not.toHaveProperty('reasoningEffort')

  const resetForkSettings = await fixture.sessionSettings.getForkGenerationSettings('reset-groq')
  expect(resetForkSettings).not.toBeNull()
  expect(resetForkSettings).toHaveProperty('reasoningEffort', undefined)
})

it('preserves absent reasoningEffort when forking budgetExclusiveWithEffort sessions', async () => {
  const database = dimDatabase()
  databases.push(database)
  const providerId = 'dashscope'
  const modelId = 'qwen3.8-max'
  const modelConfig = {
    contextLength: 128000,
    maxTokens: 4096,
    timeout: 60000,
    temperature: 0.7,
    topP: 0.9,
    functionCall: true,
    vision: false,
    reasoning: true,
    reasoningEffort: 'low'
  } as ModelConfig
  const settings = {
    getModelConfig: () => modelConfig,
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
        thinkingBudgetRange: { min: 0, max: 262144 },
        reasoningEffortDefault: 'xhigh',
        reasoningPortrait: {
          mode: 'effort',
          supported: true,
          effort: 'xhigh',
          effortOptions: ['none', 'low', 'medium', 'xhigh'],
          budgetExclusiveWithEffort: true,
          budget: { min: 0, max: 262144 }
        }
      }) as ReturnType<ProviderSettingsPort['getCapabilitySnapshot']>
  }
  const state = new DesktopSessionState({
    database: database.data,
    providerSettings: settings,
    promptSettings: { getDefaultSystemPrompt: async () => 'fixture prompt' }
  })

  await state.initSession('budget-source', {
    providerId,
    modelId,
    generationSettings: { thinkingBudget: 4096 }
  })
  const forkSettings = await state.getForkGenerationSettings('budget-source')
  expect(forkSettings).toMatchObject({ thinkingBudget: 4096 })
  expect(forkSettings).toHaveProperty('reasoningEffort', undefined)

  await state.initSession('budget-fork', {
    providerId,
    modelId,
    generationSettings: forkSettings ?? undefined
  })
  expect(await state.getGenerationSettings('budget-fork')).toMatchObject({
    thinkingBudget: 4096
  })
  expect((await state.getGenerationSettings('budget-fork'))?.reasoningEffort).toBeUndefined()
})
