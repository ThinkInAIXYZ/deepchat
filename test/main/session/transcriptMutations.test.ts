import { describe, expect, it, vi } from 'vitest'
import { SessionTranscriptMutations } from '@/session/transcriptMutations'

describe('SessionTranscriptMutations', () => {
  it('replaces all legacy text blocks while preserving non-text blocks and attachments', async () => {
    const mention = { type: 'mention', category: 'prompts', id: 'review', content: 'Prompt' }
    const code = { type: 'code', content: 'const n = 7', language: 'ts' }
    const files = [{ name: 'notes.txt', path: '/repo/notes.txt' }]
    const message = {
      id: 'message-1',
      sessionId: 's1',
      orderSeq: 7,
      role: 'user',
      content: JSON.stringify({
        text: 'FirstSecondThird',
        files,
        content: [
          mention,
          { type: 'text', content: 'First' },
          code,
          { type: 'text', content: 'Second' },
          { type: 'text', content: 'Third' }
        ]
      })
    }
    const mutations = new SessionTranscriptMutations({
      transcript: {
        getMessage: () => message,
        updateMessageContent: (_id: string, content: string) => {
          message.content = content
        }
      },
      runtime: {
        assertNoActivePendingInputs: vi.fn(),
        cancelForTranscriptMutation: vi.fn(),
        invalidateTranscriptFrom: vi.fn()
      }
    } as any)

    const saved = await mutations.editUserMessage('s1', 'message-1', 'Replacement')
    expect(JSON.parse(saved.content)).toMatchObject({
      text: 'Replacement',
      files,
      content: [mention, { type: 'text', content: 'Replacement' }, code]
    })
  })

  it('rejects a stale edit rather than restoring a concurrently removed session grant', async () => {
    const reference = {
      type: 'session' as const,
      offset: 0,
      sessionId: 'source',
      title: 'Source',
      projectDir: null,
      tapeIncarnationId: 'original-incarnation'
    }
    let message = {
      id: 'message-1',
      sessionId: 's1',
      orderSeq: 7,
      role: 'user',
      content: JSON.stringify({ text: 'old', inlineItems: [reference] })
    }
    const cancellations: Array<() => void> = []
    const runtime = {
      assertNoActivePendingInputs: vi.fn(),
      cancelForTranscriptMutation: vi.fn(
        () => new Promise<void>((resolve) => cancellations.push(resolve))
      ),
      invalidateTranscriptFrom: vi.fn()
    }
    const transcript = {
      getMessage: vi.fn(() => ({ ...message })),
      updateMessageContent: vi.fn((_id: string, content: string) => {
        message = { ...message, content }
      })
    }
    const mutations = new SessionTranscriptMutations({ transcript, runtime } as any)
    const removing = mutations.editUserMessage('s1', 'message-1', 'removed', [])
    const retaining = mutations.editUserMessage('s1', 'message-1', 'stale', [reference])
    cancellations[0]()
    await removing
    cancellations[1]()
    await expect(retaining).rejects.toThrow('Message changed while editing')
    expect(JSON.parse(message.content)).toMatchObject({ text: 'removed' })
    expect(JSON.parse(message.content).inlineItems).toBeUndefined()
    expect(transcript.updateMessageContent).toHaveBeenCalledTimes(1)
    expect(runtime.invalidateTranscriptFrom).toHaveBeenCalledTimes(1)
  })
})
