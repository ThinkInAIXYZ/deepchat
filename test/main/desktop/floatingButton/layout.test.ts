import { describe, expect, it } from 'vitest'
import { buildFloatingWidgetSnapshot } from '@/desktop/floatingButton/layout'

describe('floating widget layout helpers', () => {
  it('sorts all regular agent sessions with in-progress sessions first', () => {
    const snapshot = buildFloatingWidgetSnapshot(
      [
        {
          id: 'done-1',
          agentId: 'deepchat',
          title: 'Done session',
          projectDir: null,
          isPinned: false,
          isDraft: false,
          createdAt: 1,
          updatedAt: 10,
          status: 'idle',
          providerId: 'openai',
          modelId: 'gpt-5.4'
        },
        {
          id: 'running-1',
          agentId: 'deepchat',
          title: 'Running session',
          projectDir: null,
          isPinned: false,
          isDraft: false,
          createdAt: 1,
          updatedAt: 9,
          status: 'generating',
          providerId: 'openai',
          modelId: 'gpt-5.4'
        },
        {
          id: 'acp-1',
          agentId: 'acp-agent',
          title: 'ACP session',
          projectDir: null,
          isPinned: false,
          isDraft: false,
          createdAt: 1,
          updatedAt: 99,
          status: 'generating',
          providerId: 'acp',
          modelId: 'acp-agent'
        }
      ],
      [
        {
          id: 'deepchat',
          name: 'DeepChat',
          type: 'deepchat',
          enabled: true,
          icon: undefined,
          avatar: null
        },
        {
          id: 'acp-agent',
          name: 'ACP Agent',
          type: 'acp',
          enabled: true,
          icon: 'https://example.com/acp-agent.svg',
          avatar: null
        }
      ],
      false
    )

    expect(snapshot.activeCount).toBe(2)
    expect(snapshot.sessions.map((session) => session.id)).toEqual(['acp-1', 'running-1', 'done-1'])
    expect(snapshot.sessions.map((session) => session.status)).toEqual([
      'in_progress',
      'in_progress',
      'done'
    ])
    expect(snapshot.sessions[0]?.agent).toMatchObject({
      id: 'acp-agent',
      name: 'ACP Agent',
      type: 'acp',
      icon: 'https://example.com/acp-agent.svg'
    })
  })
})
