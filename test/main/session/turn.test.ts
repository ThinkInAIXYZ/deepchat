import { describe, expect, it, vi } from 'vitest'
import type {
  ChatMessageRecord,
  PendingSessionInputRecord,
  SendMessageInput,
  SessionRecord
} from '@shared/types/agent-interface'
import { SessionTurn, type SessionTurnDependencies } from '@/session/turn'
import { SessionPendingInputs } from '@/session/data/pendingInputs'

const createSession = (overrides: Partial<SessionRecord> = {}): SessionRecord => ({
  id: 's1',
  agentId: 'deepchat',
  title: 'Session',
  projectDir: '/repo',
  isPinned: false,
  isDraft: false,
  sessionKind: 'regular',
  parentSessionId: null,
  subagentMeta: null,
  createdAt: 100,
  updatedAt: 200,
  ...overrides
})

const createPending = (overrides: Partial<PendingSessionInputRecord> = {}) => ({
  id: 'pending-1',
  sessionId: 's1',
  mode: 'queue' as const,
  state: 'pending' as const,
  payload: { text: 'Pending', files: [] },
  blocking: null,
  queueOrder: 1,
  claimedAt: null,
  consumedAt: null,
  createdAt: 100,
  updatedAt: 100,
  ...overrides
})

const createMessage = (overrides: Partial<ChatMessageRecord> = {}): ChatMessageRecord => ({
  id: 'message-1',
  sessionId: 's1',
  orderSeq: 1,
  role: 'user',
  content: JSON.stringify({ text: 'Edited', files: [] }),
  status: 'sent',
  isContextEdge: 0,
  metadata: '{}',
  createdAt: 100,
  updatedAt: 100,
  ...overrides
})

function createHarness(
  options: {
    kind?: 'deepchat' | 'acp'
    providerId?: string
    sessions?: SessionRecord[]
    hasMessages?: boolean
  } = {}
) {
  const records = new Map(
    (options.sessions ?? [createSession()]).map((session) => [session.id, session])
  )
  const pendingRecord = createPending()
  const pending = {
    steerActiveTurn: vi.fn().mockResolvedValue({ requestId: null, messageId: null }),
    list: vi.fn().mockResolvedValue([pendingRecord]),
    queue: vi.fn().mockResolvedValue(pendingRecord),
    update: vi.fn().mockResolvedValue(pendingRecord),
    move: vi.fn().mockResolvedValue([pendingRecord]),
    steer: vi.fn().mockResolvedValue({ ...pendingRecord, mode: 'steer', state: 'claimed' }),
    resolveBlocked: vi.fn().mockResolvedValue(pendingRecord),
    delete: vi.fn().mockResolvedValue(undefined)
  }
  const toolInteractions = {
    respond: vi.fn().mockResolvedValue({ resumed: true }),
    dismiss: vi.fn().mockResolvedValue(true)
  }
  const send = vi.fn().mockResolvedValue({ requestId: 'request-1', messageId: 'message-1' })
  const cancel = vi.fn().mockResolvedValue(undefined)
  const snapshot = vi.fn().mockResolvedValue({
    status: 'idle',
    providerId: options.providerId ?? (options.kind === 'acp' ? 'acp' : 'openai'),
    modelId: 'model-1',
    permissionMode: 'full_access'
  })
  const compaction = {
    getSnapshot: vi.fn().mockResolvedValue({
      state: {
        status: 'compacted',
        cursorOrderSeq: 3,
        summaryUpdatedAt: null,
        boundaryReason: 'summary_unavailable'
      },
      emitSeq: 4,
      latestAnchorEntryId: 12
    }),
    compact: vi.fn().mockResolvedValue({
      compacted: true,
      state: { status: 'idle', cursorOrderSeq: 4, summaryUpdatedAt: 200 }
    })
  }
  const getContextOccupancy = vi.fn().mockResolvedValue({
    freshness: 'current',
    source: 'provider',
    occupiedTokens: 750,
    contextWindowTokens: 1_000,
    requestSeq: 2,
    manifestEntryId: 10,
    providerAttemptEntryId: 11,
    measuredAt: 100
  })
  const isPendingQueueResumeAvailable = vi.fn().mockResolvedValue(true)
  const resumePendingQueue = vi.fn().mockResolvedValue(true)
  const retryPendingQueueInput = vi.fn().mockResolvedValue({ accepted: true, started: false })
  const isBusy = vi.fn().mockResolvedValue(false)
  const prepare = vi.fn().mockResolvedValue(undefined)
  const runtimeSession =
    options.kind === 'acp'
      ? ({
          kind: 'acp',
          pending,
          toolInteractions,
          send,
          cancel,
          snapshot,
          isBusy,
          prepare
        } as const)
      : ({
          kind: 'deepchat',
          pending,
          toolInteractions,
          send,
          cancel,
          snapshot,
          compaction,
          getContextOccupancy,
          isPendingQueueResumeAvailable,
          resumePendingQueue,
          retryPendingQueueInput
        } as const)
  const resolveSession = vi.fn(() => runtimeSession)
  const sessions = {
    get: vi.fn((sessionId: string) => records.get(sessionId) ?? null),
    update: vi.fn((sessionId: string, fields: Partial<SessionRecord>) => {
      const session = records.get(sessionId)
      if (session) records.set(sessionId, { ...session, ...fields })
    })
  }
  const transcript = {
    hasMessages: vi.fn().mockResolvedValue(options.hasMessages ?? false),
    clearMessages: vi.fn().mockResolvedValue(undefined),
    prepareRetryMessage: vi.fn().mockResolvedValue({
      content: { text: 'Retry', files: [] },
      projectDir: '/retry',
      sourceOrderSeq: 3,
      retryFromOrderSeq: 4,
      sourceMessageId: 'user-1'
    }),
    commitRetryMessage: vi.fn(),
    deleteMessage: vi.fn().mockResolvedValue(undefined),
    editUserMessage: vi.fn().mockResolvedValue(createMessage())
  }
  const workdir = {
    runWithSessionOperationGate: vi.fn(
      async <T>(_sessionId: string, operation: () => Promise<T>) => await operation()
    ),
    assertAcpSessionHasWorkdir: vi.fn(),
    syncAcpSessionWorkdir: vi.fn().mockResolvedValue(undefined),
    prepareDirectAcpSession: vi.fn().mockResolvedValue(undefined),
    clearCompatibilityAcpSession: vi.fn().mockResolvedValue(undefined)
  }
  const projection = {
    notify: vi.fn(),
    scheduleTitleGeneration: vi.fn()
  }
  const dependencies: SessionTurnDependencies = {
    sessions,
    runtime: { resolveSession },
    transcript,
    workdir,
    projection
  }

  return {
    coordinator: new SessionTurn(dependencies),
    records,
    sessions,
    resolveSession,
    pending,
    toolInteractions,
    send,
    cancel,
    snapshot,
    compaction,
    getContextOccupancy,
    isPendingQueueResumeAvailable,
    resumePendingQueue,
    retryPendingQueueInput,
    isBusy,
    prepare,
    transcript,
    workdir,
    projection
  }
}

