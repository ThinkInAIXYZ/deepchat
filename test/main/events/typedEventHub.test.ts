import { describe, expect, it, vi } from 'vitest'
import { SessionEventRouter } from '@/events/sessionEventRouter'
import {
  TypedEventHub,
  TypedEventHubOverflowError,
  type TypedEventRecord
} from '@/events/typedEventHub'

function createHub(options: Partial<ConstructorParameters<typeof TypedEventHub>[0]> = {}): {
  hub: TypedEventHub
  broadcast: ReturnType<typeof vi.fn>
  send: ReturnType<typeof vi.fn>
} {
  const broadcast = vi.fn()
  const send = vi.fn()
  return {
    hub: new TypedEventHub({
      renderer: { broadcast, send },
      epoch: 'test-epoch',
      now: () => 123,
      ...options
    }),
    broadcast,
    send
  }
}

async function nextEvent(events: AsyncIterable<TypedEventRecord>): Promise<TypedEventRecord> {
  const result = await events[Symbol.asyncIterator]().next()
  if (result.done) throw new Error('Expected an event')
  return result.value
}

describe('TypedEventHub', () => {
  it('isolates run targets and replays retained events after a cursor', async () => {
    const { hub } = createHub()
    const runOne = hub.subscribe({ kind: 'run', runId: 'run-1' })
    const runTwo = hub.subscribe({ kind: 'run', runId: 'run-2' })

    hub.publish(
      'sessions.status.changed',
      { sessionId: 'run-1', status: 'generating', version: 1 },
      { kind: 'run', runId: 'run-1' }
    )
    const first = await nextEvent(runOne.events)
    expect(first.cursor).toBe('test-epoch_1:1')

    const replay = hub.subscribe(
      { kind: 'run', runId: 'run-1' },
      { afterCursor: runOne.initialCursor }
    )
    expect(replay.recoveryReason).toBeNull()
    await expect(nextEvent(replay.events)).resolves.toEqual(first)

    const runTwoIterator = runTwo.events[Symbol.asyncIterator]()
    const pendingRunTwo = runTwoIterator.next()
    runTwo.close()
    await expect(pendingRunTwo).resolves.toEqual({ value: undefined, done: true })
  })

  it('expires cursors when an evicted stream is recreated in the same process', () => {
    const { hub } = createHub({ maxStreams: 1 })
    const first = hub.subscribe({ kind: 'run', runId: 'run-1' })
    first.close()
    const other = hub.subscribe({ kind: 'run', runId: 'run-2' })
    other.close()

    const recreated = hub.subscribe(
      { kind: 'run', runId: 'run-1' },
      { afterCursor: first.initialCursor }
    )

    expect(recreated.recoveryReason).toBe('cursor_expired')
    expect(recreated.initialCursor).toBe('test-epoch_3:0')
  })

  it('expires a cursor when the global retention budget evicts its event', () => {
    const { hub } = createHub({ maxTotalRetainedBytes: 1024 })
    const first = hub.subscribe({ kind: 'run', runId: 'run-1' })
    first.close()
    hub.publish(
      'chat.stream.failed',
      {
        requestId: 'request-1',
        sessionId: 'run-1',
        messageId: 'message-1',
        failedAt: 1,
        error: 'x'.repeat(600)
      },
      { kind: 'run', runId: 'run-1' }
    )
    const second = hub.subscribe({ kind: 'run', runId: 'run-2' })
    second.close()
    hub.publish(
      'chat.stream.failed',
      {
        requestId: 'request-2',
        sessionId: 'run-2',
        messageId: 'message-2',
        failedAt: 2,
        error: 'y'.repeat(600)
      },
      { kind: 'run', runId: 'run-2' }
    )

    const replay = hub.subscribe(
      { kind: 'run', runId: 'run-1' },
      { afterCursor: first.initialCursor }
    )

    expect(replay.recoveryReason).toBe('cursor_expired')
    expect(replay.initialCursor).toBe('test-epoch_1:1')
    const retained = hub.subscribe(
      { kind: 'run', runId: 'run-2' },
      { afterCursor: second.initialCursor }
    )
    expect(retained.recoveryReason).toBeNull()
  })

  it('terminates a slow subscriber instead of growing its queue', async () => {
    const { hub } = createHub({ maxSubscriberEvents: 1, maxSubscriberBytes: 64 * 1024 })
    const subscription = hub.subscribe({ kind: 'run', runId: 'run-1' })

    hub.publish(
      'sessions.status.changed',
      { sessionId: 'run-1', status: 'generating', version: 1 },
      { kind: 'run', runId: 'run-1' }
    )
    hub.publish(
      'sessions.status.changed',
      { sessionId: 'run-1', status: 'idle', version: 2 },
      { kind: 'run', runId: 'run-1' }
    )

    await expect(nextEvent(subscription.events)).rejects.toBeInstanceOf(TypedEventHubOverflowError)
  })
})

describe('SessionEventRouter', () => {
  it('drops late content events after session ownership can no longer be resolved', () => {
    const { hub, broadcast, send } = createHub()
    const router = new SessionEventRouter({
      hub,
      resolveSessionRunId: () => undefined,
      getBoundRendererIds: () => []
    })

    router.publish('chat.stream.failed', {
      requestId: 'request-1',
      sessionId: 'deleted-session',
      messageId: 'message-1',
      failedAt: 123,
      error: 'late failure'
    })

    expect(broadcast).not.toHaveBeenCalled()
    expect(send).not.toHaveBeenCalled()
  })

  it('retries unknown ownership and invalidates cached ownership on session updates', async () => {
    const { hub, broadcast } = createHub()
    let runId: string | null | undefined
    const resolveSessionRunId = vi.fn(() => runId)
    const router = new SessionEventRouter({
      hub,
      resolveSessionRunId,
      getBoundRendererIds: () => []
    })
    const subscription = hub.subscribe({ kind: 'run', runId: 'cli-run' })
    const streamEvent = {
      requestId: 'request-1',
      sessionId: 'session-1',
      messageId: 'message-1',
      completedAt: 123
    }

    router.publish('chat.stream.completed', streamEvent)
    runId = null
    router.publish('chat.stream.completed', streamEvent)
    runId = 'cli-run'
    router.publish('sessions.updated', { sessionIds: ['session-1'], reason: 'updated' })
    router.publish('chat.stream.completed', streamEvent)

    expect(resolveSessionRunId).toHaveBeenCalledTimes(3)
    expect(broadcast).toHaveBeenCalledTimes(2)
    await expect(nextEvent(subscription.events)).resolves.toMatchObject({
      target: { kind: 'run', runId: 'cli-run' },
      event: 'chat.stream.completed'
    })
  })
})
