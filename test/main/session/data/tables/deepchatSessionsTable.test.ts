import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DeepChatSessionsTable } from '@/session/data/tables/deepchatSessions'

describe('DeepChatSessionsTable.updateSummaryStateIfMatches', () => {
  const run = vi.fn()
  const prepare = vi.fn()
  const db = {
    prepare
  } as any

  let table: DeepChatSessionsTable

  beforeEach(() => {
    run.mockReset()
    prepare.mockReset()
    prepare.mockReturnValue({ run })
    table = new DeepChatSessionsTable(db)
  })

  it('restores the v23 recovery migration for missing forward columns', () => {
    const get = vi.fn((param?: string) => {
      if (param === 'deepchat_sessions') {
        return { name: 'deepchat_sessions' }
      }

      return undefined
    })
    const all = vi.fn(() => [
      { name: 'id' },
      { name: 'provider_id' },
      { name: 'model_id' },
      { name: 'permission_mode' },
      { name: 'system_prompt' },
      { name: 'temperature' },
      { name: 'context_length' },
      { name: 'max_tokens' },
      { name: 'thinking_budget' },
      { name: 'reasoning_effort' },
      { name: 'verbosity' },
      { name: 'summary_text' },
      { name: 'summary_cursor_order_seq' },
      { name: 'summary_updated_at' }
    ])

    prepare.mockImplementation((sql: string) => {
      if (sql === "SELECT name FROM sqlite_master WHERE type='table' AND name=?") {
        return { get }
      }

      if (sql === 'PRAGMA table_info(deepchat_sessions)') {
        return { all }
      }

      throw new Error(`Unexpected SQL: ${sql}`)
    })

    expect(table.getLatestVersion()).toBe(31)

    expect(table.getMigrationSQL(23)).toBe(
      [
        'ALTER TABLE deepchat_sessions ADD COLUMN top_p REAL;',
        'ALTER TABLE deepchat_sessions ADD COLUMN timeout_ms INTEGER;',
        'ALTER TABLE deepchat_sessions ADD COLUMN force_interleaved_thinking_compat INTEGER;',
        'ALTER TABLE deepchat_sessions ADD COLUMN reasoning_visibility TEXT;',
        'ALTER TABLE deepchat_sessions ADD COLUMN image_generation_options_json TEXT;',
        'ALTER TABLE deepchat_sessions ADD COLUMN video_generation_options_json TEXT;',
        'ALTER TABLE deepchat_sessions ADD COLUMN memory_cursor_order_seq INTEGER;'
      ].join('\n')
    )

    expect(table.getMigrationSQL(24)).toBe(
      'ALTER TABLE deepchat_sessions ADD COLUMN timeout_ms INTEGER;'
    )
    expect(table.getMigrationSQL(27)).toBe(
      'ALTER TABLE deepchat_sessions ADD COLUMN image_generation_options_json TEXT;'
    )
    expect(table.getMigrationSQL(28)).toBe(
      'ALTER TABLE deepchat_sessions ADD COLUMN video_generation_options_json TEXT;'
    )
    expect(table.getMigrationSQL(29)).toBe('ALTER TABLE deepchat_sessions ADD COLUMN top_p REAL;')

    expect(table.getMigrationSQL(23)).toContain(
      'ALTER TABLE deepchat_sessions ADD COLUMN top_p REAL;'
    )
  })

  it('decodes persisted permission modes at the database boundary', () => {
    let permissionMode: string | null = 'default'
    prepare.mockImplementation((sql: string) => {
      if (sql === 'SELECT * FROM deepchat_sessions WHERE id = ?') {
        return {
          get: () => ({
            id: 's1',
            provider_id: 'openai',
            model_id: 'gpt-4',
            permission_mode: permissionMode
          })
        }
      }

      throw new Error(`Unexpected SQL: ${sql}`)
    })

    for (const [stored, expected] of [
      ['default', 'default'],
      ['auto_approve', 'auto_approve'],
      ['full_access', 'full_access'],
      ['unexpected', 'default'],
      [null, 'default']
    ] as const) {
      permissionMode = stored
      expect(table.get('s1')?.permission_mode).toBe(expected)
    }
  })
})
