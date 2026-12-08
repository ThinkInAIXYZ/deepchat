import { afterEach, expect, it } from 'vitest'
import Database from 'better-sqlite3-multiple-ciphers'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
import { DatabaseRepairService } from '@/data/schemaRepair'
import type { SchemaTableSpec } from '@/data/schemaTypes'

const directories: string[] = []
afterEach(() => {
  for (const directory of directories.splice(0)) rmSync(directory, { recursive: true, force: true })
})

it('backs up committed WAL rows while another connection holds a read snapshot', () => {
  const directory = mkdtempSync(path.join(tmpdir(), 'dc-wal-backup-'))
  directories.push(directory)
  const file = path.join(directory, 'main.db')
  const writer = new Database(file)
  writer.pragma('journal_mode = WAL')
  writer.exec('CREATE TABLE records (id INTEGER PRIMARY KEY, value TEXT)')
  const reader = new Database(file)
  reader.exec('BEGIN')
  reader.prepare('SELECT * FROM records').all()
  writer.prepare('INSERT INTO records(value) VALUES (?)').run('committed-in-wal')
  const catalog: SchemaTableSpec[] = [
    {
      name: 'required_table',
      createSql: 'CREATE TABLE required_table (id INTEGER PRIMARY KEY)',
      createdOnFreshInstall: true,
      columns: [{ name: 'id', declaredType: 'INTEGER', checkType: true }],
      indexes: []
    }
  ]

  try {
    const report = new DatabaseRepairService(writer, file, catalog).repair()
    expect(report.backupPath).not.toBeNull()
    const backup = new Database(report.backupPath!)
    try {
      expect(backup.prepare('SELECT value FROM records').all()).toEqual([
        { value: 'committed-in-wal' }
      ])
    } finally {
      backup.close()
    }
  } finally {
    reader.exec('ROLLBACK')
    reader.close()
    writer.close()
  }
})
