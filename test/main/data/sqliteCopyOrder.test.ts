import { describe, expect, it, vi } from 'vitest'
import { orderSqliteTablesForCopy } from '@/data/sqliteCopyOrder'

function createDatabase(foreignKeys: Record<string, string[]>) {
  return {
    prepare: vi.fn((sql: string) => {
      const match = sql.match(/foreign_key_list\("([^"]+)"\)/u)
      const tableName = match?.[1] ?? ''
      return {
        all: vi.fn(() => (foreignKeys[tableName] ?? []).map((table) => ({ table })))
      }
    })
  }
}

describe('SQLite copy ordering', () => {
  it('rejects cyclic immediate dependencies instead of using an unsafe fallback', () => {
    const database = createDatabase({ left: ['right'], right: ['left'] })

    expect(() =>
      orderSqliteTablesForCopy(database as never, [{ name: 'left' }, { name: 'right' }])
    ).toThrow('Cyclic SQLite copy dependencies: left, right')
  })
})
