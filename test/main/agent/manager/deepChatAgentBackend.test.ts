import { describe, expect, it, vi } from 'vitest'
import type { DeepChatAgentBackendPort } from '@/agent/manager/deepChatAgentBackend'
import { toAppSessionId } from '@/agent/shared/agentSessionIds'
import { createDeepChatAgentBackendFixture } from './deepChatAgentBackendFixture'

const createPort = (): Omit<
  DeepChatAgentBackendPort,
  'openSessionInstance' | 'getHydratedSessionListState'
> => {
  const port: Omit<
    DeepChatAgentBackendPort,
    'openSessionInstance' | 'getHydratedSessionListState'
  > = {
    initSession: vi.fn().mockResolvedValue(undefined),
    processMessage: vi.fn().mockResolvedValue({ requestId: 'request', messageId: 'message' }),
    queuePendingInput: vi.fn().mockResolvedValue({}),
    cancelGeneration: vi.fn().mockResolvedValue(undefined),
    destroySession: vi.fn().mockResolvedValue(undefined),
    getSessionState: vi
      .fn()
      .mockResolvedValue({ status: 'idle', providerId: 'openai', modelId: 'model' }),
    getSessionListState: vi
      .fn()
      .mockResolvedValue({ status: 'generating', providerId: 'openai', modelId: 'model' }),
    waitForFirstTurnReady: vi.fn().mockResolvedValue(true),
    listPendingInputs: vi.fn().mockResolvedValue([]),
    isPendingQueueResumeAvailable: vi.fn().mockResolvedValue(false),
    resumePendingQueue: vi.fn().mockResolvedValue(false),
    retryPendingQueueInput: vi.fn().mockResolvedValue({ accepted: true, started: false }),
    steerActiveTurn: vi.fn().mockResolvedValue({ requestId: null, messageId: null }),
    updateQueuedInput: vi.fn().mockResolvedValue({}),
    moveQueuedInput: vi.fn().mockResolvedValue([]),
    steerPendingInput: vi.fn().mockResolvedValue({}),
    resolveBlockedPendingInput: vi.fn().mockResolvedValue({}),
    deletePendingInput: vi.fn().mockResolvedValue(undefined),
    getPermissionMode: vi.fn().mockResolvedValue('full_access'),
    setPermissionMode: vi.fn().mockResolvedValue(undefined),
    getGenerationSettings: vi.fn().mockResolvedValue(null),
    updateGenerationSettings: vi.fn().mockResolvedValue({}),
    setSessionProjectDir: vi.fn().mockResolvedValue(undefined),
    respondToolInteraction: vi.fn().mockResolvedValue({ resumed: false }),
    setSessionAgentContext: vi.fn().mockResolvedValue(undefined),
    setSessionModel: vi.fn().mockResolvedValue(undefined),
    getSessionCompactionSnapshot: vi.fn().mockResolvedValue({}),
    compactSession: vi.fn().mockResolvedValue({ compacted: false, state: {} }),
    getActiveGeneration: vi.fn().mockReturnValue({ eventId: 'message', runId: 'run' }),
    cancelGenerationByEventId: vi.fn().mockResolvedValue(true),
    cleanupSession: vi.fn().mockResolvedValue(undefined),
    send: vi.fn(async (sessionId, input) => {
      if (input.queue) {
        await port.queuePendingInput(sessionId, input.content, input.queue)
        return { requestId: null, messageId: null }
      }
      return await port.processMessage(sessionId, input.content, input.context)
    })
  }
  return port
}

describe('DeepChatAgentBackend', () => {
  it('uses lightweight snapshots and delegates cancel and close exactly once', async () => {
    const port = createPort()
    const backend = createDeepChatAgentBackendFixture(port)
    const sessionId = toAppSessionId('session')

    await expect(backend.snapshotIfHydrated(sessionId)).resolves.toBeNull()
    const handle = backend.open(sessionId)

    expect((await handle.snapshot({ lightweight: true }))?.status).toBe('generating')
    await expect(backend.snapshotIfHydrated(sessionId)).resolves.toMatchObject({
      status: 'generating'
    })
    expect((await handle.snapshot())?.status).toBe('idle')
    await handle.cancel()
    await handle.close()

    expect(handle.kind).toBe('deepchat')
    expect(port.getSessionListState).toHaveBeenCalledWith('session')
    expect(port.getSessionState).toHaveBeenCalledWith('session')
    expect(port.cancelGeneration).toHaveBeenCalledTimes(1)
    expect(port.destroySession).toHaveBeenCalledTimes(1)
  })
})
