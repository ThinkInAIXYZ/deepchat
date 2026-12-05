import { describe, expect, it, vi } from 'vitest'
import {
  TAPE_TOOL_NAMES,
  TOOL_SEARCH_AGENT_TOOL_NAME,
  TOOL_SEARCH_AGENT_TOOL_SERVER_NAME
} from '@shared/agentTools'
import {
  TOOL_EXECUTION,
  type MCPToolDefinition,
  type MCPToolDefinitionBase
} from '@shared/types/core/mcp'
import {
  MAX_TOOL_SURFACE_ACTIVATION_CANDIDATES,
  MAX_TOOL_SURFACE_CANDIDATE_BATCHES,
  MAX_TOOL_SURFACE_DEFERRED_DISPATCHES,
  MAX_TOOL_SURFACE_DEFINITION_BYTES,
  MAX_TOOL_SURFACE_OVERLAP_IDENTITIES,
  MAX_TOOL_SURFACE_SEARCH_CALLS_PER_BATCH,
  MAX_TOOL_SURFACE_SELECTION_HINTS,
  MAX_TOOL_SURFACE_TOTAL_INPUT_BYTES,
  ToolSurfaceError,
  appendToolSurfaceActivationBatch,
  assertActiveToolSurfaceExecutionContext,
  assertIssuedToolSurfaceExecutionContext,
  assertToolSurfaceDeferredDispatchAllowsDispatch,
  assertToolSurfaceAllowsDispatch,
  buildCanonicalToolCatalog,
  buildToolSurfaceDeferredDispatchBinding,
  buildToolSurfaceRunCeiling,
  computeToolSurfaceShadowDecision,
  computeToolSurfaceStaticDefinitionOverlap,
  createFullToolSurfaceRunController,
  createPolicySelectedToolSurfaceRun,
  createProviderOrderedToolSurfaceActivationLedger,
  createToolSurfaceActivationLedger,
  createToolSurfaceExecutionBatch,
  getToolSurfaceDeferredDispatch,
  createToolSurfaceSnapshot,
  mergeToolSurfaceActivationCandidates,
  mergeToolSurfaceActivationEvidence,
  projectToolSurfaceActiveEntries,
  projectToolSurfaceTapeProvenance,
  registerToolSurfaceDeferredDispatch,
  revokeToolSurfaceDeferredDispatchesForSession,
  revokeToolSurfaceExecutionEligibility,
  type ToolSurfaceActivationCandidate,
  type ToolSurfaceActivationEvidence,
  type ToolSurfaceDefinitionIdentity,
  type ToolSurfaceShadowPolicy
} from '@/tool/catalog/toolSurface'
import {
  TAPE_TOOL_RESULT_PAYLOAD_HASH_VERSION,
  createTapeToolSurfaceFact
} from '@/tape/domain/toolSurfaceFacts'

const SERVER_ID = '22222222-2222-4222-8222-222222222222'
const BINDING_HASH = 'a'.repeat(64)

function agentTool(
  name: string,
  overrides: Partial<MCPToolDefinitionBase> = {}
): MCPToolDefinition {
  return {
    source: 'agent',
    execution: TOOL_EXECUTION.read.parallel,
    type: 'function',
    function: {
      name,
      description: `${name} description`,
      parameters: { type: 'object', properties: {} }
    },
    server: {
      name:
        name === TOOL_SEARCH_AGENT_TOOL_NAME ? TOOL_SEARCH_AGENT_TOOL_SERVER_NAME : 'agent-tools',
      icons: '',
      description: 'Agent tools'
    },
    ...overrides
  }
}

function mcpTool(
  visibleName: string,
  overrides: {
    originalName?: string
    serverId?: string
    description?: string
    rawMeta?: Record<string, unknown>
    execution?: MCPToolDefinition['execution']
  } = {}
): MCPToolDefinition {
  return {
    source: 'mcp',
    execution: overrides.execution ?? TOOL_EXECUTION.write,
    type: 'function',
    function: {
      name: visibleName,
      description: overrides.description ?? `${visibleName} description`,
      parameters: { type: 'object', properties: {} }
    },
    server: {
      name: 'remote',
      icons: '',
      description: 'Remote tools',
      id: overrides.serverId ?? SERVER_ID,
      configGeneration: 3,
      bindingHash: BINDING_HASH
    },
    raw: {
      name: overrides.originalName ?? visibleName,
      inputSchema: { type: 'object', properties: {} },
      ...(overrides.rawMeta ? { _meta: overrides.rawMeta } : {})
    }
  }
}

function expectSurfaceError(run: () => unknown, code: ToolSurfaceError['code']): void {
  try {
    run()
    throw new Error('Expected ToolSurfaceError.')
  } catch (error) {
    expect(error).toBeInstanceOf(ToolSurfaceError)
    expect((error as ToolSurfaceError).code).toBe(code)
  }
}

const SHADOW_POLICY: ToolSurfaceShadowPolicy = {
  policyVersion: 'shadow-test-v1',
  enterToolCount: 4,
  exitToolCount: 2,
  enterEstimatedInputTokens: 10_000,
  exitEstimatedInputTokens: 8_000,
  maxInitialToolCount: 4,
  maxInitialDefinitionTokens: 10_000,
  activationReserveToolCount: 1,
  activationReserveDefinitionTokens: 100,
  maxActivationCandidatesPerBatch: 4,
  maxActivationCandidateDefinitionTokensPerBatch: 1_000,
  maxActivationBatchesPerRun: 4,
  maxAppendedTargetsPerRun: 4,
  toolSearchDefinitionTokens: 50,
  toolSearchPromptTokens: 25
}

const candidateScope = {
  sessionId: 'session-1',
  messageId: 'message-1',
  runId: '11111111-1111-4111-8111-111111111111'
}

function definitionIdentity(
  stableTargetKey: string,
  canonicalToolDefinitionHash = 'a'.repeat(64)
): ToolSurfaceDefinitionIdentity {
  return { stableTargetKey, canonicalToolDefinitionHash }
}

function activationCandidate(
  stableTargetKey: string,
  overrides: Partial<ToolSurfaceActivationCandidate> = {}
): ToolSurfaceActivationCandidate {
  return {
    ...candidateScope,
    requestSeq: 1,
    toolCallOrdinalWithinBatch: 0,
    resultRank: 0,
    ...definitionIdentity(stableTargetKey),
    ...overrides
  }
}

function activationEvidence(
  candidate: ToolSurfaceActivationCandidate,
  toolResult: ToolSurfaceActivationEvidence['toolResult'] = {
    sessionId: candidate.sessionId,
    tapeIncarnationId: '00000000-0000-4000-8000-000000000001',
    entryId: candidate.requestSeq * 100 + candidate.toolCallOrdinalWithinBatch + 1,
    payloadHashVersion: TAPE_TOOL_RESULT_PAYLOAD_HASH_VERSION,
    payloadHash: 'f'.repeat(64)
  }
): ToolSurfaceActivationEvidence {
  return { ...candidate, toolResult }
}

