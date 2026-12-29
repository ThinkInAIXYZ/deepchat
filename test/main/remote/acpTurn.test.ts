import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { EndpointOperationQueue } from '@/remote/channels/endpointOperationQueue'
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
import { permissionReplyCode } from '@/remote/conversation/interaction'
import { RemoteConversationRunner } from '@/remote/conversation/runner'
import {
  buildDiscordEndpointKey,
  buildFeishuEndpointKey,
  buildQQBotEndpointKey,
  buildTelegramEndpointKey,
  buildWeixinIlinkEndpointKey,
  type RemotePendingInteraction
} from '@/remote/types'

const PERMISSION_TIMEOUT_MS = 60_000

const channels = {
  telegram: [RemoteCommandRouter, TelegramPoller, 'handleUpdate'],
  feishu: [FeishuCommandRouter, FeishuRuntime, 'processInboundMessage'],
  discord: [DiscordCommandRouter, DiscordRuntime, 'processInboundMessage'],
  qqbot: [QQBotCommandRouter, QQBotRuntime, 'processInboundMessage'],
  weixin: [WeixinIlinkCommandRouter, WeixinIlinkRuntime, 'processInboundMessage']
} as const

const endpointKeys = {
  telegram: buildTelegramEndpointKey(1, 0),
  feishu: buildFeishuEndpointKey('1', null),
  discord: buildDiscordEndpointKey('dm', '1'),
  qqbot: buildQQBotEndpointKey('c2c', '1'),
  weixin: buildWeixinIlinkEndpointKey('account-1', 'user-1')
}

/** Like a real ACP session: `sendMessage` returns with the answer, one turn at a time. */
const createAcpSession = (answerMs = 5_000) => {
  const session = { id: 'session-1', agentId: 'acp-agent', status: 'idle' }
  const messages: any[] = []
  const prompts: string[] = []
  let settle: ((granted: boolean) => void) | null = null
  let requestId = ''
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
      let granted = false
      // "delete 4" asks four times, one request after the other.
      const requests = Number(/^delete (\d+)/.exec(prompt)?.[1] ?? 1)
      for (let round = 1; round <= requests; round += 1) {
        requestId = `request-${prompts.length}-${round}`
        const request = {
          type: 'action',
          action_type: 'tool_call_permission',
          content: 'Delete the file?',
          status: 'pending',
          timestamp: 1,
          tool_call: { id: `call-${round}`, name: 'rm', params: '{}' },
          extra: {
            needsUserAction: true,
            permissionRequestId: requestId,
            permissionType: 'command'
          }
        }
        blocks.push(request)
        save()
        granted = await new Promise<boolean>((resolve) => {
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
        await new Promise((resolve) => setTimeout(resolve, answerMs))
      }
      say(`${granted ? 'The file is gone' : 'The file was kept'} (${prompt}).`)
    } else {
      await new Promise((resolve) => setTimeout(resolve, 5_000))
      say(`Done with ${prompt}.`)
    }
    message.status = 'sent'
    session.status = 'idle'
    return { requestId: message.id, messageId: message.id }
  }

  const replies: string[] = []
  return {
    prompts,
    replies,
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
          if (!settle || response.permissionRequestId !== requestId) {
            throw new Error('Unknown ACP permission request')
          }
          replies.push(requestId)
          settle(response.granted)
          return { resumed: false, handledInline: true }
        }
      },
      projection: {
        getSession: async (id: string) =>
          id === session.id ? { ...session } : { ...session, id, status: 'idle' },
        getMessages: async (id: string) =>
          id === session.id ? messages.map((message) => ({ ...message })) : [],
        getMessage: async (id: string) => messages.find((message) => message.id === id) ?? null
      },
      lifecycle: {
        createDetachedSession: async () => ({
          id: 'session-2',
          title: 'New Chat',
          agentId: 'acp-agent'
        })
      },
      catalog: { getAgentType: async () => 'acp' },
      resolveDefaultAgentId: async () => 'acp-agent'
    }
  }
}

