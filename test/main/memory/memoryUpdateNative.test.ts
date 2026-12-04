import { tmpdir } from 'node:os'
import { join } from 'node:path'

import { expect, it, vi } from 'vitest'

import { MemoryService } from '@/memory'
import { buildMemoryProvenanceKey } from '@/memory/core/scoring'
import { FakeVectorStore } from './support/memoryFakes'
import { Database, nativeSqliteDescribeIf } from '../nativeSqliteHarness'

const actualFs = await vi.importActual<typeof import('node:fs')>('node:fs')
const presenterModule = Database ? await import('@/data/mainDatabase').catch(() => null) : null
const memoryDatabaseModule = Database
  ? await import('@/memory/data/database').catch(() => null)
  : null
const MainDatabase = presenterModule?.MainDatabase
const MemoryDatabase = memoryDatabaseModule?.MemoryDatabase
const MainDatabaseCtor = MainDatabase!
const MemoryDatabaseCtor = MemoryDatabase!
const describeIfNative = nativeSqliteDescribeIf(
  Boolean(MainDatabase && MemoryDatabase),
  'Native SQLite database or memory database is unavailable'
)
const memoryDatabases = new WeakMap<
  InstanceType<typeof MainDatabaseCtor>,
  InstanceType<typeof MemoryDatabaseCtor>
>()

function memoryDatabase(database: InstanceType<typeof MainDatabaseCtor>) {
  let memory = memoryDatabases.get(database)
  if (!memory) {
    memory = new MemoryDatabaseCtor(database)
    memoryDatabases.set(database, memory)
  }
  return memory
}

function memoryTable(database: InstanceType<typeof MainDatabaseCtor>) {
  return memoryDatabase(database).agentMemoryTable
}

function memoryAuditTable(database: InstanceType<typeof MainDatabaseCtor>) {
  return memoryDatabase(database).agentMemoryAuditTable
}

describeIfNative('Memory update SQLite integration', () => {
  it.each(['approve', 'rollback'] as const)(
    'rolls back both persona states when %s activation fails',
    async (operation) => {
      const directory = actualFs.mkdtempSync(join(tmpdir(), 'deepchat-persona-atomic-'))
      const sqlite = new MainDatabaseCtor(join(directory, 'agent.db'))
      const repository = memoryTable(sqlite)
      const onMemoryChanged = vi.fn()
      const presenter = new MemoryService({
        repository,
        resolveAgentConfig: () => ({ memoryEnabled: true }),
        executeWithRateLimit: async () => undefined,
        getEmbeddings: async () => [],
        createVectorStore: async () => new FakeVectorStore(),
        resetVectorStore: async () => undefined,
        onMemoryChanged
      })
      try {
        const first = presenter.evolvePersona('a', 'first self-model')!
        await presenter.approvePersonaDraft('a', first)
        const second = presenter.evolvePersona('a', 'second self-model')!
        if (operation === 'rollback') await presenter.approvePersonaDraft('a', second)
        const target = operation === 'approve' ? second : first
        const active = operation === 'approve' ? first : second
        const before = repository.listPersonaVersions('a')
        onMemoryChanged.mockClear()
        const setState = repository.setPersonaState.bind(repository)
        const failure = vi
          .spyOn(repository, 'setPersonaState')
          .mockImplementation((id, ...args) => {
            if (id === target && args[0] === 'active') throw new Error('activation failed')
            setState(id, ...args)
          })

        await expect(
          operation === 'approve'
            ? presenter.approvePersonaDraft('a', target)
            : presenter.rollbackPersona('a', target)
        ).rejects.toThrow('activation failed')

        expect(repository.listPersonaVersions('a')).toEqual(before)
        expect(repository.getActivePersona('a')?.id).toBe(active)
        expect(onMemoryChanged).not.toHaveBeenCalled()
        failure.mockRestore()
        await expect(
          operation === 'approve'
            ? presenter.approvePersonaDraft('a', target)
            : presenter.rollbackPersona('a', target)
        ).resolves.toEqual({ action: 'applied' })
        expect(repository.getActivePersona('a')?.id).toBe(target)
        expect(repository.getById(active)?.persona_state).toBe('superseded')
      } finally {
        await presenter.dispose()
        sqlite.close()
        actualFs.rmSync(directory, { recursive: true, force: true })
      }
    }
  )

  it('retires the current head exactly once when a manual edit changes A to B and back to A', async () => {
    const directory = actualFs.mkdtempSync(join(tmpdir(), 'deepchat-memory-update-'))
    const sqlite = new MainDatabaseCtor(join(directory, 'agent.db'))
    const presenter = new MemoryService({
      repository: memoryTable(sqlite),
      auditRepository: memoryAuditTable(sqlite),
      resolveAgentConfig: () => ({ memoryEnabled: true }),
      executeWithRateLimit: async () => undefined,
      getEmbeddings: async () => [],
      getDimensions: async () => ({ data: { dimensions: 4, normalized: false } }),
      generateText: async () => '',
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })

    try {
      memoryTable(sqlite).insert({
        id: 'memory-a',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'user prefers alpha',
        provenanceKey: buildMemoryProvenanceKey('deepchat', 'semantic', 'user prefers alpha')
      })

      const first = presenter.updateMemory('deepchat', 'memory-a', {
        content: 'user prefers beta'
      })
      expect(first.action).toBe('superseded')
      const memoryBId = first.memoryId!

      const second = presenter.updateMemory('deepchat', memoryBId, {
        content: 'user prefers alpha'
      })
      expect(second).toEqual({
        action: 'superseded',
        memoryId: 'memory-a',
        supersededId: memoryBId
      })

      const memoryA = memoryTable(sqlite).getById('memory-a')
      const memoryB = memoryTable(sqlite).getById(memoryBId)
      expect(memoryA).toMatchObject({
        lifecycle_state: 'active',
        embedding_state: 'pending',
        superseded_by: null,
        decision_revision: 3
      })
      expect(memoryB).toMatchObject({
        lifecycle_state: 'active',
        superseded_by: 'memory-a',
        decision_revision: 2
      })
      expect(
        memoryTable(sqlite)
          .search('deepchat', 'alpha')
          .map((row) => row.id)
      ).toEqual(['memory-a'])
      expect(memoryTable(sqlite).search('deepchat', 'beta')).toHaveLength(0)
      expect(memoryTable(sqlite).listDerivationsByParent('deepchat', 'memory-a')).toEqual([
        expect.objectContaining({
          parent_memory_id: 'memory-a',
          child_memory_id: memoryBId,
          derivation_kind: 'manual_edit'
        })
      ])
      expect(memoryTable(sqlite).listDerivationsByParent('deepchat', memoryBId)).toEqual([
        expect.objectContaining({
          parent_memory_id: memoryBId,
          child_memory_id: 'memory-a',
          derivation_kind: 'manual_edit'
        })
      ])

      expect(
        presenter.updateMemory('deepchat', memoryBId, { content: 'user prefers alpha' })
      ).toEqual({ action: 'noop', reason: 'not-editable' })
      expect(memoryTable(sqlite).getById('memory-a')?.decision_revision).toBe(3)
      expect(
        memoryAuditTable(sqlite).listByAgent('deepchat', {
          eventType: 'memory/manual_edit'
        })
      ).toHaveLength(2)
    } finally {
      await presenter.dispose()
      sqlite.close()
      actualFs.rmSync(directory, { recursive: true, force: true })
    }
  })
})
