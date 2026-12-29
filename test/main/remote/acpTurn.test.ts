import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { DiscordCommandRouter } from '@/remote/channels/discord/commandRouter'
import { DiscordRuntime } from '@/remote/channels/discord/discordRuntime'
import { FeishuCommandRouter } from '@/remote/channels/feishu/commandRouter'
import { FeishuRuntime } from '@/remote/channels/feishu/feishuRuntime'
import { QQBotCommandRouter } from '@/remote/channels/qqbot/commandRouter'
import { QQBotRuntime } from '@/remote/channels/qqbot/qqbotRuntime'
import { TelegramPoller } from '@/remote/channels/telegram/telegramPoller'
import { WeixinIlinkCommandRouter } from '@/remote/channels/weixinIlink/commandRouter'
import { WeixinIlinkRuntime } from '@/remote/channels/weixinIlink/weixinIlinkRuntime'
import { RemoteCommandRouter } from '@/remote/conversation/commandRouter'
import { RemoteConversationRunner } from '@/remote/conversation/runner'

const PERMISSION_TIMEOUT_MS = 60_000

const channels = {
  telegram: [RemoteCommandRouter, TelegramPoller, 'handleUpdate'],
  feishu: [FeishuCommandRouter, FeishuRuntime, 'processInboundMessage'],
  discord: [DiscordCommandRouter, DiscordRuntime, 'processInboundMessage'],
  qqbot: [QQBotCommandRouter, QQBotRuntime, 'processInboundMessage'],
  weixin: [WeixinIlinkCommandRouter, WeixinIlinkRuntime, 'processInboundMessage']
} as const

/** Like a real ACP session: `sendMessage` returns with the answer, one turn at a time. */
const createAcpSession = () => {
  const session = { id: 'session-1', agentId: 'acp-agent', status: 'idle' }
  const messages: any[] = []
  const prompts: string[] = []
  let settle: ((granted: boolean) => void) | null = null
  let gate: Promise<unknown> = Promise.resolve()

  const runTurn = async (prompt: string) => {
    prompts.push(prompt)
    session.status = 'generating'
    const blocks: any[] = []
    const message = {
      id: `answer-${prompts.length}`,
      role: 'assistant',
      status: 'pending',
      metadata: '{}',
      orderSeq: prompts.length * 2,
      content: '[]'
    }
    const save = () => (message.content = JSON.stringify(blocks))
    const say = (content: string) => {
      blocks.push({ type: 'content', content, status: 'success', timestamp: 1 })
      save()
    }
    messages.push(message)

    if (prompt === 'fail') {
      await new Promise((resolve) => setTimeout(resolve, 5_000))
      blocks.push({ type: 'error', content: 'Something broke.', status: 'error', timestamp: 1 })
      save()
      message.status = 'error'
      session.status = 'error'
      throw new Error('agent crashed')
    }
    if (prompt.startsWith('delete')) {
      say('I need to delete a file.')
      const request = {
        type: 'action',
        action_type: 'tool_call_permission',
        content: 'Delete the file?',
        status: 'pending',
        timestamp: 1,
        tool_call: { id: 'call-1', name: 'rm', params: '{}' },
        extra: {
          needsUserAction: true,
          permissionRequestId: `request-${prompts.length}`,
          permissionType: 'command'
        }
      }
      blocks.push(request)
      save()
      const granted = await new Promise<boolean>((resolve) => {
        const timeout = setTimeout(() => settle?.(false), PERMISSION_TIMEOUT_MS)
        settle = (value) => {
          settle = null
          clearTimeout(timeout)
          resolve(value)
        }
      })
      request.status = granted ? 'granted' : 'denied'
      request.extra.needsUserAction = false
      save()
      await new Promise((resolve) => setTimeout(resolve, 5_000))
      say(granted ? 'The file is gone.' : 'The file was kept.')
    } else {
      await new Promise((resolve) => setTimeout(resolve, 5_000))
      say(`Done with ${prompt}.`)
    }
    message.status = 'sent'
    session.status = 'idle'
    return { requestId: message.id, messageId: message.id }
  }

  return {
    prompts,
    answerInApp: (granted: boolean) => settle?.(granted),
    deps: {
      turn: {
        sendMessage: (_sessionId: string, input: string) => {
          const turn = gate.then(() => {
            if (input === 'refused') throw new Error('The agent did not start.')
            return runTurn(input)
          })
          gate = turn.catch(() => undefined)
          return turn
        },
        respondToolInteraction: async (
          _sessionId: string,
          _messageId: string,
          _toolCallId: string,
          response: { granted: boolean; permissionRequestId?: string }
        ) => {
          if (!settle || response.permissionRequestId !== `request-${prompts.length}`) {
            throw new Error('Unknown ACP permission request')
          }
          settle(response.granted)
          return { resumed: false, handledInline: true }
        }
      },
      projection: {
        getSession: async () => ({ ...session }),
        getMessages: async () => messages.map((message) => ({ ...message })),
        getMessage: async (id: string) => messages.find((message) => message.id === id) ?? null
      },
      catalog: { getAgentType: async () => 'acp' },
      resolveDefaultAgentId: async () => 'acp-agent'
    }
  }
}

