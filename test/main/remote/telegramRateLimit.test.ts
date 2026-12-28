import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { RemoteService } from '@/remote'
import type { RemoteServiceDeps } from '@/remote/ports'

const SETTINGS = {
  botToken: 'token',
  remoteEnabled: true,
  defaultAgentId: 'deepchat',
  defaultWorkdir: ''
}

const createService = (): RemoteService => {
  const store = new Map<string, unknown>([
    [
      'remoteControl',
      {
        telegram: {
          botToken: 'token',
          enabled: true,
          allowlist: [1, 2],
          streamMode: 'draft',
          defaultAgentId: 'deepchat',
          defaultWorkdir: '',
          pollOffset: 0,
          pairing: { code: null, expiresAt: null },
          bindings: {
            'telegram:100:0': { sessionId: 'session-1', updatedAt: 1 },
            'telegram:200:0': { sessionId: 'session-2', updatedAt: 1 }
          }
        }
      }
    ]
  ])
  return new RemoteService({
    settings: {
      get: (key: string) => store.get(key),
      set: (key: string, value: unknown) => void store.set(key, value)
    },
    catalog: {
      getAgentType: async () => 'deepchat',
      listAgents: async () => [
        { agentId: 'deepchat', agentName: 'DeepChat', agentType: 'deepchat' }
      ],
      listModelProviders: async () => []
    }
  } as unknown as RemoteServiceDeps)
}

const deliverReport = (service: RemoteService, chatId: number, name: string) =>
  service.deliverCronJobResult({
    job: { id: 'job-1', name },
    run: { id: 'run-1', status: 'completed', error: null, outputPreview: 'Done.', scheduledAt: 0 },
    target: {
      type: 'remote',
      remoteId: 'telegram',
      channelId: `telegram:${chatId}:0`,
      mode: 'summary'
    }
  } as Parameters<RemoteService['deliverCronJobResult']>[0])

const message = (updateId: number, chatId: number, text: string) => ({
  update_id: updateId,
  message: {
    message_id: updateId,
    chat: { id: chatId, type: 'private' },
    from: { id: chatId / 100 },
    text
  }
})

const buttonPress = (updateId: number, chatId: number) => ({
  update_id: updateId,
  callback_query: {
    id: `press-${chatId}`,
    from: { id: chatId / 100 },
    data: 'old-button',
    message: { message_id: updateId, chat: { id: chatId, type: 'private' } }
  }
})

const ok = (result: unknown) => new Response(JSON.stringify({ ok: true, result }))

const rateLimited = (seconds: number) =>
  new Response(
    JSON.stringify({
      ok: false,
      error_code: 429,
      description: 'Too Many Requests',
      parameters: { retry_after: seconds }
    }),
    { status: 429 }
  )

