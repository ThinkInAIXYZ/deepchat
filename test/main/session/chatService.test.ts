import type { ChatMessageRecord, SessionWithState } from '@shared/types/agent-interface'
import { ChatService } from '@/session/chatService'

const createSession = (): SessionWithState => ({
  id: 'session-1',
  agentId: 'deepchat',
  title: 'Session',
  projectDir: null,
  isPinned: false,
  isDraft: false,
  sessionKind: 'regular',
  parentSessionId: null,
  subagentMeta: null,
  createdAt: 1,
  updatedAt: 1,
  status: 'idle',
  providerId: 'openai',
  modelId: 'model-1'
})

const createMessage = (): ChatMessageRecord => ({
  id: 'message-1',
  sessionId: 'session-1',
  orderSeq: 1,
  role: 'user',
  content: '{"text":"Hello"}',
  status: 'sent',
  isContextEdge: 0,
  metadata: '{}',
  createdAt: 1,
  updatedAt: 1
})

const createSteerMessage = (): ChatMessageRecord => ({
  ...createMessage(),
  status: 'pending',
  metadata: '{"inputReceipt":{"mode":"steer","readAt":null}}'
})

const createScheduler = () => ({
  sleep: vi.fn(),
  timeout: vi.fn(async <T>({ task }: { task: Promise<T> }) => await task),
  retry: vi.fn()
})

function createHarness() {
  const scheduler = createScheduler()
  const projection = {
    getSession: vi.fn().mockResolvedValue(createSession()),
    getMessage: vi.fn().mockResolvedValue(null)
  }
  const turn = {
    sendMessage: vi.fn().mockResolvedValue({ requestId: null, messageId: null }),
    steerActiveTurn: vi.fn().mockResolvedValue({
      requestId: null,
      messageId: null,
      userMessage: createSteerMessage()
    }),
    cancelGeneration: vi.fn().mockResolvedValue(undefined),
    respondToolInteraction: vi.fn().mockResolvedValue({ resumed: true })
  }
  const sessionPermissionPort = {
    clearSessionPermissions: vi.fn()
  }
  const service = new ChatService({
    projection,
    turn,
    sessionPermissionPort,
    scheduler
  })

  return {
    service,
    scheduler,
    projection,
    turn,
    sessionPermissionPort
  }
}

describe('ChatService', () => {
  it('releases accept controller after missing session preflight failures', async () => {
    const harness = createHarness()
    harness.projection.getSession.mockResolvedValueOnce(null).mockResolvedValue(createSession())
    harness.turn.sendMessage.mockResolvedValueOnce({
      requestId: 'request-1',
      messageId: 'message-1'
    })

    await expect(harness.service.sendMessage('session-1', 'missing session')).rejects.toThrow(
      'Session not found: session-1'
    )
    expect(harness.turn.sendMessage).not.toHaveBeenCalled()

    await expect(harness.service.sendMessage('session-1', 'retry')).resolves.toEqual({
      accepted: true,
      requestId: 'request-1',
      messageId: 'message-1'
    })
    expect(harness.turn.sendMessage).toHaveBeenCalledExactlyOnceWith('session-1', 'retry', {
      signal: expect.any(AbortSignal)
    })
  })

  it('still stops generation when permission cleanup throws synchronously', async () => {
    const harness = createHarness()
    harness.sessionPermissionPort.clearSessionPermissions.mockImplementationOnce(() => {
      throw new Error('permission cleanup failed')
    })

    await expect(harness.service.stopStream({ sessionId: 'session-1' })).resolves.toEqual({
      stopped: true
    })
    expect(harness.turn.cancelGeneration).toHaveBeenCalledWith('session-1')
  })

  it('aborts every concurrent in-flight send accept path on stop', async () => {
    const scheduler = {
      sleep: vi.fn(),
      timeout: vi.fn(async <T>({ task, signal }: { task: Promise<T>; signal?: AbortSignal }) => {
        if (!signal) {
          return await task
        }
        return await new Promise<T>((resolve, reject) => {
          if (signal.aborted) {
            const error = new Error('Aborted')
            error.name = 'AbortError'
            reject(error)
            return
          }
          const onAbort = () => {
            const error = new Error('Aborted')
            error.name = 'AbortError'
            reject(error)
          }
          signal.addEventListener('abort', onAbort, { once: true })
          void task.then(
            (value) => {
              signal.removeEventListener('abort', onAbort)
              resolve(value)
            },
            (error) => {
              signal.removeEventListener('abort', onAbort)
              reject(error)
            }
          )
        })
      }),
      retry: vi.fn()
    }
    const resolveSessions: Array<(value: SessionWithState) => void> = []
    const projection = {
      getSession: vi.fn().mockImplementation(
        async () =>
          await new Promise<SessionWithState>((resolve) => {
            resolveSessions.push(resolve)
          })
      ),
      getMessage: vi.fn().mockResolvedValue(null)
    }
    const turn = {
      sendMessage: vi.fn().mockResolvedValue({ requestId: null, messageId: null }),
      steerActiveTurn: vi.fn().mockResolvedValue({ requestId: null, messageId: null }),
      cancelGeneration: vi.fn().mockResolvedValue(undefined),
      respondToolInteraction: vi.fn().mockResolvedValue({})
    }
    const sessionPermissionPort = {
      clearSessionPermissions: vi.fn()
    }
    const service = new ChatService({
      projection,
      turn,
      sessionPermissionPort,
      scheduler
    })

    const firstPendingSend = service.sendMessage('session-1', 'hello')
    const secondPendingSend = service.sendMessage('session-1', 'again')
    await Promise.resolve()

    await expect(service.stopStream({ sessionId: 'session-1' })).resolves.toEqual({
      stopped: true
    })

    expect(resolveSessions).toHaveLength(2)
    for (const resolveSession of resolveSessions) {
      resolveSession(createSession())
    }

    await expect(firstPendingSend).rejects.toMatchObject({ name: 'AbortError' })
    await expect(secondPendingSend).rejects.toMatchObject({ name: 'AbortError' })
    expect(sessionPermissionPort.clearSessionPermissions).toHaveBeenCalledWith('session-1')
    expect(turn.cancelGeneration).toHaveBeenCalledWith('session-1')
  })
})
