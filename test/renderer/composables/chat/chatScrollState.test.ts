import { describe, expect, it } from 'vitest'
import {
  canAcceptChatScrollRequest,
  createChatScrollState,
  reduceChatScrollState,
  type ChatScrollRequest
} from '@/composables/chat/chatScrollState'
import { ChatScrollOperationArbiter } from '@/composables/chat/chatScrollOperationArbiter'
import { ChatScrollRequestQueue } from '@/composables/chat/chatScrollRequestQueue'

describe('chatScrollState', () => {
  it('prevents passive owners from pulling in the opposite controller mode', () => {
    const following = reduceChatScrollState(createChatScrollState(1), {
      type: 'restore-complete'
    })
    expect(canAcceptChatScrollRequest(following, 'auto-follow')).toBe(true)
    expect(canAcceptChatScrollRequest(following, 'measurement-anchor')).toBe(false)

    const reading = reduceChatScrollState(following, { type: 'user-gesture-start' })
    expect(canAcceptChatScrollRequest(reading, 'auto-follow')).toBe(false)
    expect(canAcceptChatScrollRequest(reading, 'session-restore')).toBe(false)
    expect(canAcceptChatScrollRequest(reading, 'measurement-anchor')).toBe(false)
    expect(canAcceptChatScrollRequest(reading, 'history-prepend')).toBe(false)

    const idleReading = reduceChatScrollState(reading, { type: 'user-gesture-end' })
    expect(canAcceptChatScrollRequest(idleReading, 'measurement-anchor')).toBe(true)
    expect(canAcceptChatScrollRequest(idleReading, 'history-prepend')).toBe(true)
  })

  it('rejects a late session restore once the user explicitly navigated', () => {
    const navigating = reduceChatScrollState(createChatScrollState(1), {
      type: 'explicit-navigation-start'
    })
    expect(canAcceptChatScrollRequest(navigating, 'session-restore')).toBe(false)

    const navigated = reduceChatScrollState(navigating, { type: 'explicit-navigation-complete' })
    expect(navigated.mode).toBe('following')
    expect(canAcceptChatScrollRequest(navigated, 'session-restore')).toBe(false)
    expect(canAcceptChatScrollRequest(navigated, 'auto-follow')).toBe(true)

    const nextSession = reduceChatScrollState(navigated, { type: 'begin-session', sessionEpoch: 2 })
    expect(canAcceptChatScrollRequest(nextSession, 'session-restore')).toBe(true)
  })
})

describe('ChatScrollRequestQueue', () => {
  const request = (
    id: number,
    reason: ChatScrollRequest['reason'],
    sessionEpoch = 1
  ): ChatScrollRequest => ({
    id,
    sessionEpoch,
    reason,
    target: { kind: 'absolute', top: id * 10 }
  })

  it('keeps only the highest-priority request for one frame', () => {
    const queue = new ChatScrollRequestQueue()
    queue.enqueue(request(1, 'measurement-anchor'))
    queue.enqueue(request(2, 'auto-follow'))
    queue.enqueue(request(3, 'search-navigation'))
    queue.enqueue(request(4, 'history-prepend'))

    expect(queue.take(1)?.id).toBe(3)
    expect(queue.take(1)).toBeNull()
  })
})

describe('ChatScrollOperationArbiter', () => {
  const request = (
    id: number,
    reason: ChatScrollRequest['reason'],
    sessionEpoch = 1
  ): ChatScrollRequest => ({
    id,
    sessionEpoch,
    reason,
    target: { kind: 'absolute', top: id * 100 }
  })

  it('coalesces repeated requests from the same owner without creating a second operation', () => {
    const arbiter = new ChatScrollOperationArbiter()
    arbiter.offer(request(1, 'auto-follow'))

    const result = arbiter.offer(request(2, 'auto-follow'))

    expect(result.accepted).toBe(true)
    expect(result.replacedRequestId).toBeNull()
    expect(arbiter.active?.id).toBe(2)
    expect(arbiter.active?.target).toEqual({ kind: 'absolute', top: 200 })
  })
})
