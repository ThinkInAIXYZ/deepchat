import { describe, expect, it } from 'vitest'
import type { ChatMessage } from '@shared/types/core/chat-message'
import type { MCPToolDefinition } from '@shared/types/core/mcp'
import { TOOL_EXECUTION } from '@shared/types/core/mcp'
import type { SessionToolProfileKind as DeepChatToolProfileKind } from '@/agent/shared/resources/sessionResources'
import { SessionResources as DeepChatAgentInstance } from '@/agent/shared/resources/sessionResources'
import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import type { RunToolDefinitionUniverse } from '@/agent/shared/resources/toolResources'
import { buildCanonicalToolCatalog } from '@/tool/catalog/toolSurface'
import {
  TOOL_SURFACE_P0A_SHADOW_POLICY,
  ToolSurfaceShadowDiagnosticsCollector,
  ToolSurfaceShadowDiagnosticsRegistry
} from '@/tool/catalog/toolSurfaceDiagnostics'

function agentTool(name: string, options: { description?: string } = {}): MCPToolDefinition {
  return {
    type: 'function',
    function: {
      name,
      description: options.description ?? name,
      parameters: { type: 'object', properties: {} }
    },
    server: {
      name: 'agent-core',
      icons: '',
      description: 'Agent core tools'
    },
    source: 'agent',
    execution: TOOL_EXECUTION.read.parallel
  }
}

function universe(
  definitions: MCPToolDefinition[],
  overrides: Partial<RunToolDefinitionUniverse> = {}
): RunToolDefinitionUniverse {
  return {
    status: 'resolved',
    complete: true,
    mandatoryAdmissionBlocked: false,
    definitions,
    activeSkillNames: [],
    skillRequirements: [],
    degradationCounts: [],
    ...overrides
  }
}

function collector(
  options: {
    sampleCapacity?: number
    policy?: typeof TOOL_SURFACE_P0A_SHADOW_POLICY
    toolProfile?: DeepChatToolProfileKind
  } = {}
): ToolSurfaceShadowDiagnosticsCollector {
  return new ToolSurfaceShadowDiagnosticsCollector({
    scope: {
      sessionId: 'session-1',
      providerId: 'provider-1',
      modelId: 'model-1',
      toolProfile: options.toolProfile ?? 'code'
    },
    ...(options.sampleCapacity === undefined ? {} : { sampleCapacity: options.sampleCapacity }),
    ...(options.policy === undefined ? {} : { policy: options.policy })
  })
}

function assistantToolMessage(name: string): ChatMessage {
  return {
    role: 'assistant',
    tool_calls: [
      {
        id: 'opaque-id',
        type: 'function',
        function: { name, arguments: '{"path":"private"}' }
      }
    ]
  }
}

function deferred<T>() {
  let resolve: (value: T) => void = () => undefined
  const promise = new Promise<T>((promiseResolve) => {
    resolve = promiseResolve
  })
  return { promise, resolve }
}