const createChat = (channel: keyof typeof channels, answerMs?: number) => {
  const acp = createAcpSession(answerMs)
  const endpointKey = endpointKeys[channel]
  const deliveries = new Map<string, unknown>()
  const buttons: unknown[] = []
  let sessionId = 'session-1'
  let activeEvent: string | null = null
  let failingSends = 0
  const bindingStore = new Proxy(
    {
      getEndpointKey: () => endpointKey,
      getBinding: () => ({ sessionId, updatedAt: 1 }),
      setBinding: (_key: string, id: string) => (sessionId = id),
      getTelegramDefaultWorkdir: () => '/workspace',
      getActiveEvent: () => activeEvent,
      rememberActiveEvent: (_key: string, id: string) => (activeEvent = id),
      clearActiveEvent: () => (activeEvent = null),
      getRemoteDeliveryState: (key: string) => deliveries.get(key) ?? null,
      rememberRemoteDeliveryState: (key: string, state: unknown) => deliveries.set(key, state),
      clearRemoteDeliveryState: (key: string) => deliveries.delete(key),
      createPendingInteractionState: (_key: string, interaction: RemotePendingInteraction) => {
        const { messageId, toolCallId } = interaction
        const permissionCode = permissionReplyCode(interaction)
        buttons.push({ endpointKey, messageId, toolCallId, permissionCode })
        return String(buttons.length - 1)
      },
      getPendingInteractionState: (token: string) => buttons[Number(token)]
    } as Record<string, unknown>,
    { get: (target, key: string) => target[key] ?? (() => null) }
  )
  // What the chat shows, by message. An edit replaces the text.
  const shown = new Map<string, string>()
  const repliesByMessage = new Map<unknown, number>()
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
          if (channel === 'qqbot') {
            const { msgId } = params[0] as { msgId: unknown }
            const replies = (repliesByMessage.get(msgId) ?? 0) + 1
            if (replies > 4) throw new Error('QQ refuses a fifth reply to a message.')
            repliesByMessage.set(msgId, replies)
          }
          if (failingSends > 0) {
            failingSends -= 1
            throw new Error('The network is down.')
          }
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
  const parser = { parseDispatch: (message: unknown) => message }
  const runtime = new Runtime({ client, router, bindingStore, parser, accountId: 'account-1' })
  Object.assign(runtime, { runId: 1, started: true, stopRequested: false })

  let messageId = 1
  return {
    acp,
    runner,
    stop: () => (runtime.stopRequested = true),
    disconnect: async () => {
      runtime.stopRequested = true
      runtime.endpointOperations.clear()
    },
    failSends: (times: number) => (failingSends = times),
    all: () => [...shown.values()].join('\n'),
    replyCode: () =>
      /ALLOW ([A-F0-9]{10})(?![\s\S]*ALLOW)/.exec([...shown.values()].join('\n'))?.[1],
    // Telegram only: a tap on the "Allow" button of the last request.
    pressAllow: () =>
      runtime.endpointOperations.enqueue(endpointKey, 1, () =>
        runtime.handleUpdate(
          {
            kind: 'callback_query',
            chatId: '1',
            messageThreadId: 0,
            messageId: 1_000,
            callbackQueryId: 'tap',
            data: `pending:${buttons.length - 1}:allow`
          },
          1
        )
      ),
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
        command: text.startsWith('/') ? { name: text.slice(1), args: '' } : null,
        attachments: [],
        mentions: []
      }
      if (channel === 'qqbot') {
        void runtime.acceptDispatch(message, 1)
        return
      }
      runtime.endpointOperations.enqueue(
        endpointKey,
        1,
        async () => await runtime[handle](message, 1)
      )
    }
  }
}