describe('canonical Tool Surface catalog', () => {
  it('preserves reviewed model exposure and rejects non-model Agent tools', () => {
    expect(buildCanonicalToolCatalog([agentTool(TAPE_TOOL_NAMES.search)]).entries[0].exposure).toBe(
      'system-model'
    )
    expectSurfaceError(
      () => buildCanonicalToolCatalog([agentTool(TAPE_TOOL_NAMES.info)]),
      'ineligible_exposure'
    )
    expectSurfaceError(
      () => buildCanonicalToolCatalog([agentTool(TAPE_TOOL_NAMES.handoff)]),
      'ineligible_exposure'
    )
  })

  it('bounds aggregate validation work even for duplicate definitions', () => {
    const description = 'x'.repeat(Math.floor(MAX_TOOL_SURFACE_DEFINITION_BYTES / 2))
    const definitions = Array.from(
      { length: Math.ceil(MAX_TOOL_SURFACE_TOTAL_INPUT_BYTES / description.length) + 2 },
      () =>
        agentTool('duplicate_large', {
          function: {
            name: 'duplicate_large',
            description,
            parameters: { type: 'object', properties: {} }
          }
        })
    )

    expectSurfaceError(() => buildCanonicalToolCatalog(definitions), 'limit_exceeded')
  })

  it('rejects circular schemas and undefined array elements', () => {
    const circular: Record<string, unknown> = {}
    circular.self = circular
    expectSurfaceError(
      () =>
        buildCanonicalToolCatalog([
          agentTool('circular', {
            function: {
              name: 'circular',
              description: 'Circular schema',
              parameters: { type: 'object', properties: circular }
            }
          })
        ]),
      'invalid_definition'
    )

    expectSurfaceError(
      () =>
        buildCanonicalToolCatalog([
          mcpTool('undefined_array', { rawMeta: { values: [undefined] } })
        ]),
      'invalid_definition'
    )
  })

  it('rejects Proxy definitions before property traversal', () => {
    let trapCalls = 0
    const definition = new Proxy(agentTool('proxied'), {
      ownKeys: (target) => {
        trapCalls += 1
        return Reflect.ownKeys(target)
      }
    })

    expectSurfaceError(() => buildCanonicalToolCatalog([definition]), 'invalid_definition')
    expect(trapCalls).toBe(0)
  })
})

describe('Tool Surface provider ordering', () => {
  it('rejects definition drift and malformed activation ledgers', () => {
    const ledger = createToolSurfaceActivationLedger([definitionIdentity('target-a')])
    expectSurfaceError(
      () =>
        appendToolSurfaceActivationBatch(ledger, [definitionIdentity('target-a', 'b'.repeat(64))]),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        projectToolSurfaceActiveEntries(ledger, [definitionIdentity('target-a', 'b'.repeat(64))]),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        appendToolSurfaceActivationBatch(
          {
            orderingVersion: 'activation-ordinal-v1',
            entries: [{ ...definitionIdentity('target-a'), activationOrdinal: 1 }]
          },
          []
        ),
      'invalid_definition'
    )
    expectSurfaceError(
      () => createToolSurfaceActivationLedger([definitionIdentity('target-a', 'not-a-hash')]),
      'invalid_definition'
    )
  })
})

