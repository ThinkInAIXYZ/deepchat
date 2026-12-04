import { afterEach, expect, vi } from 'vitest'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { mkdtempSync, rmSync } from 'node:fs'
import { requireDatabase, describeIfNativeSqlite } from '../nativeSqliteHarness'
import { MainDatabase } from '@/data/mainDatabase'
import { buildMemoryTombstoneIdentities } from '@/memory/core/tombstone'
import { SyncReplicaStore } from '@/sync/replica/store'
import { createSessionData } from '@/session/data'
import { DeepChatPendingInputsTable } from '@/session/data/tables/deepchatPendingInputs'

vi.unmock('fs')
vi.unmock('node:fs')

const schema = `
 CREATE TABLE new_sessions(id TEXT PRIMARY KEY, title TEXT NOT NULL, project_dir TEXT,
   created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
 CREATE TABLE deepchat_messages(id TEXT PRIMARY KEY, session_id TEXT NOT NULL, content TEXT NOT NULL,
   updated_at INTEGER NOT NULL);
 CREATE TABLE deepchat_user_messages(message_id TEXT PRIMARY KEY, text TEXT NOT NULL);
 CREATE TABLE app_settings(key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_at INTEGER NOT NULL);
`

describeIfNativeSqlite('Device sync durable merge', () => {
  const cleanups: (() => void)[] = []
  afterEach(() => {
    for (const cleanup of cleanups.reverse()) cleanup()
    cleanups.length = 0
  })
  function device() {
    const directory = mkdtempSync(join(tmpdir(), 'deepchat-replica-'))
    let db = new (requireDatabase())(join(directory, 'agent.db'))
    db.exec(schema)
    new DeepChatPendingInputsTable(db).createTable()
    const data = createSessionData({ getDatabase: () => db }, undefined, {
      publishPendingInputsChanged: () => {},
      publishMessagesChanged: () => {}
    })
    let busy: boolean | string = false
    const canApply = (kind: string, id: string) =>
      (!busy || (typeof busy === 'string' && busy !== id)) &&
      (kind !== 'session' || !data.pendingInputs.hasUnconsumedInputs(id))
    let store = new SyncReplicaStore({
      directory,
      database: () => db,
      canApply,
      applied: () => {}
    })
    cleanups.push(() => {
      store.close()
      db.close()
      rmSync(directory, { recursive: true, force: true })
    })
    return {
      get db() {
        return db
      },
      pendingInputs: data.pendingInputs,
      get store() {
        return store
      },
      busy: (value: boolean | string) => {
        busy = value
      },
      restart() {
        store.close()
        db.close()
        db = new (requireDatabase())(join(directory, 'agent.db'))
        store = new SyncReplicaStore({
          directory,
          database: () => db,
          canApply,
          applied: () => {}
        })
      }
    }
  }

  it('continues a session on another device, preserves its local path and keeps newer edits', async () => {
    const a = device(),
      b = device()
    a.db.exec(
      "INSERT INTO new_sessions VALUES('s','First','/a',1,1); INSERT INTO deepchat_messages VALUES('m','s','hello',1); INSERT INTO deepchat_user_messages VALUES('m','hello')"
    )
    expect(await b.store.apply(a.store.export(0))).toBe(true)
    b.db.exec("UPDATE new_sessions SET project_dir='/b' WHERE id='s'")
    const before = b.store.revision()
    b.db.exec("UPDATE deepchat_user_messages SET text='edited on B' WHERE message_id='m'")
    expect(b.store.revision()).toBeGreaterThan(before)
    expect(await a.store.apply(b.store.export(0))).toBe(true)
    expect(a.db.prepare('SELECT text FROM deepchat_user_messages').get()).toEqual({
      text: 'edited on B'
    })
    expect(a.db.prepare('SELECT project_dir FROM new_sessions').get()).toEqual({
      project_dir: '/a'
    })
    const revision = a.store.revision()
    await a.store.apply(b.store.export(0))
    expect(a.store.revision()).toBe(revision)
    a.restart()
    expect(a.store.revision()).toBe(revision)
  })

  it('waits for an active session without acknowledging it, and rejects unrelated rows atomically', async () => {
    const a = device(),
      b = device()
    a.db.exec("INSERT INTO new_sessions VALUES('s','First',NULL,1,1)")
    const batch = a.store.export(0)
    b.busy(true)
    expect(await b.store.apply(batch)).toBe(false)
    expect(b.store.cursor(a.store.replicaId)).toBe(0)
    b.busy(false)
    const invalid = structuredClone(batch)
    invalid.units[0].tables.new_sessions[0].id = 'another-session'
    await expect(b.store.apply(invalid)).rejects.toThrow('Invalid sync root')
    expect(b.store.cursor(a.store.replicaId)).toBe(0)
    expect(b.db.prepare('SELECT * FROM new_sessions').all()).toEqual([])
    expect(await b.store.apply(batch)).toBe(true)
  })

  it('marks a delivered prefix as blocked until the next unit is available', () => {
    const a = device()
    a.db.exec("INSERT INTO new_sessions VALUES('first','First',NULL,1,1)")
    a.db.exec("INSERT INTO new_sessions VALUES('second','Second',NULL,1,1)")
    a.busy('second')
    const { batch: prefix, blocked } = a.store.exportWithStatus(0)
    expect(prefix.units.map((unit) => unit.id)).toEqual(['first'])
    expect(blocked).toBe(true)
    expect(() => a.store.export(prefix.through)).toThrow('sync.tunnel.error.busy')
    a.busy(false)
    expect(a.store.export(prefix.through).units.map((unit) => unit.id)).toEqual(['second'])
  })

  it('preserves memory deletion and local session revisions with the complete application schema', async () => {
    function fullDevice() {
      const directory = mkdtempSync(join(tmpdir(), 'deepchat-replica-full-'))
      const main = new MainDatabase(join(directory, 'agent.db'))
      const db = main.getDatabase()
      const store = new SyncReplicaStore({
        directory,
        database: () => db,
        canApply: () => true,
        applied: () => {}
      })
      cleanups.push(() => {
        store.close()
        main.close()
        rmSync(directory, { recursive: true, force: true })
      })
      return { db, store }
    }
    const a = fullDevice(),
      b = fullDevice()
    for (const [device, id] of [
      [a, 'a-memory'],
      [b, 'b-memory']
    ] as const) {
      device.db
        .prepare(
          "INSERT INTO agent_memory(id,agent_id,kind,content,created_at) VALUES(?,'agent','semantic','Remember this',1)"
        )
        .run(id)
    }
    a.db.exec(
      "INSERT INTO app_settings(key,value_json,sensitive,updated_at) VALUES('copyWithCotEnabled','true',0,1)"
    )
    await b.store.apply(a.store.export(0))
    expect(
      b.db.prepare("SELECT value_json FROM app_settings WHERE key='copyWithCotEnabled'").get()
    ).toEqual({ value_json: 'true' })
    a.db.exec(
      "INSERT INTO new_sessions(id,agent_id,title,created_at,updated_at,revision) VALUES('s','agent','Original',1,1,100)"
    )
    await b.store.apply(a.store.export(b.store.cursor(a.store.replicaId)))
    b.db.exec("UPDATE new_sessions SET title='Continued on B',revision=revision+1 WHERE id='s'")
    await a.store.apply(b.store.export(0))
    expect(a.db.prepare("SELECT title,revision FROM new_sessions WHERE id='s'").get()).toEqual({
      title: 'Continued on B',
      revision: 101
    })
    const tombstones = buildMemoryTombstoneIdentities({
      agentId: 'agent',
      content: 'Remember this',
      provenanceKey: null,
      scope: { type: 'agent' }
    })
    for (const identity of tombstones)
      a.db
        .prepare("INSERT INTO agent_memory_tombstone VALUES('agent',?,?,2,'selective_delete')")
        .run(identity.identityKind, identity.identityHash)
    a.db.exec("DELETE FROM agent_memory WHERE id='a-memory'")
    await b.store.apply(a.store.export(b.store.cursor(a.store.replicaId)))
    expect(b.db.prepare('SELECT id FROM agent_memory').all()).toEqual([])
    await a.store.apply(b.store.export(0))
    expect(a.db.prepare('SELECT id FROM agent_memory').all()).toEqual([])
  })
})
