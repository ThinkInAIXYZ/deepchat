import { describe, expect, it, vi } from 'vitest'
import type { MCPServerConfig } from '@shared/types/mcp'
import { McpSettings } from '@/mcp/settings'
import { McpDatabase } from '@/mcp/data/database'

vi.mock('electron-store', () => ({ default: class {} }))

const sqliteModule = await import('better-sqlite3-multiple-ciphers').catch(() => null)
const tableModule = sqliteModule ? await import('@/mcp/data/settingsTable') : null

const Database = sqliteModule?.default
const McpSettingsTable = tableModule?.McpSettingsTable
const DatabaseCtor = Database!
const McpSettingsTableCtor = McpSettingsTable!

let sqliteAvailable = false
if (Database) {
  try {
    const smokeDb = new Database(':memory:')
    smokeDb.close()
    sqliteAvailable = true
  } catch {
    sqliteAvailable = false
  }
}

const describeIfSqlite = sqliteAvailable ? describe : describe.skip

describeIfSqlite('McpSettingsTable', () => {
  it('keeps the list empty after removing the last built-in server', async () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const database = new McpDatabase({ getDatabase: () => db })
      database.settingsTable.createTable()
      const settings = new McpSettings()
      settings.connectDatabase(database)
      const defaults = Object.keys(await settings.getMcpServers())
      expect(defaults.length).toBeGreaterThan(0)
      for (const name of defaults) await settings.removeMcpServer(name)

      expect(database.settingsTable.listMcpServers()).toEqual({})
      await expect(settings.getMcpServers()).resolves.toEqual({})
    } finally {
      db.close()
    }
  })

  it('atomically updates the Router key and server snapshot', () => {
    const db = new DatabaseCtor(':memory:')
    const table = new McpSettingsTableCtor(db)
    table.createTable()
    const originalServer = {
      command: 'node',
      args: ['server.js'],
      env: {},
      type: 'stdio',
      enabled: true
    } as MCPServerConfig
    table.setRouterApiKeyAndServers('old-key', { original: originalServer })

    expect(() =>
      table.setRouterApiKeyAndServers('new-key', {
        invalid: {
          ...originalServer,
          env: { unsupported: 1n }
        } as unknown as MCPServerConfig
      })
    ).toThrow()

    expect(table.getMcpSetting('mcprouterApiKey')).toBe('old-key')
    expect(table.listMcpServers()).toEqual({ original: originalServer })
    db.close()
  })
})