describe('Tool Surface shadow diagnostics selection', () => {
  it('combines policy, profile, active Skill, and recent selection inputs', () => {
    const diagnostics = collector({
      policy: {
        ...TOOL_SURFACE_P0A_SHADOW_POLICY,
        policyVersion: 'selection-test-v1',
        enterToolCount: 1,
        exitToolCount: 0
      }
    })
    const definitions = [
      agentTool('read'),
      agentTool('tape_search'),
      agentTool('skill_tool'),
      agentTool('recent_tool'),
      agentTool('hidden_until_search')
    ]
    const skillTarget = buildCanonicalToolCatalog(definitions).entries.find(
      (entry) => entry.target.providerVisibleName === 'skill_tool'
    )!.stableTargetKey
    diagnostics.startRun({
      universe: universe(definitions, {
        activeSkillNames: ['active-skill'],
        skillRequirements: [
          {
            skillName: 'active-skill',
            activeAtRunStart: true,
            activatable: true,
            requiredStableTargetKeys: [skillTarget],
            issueCodes: []
          }
        ]
      }),
      eligibleDefinitions: definitions,
      initialViewRequestSeq: 1,
      messages: [assistantToolMessage('recent_tool')]
    })

    expect(diagnostics.snapshot()).toMatchObject({
      policyVersion: 'selection-test-v1',
      runs: { virtualizationTriggered: 1 },
      surface: {
        eligibleToolCount: { p50: 5 },
        hypotheticalActiveToolCount: { p50: 5 }
      }
    })
  })

  it('excludes ACP, reports incomplete universes, and fails collection open', () => {
    const diagnostics = collector()
    diagnostics.startRun({
      universe: universe([], { status: 'degraded', complete: false }),
      eligibleDefinitions: [],
      initialViewRequestSeq: 1
    })
    diagnostics.startRun({
      universe: universe([], {
        status: 'acp-excluded',
        complete: false,
        mandatoryAdmissionBlocked: true
      }),
      eligibleDefinitions: [],
      initialViewRequestSeq: 2
    })
    diagnostics.startRun({
      universe: universe([
        agentTool('duplicate'),
        agentTool('duplicate', { description: 'conflicting duplicate' })
      ]),
      eligibleDefinitions: [],
      initialViewRequestSeq: 3
    })
    diagnostics.startRun({
      universe: null,
      eligibleDefinitions: [],
      initialViewRequestSeq: 4
    })

    expect(diagnostics.snapshot().runs).toMatchObject({
      observed: 4,
      measured: 0,
      degraded: 2,
      acpExcluded: 1,
      mandatoryAdmissionBlocked: 0,
      collectorFailures: 1,
      surfaceRelationCounts: { first: 0, unchanged: 0, changed: 0, unavailable: 4 }
    })
  })
})

