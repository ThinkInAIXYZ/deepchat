import { describe, expect, it, vi } from 'vitest'
import type { CronJob, CronJobRun } from '@shared/cronJobs'
import type { AssistantMessageBlock } from '@shared/types/agent-interface'
import type { RemoteChannel } from '@shared/types/remote'
import { buildAssistantDeliverySegments } from '@shared/lib/assistantDeliverySegments'
import { RemoteDelivery } from '@/remote/delivery/service'

const ENDPOINTS: Record<string, { endpointKey: string; chatId: string }> = {
  telegram: { endpointKey: 'telegram:100:0', chatId: '100' },
  discord: { endpointKey: 'discord:dm:200', chatId: '200' },
  feishu: { endpointKey: 'feishu:oc_1:root', chatId: 'oc_1' }
}

const createDelivery = (channel: RemoteChannel) => {
  const sendMessage = vi.fn(async (_chatId: string, _text: string) => {})
  const channelManager = { getAdapter: () => ({ connected: true, sendMessage }) }
  const binding = { ...ENDPOINTS[channel], threadId: null }
  const delivery = new RemoteDelivery(channelManager as never, async () => [binding] as never)
  const deliver = (outputPreview: string, mode: 'summary' | 'full' = 'summary') =>
    delivery.deliver({
      job: { id: 'job-1', name: 'Morning report' } as CronJob,
      run: {
        id: 'run-1',
        status: 'completed',
        error: null,
        outputPreview,
        scheduledAt: 0,
        sessionId: 'session-1'
      } as CronJobRun,
      target: { type: 'remote', remoteId: channel, channelId: binding.endpointKey, mode }
    })
  return { deliver, sent: () => sendMessage.mock.calls.map(([, text]) => text as string) }
}

// The run stores its tool log first and its answer last, as the executor formats it.
const outputWithToolCalls = (count: number, answer: string): string => {
  const blocks = [
    ...Array.from({ length: count }, (_, index) => ({
      type: 'tool_call',
      status: 'success',
      timestamp: 0,
      tool_call: {
        id: `call-${index}`,
        name: 'web_fetch',
        params: JSON.stringify({ url: `https://example.com/${'news/'.repeat(24)}${index}` })
      }
    })),
    { type: 'content', status: 'success', timestamp: 0, content: answer }
  ] as AssistantMessageBlock[]
  return buildAssistantDeliverySegments('message-1', blocks)
    .map((segment) => `${segment.kind === 'process' ? 'Process' : 'Answer'}\n${segment.text}`)
    .join('\n\n')
}

describe('RemoteDelivery', () => {
  it.each([
    ['telegram', 4096],
    ['discord', 2000]
  ] as const)('delivers the answer of a long run to %s', async (channel, platformLimit) => {
    const { deliver, sent } = createDelivery(channel)

    await deliver(outputWithToolCalls(30, 'Three things changed overnight.'))

    expect(sent()[0]).toContain('Scheduled task "Morning report" completed.')
    expect(sent().at(-1)).toContain('Three things changed overnight.')
    expect(sent().every((text) => text.length <= platformLimit)).toBe(true)
  })

  it('keeps the run details of a long result in full mode', async () => {
    const { deliver, sent } = createDelivery('telegram')

    await deliver('word '.repeat(2000), 'full')

    expect(sent().at(-1)).toContain('Session ID: session-1')
  })

  it('sends a short result as one message', async () => {
    const { deliver, sent } = createDelivery('discord')

    await deliver('Answer\nNothing new.')

    expect(sent()).toEqual(['Scheduled task "Morning report" completed.\n\nAnswer\nNothing new.'])
  })

  it('leaves splitting to the Feishu client', async () => {
    const { deliver, sent } = createDelivery('feishu')

    await deliver('word '.repeat(4000))

    expect(sent()).toHaveLength(1)
  })
})
