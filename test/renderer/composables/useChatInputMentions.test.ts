import { describe, expect, it } from 'vitest'
import { type MCPToolDefinition, type PromptListEntry } from '@shared/types/mcp'
import {
  filterSlashSuggestionItems,
  flattenPromptResultToText,
  createManualCompactionSuggestion,
  resolveSlashSelectionAction,
  shouldShowManualCompactionCommand,
  sortSlashSuggestionItems
} from '@/components/chat/mentions/utils'

describe('flattenPromptResultToText', () => {
  it('extracts ordered text segments from prompt messages', () => {
    const promptResult = {
      messages: [
        { role: 'user', content: { type: 'text', text: 'First block' } },
        {
          role: 'assistant',
          content: [
            { type: 'text', text: 'Second block' },
            { type: 'text', text: 'Third block' }
          ]
        }
      ]
    }

    expect(flattenPromptResultToText(promptResult)).toBe(
      'First block\n\nSecond block\n\nThird block'
    )
  })
})

describe('resolveSlashSelectionAction', () => {
  it('dispatches the manual compaction command directly', () => {
    const item = createManualCompactionSuggestion('Compact conversation context')

    expect(item).toMatchObject({
      id: 'command:compact',
      category: 'command',
      label: '/compact'
    })
    expect(resolveSlashSelectionAction(item)).toEqual({
      kind: 'send-command',
      command: '/compact'
    })
  })
})

describe('manual compaction slash visibility', () => {
  it('only shows manual compaction for idle DeepChat sessions', () => {
    expect(
      shouldShowManualCompactionCommand({
        sessionId: 's1',
        isAcpSession: false,
        isGenerating: false
      })
    ).toBe(true)
    expect(
      shouldShowManualCompactionCommand({
        sessionId: 's1',
        isAcpSession: false,
        isGenerating: true
      })
    ).toBe(false)
    expect(
      shouldShowManualCompactionCommand({
        sessionId: 's1',
        isAcpSession: true,
        isGenerating: false
      })
    ).toBe(false)
    expect(
      shouldShowManualCompactionCommand({
        sessionId: null,
        isAcpSession: false,
        isGenerating: false
      })
    ).toBe(false)
  })
})

describe('filterSlashSuggestionItems', () => {
  it('keeps the full default slash list when query is empty', () => {
    const items = sortSlashSuggestionItems([
      {
        id: 'command:plan',
        category: 'command',
        label: '/plan',
        payload: { name: 'plan', description: '', input: null }
      },
      { id: 'skill:review', category: 'skill', label: 'review', payload: { name: 'review' } },
      {
        id: 'prompt:summarize',
        category: 'prompt',
        label: 'summarize',
        payload: { name: 'summarize', client: { name: 'custom', icon: '' } } as PromptListEntry
      },
      ...Array.from({ length: 25 }, (_, index) => ({
        id: `tool:server:tool-${index + 1}`,
        category: 'tool' as const,
        label: `tool-${index + 1}`,
        payload: {} as MCPToolDefinition
      }))
    ])

    const filtered = filterSlashSuggestionItems(items, '')

    expect(filtered).toHaveLength(items.length)
    expect(filtered.at(-1)?.category).toBe('tool')
    expect(filtered.some((item) => item.label === 'tool-25')).toBe(true)
  })
})
