import { describe, expect, it, vi } from 'vitest'
import Database from 'better-sqlite3-multiple-ciphers'
import type * as schema from '@agentclientprotocol/sdk'
import type { AcpAgentConfig } from '@shared/types/acp'
import type { AcpAgentDescriptor } from '@/agent/shared/agentDescriptors'
import { toAcpRemoteSessionId, toAppSessionId } from '@/agent/shared/agentSessionIds'
import { AcpPromptController, AcpRuntimeOwner, type AcpClientRuntime } from '@/agent/acp/client'
import {
  AcpAgentRuntime,
  type AcpAgentRuntimeSessionInput,
  type AcpCompatibilityProjectionPort
} from '@/agent/acp/instance'
import { AcpSessionController, type AcpSessionRecord } from '@/agent/acp/runtime'
import { createDirectAcpAgentBackend } from '@/agent/manager/directAcpAgentBackend'
import { SessionTurn } from '@/session/turn'
import type { SessionPendingInputRuntimePort } from '@/session/data/contracts'
import { SessionPendingInputs } from '@/session/data/pendingInputs'
import { SessionPendingInputStore } from '@/session/data/pendingInputStore'
import { DeepChatPendingInputsTable } from '@/session/data/tables/deepchatPendingInputs'
import type {
  ChatMessageRecord,
  PendingSessionInputRecord,
  SendMessageInput
} from '@shared/types/agent-interface'

const descriptor: AcpAgentDescriptor = {
  id: 'agent',
  kind: 'acp',
  source: 'manual',
  name: 'Agent',
  enabled: true,
  protected: false,
  description: null,
  icon: null,
  avatar: null,
  launch: { command: 'agent', args: [], env: {} }
}

const agent: AcpAgentConfig = {
  id: 'agent',
  name: 'Agent',
  command: 'agent',
  args: [],
  env: {},
  source: 'manual'
}

function createInput(
  overrides?: Partial<AcpAgentRuntimeSessionInput>
): AcpAgentRuntimeSessionInput {
  return {
    sessionId: toAppSessionId('session'),
    descriptor,
    agent,
    scope: 'regular',
    workdir: '/workspace',
    ...overrides
  }
}

class FakePendingInputs implements SessionPendingInputRuntimePort {
  readonly records: PendingSessionInputRecord[] = []
  readonly queuedStates: Array<PendingSessionInputRecord['state']> = []
  private nextId = 1
  private nextMessageId = 1

  listPendingInputs(sessionId: ReturnType<typeof toAppSessionId>) {
    return this.records.filter(
      (record) => record.sessionId === sessionId && record.state !== 'consumed'
    )
  }

  queuePendingInput(
    sessionId: ReturnType<typeof toAppSessionId>,
    input: string | SendMessageInput,
    options?: { state?: 'pending' | 'claimed' | 'consumed' }
  ) {
    const record = this.create(sessionId, 'queue', input, options?.state)
    this.queuedStates.push(record.state)
    return record
  }

  acceptSteerMessage(
    sessionId: ReturnType<typeof toAppSessionId>,
    input: SendMessageInput,
    options?: {
      mergeItemId?: string | null
      preStreamAnchorMessageId?: string | null
    }
  ) {
    const message = this.createUserMessage(sessionId, input)
    const pendingInput = options?.mergeItemId
      ? this.require(options.mergeItemId)
      : this.create(sessionId, 'steer', input)
    if (options?.mergeItemId) {
      pendingInput.payload.text = [pendingInput.payload.text, input.text]
        .filter(Boolean)
        .join('\n\n')
    }
    pendingInput.messageIds.push(message.id)
    return { pendingInput, message }
  }

  promoteQueuedInputToSteerMessage(sessionId: ReturnType<typeof toAppSessionId>, itemId: string) {
    const pendingInput = this.require(itemId)
    pendingInput.mode = 'steer'
    pendingInput.queueOrder = null
    const message = this.createUserMessage(sessionId, pendingInput.payload)
    pendingInput.messageIds.push(message.id)
    return { pendingInput, message }
  }

  updateQueuedInput(
    _sessionId: ReturnType<typeof toAppSessionId>,
    itemId: string,
    input: string | SendMessageInput
  ) {
    const record = this.require(itemId)
    record.payload = this.normalize(input)
    return record
  }

