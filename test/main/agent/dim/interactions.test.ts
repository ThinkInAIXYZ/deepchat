import { expect, it, vi } from 'vitest'
import type { SessionDatabase } from '@/session/data/database'
import { DimInteractions } from '@/agent/dim/interactions'
import { DimMethodError } from '@/agent/dim/pluginClient'
import type { DimSessionControls } from '@/agent/dim/sessionControls'
import { staleDimInteractionMessages } from '@shared/dimQuestions'

it('treats a native not-pending reply as stale only for the acknowledged question', async () => {
  const question = JSON.stringify([
    { id: '1', question: 'Continue?', options: [{ label: 'Yes' }, { label: 'No' }] }
  ])
  const database = {
    dimSessionBindingsTable: {
      get: () => ({ dimSessionId: 'native', branchId: 'main' })
    },
    deepchatMessagesTable: {
      get: () => ({
        role: 'assistant',
        session_id: 'session',
        status: 'pending',
        metadata: JSON.stringify({ dim: { sessionId: 'native', branchId: 'main' } }),
        content: JSON.stringify(
          ['first', 'second'].map((id) => ({
            type: 'action',
            action_type: 'question_request',
            status: 'pending',
            tool_call: { id },
            extra: { dimRequestId: 'request', dimQuestions: question }
          }))
        )
      })
    }
  }
  const notPending = new DimMethodError(-32000, 'No ask_user call is waiting for this answer', {
    appError: 'question_not_pending'
  })
  const invalid = new DimMethodError(-32602, 'Invalid answer', { appError: 'invalid_params' })
  const controls = {
    call: vi
      .fn()
      .mockRejectedValueOnce(notPending)
      .mockResolvedValueOnce({})
      .mockRejectedValueOnce(invalid)
      .mockRejectedValue(notPending)
  }
  const interactions = new DimInteractions(
    database as unknown as SessionDatabase,
    controls as unknown as DimSessionControls
  )
  const answer = (callId: string) =>
    interactions.respondToolInteraction('session', 'message', callId, {
      kind: 'question_option',
      optionLabel: 'Yes'
    })

  await expect(answer('first')).rejects.toBe(notPending)
  await expect(answer('first')).resolves.toEqual({ resumed: true })
  await expect(answer('second')).rejects.toBe(invalid)
  await expect(answer('second')).rejects.toBe(notPending)
  await expect(answer('first')).rejects.toThrow(staleDimInteractionMessages.noLongerPending)
})

it('handles malformed or non-object stored metadata and content without crashing', async () => {
  const controls = { call: vi.fn() } as unknown as DimSessionControls
  const makeInteractions = (metadata: string, content: string) =>
    new DimInteractions(
      {
        dimSessionBindingsTable: {
          get: () => ({ dimSessionId: 'native', branchId: 'main' })
        },
        deepchatMessagesTable: {
          get: () => ({
            role: 'assistant',
            session_id: 'session',
            status: 'pending',
            metadata,
            content
          })
        }
      } as unknown as SessionDatabase,
      controls
    )

  const response = { kind: 'question_option' as const, optionLabel: 'Yes' }
  await expect(
    makeInteractions('{invalid', '[]').respondToolInteraction('session', 'msg', 'call-1', response)
  ).rejects.toThrow(staleDimInteractionMessages.replacedScope)
  await expect(
    makeInteractions('[]', '[]').respondToolInteraction('session', 'msg', 'call-1', response)
  ).rejects.toThrow(staleDimInteractionMessages.replacedScope)

  const validMeta = JSON.stringify({ dim: { sessionId: 'native', branchId: 'main' } })
  await expect(
    makeInteractions(validMeta, '{invalid').respondToolInteraction(
      'session',
      'msg',
      'call-1',
      response
    )
  ).rejects.toThrow(staleDimInteractionMessages.noLongerPending)
  await expect(
    makeInteractions(validMeta, '{}').respondToolInteraction('session', 'msg', 'call-1', response)
  ).rejects.toThrow(staleDimInteractionMessages.noLongerPending)
  await expect(
    makeInteractions(validMeta, '[null]').respondToolInteraction(
      'session',
      'msg',
      'call-1',
      response
    )
  ).rejects.toThrow(staleDimInteractionMessages.noLongerPending)
  await expect(
    makeInteractions(validMeta, '[{}]').respondToolInteraction('session', 'msg', 'call-1', response)
  ).rejects.toThrow(staleDimInteractionMessages.noLongerPending)
})
