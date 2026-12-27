import { describe, expect, it, vi } from 'vitest'
import type { SessionWaitingInteraction } from '@/session/runtimeEvents'
import { RemoteDelivery } from '@/remote/delivery/service'
import { CronJobDeliveryRouter } from '@/scheduler/deliveryRouter'

const target = {
  type: 'remote',
  remoteId: 'telegram',
  channelId: 'telegram:100:0',
  mode: 'summary'
}

const deliverWaiting = async (
  type: SessionWaitingInteraction['type'],
  actionBlock: Partial<SessionWaitingInteraction['actionBlock']>,
  notifyOnFailure = true
): Promise<string[]> => {
  const sendMessage = vi.fn(async (_chatId: string, _text: string) => {})
  const delivery = new RemoteDelivery(
    { getAdapter: () => ({ connected: true, sendMessage }) } as never,
    async () => [{ endpointKey: 'telegram:100:0', chatId: '100', threadId: null }] as never
  )
  const router = new CronJobDeliveryRouter({ recordDelivery: vi.fn() } as never, {
    deliverCronJobResult: (input) => delivery.deliver(input)
  })
  await router.deliver({
    job: {
      id: 'job-1',
      name: 'Morning report',
      delivery: { targets: [target], suppressSuccessNotification: false, notifyOnFailure }
    } as never,
    run: { id: 'run-1', status: 'running', outputPreview: 'Partial output' } as never,
    waiting: { type, messageId: 'message-1', toolCallId: 'call-1', actionBlock } as never
  })
  return sendMessage.mock.calls.map(([, text]) => text)
}

describe('scheduled runs that wait for the user', () => {
  it('sends the question to the chat', async () => {
    expect(await deliverWaiting('question', { content: 'Which branch should I use?' })).toEqual([
      'Scheduled task "Morning report" is waiting for you.\n\nWhich branch should I use?\n\nOpen its session in DeepChat to respond.'
    ])
  })

  it('names the tool that needs approval', async () => {
    const [text] = await deliverWaiting('permission', { tool_call: { name: 'exec' } })
    expect(text).toContain('The agent needs your approval to use exec.')
  })

  it('stays silent when failure notifications are off', async () => {
    expect(await deliverWaiting('question', { content: 'Which branch?' }, false)).toEqual([])
  })
})
