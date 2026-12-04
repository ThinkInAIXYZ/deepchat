import { describe, expect, it, vi } from 'vitest'
import { createDirectAcpAgentBackend } from '@/agent/manager/directAcpAgentBackend'
import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import type { AcpAgentDescriptor } from '@/agent/shared/agentDescriptors'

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

const sessionId = toAppSessionId('session')

function createHarness() {
  const instance = {
    snapshot: vi.fn().mockResolvedValue({ status: 'idle' }),
    waitForFirstTurnReady: vi.fn().mockResolvedValue(true),
    getWorkdir: vi.fn().mockReturnValue('/workspace'),
    getModes: vi.fn().mockReturnValue({ current: 'code', available: [] }),
    setMode: vi.fn().mockResolvedValue(undefined),
    getConfigOptions: vi.fn().mockReturnValue(null),
    setConfigOption: vi.fn().mockResolvedValue(null),
    getCommands: vi.fn().mockReturnValue([]),
    resolvePermissionRequest: vi.fn().mockReturnValue(true),
    getActiveGeneration: vi.fn().mockReturnValue({ eventId: 'message', runId: 'request' }),
    cancelGenerationByEventId: vi.fn().mockResolvedValue(true)
  }
  const runtime = {
    getOrHydrate: vi.fn().mockResolvedValue(instance),
    getHydrated: vi.fn().mockReturnValue(instance),
    send: vi.fn().mockResolvedValue({ requestId: 'request', messageId: 'message' }),
    prepare: vi.fn().mockResolvedValue(instance),
    cancel: vi.fn().mockResolvedValue(undefined),
    close: vi.fn().mockResolvedValue(undefined),
    cleanupSession: vi.fn().mockResolvedValue(undefined),
    listPendingInputs: vi.fn().mockReturnValue([]),
    resumePendingInputs: vi.fn().mockResolvedValue(true),
    queuePendingInput: vi.fn().mockResolvedValue({ id: 'pending' }),
    steer: vi.fn().mockResolvedValue({ id: 'steer' }),
    updateQueuedInput: vi.fn().mockReturnValue({ id: 'pending' }),
    moveQueuedInput: vi.fn().mockReturnValue([]),
    steerPendingInput: vi.fn().mockResolvedValue({ id: 'pending' }),
    deletePendingInput: vi.fn()
  }
  const sessionState = {
    initSession: vi.fn().mockResolvedValue(undefined),
    destroySession: vi.fn().mockResolvedValue(undefined),
    getSessionState: vi.fn().mockResolvedValue({ status: 'idle' }),
    getSessionListState: vi.fn().mockResolvedValue({
      status: 'idle',
      providerId: 'openai',
      modelId: 'stale-model',
      permissionMode: 'full_access'
    }),
    getPermissionMode: vi.fn().mockResolvedValue('full_access'),
    setPermissionMode: vi.fn().mockResolvedValue(undefined),
    getGenerationSettings: vi.fn().mockResolvedValue(null),
    updateGenerationSettings: vi.fn().mockResolvedValue({}),
    setSessionProjectDir: vi.fn().mockResolvedValue(undefined)
  }
  const transcript = {
    hasMessages: vi.fn().mockResolvedValue(true),
    getMessage: vi.fn().mockResolvedValue({
      id: 'assistant',
      sessionId,
      role: 'assistant',
      content: JSON.stringify([
        {
          type: 'action',
          action_type: 'tool_call_permission',
          status: 'pending',
          tool_call: { id: 'tool-call' },
          extra: { permissionRequestId: 'permission-request' }
        }
      ])
    }),
    updateMessageContent: vi.fn().mockReturnValue(true)
  }
  const tape = {
    linkSubagentTape: vi.fn().mockImplementation(async (input) => ({
      linkEntry: { sessionId: input.parentSessionId, entryId: 1 },
      childSessionId: input.childSessionId,
      childHeadEntryId: 2,
      childEntryCount: 2,
      outcome: input.outcome
    }))
  }
  const deleteDurableSession = vi.fn().mockResolvedValue(undefined)
  const resolveInput = vi.fn().mockResolvedValue({
    sessionId,
    descriptor,
    agent: {
      id: descriptor.id,
      name: descriptor.name,
      command: 'agent',
      source: descriptor.source
    },
    scope: 'regular',
    workdir: '/workspace'
  })
  const backend = createDirectAcpAgentBackend({
    runtime: runtime as never,
    sessionState: sessionState as never,
    transcript: transcript as never,
    tape,
    deleteDurableSession,
    resolveInput
  })
  return {
    backend,
    instance,
    runtime,
    sessionState,
    transcript,
    tape,
    deleteDurableSession,
    resolveInput
  }
}

