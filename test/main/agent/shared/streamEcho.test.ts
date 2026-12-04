import { createDeepChatOutputProjection } from '@/session/outputProjection'
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import type { StreamState, IoParams } from '@/agent/shared/messageStream'
import { createState } from '@/agent/shared/messageStream'

vi.mock('@/events', () => ({
  STREAM_EVENTS: {
    RESPONSE: 'stream:response',
    END: 'stream:end',
    ERROR: 'stream:error'
  }
}))

import { startEcho } from '@/agent/shared/streamEcho'
import { accumulate } from '@/agent/shared/streamAccumulator'

const publishDeepchatEvent = vi.fn()

function getStreamUpdatedCalls() {
  return (publishDeepchatEvent as ReturnType<typeof vi.fn>).mock.calls.filter(
    ([eventName]) => eventName === 'chat.stream.updated'
  )
}

function createIo(): IoParams {
  return {
    sessionId: 's1',
    requestId: 'req-1',
    messageId: 'm1',
    providerId: 'acp',
    modelId: 'dimcode',
    messageStore: {
      updateAssistantContent: vi.fn()
    } as any,
    abortSignal: new AbortController().signal,
    output: createDeepChatOutputProjection({
      publishEvent: publishDeepchatEvent,
      publishSessionUpdate: vi.fn()
    })
  }
}

describe('echo', () => {
  let state: StreamState
  let io: IoParams

  beforeEach(() => {
    vi.useFakeTimers()
    vi.setSystemTime(new Date(0))
    vi.clearAllMocks()
    state = createState()
    io = createIo()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('drives a multi-token stream end-to-end with monotonic revisions per dirty bump', () => {
    const echo = startEcho(state, io)

    accumulate(state, { type: 'text', content: 'Hello ' })
    accumulate(state, { type: 'text', content: 'world' })
    echo.schedule()
    vi.advanceTimersByTime(130)
    let flushes = getStreamUpdatedCalls()
    expect(flushes).toHaveLength(1)
    expect(flushes[0]?.[1]).toMatchObject({ revision: 2 })

    vi.advanceTimersByTime(150)
    accumulate(state, { type: 'text', content: '!' })
    echo.schedule()
    vi.advanceTimersByTime(130)
    flushes = getStreamUpdatedCalls()
    expect(flushes).toHaveLength(2)
    expect(flushes[1]?.[1]).toMatchObject({ revision: 3 })

    echo.flush()
    echo.flush()
    flushes = getStreamUpdatedCalls()
    expect(flushes).toHaveLength(4)
    expect(flushes[2]?.[1]).toMatchObject({ revision: 3 })
    expect(flushes[3]?.[1]).toMatchObject({ revision: 3 })

    expect(state.blocksRevision).toBe(3)

    echo.stop()
  })

  it('keeps opaque provider replay out of renderer snapshots without mutating persistence state', () => {
    const blocks = [
      {
        id: 'ws_1',
        type: 'search' as const,
        status: 'success' as const,
        timestamp: 1,
        extra: {
          actionType: 'search',
          engine: undefined,
          nested: [{ value: 1 }],
          providerReplayJson: JSON.stringify({ private: 'x'.repeat(1024) })
        }
      }
    ]

    state.blocks = blocks
    startEcho(state, io).flush()
    const cloned = getStreamUpdatedCalls().at(-1)?.[1].blocks

    expect(cloned[0]?.extra).toEqual({ actionType: 'search', nested: [{ value: 1 }] })
    expect(cloned[0]?.extra?.nested[0]).not.toBe(blocks[0]?.extra?.nested[0])
    expect(io.messageStore.updateAssistantContent).toHaveBeenCalledWith('m1', blocks)
    expect(JSON.stringify(cloned)).not.toContain('providerReplayJson')
    expect(blocks[0]?.extra?.providerReplayJson).toContain('private')
  })
})
