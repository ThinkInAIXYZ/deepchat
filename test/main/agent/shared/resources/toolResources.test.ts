import { SessionSettingsStore } from '@/session/data/settings'
import { describe, expect, it, vi } from 'vitest'
import {
  DeepChatToolResolver,
  MAX_RUN_TOOL_REQUIREMENT_NAME_BYTES,
  MAX_RUN_TOOL_UNIVERSE_SKILLS,
  MAX_SKILL_TOOL_REQUIREMENTS
} from '@/agent/shared/resources/toolResources'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  TOOL_EXECUTION,
  type MCPToolDefinition,
  type MCPToolDefinitionBase
} from '@shared/types/core/mcp'

const createResourceInstance = (agentId = 'deepchat') => {
  let cached: { profile: 'general'; fingerprint: string; tools: [] } | undefined
  return {
    getAgentId: vi.fn(() => agentId),
    getRuntimeState: vi.fn(() => ({
      status: 'idle',
      providerId: 'openai',
      modelId: 'gpt-4.1',
      permissionMode: 'full_access'
    })),
    getRuntimeActivatedSkills: vi.fn(() => []),
    getToolProfileCache: vi.fn(() => cached),
    setToolProfileCache: vi.fn((entry) => {
      cached = entry
    })
  }
}

const createScopeRegistry = (instance: unknown, assertCurrent = vi.fn()) =>
  ({
    getToolRegistryRevision: vi.fn(() => 1),
    getOrHydrateScope: vi.fn((sessionId: string) => ({ sessionId, instance })),
    getHydratedScope: vi.fn((sessionId: string) => ({
      sessionId,
      instance,
      state: () => undefined
    })),
    scopeFor: vi.fn(() => ({ assertCurrent }))
  }) as any

const agentTool = (
  name: string,
  overrides: Partial<MCPToolDefinitionBase> = {}
): MCPToolDefinition => ({
  source: 'agent',
  execution: TOOL_EXECUTION.read.parallel,
  type: 'function',
  function: {
    name,
    description: `${name} tool`,
    parameters: { type: 'object', properties: {} }
  },
  server: { name: 'agent-tools', icons: '', description: 'Agent tools' },
  ...overrides
})

const mcpTool = (visibleName: string, originalName: string): MCPToolDefinition => ({
  source: 'mcp',
  execution: TOOL_EXECUTION.read.parallel,
  type: 'function',
  function: {
    name: visibleName,
    description: `${visibleName} tool`,
    parameters: { type: 'object', properties: {} }
  },
  server: {
    name: 'remote',
    icons: '',
    description: 'Remote',
    id: '22222222-2222-4222-8222-222222222222',
    configGeneration: 1,
    bindingHash: 'a'.repeat(64)
  },
  raw: {
    name: originalName,
    inputSchema: { type: 'object', properties: {} }
  }
})