describe('Run Tool Ceiling and Tool Surface snapshots', () => {
  it('rejects stale or foreign admission without mutating the committed ledger', () => {
    const read = agentTool('read')
    const write = agentTool('write')
    const search = agentTool('search')
    const controller = createFullToolSurfaceRunController({
      ceilingDefinitions: [read, write, search],
      initialActiveDefinitions: [read],
      policyVersion: 'full-v1'
    })
    const request = (requestSeq: number) => ({
      sessionId: 's1',
      messageId: 'm1',
      runId: 'r1',
      requestSeq
    })
    const firstProposal = controller.build({
      request: request(1),
      eligibleDefinitions: [read, write]
    })
    const competingProposal = controller.build({
      request: request(2),
      eligibleDefinitions: [read, search]
    })

    controller.admit(firstProposal)
    expect(() => controller.admit(firstProposal)).not.toThrow()
    expectSurfaceError(() => controller.admit(competingProposal), 'conflicting_tool')

    const afterAdmission = controller.build({
      request: request(3),
      eligibleDefinitions: [read, search, write]
    })
    expect(afterAdmission.toolDefinitions.map((definition) => definition.function.name)).toEqual([
      'read',
      'write',
      'search'
    ])

    const otherController = createFullToolSurfaceRunController({
      ceilingDefinitions: [read],
      initialActiveDefinitions: [read],
      policyVersion: 'full-v1'
    })
    const foreign = otherController.build({
      request: request(4),
      eligibleDefinitions: [read]
    })
    expectSurfaceError(() => controller.admit(foreign), 'invalid_definition')
  })

  it('rejects full Run state outside its frozen ceiling or with definition drift', () => {
    const read = agentTool('read')
    const write = agentTool('write')

    expectSurfaceError(
      () =>
        createFullToolSurfaceRunController({
          ceilingDefinitions: [read],
          initialActiveDefinitions: [write],
          policyVersion: 'full-v1'
        }),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        createFullToolSurfaceRunController({
          ceilingDefinitions: [read],
          initialActiveDefinitions: [{ ...read, execution: TOOL_EXECUTION.write }],
          policyVersion: 'full-v1'
        }),
      'conflicting_tool'
    )

    const controller = createFullToolSurfaceRunController({
      ceilingDefinitions: [read],
      initialActiveDefinitions: [read],
      policyVersion: 'full-v1'
    })
    expectSurfaceError(
      () =>
        controller.build({
          request: { sessionId: 's1', messageId: 'm1', runId: 'r1', requestSeq: 1 },
          eligibleDefinitions: [
            agentTool('read', { function: { ...read.function, description: 'drifted' } })
          ]
        }),
      'conflicting_tool'
    )
  })

  it('binds dispatch to an admitted View and its exact active definition hash', () => {
    const read = agentTool('read')
    const write = agentTool('write')
    const controller = createFullToolSurfaceRunController({
      ceilingDefinitions: [read, write],
      initialActiveDefinitions: [read],
      policyVersion: 'full-test'
    })
    const dispatchRequest = {
      sessionId: 's1',
      messageId: 'm1',
      runId: 'r1',
      requestSeq: 1
    }
    const snapshot = controller.build({
      request: dispatchRequest,
      eligibleDefinitions: [read]
    })

    expectSurfaceError(
      () => assertToolSurfaceAllowsDispatch(snapshot, dispatchRequest, 'read', read),
      'invalid_definition'
    )
    controller.admit(snapshot)
    expect(() =>
      assertToolSurfaceAllowsDispatch(snapshot, dispatchRequest, 'read', read)
    ).not.toThrow()
    expect(() =>
      assertToolSurfaceAllowsDispatch(snapshot, dispatchRequest, 'write', write)
    ).toThrow('Tool is not available in the current session: write')
    expect(() =>
      assertToolSurfaceAllowsDispatch(snapshot, dispatchRequest, 'write', undefined)
    ).toThrow('Tool is not available in the current session: write')
    expectSurfaceError(
      () =>
        assertToolSurfaceAllowsDispatch(
          snapshot,
          dispatchRequest,
          'read',
          agentTool('read', {
            function: { ...read.function, description: 'drifted after assembly' }
          })
        ),
      'conflicting_tool'
    )
    expectSurfaceError(
      () => assertToolSurfaceAllowsDispatch(snapshot, dispatchRequest, 'read', undefined),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        assertToolSurfaceAllowsDispatch(
          snapshot,
          dispatchRequest,
          'read',
          agentTool('read', { execution: TOOL_EXECUTION.write })
        ),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        assertToolSurfaceAllowsDispatch(
          snapshot,
          { ...dispatchRequest, requestSeq: 2 },
          'read',
          read
        ),
      'invalid_definition'
    )
    revokeToolSurfaceExecutionEligibility(snapshot)
    expectSurfaceError(
      () => assertToolSurfaceAllowsDispatch(snapshot, dispatchRequest, 'read', read),
      'invalid_definition'
    )
  })

  it('binds a paused approval to one process-live tool call after its View is revoked', () => {
    const read = agentTool('read')
    const controller = createFullToolSurfaceRunController({
      ceilingDefinitions: [read],
      initialActiveDefinitions: [read],
      policyVersion: 'full-test'
    })
    const snapshot = controller.build({
      request: { sessionId: 's1', messageId: 'm1', runId: 'r1', requestSeq: 1 },
      eligibleDefinitions: [read]
    })
    controller.admit(snapshot)
    const capability = registerToolSurfaceDeferredDispatch({
      snapshot,
      toolCallId: 'call-1',
      toolName: 'read',
      binding: buildToolSurfaceDeferredDispatchBinding({
        snapshot,
        toolCallId: 'call-1',
        toolName: 'read',
        contractBearing: false
      })
    })!
    revokeToolSurfaceExecutionEligibility(snapshot)

    expectSurfaceError(
      () => assertToolSurfaceAllowsDispatch(snapshot, snapshot.request, 'read', read),
      'invalid_definition'
    )
    expect(() =>
      assertToolSurfaceDeferredDispatchAllowsDispatch(
        capability,
        { sessionId: 's1', messageId: 'm1', toolCallId: 'call-1', toolName: 'read' },
        read
      )
    ).not.toThrow()
    expect(getToolSurfaceDeferredDispatch('s1', 'm1', 'call-1')).toBe(capability)
    expectSurfaceError(
      () =>
        assertToolSurfaceDeferredDispatchAllowsDispatch(
          capability,
          { sessionId: 's1', messageId: 'm1', toolCallId: 'call-2', toolName: 'read' },
          read
        ),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        assertToolSurfaceDeferredDispatchAllowsDispatch(
          capability,
          { sessionId: 's1', messageId: 'm1', toolCallId: 'call-1', toolName: 'read' },
          agentTool('read', { execution: TOOL_EXECUTION.write })
        ),
      'conflicting_tool'
    )
    revokeToolSurfaceDeferredDispatchesForSession('s1')
  })

  it('fails closed without evicting deferred dispatch authority when capacity is exhausted', () => {
    const read = agentTool('read')
    const controller = createFullToolSurfaceRunController({
      ceilingDefinitions: [read],
      initialActiveDefinitions: [read],
      policyVersion: 'full-test'
    })
    const snapshot = controller.build({
      request: {
        sessionId: 'capacity-session',
        messageId: 'capacity-message',
        runId: 'capacity-run',
        requestSeq: 1
      },
      eligibleDefinitions: [read]
    })
    controller.admit(snapshot)

    try {
      for (let index = 0; index < MAX_TOOL_SURFACE_DEFERRED_DISPATCHES; index += 1) {
        const toolCallId = `capacity-call-${index}`
        registerToolSurfaceDeferredDispatch({
          snapshot,
          toolCallId,
          toolName: 'read',
          binding: buildToolSurfaceDeferredDispatchBinding({
            snapshot,
            toolCallId,
            toolName: 'read',
            contractBearing: false
          })
        })
      }

      expectSurfaceError(
        () =>
          registerToolSurfaceDeferredDispatch({
            snapshot,
            toolCallId: 'capacity-overflow',
            toolName: 'read',
            binding: buildToolSurfaceDeferredDispatchBinding({
              snapshot,
              toolCallId: 'capacity-overflow',
              toolName: 'read',
              contractBearing: false
            })
          }),
        'limit_exceeded'
      )
      expect(
        getToolSurfaceDeferredDispatch(
          snapshot.request.sessionId,
          snapshot.request.messageId,
          'capacity-call-0'
        )
      ).not.toBeNull()
    } finally {
      revokeToolSurfaceDeferredDispatchesForSession(snapshot.request.sessionId)
    }
  })

  it('projects bounded catalog, active, budget, and search provenance for Tape', () => {
    const definitions = [agentTool('read'), agentTool('write')]
    const ceiling = buildToolSurfaceRunCeiling(definitions)
    const readEntry = ceiling.catalog.entries.find(
      (entry) => entry.target.providerVisibleName === 'read'
    )!
    const writeEntry = ceiling.catalog.entries.find(
      (entry) => entry.target.providerVisibleName === 'write'
    )!
    const candidate = activationEvidence({
      sessionId: 's1',
      messageId: 'm1',
      runId: 'r1',
      requestSeq: 1,
      stableTargetKey: readEntry.stableTargetKey,
      canonicalToolDefinitionHash: readEntry.canonicalToolDefinitionHash,
      toolCallOrdinalWithinBatch: 0,
      resultRank: 0
    })
    const rejectedCandidate = activationEvidence(
      {
        ...candidate,
        stableTargetKey: writeEntry.stableTargetKey,
        canonicalToolDefinitionHash: writeEntry.canonicalToolDefinitionHash,
        resultRank: 1
      },
      candidate.toolResult
    )
    const snapshot = createToolSurfaceSnapshot({
      request: { sessionId: 's1', messageId: 'm1', runId: 'r1', requestSeq: 2 },
      policyVersion: 'virtual-v1',
      virtualizationTriggered: true,
      ceiling,
      eligibleDefinitions: definitions,
      activationLedger: createToolSurfaceActivationLedger([readEntry]),
      selectionReasons: [{ stableTargetKey: readEntry.stableTargetKey, reason: 'search-result' }],
      activation: {
        originRequestSeq: 1,
        decisions: [
          { ...candidate, accepted: true },
          {
            ...rejectedCandidate,
            accepted: false,
            rejectionCode: 'per-batch-count-cap'
          }
        ]
      }
    })

    const projection = projectToolSurfaceTapeProvenance(snapshot, false)

    expect(projection.catalog).toMatchObject({
      catalogSchemaVersion: 1,
      canonicalizationVersion: snapshot.canonicalizationVersion,
      fullCatalogHash: snapshot.eligibleCatalog.fullCatalogHash
    })
    expect(projection.catalog.entries).toHaveLength(2)
    expect(projection.surface).toMatchObject({
      request: snapshot.request,
      policyVersion: 'virtual-v1',
      virtualizationTriggered: true,
      contractBearing: false,
      budget: {
        eligibleToolCount: 2,
        activeToolCount: 1,
        eligibleDefinitionTokens: snapshot.eligibleCatalog.definitionTokens,
        activeDefinitionTokens: readEntry.definitionTokens
      }
    })
    expect(projection.surface.activeEntries).toEqual([
      expect.objectContaining({
        stableTargetKey: readEntry.stableTargetKey,
        activationOrdinal: 0,
        reason: 'search-result'
      })
    ])
    expect(projection.surface.searchResultRefs).toEqual([
      expect.objectContaining({
        originRequestSeq: 1,
        stableTargetKey: readEntry.stableTargetKey,
        toolResult: candidate.toolResult
      })
    ])
    expect(projection.surface.candidateRejections).toEqual([
      expect.objectContaining({
        originRequestSeq: 1,
        stableTargetKey: writeEntry.stableTargetKey,
        rejectionCode: 'per-batch-count-cap',
        toolResult: candidate.toolResult
      })
    ])
  })

  it('rejects expansion, definition drift, and an incomplete full surface', () => {
    const read = agentTool('read')
    const write = agentTool('write')
    const ceiling = buildToolSurfaceRunCeiling([read])
    const ledger = createProviderOrderedToolSurfaceActivationLedger([read])
    const request = { sessionId: 's1', messageId: 'm1', runId: 'r1', requestSeq: 1 }

    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          request,
          policyVersion: 'full-v1',
          virtualizationTriggered: false,
          ceiling,
          eligibleDefinitions: [read, write],
          activationLedger: ledger
        }),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          request,
          policyVersion: 'full-v1',
          virtualizationTriggered: false,
          ceiling,
          eligibleDefinitions: [
            agentTool('read', { function: { ...read.function, description: 'drift' } })
          ],
          activationLedger: ledger
        }),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          request,
          policyVersion: 'full-v1',
          virtualizationTriggered: false,
          ceiling: buildToolSurfaceRunCeiling([read, write]),
          eligibleDefinitions: [read, write],
          activationLedger: ledger
        }),
      'invalid_definition'
    )
  })

  it('rejects mutable ceilings and selection provenance outside the active View', () => {
    const definitions = [agentTool('read'), agentTool('write')]
    const ceiling = buildToolSurfaceRunCeiling(definitions)
    const readEntry = ceiling.catalog.entries.find(
      (entry) => entry.target.providerVisibleName === 'read'
    )!
    const ledger = createToolSurfaceActivationLedger([readEntry])
    const baseInput = {
      request: { sessionId: 's1', messageId: 'm1', runId: 'r1', requestSeq: 1 },
      policyVersion: 'virtual-v1',
      virtualizationTriggered: true,
      ceiling,
      eligibleDefinitions: definitions,
      activationLedger: ledger
    } as const

    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...baseInput,
          ceiling: { catalog: ceiling.catalog, entries: [...ceiling.entries] },
          selectionReasons: [{ stableTargetKey: readEntry.stableTargetKey, reason: 'core' }]
        }),
      'invalid_definition'
    )
    const writeEntry = ceiling.catalog.entries.find(
      (entry) => entry.target.providerVisibleName === 'write'
    )!
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...baseInput,
          selectionReasons: [{ stableTargetKey: writeEntry.stableTargetKey, reason: 'recent' }]
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () => createToolSurfaceSnapshot({ ...baseInput, selectionReasons: [] }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...baseInput,
          virtualizationTriggered: 'yes' as unknown as boolean,
          selectionReasons: [{ stableTargetKey: readEntry.stableTargetKey, reason: 'core' }]
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...baseInput,
          selectionReasons: [
            {
              stableTargetKey: readEntry.stableTargetKey,
              reason: 'unknown' as 'core'
            }
          ]
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...baseInput,
          selectionReasons: [{ stableTargetKey: readEntry.stableTargetKey, reason: 'tool-search' }]
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...baseInput,
          request: { ...baseInput.request, requestSeq: 2 },
          selectionReasons: [{ stableTargetKey: readEntry.stableTargetKey, reason: 'core' }],
          activation: {
            originRequestSeq: 1,
            decisions: [
              {
                ...baseInput.request,
                stableTargetKey: readEntry.stableTargetKey,
                canonicalToolDefinitionHash: readEntry.canonicalToolDefinitionHash,
                toolCallOrdinalWithinBatch: 0,
                resultRank: 0,
                accepted: true
              }
            ]
          }
        }),
      'invalid_definition'
    )
    const activationBaseInput = {
      ...baseInput,
      request: { ...baseInput.request, requestSeq: 2 },
      selectionReasons: [
        { stableTargetKey: readEntry.stableTargetKey, reason: 'search-result' as const }
      ]
    }
    expectSurfaceError(() => createToolSurfaceSnapshot(activationBaseInput), 'invalid_definition')
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...activationBaseInput,
          activation: {
            originRequestSeq: 1,
            decisions: [
              {
                ...baseInput.request,
                stableTargetKey: readEntry.stableTargetKey,
                canonicalToolDefinitionHash: readEntry.canonicalToolDefinitionHash,
                toolCallOrdinalWithinBatch: 0,
                resultRank: 0,
                accepted: 'yes' as unknown as boolean
              }
            ]
          }
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...activationBaseInput,
          activation: {
            originRequestSeq: 1,
            decisions: [
              {
                ...baseInput.request,
                stableTargetKey: readEntry.stableTargetKey,
                canonicalToolDefinitionHash: readEntry.canonicalToolDefinitionHash,
                toolCallOrdinalWithinBatch: 0,
                resultRank: 0,
                accepted: false,
                rejectionCode: 'ineligible'
              }
            ]
          }
        }),
      'invalid_definition'
    )
    let decisionGetterReads = 0
    const accessorDecision = {
      ...baseInput.request,
      stableTargetKey: readEntry.stableTargetKey,
      canonicalToolDefinitionHash: readEntry.canonicalToolDefinitionHash,
      toolCallOrdinalWithinBatch: 0,
      resultRank: 0
    } as ToolSurfaceActivationCandidate & { accepted: boolean }
    Object.defineProperty(accessorDecision, 'accepted', {
      enumerable: true,
      get: () => {
        decisionGetterReads += 1
        return true
      }
    })
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...activationBaseInput,
          activation: { originRequestSeq: 1, decisions: [accessorDecision] }
        }),
      'invalid_definition'
    )
    expect(decisionGetterReads).toBe(0)
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...activationBaseInput,
          activation: {
            originRequestSeq: 1,
            decisions: [
              {
                ...baseInput.request,
                stableTargetKey: writeEntry.stableTargetKey,
                canonicalToolDefinitionHash: writeEntry.canonicalToolDefinitionHash,
                toolCallOrdinalWithinBatch: 0,
                resultRank: 1,
                accepted: false,
                rejectionCode: 'ineligible'
              },
              {
                ...baseInput.request,
                stableTargetKey: readEntry.stableTargetKey,
                canonicalToolDefinitionHash: readEntry.canonicalToolDefinitionHash,
                toolCallOrdinalWithinBatch: 0,
                resultRank: 0,
                accepted: true
              }
            ]
          }
        }),
      'invalid_definition'
    )
    const proxyActivation = new Proxy(
      { originRequestSeq: 1, decisions: [] },
      {
        get: (target, property, receiver) => {
          decisionGetterReads += 1
          return Reflect.get(target, property, receiver)
        }
      }
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...activationBaseInput,
          activation: proxyActivation
        }),
      'invalid_definition'
    )
    expect(decisionGetterReads).toBe(0)
  })

  it('rejects malformed runtime shapes and frozen structural ceiling forgeries', () => {
    const read = agentTool('read')
    const ceiling = buildToolSurfaceRunCeiling([read])
    const ledger = createProviderOrderedToolSurfaceActivationLedger([read])
    const validInput = {
      request: { sessionId: 's1', messageId: 'm1', runId: 'r1', requestSeq: 1 },
      policyVersion: 'full-v1',
      virtualizationTriggered: false,
      ceiling,
      eligibleDefinitions: [read],
      activationLedger: ledger
    }
    const cyclicForgery: Record<string, unknown> = {
      catalog: ceiling.catalog,
      entries: ceiling.entries
    }
    cyclicForgery.self = cyclicForgery
    Object.freeze(cyclicForgery)

    expectSurfaceError(() => createToolSurfaceSnapshot(undefined as never), 'invalid_definition')
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...validInput,
          request: { ...validInput.request, sessionId: 42 as unknown as string }
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...validInput,
          selectionReasons: {} as never
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createToolSurfaceSnapshot({
          ...validInput,
          ceiling: cyclicForgery as unknown as typeof ceiling
        }),
      'invalid_definition'
    )
  })
})