describe('Tool Surface shadow diagnostics registry', () => {
  it('isolates provider/model/profile lineages and invalidates evicted recorders', () => {
    const registry = new ToolSurfaceShadowDiagnosticsRegistry({ maxLineagesPerInstance: 1 })
    const instance = new DeepChatAgentInstance(toAppSessionId('session-1'))
    const definitions = [agentTool('read')]
    const firstScope = {
      sessionId: 'session-1',
      providerId: 'provider-1',
      modelId: 'model-1',
      toolProfile: 'code' as const
    }
    const first = registry.startRun({
      instance,
      scope: firstScope,
      universe: universe(definitions),
      eligibleDefinitions: definitions,
      initialViewRequestSeq: 1
    })
    registry.startRun({
      instance,
      scope: { ...firstScope, modelId: 'model-2' },
      universe: universe(definitions),
      eligibleDefinitions: definitions,
      initialViewRequestSeq: 2
    })
    first.recordProviderAttempt({
      requestSeq: 1,
      physicalAttempt: 1,
      usage: { inputTokens: 100 }
    })

    expect(registry.snapshot({ instance, scope: firstScope })).toBeNull()
    expect(
      registry.snapshot({ instance, scope: { ...firstScope, modelId: 'model-2' } })
    ).toMatchObject({
      runs: { observed: 1 },
      initialViewAttempts: { observed: 0 }
    })
  })

  it('cancels and invalidates deferred Runs when their Session instance is cleared', async () => {
    const registry = new ToolSurfaceShadowDiagnosticsRegistry()
    const instance = new DeepChatAgentInstance(toAppSessionId('session-1'))
    const scope = {
      sessionId: 'session-1',
      providerId: 'provider-1',
      modelId: 'model-1',
      toolProfile: 'general' as const
    }
    const pendingUniverse = deferred<RunToolDefinitionUniverse | null>()
    let cancelled = 0
    const recorder = registry.startDeferredRun({
      instance,
      scope,
      universe: pendingUniverse.promise,
      cancelUniverse: () => {
        cancelled += 1
      },
      eligibleDefinitions: [],
      initialViewRequestSeq: 1
    })
    recorder.recordProviderAttempt({
      requestSeq: 1,
      physicalAttempt: 1,
      usage: { inputTokens: 10 }
    })

    registry.clear(instance)
    pendingUniverse.resolve(universe([]))
    await Promise.resolve()

    expect(cancelled).toBe(1)
    expect(registry.snapshot({ instance, scope })).toBeNull()
  })

  it('admits at most sixteen scheduled Runs and releases capacity after cancellation', async () => {
    const registry = new ToolSurfaceShadowDiagnosticsRegistry()
    const instance = new DeepChatAgentInstance(toAppSessionId('session-1'))
    const scope = {
      sessionId: 'session-1',
      providerId: 'provider-1',
      modelId: 'model-1',
      toolProfile: 'general' as const
    }
    const signals: AbortSignal[] = []
    const never = new Promise<RunToolDefinitionUniverse>(() => undefined)
    const resolveUniverse = vi.fn((signal: AbortSignal) => {
      signals.push(signal)
      return never
    })
    for (let index = 0; index < 17; index += 1) {
      registry.scheduleDeferredRun({
        instance,
        scope,
        resolveUniverse,
        isCurrent: () => true,
        eligibleDefinitions: [],
        initialViewRequestSeq: index + 1,
        providerAttempts: []
      })
    }
    await new Promise<void>((resolve) => setImmediate(resolve))

    expect(resolveUniverse).toHaveBeenCalledTimes(16)
    registry.cancelPending(instance)
    expect(signals).toHaveLength(16)
    expect(signals.every((signal) => signal.aborted)).toBe(true)

    const replacementSource = vi.fn(async () => universe([]))
    registry.scheduleDeferredRun({
      instance,
      scope,
      resolveUniverse: replacementSource,
      isCurrent: () => true,
      eligibleDefinitions: [],
      initialViewRequestSeq: 18,
      providerAttempts: []
    })
    await new Promise<void>((resolve) => setImmediate(resolve))

    expect(replacementSource).toHaveBeenCalledOnce()
    await vi.waitFor(() =>
      expect(registry.snapshot({ instance, scope })).toMatchObject({ runs: { observed: 1 } })
    )
  })
})

describe('Tool Surface shadow diagnostics attempt correlation', () => {
  it('binds recorders to an initial View while allowing interleaved Runs', () => {
    const diagnostics = collector({ sampleCapacity: 8 })
    const firstDefinitions = [agentTool('read')]
    const first = diagnostics.startRun({
      universe: universe(firstDefinitions),
      eligibleDefinitions: firstDefinitions,
      initialViewRequestSeq: 7
    })
    const unchanged = diagnostics.startRun({
      universe: universe(firstDefinitions),
      eligibleDefinitions: firstDefinitions,
      initialViewRequestSeq: 8
    })
    const changedDefinitions = [agentTool('read'), agentTool('write')]
    const changed = diagnostics.startRun({
      universe: universe(changedDefinitions),
      eligibleDefinitions: changedDefinitions,
      initialViewRequestSeq: 9
    })

    unchanged.recordProviderAttempt({
      requestSeq: 8,
      physicalAttempt: 1,
      usage: { inputTokens: 100, cacheReadTokens: 80, cacheWriteTokens: 10 }
    })
    unchanged.recordProviderAttempt({
      requestSeq: 8,
      physicalAttempt: 2,
      usage: { inputTokens: 90, cacheReadTokens: 70 }
    })
    unchanged.recordProviderAttempt({
      requestSeq: 8,
      physicalAttempt: 2,
      usage: { inputTokens: 999, cacheReadTokens: 999 }
    })
    unchanged.recordProviderAttempt({
      requestSeq: 10,
      physicalAttempt: 1,
      usage: { inputTokens: 999, cacheReadTokens: 999 }
    })
    changed.recordProviderAttempt({
      requestSeq: 9,
      physicalAttempt: 1,
      usage: { inputTokens: 120, cacheReadTokens: 0 }
    })
    first.recordProviderAttempt({
      requestSeq: 7,
      physicalAttempt: 1,
      usage: { inputTokens: 80, cacheReadTokens: 10 }
    })

    expect(diagnostics.snapshot()).toMatchObject({
      runs: {
        surfaceRelationCounts: { first: 1, unchanged: 1, changed: 1, unavailable: 0 }
      },
      surface: {
        staticOverlapJaccardRatio: { samples: 2, p50: 0.5, p95: 1, max: 1 }
      },
      initialViewAttempts: {
        observed: 4,
        withUsage: 4,
        withCacheReadMetric: 4,
        withCacheWriteMetric: 1,
        bySurfaceRelation: {
          first: { observed: 1, cacheReadTokens: { p50: 10 } },
          unchanged: {
            observed: 2,
            cacheReadTokens: { samples: 2, p50: 70, p95: 80 },
            surfaceOverlapJaccardRatio: { samples: 2, p50: 1, p95: 1 }
          },
          changed: {
            observed: 1,
            cacheReadTokens: { samples: 1, p50: 0 },
            surfaceOverlapJaccardRatio: { samples: 1, p50: 0.5 }
          }
        }
      }
    })
  })
})