  moveQueuedInput(sessionId: ReturnType<typeof toAppSessionId>, _itemId: string, _toIndex: number) {
    return this.listPendingInputs(sessionId)
  }

  deletePendingInput(_sessionId: ReturnType<typeof toAppSessionId>, itemId: string) {
    this.records.splice(this.records.indexOf(this.require(itemId)), 1)
  }

  getNextQueuedInput(sessionId: ReturnType<typeof toAppSessionId>) {
    return (
      this.records.find(
        (record) =>
          record.sessionId === sessionId && record.mode === 'queue' && record.state === 'pending'
      ) ?? null
    )
  }

  getNextSteerInput(sessionId: ReturnType<typeof toAppSessionId>) {
    return (
      this.records.find(
        (record) =>
          record.sessionId === sessionId && record.mode === 'steer' && record.state === 'pending'
      ) ?? null
    )
  }

  claimQueuedInput(_sessionId: ReturnType<typeof toAppSessionId>, itemId: string) {
    return this.claim(itemId)
  }

  claimSteerInput(
    _sessionId: ReturnType<typeof toAppSessionId>,
    itemId: string,
    options?: { activeAssistantMessageId?: string }
  ) {
    const record = this.claim(itemId)
    record.assistantMessageId =
      options?.activeAssistantMessageId ?? `assistant-${this.nextMessageId++}`
    return record
  }

  releaseClaimedInput(_sessionId: ReturnType<typeof toAppSessionId>, itemId: string) {
    const record = this.require(itemId)
    record.state = 'pending'
    return record
  }

  consumeQueuedInput(_sessionId: ReturnType<typeof toAppSessionId>, itemId: string) {
    this.require(itemId).state = 'consumed'
  }

  consumeSteerInput(_sessionId: ReturnType<typeof toAppSessionId>, itemId: string) {
    this.require(itemId).state = 'consumed'
  }

  settleSteerInputReceipt(
    _sessionId: ReturnType<typeof toAppSessionId>,
    itemId: string,
    _delivery: string
  ) {
    this.require(itemId).state = 'consumed'
  }

  hasPendingTurnInput(sessionId: ReturnType<typeof toAppSessionId>) {
    return Boolean(this.getNextSteerInput(sessionId) ?? this.getNextQueuedInput(sessionId))
  }

  private create(
    sessionId: ReturnType<typeof toAppSessionId>,
    mode: 'queue' | 'steer',
    input: string | SendMessageInput,
    state: 'pending' | 'claimed' | 'consumed' = 'pending'
  ) {
    const record: PendingSessionInputRecord = {
      id: `pending-${this.nextId++}`,
      sessionId,
      mode,
      state,
      payload: this.normalize(input),
      messageIds: [],
      assistantMessageId: null,
      blocking: null,
      queueOrder: mode === 'queue' ? this.records.length : null,
      claimedAt: null,
      consumedAt: null,
      createdAt: Date.now(),
      updatedAt: Date.now()
    }
    this.records.push(record)
    return record
  }

  private claim(itemId: string) {
    const record = this.require(itemId)
    record.state = 'claimed'
    return record
  }

  private require(itemId: string) {
    const record = this.records.find((candidate) => candidate.id === itemId)
    if (!record) throw new Error(`Missing pending input: ${itemId}`)
    return record
  }

  private normalize(input: string | SendMessageInput): SendMessageInput {
    return typeof input === 'string' ? { text: input, files: [] } : input
  }

  private createUserMessage(
    sessionId: ReturnType<typeof toAppSessionId>,
    input: SendMessageInput
  ): ChatMessageRecord {
    const now = Date.now()
    return {
      id: `user-${this.nextMessageId++}`,
      sessionId,
      orderSeq: this.nextMessageId,
      role: 'user',
      content: JSON.stringify({ ...input, files: input.files ?? [] }),
      status: 'pending',
      isContextEdge: 0,
      metadata: JSON.stringify({ inputReceipt: { mode: 'steer', readAt: null } }),
      createdAt: now,
      updatedAt: now
    }
  }
}