describe('DeepChatToolResolver Subagent capability', () => {
  it('refreshes the catalog from capability cache keys without event invalidation', async () => {
    let config: DeepChatAgentConfig = {
      subagentEnabled: true,
      subagents: [
        {
          id: 'reviewer',
          targetType: 'self',
          displayName: 'Reviewer',
          description: 'Review the result.'
        }
      ]
    }
    const row = {
      session_kind: 'regular' as const,
      subagent_enabled: 0
    }
    const getAllToolDefinitions = vi.fn().mockResolvedValue([])
    const resourceInstance = createResourceInstance()
    const resolver = new DeepChatToolResolver({
      agentSettings: {
        getSkillsEnabled: vi.fn(() => false),
        getAgentType: vi.fn(async () => 'deepchat'),
        resolveDeepChatAgentConfig: vi.fn(async () => config)
      },
      skillSettings: { isEnabled: vi.fn(() => false) },
      skillService: { getActiveSkills: vi.fn(), setActiveSkills: vi.fn() },
      sessions: new SessionSettingsStore(
        {
          newSessionsTable: {
            get: vi.fn(() => row),
            getDisabledAgentTools: vi.fn(() => [])
          }
        } as never,
        {} as never
      ),
      toolService: {
        getAllToolDefinitions,
        syncAgentToolContext: vi.fn()
      },
      registry: createScopeRegistry(resourceInstance),
      identity: {
        getAgentId: vi.fn(() => 'deepchat'),
        isAcpBackedSubagentSession: vi.fn(() => false)
      }
    } as any)

    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )
    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )
    expect(getAllToolDefinitions).toHaveBeenCalledTimes(1)
    expect(getAllToolDefinitions.mock.calls[0][0].subagentCapability).toMatchObject({
      available: true,
      slots: [expect.objectContaining({ id: 'reviewer' })]
    })

    row.subagent_enabled = 1
    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )
    expect(getAllToolDefinitions).toHaveBeenCalledTimes(1)

    config = {
      ...config,
      subagents: [{ ...config.subagents![0], description: 'Review security boundaries.' }]
    }
    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )
    expect(getAllToolDefinitions).toHaveBeenCalledTimes(2)
    expect(getAllToolDefinitions.mock.calls[1][0].subagentCapability.cacheKey).not.toBe(
      getAllToolDefinitions.mock.calls[0][0].subagentCapability.cacheKey
    )

    config = { ...config, subagentEnabled: false }
    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )
    expect(getAllToolDefinitions).toHaveBeenCalledTimes(3)
    expect(getAllToolDefinitions.mock.calls[2][0].subagentCapability).toMatchObject({
      available: false,
      reason: 'policy_disabled'
    })
  })

  it('intersects parent and target tool authority for Subagent catalog and dispatch', async () => {
    const getAllToolDefinitions = vi.fn().mockResolvedValue([])
    let parentExists = true
    const resourceInstance = createResourceInstance('reviewer')
    const resolveDeepChatAgentConfig = vi.fn(async (agentId: string) =>
      agentId === 'parent-agent'
        ? {
            disabledAgentTools: ['read'],
            enabledMcpServerIds: ['mcp-a', 'mcp-b']
          }
        : {
            disabledAgentTools: ['edit'],
            enabledMcpServerIds: ['mcp-b', 'mcp-c']
          }
    )
    const resolver = new DeepChatToolResolver({
      agentSettings: {
        getAgentType: vi.fn(async () => 'deepchat'),
        resolveDeepChatAgentConfig
      },
      skillSettings: { isEnabled: vi.fn(() => false) },
      skillService: { getActiveSkills: vi.fn(), validateSkillNames: vi.fn() },
      sessions: new SessionSettingsStore(
        {
          newSessionsTable: {
            get: vi.fn((sessionId: string) =>
              sessionId === 'child-1'
                ? {
                    agent_id: 'reviewer',
                    session_kind: 'subagent',
                    parent_session_id: 'parent-1'
                  }
                : parentExists
                  ? { agent_id: 'parent-agent', session_kind: 'regular' }
                  : null
            ),
            getDisabledAgentTools: vi.fn((sessionId: string) =>
              sessionId === 'child-1' ? ['write'] : ['exec']
            )
          }
        } as never,
        {} as never
      ),
      toolService: {
        getAllToolDefinitions,
        syncAgentToolContext: vi.fn()
      },
      registry: createScopeRegistry(resourceInstance),
      identity: {
        getAgentId: vi.fn((sessionId: string) =>
          sessionId === 'child-1' ? 'reviewer' : 'parent-agent'
        ),
        isAcpBackedSubagentSession: vi.fn(() => false)
      }
    } as any)

    await resolver.loadToolDefinitionsForSession(
      'child-1',
      '/repo',
      undefined,
      resourceInstance as any
    )

    expect(getAllToolDefinitions).toHaveBeenCalledWith(
      expect.objectContaining({
        sessionKind: 'subagent',
        disabledAgentTools: ['edit', 'exec', 'read', 'write'],
        enabledMcpServerIds: ['mcp-b']
      })
    )
    await expect(
      resolver.resolveAgentExtensionPolicy('child-1', resourceInstance as any)
    ).resolves.toEqual({ enabledMcpServerIds: ['mcp-b'] })
    parentExists = false
    await expect(
      resolver.resolveAgentExtensionPolicy('child-1', resourceInstance as any)
    ).rejects.toThrow('has no resolvable parent tool policy')
    expect(getAllToolDefinitions).toHaveBeenCalledTimes(1)
  })

  it('keeps extension policy when Agent type resolution fails closed', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const getAllToolDefinitions = vi.fn().mockResolvedValue([])
    const resourceInstance = createResourceInstance('custom-agent')
    const resolver = new DeepChatToolResolver({
      agentSettings: {
        getSkillsEnabled: vi.fn(() => false),
        getAgentType: vi.fn().mockRejectedValue(new Error('catalog unavailable')),
        resolveDeepChatAgentConfig: vi.fn(async () => ({
          enabledMcpServerIds: ['server-a'],
          subagentEnabled: true,
          subagents: [
            {
              id: 'reviewer',
              targetType: 'self',
              displayName: 'Reviewer',
              description: ''
            }
          ]
        }))
      },
      skillSettings: { isEnabled: vi.fn(() => false) },
      skillService: { getActiveSkills: vi.fn(), setActiveSkills: vi.fn() },
      sessions: new SessionSettingsStore(
        {
          newSessionsTable: {
            get: vi.fn(() => ({ session_kind: 'regular' })),
            getDisabledAgentTools: vi.fn(() => [])
          }
        } as never,
        {} as never
      ),
      toolService: { getAllToolDefinitions },
      registry: createScopeRegistry(resourceInstance),
      identity: {
        getAgentId: vi.fn(() => 'custom-agent'),
        isAcpBackedSubagentSession: vi.fn(() => false)
      }
    } as any)

    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )

    expect(getAllToolDefinitions).toHaveBeenCalledWith(
      expect.objectContaining({
        enabledMcpServerIds: ['server-a'],
        subagentCapability: expect.objectContaining({
          available: false,
          reason: 'unsupported_session'
        })
      })
    )
    expect(warnSpy).toHaveBeenCalledWith(
      '[DeepChatAgent] Failed to resolve Agent type for tool policy custom-agent:',
      expect.any(Error)
    )
    warnSpy.mockRestore()
  })

  it('fails closed without misreporting config resolution failures as an explicit disable', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const getAllToolDefinitions = vi.fn().mockResolvedValue([])
    const resourceInstance = createResourceInstance()
    const resolver = new DeepChatToolResolver({
      agentSettings: {
        getSkillsEnabled: vi.fn(() => false),
        getAgentType: vi.fn(async () => 'deepchat'),
        resolveDeepChatAgentConfig: vi.fn().mockRejectedValue(new Error('config unavailable'))
      },
      skillSettings: { isEnabled: vi.fn(() => false) },
      skillService: { getActiveSkills: vi.fn(), setActiveSkills: vi.fn() },
      sessions: new SessionSettingsStore(
        {
          newSessionsTable: {
            get: vi.fn(() => ({ session_kind: 'regular', subagent_enabled: 1 })),
            getDisabledAgentTools: vi.fn(() => [])
          }
        } as never,
        {} as never
      ),
      toolService: { getAllToolDefinitions },
      registry: createScopeRegistry(resourceInstance),
      identity: {
        getAgentId: vi.fn(() => 'deepchat'),
        isAcpBackedSubagentSession: vi.fn(() => false)
      }
    } as any)

    await resolver.loadToolDefinitionsForSession(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )

    expect(getAllToolDefinitions).toHaveBeenCalledWith(
      expect.objectContaining({
        subagentCapability: expect.objectContaining({
          available: false,
          reason: 'no_valid_slots'
        })
      })
    )
    expect(warnSpy).toHaveBeenCalledWith(
      '[DeepChatAgent] Failed to resolve tool policy for agent deepchat:',
      expect.any(Error)
    )
    warnSpy.mockRestore()
  })
})

