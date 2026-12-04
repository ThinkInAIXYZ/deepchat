import { expect, it } from 'vitest'
import { Database, nativeSqliteDescribeIf } from '../nativeSqliteHarness'

const tableModule = Database
  ? await import('@/memory/data/tables/agentMemoryAudit').catch(() => null)
  : null

const AgentMemoryAuditTable = tableModule?.AgentMemoryAuditTable
const DatabaseCtor = Database!
const AgentMemoryAuditTableCtor = AgentMemoryAuditTable!
const describeIfSqlite = nativeSqliteDescribeIf(
  Boolean(AgentMemoryAuditTable),
  'AgentMemoryAuditTable is unavailable'
)

describeIfSqlite('AgentMemoryAuditTable operational retention', () => {
  it('preserves causal, persona, unknown, malformed, and other-agent rows', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryAuditTableCtor(db)
      table.createTable()
      const preserved = [
        ['forget', 'memory/forget'],
        ['add', 'memory/add'],
        ['archive', 'memory/archive'],
        ['restore', 'memory/restore'],
        ['edit', 'memory/manual_edit'],
        ['challenge', 'memory/challenge_resolved'],
        ['persona', 'persona/evolve'],
        ['unknown', 'memory/future_event']
      ] as const
      for (const [id, eventType] of preserved) {
        table.insert({
          id,
          agentId: 'a',
          eventType,
          actorType: 'runtime',
          status: 'completed',
          inputRefs: eventType === 'memory/forget' ? { memoryId: 'm1' } : {},
          outputRefs: eventType === 'memory/forget' ? { memoryId: 'm1' } : {},
          createdAt: 100
        })
      }
      table.insert({
        id: 'malformed-causal',
        agentId: 'a',
        eventType: 'memory/forget',
        actorType: 'runtime',
        status: 'completed',
        createdAt: 50
      })
      db.prepare(
        `UPDATE agent_memory_audit
         SET memory_ref_id = NULL,
             input_refs_json = 'not-json',
             output_refs_json = 'also-not-json'
         WHERE id = 'malformed-causal'`
      ).run()
      db.prepare(
        "UPDATE agent_memory_audit SET input_refs_json = 'not-json' WHERE id = 'unknown'"
      ).run()
      table.insert({
        id: 'other-agent-operational',
        agentId: 'b',
        eventType: 'memory/extract',
        actorType: 'runtime',
        status: 'completed',
        createdAt: 1
      })

      const beforeForget = table.hasForgetEvent('a', 'm1')
      expect(table.pruneOperationalEvents('a', 0, 500)).toBe(0)
      expect(table.hasForgetEvent('a', 'm1')).toBe(beforeForget)
      expect(
        table
          .listByAgent('a', { limit: 100 })
          .map((row) => row.id)
          .sort()
      ).toEqual([...preserved.map(([id]) => id), 'malformed-causal'].sort())
      expect(table.listByAgent('b', { limit: 100 }).map((row) => row.id)).toEqual([
        'other-agent-operational'
      ])
    } finally {
      db.close()
    }
  })
})
