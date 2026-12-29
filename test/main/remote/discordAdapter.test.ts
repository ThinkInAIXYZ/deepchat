import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { DiscordRuntimeStatusSnapshot } from '@/remote/types'

type MockRuntimeDeps = {
  onStatusChange?: (snapshot: DiscordRuntimeStatusSnapshot) => void
  onFatalError?: (message: string) => void
}

const runtimeInstances: Array<{
  start: ReturnType<typeof vi.fn>
  stop: ReturnType<typeof vi.fn>
  getStatusSnapshot: ReturnType<typeof vi.fn>
  deps: MockRuntimeDeps
}> = []
const clientInstances: Array<{
  sendMessage: ReturnType<typeof vi.fn>
  sendTypingIndicator: ReturnType<typeof vi.fn>
  close: ReturnType<typeof vi.fn>
}> = []

vi.mock('@/remote/channels/discord/discordRuntime', () => ({
  DiscordRuntime: class MockDiscordRuntime {
    readonly start = vi.fn(async () => {
      this.deps.onStatusChange?.({
        state: 'running',
        lastError: null,
        botUser: {
          id: 'bot-1',
          username: 'deepchat',
          displayName: 'DeepChat'
        }
      })
    })
    readonly stop = vi.fn().mockResolvedValue(undefined)
    readonly getStatusSnapshot = vi.fn().mockReturnValue({
      state: 'stopped',
      lastError: null,
      botUser: null
    })

    constructor(readonly deps: MockRuntimeDeps) {
      runtimeInstances.push(this)
    }
  }
}))

vi.mock('@/remote/channels/discord/discordClient', () => ({
  DiscordClient: class MockDiscordClient {
    readonly sendMessage = vi.fn().mockResolvedValue('msg-1')
    readonly sendTypingIndicator = vi.fn().mockResolvedValue(undefined)
    readonly close = vi.fn()

    constructor(_credentials: unknown) {
      clientInstances.push(this)
    }
  }
}))

import { DiscordAdapter } from '@/remote/channels/discord/adapter'

describe('DiscordAdapter', () => {
  beforeEach(() => {
    runtimeInstances.length = 0
    clientInstances.length = 0
  })

  it('rejects malformed discord transport targets instead of truncating them', async () => {
    const adapter = new DiscordAdapter(
      {
        channelId: 'default',
        channelType: 'discord',
        agentId: 'deepchat',
        channelConfig: {
          botToken: 'discord-bot-token'
        },
        configSignature: 'discord:test'
      },
      {
        bindingStore: {} as any,
        createConversationRunner: () => ({}) as any
      }
    )

    await adapter.connect()

    await expect(adapter.sendMessage('channel:12345:extra', 'hello discord')).rejects.toThrow(
      'Invalid Discord transport target "channel:12345:extra".'
    )
    await expect(adapter.sendTypingIndicator('group:12345')).rejects.toThrow(
      'Invalid Discord transport target "group:12345".'
    )
    await expect(adapter.sendTypingIndicator('dm:')).rejects.toThrow(
      'Invalid Discord transport target "dm:".'
    )
  })

  it('closes the client when it disconnects', async () => {
    const adapter = new DiscordAdapter(
      {
        channelId: 'default',
        channelType: 'discord',
        agentId: 'deepchat',
        channelConfig: { botToken: 'discord-bot-token' },
        configSignature: 'discord:test'
      },
      { bindingStore: {} as any, createConversationRunner: () => ({}) as any }
    )
    await adapter.connect()
    expect(clientInstances[0].close).not.toHaveBeenCalled()

    await adapter.disconnect()

    expect(clientInstances[0].close).toHaveBeenCalledOnce()
    expect(runtimeInstances[0].stop).toHaveBeenCalledOnce()
  })
})