describe('SessionTurn', () => {
  it('projects Queue resume availability only for DeepChat sessions', async () => {
    const deepchat = createHarness()
    const acp = createHarness({ kind: 'acp' })

    await expect(deepchat.coordinator.isPendingQueueResumeAvailable('s1')).resolves.toBe(true)
    await expect(acp.coordinator.isPendingQueueResumeAvailable('s1')).resolves.toBe(false)
    await expect(deepchat.coordinator.isPendingQueueResumeAvailable('missing')).resolves.toBe(false)

    expect(deepchat.isPendingQueueResumeAvailable).toHaveBeenCalledOnce()
  })

  it('rejects Queue item retry for ACP sessions', async () => {
    const harness = createHarness({ kind: 'acp' })

    await expect(harness.coordinator.retryPendingQueueInput('s1', 'pending-1')).rejects.toThrow(
      'Pending queue retry is only available for DeepChat sessions.'
    )
    expect(harness.retryPendingQueueInput).not.toHaveBeenCalled()
  })

  it.each([
    ['send', (coordinator: SessionTurn) => coordinator.sendMessage('s1', 'Send')],
    ['steer', (coordinator: SessionTurn) => coordinator.steerActiveTurn('s1', 'Steer')],
    ['queue', (coordinator: SessionTurn) => coordinator.queuePendingInput('s1', 'Queue')],
    ['retry', (coordinator: SessionTurn) => coordinator.retryMessage('s1', 'message-1')]
  ])('keeps %s session resolution inside the operation gate', async (_name, runOperation) => {
    const harness = createHarness()
    let releaseGate!: () => void
    let markGateStarted!: () => void
    const gate = new Promise<void>((resolve) => {
      releaseGate = resolve
    })
    const gateStarted = new Promise<void>((resolve) => {
      markGateStarted = resolve
    })
    harness.workdir.runWithSessionOperationGate.mockImplementation(
      async <T>(_sessionId: string, operation: () => Promise<T>) => {
        markGateStarted()
        await gate
        return await operation()
      }
    )

    const pendingOperation = runOperation(harness.coordinator)
    await gateStarted
    expect(harness.sessions.get).not.toHaveBeenCalled()
    expect(harness.resolveSession).not.toHaveBeenCalled()

    releaseGate()
    await pendingOperation
    expect(harness.resolveSession).toHaveBeenCalledOnce()
    if (_name === 'retry') {
      expect(harness.transcript.prepareRetryMessage).toHaveBeenCalledWith('s1', 'message-1')
    }
  })

  it('preserves omitted queue grants but honors explicit removal through normalization', async () => {
    const harness = createHarness()
    const reference = {
      type: 'session' as const,
      offset: 1,
      sessionId: 'source',
      tapeIncarnationId: 'inc-source',
      title: 'Original title',
      projectDir: null
    }
    let record = createPending({
      payload: {
        text: 'Original',
        files: [],
        inlineItems: [reference, { type: 'skill', offset: 3, skillName: 'review' }]
      }
    })
    const updateQueueInput = vi.fn((_id: string, payload: SendMessageInput) => {
      record = { ...record, payload }
      return record
    })
    const pendingInputs = new SessionPendingInputs(
      {
        listPendingInputs: () => [record],
        getInput: () => record,
        updateQueueInput
      } as any,
      {} as any,
      { publishPendingInputsChanged: vi.fn(), publishMessagesChanged: vi.fn() }
    )
    harness.pending.update.mockImplementation(async (itemId, input) =>
      pendingInputs.updateQueuedInput('s1', itemId, input)
    )

    await harness.coordinator.updateQueuedInput('s1', 'pending-1', '甲🙂')
    expect(record.payload.inlineItems).toEqual([{ ...reference, offset: 3 }])
    await harness.coordinator.updateQueuedInput('s1', 'pending-1', { text: 'Next', files: [] })
    expect(record.payload.inlineItems).toEqual([{ ...reference, offset: 4 }])

    await harness.coordinator.updateQueuedInput('s1', 'pending-1', {
      text: 'Next',
      files: [],
      inlineItems: [{ ...reference, offset: 2, title: 'Untrusted title' }]
    })
    expect(record.payload.inlineItems).toEqual([{ ...reference, offset: 2 }])
    await harness.coordinator.updateQueuedInput('s1', 'pending-1', {
      text: 'Next',
      files: [],
      inlineItems: []
    })
    expect(record.payload.inlineItems).toEqual([])

    updateQueueInput.mockClear()
    await expect(
      harness.coordinator.updateQueuedInput('s1', 'pending-1', {
        text: 'Next',
        files: [],
        inlineItems: [reference]
      })
    ).rejects.toThrow('not originally granted')
    expect(updateQueueInput).not.toHaveBeenCalled()
  })

  it('owns pending mutations and preserves missing-session behavior', async () => {
    const harness = createHarness()

    await expect(harness.coordinator.listPendingInputs('s1')).resolves.toHaveLength(1)
    await harness.coordinator.updateQueuedInput('s1', 'pending-1', 'Updated')
    await harness.coordinator.moveQueuedInput('s1', 'pending-1', 2)
    await harness.coordinator.convertPendingInputToSteer('s1', 'pending-1')
    await harness.coordinator.steerPendingInput('s1', 'pending-1')
    await harness.coordinator.deletePendingInput('s1', 'pending-1')

    expect(harness.pending.update).toHaveBeenCalledWith('pending-1', {
      text: 'Updated',
      files: []
    })
    expect(harness.pending.move).toHaveBeenCalledWith('pending-1', 2)
    expect(harness.pending.steer).toHaveBeenCalledTimes(2)
    expect(harness.pending.steer).toHaveBeenNthCalledWith(1, 'pending-1')
    expect(harness.pending.steer).toHaveBeenNthCalledWith(2, 'pending-1')
    expect(harness.pending.delete).toHaveBeenCalledWith('pending-1')

    harness.resolveSession.mockClear()
    await expect(harness.coordinator.listPendingInputs('missing')).resolves.toEqual([])
    await expect(harness.coordinator.cancelGeneration('missing')).resolves.toBeUndefined()
    const missingMutations = [
      () => harness.coordinator.sendMessage('missing', 'Send'),
      () => harness.coordinator.steerActiveTurn('missing', 'Steer'),
      () => harness.coordinator.queuePendingInput('missing', 'Queue'),
      () => harness.coordinator.updateQueuedInput('missing', 'pending-1', 'Updated'),
      () => harness.coordinator.moveQueuedInput('missing', 'pending-1', 1),
      () => harness.coordinator.convertPendingInputToSteer('missing', 'pending-1'),
      () => harness.coordinator.steerPendingInput('missing', 'pending-1'),
      () => harness.coordinator.deletePendingInput('missing', 'pending-1'),
      () => harness.coordinator.retryMessage('missing', 'message-1'),
      () => harness.coordinator.deleteMessage('missing', 'message-1'),
      () => harness.coordinator.editUserMessage('missing', 'message-1', 'Edited'),
      () => harness.coordinator.getSessionCompactionSnapshot('missing'),
      () => harness.coordinator.compactSession('missing'),
      () => harness.coordinator.clearSessionMessages('missing'),
      () =>
        harness.coordinator.respondToolInteraction('missing', 'message-1', 'tool-1', {
          kind: 'permission',
          granted: true
        })
    ]
    for (const mutate of missingMutations) {
      await expect(mutate()).rejects.toThrow('Session not found: missing')
    }
    expect(harness.resolveSession).not.toHaveBeenCalled()
  })

  it.each(['deepchat', 'acp'] as const)(
    'accepts reference-only initial input only for the native runtime (%s)',
    async (kind) => {
      const harness = createHarness({ kind })
      const content: SendMessageInput = {
        text: '',
        files: [],
        inlineItems: [
          {
            type: 'session',
            offset: 0,
            sessionId: 'source',
            title: 'Source',
            projectDir: '/another-workspace',
            tapeIncarnationId: 'incarnation'
          }
        ]
      }
      const result = harness.coordinator.startInitialTurn({
        sessionId: 's1',
        content,
        projectDir: '/repo',
        initialTitle: 'Reference',
        fallbackProviderId: 'openai',
        fallbackModelId: 'model-1'
      })
      if (kind === 'acp') {
        await expect(result).rejects.toThrow('unavailable for ACP sessions')
        expect(harness.send).not.toHaveBeenCalled()
      } else {
        await expect(result).resolves.toMatchObject({ messageId: 'message-1' })
        expect(harness.send).toHaveBeenCalledWith(expect.objectContaining({ content }))
      }
    }
  )

  it.each(['resolve', 'send'] as const)(
    'reports a failed DeepChat initial text submission (%s)',
    async (stage) => {
      const harness = createHarness()
      const error = new Error('initial submission failed')
      if (stage === 'resolve') {
        harness.resolveSession.mockImplementationOnce(() => {
          throw error
        })
      } else {
        harness.send.mockRejectedValueOnce(error)
      }

      await expect(
        harness.coordinator.startInitialTurn({
          sessionId: 's1',
          content: { text: 'Initial', files: [] },
          projectDir: '/repo',
          initialTitle: 'Initial',
          fallbackProviderId: 'openai',
          fallbackModelId: 'model-1'
        })
      ).rejects.toBe(error)

      expect(harness.projection.scheduleTitleGeneration).not.toHaveBeenCalled()
    }
  )

  it('rejects sendMessage with SessionBusyError when rejectIfBusy sees generating, pending, or busy ACP state', async () => {
    const generating = createHarness()
    generating.pending.list.mockResolvedValue([])
    generating.snapshot.mockResolvedValueOnce({
      status: 'generating',
      providerId: 'openai',
      modelId: 'model-1',
      permissionMode: 'full_access'
    })
    await expect(
      generating.coordinator.sendMessage('s1', 'Cron prompt', { rejectIfBusy: true })
    ).rejects.toMatchObject({ name: 'SessionBusyError' })
    expect(generating.send).not.toHaveBeenCalled()

    const pendingHarness = createHarness()
    await expect(
      pendingHarness.coordinator.sendMessage('s1', 'Cron prompt', { rejectIfBusy: true })
    ).rejects.toMatchObject({ name: 'SessionBusyError' })
    expect(pendingHarness.send).not.toHaveBeenCalled()

    const acpBusy = createHarness({ kind: 'acp' })
    acpBusy.pending.list.mockResolvedValue([])
    acpBusy.isBusy.mockResolvedValueOnce(true)
    await expect(
      acpBusy.coordinator.sendMessage('s1', 'Cron prompt', { rejectIfBusy: true })
    ).rejects.toMatchObject({ name: 'SessionBusyError' })
    expect(acpBusy.send).not.toHaveBeenCalled()
  })
})
