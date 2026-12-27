import { describe, expect, it, vi } from 'vitest'
import { AgentSettings } from '@/agent/settings'
import { AgentLifecycleGate } from '@/agent/lifecycleGate'
import { BUILTIN_DEEPCHAT_AGENT_ID } from '@/agent/repository'
import { DEFAULT_DISABLED_AGENT_TOOLS } from '@shared/agentTools'
import type { CreateDeepChatAgentInput } from '@shared/types/agent-interface'

const createModelSelection = (providerId: string, modelId: string) => ({ providerId, modelId })

const createDeferred = <T>() => {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise
    reject = rejectPromise
  })
  return { promise, resolve, reject }
}

describe('AgentSettings ACP availability', () => {
  it('restores the previous state when disabling cannot stop active runtimes', async () => {
    const runtimeError = new Error('runtime busy')
    const setGlobalEnabled = vi.fn().mockReturnValue(true)
    const setAcpProviderEnabled = vi.fn()
    const clearAcpProviderModels = vi.fn()
    const clearAcpProviderModelStatus = vi.fn()
    const notifyAcpAgentsChanged = vi.fn(() => {
      throw new Error('window closed')
    })
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      acpCatalog: {
        getGlobalEnabled: vi.fn(() => true),
        setGlobalEnabled
      },
      getAcpAgents: vi.fn().mockResolvedValue([{ id: 'codex-acp' }]),
      provider: {
        refreshAcpProviderAgents: vi.fn().mockRejectedValue(runtimeError),
        setAcpProviderEnabled,
        clearAcpProviderModels,
        clearAcpProviderModelStatus
      },
      notifyAcpAgentsChanged
    }) as AgentSettings

    await expect(settings.setAcpEnabled(false)).rejects.toBe(runtimeError)

    expect(setGlobalEnabled).toHaveBeenNthCalledWith(1, false)
    expect(setGlobalEnabled).toHaveBeenNthCalledWith(2, true)
    expect(setAcpProviderEnabled).toHaveBeenCalledWith(true)
    expect(clearAcpProviderModels).not.toHaveBeenCalled()
    expect(clearAcpProviderModelStatus).toHaveBeenCalledTimes(1)
    expect(notifyAcpAgentsChanged).toHaveBeenCalledTimes(1)
  })
})

describe('AgentSettings ACP registry uninstall', () => {
  it('blocks registry uninstall before removing files when sessions remain', async () => {
    const uninstallRegistryAgent = vi.fn().mockResolvedValue(undefined)
    const clearRegistryAcpAgentInstallation = vi.fn()
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      getRegistryAgentOrThrow: vi.fn(() => ({
        id: 'codex-acp',
        name: 'Codex CLI',
        version: '0.10.0',
        distribution: {}
      })),
      repository: {
        hasAgentSessions: vi.fn(() => true),
        getAgentInstallState: vi.fn(),
        clearRegistryAcpAgentInstallation
      },
      launchSpecs: {
        uninstallRegistryAgent,
        selectRegistryDistribution: vi.fn()
      },
      handleAcpAgentsMutated: vi.fn()
    }) as AgentSettings

    await expect(settings.uninstallAcpRegistryAgent('codex-acp')).rejects.toThrow(
      'related conversations'
    )
    expect(uninstallRegistryAgent).not.toHaveBeenCalled()
    expect(clearRegistryAcpAgentInstallation).not.toHaveBeenCalled()
  })
})