describe('Tool Surface shadow diagnostics bounds', () => {
  it('does not execute message getters or expose content in snapshots', () => {
    const diagnostics = collector({
      policy: {
        ...TOOL_SURFACE_P0A_SHADOW_POLICY,
        policyVersion: 'privacy-test-v1',
        enterToolCount: 1,
        exitToolCount: 0
      }
    })
    let getterInvoked = false
    const hostileFunctionCall = Object.defineProperty({}, 'name', {
      enumerable: true,
      get: () => {
        getterInvoked = true
        return 'secret_tool'
      }
    })
    const messages = [
      { role: 'user', content: 'private user request' },
      {
        role: 'assistant',
        tool_calls: [
          {
            id: 'opaque-id',
            type: 'function',
            function: hostileFunctionCall
          },
          {
            id: 'opaque-id-2',
            type: 'function',
            function: { name: 'x'.repeat(2_000), arguments: 'private arguments' }
          }
        ]
      }
    ] as unknown as ChatMessage[]
    const definitions = [agentTool('read'), agentTool('secret_tool')]
    diagnostics.startRun({
      universe: universe(definitions),
      eligibleDefinitions: definitions,
      initialViewRequestSeq: 1,
      messages
    })

    const serialized = JSON.stringify(diagnostics.snapshot())
    expect(getterInvoked).toBe(false)
    expect(serialized).not.toContain('secret_tool')
    expect(serialized).not.toContain('private')
    expect(serialized).not.toContain('agent-core')
    expect(serialized).not.toContain('session-1')
    expect(serialized).not.toContain('provider-1')
    expect(serialized).not.toContain('model-1')
  })

  it('contains throwing boundary accessors inside the fail-open collector', () => {
    const diagnostics = collector()
    const invalidRequest = Object.defineProperty({}, 'initialViewRequestSeq', {
      enumerable: true,
      get: () => {
        throw new Error('request getter must stay contained')
      }
    }) as Parameters<ToolSurfaceShadowDiagnosticsCollector['startRun']>[0]
    const invalidUniverse = Object.defineProperty(universe([]), 'status', {
      enumerable: true,
      get: () => {
        throw new Error('universe getter must stay contained')
      }
    })

    expect(() => diagnostics.startRun(invalidRequest)).not.toThrow()
    expect(() =>
      diagnostics.startRun({
        universe: invalidUniverse,
        eligibleDefinitions: [],
        initialViewRequestSeq: 1
      })
    ).not.toThrow()
    expect(diagnostics.snapshot().runs).toMatchObject({
      observed: 2,
      measured: 0,
      collectorFailures: 2,
      surfaceRelationCounts: { unavailable: 2 }
    })
  })
})
