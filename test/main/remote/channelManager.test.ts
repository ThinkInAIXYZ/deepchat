import { EventEmitter } from 'node:events'
import { describe, expect, it, vi } from 'vitest'
import { ChannelManager } from '@/remote/runtime/manager'
import type {
  ChannelStatusSnapshot,
  IChannelAdapter,
  SendMessageOptions
} from '@/remote/runtime/types'

class FakeAdapter extends EventEmitter implements IChannelAdapter {
  notifyChatIds: string[] = []
  connected = false

  constructor(
    readonly channelType: string,
    readonly channelId: string,
    readonly agentId: string,
    readonly configSignature?: string
  ) {
    super()
  }

  readonly connect = vi.fn(async () => {
    this.connected = true
  })
  readonly disconnect = vi.fn(async () => {
    this.connected = false
  })
  readonly sendMessage = vi.fn(
    async (_chatId: string, _text: string, _opts?: SendMessageOptions) => {}
  )
  readonly sendTypingIndicator = vi.fn(async (_chatId: string) => {})
  readonly onTextUpdate = vi.fn(async (_chatId: string, _fullText: string) => {})
  readonly onStreamComplete = vi.fn(async (_chatId: string, _finalText: string) => false)
  readonly onStreamError = vi.fn(async (_chatId: string, _error: string) => {})

  getStatusSnapshot(): ChannelStatusSnapshot {
    return {
      connected: this.connected,
      state: this.connected ? 'running' : 'stopped',
      lastError: null,
      botUser: null
    }
  }
}

describe('ChannelManager', () => {
  it('tracks adapter status and dispatches stream hooks', async () => {
    const manager = new ChannelManager()
    const adapter = new FakeAdapter('telegram', 'default', 'deepchat')
    manager.registerAdapter(adapter)

    adapter.emit('statusChange', {
      channelId: 'default',
      channelType: 'telegram',
      connected: true,
      state: 'running',
      lastError: null,
      botUser: { id: 1 }
    })

    expect(manager.getStatusSnapshot('telegram', 'default')).toEqual({
      connected: true,
      state: 'running',
      lastError: null,
      botUser: { id: 1 }
    })

    await manager.dispatchTextUpdate('telegram', 'default', '100:0', 'draft')
    await manager.dispatchStreamComplete('telegram', 'default', '100:0', 'final')
    await manager.dispatchStreamError('telegram', 'default', '100:0', 'boom')

    expect(adapter.onTextUpdate).toHaveBeenCalledWith('100:0', 'draft')
    expect(adapter.onStreamComplete).toHaveBeenCalledWith('100:0', 'final')
    expect(adapter.onStreamError).toHaveBeenCalledWith('100:0', 'boom')
  })
})