describe('Tool Surface activation candidate merge', () => {
  it('retains the earliest durable ToolSearch result reference and rejects conflicting receipts', () => {
    const earliest = activationEvidence(activationCandidate('target-a'))
    const later = activationEvidence(
      activationCandidate('target-a', { toolCallOrdinalWithinBatch: 1 }),
      { ...earliest.toolResult, entryId: earliest.toolResult.entryId + 1 }
    )

    expect(mergeToolSurfaceActivationEvidence(candidateScope, [[later, earliest]])).toEqual([
      earliest
    ])
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationEvidence(candidateScope, [
          [
            earliest,
            {
              ...earliest,
              toolResult: { ...earliest.toolResult, payloadHash: 'e'.repeat(64) }
            }
          ]
        ]),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationEvidence(candidateScope, [
          [
            earliest,
            activationEvidence(activationCandidate('target-b'), {
              ...earliest.toolResult,
              tapeIncarnationId: '00000000-0000-4000-8000-000000000002'
            })
          ]
        ]),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationEvidence(candidateScope, [
          [
            earliest,
            activationEvidence(activationCandidate('target-b', { resultRank: 1 }), {
              ...earliest.toolResult,
              entryId: earliest.toolResult.entryId + 1
            })
          ]
        ]),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationEvidence(candidateScope, [
          [
            earliest,
            activationEvidence(
              activationCandidate('target-b', { toolCallOrdinalWithinBatch: 1 }),
              earliest.toolResult
            )
          ]
        ]),
      'conflicting_tool'
    )

    let propertyReads = 0
    const proxiedToolResult = new Proxy(earliest.toolResult, {
      get: (target, property, receiver) => {
        propertyReads += 1
        return Reflect.get(target, property, receiver)
      }
    })
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationEvidence(candidateScope, [
          [{ ...earliest, toolResult: proxiedToolResult }]
        ]),
      'invalid_definition'
    )
    expect(propertyReads).toBe(0)
  })

  it('bounds candidate batches and aggregate candidate work', () => {
    expect(
      mergeToolSurfaceActivationCandidates(candidateScope, [
        Array.from({ length: MAX_TOOL_SURFACE_ACTIVATION_CANDIDATES }, () =>
          activationCandidate('target-a')
        )
      ])
    ).toHaveLength(1)
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationCandidates(
          candidateScope,
          Array.from({ length: MAX_TOOL_SURFACE_CANDIDATE_BATCHES + 1 }, () => [])
        ),
      'limit_exceeded'
    )
    expectSurfaceError(
      () =>
        mergeToolSurfaceActivationCandidates(candidateScope, [
          Array.from({ length: MAX_TOOL_SURFACE_ACTIVATION_CANDIDATES + 1 }, (_, index) =>
            activationCandidate(`target-${index}`)
          )
        ]),
      'limit_exceeded'
    )
  })
})

