import { describe, expect, it, vi } from 'vitest'
import type { AssistantMessageBlock } from '@shared/types/agent-interface'
import { FeishuCommandRouter } from '@/remote/channels/feishu/commandRouter'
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
        dimQuestions: JSON.stringify(questions),
        questionText: questions.map((question) => question.question).join('\n'),
        questionOptions: questions[0].options,
        questionMultiple: true,
        questionCustom: false
      }
    } as AssistantMessageBlock
  ]
)!

const createRouter = (channel: 'telegram' | 'feishu') => {
  const respondToPendingInteraction = vi
    .fn()
    .mockResolvedValue({ waitingForUserMessage: false, execution: null })
  const deps = {
    authGuard: { ensureAuthorized: vi.fn().mockReturnValue({ ok: true, userId: 1 }) },
    runner: {
      getPendingInteraction: vi.fn().mockResolvedValue(interaction),
      respondToPendingInteraction
    },
    bindingStore: {
      getEndpointKey: vi.fn().mockReturnValue(`${channel}:1:0`),
      createPendingInteractionState: vi.fn().mockReturnValue('token')
    },
    getPollerStatus: vi.fn(),
    getRuntimeStatus: vi.fn()
  } as any
  const router =
    channel === 'telegram' ? new RemoteCommandRouter(deps) : new FeishuCommandRouter(deps)
  const send = async (text: string) =>
    await router.handleMessage({
      kind: 'message',
      chatId: '1',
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
})
