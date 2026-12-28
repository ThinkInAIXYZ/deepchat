import { describe, expect, it, vi } from 'vitest'
import type { AssistantMessageBlock } from '@shared/types/agent-interface'
import { DiscordRuntime } from '@/remote/channels/discord/discordRuntime'
import { FeishuCommandRouter } from '@/remote/channels/feishu/commandRouter'
import { WeixinIlinkCommandRouter } from '@/remote/channels/weixinIlink/commandRouter'
import {
  buildFeishuPendingInteractionCard,
  buildFeishuPendingInteractionText
} from '@/remote/channels/feishu/feishuInteractionPrompt'
import { buildTelegramPendingInteractionPrompt } from '@/remote/channels/telegram/telegramInteractionPrompt'
import { RemoteCommandRouter } from '@/remote/conversation/commandRouter'
import { collectPendingInteraction } from '@/remote/conversation/interaction'

const questions = [
  {
    id: 'targets',
    question: 'What should I delete?',
    options: [{ label: 'Logs' }, { label: 'Caches' }],
    multiSelect: true,
    allowCustom: false
  },
  {
    id: 'backup',
    question: 'Back up first?',
    options: [{ label: 'Yes' }, { label: 'No' }],
    multiSelect: false,
    allowCustom: true
  }
]

const createInteraction = (batch: typeof questions) => {
  const { messageOrderSeq: _messageOrderSeq, ...interaction } = collectPendingInteraction(
    'assistant-1',
    1,
    [
      {
        type: 'action',
        action_type: 'question_request',
        status: 'pending',
        timestamp: 1,
        content: '',
        tool_call: { id: 'tool-1', name: 'ask_user', params: '{}' },
        extra: {
          needsUserAction: true,
          dimQuestions: JSON.stringify(batch),
          questionText: batch.map((question) => question.question).join('\n'),
          questionOptions: batch[0].options,
          questionMultiple: true,
          questionCustom: false
        }
      } as AssistantMessageBlock
    ]
  )!
  return interaction
}

const interaction = createInteraction(questions)

const createRouter = (channel: 'telegram' | 'feishu' | 'weixin', pending = interaction) => {
  const respondToPendingInteraction = vi
    .fn()
    .mockResolvedValue({ waitingForUserMessage: false, execution: null })
  const deps = {
    authGuard: { ensureAuthorized: vi.fn().mockReturnValue({ ok: true, userId: 1 }) },
    runner: {
      getPendingInteraction: vi.fn().mockResolvedValue(pending),
      respondToPendingInteraction
    },
    bindingStore: {
      getEndpointKey: vi.fn().mockReturnValue(`${channel}:1:0`),
      createPendingInteractionState: vi.fn().mockReturnValue('token')
    },
    getPollerStatus: vi.fn(),
    getRuntimeStatus: vi.fn()
  } as any
  const router = {
    telegram: () => new RemoteCommandRouter(deps),
    feishu: () => new FeishuCommandRouter(deps),
    weixin: () => new WeixinIlinkCommandRouter(deps)
  }[channel]()
  const send = async (text: string) =>
    await router.handleMessage({
      kind: 'message',
      chatId: '1',
      accountId: 'account-1',
      userId: 'user-1',
      chatType: channel === 'telegram' ? 'private' : 'p2p',
      messageId: 1,
      text,
      command: text === '/pending' ? { name: 'pending', args: '' } : null
    } as any)
  return { send, respondToPendingInteraction }
}

