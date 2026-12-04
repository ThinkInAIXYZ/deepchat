import { describe, it, expect } from 'vitest'
import type * as schema from '@agentclientprotocol/sdk'
import {
  AcpContentMapper,
  createAcpPromptTerminalEvents
} from '@/agent/acp/runtime/acpContentMapper'

const createNotification = <T extends schema.SessionNotification['update']>(
  sessionId: string,
  update: T
): schema.SessionNotification => ({
  sessionId,
  update
})

describe('ACP prompt stop reason mapping', () => {
  it.each([
    ['end_turn', [{ type: 'stop', stop_reason: 'complete' }]],
    ['max_tokens', [{ type: 'stop', stop_reason: 'max_tokens' }]],
    ['max_turn_requests', [{ type: 'stop', stop_reason: 'max_turn_requests' }]],
    [
      'cancelled',
      [
        { type: 'error', error_message: 'ACP prompt was cancelled by the agent.' },
        { type: 'stop', stop_reason: 'error' }
      ]
    ],
    [
      'refusal',
      [
        { type: 'error', error_message: 'ACP agent refused the prompt.' },
        { type: 'stop', stop_reason: 'error' }
      ]
    ]
  ] as const)('maps %s to its complete terminal event sequence', (input, expected) => {
    expect(createAcpPromptTerminalEvents(input)).toEqual(expected)
  })

})

describe('AcpContentMapper tool call handling', () => {
  it('projects terminal and diff content when raw output is absent', () => {
    const mapper = new AcpContentMapper((terminalId) =>
      terminalId === 'terminal-1'
        ? { output: 'README.md\r\n', truncated: false, exitStatus: { exitCode: 0 } }
        : null
    )

    const completion = mapper.map(
      createNotification('session-1', {
        sessionUpdate: 'tool_call',
        toolCallId: 'tool-content',
        title: 'exec',
        status: 'completed',
        content: [
          { type: 'terminal', terminalId: 'terminal-1' },
          {
            type: 'diff',
            path: '/tmp/file.txt',
            oldText: 'before',
            newText: 'after'
          }
        ]
      })
    )

    const end = completion.events.find((event) => event.type === 'tool_call_end')
    expect(end).toMatchObject({
      type: 'tool_call_end',
      tool_call_status: 'success'
    })
    expect(end?.type === 'tool_call_end' ? end.tool_call_response : '').toContain('README.md')
    expect(end?.type === 'tool_call_end' ? end.tool_call_response : '').toContain(
      'diff: /tmp/file.txt\n--- before\nbefore\n+++ after\nafter'
    )
  })

})

describe('AcpContentMapper plan handling', () => {
  it.each([
    {
      sessionUpdate: 'plan',
      entries: [{ content: 'Analyze requirements', status: 'completed', priority: 'high' }]
    },
    {
      sessionUpdate: 'plan_update',
      plan: {
        type: 'items',
        planId: 'plan-1',
        entries: [{ content: 'Implement feature', status: 'in_progress', priority: 'high' }]
      }
    },
    {
      sessionUpdate: 'plan_update',
      plan: { type: 'markdown', planId: 'plan-1', content: '- [ ] Implement feature' }
    },
    {
      sessionUpdate: 'plan_update',
      plan: { type: 'file', planId: 'plan-1', uri: 'file:///workspace/plan.md' }
    },
    { sessionUpdate: 'plan_removed', planId: 'plan-1' }
  ] satisfies schema.SessionNotification['update'][])(
    'ignores retired plan notifications without events or blocks: %j',
    (update) => {
      const mapper = new AcpContentMapper()
      const result = mapper.map(createNotification('session-1', update))

      expect(result.events).toEqual([])
      expect(result.blocks).toEqual([])
    }
  )
})

describe('AcpContentMapper mode handling', () => {
  it('emits reasoning event for mode change', () => {
    const mapper = new AcpContentMapper()

    const result = mapper.map(
      createNotification('session-1', {
        sessionUpdate: 'current_mode_update',
        currentModeId: 'code'
      })
    )

    const reasoningEvent = result.events.find((e) => e.type === 'reasoning')
    expect(reasoningEvent).toBeTruthy()
    expect(reasoningEvent?.reasoning_content).toContain('Mode changed to: code')
  })

})

describe('AcpContentMapper available commands handling', () => {
  it('normalizes available commands from ACP updates', () => {
    const mapper = new AcpContentMapper()

    const result = mapper.map(
      createNotification('session-1', {
        sessionUpdate: 'available_commands_update',
        availableCommands: [
          {
            name: ' review ',
            description: ' Run review ',
            input: { hint: 'ticket id' }
          },
          {
            name: 'plan',
            description: ''
          }
        ]
      })
    )

    expect(result.availableCommands).toEqual([
      {
        name: 'review',
        description: 'Run review',
        input: { hint: 'ticket id' }
      },
      {
        name: 'plan',
        description: '',
        input: null
      }
    ])
  })
})

describe('AcpContentMapper config options handling', () => {
  it('normalizes config_option_update payloads into config state', () => {
    const mapper = new AcpContentMapper()

    const result = mapper.map(
      createNotification('session-1', {
        sessionUpdate: 'config_option_update',
        configOptions: [
          {
            id: 'model',
            name: 'Model',
            category: 'model',
            type: 'select',
            currentValue: 'gpt-5',
            options: [
              { value: 'gpt-5', name: 'gpt-5' },
              { value: 'gpt-5-mini', name: 'gpt-5-mini' }
            ]
          },
          {
            id: 'safe_edits',
            name: 'Safe Edits',
            type: 'boolean',
            currentValue: true
          }
        ]
      })
    )

    expect(result.configState).toEqual({
      source: 'configOptions',
      options: [
        {
          id: 'model',
          label: 'Model',
          description: null,
          category: 'model',
          type: 'select',
          currentValue: 'gpt-5',
          options: [
            {
              value: 'gpt-5',
              label: 'gpt-5',
              description: null,
              groupId: null,
              groupLabel: null
            },
            {
              value: 'gpt-5-mini',
              label: 'gpt-5-mini',
              description: null,
              groupId: null,
              groupLabel: null
            }
          ]
        },
        {
          id: 'safe_edits',
          label: 'Safe Edits',
          description: null,
          type: 'boolean',
          category: null,
          currentValue: true
        }
      ]
    })
    expect(result.events).toHaveLength(0)
  })
})

describe('AcpContentMapper session metadata updates', () => {
  it('maps usage_update into ACP usage metadata without standard token usage', () => {
    const mapper = new AcpContentMapper()

    const result = mapper.map(
      createNotification('session-1', {
        sessionUpdate: 'usage_update',
        used: 42,
        size: 128,
        cost: { amount: 0.01, currency: 'USD' }
      })
    )

    expect(result.usage).toEqual({
      used: 42,
      size: 128,
      cost: { amount: 0.01, currency: 'USD' },
      meta: null
    })
    expect(result.events).toEqual([])
  })
})
