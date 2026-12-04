import path from 'path'
import { fileURLToPath } from 'url'
import { describe, expect, it, vi } from 'vitest'

const fs = await vi.importActual<typeof import('fs')>('fs')
const dataSourceDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  '../../../src/main/data'
)
function readSource(sourceDir: string, relativePath: string): string {
  return fs.readFileSync(path.join(sourceDir, relativePath), 'utf8')
}

function readCreateTablesSource(): string {
  const source = readSource(dataSourceDir, 'schemaCatalog.ts')
  const start = source.indexOf('export function createMainSchemaCatalog')

  expect(start).toBeGreaterThanOrEqual(0)

  return source.slice(start)
}

describe('schema catalog fresh install metadata', () => {
  it('keeps excluded tables out of the fresh initTables creation path', () => {
    const createTablesSource = readCreateTablesSource()
    const excludedConstructors = [
      'new ConversationsTable(',
      'new MessagesTable(',
      'new MessageAttachmentsTable('
    ]

    for (const constructor of excludedConstructors) {
      expect(createTablesSource).not.toContain(constructor)
    }

    expect(createTablesSource).toContain('new NewSessionsTable(')
    expect(createTablesSource).toContain('new DeepChatSessionsTable(')
  })
})
