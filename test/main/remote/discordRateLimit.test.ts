import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('@/remote/channels/discord/discordGatewaySession', () => ({
  DiscordGatewaySession: class MockDiscordGatewaySession {
    constructor(private readonly deps: { onApplicationId: (id: string) => void }) {}

    async start(): Promise<void> {
      this.deps.onApplicationId('app-1')
    }

    async stop(): Promise<void> {
      await new Promise((resolve) => setTimeout(resolve, 10))
    }
  }
}))

vi.mock('node:fs/promises', async (importOriginal) => ({
  ...(await importOriginal<typeof import('node:fs/promises')>()),
  readFile: vi.fn(async () => Buffer.from('image'))
}))

import { RemoteService } from '@/remote'
import type { RemoteServiceDeps } from '@/remote/ports'
import { DiscordClient } from '@/remote/channels/discord/discordClient'
import { DiscordRuntime } from '@/remote/channels/discord/discordRuntime'

const SETTINGS = {
  botToken: 'token',
  remoteEnabled: true,
  defaultAgentId: 'deepchat',
  defaultWorkdir: '',
  pairedChannelIds: ['200']
}

const createService = (): RemoteService => {
  const store = new Map<string, unknown>([
    [
      'remoteControl',
      {
        discord: {
          botToken: 'token',
          enabled: true,
          defaultAgentId: 'deepchat',
          defaultWorkdir: '',
          pairedChannelIds: ['200', '300'],
          bindings: {
            'discord:dm:200': { sessionId: 'session-1', updatedAt: 1 },
            'discord:dm:300': { sessionId: 'session-2', updatedAt: 1 }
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

const deliverReport = (service: RemoteService, chatId: string, name: string) =>
  service.deliverCronJobResult({
    job: { id: 'job-1', name },
    run: { id: 'run-1', status: 'completed', error: null, outputPreview: 'Done.', scheduledAt: 0 },
    target: {
      type: 'remote',
      remoteId: 'discord',
      channelId: `discord:dm:${chatId}`,
      mode: 'summary'
    }
  } as Parameters<RemoteService['deliverCronJobResult']>[0])

const rateLimited = (seconds: number) =>
  new Response(JSON.stringify({ message: 'You are being rate limited.', retry_after: seconds }), {
    status: 429
  })

describe('Discord rate limits', () => {
  const answer = vi.fn<(path: string) => Response>()
  const requests: Array<{ path: string; text: string }> = []

  beforeEach(() => {
    vi.useFakeTimers()
    requests.length = 0
    answer.mockReset()
    answer.mockImplementation(() => new Response(JSON.stringify({ id: '1' })))
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      const path = url.replace('https://discord.com/api/v10', '')
      const text = typeof init.body === 'string' ? JSON.parse(init.body).content : ''
      requests.push({ path, text })
      return answer(path)
    })
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  it('sends nothing after Discord is turned off while a report waits', async () => {
    const service = createService()
    await service.initialize()
    requests.length = 0
    answer.mockImplementation(() => rateLimited(5))

    const report = expect(deliverReport(service, '200', 'Report')).rejects.toMatchObject({
      status: 429
    })
    await vi.advanceTimersByTimeAsync(1_000)
    const saved = service.saveDiscordSettings({ ...SETTINGS, remoteEnabled: false })
    await report
    await vi.advanceTimersByTimeAsync(60_000)
    await saved

    expect(requests).toHaveLength(1)
  })

  it('cancels a waiting report even when the runtime queue is busy', async () => {
    const service = createService()
    await service.initialize()
    requests.length = 0
    answer.mockImplementation(() => rateLimited(5))
    const report = deliverReport(service, '200', 'Report').catch(() => undefined)
    await vi.advanceTimersByTimeAsync(1_000)

    // Another channel is still connecting.
    let finishConnecting = (): void => {}
    const queue = service as unknown as {
      enqueueRuntimeOperation: (operation: () => Promise<void>) => Promise<void>
    }
    void queue.enqueueRuntimeOperation(
      () => new Promise<void>((resolve) => (finishConnecting = resolve))
    )
    const saved = service.saveDiscordSettings({ ...SETTINGS, remoteEnabled: false })
    await vi.advanceTimersByTimeAsync(60_000)
    await report
    expect(requests).toHaveLength(1)

    finishConnecting()
    await saved
  })

  it('works again when Discord is turned off and on during a wait', async () => {
    const service = createService()
    await service.initialize()
    answer.mockImplementationOnce(() => rateLimited(5))
    const report = deliverReport(service, '200', 'Old report').catch(() => undefined)
    await vi.advanceTimersByTimeAsync(1_000)

    const saved = Promise.all([
      service.saveDiscordSettings({ ...SETTINGS, remoteEnabled: false }),
      service.saveDiscordSettings(SETTINGS)
    ])
    await report
    await vi.advanceTimersByTimeAsync(1_000)
    await saved
    requests.length = 0
    await deliverReport(service, '200', 'New report')
    await vi.advanceTimersByTimeAsync(60_000)

    expect(requests.map(({ text }) => text)).toEqual([
      'Scheduled task "New report" completed.\n\nDone.'
    ])
  })

  it('keeps the order in a chat without holding up other chats or settings', async () => {
    const service = createService()
    await service.initialize()
    requests.length = 0
    answer.mockImplementationOnce(() => rateLimited(30))

    const first = deliverReport(service, '200', 'First')
    await vi.advanceTimersByTimeAsync(1_000)
    const second = deliverReport(service, '200', 'Second')
    await deliverReport(service, '300', 'Other chat')
    await service.saveTelegramSettings({
      botToken: '',
      remoteEnabled: false,
      defaultAgentId: 'deepchat',
      defaultWorkdir: ''
    })
    await service.saveDiscordSettings({ ...SETTINGS, defaultWorkdir: '/tmp' })
    await vi.advanceTimersByTimeAsync(30_000)
    await Promise.all([first, second])

    expect(requests.map(({ text }) => text.split('"')[1])).toEqual([
      'First',
      'Other chat',
      'First',
      'Second'
    ])
  })

  it('sends no failure notice when it is closed while an image waits', async () => {
    const client = new DiscordClient({ botToken: 'token' })
    const runtime = new DiscordRuntime({ client } as never)
    answer.mockImplementation(() => rateLimited(5))

    const images = expect(
      (
        runtime as unknown as {
          sendGeneratedImages: (target: unknown, snapshot: unknown) => Promise<void>
        }
      ).sendGeneratedImages(
        { chatType: 'dm', channelId: '200' },
        { generatedImages: [{ path: '/tmp/image.png' }] }
      )
    ).rejects.toThrow('Discord client is closed.')
    await vi.advanceTimersByTimeAsync(1_000)
    client.close()
    await images
    await vi.advanceTimersByTimeAsync(60_000)

    expect(requests).toHaveLength(1)
  })

  it('does not wait while it connects', async () => {
    answer.mockImplementation(() => rateLimited(5))

    await expect(new DiscordClient({ botToken: 'token' }).probeBot()).rejects.toMatchObject({
      status: 429
    })
    expect(requests).toHaveLength(1)
  })
})