describe('AgentSettings migrations', () => {
  it('leaves version 3 unset when app default migration fails', () => {
    const store = {
      set: vi.fn((key: string | Record<string, unknown>) => {
        if (typeof key !== 'string') throw new Error('settings write failed')
      })
    }
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      settings: store,
      skillMigrationSettings: { freezeLegacyMigrationTargets: vi.fn() },
      repository: {
        materializeLegacyInheritedDeepChatConfigs: vi.fn(() => ({
          materializedAgentIds: ['writer'],
          recoveredAgentIds: []
        })),
        resolveDeepChatAgentConfig: vi.fn(() => ({
          autoCompactionEnabled: false,
          autoCompactionTriggerThreshold: 70,
          autoCompactionRetainRecentPairs: 3
        }))
      }
    }) as AgentSettings

    expect(() => (settings as any).materializeIndependentDeepChatAgentConfigs()).toThrow(
      'settings write failed'
    )
    expect(store.set).not.toHaveBeenCalledWith('unifiedAgentsMigrationVersion', 3)
  })

  it('seeds required disabled tools into explicit agent configs once', () => {
    const repository = {
      ensureBuiltinDeepChatAgent: vi.fn(),
      listAgents: vi.fn(() => [
        { id: BUILTIN_DEEPCHAT_AGENT_ID },
        { id: 'deepchat-custom' },
        { id: 'deepchat-inherit' }
      ]),
      getDeepChatAgentConfig: vi.fn((agentId: string) =>
        agentId === BUILTIN_DEEPCHAT_AGENT_ID
          ? { disabledAgentTools: ['tool-a'] }
          : agentId === 'deepchat-custom'
            ? { disabledAgentTools: [] }
            : {}
      ),
      updateDeepChatAgent: vi.fn()
    }
    const store = { get: vi.fn(() => 1), set: vi.fn() }
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      repository,
      settings: store,
      buildLegacyBuiltinDeepChatConfig: vi.fn(() => ({})),
      syncRegistryAgentsToRepository: vi.fn()
    }) as AgentSettings

    ;(settings as any).initializeUnifiedAgents()

    expect(repository.updateDeepChatAgent).toHaveBeenNthCalledWith(1, BUILTIN_DEEPCHAT_AGENT_ID, {
      config: { disabledAgentTools: ['tool-a', ...DEFAULT_DISABLED_AGENT_TOOLS] }
    })
    expect(repository.updateDeepChatAgent).toHaveBeenNthCalledWith(2, 'deepchat-custom', {
      config: { disabledAgentTools: [...DEFAULT_DISABLED_AGENT_TOOLS] }
    })
    expect(store.set).toHaveBeenCalledWith('unifiedAgentsMigrationVersion', 2)
  })

  it('moves live legacy model selections into the built-in agent', () => {
    const values = new Map<string, unknown>([
      ['defaultModel', createModelSelection(' openai ', 'gpt-4o')],
      ['assistantModel', createModelSelection('openai', 'gpt-4o-mini')],
      ['defaultVisionModel', createModelSelection('google', 'gemini-2.5-flash')]
    ])
    const updateBuiltinDeepChatConfig = vi.fn()
    const store = {
      get: vi.fn((key: string) => values.get(key)),
      delete: vi.fn()
    }
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      settings: store,
      getBuiltinDeepChatConfig: vi.fn(() => ({
        defaultModelPreset: createModelSelection('laoshi', 'default'),
        assistantModel: createModelSelection('qwenlm', 'assistant'),
        visionModel: createModelSelection('qwenlm', 'vision')
      })),
      updateBuiltinDeepChatConfig
    }) as AgentSettings

    ;(settings as any).reconcileLegacyBuiltinAgentSelections()

    expect(updateBuiltinDeepChatConfig).toHaveBeenCalledWith({
      defaultModelPreset: createModelSelection('openai', 'gpt-4o'),
      assistantModel: createModelSelection('openai', 'gpt-4o-mini'),
      visionModel: createModelSelection('google', 'gemini-2.5-flash')
    })
    expect(store.delete).toHaveBeenCalledWith('defaultVisionModel')
  })
})

