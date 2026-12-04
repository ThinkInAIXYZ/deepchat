import { describe, expect, it } from 'vitest'
import type { DisplayAssistantMessageBlock } from '@/features/chat-page/model/displayMessage'
import {
  type ActivityDurationLabels,
  buildAssistantRenderItems,
  formatActivityDuration
} from '@/components/message/messageActivityGroups'

const createBlock = (
  type: DisplayAssistantMessageBlock['type'],
  overrides: Partial<DisplayAssistantMessageBlock> = {}
): DisplayAssistantMessageBlock => ({
  type,
  status: 'success',
  timestamp: 1_000,
  ...overrides
})

const zhDurationLabels: ActivityDurationLabels = {
  day: '天',
  hour: '小时',
  minute: '分钟',
  second: '秒'
}

const enDurationLabels: ActivityDurationLabels = {
  day: 'd ',
  hour: 'h ',
  minute: 'm ',
  second: 's'
}

describe('messageActivityGroups', () => {
  it.each(['reasoning_content', 'artifact-thinking', 'tool_call', 'search'] as const)(
    'only groups %s activity when at least two visible blocks are present',
    (type) => {
      const first = createBlock(type, {
        id: 'first',
        content: 'Activity',
        extra: type === 'search' ? { actionType: 'search' } : undefined
      })
      const options = {
        messageId: 'm1',
        messageUpdatedAt: 12_000,
        shouldGroup: true
      }
      const singleItems = buildAssistantRenderItems({
        ...options,
        blocks: [first, createBlock('reasoning_content', { content: '' })]
      })

      expect(singleItems).toEqual([{ kind: 'block', key: 'm1:first:0', block: first }])

      const second = { ...first, id: 'second' }
      const pairedItems = buildAssistantRenderItems({ ...options, blocks: [first, second] })

      expect(pairedItems).toHaveLength(1)
      expect(pairedItems[0]).toMatchObject({ kind: 'activity-group', blocks: [first, second] })
    }
  )

  it('does not group legacy MCP search-result blocks as provider activity', () => {
    const legacySearch = createBlock('search', {
      id: 'legacy-search',
      extra: { label: 'mcp_web_search', total: 3 }
    })

    const items = buildAssistantRenderItems({
      messageId: 'm1',
      messageUpdatedAt: 70_000,
      shouldGroup: true,
      blocks: [createBlock('reasoning_content', { content: 'thinking' }), legacySearch]
    })

    expect(items).toHaveLength(2)
    expect(items[0]).toMatchObject({ kind: 'block', block: { type: 'reasoning_content' } })
    expect(items[1]).toMatchObject({ kind: 'block', block: legacySearch })
  })

  it('formats duration up to days, hours, minutes, and seconds', () => {
    expect(formatActivityDuration(8_900, zhDurationLabels)).toBe('8秒')
    expect(formatActivityDuration(192_000, zhDurationLabels)).toBe('3分钟12秒')
    expect(formatActivityDuration(7_449_000, zhDurationLabels)).toBe('2小时4分钟9秒')
    expect(formatActivityDuration(97_802_000, zhDurationLabels)).toBe('1天3小时10分钟2秒')

    expect(formatActivityDuration(192_000, enDurationLabels)).toBe('3m 12s')
  })
})