/** Sends a message that passes the check for open requests just before the app answers one. */
const sendDuringAnswerInApp = (chat: ReturnType<typeof createChat>, text: string) => {
  const getPendingInteraction = chat.runner.getPendingInteraction.bind(chat.runner)
  vi.spyOn(chat.runner, 'getPendingInteraction').mockImplementationOnce(async (key) => {
    chat.acp.answerInApp(true)
    await Promise.resolve()
    return await getPendingInteraction(key)
  })
  chat.send(text)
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
    expect(count(chat.all(), 'The file is gone')).toBe(1)

    await vi.advanceTimersByTimeAsync(PERMISSION_TIMEOUT_MS * 2)
    expect(count(chat.all(), 'The file is gone')).toBe(1)
    expect(chat.acp.prompts).toEqual(['delete it'])
  })

  it.each([
    ['expires', PERMISSION_TIMEOUT_MS, null, 'The file was kept'],
    ['is answered in the app', 3_000, true, 'The file is gone']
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

  // An app answer at 3 s. The next message comes before the chat looks at the request again.
  it.each([
    ['still works', 5_000],
    ['has finished', 0]
  ])(
    'takes the reply to a second turn while the first %s after an answer in the app',
    async (_name, answerMs) => {
      const chat = createChat(channel, answerMs)
      chat.send('delete A')
      await vi.advanceTimersByTimeAsync(3_000)
      chat.acp.answerInApp(true)
      await vi.advanceTimersByTimeAsync(1)
      chat.send('delete B')
      await vi.advanceTimersByTimeAsync(10_000)

      expect(count(chat.all(), 'The file is gone (delete A).')).toBe(1)
      expect(chat.acp.prompts).toEqual(['delete A', 'delete B'])
      chat.send(`ALLOW ${chat.replyCode()}`)
      await vi.advanceTimersByTimeAsync(10_000)

      const answers = chat.all()
      expect(count(answers, 'The file is gone (delete A).')).toBe(1)
      expect(count(answers, 'The file is gone (delete B).')).toBe(1)
      expect(answers.indexOf('(delete A).')).toBeLessThan(answers.lastIndexOf('ALLOW'))
      expect(answers).not.toContain('The file was kept')

      await vi.advanceTimersByTimeAsync(PERMISSION_TIMEOUT_MS * 2)
      expect(chat.all()).toBe(answers)
      expect(vi.getTimerCount()).toBe(0)
    }
  )

  it('keeps the order when a request is answered while the next message starts', async () => {
    const chat = createChat(channel, 0)
    chat.send('delete A')
    await vi.advanceTimersByTimeAsync(3_000)
    sendDuringAnswerInApp(chat, 'delete B')
    await vi.advanceTimersByTimeAsync(10_000)

    const answers = chat.all()
    expect(count(answers, 'The file is gone (delete A).')).toBe(1)
    expect(answers.indexOf('(delete A).')).toBeLessThan(answers.lastIndexOf('ALLOW'))
    chat.send(`ALLOW ${chat.replyCode()}`)
    await vi.advanceTimersByTimeAsync(10_000)
    expect(count(chat.all(), 'The file is gone (delete A).')).toBe(1)
    expect(count(chat.all(), 'The file is gone (delete B).')).toBe(1)
  })

  // The next message is with the agent, which still works on the first turn and asks again.
  describe('while the next message waits for the agent', () => {
    const startTwoTurns = async (prompt = 'delete 2', next = 'one more') => {
      const chat = createChat(channel, 5_000)
      chat.send(prompt)
      await vi.advanceTimersByTimeAsync(3_000)
      const firstCode = chat.replyCode()
      sendDuringAnswerInApp(chat, next)
      await vi.advanceTimersByTimeAsync(10_000)
      expect(chat.replyCode()).not.toBe(firstCode)
      expect(chat.acp.prompts).toEqual([prompt])
      return chat
    }

    const expectInOrder = (chat: ReturnType<typeof createChat>, ...parts: string[]) => {
      const answers = chat.all()
      expect(parts.map((part) => count(answers, part))).toEqual(parts.map(() => 1))
      const positions = parts.map((part) => answers.indexOf(part))
      expect(positions).toEqual([...positions].sort((left, right) => left - right))
      expect(vi.getTimerCount()).toBe(0)
    }

    it('shows each further request and takes the reply to it', async () => {
      const chat = await startTwoTurns('delete 4')
      for (const request of ['request-1-2', 'request-1-3', 'request-1-4']) {
        chat.send(`ALLOW ${chat.replyCode()}`)
        await vi.advanceTimersByTimeAsync(1_000)
        expect(chat.acp.replies.at(-1)).toBe(request)
        await vi.advanceTimersByTimeAsync(9_000)
      }
      await vi.advanceTimersByTimeAsync(10_000)

      expect(chat.acp.prompts).toEqual(['delete 4', 'one more'])
      expectInOrder(chat, 'The file is gone (delete 4).', 'Done with one more.')
    })

    it.each([
      ['expires', null, 'The file was kept'],
      ['is answered in the app', true, 'The file is gone']
    ] as const)('goes on when the second request %s', async (_name, answer, expected) => {
      const chat = await startTwoTurns()
      if (answer === null) await vi.advanceTimersByTimeAsync(PERMISSION_TIMEOUT_MS)
      else chat.acp.answerInApp(answer)
      await vi.advanceTimersByTimeAsync(20_000)
      expectInOrder(chat, `${expected} (delete 2).`, 'Done with one more.')
    })

    it('takes a reply to a request of the next turn', async () => {
      const chat = await startTwoTurns('delete 2', 'delete it')
      for (let request = 0; request < 2; request += 1) {
        chat.send(`ALLOW ${chat.replyCode()}`)
        await vi.advanceTimersByTimeAsync(10_000)
      }
      expect(chat.acp.replies).toEqual(['request-1-2', 'request-2-1'])
      expectInOrder(chat, 'The file is gone (delete 2).', 'The file is gone (delete it).')
    })

    it('reports a message that the agent refuses, after the first answer', async () => {
      const chat = await startTwoTurns('delete 2', 'refused')
      chat.send(`ALLOW ${chat.replyCode()}`)
      await vi.advanceTimersByTimeAsync(10_000)
      expectInOrder(chat, 'The file is gone (delete 2).', 'The agent did not start.')

      chat.send('one more')
      await vi.advanceTimersByTimeAsync(10_000)
      expect(count(chat.all(), 'Done with one more.')).toBe(1)
    })

    it('goes on after a delivery that fails', async () => {
      const chat = createChat(channel, 5_000)
      chat.send('delete 2')
      await vi.advanceTimersByTimeAsync(3_000)
      const firstCode = chat.replyCode()
      chat.failSends(1)
      sendDuringAnswerInApp(chat, 'one more')
      await vi.advanceTimersByTimeAsync(10_000)
      // Feishu sends the request again as text when its card fails.
      expect(chat.replyCode() === firstCode).toBe(channel !== 'feishu')

      chat.send('/pending')
      await vi.advanceTimersByTimeAsync(1_000)
      expect(chat.replyCode()).not.toBe(firstCode)
      chat.send(`ALLOW ${chat.replyCode()}`)
      await vi.advanceTimersByTimeAsync(20_000)
      expect(chat.acp.replies).toEqual(['request-1-2'])
      expectInOrder(chat, 'The file is gone (delete 2).', 'Done with one more.')
    })

    it('does not start the message after the chat has disconnected', async () => {
      const chat = await startTwoTurns()
      const before = chat.all()
      await chat.disconnect()
      chat.acp.answerInApp(true)
      await vi.advanceTimersByTimeAsync(20_000)

      expect(chat.all()).toBe(before)
      expect(chat.acp.prompts).toEqual(['delete 2'])
      expect(vi.getTimerCount()).toBe(0)
    })
  })

  it('answers several messages in order after a turn that the app started', async () => {
    const chat = createChat(channel, 5_000)
    void chat.acp.deps.turn.sendMessage('session-1', 'delete 2')
    await vi.advanceTimersByTimeAsync(3_000)
    chat.acp.answerInApp(true)
    await vi.advanceTimersByTimeAsync(1)
    chat.send('task 1')
    chat.send('task 2')
    await vi.advanceTimersByTimeAsync(6_000)

    chat.send('/pending')
    await vi.advanceTimersByTimeAsync(1_000)
    chat.send(`ALLOW ${chat.replyCode()}`)
    await vi.advanceTimersByTimeAsync(30_000)
    expect(chat.acp.replies).toEqual(['request-1-2'])
    expect(chat.acp.prompts).toEqual(['delete 2', 'task 1', 'task 2'])
    const answers = chat.all()
    expect(count(answers, 'The file is gone (delete 2).')).toBe(1)
    expect(count(answers, 'Done with task 1.')).toBe(1)
    expect(count(answers, 'Done with task 2.')).toBe(1)
    expect(answers.indexOf('(delete 2).')).toBeLessThan(answers.indexOf('task 1.'))
    expect(answers.indexOf('task 1.')).toBeLessThan(answers.indexOf('task 2.'))
  })

  it('drops a queued message if the channel disconnects during history lookup', async () => {
    const chat = createChat(channel)
    const turn = await chat.runner.sendText(endpointKeys[channel], 'delete it')
    if (!('start' in turn)) throw new Error('Expected a queued ACP turn')
    let connected = true
    const submit = vi.spyOn(chat.acp.deps.turn, 'sendMessage')
    vi.spyOn(chat.acp.deps.projection, 'getMessages').mockImplementationOnce(async () => {
      connected = false
      return []
    })
    const starting = turn.start(() => connected)
    await vi.advanceTimersByTimeAsync(1_000)
    await starting
    expect(submit).not.toHaveBeenCalled()
  })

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

it('cancels a queued Telegram message when /new switches sessions', async () => {
  vi.useFakeTimers()
  try {
    const chat = createChat('telegram')
    void chat.acp.deps.turn.sendMessage('session-1', 'desktop')
    await vi.advanceTimersByTimeAsync(500)
    chat.send('delete it')
    await vi.advanceTimersByTimeAsync(500)
    chat.send('/new')
    await vi.advanceTimersByTimeAsync(6_000)

    expect(chat.all()).toContain('Started a new session: New Chat [session-2]')
    expect(chat.all()).toContain('Queued message cancelled')
    expect(chat.acp.prompts).toEqual(['desktop'])
    expect(chat.replyCode()).toBeUndefined()
    chat.send('/pending')
    await vi.advanceTimersByTimeAsync(500)
    expect(chat.all()).toContain('No pending interaction is waiting.')
  } finally {
    vi.useRealTimers()
  }
})

it('takes a tap on the button while the next message waits for the agent', async () => {
  vi.useFakeTimers()
  const chat = createChat('telegram', 5_000)
  chat.send('delete 3')
  await vi.advanceTimersByTimeAsync(3_000)
  sendDuringAnswerInApp(chat, 'one more')
  await vi.advanceTimersByTimeAsync(10_000)
  for (let request = 0; request < 2; request += 1) {
    chat.pressAllow()
    await vi.advanceTimersByTimeAsync(10_000)
  }
  await vi.advanceTimersByTimeAsync(10_000)

  const answers = chat.all()
  expect(chat.acp.replies).toEqual(['request-1-2', 'request-1-3'])
  expect(count(answers, 'The file is gone (delete 3).')).toBe(1)
  expect(count(answers, 'Done with one more.')).toBe(1)
  expect(answers.indexOf('is gone')).toBeLessThan(answers.indexOf('Done with one more.'))
  vi.restoreAllMocks()
  vi.useRealTimers()
})

describe('ACP turns on qqbot that use up the replies to a message', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.spyOn(console, 'warn').mockImplementation(() => undefined)
  })

  afterEach(() => {
    vi.restoreAllMocks()
    vi.useRealTimers()
  })

  const useUpReplies = async (prompt: string) => {
    const chat = createChat('qqbot')
    chat.send(prompt)
    for (let request = 0; request < 4; request += 1) {
      expect(chat.all()).not.toContain('send /status')
      await vi.advanceTimersByTimeAsync(3_000)
      expect(count(chat.all(), 'Permission Required')).toBe(request + 1)
      if (request < 3) chat.acp.answerInApp(true)
      if (request < 3) await vi.advanceTimersByTimeAsync(5_000)
    }
    expect(count(chat.all(), 'send /status or your next message')).toBe(1)
    return chat
  }

  it.each([
    ['after it is done', 10_000],
    ['before it is done', 100]
  ])('sends the answer with the reply to a command %s', async (_name, waitMs) => {
    const chat = await useUpReplies('delete 4')
    chat.acp.answerInApp(true)
    await vi.advanceTimersByTimeAsync(waitMs)
    expect(chat.all()).not.toContain('The file is gone')

    chat.send('/pending')
    await vi.advanceTimersByTimeAsync(20_000)
    expect(count(chat.all(), 'The file is gone (delete 4).')).toBe(1)
    expect(chat.all()).toContain('No pending')
    expect(vi.getTimerCount()).toBe(0)
  })

  it('sends the answer before the answer to the next message', async () => {
    const chat = await useUpReplies('delete 4')
    chat.acp.answerInApp(true)
    await vi.advanceTimersByTimeAsync(10_000)

    chat.send('one more')
    await vi.advanceTimersByTimeAsync(20_000)
    const answers = chat.all()
    expect(count(answers, 'The file is gone (delete 4).')).toBe(1)
    expect(count(answers, 'Done with one more.')).toBe(1)
    expect(answers.indexOf('is gone')).toBeLessThan(answers.indexOf('one more'))
  })

  it('uses the replies to a message that waits for the agent', async () => {
    const chat = createChat('qqbot', 5_000)
    chat.send('delete 5')
    for (let request = 0; request < 3; request += 1) {
      await vi.advanceTimersByTimeAsync(3_000)
      chat.acp.answerInApp(true)
      await vi.advanceTimersByTimeAsync(5_000)
    }
    await vi.advanceTimersByTimeAsync(3_000)
    expect(chat.all()).toContain('send /status or your next message')

    sendDuringAnswerInApp(chat, 'one more')
    await vi.advanceTimersByTimeAsync(10_000)
    chat.send(`ALLOW ${chat.replyCode()}`)
    await vi.advanceTimersByTimeAsync(20_000)
    const answers = chat.all()
    expect(chat.acp.replies).toEqual(['request-1-5'])
    expect(count(answers, 'The file is gone (delete 5).')).toBe(1)
    expect(count(answers, 'Done with one more.')).toBe(1)
    expect(answers.indexOf('is gone')).toBeLessThan(answers.indexOf('one more'))
  })

  it('goes on after a reply to the last request', async () => {
    const chat = await useUpReplies('delete 4')
    chat.send(`ALLOW ${chat.replyCode()}`)
    await vi.advanceTimersByTimeAsync(20_000)
    expect(count(chat.all(), 'The file is gone (delete 4).')).toBe(1)
  })

  it('shows a fifth request with the next message', async () => {
    const chat = await useUpReplies('delete 5')
    chat.acp.answerInApp(true)
    await vi.advanceTimersByTimeAsync(10_000)

    chat.send('/pending')
    await vi.advanceTimersByTimeAsync(3_000)
    chat.send(`ALLOW ${chat.replyCode()}`)
    await vi.advanceTimersByTimeAsync(20_000)
    expect(count(chat.all(), 'The file is gone (delete 5).')).toBe(1)
  })
})