describe('AgentSettings app defaults', () => {
  it('reads and writes the app default model without mutating an Agent', () => {
    const values = new Map<string, unknown>([
      ['defaultModel', { providerId: ' openai ', modelId: ' gpt-4o ' }]
    ])
    const store = {
      get: vi.fn((key: string) => values.get(key)),
      set: vi.fn((key: string, value: unknown) => values.set(key, value)),
      delete: vi.fn((key: string) => values.delete(key))
    }
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      settings: store
    }) as AgentSettings

    expect(settings.getDefaultModel()).toEqual({ providerId: 'openai', modelId: 'gpt-4o' })

    settings.setDefaultModel({ providerId: 'anthropic', modelId: 'claude-sonnet' })
    expect(store.set).toHaveBeenCalledWith('defaultModel', {
      providerId: 'anthropic',
      modelId: 'claude-sonnet'
    })

    settings.setDefaultModel(undefined)
    expect(store.delete).toHaveBeenCalledWith('defaultModel')
  })
})

describe('AgentSettings DeepChat mutations', () => {
  it('snapshots app defaults when creating an Agent', async () => {
    const createDeepChatAgent = vi.fn((input: CreateDeepChatAgentInput) => ({
      id: 'writer',
      type: 'deepchat',
      name: input.name,
      enabled: true,
      source: 'manual'
    }))
    const notifyAgentCatalogChanged = vi.fn()
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      settings: {
        get: vi.fn((key: string) => {
          const values: Record<string, unknown> = {
            autoCompactionEnabled: false,
            autoCompactionTriggerThreshold: 63,
            autoCompactionRetainRecentPairs: 3.6
          }
          return values[key]
        })
      },
      repository: { createDeepChatAgent },
      notifyAgentCatalogChanged
    }) as AgentSettings

    await settings.createDeepChatAgent({ name: 'Defaulted' })
    await settings.createDeepChatAgent({
      name: 'Explicit',
      config: {
        systemPrompt: 'Concise.',
        disabledAgentTools: [],
        autoCompactionEnabled: true,
        autoCompactionTriggerThreshold: 73,
        autoCompactionRetainRecentPairs: 7.4
      }
    })

    expect(createDeepChatAgent).toHaveBeenNthCalledWith(1, {
      name: 'Defaulted',
      config: {
        disabledAgentTools: [...DEFAULT_DISABLED_AGENT_TOOLS],
        autoCompactionEnabled: false,
        autoCompactionTriggerThreshold: 65,
        autoCompactionRetainRecentPairs: 4
      }
    })
    expect(createDeepChatAgent).toHaveBeenNthCalledWith(2, {
      name: 'Explicit',
      config: {
        systemPrompt: 'Concise.',
        disabledAgentTools: [],
        autoCompactionEnabled: true,
        autoCompactionTriggerThreshold: 75,
        autoCompactionRetainRecentPairs: 7
      }
    })
    expect(notifyAgentCatalogChanged).toHaveBeenCalledTimes(2)
  })

  const createCleanupDebtStore = (initial: string[] = []) => {
    const values = new Map<string, unknown>()
    if (initial.length > 0) values.set('pendingAgentSkillCleanupIds', initial)
    return {
      values,
      store: {
        get: vi.fn((key: string) => values.get(key)),
        set: vi.fn((key: string, value: unknown) => values.set(key, value)),
        delete: vi.fn((key: string) => values.delete(key))
      }
    }
  }

  it('shares concurrent deletion work without clearing failed Skill cleanup debt', async () => {
    const skillCleanupStarted = createDeferred<void>()
    const skillCleanupRelease = createDeferred<void>()
    const cleanupDebt = createCleanupDebtStore()
    const repository = {
      canDeleteDeepChatAgent: vi.fn(() => true),
      deleteDeepChatAgent: vi.fn(() => true)
    }
    const cleanupDeletedAgent = vi.fn(async () => ({ cleanupPendingRestart: false }))
    const cleanupDeletedAgentSkills = vi.fn(async () => {
      skillCleanupStarted.resolve(undefined)
      await skillCleanupRelease.promise
    })
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      repository,
      settings: cleanupDebt.store,
      agentLifecycle: new AgentLifecycleGate(),
      cleanupDeletedAgent,
      cleanupDeletedAgentSkills,
      notifyAgentCatalogChanged: vi.fn()
    }) as AgentSettings

    const firstDeletion = settings.deleteDeepChatAgentWithCleanup('writer')
    await skillCleanupStarted.promise
    const secondDeletion = settings.deleteDeepChatAgentWithCleanup('writer')

    expect(cleanupDebt.values.get('pendingAgentSkillCleanupIds')).toEqual(['writer'])
    expect(repository.deleteDeepChatAgent).toHaveBeenCalledOnce()
    expect(cleanupDeletedAgent).toHaveBeenCalledOnce()
    expect(cleanupDeletedAgentSkills).toHaveBeenCalledOnce()

    skillCleanupRelease.reject(new Error('EBUSY: Skill root is in use'))
    await expect(Promise.all([firstDeletion, secondDeletion])).resolves.toEqual([
      { removed: true, cleanupPendingRestart: true },
      { removed: true, cleanupPendingRestart: true }
    ])
    expect(cleanupDebt.values.get('pendingAgentSkillCleanupIds')).toEqual(['writer'])
  })

  it('retries persisted Skill cleanup only after the Agent row is gone', async () => {
    const cleanupDebt = createCleanupDebtStore(['active-agent', 'deleted-agent'])
    const cleanupDeletedAgentSkills = vi.fn(async () => undefined)
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      settings: cleanupDebt.store,
      repository: {
        getAgent: vi.fn((agentId: string) => (agentId === 'active-agent' ? { id: agentId } : null))
      },
      cleanupDeletedAgentSkills
    }) as AgentSettings

    await settings.retryPendingDeletedAgentSkillCleanup()

    expect(cleanupDeletedAgentSkills).toHaveBeenCalledOnce()
    expect(cleanupDeletedAgentSkills).toHaveBeenCalledWith('deleted-agent')
    expect(cleanupDebt.values.has('pendingAgentSkillCleanupIds')).toBe(false)
  })

  it('isolates memory maintenance callback failures from config updates', async () => {
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      repository: { updateDeepChatAgent: vi.fn(() => ({ id: 'writer' })) },
      notifyMemoryConfigChanged: vi.fn(() => {
        throw new Error('arm failed')
      }),
      notifyAgentCatalogChanged: vi.fn()
    }) as AgentSettings

    await expect(
      settings.updateDeepChatAgent('writer', { config: { memoryEnabled: true } })
    ).resolves.toEqual({ id: 'writer' })
  })

  it('refreshes open sessions only when the auto compaction trigger changes', async () => {
    const refreshAgentSessions = vi.fn(async () => {})
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      repository: { updateDeepChatAgent: vi.fn(() => ({ id: 'writer' })) },
      events: { refreshAgentSessions },
      notifyMemoryConfigChanged: vi.fn(),
      notifyAgentCatalogChanged: vi.fn()
    }) as AgentSettings

    await settings.updateDeepChatAgent('writer', {
      config: { autoCompactionTriggerThreshold: 50 }
    })
    await settings.updateDeepChatAgent('writer', { config: { memoryEnabled: true } })

    expect(refreshAgentSessions).toHaveBeenCalledOnce()
    expect(refreshAgentSessions).toHaveBeenCalledWith('writer')
  })
})

describe('AgentSettings ACP notifications', () => {
  it('publishes catalog, model, and session changes before refreshing processes', async () => {
    const sequence: string[] = []
    const settings = Object.assign(Object.create(AgentSettings.prototype), {
      provider: {
        clearAcpProviderModelStatus: vi.fn(() => sequence.push('cache-clear')),
        refreshAcpProviderAgents: vi.fn(async () => sequence.push('process-refresh'))
      },
      events: {
        publishCatalogChanged: vi.fn(() => sequence.push('catalog')),
        publishAcpModelsChanged: vi.fn(() => sequence.push('models')),
        publishSessionsUpdated: vi.fn(() => sequence.push('sessions'))
      }
    }) as AgentSettings

    ;(settings as any).handleAcpAgentsMutated(['agent-1'])
    await vi.waitFor(() => expect(sequence).toContain('process-refresh'))

    expect(sequence).toEqual(['cache-clear', 'catalog', 'models', 'sessions', 'process-refresh'])
  })
})