describe('direct ACP agent backend', () => {
  it('reads lightweight state without hydrating the ACP runtime', async () => {
    const harness = createHarness()
    const handle = harness.backend.open(sessionId, descriptor)

    harness.runtime.getHydrated.mockReturnValueOnce(undefined)
    await expect(harness.backend.snapshotIfHydrated(sessionId, descriptor)).resolves.toBeNull()
    await expect(harness.backend.snapshotIfHydrated(sessionId, descriptor)).resolves.toEqual({
      status: 'idle',
      providerId: 'acp',
      modelId: descriptor.id,
      permissionMode: 'full_access'
    })

    await expect(handle.snapshot({ lightweight: true })).resolves.toEqual({
      status: 'idle',
      providerId: 'acp',
      modelId: descriptor.id,
      permissionMode: 'full_access'
    })
    expect(harness.sessionState.getSessionListState).toHaveBeenCalledWith(sessionId)
    expect(harness.resolveInput).not.toHaveBeenCalled()
    expect(harness.runtime.getOrHydrate).not.toHaveBeenCalled()
  })

  it('routes permission responses by persisted ACP request id', async () => {
    const harness = createHarness()
    const handle = harness.backend.open(sessionId, descriptor)

    await expect(
      handle.toolInteractions.respond('assistant', 'tool-call', {
        kind: 'permission',
        granted: true
      })
    ).resolves.toEqual({ resumed: false, handledInline: true })
    expect(harness.instance.resolvePermissionRequest).toHaveBeenCalledWith(
      'permission-request',
      true
    )
  })

  it('rejects non-permission interactions before reading the transcript', async () => {
    const harness = createHarness()
    const handle = harness.backend.open(sessionId, descriptor)

    await expect(
      handle.toolInteractions.respond('assistant', 'tool-call', { kind: 'question_other' })
    ).rejects.toThrow('Direct ACP sessions only accept permission interactions.')

    expect(harness.transcript.getMessage).not.toHaveBeenCalled()
    expect(harness.instance.resolvePermissionRequest).not.toHaveBeenCalled()
  })

  it.each([
    ['a missing message', null],
    [
      'a message from another session',
      { id: 'assistant', sessionId: toAppSessionId('other'), role: 'assistant', content: '[]' }
    ],
    ['a non-assistant message', { id: 'user', sessionId, role: 'user', content: '[]' }]
  ])('rejects %s before resolving an ACP permission request', async (_caseName, message) => {
    const harness = createHarness()
    harness.transcript.getMessage.mockResolvedValueOnce(message)
    const handle = harness.backend.open(sessionId, descriptor)

    await expect(
      handle.toolInteractions.respond('assistant', 'tool-call', {
        kind: 'permission',
        granted: true
      })
    ).rejects.toThrow('Assistant message not found: assistant')

    expect(harness.instance.resolvePermissionRequest).not.toHaveBeenCalled()
  })

  it('requires a matching persisted tool-call permission request', async () => {
    const harness = createHarness()
    harness.transcript.getMessage.mockResolvedValueOnce({
      id: 'assistant',
      sessionId,
      role: 'assistant',
      content: JSON.stringify([
        {
          type: 'action',
          action_type: 'tool_call_permission',
          tool_call: { id: 'different-tool' },
          extra: { permissionRequestId: 'permission-request' }
        }
      ])
    })
    const handle = harness.backend.open(sessionId, descriptor)

    await expect(
      handle.toolInteractions.respond('assistant', 'tool-call', {
        kind: 'permission',
        granted: false
      })
    ).rejects.toThrow('ACP permission request not found for tool call: tool-call')

    expect(harness.instance.resolvePermissionRequest).not.toHaveBeenCalled()
  })

  it.each([true, false])(
    'repairs an orphan only after its turn ends (active=%s)',
    async (active) => {
      const harness = createHarness()
      harness.instance.getActiveGeneration.mockReturnValue(
        active ? { eventId: 'assistant', runId: 'run' } : null
      )
      harness.instance.resolvePermissionRequest.mockReturnValueOnce(false)
      const handle = harness.backend.open(sessionId, descriptor)

      await expect(
        handle.toolInteractions.respond('assistant', 'tool-call', {
          kind: 'permission',
          granted: true
        })
      ).rejects.toThrow('Unknown ACP permission request: permission-request')

      expect(harness.instance.resolvePermissionRequest).toHaveBeenCalledWith(
        'permission-request',
        true
      )
      expect(harness.instance.resolvePermissionRequest).toHaveBeenCalledTimes(1)
      if (active) expect(harness.transcript.updateMessageContent).not.toHaveBeenCalled()
      else {
        const { content } = await harness.transcript.getMessage()
        const [pending] = JSON.parse(content)
        expect(harness.transcript.updateMessageContent).toHaveBeenCalledWith(
          'assistant',
          JSON.stringify([
            { ...pending, status: 'error', extra: { ...pending.extra, needsUserAction: false } }
          ]),
          content
        )
      }
    }
  )

  it('acknowledges a repeated grant without changing the settled decision', async () => {
    const harness = createHarness()
    const message = await harness.transcript.getMessage()
    const [permission] = JSON.parse(message.content)
    harness.transcript.getMessage.mockResolvedValue({
      ...message,
      status: 'sent',
      content: JSON.stringify([{ ...permission, status: 'granted' }])
    })
    const { toolInteractions } = harness.backend.open(sessionId, descriptor)

    await expect(
      toolInteractions.respond('assistant', 'tool-call', {
        kind: 'permission',
        granted: true
      })
    ).resolves.toEqual({ resumed: false, handledInline: true })
    await expect(
      toolInteractions.respond('assistant', 'tool-call', {
        kind: 'permission',
        granted: false
      })
    ).rejects.toThrow('Unknown ACP permission request')
    await expect(toolInteractions.dismiss('assistant', 'tool-call')).resolves.toBe(false)
    expect(harness.instance.resolvePermissionRequest).not.toHaveBeenCalled()
    expect(harness.transcript.updateMessageContent).not.toHaveBeenCalled()
  })

  it('routes another approval on the same tool call to its own request', async () => {
    const harness = createHarness()
    const message = await harness.transcript.getMessage()
    const [first] = JSON.parse(message.content)
    harness.transcript.getMessage.mockResolvedValue({
      ...message,
      content: JSON.stringify([
        { ...first, status: 'granted' },
        { ...first, extra: { permissionRequestId: 'second' } }
      ])
    })
    const { toolInteractions } = harness.backend.open(sessionId, descriptor)
    const allow = { kind: 'permission', granted: true } as const

    await expect(toolInteractions.respond('assistant', 'tool-call', allow)).rejects.toThrow(
      'ACP permission request not found'
    )
    await expect(toolInteractions.dismiss('assistant', 'tool-call')).resolves.toBe(false)
    await toolInteractions.respond('assistant', 'tool-call', {
      ...allow,
      permissionRequestId: 'permission-request'
    })
    expect(harness.instance.resolvePermissionRequest).not.toHaveBeenCalled()
    await toolInteractions.respond('assistant', 'tool-call', {
      ...allow,
      permissionRequestId: 'second'
    })
    expect(harness.instance.resolvePermissionRequest).toHaveBeenCalledExactlyOnceWith(
      'second',
      true
    )
  })

  it('exposes direct transfer, pending, subagent, generation, and close facets', async () => {
    const harness = createHarness()
    const handle = harness.backend.open(sessionId, descriptor)
    const pendingBeforeResume = { id: 'steer', mode: 'steer', state: 'pending' }
    const pendingAfterResume = { ...pendingBeforeResume, state: 'claimed' }
    harness.runtime.listPendingInputs
      .mockReturnValueOnce([pendingBeforeResume])
      .mockReturnValueOnce([pendingAfterResume])
    const childId = toAppSessionId('child')
    const linkInput = {
      parentSessionId: sessionId,
      childSessionId: childId,
      runId: 'run',
      taskId: 'task',
      slotId: 'reviewer',
      taskTitle: 'Review',
      outcome: 'completed' as const,
      resultSummary: 'Done'
    }

    await expect(harness.backend.transferSource.hasMessages(sessionId)).resolves.toBe(true)
    await expect(handle.pending.list()).resolves.toEqual([pendingAfterResume])
    await expect(harness.backend.subagent.linkTape(linkInput)).resolves.toMatchObject({
      linkEntry: { sessionId, entryId: 1 },
      childSessionId: childId,
      childHeadEntryId: 2,
      outcome: 'completed'
    })
    expect(harness.backend.generationControl.getActiveGeneration(sessionId)).toEqual({
      eventId: 'message',
      runId: 'request'
    })
    await expect(
      harness.backend.generationControl.cancelGenerationByEventId(sessionId, 'message')
    ).resolves.toBe(true)
    await handle.close()

    expect(harness.tape.linkSubagentTape).toHaveBeenCalledWith(linkInput)
    expect(harness.runtime.resumePendingInputs).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId, descriptor })
    )
    expect(harness.runtime.cleanupSession).toHaveBeenCalledWith(sessionId)
    expect(harness.deleteDurableSession).toHaveBeenCalledWith(sessionId)
    expect(harness.sessionState.destroySession).toHaveBeenCalledWith(sessionId)
  })
})