describe('EndpointOperationQueue', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  /** Each turn has parts. The turn stops at a request after each part but the last. */
  const createQueue = () => {
    const queue = new EndpointOperationQueue(() => true)
    const delivered: string[] = []
    const settled = new Set<string>()
    const busy = new Set<string>()
    const createExecution = (sessionId: string, [part, ...rest]: string[]): any => ({
      sessionId,
      eventId: part,
      ...(rest.length > 0 && {
        getRest: async () => (settled.has(part) ? createExecution(sessionId, rest) : 'waiting')
      })
    })
    const deliver = async ({ eventId }: { eventId: string | null }) => {
      await new Promise((resolve) => setTimeout(resolve, 100))
      delivered.push(eventId!)
    }
    return {
      queue,
      delivered,
      settled,
      busy,
      start: (sessionId: string, ...parts: string[]) =>
        queue.enqueue('endpoint', 1, async () => {
          await queue.deliver('endpoint', 1, createExecution(sessionId, parts), { deliver })
        }),
      send: (sessionId: string, ...parts: string[]) =>
        queue.enqueue('endpoint', 1, async () => {
          const start = async () => {
            if (busy.has(sessionId)) return null
            busy.add(sessionId)
            return createExecution(sessionId, parts)
          }
          await queue.deliver('endpoint', 1, { sessionId, start }, { deliver })
        }),
      reply: () => queue.enqueue('endpoint', 1, async () => void delivered.push('reply'))
    }
  }

  it('leaves the queue free for a reply while the request of another session waits', async () => {
    const { delivered, settled, start } = createQueue()
    start('A', 'A1', 'A2')
    start('B', 'B1', 'B2')
    await vi.advanceTimersByTimeAsync(1_000)
    settled.add('A1')
    await vi.advanceTimersByTimeAsync(1_000)
    expect(delivered).toEqual(['A1', 'B1'])

    settled.add('B1')
    await vi.advanceTimersByTimeAsync(1_000)
    expect(delivered).toEqual(['A1', 'B1', 'A2', 'B2'])
    expect(vi.getTimerCount()).toBe(0)
  })

  it('looks for a new request before it delivers the next rest', async () => {
    const { delivered, settled, start, reply } = createQueue()
    start('A', 'A1', 'A2', 'A3')
    start('B', 'B1', 'B2')
    await vi.advanceTimersByTimeAsync(300)
    settled.add('A1').add('B1')
    await vi.advanceTimersByTimeAsync(1_000)
    expect(delivered).toEqual(['A1', 'B1', 'A2'])

    reply()
    await vi.advanceTimersByTimeAsync(1)
    expect(delivered.at(-1)).toBe('reply')
    settled.add('A2')
    await vi.advanceTimersByTimeAsync(1_000)
    expect(delivered).toEqual(['A1', 'B1', 'A2', 'reply', 'B2', 'A3'])
  })

  it('cancels a message that is about to start, but none that was sent after the stop', async () => {
    const { queue, delivered, busy, send } = createQueue()
    busy.add('A')
    send('A', 'first')
    await vi.advanceTimersByTimeAsync(10)
    busy.delete('A')

    const stopped: string[][] = []
    const stop = async () => {
      stopped.push([...busy])
      busy.delete('A')
    }
    queue.enqueueStop('endpoint', 1, stop, async () => busy.has('A'))
    send('A', 'second')
    await vi.advanceTimersByTimeAsync(1_000)

    expect(stopped).toEqual([['A']])
    expect(delivered).toEqual(['first', 'second'])
    expect(busy.has('A')).toBe(true)
  })

  it('lets the operation of a waiting message end when the chat disconnects', async () => {
    const { queue, busy, delivered } = createQueue()
    busy.add('A')
    let ended = false
    queue.enqueue('endpoint', 1, async () => {
      await queue.deliver(
        'endpoint',
        1,
        { sessionId: 'A', start: async () => null },
        { deliver: async () => void delivered.push('never') }
      )
      ended = true
    })
    await vi.advanceTimersByTimeAsync(1_000)
    expect(ended).toBe(false)

    queue.clear()
    await vi.advanceTimersByTimeAsync(1_000)
    expect(ended).toBe(true)
    expect(delivered).toEqual([])
    expect(vi.getTimerCount()).toBe(0)
  })
})