describe('Tool Surface shadow selection', () => {
  it('keeps a small catalog fully active without adding ToolSearch', () => {
    const catalog = buildCanonicalToolCatalog([agentTool('read'), agentTool('write')])

    const decision = computeToolSurfaceShadowDecision({
      ceilingCatalog: catalog,
      eligibleCatalog: catalog,
      policy: SHADOW_POLICY
    })

    expect(decision).toMatchObject({
      virtualizationTriggered: false,
      triggerReason: 'none',
      ceilingToolCount: 2,
      eligibleToolCount: 2,
      hypotheticalActiveToolCount: 2,
      estimatedNetInputTokenReduction: 0,
      toolSearchIncluded: false,
      initialBudgetFits: true,
      degradationCodes: []
    })
    expect(decision.selectedEntries.every((entry) => entry.reason === 'full-catalog')).toBe(true)
    expect(Object.isFrozen(decision)).toBe(true)
    expect(Object.isFrozen(decision.selectedEntries)).toBe(true)
  })

  it.each([
    {
      name: 'ToolSearch plus count reserve',
      policy: { ...SHADOW_POLICY, maxInitialToolCount: 1, activationReserveToolCount: 1 }
    },
    {
      name: 'ToolSearch plus token reserve',
      policy: {
        ...SHADOW_POLICY,
        maxInitialDefinitionTokens: 100,
        toolSearchDefinitionTokens: 50,
        activationReserveDefinitionTokens: 51
      }
    },
    {
      name: 'safe-integer overflow',
      policy: {
        ...SHADOW_POLICY,
        maxInitialDefinitionTokens: Number.MAX_SAFE_INTEGER,
        toolSearchDefinitionTokens: Number.MAX_SAFE_INTEGER,
        activationReserveDefinitionTokens: 1
      }
    },
    {
      name: 'activation batch registry overflow',
      policy: {
        ...SHADOW_POLICY,
        maxActivationBatchesPerRun: MAX_TOOL_SURFACE_CANDIDATE_BATCHES + 1
      }
    }
  ])('rejects an impossible $name policy', ({ policy }) => {
    const catalog = buildCanonicalToolCatalog([agentTool('read')])

    const decision = computeToolSurfaceShadowDecision({
      ceilingCatalog: catalog,
      eligibleCatalog: catalog,
      policy
    })

    expect(decision.degradationCodes).toEqual(['invalid-policy'])
    expect(decision.initialBudgetFits).toBe(false)
  })

  it('preserves newest-first recent hint priority when the initial budget is constrained', () => {
    const catalog = buildCanonicalToolCatalog([
      agentTool('alphabetically_first'),
      agentTool('newest')
    ])
    const byName = new Map(
      catalog.entries.map((entry) => [entry.target.providerVisibleName, entry])
    )

    const decision = computeToolSurfaceShadowDecision({
      ceilingCatalog: catalog,
      eligibleCatalog: catalog,
      policy: {
        ...SHADOW_POLICY,
        enterToolCount: 1,
        exitToolCount: 0,
        maxInitialToolCount: 2,
        activationReserveToolCount: 0,
        maxInitialDefinitionTokens: 10_000,
        activationReserveDefinitionTokens: 0
      },
      recentHints: [
        {
          stableTargetKey: byName.get('newest')!.stableTargetKey,
          canonicalToolDefinitionHash: byName.get('newest')!.canonicalToolDefinitionHash
        },
        {
          stableTargetKey: byName.get('alphabetically_first')!.stableTargetKey,
          canonicalToolDefinitionHash:
            byName.get('alphabetically_first')!.canonicalToolDefinitionHash
        }
      ]
    })

    expect(decision.selectedEntries).toEqual([
      expect.objectContaining({
        stableTargetKey: byName.get('newest')!.stableTargetKey,
        reason: 'recent'
      })
    ])
  })

  it('bounds selection hints and overlap work', () => {
    const catalog = buildCanonicalToolCatalog([
      agentTool('alpha'),
      agentTool('beta'),
      agentTool('gamma'),
      agentTool('delta')
    ])
    const decision = computeToolSurfaceShadowDecision({
      ceilingCatalog: catalog,
      eligibleCatalog: catalog,
      policy: SHADOW_POLICY,
      coreStableTargetKeys: Array.from(
        { length: MAX_TOOL_SURFACE_SELECTION_HINTS + 1 },
        (_, index) => String(index)
      )
    })

    expect(decision.degradationCodes).toEqual(['selection-input-limit-exceeded'])
    expect(
      computeToolSurfaceShadowDecision({
        ceilingCatalog: catalog,
        eligibleCatalog: catalog,
        policy: SHADOW_POLICY,
        coreStableTargetKeys: ['x'.repeat(MAX_TOOL_SURFACE_DEFINITION_BYTES + 1)]
      }).degradationCodes
    ).toEqual(['selection-input-limit-exceeded'])
    expectSurfaceError(
      () =>
        computeToolSurfaceStaticDefinitionOverlap(
          Array.from({ length: MAX_TOOL_SURFACE_OVERLAP_IDENTITIES + 1 }, (_, index) => ({
            stableTargetKey: String(index),
            canonicalToolDefinitionHash: 'hash'
          })),
          []
        ),
      'limit_exceeded'
    )
  })
})