const createChat = (channel: keyof typeof channels) => {
  const acp = createAcpSession()
  const endpointKey = 'endpoint-1'
  const deliveries = new Map<string, unknown>()
  let activeEvent: string | null = null
  const bindingStore = new Proxy(
    {
      getEndpointKey: () => endpointKey,
      getBinding: () => ({ sessionId: 'session-1', updatedAt: 1 }),
      getActiveEvent: () => activeEvent,
      rememberActiveEvent: (_key: string, id: string) => (activeEvent = id),
      clearActiveEvent: () => (activeEvent = null),
      getRemoteDeliveryState: (key: string) => deliveries.get(key) ?? null,
      rememberRemoteDeliveryState: (key: string, state: unknown) => deliveries.set(key, state),
      clearRemoteDeliveryState: (key: string) => deliveries.delete(key),
      createPendingInteractionState: () => 'token'
    } as Record<string, unknown>,
    { get: (target, key: string) => target[key] ?? (() => null) }
  )
  // What the chat shows, by message. An edit replaces the text.
  const shown = new Map<string, string>()
  let nextId = 1
  const client = new Proxy(
    {},
    {
      get:
        (_target, method: string) =>
        async (...params: unknown[]) => {
          const text = JSON.stringify(params)
          if (/^(update|edit)/.test(method)) {
            const id = [...shown.keys()].find((key) => text.includes(key))
            if (id) shown.set(id, text)
            return undefined
          }
          if (!/^send(?!ChatAction|Typing)/.test(method)) return undefined
          const id = String(1_000 + nextId++)
          shown.set(id, text)
          return { telegram: Number(id), qqbot: { id } }[channel as string] ?? id
        }
    }
  )
  const runner = new RemoteConversationRunner(acp.deps as any, bindingStore as any)
  const [Router, Runtime, handle] = channels[channel] as unknown as [any, any, string]
  const router = new Router({
    runner,
    bindingStore,
    authGuard: { ensureAuthorized: () => ({ ok: true, userId: 1 }) }
  })
  const runtime = new Runtime({ client, router, bindingStore, accountId: 'account-1' })
  Object.assign(runtime, { runId: 1, started: true, stopRequested: false })

  let messageId = 1
  return {
    acp,
    stop: () => (runtime.stopRequested = true),
    all: () => [...shown.values()].join('\n'),
    send: (text: string) => {
      const message = {
        kind: 'message',
        eventId: `event-${messageId}`,
        chatId: '1',
        chatType: { telegram: 'private', feishu: 'p2p', discord: 'dm', qqbot: 'c2c', weixin: '' }[
          channel
        ],
        accountId: 'account-1',
        userId: 'user-1',
        messageId: messageId++,
        messageThreadId: 0,
        messageSeq: 1,
        threadId: null,
        text,
        command: null,
        attachments: [],
        mentions: []
      }
      runtime.endpointOperations.enqueue(
        endpointKey,
        1,
        async () => await runtime[handle](message, 1)
      )
    }
  }
}

const count = (text: string, part: string) => text.split(part).length - 1

describe.each(Object.keys(channels) as (keyof typeof channels)[])('ACP turns on %s', (channel) => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.spyOn(console, 'warn').mockImplementation(() => undefined)
  })

  afterEach(async () => {
    vi.restoreAllMocks()
    vi.useRealTimers()
  })

  it('shows a permission request and goes on after the reply', async () => {
    const chat = createChat(channel)
    chat.send('delete it')
    await vi.advanceTimersByTimeAsync(3_000)

    const code = /ALLOW ([A-F0-9]{10})/.exec(chat.all())?.[1]
    expect(code).toBeDefined()

    chat.send(`ALLOW ${code}`)
    await vi.advanceTimersByTimeAsync(10_000)
    expect(count(chat.all(), 'The file is gone.')).toBe(1)

    await vi.advanceTimersByTimeAsync(PERMISSION_TIMEOUT_MS * 2)
    expect(count(chat.all(), 'The file is gone.')).toBe(1)
    expect(chat.acp.prompts).toEqual(['delete it'])
  })

  it.each([
    ['expires', PERMISSION_TIMEOUT_MS, null, 'The file was kept.'],
    ['is answered in the app', 3_000, true, 'The file is gone.']
  ] as const)(
    'delivers the rest when a request %s',
    async (_name, waitMs, answerInApp, expected) => {
      const chat = createChat(channel)
      chat.send('delete it')
      await vi.advanceTimersByTimeAsync(waitMs)
      if (answerInApp !== null) chat.acp.answerInApp(answerInApp)
      await vi.advanceTimersByTimeAsync(10_000)
      expect(count(chat.all(), expected)).toBe(1)

      chat.send('one more')
      await vi.advanceTimersByTimeAsync(10_000)
      expect(count(chat.all(), 'Done with one more.')).toBe(1)
      expect(count(chat.all(), expected)).toBe(1)
    }
  )

  it('sends nothing more after the runtime has stopped', async () => {
    const chat = createChat(channel)
    chat.send('delete it')
    await vi.advanceTimersByTimeAsync(3_000)
    const before = chat.all()

    chat.stop()
    await vi.advanceTimersByTimeAsync(PERMISSION_TIMEOUT_MS * 2)

    expect(chat.all()).toBe(before)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('answers messages one after the other', async () => {
    const chat = createChat(channel)
    chat.send('task 1')
    chat.send('task 2')
    await vi.advanceTimersByTimeAsync(20_000)

    expect(chat.acp.prompts).toEqual(['task 1', 'task 2'])
    expect(count(chat.all(), 'Done with task 1.')).toBe(1)
    expect(count(chat.all(), 'Done with task 2.')).toBe(1)
  })

  it('reports a turn that fails', async () => {
    const chat = createChat(channel)
    chat.send('fail')
    await vi.advanceTimersByTimeAsync(10_000)
    expect(chat.all()).toContain('Something broke.')

    chat.send('refused')
    await vi.advanceTimersByTimeAsync(5_000)
    expect(chat.all()).toMatch(/The agent did not start\.|internal error/i)
  })
})