describe.each(['telegram', 'feishu'] as const)('question batches on %s', (channel) => {
  it('shows every question with its own options', async () => {
    const { send } = createRouter(channel)

    const prompt = JSON.stringify(await send('/pending'))

    expect(prompt).toContain('Question 1: What should I delete?\\n1. Logs\\n2. Caches')
    expect(prompt).toContain('Question 2: Back up first?\\n1. Yes\\n2. No')
    expect(prompt).toContain('one line per question')
  })

  it('answers all questions with one line each', async () => {
    const { send, respondToPendingInteraction } = createRouter(channel)

    await send('1, 2\nyes, but only the logs')

    expect(respondToPendingInteraction).toHaveBeenCalledWith(
      expect.any(String),
      expect.objectContaining({
        kind: 'question_option',
        answers: [
          { questionId: 'targets', selected: ['Logs', 'Caches'] },
          { questionId: 'backup', selected: [], custom: 'yes, but only the logs' }
        ]
      }),
      interaction
    )
  })

  it.each(['1', 'something else\n1'])(
    'asks again when the reply %j does not answer every question',
    async (text) => {
      const { send, respondToPendingInteraction } = createRouter(channel)

      const result = await send(text)

      expect(result.replies[0]).toContain('one line per question')
      expect(respondToPendingInteraction).not.toHaveBeenCalled()
    }
  )

  const pickFolder = (labels: string[], allowCustom = true) =>
    createInteraction([
      {
        id: 'folder',
        question: 'Which folder?',
        options: labels.map((label) => ({ label })),
        multiSelect: false,
        allowCustom
      },
      questions[1]
    ])

  it.each([
    ['PROD', ['prod', 'PROD'], 'PROD'],
    ['prod', ['PROD', 'prod'], 'prod'],
    ['Prod', ['prod', 'staging'], 'prod'],
    ['2', ['prod', 'PROD'], 'PROD'],
    // The chat shows "1. 0" and "2. 1", so 1 is the first option here.
    ['1', ['0', '1', '2'], '0'],
    ['2024', ['2023', '2024'], '2024']
  ])('takes %j from the options %j as %j', async (line, labels, selected) => {
    const { send, respondToPendingInteraction } = createRouter(channel, pickFolder(labels))

    await send(`${line}\n1`)

    expect(respondToPendingInteraction.mock.calls[0][1].answers).toEqual([
      { questionId: 'folder', selected: [selected] },
      { questionId: 'backup', selected: ['Yes'] }
    ])
  })

  it.each([true, false])(
    'asks for the number when a label fits two options (own answers allowed: %s)',
    async (allowCustom) => {
      const { send, respondToPendingInteraction } = createRouter(
        channel,
        pickFolder(['prod', 'PROD'], allowCustom)
      )

      const result = await send('Prod\n1')

      expect(result.replies[0]).toContain('"Prod" fits more than one option of question 1')
      expect(respondToPendingInteraction).not.toHaveBeenCalled()
    }
  )
})

it('tells WeChat users how to answer a batch', async () => {
  const { send } = createRouter('weixin')

  expect((await send('/pending')).replies[0]).toContain('one line per question')
  expect((await send('1')).replies[0]).toContain('one line per question')
})

it.each([
  ['every', [true, true], 'or your own answer', null],
  ['some', [true, false], 'unless the question says options only, your own answer', null],
  ['no', [false, false], 'an option number or a label.', 'your own answer']
] as const)(
  'offers own answers as far as %s question takes them',
  async (_name, allowCustom, expected, unexpected) => {
    const pending = createInteraction(
      questions.map((question, index) => ({ ...question, allowCustom: allowCustom[index] }))
    )
    const replies = [
      buildTelegramPendingInteractionPrompt(pending, 'token').text,
      buildFeishuPendingInteractionText(pending),
      JSON.stringify(buildFeishuPendingInteractionCard(pending)),
      (await createRouter('telegram', pending).send('1')).replies[0]
    ]

    for (const reply of replies) {
      expect(reply).toContain(expected)
      if (unexpected) expect(reply).not.toContain(unexpected)
    }
  }
)