describe('Tool Surface production selection', () => {
  const productionPolicy: ToolSurfaceShadowPolicy = {
    ...SHADOW_POLICY,
    policyVersion: 'canary-test-v1',
    toolSearchDefinitionTokens: 1_000
  }
  const request = (requestSeq: number) => ({
    sessionId: 's1',
    messageId: 'm1',
    runId: 'r1',
    requestSeq
  })
  const createActivationHarness = (
    hiddenNames: readonly string[],
    policyOverrides: Partial<ToolSurfaceShadowPolicy> = {}
  ) => {
    const definitions = [agentTool('core'), ...hiddenNames.map((name) => agentTool(name))]
    const catalog = buildCanonicalToolCatalog(definitions)
    const byName = new Map(
      catalog.entries.map((entry) => [entry.target.providerVisibleName, entry])
    )
    const selected = createPolicySelectedToolSurfaceRun({
      ceilingDefinitions: definitions,
      initialEligibleDefinitions: definitions,
      toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
      policy: {
        ...productionPolicy,
        enterToolCount: 1,
        exitToolCount: 0,
        maxInitialToolCount: 8,
        ...policyOverrides
      },
      coreStableTargetKeys: [byName.get('core')!.stableTargetKey]
    })
    const build = (requestSeq: number, eligibleDefinitions = definitions) =>
      selected.controller.build({
        request: request(requestSeq),
        eligibleDefinitions,
        toolSearchAvailable: true
      })
    const candidate = (
      name: string,
      originRequestSeq: number,
      toolCallOrdinalWithinBatch = 0,
      resultRank = 0
    ): ToolSurfaceActivationEvidence => {
      const entry = byName.get(name)!
      return activationEvidence({
        ...request(originRequestSeq),
        ...definitionIdentity(entry.stableTargetKey, entry.canonicalToolDefinitionHash),
        toolCallOrdinalWithinBatch,
        resultRank
      })
    }
    const initial = build(1)
    selected.controller.admit(initial)
    return { definitions, byName, selected, build, candidate, initial }
  }

  it('keeps a small catalog fully active without adding ToolSearch', () => {
    const read = agentTool('read')
    const write = agentTool('write')
    const selected = createPolicySelectedToolSurfaceRun({
      ceilingDefinitions: [read, write],
      initialEligibleDefinitions: [write, read],
      toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
      policy: productionPolicy
    })
    const snapshot = selected.controller.build({
      request: request(1),
      eligibleDefinitions: [write, read]
    })

    expect(selected.decision.virtualizationTriggered).toBe(false)
    expect(selected.controller.virtualizationTriggered).toBe(false)
    expect(snapshot.toolDefinitions.map((definition) => definition.function.name)).toEqual([
      'write',
      'read'
    ])
    expect(snapshot.eligibleCatalog.entries).toHaveLength(2)
  })

  it('fails closed instead of restoring a large full catalog when mandatory selection cannot fit', () => {
    const definitions = [agentTool('required'), agentTool('hidden')]
    const catalog = buildCanonicalToolCatalog(definitions)

    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
          policy: {
            ...productionPolicy,
            enterToolCount: 1,
            exitToolCount: 0,
            maxInitialToolCount: 1,
            activationReserveToolCount: 0
          },
          activeSkillRequiredStableTargetKeys: [catalog.entries[0].stableTargetKey]
        }),
      'limit_exceeded'
    )

    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
          policy: {
            ...productionPolicy,
            enterToolCount: 1,
            exitToolCount: 0,
            maxInitialDefinitionTokens: productionPolicy.toolSearchDefinitionTokens,
            activationReserveDefinitionTokens: 0
          },
          activeSkillRequiredStableTargetKeys: [catalog.entries[0].stableTargetKey]
        }),
      'limit_exceeded'
    )
  })

  it('fails closed when the policy underestimates the real ToolSearch definition', () => {
    const definitions = [agentTool('read'), agentTool('write')]

    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
          policy: {
            ...productionPolicy,
            enterToolCount: 1,
            exitToolCount: 0,
            toolSearchDefinitionTokens: 1
          }
        }),
      'invalid_definition'
    )
  })

  it('rejects definitions that impersonate the reserved ToolSearch capability', () => {
    const definitions = [agentTool('read'), agentTool('write')]
    const policy = { ...productionPolicy, enterToolCount: 1, exitToolCount: 0 }

    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool('not_tool_search'),
          policy
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME, {
            server: {
              name: 'agent-tools',
              icons: '',
              description: 'Wrong ToolSearch owner'
            }
          }),
          policy
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME, {
            server: {
              name: TOOL_SEARCH_AGENT_TOOL_SERVER_NAME,
              icons: '',
              description: 'Bound ToolSearch impostor',
              id: SERVER_ID,
              configGeneration: 1,
              bindingHash: BINDING_HASH
            }
          }),
          policy
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME, {
            execution: TOOL_EXECUTION.read.sequential
          }),
          policy
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: mcpTool(TOOL_SEARCH_AGENT_TOOL_NAME),
          policy
        }),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        createPolicySelectedToolSurfaceRun({
          ceilingDefinitions: definitions,
          initialEligibleDefinitions: definitions,
          toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME, {
            execution: TOOL_EXECUTION.write
          }),
          policy
        }),
      'invalid_definition'
    )
  })

  it('prepares Skill-required tools without mutation and appends them only when applied', () => {
    const harness = createActivationHarness(['skill_required', 'outside'])
    const required = harness.byName.get('skill_required')!
    const prepare = harness.selected.controller.prepareSkillActivation!

    const preparation = prepare({
      requiredStableTargetKeys: [required.stableTargetKey],
      eligibleDefinitions: [...harness.definitions, agentTool('new_after_run')]
    })

    expect(preparation.kind).toBe('prepared')
    if (preparation.kind !== 'prepared') throw new Error('Expected prepared Skill activation.')
    expect(Object.isFrozen(preparation)).toBe(true)
    expect(Object.isFrozen(preparation.eligibleDefinitions)).toBe(true)
    expect(Object.isFrozen(preparation.providerActiveDefinitions)).toBe(true)
    expect(
      preparation.eligibleDefinitions.map((definition) => definition.function.name)
    ).not.toContain('new_after_run')
    expect(
      preparation.providerActiveDefinitions.map((definition) => definition.function.name)
    ).toEqual(['core', TOOL_SEARCH_AGENT_TOOL_NAME, 'skill_required'])
    expect(harness.build(2).toolDefinitions.map((definition) => definition.function.name)).toEqual([
      'core',
      TOOL_SEARCH_AGENT_TOOL_NAME
    ])

    preparation.apply()
    preparation.apply()
    const activated = harness.build(3, [...preparation.eligibleDefinitions])
    expect(activated.toolDefinitions.map((definition) => definition.function.name)).toEqual([
      'core',
      TOOL_SEARCH_AGENT_TOOL_NAME,
      'skill_required'
    ])
    expect(
      activated.activeEntries.find((entry) => entry.definition.function.name === 'skill_required')
    ).toMatchObject({ reason: 'active-skill', activationOrdinal: 2 })
  })

  it('rejects unavailable, drifted, and over-budget Skill requirements without changing the ledger', () => {
    const harness = createActivationHarness(['skill_required'], { maxAppendedTargetsPerRun: 0 })
    const required = harness.byName.get('skill_required')!
    const prepare = harness.selected.controller.prepareSkillActivation!

    expect(
      prepare({
        requiredStableTargetKeys: ['missing'],
        eligibleDefinitions: harness.definitions
      })
    ).toEqual({ kind: 'rejected', rejectionCode: 'required-target-unavailable' })
    expect(
      prepare({
        requiredStableTargetKeys: [required.stableTargetKey],
        eligibleDefinitions: [
          agentTool('core'),
          agentTool('skill_required', {
            function: {
              ...harness.definitions.find(
                (definition) => definition.function.name === 'skill_required'
              )!.function,
              description: 'drifted after Run creation'
            }
          })
        ]
      })
    ).toEqual({ kind: 'rejected', rejectionCode: 'definition-drift' })
    expect(
      prepare({
        requiredStableTargetKeys: [required.stableTargetKey],
        eligibleDefinitions: harness.definitions
      })
    ).toEqual({ kind: 'rejected', rejectionCode: 'per-run-target-cap' })
    expect(harness.build(2).toolDefinitions.map((definition) => definition.function.name)).toEqual([
      'core',
      TOOL_SEARCH_AGENT_TOOL_NAME
    ])
  })

  it('stages immutable activation provenance and commits it only on the next admitted View', () => {
    const read = agentTool('read')
    const hidden = agentTool('hidden')
    const other = agentTool('other')
    const definitions = [read, hidden, other]
    const catalog = buildCanonicalToolCatalog(definitions)
    const byName = new Map(
      catalog.entries.map((entry) => [entry.target.providerVisibleName, entry])
    )
    const selected = createPolicySelectedToolSurfaceRun({
      ceilingDefinitions: definitions,
      initialEligibleDefinitions: definitions,
      toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
      policy: {
        ...productionPolicy,
        enterToolCount: 1,
        exitToolCount: 0,
        maxInitialToolCount: 5
      },
      coreStableTargetKeys: [byName.get('read')!.stableTargetKey]
    })
    const build = (requestSeq: number, eligibleDefinitions = definitions) =>
      selected.controller.build({
        request: request(requestSeq),
        eligibleDefinitions,
        toolSearchAvailable: true
      })
    const initial = build(1)
    selected.controller.admit(initial)
    const hiddenEntry = byName.get('hidden')!
    const candidate = activationEvidence({
      ...request(1),
      stableTargetKey: hiddenEntry.stableTargetKey,
      canonicalToolDefinitionHash: hiddenEntry.canonicalToolDefinitionHash,
      toolCallOrdinalWithinBatch: 0,
      resultRank: 0
    })

    selected.controller.stageActivationBatch([candidate])
    expect(() =>
      selected.controller.stageActivationBatch([structuredClone(candidate)])
    ).not.toThrow()
    expectSurfaceError(
      () => selected.controller.stageActivationBatch([{ ...candidate, resultRank: 1 }]),
      'conflicting_tool'
    )
    expectSurfaceError(() => build(1), 'invalid_definition')

    const drifted = build(2, [
      read,
      agentTool('hidden', {
        function: { ...hidden.function, description: 'live drift' }
      }),
      other
    ])
    expect(drifted.activation.decisions[0]).toMatchObject({
      accepted: false,
      rejectionCode: 'definition-drift'
    })
    expect(drifted.toolDefinitions.map((definition) => definition.function.name)).not.toContain(
      'hidden'
    )

    const proposal = build(2)
    const competing = build(3)
    expect(proposal.toolDefinitions.map((definition) => definition.function.name)).toContain(
      'hidden'
    )
    expect(proposal.activation).toEqual({
      originRequestSeq: 1,
      decisions: [
        {
          ...candidate,
          accepted: true
        }
      ]
    })
    expect(Object.isFrozen(proposal.activation)).toBe(true)
    expect(Object.isFrozen(proposal.activation.decisions)).toBe(true)
    expect(Object.isFrozen(proposal.activation.decisions[0])).toBe(true)
    expect(proposal.acceptedSearchEvidence).toEqual([candidate])
    expect(Object.isFrozen(proposal.acceptedSearchEvidence)).toBe(true)
    expect(Object.isFrozen(proposal.acceptedSearchEvidence[0])).toBe(true)
    expect(build(4).activation).toEqual(proposal.activation)

    selected.controller.admit(proposal)
    expectSurfaceError(() => selected.controller.admit(competing), 'conflicting_tool')
    expect(() =>
      selected.controller.stageActivationBatch([structuredClone(candidate)])
    ).not.toThrow()
    expectSurfaceError(
      () => selected.controller.stageActivationBatch([{ ...candidate, resultRank: 1 }]),
      'conflicting_tool'
    )
    const replayed = build(4)
    expect(replayed.activation).toEqual({ originRequestSeq: null, decisions: [] })
    expect(
      replayed.activeEntries.find((entry) => entry.definition.function.name === 'hidden')
    ).toMatchObject({ reason: 'search-result', activationOrdinal: 2 })
    expect(replayed.acceptedSearchEvidence).toEqual([candidate])
    expect(projectToolSurfaceTapeProvenance(replayed, false).surface.searchResultRefs).toEqual([
      expect.objectContaining({
        originRequestSeq: 1,
        stableTargetKey: hiddenEntry.stableTargetKey,
        toolResult: candidate.toolResult
      })
    ])
    const revoked = build(5, [read, other])
    expect(revoked.acceptedSearchEvidence).toEqual([])
    expect(projectToolSurfaceTapeProvenance(revoked, false).surface.searchResultRefs).toEqual([])
    selected.controller.admit(revoked)
    const restored = build(6)
    expect(
      restored.activeEntries.find((entry) => entry.definition.function.name === 'hidden')
    ).toMatchObject({
      reason: 'search-result',
      activationOrdinal: 2
    })
    expect(restored.acceptedSearchEvidence).toEqual([candidate])
    const restoredProjection = projectToolSurfaceTapeProvenance(restored, false)
    expect(restoredProjection.surface.searchResultRefs).toEqual([
      expect.objectContaining({
        originRequestSeq: 1,
        stableTargetKey: hiddenEntry.stableTargetKey,
        toolResult: candidate.toolResult
      })
    ])
    expect(() =>
      createTapeToolSurfaceFact({
        ...restoredProjection.surface,
        manifestHash: 'd'.repeat(64),
        catalog: {
          sessionId: 's1',
          tapeIncarnationId: candidate.toolResult.tapeIncarnationId,
          entryId: 1,
          fullCatalogHash: restoredProjection.catalog.fullCatalogHash,
          catalogFactHash: 'e'.repeat(64)
        }
      })
    ).not.toThrow()
    expectSurfaceError(
      () =>
        selected.controller.build({
          request: { ...request(7), runId: 'wrong-run' },
          eligibleDefinitions: definitions,
          toolSearchAvailable: true
        }),
      'invalid_definition'
    )
  })

  it('keeps active targets and pending candidates across a preflight recovery View', () => {
    const harness = createActivationHarness(['active', 'pending'])
    const activeCandidate = harness.candidate('active', 1)
    harness.selected.controller.stageActivationBatch([activeCandidate])
    const activeView = harness.build(2)
    harness.selected.controller.admit(activeView)
    const pendingCandidate = harness.candidate('pending', 2)
    harness.selected.controller.stageActivationBatch([pendingCandidate])

    const recoveryView = harness.selected.controller.build({
      request: request(3),
      eligibleDefinitions: harness.definitions,
      toolSearchAvailable: true,
      deferActivationCandidates: true
    })
    expect(recoveryView.activation).toEqual({ originRequestSeq: null, decisions: [] })
    expect(recoveryView.toolDefinitions.map((definition) => definition.function.name)).toContain(
      'active'
    )
    expect(
      recoveryView.toolDefinitions.map((definition) => definition.function.name)
    ).not.toContain('pending')
    harness.selected.controller.admit(recoveryView)
    expect(() =>
      assertToolSurfaceAllowsDispatch(
        recoveryView,
        request(3),
        'active',
        harness.definitions.find((definition) => definition.function.name === 'active')
      )
    ).not.toThrow()

    const laterView = harness.build(4)
    expect(laterView.activation).toEqual({
      originRequestSeq: 2,
      decisions: [{ ...pendingCandidate, accepted: true }]
    })
    expect(laterView.toolDefinitions.map((definition) => definition.function.name)).toEqual(
      expect.arrayContaining(['active', 'pending'])
    )
    harness.selected.controller.admit(laterView)
    expect(harness.build(5).activation).toEqual({ originRequestSeq: null, decisions: [] })
  })

  it('rejects staging on a full controller and rejects invalid activation authority', () => {
    const read = agentTool('read')
    const full = createFullToolSurfaceRunController({
      ceilingDefinitions: [read],
      initialActiveDefinitions: [read],
      policyVersion: 'full-test'
    })
    expect(() => full.stageActivationBatch([])).not.toThrow()
    expectSurfaceError(
      () =>
        full.stageActivationBatch([
          activationEvidence({
            ...request(1),
            ...definitionIdentity('outside'),
            toolCallOrdinalWithinBatch: 0,
            resultRank: 0
          })
        ]),
      'invalid_definition'
    )

    const hidden = agentTool('hidden')
    const catalog = buildCanonicalToolCatalog([read, hidden])
    const selected = createPolicySelectedToolSurfaceRun({
      ceilingDefinitions: [read, hidden],
      initialEligibleDefinitions: [read, hidden],
      toolSearchDefinition: agentTool(TOOL_SEARCH_AGENT_TOOL_NAME),
      policy: { ...productionPolicy, enterToolCount: 1, exitToolCount: 0 }
    })
    expect(() => selected.controller.stageActivationBatch([])).not.toThrow()
    const initial = selected.controller.build({
      request: request(1),
      eligibleDefinitions: [read, hidden],
      toolSearchAvailable: true
    })
    selected.controller.admit(initial)
    const hiddenEntry = catalog.entries.find(
      (entry) => entry.target.providerVisibleName === 'hidden'
    )!
    expectSurfaceError(
      () =>
        selected.controller.stageActivationBatch([
          activationEvidence({
            ...request(1),
            runId: 'wrong-run',
            ...definitionIdentity(
              hiddenEntry.stableTargetKey,
              hiddenEntry.canonicalToolDefinitionHash
            ),
            toolCallOrdinalWithinBatch: 0,
            resultRank: 0
          })
        ]),
      'invalid_definition'
    )
    expectSurfaceError(
      () =>
        selected.controller.stageActivationBatch([
          activationEvidence({
            ...request(1),
            ...definitionIdentity(hiddenEntry.stableTargetKey, 'b'.repeat(64)),
            toolCallOrdinalWithinBatch: 0,
            resultRank: 0
          })
        ]),
      'conflicting_tool'
    )
    expectSurfaceError(
      () =>
        selected.controller.stageActivationBatch([
          activationEvidence({
            ...request(2),
            ...definitionIdentity(
              hiddenEntry.stableTargetKey,
              hiddenEntry.canonicalToolDefinitionHash
            ),
            toolCallOrdinalWithinBatch: 0,
            resultRank: 0
          })
        ]),
      'invalid_definition'
    )
    const outsideEntry = buildCanonicalToolCatalog([agentTool('outside')]).entries[0]
    expectSurfaceError(
      () =>
        selected.controller.stageActivationBatch([
          activationEvidence({
            ...request(1),
            ...definitionIdentity(
              outsideEntry.stableTargetKey,
              outsideEntry.canonicalToolDefinitionHash
            ),
            toolCallOrdinalWithinBatch: 0,
            resultRank: 0
          })
        ]),
      'conflicting_tool'
    )
  })

  it('issues immutable request-scoped execution contexts only for virtualized ToolSearch Views', () => {
    const harness = createActivationHarness(['hidden'])
    const snapshot = harness.build(2)
    expectSurfaceError(() => createToolSurfaceExecutionBatch({ snapshot }), 'invalid_definition')
    harness.selected.controller.admit(snapshot)
    const batch = createToolSurfaceExecutionBatch({ snapshot })
    expectSurfaceError(() => createToolSurfaceExecutionBatch({ snapshot }), 'invalid_definition')
    expectSurfaceError(() => batch.createContext(-1), 'invalid_definition')
    batch.createContext(0).submitActivationCandidates([harness.candidate('hidden', 2, 0)])
    const context = batch.createContext(3)

    expect(context.snapshot).toBe(snapshot)
    expect(context.toolCallOrdinalWithinBatch).toBe(3)
    expect(batch.snapshot).toBe(snapshot)
    expect(Object.isFrozen(batch)).toBe(true)
    expect(Object.isFrozen(context)).toBe(true)
    expect(() => assertIssuedToolSurfaceExecutionContext(context)).not.toThrow()
    expect(() => assertActiveToolSurfaceExecutionContext(context, snapshot.request)).not.toThrow()
    expect(() => assertIssuedToolSurfaceExecutionContext({ ...context })).toThrow(
      /request-scoped builder/
    )
    const candidate = harness.candidate('hidden', 2, 3)
    context.submitActivationCandidates([candidate])
    batch.acceptToolCallCandidates(3)
    expect(batch.seal()).toEqual([
      expect.objectContaining({
        stableTargetKey: candidate.stableTargetKey,
        requestSeq: 2,
        toolCallOrdinalWithinBatch: 3
      })
    ])
    expect(() => assertActiveToolSurfaceExecutionContext(context, snapshot.request)).toThrow(
      /no longer active|stale/
    )
    expectSurfaceError(
      () => context.submitActivationCandidates([{ ...candidate, toolCallOrdinalWithinBatch: 2 }]),
      'invalid_definition'
    )

    const boundedSnapshot = harness.build(3)
    harness.selected.controller.admit(boundedSnapshot)
    const boundedBatch = createToolSurfaceExecutionBatch({ snapshot: boundedSnapshot })
    const boundedContext = boundedBatch.createContext(0)
    const boundedCandidate = harness.candidate('hidden', 3, 0)
    for (let index = 0; index < MAX_TOOL_SURFACE_CANDIDATE_BATCHES; index += 1) {
      boundedContext.submitActivationCandidates([{ ...boundedCandidate, resultRank: index }])
    }
    expectSurfaceError(
      () =>
        boundedContext.submitActivationCandidates([
          {
            ...boundedCandidate,
            resultRank: MAX_TOOL_SURFACE_CANDIDATE_BATCHES
          }
        ]),
      'limit_exceeded'
    )
    boundedBatch.discard()

    const searchBoundedSnapshot = harness.build(4)
    harness.selected.controller.admit(searchBoundedSnapshot)
    const searchBoundedBatch = createToolSurfaceExecutionBatch({
      snapshot: searchBoundedSnapshot
    })
    for (let index = 0; index < MAX_TOOL_SURFACE_SEARCH_CALLS_PER_BATCH; index += 1) {
      searchBoundedBatch.createContext(index)
    }
    expectSurfaceError(
      () => searchBoundedBatch.createContext(MAX_TOOL_SURFACE_SEARCH_CALLS_PER_BATCH),
      'limit_exceeded'
    )
    searchBoundedBatch.discard()

    const abandonedSnapshot = harness.build(5)
    harness.selected.controller.admit(abandonedSnapshot)
    const replacementSnapshot = harness.build(6)
    harness.selected.controller.admit(replacementSnapshot)
    expectSurfaceError(
      () => createToolSurfaceExecutionBatch({ snapshot: abandonedSnapshot }),
      'invalid_definition'
    )
    createToolSurfaceExecutionBatch({ snapshot: replacementSnapshot }).discard()

    const activeSnapshot = harness.build(7)
    harness.selected.controller.admit(activeSnapshot)
    const activeBatch = createToolSurfaceExecutionBatch({ snapshot: activeSnapshot })
    const activeContext = activeBatch.createContext(0)
    const nextSnapshot = harness.build(8)
    harness.selected.controller.admit(nextSnapshot)
    expect(() => activeContext.submitActivationCandidates([])).toThrow(/no longer active/)
    expect(() =>
      assertActiveToolSurfaceExecutionContext(activeContext, activeSnapshot.request)
    ).toThrow(/stale|no longer active/)
    activeBatch.discard()

    const fullController = createFullToolSurfaceRunController({
      ceilingDefinitions: harness.definitions,
      initialActiveDefinitions: harness.definitions,
      policyVersion: 'full-test'
    })
    const full = fullController.build({
      request: request(1),
      eligibleDefinitions: harness.definitions
    })
    fullController.admit(full)
    expectSurfaceError(
      () => createToolSurfaceExecutionBatch({ snapshot: full }),
      'invalid_definition'
    )
  })

  it('applies per-Run target, batch, and total-surface count limits', () => {
    const targetLimited = createActivationHarness(['first', 'second'], {
      maxAppendedTargetsPerRun: 1
    })
    targetLimited.selected.controller.stageActivationBatch([
      targetLimited.candidate('first', 1, 0, 0),
      targetLimited.candidate('second', 1, 0, 1)
    ])
    expect(
      targetLimited.build(2).activation.decisions.map((decision) => decision.rejectionCode)
    ).toEqual([undefined, 'per-run-target-cap'])

    const batchLimited = createActivationHarness(['first', 'second'], {
      maxActivationBatchesPerRun: 1
    })
    batchLimited.selected.controller.stageActivationBatch([batchLimited.candidate('first', 1)])
    const firstProposal = batchLimited.build(2)
    batchLimited.selected.controller.admit(firstProposal)
    batchLimited.selected.controller.stageActivationBatch([batchLimited.candidate('second', 2)])
    expect(batchLimited.build(3).activation.decisions[0].rejectionCode).toBe('per-run-batch-cap')

    const surfaceLimited = createActivationHarness(['first', 'second'], {
      maxInitialToolCount: 3
    })
    surfaceLimited.selected.controller.stageActivationBatch([
      surfaceLimited.candidate('first', 1, 0, 0),
      surfaceLimited.candidate('second', 1, 0, 1)
    ])
    expect(
      surfaceLimited.build(2).activation.decisions.map((decision) => decision.rejectionCode)
    ).toEqual([undefined, 'total-surface-count-cap'])
  })
})