describe('DeepChatToolResolver Agent Skill scope', () => {
  const createResolver = (agentType: 'deepchat' | 'acp' = 'deepchat') => {
    const getAllToolDefinitions = vi.fn().mockResolvedValue([])
    const resourceInstance = createResourceInstance('writer')
    const resolveDeepChatAgentConfig = vi.fn(async () => ({
      enabledSkillNames: ['legacy-only'],
      enabledMcpServerIds: ['mcp-a']
    }))
    const skillService = {
      getActiveSkills: vi.fn().mockResolvedValue(['owned-a', 'owned-b']),
      validateSkillNames: vi.fn(async (_agentId: string, names: string[]) =>
        names.filter((name) => name === 'owned-a' || name === 'owned-b')
      ),
      revalidateActiveSkillsForAgent: vi.fn().mockResolvedValue(['owned-b'])
    }
    const resolver = new DeepChatToolResolver({
      agentSettings: {
        getAgentType: vi.fn(async () => agentType),
        resolveDeepChatAgentConfig
      },
      skillSettings: { isEnabled: vi.fn(() => true) },
      skillService,
      sessions: new SessionSettingsStore(
        {
          newSessionsTable: {
            get: vi.fn(() => ({ session_kind: 'regular' })),
            getDisabledAgentTools: vi.fn(() => [])
          }
        } as never,
        {} as never
      ),
      toolService: { getAllToolDefinitions },
      registry: createScopeRegistry(resourceInstance),
      identity: {
        getAgentId: vi.fn(() => 'writer'),
        isAcpBackedSubagentSession: vi.fn(() => false)
      }
    } as any)

    return {
      resolver,
      resourceInstance,
      skillService,
      getAllToolDefinitions,
      resolveDeepChatAgentConfig
    }
  }

  it('does not reuse a compatible catalog cache for fail-closed refreshes', async () => {
    const { resolver, resourceInstance, skillService, getAllToolDefinitions } = createResolver()
    skillService.getActiveSkills.mockResolvedValue(['owned-a'])
    getAllToolDefinitions
      .mockResolvedValueOnce([])
      .mockRejectedValueOnce(new Error('strict catalog unavailable'))
    const catalog = resolver.createSessionToolCatalogPort(
      'session-1',
      null,
      resourceInstance as any
    )

    await expect(catalog.resolve({ activeSkillNames: ['owned-a'] })).resolves.toEqual([])
    await expect(
      catalog.resolve({ activeSkillNames: ['owned-a'], failClosed: true })
    ).rejects.toThrow('strict catalog unavailable')
    expect(getAllToolDefinitions).toHaveBeenCalledTimes(2)
    expect(getAllToolDefinitions.mock.calls[1][0]).toMatchObject({ requireCompleteCatalog: true })
  })

  it('rejects strict refreshes when validation omits a requested runtime Skill', async () => {
    const { resolver, resourceInstance, skillService, getAllToolDefinitions } = createResolver()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    skillService.validateSkillNames.mockResolvedValue([])
    const catalog = resolver.createSessionToolCatalogPort(
      'session-1',
      null,
      resourceInstance as any
    )

    await expect(catalog.resolve({ activeSkillNames: ['owned-a'] })).resolves.toEqual([])
    await expect(
      catalog.resolve({ activeSkillNames: ['owned-a'], failClosed: true })
    ).rejects.toThrow('did not preserve the requested Skill set')
    expect(getAllToolDefinitions).toHaveBeenCalledOnce()
    warnSpy.mockRestore()
  })

  it('propagates Agent policy failures only for fail-closed runtime refreshes', async () => {
    const { resolver, resourceInstance, resolveDeepChatAgentConfig, getAllToolDefinitions } =
      createResolver()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    resolveDeepChatAgentConfig.mockRejectedValue(new Error('Agent policy unavailable'))
    const catalog = resolver.createSessionToolCatalogPort(
      'session-1',
      null,
      resourceInstance as any
    )

    await expect(catalog.resolve({ activeSkillNames: ['owned-a'] })).resolves.toEqual([])
    expect(getAllToolDefinitions).toHaveBeenCalledOnce()
    await expect(
      catalog.resolve({ activeSkillNames: ['owned-a'], failClosed: true })
    ).rejects.toThrow('Agent policy unavailable')
    expect(getAllToolDefinitions).toHaveBeenCalledOnce()
    expect(warnSpy).toHaveBeenCalledTimes(2)
    warnSpy.mockRestore()
  })
})