function createHarness(options?: {
  prepareRejects?: boolean
  preparePromise?: Promise<AcpSessionRecord>
  clearRejects?: boolean
  clearPromise?: Promise<void>
  resourceRejects?: boolean
  requestTimeoutMs?: number
  resourceGate?: { started: () => void; wait: Promise<void> }
  firstPromptNeverSettles?: boolean
  pendingInputs?: SessionPendingInputRuntimePort
  onSessionIdle?: (sessionId: ReturnType<typeof toAppSessionId>) => void
}) {
  const calls: string[] = []
  let hooks:
    | {
        onEvents?(events: readonly never[]): void
        onPermission(
          request: schema.RequestPermissionRequest
        ): Promise<schema.RequestPermissionResponse>
        onProcessExit?(sessionId: ReturnType<typeof toAcpRemoteSessionId>): void
      }
    | undefined
  let prepareHooks:
    | {
        onProcessExit?(sessionId: ReturnType<typeof toAcpRemoteSessionId>): void
        signal?: AbortSignal
      }
    | undefined
  let promptCount = 0
  const connection = {
    prompt: vi.fn(async (_request: schema.PromptRequest) => {
      promptCount += 1
      calls.push(`prompt.${promptCount}`)
      if (options?.firstPromptNeverSettles && promptCount === 1) {
        return await new Promise<schema.PromptResponse>(() => {})
      }
      return { stopReason: 'end_turn' } as schema.PromptResponse
    }),
    cancel: vi.fn(async () => {
      calls.push('connection.cancel')
    })
  }
  const session = {
    sessionId: toAcpRemoteSessionId('remote'),
    connection,
    detachHandlers: [],
    workdir: '/workspace',
    providerId: 'acp',
    agentId: 'agent',
    conversationId: 'session',
    status: 'active',
    createdAt: 1,
    updatedAt: 1,
    metadata: {}
  } as AcpSessionRecord
  const sessions = {
    open: vi.fn(async (_id, _agent, nextHooks) => {
      hooks = nextHooks
      return session
    }),
    prepare: vi.fn(async (_id, _agent, _workdir, nextHooks) => {
      prepareHooks = nextHooks
      calls.push('session.prepare')
      if (options?.prepareRejects) throw new Error('prepare failed')
      if (options?.preparePromise) return await options.preparePromise
      return session
    }),
    updateWorkdir: vi.fn(async (_id, _agentId, workdir) => workdir ?? '/workspace'),
    getSession: vi.fn(() => session),
    clearMappedSession: vi.fn(),
    clear: vi.fn(async () => {
      calls.push('session.clear')
      if (options?.clearPromise) await options.clearPromise
      if (options?.clearRejects) throw new Error('clear failed')
    }),
    getModes: vi.fn(() => null),
    setMode: vi.fn(),
    getConfigOptions: vi.fn(() => null),
    setConfigOption: vi.fn(async () => null),
    steer: vi.fn(async (_id, _steerId, _prompt, settled) => settled('applied')),
    controlGoal: vi.fn(async () => {}),
    getCommands: vi.fn(() => [])
  }
  const client = {
    promptController: new AcpPromptController(),
    sessionController: sessions,
    sessionManager: {
      clearAllSessions: vi.fn(),
      clearSessionsByAgent: vi.fn()
    },
    processManager: {
      shutdown: vi.fn(),
      release: vi.fn()
    }
  } as unknown as AcpClientRuntime
  const createClient = vi.fn(() => client)
  const owner = new AcpRuntimeOwner(createClient)
  const runtime = new AcpAgentRuntime(
    owner,
    () => ({
      promptResources: {
        resolve: vi.fn(async ({ content }) => {
          if (options?.resourceRejects) throw new Error('resource failed')
          if (options?.resourceGate) {
            options.resourceGate.started()
            await options.resourceGate.wait
          }
          const text = typeof content === 'string' ? content : content.text
          return {
            latestUserMessage: { role: 'user', content: text },
            userContent: { text, files: [], links: [], search: false, think: false },
            sections: {
              configured: '',
              runtime: '',
              environment: '',
              skills: '',
              activeSkills: '',
              tooling: '',
              permission: '',
              verification: ''
            },
            localToolDefinitions: [],
            traceEnabled: false,
            requestTimeoutMs: options?.requestTimeoutMs,
            viewManifest: {
              taskType: 'chat',
              policy: 'legacy_context_v1',
              policyVersion: null,
              tokenBudget: {
                contextLength: 8192,
                requestedMaxTokens: 4096,
                effectiveMaxTokens: 4096,
                reserveTokens: 4096,
                toolReserveTokens: 0
              },
              summaryCursorOrderSeq: 1,
              supportsVision: false,
              supportsAudioInput: false,
              traceDebugEnabled: false
            }
          }
        })
      },
      promptBuilder: {
        build: ({ latestUserMessage }) => ({
          messages: [latestUserMessage],
          localToolDefinitions: []
        })
      },
      projection: {
        setStatus: vi.fn(),
        begin: vi.fn(() => ({
          requestId: 'assistant',
          messageId: 'assistant',
          userMessageId: 'user',
          requestSeq: 1
        })),
        attemptViewManifest: vi.fn(),
        applyEvents: vi.fn(),
        presentPermission: vi.fn(),
        settlePermission: vi.fn(),
        complete: vi.fn<AcpCompatibilityProjectionPort['complete']>((_handle, reason) =>
          reason === 'refusal'
            ? { status: 'error', stopReason: 'error', errorMessage: 'refused' }
            : { status: 'completed', stopReason: 'complete' }
        ),
        fail: vi.fn(() => ({ status: 'error', stopReason: 'error', errorMessage: 'error' })),
        cancel: vi.fn(() => {
          calls.push('projection.cancel')
          return {
            status: 'aborted',
            stopReason: 'user_stop',
            errorMessage: 'cancelled'
          }
        })
      },
      trace: { writePrompt: vi.fn() },
      rateGate: { wait: vi.fn(), clearWaiting: vi.fn() },
      turns: { startTurn: vi.fn(), finishTurn: vi.fn() },
      debug: { appendDebugEvent: vi.fn() },
      observer: { userPromptSubmitted: vi.fn(), terminal: vi.fn() }
    }),
    options?.pendingInputs ?? new FakePendingInputs(),
    options?.onSessionIdle
  )
  return {
    calls,
    client,
    connection,
    createClient,
    hooks: () => hooks,
    owner,
    prepareHooks: () => prepareHooks,
    runtime,
    session,
    sessions
  }
}

