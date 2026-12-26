import { expect, it } from 'vitest'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import type { DimEvent } from '@/agent/dim/sessionConnection'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import { projectDimEvent } from '@/agent/dim/messageProjection'
import { observeDimNotificationHooks } from '@/agent/dim/notificationHooks'

const record = (id: string, metadata = '{}'): ChatMessageRecord => ({
  id,
  sessionId: 'desktop',
  orderSeq: 1,
  role: 'user',
  content: JSON.stringify({ text: 'original', files: [], links: [], search: false, think: false }),
  status: 'sent',
  isContextEdge: 0,
  metadata,
  createdAt: 1,
  updatedAt: 1
})

const binding = (): DimSessionBinding => ({
  sessionId: 'desktop',
  dimSessionId: 'native',
  branchId: 'main',
  generation: 1,
  cursor: '0',
  nextOrderSeq: 1,
  activeTurnId: 'turn',
  assistantMessageId: 'assistant',
  status: 'generating'
})

const event = (name: string, sequence: number, data: DimEvent['data']): DimEvent => ({
  id: `event-${sequence}`,
  sequence,
  create_at: Date.now(),
  type: 'input',
  name,
  data
})

it('keeps a reordered scheduler raw block out of desktop notifications', () => {
  const projected = binding()
  const messages = new Map<string, ChatMessageRecord>()
  const inputs = new Map<string, DimEvent>()
  const notifications: string[] = []
  const notify = observeDimNotificationHooks(
    {
      newSessionsTable: { get: () => ({ agent_id: 'deepchat', project_dir: '/tmp' }) },
      deepchatSessionsTable: { get: () => ({ provider_id: 'provider', model_id: 'model' }) }
    } as unknown as Parameters<typeof observeDimNotificationHooks>[0],
    {
      isObserved: (name) => name === 'UserPromptSubmit',
      notify: (item) => notifications.push(item.event)
    }
  )
  const apply = (current: DimSessionBinding, input: DimEvent) => {
    const projection = projectDimEvent(
      current,
      input,
      (id) => messages.get(id) ?? null,
      (id) => inputs.get(id) ?? null
    )
    for (const item of projection.inputEvents ?? []) inputs.set(item.id, item)
    for (const id of projection.consumedInputs ?? []) inputs.delete(id)
    for (const message of projection.messages) messages.set(message.id, message)
    notify(projection)
    return projection.binding
  }
  let current = projected
  current = apply(
    current,
    event('message', 1, {
      submission_id: 'qop:operation:original',
      mode: 'queue',
      user: { content: [{ type: 'text', text: 'scheduled wake' }] },
      blocks: [{ type: 'raw', text: '<dim-scheduler kind="wakeup">wake</dim-scheduler>' }]
    })
  )
  current = apply(current, event('applied', 2, { input_id: 'event-1', mode: 'queue' }))
  const consumed = projectDimEvent(
    current,
    event('consumed', 3, { input_id: 'event-1' }),
    (id) => messages.get(id) ?? null,
    (id) => inputs.get(id) ?? null
  )
  notify(consumed)
  current = consumed.binding
  expect(consumed.nonOperator).toBe(true)
  expect(notifications).toEqual([])

  current = apply(
    binding(),
    event('message', 4, {
      submission_id: 'qop:operation:cron',
      mode: 'queue',
      user: { content: [{ type: 'text', text: 'desktop cron' }] },
      blocks: []
    })
  )
  apply(current, event('applied', 5, { input_id: 'event-4', mode: 'queue' }))
  apply(current, event('consumed', 6, { input_id: 'event-4' }))
  expect(notifications).toEqual(['UserPromptSubmit'])
})

it('keeps reused retry messages as the notification identity', () => {
  const previous = record('reused', JSON.stringify({ dim: { submissionId: 'old' } }))
  const messages = new Map([[previous.id, previous]])
  const inputs = new Map<string, DimEvent>([
    [
      'submission:retry-sub',
      event('representation', 1, {
        reuseUserMessage: { messageId: previous.id, orderSeq: 1, createdAt: 1 }
      })
    ],
    [
      'retry-input',
      event('message', 2, {
        submission_id: 'retry-sub',
        mode: 'queue',
        user: { content: [{ type: 'text', text: 'retried' }] }
      })
    ]
  ])
  const notifications: string[] = []
  const notify = observeDimNotificationHooks(
    {
      newSessionsTable: { get: () => ({ agent_id: 'deepchat', project_dir: '/tmp' }) },
      deepchatSessionsTable: { get: () => ({ provider_id: 'provider', model_id: 'model' }) }
    } as unknown as Parameters<typeof observeDimNotificationHooks>[0],
    {
      isObserved: (name) => name === 'UserPromptSubmit',
      notify: (item) => notifications.push(item.event)
    }
  )
  const projection = projectDimEvent(
    binding(),
    event('consumed', 3, { input_id: 'retry-input' }),
    (id) => messages.get(id) ?? null,
    (id) => inputs.get(id) ?? null
  )
  notify(projection)
  expect(projection.messages.map((message) => message.id)).toEqual([previous.id])
  expect(notifications).toEqual(['UserPromptSubmit'])
})
