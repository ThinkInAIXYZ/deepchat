import fs from 'fs'
import path from 'path'
import Database from '@/data/sqlite'
import { configureSQLiteConnection } from './connectionConfig'
import { assertNoOrphanWalSidecar } from './databaseStartupRecovery'

export interface DatabaseConnectionProvider {
  getDatabase(): Database.Database
}

function ensureDatabaseDirectory(dbPath: string): void {
  const dbDir = path.dirname(dbPath)
  if (!fs.existsSync(dbDir)) {
    fs.mkdirSync(dbDir, { recursive: true })
  }
}

export function openSQLiteDatabase(dbPath: string, password?: string): Database.Database {
  ensureDatabaseDirectory(dbPath)
  assertNoOrphanWalSidecar(dbPath)
  const db = new Database(dbPath, { password })
  try {
    configureSQLiteConnection(db, password)
    return db
  } catch (error) {
    try {
      db.close()
    } catch {}
    throw error
  }
}
