import { afterEach, describe, expect, it, vi } from 'vitest'
import { extractWaitingInteraction } from '@/agent/shared/sessionUpdates'
import { SessionRuntimeEvents } from '@/session/runtimeEvents'

describe('SessionRuntimeEvents', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('isolates listener failures', () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {})
    const events = new SessionRuntimeEvents()
    const unsubscribe = events.subscribe(() => {
      throw new Error('listener failed')
    })

    try {
      expect(() =>
        events.publish({
          sessionId: 'session-1',
          kind: 'status',
          status: 'idle',
          updatedAt: Date.now()
        })
      ).not.toThrow()

      expect(consoleError).toHaveBeenCalledWith(
        '[SessionRuntimeEvents] Failed to publish session update:',
        expect.any(Error)
      )
    } finally {
      unsubscribe()
    }
  })

  it('returns the earliest pending waiting interaction', () => {
    const waitingInteraction = extractWaitingInteraction(
      [
        {
          type: 'tool_call',
          status: 'pending',
          timestamp: 1,
          tool_call: { id: 'tc1', name: 'ask_one', params: '{}', response: '' }
        },
        {
          type: 'action',
          action_type: 'question_request',
          status: 'pending',
          timestamp: 2,
          content: 'First',
          tool_call: { id: 'tc1', name: 'ask_one', params: '{}' },
          extra: { needsUserAction: true, questionText: 'First' }
        },
        {
          type: 'tool_call',
          status: 'pending',
          timestamp: 3,
          tool_call: { id: 'tc2', name: 'ask_two', params: '{}', response: '' }
        },
        {
          type: 'action',
          action_type: 'question_request',
          status: 'pending',
          timestamp: 4,
          content: 'Second',
          tool_call: { id: 'tc2', name: 'ask_two', params: '{}' },
          extra: { needsUserAction: true, questionText: 'Second' }
        }
      ],
      'message-1'
    )

    expect(waitingInteraction).toEqual({
      type: 'question',
      messageId: 'message-1',
      toolCallId: 'tc1',
      actionBlock: {
        type: 'action',
        action_type: 'question_request',
        status: 'pending',
        timestamp: 2,
        content: 'First',
        tool_call: { id: 'tc1', name: 'ask_one', params: '{}' },
        extra: { needsUserAction: true, questionText: 'First' }
      }
    })
  })
})