function installOpeningController(
  harness: ReturnType<typeof createHarness>,
  opening: Promise<AcpSessionRecord>
) {
  const events = {
    modesReady: vi.fn(),
    configOptionsReady: vi.fn(),
    commandsReady: vi.fn()
  }
  const sessionManager = {
    getOrCreateSession: vi.fn(async () => await opening),
    cancelPendingSession: vi.fn(() => true),
    discardLateSession: vi.fn(async (_conversationId, session: AcpSessionRecord) => {
      session.detachHandlers.splice(0).forEach((dispose) => dispose())
    }),
    getSession: vi.fn(() => null),
    listSessions: vi.fn(() => []),
    clearSession: vi.fn(async () => undefined),
    clearSessionsByAgent: vi.fn(async () => undefined),
    clearAllSessions: vi.fn(async () => undefined)
  }
  const persistence = {
    isWorkdirUsable: vi.fn(() => true),
    resolveWorkdir: vi.fn((workdir?: string | null) => workdir ?? '/workspace'),
    getSessionData: vi.fn(async () => ({ workdir: '/workspace' })),
    updateWorkdir: vi.fn(async () => undefined),
    clearSession: vi.fn(async () => undefined)
  }
  const controller = new AcpSessionController(
    sessionManager as never,
    {} as never,
    persistence as never,
    events
  )
  Object.assign(harness.client, {
    sessionController: controller,
    sessionManager
  })
  return { events, sessionManager }
}