describe('DeepChatToolResolver Run definition universe', () => {
  const createUniverseResolver = (options?: {
    metadata?: Array<{ name: string; allowedTools?: string[] }>
    activeSkills?: string[]
    definitions?: MCPToolDefinition[]
    acpBacked?: boolean
    assertCurrent?: () => void
    sessionKind?: 'regular' | 'subagent'
    rejectParentPolicy?: boolean
  }) => {
    const resourceInstance = createResourceInstance('writer')
    const skillService = {
      getActiveSkills: vi.fn().mockResolvedValue(options?.activeSkills ?? []),
      snapshotPersistedActiveSkillNames: vi.fn(() => options?.activeSkills ?? []),
      getMetadataList: vi.fn().mockResolvedValue(options?.metadata ?? []),
      snapshotCachedMetadataList: vi.fn((_agentId: string, snapshotOptions: { maxItems: number }) =>
        (options?.metadata?.length ?? 0) > snapshotOptions.maxItems
          ? {
              state: 'overflow' as const,
              minimumItemCount: snapshotOptions.maxItems + 1
            }
          : {
              state: 'ready' as const,
              skills: options?.metadata ?? []
            }
      ),
      validateSkillNames: vi.fn(async (_agentId: string, names: string[]) => names),
      revalidateActiveSkillsForAgent: vi.fn()
    }
    const getToolDefinitionUniverse = vi.fn().mockResolvedValue({
      definitions: options?.definitions ?? [],
      complete: true,
      unavailableSourceCount: 0
    })
    const getAllToolDefinitions = vi.fn()
    const resolveDeepChatAgentConfig = vi.fn(async (agentId: string) => {
      if (options?.rejectParentPolicy && agentId === 'parent-agent') {
        throw new Error('private-parent-policy-error')
      }
      return { enabledMcpServerIds: ['mcp-a'] }
    })
    const resolver = new DeepChatToolResolver({
      agentSettings: {
        getAgentType: vi.fn(async () => 'deepchat'),
        resolveDeepChatAgentConfig
      },
      skillSettings: { isEnabled: vi.fn(() => true) },
      skillService,
      sessions: new SessionSettingsStore(
        {
          newSessionsTable: {
            get: vi.fn((sessionId: string) =>
              sessionId === 'parent-session'
                ? { agent_id: 'parent-agent', session_kind: 'regular' }
                : {
                    session_kind: options?.sessionKind ?? 'regular',
                    ...(options?.sessionKind === 'subagent'
                      ? { parent_session_id: 'parent-session' }
                      : {})
                  }
            ),
            getDisabledAgentTools: vi.fn(() => ['exec'])
          }
        } as never,
        {} as never
      ),
      toolService: { getAllToolDefinitions, getToolDefinitionUniverse },
      registry: createScopeRegistry(resourceInstance, options?.assertCurrent),
      identity: {
        getAgentId: vi.fn(() => 'writer'),
        isAcpBackedSubagentSession: vi.fn(() => options?.acpBacked === true)
      }
    } as any)
    return {
      resolver,
      resourceInstance,
      skillService,
      getAllToolDefinitions,
      getToolDefinitionUniverse,
      resolveDeepChatAgentConfig
    }
  }

  it('builds conditional definitions from every visible Agent Skill without activating them', async () => {
    const read = agentTool('read')
    const remote = mcpTool('remote__search', 'remote_search')
    const { resolver, resourceInstance, getAllToolDefinitions, getToolDefinitionUniverse } =
      createUniverseResolver({
        activeSkills: ['active-skill'],
        metadata: [
          { name: 'inactive-skill', allowedTools: ['remote_search'] },
          { name: 'active-skill', allowedTools: ['Read'] },
          { name: 'no-requirements' }
        ],
        definitions: [remote, read]
      })

    const result = await resolver.resolveRunToolDefinitionUniverse(
      'session-1',
      '/workspace',
      undefined,
      resourceInstance as any
    )

    expect(result).toMatchObject({
      status: 'resolved',
      complete: true,
      mandatoryAdmissionBlocked: false,
      activeSkillNames: ['active-skill'],
      degradationCounts: []
    })
    expect(result.skillRequirements.map((requirement) => requirement.skillName)).toEqual([
      'active-skill',
      'inactive-skill',
      'no-requirements'
    ])
    expect(result.skillRequirements.every((requirement) => requirement.activatable)).toBe(true)
    expect(result.skillRequirements[0].requiredStableTargetKeys).toHaveLength(1)
    expect(result.skillRequirements[1].requiredStableTargetKeys).toHaveLength(1)
    expect(getToolDefinitionUniverse).toHaveBeenCalledWith(
      expect.objectContaining({
        agentId: 'writer',
        disabledAgentTools: ['exec'],
        enabledMcpServerIds: ['mcp-a'],
        activeSkillNames: ['active-skill', 'inactive-skill', 'no-requirements']
      })
    )
    expect(getAllToolDefinitions).not.toHaveBeenCalled()
    expect(Object.isFrozen(result)).toBe(true)
    expect(Object.isFrozen(result.skillRequirements)).toBe(true)
  })

  it.each([null, '/workspace'])('bounds Skill catalogs for projectDir=%s', async (projectDir) => {
    const metadata = Array.from({ length: MAX_RUN_TOOL_UNIVERSE_SKILLS + 1 }, (_, index) => ({
      name: `inactive-${index}`
    }))
    const { resolver, resourceInstance, getToolDefinitionUniverse } = createUniverseResolver({
      activeSkills: ['active-missing'],
      metadata
    })

    const result = await resolver.resolveRunToolDefinitionUniverse(
      'session-1',
      projectDir,
      undefined,
      resourceInstance as any
    )

    expect(result).toMatchObject({
      status: 'degraded',
      complete: false,
      mandatoryAdmissionBlocked: true,
      activeSkillNames: ['active-missing']
    })
    expect(result.skillRequirements).toEqual([
      {
        skillName: 'active-missing',
        activeAtRunStart: true,
        activatable: false,
        requiredStableTargetKeys: [],
        issueCodes: ['active-skill-metadata-not-admitted']
      }
    ])
    expect(result.degradationCounts).toContainEqual({ code: 'skill-limit-exceeded', count: 1 })
    expect(result.degradationCounts).toContainEqual({
      code: 'active-skill-metadata-not-admitted',
      count: 1
    })
    expect(getToolDefinitionUniverse).toHaveBeenCalledWith(
      expect.objectContaining({ activeSkillNames: [] })
    )
  })

  it('rejects oversized and invalid Skill requirements before reading their contents', async () => {
    const oversizedAllowedTools = new Array<string>(MAX_SKILL_TOOL_REQUIREMENTS + 1)
    const oversizedEntryRead = vi.fn(() => {
      throw new Error('oversized-entry-read')
    })
    Object.defineProperty(oversizedAllowedTools, 0, {
      configurable: true,
      enumerable: true,
      get: oversizedEntryRead
    })
    const { resolver, resourceInstance } = createUniverseResolver({
      activeSkills: ['oversized', 'invalid', 'null-byte'],
      metadata: [
        { name: 'oversized', allowedTools: oversizedAllowedTools },
        {
          name: 'invalid',
          allowedTools: ['x'.repeat(MAX_RUN_TOOL_REQUIREMENT_NAME_BYTES + 1)]
        },
        { name: 'null-byte', allowedTools: ['read\0write'] }
      ]
    })

    const result = await resolver.resolveRunToolDefinitionUniverse(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )

    expect(oversizedEntryRead).not.toHaveBeenCalled()
    expect(result.mandatoryAdmissionBlocked).toBe(true)
    expect(result.skillRequirements).toEqual([
      expect.objectContaining({
        skillName: 'invalid',
        issueCodes: ['skill-requirement-invalid']
      }),
      expect.objectContaining({
        skillName: 'null-byte',
        issueCodes: ['skill-requirement-invalid']
      }),
      expect.objectContaining({
        skillName: 'oversized',
        issueCodes: ['requirement-limit-exceeded']
      })
    ])
  })

  it('degrades accessor-backed Skill inputs without invoking accessors', async () => {
    const activeSkills = ['safe']
    const activeSkillRead = vi.fn(() => 'safe')
    Object.defineProperty(activeSkills, 0, {
      configurable: true,
      enumerable: true,
      get: activeSkillRead
    })
    const metadataNameRead = vi.fn(() => 'unsafe')
    const unsafeMetadata = {} as { name: string; allowedTools?: string[] }
    Object.defineProperty(unsafeMetadata, 'name', {
      configurable: true,
      enumerable: true,
      get: metadataNameRead
    })
    const { resolver, resourceInstance, skillService, getToolDefinitionUniverse } =
      createUniverseResolver({ metadata: [unsafeMetadata] })
    skillService.snapshotPersistedActiveSkillNames.mockReturnValueOnce(activeSkills)

    const activeResult = await resolver.resolveRunToolDefinitionUniverse(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )

    expect(activeResult.degradationCounts).toEqual([
      { code: 'active-skill-snapshot-invalid', count: 1 }
    ])
    expect(activeSkillRead).not.toHaveBeenCalled()
    expect(getToolDefinitionUniverse).not.toHaveBeenCalled()

    skillService.snapshotPersistedActiveSkillNames.mockReturnValueOnce([])
    const metadataResult = await resolver.resolveRunToolDefinitionUniverse(
      'session-1',
      null,
      undefined,
      resourceInstance as any
    )
    expect(metadataResult.degradationCounts).toContainEqual({
      code: 'skill-metadata-invalid',
      count: 1
    })
    expect(metadataNameRead).not.toHaveBeenCalled()
  })
})