describe('long question batches on Discord', () => {
  const longInteraction = createInteraction(
    [1, 2, 3, 4].map((number) => ({
      id: `question-${number}`,
      question: `Question number ${number}?`,
      options: [1, 2, 3, 4].map((option) => ({
        label: `Option ${option}`,
        description: 'x'.repeat(120)
      })),
      multiSelect: false,
      allowCustom: true
    }))
  )

  const createRuntime = (routed?: unknown) => {
    const states = new Map<string, unknown>()
    const client = {
      sendMessage: vi.fn().mockResolvedValue('discord-msg-1'),
      deferInteractionResponse: vi.fn(),
      editOriginalInteractionResponse: vi.fn(),
      sendInteractionFollowup: vi.fn().mockResolvedValue(undefined)
    }
    const runtime = new DiscordRuntime({
      client,
      router: { handleMessage: vi.fn().mockResolvedValue(routed) },
      bindingStore: {
        getRemoteDeliveryState: (key: string) => states.get(key) ?? null,
        rememberRemoteDeliveryState: (key: string, state: unknown) => states.set(key, state),
        clearRemoteDeliveryState: (key: string) => states.delete(key)
      }
    } as any) as any
    Object.assign(runtime, { runId: 1, started: true, stopRequested: false })
    return { client, runtime, states }
  }

  const expectWholeBatch = (parts: string[]) => {
    expect(parts.length).toBeGreaterThan(1)
    expect(Math.max(...parts.map((part) => part.length))).toBeLessThanOrEqual(2_000)
    for (const number of [1, 2, 3, 4]) {
      expect(parts.join('\n')).toContain(`Question number ${number}?`)
    }
    expect(parts.at(-1)).toContain('one line per question')
  }

  it('splits the first prompt', async () => {
    const { client, runtime } = createRuntime()

    await runtime.deliverConversation(
      { chatType: 'dm', channelId: 'channel-1' },
      {
        sessionId: 'session-1',
        eventId: 'msg-1',
        getSnapshot: async () => ({
          messageId: 'msg-1',
          text: '',
          deliverySegments: [],
          completed: true,
          pendingInteraction: longInteraction
        })
      },
      1
    )

    expectWholeBatch(client.sendMessage.mock.calls.map(([, text]) => text))
  })

  it.each(['message', 'interaction'])(
    'splits the prompt that /pending shows (%s)',
    async (kind) => {
      const { send } = createRouter('weixin', longInteraction)
      const { client, runtime } = createRuntime(await send('/pending'))

      await runtime.processInboundMessage(
        {
          kind,
          chatType: 'dm',
          chatId: 'channel-1',
          interactionId: 'interaction-1',
          interactionToken: 'token-1',
          applicationId: 'app-1'
        },
        1
      )

      expectWholeBatch(
        kind === 'message'
          ? client.sendMessage.mock.calls.map(([, text]) => text)
          : [
              client.editOriginalInteractionResponse.mock.calls[0][2],
              ...client.sendInteractionFollowup.mock.calls.map(([, , text]) => text)
            ]
      )
    }
  )

  const process = (runtime: any, kind: string) =>
    runtime.processInboundMessage(
      {
        kind,
        chatType: 'dm',
        chatId: 'channel-1',
        interactionId: 'interaction-1',
        interactionToken: 'token-1',
        applicationId: 'app-1'
      },
      1
    )

  it.each(['message', 'interaction'])(
    'sends no further part once the runtime has stopped (%s)',
    async (kind) => {
      const { client, runtime } = createRuntime({ replies: ['a'.repeat(6_000)] })
      const first = kind === 'message' ? client.sendMessage : client.editOriginalInteractionResponse
      first.mockImplementation(async () => {
        runtime.stopRequested = true
        runtime.runId += 1
      })

      await process(runtime, kind)

      expect(first).toHaveBeenCalledOnce()
      expect(client.sendInteractionFollowup).not.toHaveBeenCalled()
    }
  )

  it.each([
    ['a question', [], longInteraction],
    ['the text before a question', ['Working on it.', 'Almost there.'], longInteraction],
    ['a final answer', ['Working on it.', 'Done.'], null]
  ])(
    'leaves the state of a reconnected chat alone while it sends %s',
    async (_name, texts, pendingInteraction) => {
      const { client, runtime, states } = createRuntime()
      const newState = { sourceMessageId: 'msg-2', segments: [] }
      client.sendMessage.mockImplementationOnce(async () => {
        runtime.stopRequested = true
        runtime.runId += 1
        states.set('discord:dm:channel-1', newState)
        return 'discord-msg-1'
      })

      await runtime.deliverConversation(
        { chatType: 'dm', channelId: 'channel-1' },
        {
          sessionId: 'session-1',
          eventId: 'msg-1',
          getSnapshot: async () => ({
            messageId: 'msg-1',
            text: '',
            deliverySegments: texts.map((text, index) => ({
              key: `msg-1:${index}:answer`,
              kind: 'answer',
              text,
              sourceMessageId: 'msg-1'
            })),
            completed: true,
            pendingInteraction
          })
        },
        1
      )

      expect(client.sendMessage).toHaveBeenCalledOnce()
      expect(states.get('discord:dm:channel-1')).toBe(newState)
    }
  )

  it('keeps the part that arrived when a follow-up fails', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const { client, runtime } = createRuntime({ replies: ['a'.repeat(6_000)] })
    client.sendInteractionFollowup.mockRejectedValueOnce(new Error('network'))

    await process(runtime, 'interaction')

    expect(client.editOriginalInteractionResponse).toHaveBeenCalledOnce()
    expect(client.editOriginalInteractionResponse.mock.calls[0][2]).toMatch(/^a+$/)
    expect(client.sendInteractionFollowup).toHaveBeenCalledTimes(2)
    expect(client.sendInteractionFollowup.mock.calls[1][2]).toContain('internal error')
    consoleError.mockRestore()
  })
})
