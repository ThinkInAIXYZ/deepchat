import { describe, expect, it } from 'vitest'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import {
  projectTapeInspectorAssistantActivities,
  projectTapeInspectorMessagePreview,
  selectTapeInspectorRequestContext,
  selectTapeInspectorRequestObservation,
  selectTapeInspectorRequestRowActivity
} from '@/components/tape-inspector/messagePreview'

function message(
  role: ChatMessageRecord['role'],
  content: unknown,
  overrides: Partial<ChatMessageRecord> = {}
): ChatMessageRecord {
  return {
    id: 'message-1',
    sessionId: 'session-1',
    orderSeq: 1,
    role,
    content: typeof content === 'string' ? content : JSON.stringify(content),
    status: 'sent',
    isContextEdge: 0,
    metadata: '{}',
    createdAt: 100,
    updatedAt: 100,
    ...overrides
  }
}

describe('Tape Inspector message preview', () => {
  it('fails closed for malformed or non-visible content', () => {
    expect(projectTapeInspectorMessagePreview(message('user', '{broken'))).toBeNull()
    expect(
      projectTapeInspectorMessagePreview(
        message('assistant', [
          { type: 'reasoning_content', status: 'success', timestamp: 1, content: 'hidden' }
        ])
      )
    ).toBeNull()
  })

  it('selects the latest visible block before a model request instead of the final message', () => {
    const assistant = message('assistant', [
      { type: 'content', status: 'success', timestamp: 150, content: 'First answer' },
      {
        id: 'tool-1',
        type: 'tool_call',
        status: 'success',
        timestamp: 250,
        tool_call: { server_name: 'files', name: 'read_file', response: 'private result' }
      },
      { type: 'reasoning_content', status: 'success', timestamp: 275, content: 'private' },
      { type: 'content', status: 'success', timestamp: 300, content: 'Ambiguous same tick' },
      { type: 'content', status: 'success', timestamp: 350, content: 'Final answer' }
    ])

    const context = selectTapeInspectorRequestContext({
      activities: projectTapeInspectorAssistantActivities(assistant),
      before: 300
    })

    expect(context.map(({ kind, preview }) => ({ kind, preview }))).toEqual([
      { kind: 'tool', preview: 'files / read_file' },
      { kind: 'assistant', preview: 'First answer' }
    ])
    expect(context.map((activity) => activity.preview)).not.toContain('Final answer')
    expect(context.map((activity) => activity.preview)).not.toContain('Ambiguous same tick')
    expect(context.map((activity) => activity.text)).not.toContain('private result')
  })

  it('selects final accumulated blocks by exact request and attempt identity', () => {
    const assistant = message('assistant', [
      {
        type: 'content',
        status: 'success',
        timestamp: 200,
        content: 'Earlier attempt',
        extra: { providerLogicalRound: 1, providerRequestSeq: 2, providerPhysicalAttempt: 1 }
      },
      {
        type: 'reasoning_content',
        status: 'success',
        timestamp: 300,
        content: 'Final attempt reasoning',
        extra: { providerLogicalRound: 1, providerRequestSeq: 2, providerPhysicalAttempt: 2 }
      },
      {
        type: 'content',
        status: 'success',
        timestamp: 310,
        content: 'Final answer',
        extra: { providerLogicalRound: 1, providerRequestSeq: 2, providerPhysicalAttempt: 2 }
      },
      {
        type: 'content',
        status: 'success',
        timestamp: 320,
        content: 'Different logical round',
        extra: { providerLogicalRound: 2, providerRequestSeq: 2, providerPhysicalAttempt: 2 }
      }
    ])

    const observation = selectTapeInspectorRequestObservation({
      activities: projectTapeInspectorAssistantActivities(assistant),
      createdAt: 250,
      requestSeq: 2,
      logicalRound: 1,
      physicalAttempt: 2
    })

    expect(observation.afterBasis).toBe('identity')
    expect(observation.after.map((activity) => activity.text)).toEqual([
      'Final answer',
      'Final attempt reasoning'
    ])
    expect(selectTapeInspectorRequestRowActivity(observation)).toMatchObject({
      relation: 'output',
      activity: { text: 'Final answer' }
    })
  })

  it('projects generated reasoning, tool arguments, errors, and media without tool results', () => {
    const assistant = message('assistant', [
      {
        type: 'reasoning_content',
        status: 'success',
        timestamp: 100,
        content: 'Inspect the data'
      },
      {
        type: 'tool_call',
        status: 'success',
        timestamp: 110,
        tool_call: {
          server_name: 'files',
          name: 'read_file',
          params: '{"path":"sales.csv"}',
          response: 'large private tool result'
        }
      },
      { type: 'error', status: 'error', timestamp: 120, content: 'Provider failed' },
      { type: 'image', status: 'success', timestamp: 130, image_data: {} }
    ])

    const activities = projectTapeInspectorAssistantActivities(assistant)

    expect(activities.map((activity) => activity.kind)).toEqual([
      'reasoning',
      'tool',
      'error',
      'media'
    ])
    expect(activities[1].text).toBe('files / read_file\n{"path":"sales.csv"}')
    expect(activities[1].text).not.toContain('large private tool result')
    expect(
      selectTapeInspectorRequestRowActivity({
        before: [],
        after: [activities[1]],
        afterBasis: 'identity',
        afterTruncated: false
      })?.activity.preview
    ).toBe('files / read_file')
  })
})