describe('Telegram rate limits', () => {
  const answerMessage = vi.fn<(chatId: number) => Response>()
  const calls: Array<{
    method: string
    chatId?: number
    pressId?: string
    text?: string
    at: number
  }> = []
  const sent = () => calls.filter(({ method }) => method === 'sendMessage')
  let updates: unknown[] = []
  let service: RemoteService

  const start = async (): Promise<void> => {
    service = createService()
    await service.initialize()
    await vi.advanceTimersByTimeAsync(0)
  }

  beforeEach(() => {
    vi.useFakeTimers()
    calls.length = 0
    updates = []
    answerMessage.mockReset()
    answerMessage.mockImplementation(() => ok({ message_id: 1 }))
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      const method = url.split('/').at(-1) as string
      if (method === 'getMe') return ok({ id: 9, username: 'deepchat_bot' })
      if (method === 'getUpdates') {
        const batch = updates.splice(0)
        if (batch.length > 0) return ok(batch)
        return await new Promise<Response>((_, reject) => {
          init.signal?.addEventListener('abort', () => reject(new Error('aborted')))
        })
      }
      const body = JSON.parse(String(init.body))
      calls.push({
        method,
        chatId: body.chat_id,
        pressId: body.callback_query_id,
        text: body.text,
        at: Date.now()
      })
      return method === 'sendMessage' ? answerMessage(body.chat_id) : ok(true)
    })
  })

  afterEach(async () => {
    const destroyed = service.destroy()
    await vi.advanceTimersByTimeAsync(0)
    await destroyed
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  it('answers other chats while one chat waits', async () => {
    const startedAt = Date.now()
    updates = [
      message(1, 100, '/help'),
      message(2, 100, '/start'),
      message(3, 200, '/help'),
      buttonPress(4, 200)
    ]
    answerMessage.mockImplementationOnce(() => rateLimited(30))
    await start()
    await vi.advanceTimersByTimeAsync(500)

    expect(sent().map(({ chatId }) => chatId)).toEqual([100, 200])
    const presses = calls.filter(({ method }) => method === 'answerCallbackQuery')
    expect(presses.map(({ pressId }) => pressId)).toEqual(['press-200'])
    expect(presses.every(({ at }) => at - startedAt <= 500)).toBe(true)

    await vi.advanceTimersByTimeAsync(30_000)
    const firstChat = sent().filter(({ chatId }) => chatId === 100)
    expect(firstChat).toHaveLength(3)
    expect(firstChat[1].text).toBe(firstChat[0].text)
    expect(firstChat[2].text).not.toBe(firstChat[0].text)
  })

  it('sends nothing after Telegram is turned off while a report waits', async () => {
    await start()
    answerMessage.mockImplementation(() => rateLimited(5))

    const report = expect(deliverReport(service, 100, 'Report')).rejects.toMatchObject({
      code: 429
    })
    await vi.advanceTimersByTimeAsync(1_000)
    await service.saveTelegramSettings({ ...SETTINGS, remoteEnabled: false })
    await report
    await vi.advanceTimersByTimeAsync(60_000)

    expect(sent()).toHaveLength(1)
  })

  it('cancels a waiting report even when the runtime queue is busy', async () => {
    await start()
    answerMessage.mockImplementation(() => rateLimited(5))
    const report = deliverReport(service, 100, 'Report').catch(() => undefined)
    await vi.advanceTimersByTimeAsync(1_000)

    // Another channel is still connecting.
    let finishConnecting = (): void => {}
    const queue = service as unknown as {
      enqueueRuntimeOperation: (operation: () => Promise<void>) => Promise<void>
    }
    void queue.enqueueRuntimeOperation(
      () => new Promise<void>((resolve) => (finishConnecting = resolve))
    )
    const saved = service.saveTelegramSettings({ ...SETTINGS, remoteEnabled: false })
    await vi.advanceTimersByTimeAsync(60_000)
    await report
    expect(sent()).toHaveLength(1)

    finishConnecting()
    await saved
  })

  it('works again when Telegram is turned off and on during a wait', async () => {
    await start()
    answerMessage.mockImplementationOnce(() => rateLimited(5))
    const report = deliverReport(service, 100, 'Old report').catch(() => undefined)
    await vi.advanceTimersByTimeAsync(1_000)

    await Promise.all([
      service.saveTelegramSettings({ ...SETTINGS, remoteEnabled: false }),
      service.saveTelegramSettings(SETTINGS)
    ])
    await report
    calls.length = 0
    updates = []
    await deliverReport(service, 100, 'New report')
    await vi.advanceTimersByTimeAsync(60_000)

    expect(sent().map(({ text }) => text)).toEqual([
      'Scheduled task "New report" completed.\n\nDone.'
    ])
  })

  it('keeps the order in a chat without holding up other chats or settings', async () => {
    await start()
    answerMessage.mockImplementationOnce(() => rateLimited(30))

    const first = deliverReport(service, 100, 'First')
    await vi.advanceTimersByTimeAsync(1_000)
    const second = deliverReport(service, 100, 'Second')
    await deliverReport(service, 200, 'Other chat')
    await service.saveTelegramSettings(SETTINGS)
    await service.saveTelegramSettings({ ...SETTINGS, defaultWorkdir: '/tmp' })
    await vi.advanceTimersByTimeAsync(30_000)
    await Promise.all([first, second])

    expect(sent().map(({ text }) => text?.split('"')[1])).toEqual([
      'First',
      'Other chat',
      'First',
      'Second'
    ])
  })
})