describe('AcpAgentRuntime', () => {
  it.each(['reading history', 'preparation failed', 'ready'])(
    'only replaces the original ACP exchange when a retry can start (%s)',
    async (state) => {
      const { runtime, connection } = createHarness({
        resourceRejects: state === 'preparation failed'
      })
      const input = createInput()
      const instance = await runtime.getOrHydrate(input)
      const handle = createDirectAcpAgentBackend({
        runtime,
        sessionState: {},
        resolveInput: async () => input
      } as never).open(input.sessionId, descriptor)
      const commitRetryMessage = vi.fn()
      const turn = new SessionTurn({
        sessions: { get: () => ({ id: input.sessionId }) } as never,
        runtime: { resolveSession: () => handle },
        transcript: {
          prepareRetryMessage: async () => ({
            content: { text: 'again' },
            projectDir: input.workdir,
            sourceOrderSeq: 2
          }),
          commitRetryMessage
        } as never,
        workdir: {
          runWithSessionOperationGate: (_id: string, run: () => unknown) => run()
        } as never,
        projection: {} as never
      })
      const retry = () => turn.retryMessage(input.sessionId, 'answer')
      if (state === 'ready') {
        await retry()
        expect(commitRetryMessage).toHaveBeenCalledExactlyOnceWith(input.sessionId, 2)
        expect(connection.prompt).toHaveBeenCalledOnce()
        return
      }
      if (state === 'reading history') {
        await instance.runIdleOperation(async () => {
          await expect(retry()).rejects.toThrow('already generating')
        })
      } else {
        await expect(retry()).rejects.toThrow('resource failed')
      }
      expect(commitRetryMessage).not.toHaveBeenCalled()
      expect(connection.prompt).not.toHaveBeenCalled()
    }
  )

  it('rejects an in-flight descriptor identity mismatch without replacing the instance', async () => {
    const harness = createHarness()
    const firstInput = createInput()
    const secondInput = createInput({
      descriptor: { ...descriptor, name: 'Agent v2' },
      agent: { ...agent, name: 'Agent v2' }
    })

    const first = harness.runtime.getOrHydrate(firstInput)
    await expect(harness.runtime.getOrHydrate(secondInput)).rejects.toThrow(
      'ACP session identity mismatch for session'
    )

    expect(harness.runtime.getHydrated(secondInput.sessionId)).toBe(await first)
    expect(harness.calls).not.toContain('session.clear')
  })

  it('rejects malformed descriptor/config identity before hydration', async () => {
    const harness = createHarness()

    await expect(
      harness.runtime.getOrHydrate(createInput({ agent: { ...agent, id: 'other' } }))
    ).rejects.toThrow('ACP descriptor/config mismatch: agent != other')
    await expect(
      harness.runtime.getOrHydrate(createInput({ agent: { ...agent, source: 'registry' } }))
    ).rejects.toThrow('ACP descriptor/config mismatch for agent "agent"')
    expect(harness.createClient).not.toHaveBeenCalled()
  })

  it('drains queued inputs in order through the shared pending coordinator facet', async () => {
    const pendingInputs = new FakePendingInputs()
    const harness = createHarness({ pendingInputs })
    const input = createInput()

    await harness.runtime.queuePendingInput(input, { text: 'first', files: [] })
    await harness.runtime.queuePendingInput(input, { text: 'second', files: [] })

    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledTimes(2))
    expect(pendingInputs.queuedStates[0]).toBe('claimed')
    expect(harness.connection.prompt.mock.calls.map(([request]) => request.prompt)).toEqual([
      [{ type: 'text', text: 'first' }],
      [{ type: 'text', text: 'second' }]
    ])
    expect(pendingInputs.records.map((record) => record.state)).toEqual(['consumed', 'consumed'])
  })

  it.each([
    ['is refused', async () => ({ stopReason: 'refusal' as const })],
    [
      'fails halfway',
      async () => {
        throw new Error('Internal error')
      }
    ],
    ['times out', async () => await new Promise<schema.PromptResponse>(() => {})]
  ])('sends the next message instead of replaying a prompt that %s', async (_name, prompt) => {
    const { runtime, connection } = createHarness({ requestTimeoutMs: 50 })
    const input = createInput()
    connection.prompt.mockImplementationOnce(prompt)

    await runtime.queuePendingInput(input, { text: 'first', files: [] })
    await vi.waitFor(async () => {
      expect(await runtime.getHydrated(input.sessionId)?.snapshot()).toMatchObject({
        status: 'error',
        active: false
      })
    })
    await runtime.queuePendingInput(input, { text: 'second', files: [] })

    await vi.waitFor(() => expect(runtime.listPendingInputs(input.sessionId)).toEqual([]))
    expect(connection.prompt.mock.calls.map(([request]) => request.prompt)).toEqual([
      [{ type: 'text', text: 'first' }],
      [{ type: 'text', text: 'second' }]
    ])
  })

  it('keeps a queued input available if prompt preparation failed', async () => {
    const { runtime, connection } = createHarness({ resourceRejects: true })
    const input = createInput()

    await runtime.queuePendingInput(input, { text: 'first', files: [] })

    await vi.waitFor(() =>
      expect(runtime.listPendingInputs(input.sessionId)).toMatchObject([
        { state: 'pending', payload: { text: 'first' } }
      ])
    )
    expect(connection.prompt).not.toHaveBeenCalled()
  })

  it('atomically fences lazy hydration when owner shutdown starts', async () => {
    const harness = createHarness()
    const input = createInput()

    const hydrating = harness.runtime.getOrHydrate(input)
    const shutdown = harness.owner.shutdown()
    const instance = await hydrating
    await shutdown

    await expect(instance.snapshot()).resolves.toMatchObject({ status: 'closed' })
    expect(harness.runtime.getHydrated(input.sessionId)).toBeUndefined()
    expect(harness.client.processManager.shutdown).toHaveBeenCalledTimes(1)
    expect(() => harness.owner.getOrCreate()).toThrow('Runtime owner is closed')
    await expect(harness.runtime.getOrHydrate(input)).rejects.toThrow('Direct runtime is closed')
  })

  it.each(['prepare', 'send'] as const)(
    'settles a %s blocked in session open without waiting for the RPC',
    async (operation) => {
      const harness = createHarness()
      const installed = installOpeningController(harness, new Promise<AcpSessionRecord>(() => {}))
      const input = createInput()
      const running =
        operation === 'prepare'
          ? harness.runtime.prepare(input)
          : harness.runtime.send(input, 'blocked open')
      const outcome = running.then(
        () => ({ status: 'resolved' as const }),
        (error: unknown) => ({ status: 'rejected' as const, error })
      )
      await vi.waitFor(() =>
        expect(installed.sessionManager.getOrCreateSession).toHaveBeenCalledTimes(1)
      )

      await harness.owner.shutdown()
      const result = await outcome

      if (operation === 'prepare') {
        expect(result).toMatchObject({
          status: 'rejected',
          error: expect.objectContaining({ name: 'AbortError' })
        })
      } else {
        expect(result).toEqual({ status: 'resolved' })
      }
      expect(installed.sessionManager.cancelPendingSession).toHaveBeenCalledTimes(1)
      expect(installed.sessionManager.clearAllSessions).toHaveBeenCalledTimes(1)
      expect(harness.client.processManager.shutdown).toHaveBeenCalledTimes(1)
      expect(harness.runtime.getHydrated(input.sessionId)).toBeUndefined()
    }
  )

  it('waits for matching in-flight hydration before closing an agent', async () => {
    const harness = createHarness()
    const input = createInput()

    const hydrating = harness.runtime.getOrHydrate(input)
    await harness.runtime.closeByAgent(input.agent.id)
    await hydrating

    expect(harness.runtime.getHydrated(input.sessionId)).toBeUndefined()
    expect(harness.calls).toContain('session.clear')
  })

  it('injects native steering into the active assistant without cancelling or starting another prompt', async () => {
    const pendingInputs = new FakePendingInputs()
    const harness = createHarness({ firstPromptNeverSettles: true, pendingInputs })
    harness.session.extensions = {
      steering: { version: 1, transport: 'request', upstreamTurn: 'same', configPolicy: 'active' }
    }
    const input = createInput()
    const active = harness.runtime.send(input, 'active')
    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledOnce())
    await harness.runtime.steer(input, { text: 'new direction', files: [] })
    await vi.waitFor(() => expect(harness.sessions.steer).toHaveBeenCalledOnce())
    expect(harness.sessions.steer.mock.calls[0].slice(0, 3)).toEqual([
      'session',
      'pending-1',
      [{ type: 'text', text: 'new direction' }]
    ])
    expect(pendingInputs.records[0].assistantMessageId).toBe('assistant')
    expect(pendingInputs.records[0].state).toBe('consumed')
    expect(harness.connection.cancel).not.toHaveBeenCalled()
    expect(harness.connection.prompt).toHaveBeenCalledOnce()
    await harness.runtime.cancel(input.sessionId)
    await active
  })

  it('owns goal execution in an empty prompt while pause stays in the control channel', async () => {
    const harness = createHarness({ firstPromptNeverSettles: true })
    harness.session.extensions = {
      goal: {
        version: 1,
        actions: ['set', 'pause', 'resume', 'clear'],
        promptActions: ['set', 'resume'],
        controlActions: ['pause', 'clear']
      }
    }
    const input = createInput()
    await harness.runtime.getOrHydrate(input)
    await harness.runtime.controlGoal(input.sessionId, 'set', 'Verify the goal')
    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledOnce())
    expect(harness.connection.prompt.mock.calls[0][0]).toMatchObject({
      prompt: [],
      _meta: { lody: { goalControl: { version: 1, action: 'set', objective: 'Verify the goal' } } }
    })
    await harness.runtime.controlGoal(input.sessionId, 'pause')
    expect(harness.sessions.controlGoal).toHaveBeenCalledWith('session', 'pause')
    expect(harness.connection.cancel).not.toHaveBeenCalled()
    await expect(harness.runtime.controlGoal(input.sessionId, 'resume')).rejects.toThrow(
      'active ACP turn'
    )
    await harness.runtime.cancel(input.sessionId)
  })

  it('orders and drains steer input before the first ACP projection', async () => {
    let markResourceStarted!: () => void
    const resourceStarted = new Promise<void>((resolve) => {
      markResourceStarted = resolve
    })
    let releaseResources!: () => void
    const resourcesReleased = new Promise<void>((resolve) => {
      releaseResources = resolve
    })
    const pendingInputs = new FakePendingInputs()
    const harness = createHarness({
      pendingInputs,
      resourceGate: { started: markResourceStarted, wait: resourcesReleased }
    })
    const input = createInput()
    const source = await harness.runtime.queuePendingInput(input, {
      text: 'active',
      files: []
    })
    await resourceStarted
    expect(harness.connection.prompt).not.toHaveBeenCalled()

    await harness.runtime.steer(input, { text: 'steer', files: [] })
    releaseResources()

    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledOnce())
    expect(harness.connection.prompt.mock.calls[0][0].prompt).toEqual([
      { type: 'text', text: 'steer' }
    ])
    await vi.waitFor(() => expect(source.state).toBe('consumed'))
    await vi.waitFor(() => expect(pendingInputs.records[1].state).toBe('consumed'))
  })

  it('promotes a queued item into active steer after terminal cancellation', async () => {
    const pendingInputs = new FakePendingInputs()
    const harness = createHarness({ firstPromptNeverSettles: true, pendingInputs })
    const input = createInput()
    const active = harness.runtime.send(input, 'active')
    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledTimes(1))
    const queued = pendingInputs.queuePendingInput(input.sessionId, {
      text: 'promoted steer',
      files: []
    })

    await expect(
      harness.runtime.steerPendingInput(input.sessionId, queued.id)
    ).resolves.toMatchObject({ id: queued.id, mode: 'steer' })
    await active

    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledTimes(2))
    expect(harness.calls.indexOf('projection.cancel')).toBeLessThan(
      harness.calls.indexOf('prompt.2')
    )
    expect(harness.connection.prompt.mock.calls[1][0].prompt).toEqual([
      { type: 'text', text: 'promoted steer' }
    ])
    await vi.waitFor(() => expect(pendingInputs.records[0].state).toBe('consumed'))
  })

  it('evicts prepare-only state on process exit without clearing the durable binding', async () => {
    let resolvePrepare!: (session: AcpSessionRecord) => void
    const preparePromise = new Promise<AcpSessionRecord>((resolve) => {
      resolvePrepare = resolve
    })
    const harness = createHarness({ preparePromise })
    const input = createInput()
    const preparing = harness.runtime.prepare(input)
    await vi.waitFor(() => expect(harness.prepareHooks()).toBeDefined())

    harness.prepareHooks()?.onProcessExit?.(toAcpRemoteSessionId('remote'))
    resolvePrepare(harness.session)
    const exited = await preparing

    expect(harness.runtime.getHydrated(input.sessionId)).toBeUndefined()
    expect(harness.calls).not.toContain('session.clear')
    const restored = await harness.runtime.getOrHydrate(input)
    expect(restored).not.toBe(exited)
    expect(harness.createClient).toHaveBeenCalledTimes(1)
  })

  it('discards a failed claimed pending input via real storage when discardOnFailure is set and notifies idle after cleanup', async () => {
    const db = new Database(':memory:')
    const pendingTable = new DeepChatPendingInputsTable(db)
    pendingTable.createTable()
    const store = new SessionPendingInputStore({
      getDatabase: () => db,
      deepchatPendingInputsTable: pendingTable
    } as never)
    const pendingInputs = new SessionPendingInputs(store, {} as never, {
      publishPendingInputsChanged: vi.fn(),
      publishMessagesChanged: vi.fn()
    })
    const idleObserved: Array<{ sessionId: string; busy: boolean }> = []
    let harness!: ReturnType<typeof createHarness>
    harness = createHarness({
      pendingInputs,
      resourceRejects: true,
      onSessionIdle: (sessionId) => {
        void harness.runtime.isBusy(sessionId).then((busy) => {
          idleObserved.push({ sessionId, busy })
        })
      }
    })
    const input = createInput()

    try {
      await harness.runtime.queuePendingInput(
        input,
        { text: 'cron prompt', files: [] },
        { requireResume: true, discardOnFailure: true, submissionId: 'cron:run-1:sub' }
      )

      await vi.waitFor(async () => {
        expect(pendingInputs.listPendingInputs(input.sessionId)).toEqual([])
        expect(pendingInputs.hasUnconsumedInputs(input.sessionId)).toBe(false)
        expect(await harness.runtime.isBusy(input.sessionId)).toBe(false)
        expect(idleObserved).toEqual([{ sessionId: input.sessionId, busy: false }])
      })
    } finally {
      db.close()
    }
  })

  it('notifies idle when deleting the last pending ACP input in an otherwise idle session', async () => {
    const pendingInputs = new FakePendingInputs()
    const idleSessions: string[] = []
    const harness = createHarness({
      pendingInputs,
      onSessionIdle: (sessionId) => {
        idleSessions.push(sessionId)
      }
    })
    const input = createInput()
    await harness.runtime.getOrHydrate(input)
    const pendingItem = pendingInputs.queuePendingInput(input.sessionId, {
      text: 'pending input to delete',
      files: []
    })
    expect(await harness.runtime.isBusy(input.sessionId)).toBe(true)

    harness.runtime.deletePendingInput(input.sessionId, pendingItem.id)
    await vi.waitFor(() => {
      expect(idleSessions).toEqual([input.sessionId])
    })
    expect(await harness.runtime.isBusy(input.sessionId)).toBe(false)
  })

  it('rejects busy ACP prepare, send, and queuePendingInput with SessionBusyError when requireIdle is set', async () => {
    const pendingInputs = new FakePendingInputs()
    const harness = createHarness({
      pendingInputs,
      firstPromptNeverSettles: true
    })
    const input = createInput()

    const activeSend = harness.runtime
      .send(input, { text: 'active user turn', files: [] })
      .catch(() => undefined)
    await vi.waitFor(() => expect(harness.connection.prompt).toHaveBeenCalledTimes(1))

    await expect(harness.runtime.prepare(input, { requireIdle: true })).rejects.toMatchObject({
      name: 'SessionBusyError'
    })
    expect(harness.sessions.clear).not.toHaveBeenCalled()

    await expect(
      harness.runtime.send(input, { text: 'cron turn', files: [] }, { requireIdle: true })
    ).rejects.toMatchObject({
      name: 'SessionBusyError'
    })

    await expect(
      harness.runtime.queuePendingInput(
        input,
        { text: 'cron queued turn', files: [] },
        { requireIdle: true }
      )
    ).rejects.toMatchObject({
      name: 'SessionBusyError'
    })
    expect(pendingInputs.records).toHaveLength(0)

    await harness.runtime.closeAll()
    await activeSend
  })
})
