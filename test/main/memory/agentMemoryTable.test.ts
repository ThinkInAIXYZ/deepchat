import { expect, it, vi } from 'vitest'
import { buildScopedMemoryProvenanceKey } from '@/memory/core/scoring'
import { Database, dropV48DerivedArtifacts, nativeSqliteDescribeIf } from '../nativeSqliteHarness'

const tableModule = Database
  ? await import('@/memory/data/tables/agentMemory').catch(() => null)
  : null
const auditTableModule = Database
  ? await import('@/memory/data/tables/agentMemoryAudit').catch(() => null)
  : null
const ftsPolicyModule = Database
  ? await import('@/memory/data/tables/agentMemoryFtsPolicy').catch(() => null)
  : null

const AgentMemoryTable = tableModule?.AgentMemoryTable
const buildPendingEmbeddingSelectSql = tableModule?.buildPendingEmbeddingSelectSql
const buildScopedImportanceCandidatesSql = tableModule?.buildScopedImportanceCandidatesSql
const buildWorkingCandidatesSelectSql = tableModule?.buildWorkingCandidatesSelectSql
const buildFtsSearchSql = tableModule?.buildFtsSearchSql
const AgentMemoryAuditTable = auditTableModule?.AgentMemoryAuditTable
const agentFtsScope = ftsPolicyModule?.agentFtsScope
const buildRecallablePredicate = ftsPolicyModule?.buildRecallablePredicate
const isRecallableFtsRow = ftsPolicyModule?.isRecallableFtsRow
const DatabaseCtor = Database!
const AgentMemoryTableCtor = AgentMemoryTable!
const AgentMemoryAuditTableCtor = AgentMemoryAuditTable!
const describeIfSqlite = nativeSqliteDescribeIf(
  Boolean(
    AgentMemoryTable &&
    buildPendingEmbeddingSelectSql &&
    buildScopedImportanceCandidatesSql &&
    buildWorkingCandidatesSelectSql &&
    buildFtsSearchSql &&
    AgentMemoryAuditTable &&
    agentFtsScope &&
    buildRecallablePredicate &&
    isRecallableFtsRow
  ),
  'Agent Memory native table modules are unavailable'
)

// A database migrated through v51 carries only the column CHECKs on scope_type/scope_id; the
// table-level pair constraints exist only on freshly created tables, so the persisted pair
// invariant is guarded by triggers alone there. Reproduce that shape from the current DDL.
function createV51MigratedShapeTable(
  db: InstanceType<typeof DatabaseCtor>
): InstanceType<typeof AgentMemoryTableCtor> {
  const table = new AgentMemoryTableCtor(db)
  const migratedShapeSql = table
    .getCreateTableSQL()
    .replace(
      /,\s*CHECK \(\s*\(scope_type = 'agent' AND scope_id IS NULL\)[\s\S]*?user_scope IS NULL\)\s*\)/u,
      ''
    )
  expect(migratedShapeSql).not.toBe(table.getCreateTableSQL())
  db.exec(migratedShapeSql)
  table.createTable()
  return table
}

function completeAgentMemoryClear(
  table: InstanceType<typeof AgentMemoryTableCtor>,
  agentId: string,
  createdAt: number
): number {
  let job = table.beginMemoryClear(agentId, createdAt)
  while (job.phase === 'claims') {
    const batch = table.processMemoryClearBatch(agentId)
    if (!batch) throw new Error('clear job disappeared before completion')
    job = batch.job
  }
  if (!table.completeMemoryClear(agentId)) {
    throw new Error('clear job did not reach vector cleanup')
  }
  return job.removed
}

function setTestMemoryStatus(
  db: InstanceType<typeof DatabaseCtor>,
  table: InstanceType<typeof AgentMemoryTableCtor>,
  id: string,
  status: 'pending_embedding' | 'embedded' | 'error' | 'fts_only' | 'archived' | 'conflicted',
  embedding?: {
    embeddingId?: string | null
    embeddingDim?: number | null
    embeddingModel?: string | null
  }
): void {
  const row = db
    .prepare(
      'SELECT agent_id, kind, lifecycle_state, decision_revision FROM agent_memory WHERE id = ?'
    )
    .get(id) as
    | { agent_id: string; kind: string; lifecycle_state: string; decision_revision: number }
    | undefined
  const internal = row?.kind === 'persona' || row?.kind === 'working'
  if (status === 'archived') {
    archiveTestMemory(table, id)
    return
  }
  if (status === 'pending_embedding' && !internal) {
    if (row?.lifecycle_state === 'archived') {
      expect(
        table.restoreArchivedMemory({
          agentId: row.agent_id,
          id,
          expectedRevision: row.decision_revision
        })
      ).toBe(true)
      return
    }
    db.prepare(
      `UPDATE agent_memory
       SET embedding_state = 'pending', status = 'pending_embedding',
           embedding_id = NULL, embedding_dim = NULL, embedding_model = NULL
       WHERE id = ? AND lifecycle_state = 'active'`
    ).run(id)
    return
  }
  if (status === 'embedded' && !internal) {
    db.prepare(
      `UPDATE agent_memory
       SET embedding_state = 'ready', status = 'embedded',
           embedding_id = ?, embedding_dim = ?, embedding_model = ?
       WHERE id = ?`
    ).run(
      embedding?.embeddingId ?? id,
      embedding?.embeddingDim ?? 1,
      embedding?.embeddingModel ?? 'legacy:test',
      id
    )
    return
  }
  if ((status === 'error' || status === 'fts_only') && !internal) {
    db.prepare(
      `UPDATE agent_memory
       SET embedding_state = ?, status = ?,
           embedding_id = NULL, embedding_dim = NULL, embedding_model = NULL
       WHERE id = ?`
    ).run(status, status, id)
    return
  }
  if (status === 'conflicted') {
    db.prepare('UPDATE agent_memory SET lifecycle_state = ?, status = ? WHERE id = ?').run(
      status,
      status,
      id
    )
    return
  }
  const embeddingState =
    status === 'embedded' ? 'ready' : status === 'pending_embedding' ? 'pending' : status
  db.prepare(
    `UPDATE agent_memory
     SET lifecycle_state = 'active', embedding_state = ?, status = ?,
         embedding_id = ?, embedding_dim = ?, embedding_model = ?
     WHERE id = ?`
  ).run(
    embeddingState,
    status,
    embedding?.embeddingId ?? null,
    embedding?.embeddingDim ?? null,
    embedding?.embeddingModel ?? null,
    id
  )
}

function seedTestSupersession(
  db: InstanceType<typeof DatabaseCtor>,
  id: string,
  supersededBy: string | null
): void {
  db.prepare(
    `UPDATE agent_memory
     SET superseded_by = ?, decision_revision = decision_revision + 1
     WHERE id = ?`
  ).run(supersededBy, id)
}

function seedTestConflictState(
  db: InstanceType<typeof DatabaseCtor>,
  id: string,
  state: 'challenged' | null
): void {
  db.prepare(
    `UPDATE agent_memory
     SET conflict_state = ?, decision_revision = decision_revision + 1
     WHERE id = ?`
  ).run(state, id)
}

function seedTestCanonicalState(
  db: InstanceType<typeof DatabaseCtor>,
  id: string,
  lifecycleState: 'active' | 'archived' | 'conflicted',
  embeddingState: 'pending' | 'ready' | 'error' | 'fts_only' | 'not_applicable'
): void {
  const status =
    lifecycleState === 'archived'
      ? 'archived'
      : lifecycleState === 'conflicted'
        ? 'conflicted'
        : embeddingState === 'ready'
          ? 'embedded'
          : embeddingState === 'pending'
            ? 'pending_embedding'
            : embeddingState === 'not_applicable'
              ? 'fts_only'
              : embeddingState
  db.prepare(
    `UPDATE agent_memory
     SET lifecycle_state = ?, embedding_state = ?, status = ?,
         embedding_id = CASE WHEN ? = 'ready' THEN id || '-vector' ELSE NULL END,
         embedding_dim = CASE WHEN ? = 'ready' THEN 4 ELSE NULL END,
         embedding_model = CASE WHEN ? = 'ready' THEN 'test:model' ELSE NULL END
     WHERE id = ?`
  ).run(lifecycleState, embeddingState, status, embeddingState, embeddingState, embeddingState, id)
}

function repairTestLegacyShadow(db: InstanceType<typeof DatabaseCtor>, agentId?: string): number {
  const agentPredicate = agentId === undefined ? '' : 'AND agent_id = ?'
  return db
    .prepare(
      `UPDATE agent_memory
       SET status = CASE
         WHEN lifecycle_state = 'archived' THEN 'archived'
         WHEN lifecycle_state = 'conflicted' THEN 'conflicted'
         WHEN embedding_state = 'ready' THEN 'embedded'
         WHEN embedding_state = 'error' THEN 'error'
         WHEN embedding_state IN ('fts_only', 'not_applicable') THEN 'fts_only'
         ELSE 'pending_embedding'
       END
       WHERE status != CASE
         WHEN lifecycle_state = 'archived' THEN 'archived'
         WHEN lifecycle_state = 'conflicted' THEN 'conflicted'
         WHEN embedding_state = 'ready' THEN 'embedded'
         WHEN embedding_state = 'error' THEN 'error'
         WHEN embedding_state IN ('fts_only', 'not_applicable') THEN 'fts_only'
         ELSE 'pending_embedding'
       END
       ${agentPredicate}`
    )
    .run(...(agentId === undefined ? [] : [agentId])).changes
}

function archiveTestMemory(table: InstanceType<typeof AgentMemoryTableCtor>, id: string): void {
  const row = table.getById(id)
  expect(row).toBeDefined()
  expect(
    table.archiveActiveMemory({
      agentId: row!.agent_id,
      id,
      expectedRevision: row!.decision_revision
    })
  ).toBe(true)
}

function dropV42CanonicalArtifacts(db: InstanceType<typeof DatabaseCtor>): void {
  db.exec(`
    DROP TRIGGER IF EXISTS agent_memory_legacy_status_bridge_ai;
    DROP TRIGGER IF EXISTS agent_memory_legacy_status_bridge_au;
    DROP INDEX IF EXISTS idx_agent_memory_active_recall;
    DROP INDEX IF EXISTS idx_agent_memory_recall_importance_v5;
    DROP INDEX IF EXISTS idx_agent_memory_archive_eligible_v3;
    DROP INDEX IF EXISTS idx_agent_memory_cognitive_top_v3;
    DROP INDEX IF EXISTS idx_agent_memory_conflict_fairness_v3;
    DROP INDEX IF EXISTS idx_agent_memory_recent_activity_v3;
    DROP INDEX IF EXISTS idx_agent_memory_embedding_pending_agent_v2;
    DROP INDEX IF EXISTS idx_agent_memory_embedding_pending_global_v2;
    DROP INDEX IF EXISTS idx_agent_memory_conflict_target_v2;
    DROP INDEX IF EXISTS idx_agent_memory_conflict_link_anomaly_v2;
  `)
}

describeIfSqlite('AgentMemoryTable', () => {
  it('keeps conflict sibling transitions and bounded repairs set-based at 1k scale', () => {
    const statements: string[] = []
    const db = new DatabaseCtor(':memory:', {
      verbose: (statement: string) => statements.push(statement)
    })
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const insert = db.prepare(
        `INSERT INTO agent_memory (
           id, agent_id, kind, content, status, superseded_by, created_at,
           conflict_state, conflict_with
         ) VALUES (?, ?, 'semantic', ?, ?, NULL, ?, ?, ?)`
      )
      db.transaction(() => {
        insert.run('target', 'a', 'target', 'embedded', 1, 'challenged', null)
        insert.run('winner', 'a', 'winner', 'conflicted', 2, null, 'target')
        for (let index = 0; index < 1_000; index += 1) {
          insert.run(`sibling-${index}`, 'a', 'sibling', 'conflicted', index + 3, null, 'target')
        }
        for (let index = 0; index < 300; index += 1) {
          insert.run(
            `repair-${index}`,
            'repair',
            'invalid link',
            'embedded',
            index,
            null,
            'missing-target'
          )
        }
      })()

      db.exec(`
        UPDATE agent_memory
        SET lifecycle_state = CASE status
          WHEN 'archived' THEN 'archived'
          WHEN 'conflicted' THEN 'conflicted'
          ELSE 'active'
        END,
        embedding_state = CASE status
          WHEN 'embedded' THEN 'ready'
          WHEN 'error' THEN 'error'
          WHEN 'fts_only' THEN 'fts_only'
          ELSE 'pending'
        END;
        UPDATE agent_memory
        SET status = 'embedded',
            lifecycle_state = 'active',
            embedding_state = 'ready',
            conflict_with = NULL
        WHERE id = 'winner';
      `)

      statements.length = 0
      expect(table.retireConflictSiblings('a', 'target', 'winner', 'winner', 10)).toBe(1_000)
      expect(statements).toHaveLength(1)
      expect(
        db
          .prepare(
            `SELECT COUNT(*) AS count
             FROM agent_memory
             WHERE agent_id = 'a' AND status = 'archived' AND superseded_by = 'winner'`
          )
          .get()
      ).toEqual({ count: 1_000 })

      statements.length = 0
      expect(table.repairConflictIntegrityBatch('repair', 256)).toEqual({
        repairedTargets: 0,
        archivedChallengers: 0,
        clearedTargets: 0,
        clearedLinks: 64
      })
      expect(statements.length).toBeLessThanOrEqual(9)
      expect(table.listConflictIntegrityRows('repair')).toHaveLength(236)
    } finally {
      db.close()
    }
  })

  it('archives at most 256 eligible rows per current-decay batch', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      db.transaction(() => {
        for (let index = 0; index < 300; index += 1) {
          table.insert({
            id: `old-${index.toString().padStart(3, '0')}`,
            agentId: 'a',
            kind: 'semantic',
            content: `old memory ${index}`,
            importance: 0.5,
            status: 'embedded',
            createdAt: index
          })
        }
        table.insert({
          id: 'recent',
          agentId: 'a',
          kind: 'semantic',
          content: 'recent',
          status: 'embedded',
          createdAt: 9_900
        })
        table.insert({
          id: 'anchor',
          agentId: 'a',
          kind: 'semantic',
          content: 'anchor',
          status: 'embedded',
          isAnchor: true,
          createdAt: 0
        })
      })()

      const first = table.archiveEligibleBatch('a', {
        now: 10_000,
        createdBefore: 5_000,
        minimumBaseAgeMs: 100,
        limit: 256
      })
      const second = table.archiveEligibleBatch('a', {
        now: 10_000,
        createdBefore: 5_000,
        minimumBaseAgeMs: 100,
        limit: 256
      })

      expect(first).toHaveLength(256)
      expect(second).toHaveLength(44)
      expect(new Set([...first, ...second]).size).toBe(300)
      expect(table.getById('recent')?.status).toBe('embedded')
      expect(table.getById('anchor')?.status).toBe('embedded')
    } finally {
      db.close()
    }
  })

  it('bulk embedding persistence rejects stale revisions and batches malformed errors', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      for (const id of ['ready', 'edited']) {
        table.insert({
          id,
          agentId: 'a',
          kind: 'semantic',
          content: id,
          status: 'pending_embedding'
        })
      }
      expect(
        table.updateUserContentAndInvalidateEmbedding({
          agentId: 'a',
          id: 'edited',
          expectedRevision: 1,
          content: 'edited after snapshot',
          provenanceKey: null,
          at: 10
        })
      ).toEqual({ action: 'updated' })

      expect(
        table.markPendingEmbeddingsReady('a', [
          {
            id: 'ready',
            expectedRevision: 1,
            embeddingId: 'ready',
            embeddingDim: 4,
            embeddingModel: 'p:m'
          },
          {
            id: 'edited',
            expectedRevision: 1,
            embeddingId: 'edited',
            embeddingDim: 4,
            embeddingModel: 'p:m'
          }
        ])
      ).toEqual(['ready'])
      expect(table.getById('ready')).toMatchObject({ status: 'embedded', embedding_dim: 4 })
      expect(table.getById('edited')).toMatchObject({
        status: 'pending_embedding',
        decision_revision: 2,
        embedding_id: null
      })
      expect(
        table.markPendingEmbeddingsError('a', [{ id: 'edited', expectedRevision: 1 }])
      ).toEqual([])
      expect(
        table.markPendingEmbeddingsError('a', [{ id: 'edited', expectedRevision: 2 }])
      ).toEqual(['edited'])
      expect(table.getById('edited')?.status).toBe('error')
    } finally {
      db.close()
    }
  })

  it('enforces intent transition guards and exact decision revision deltas', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({ id: 'user', agentId: 'a', kind: 'semantic', content: 'before' })
      setTestMemoryStatus(db, table, 'user', 'embedded', {
        embeddingId: 'user-vector',
        embeddingDim: 4,
        embeddingModel: 'p:m'
      })
      const active = table.getById('user')!

      expect(
        table.archiveActiveMemory({
          agentId: 'other',
          id: active.id,
          expectedRevision: active.decision_revision
        })
      ).toBe(false)
      expect(
        table.archiveActiveMemory({
          agentId: 'a',
          id: active.id,
          expectedRevision: active.decision_revision + 1
        })
      ).toBe(false)
      expect(
        table.archiveActiveMemory({
          agentId: 'a',
          id: active.id,
          expectedRevision: active.decision_revision
        })
      ).toBe(true)
      const archived = table.getById('user')!
      expect(archived.decision_revision).toBe(active.decision_revision + 1)
      expect(archived.embedding_state).toBe('ready')
      expect(archived.embedding_id).toBe('user-vector')
      expect(
        table.markPendingEmbeddingsReady('a', [
          {
            id: archived.id,
            expectedRevision: archived.decision_revision,
            embeddingId: 'late-vector',
            embeddingDim: 8,
            embeddingModel: 'late:model'
          }
        ])
      ).toEqual([])
      expect(
        table.restoreArchivedMemory({
          agentId: 'a',
          id: archived.id,
          expectedRevision: archived.decision_revision
        })
      ).toBe(true)
      const restored = table.getById('user')!
      expect(restored.decision_revision).toBe(archived.decision_revision + 1)
      expect(restored.embedding_state).toBe('pending')
      expect(restored.embedding_id).toBeNull()

      expect(
        table.updateUserContentAndInvalidateEmbedding({
          agentId: 'a',
          id: restored.id,
          expectedRevision: restored.decision_revision,
          content: 'after',
          provenanceKey: 'after-key',
          category: 'user_preference',
          importance: 0.9,
          temporal: {
            temporalKind: 'state',
            validFrom: 100,
            validUntil: 200,
            temporalConfidence: 0.8,
            temporalPrecision: 'exact',
            temporalTimeZone: 'UTC'
          },
          at: 10
        })
      ).toEqual({ action: 'updated' })
      const edited = table.getById('user')!
      expect(edited.decision_revision).toBe(restored.decision_revision + 1)
      expect(edited).toMatchObject({
        content: 'after',
        provenance_key: 'after-key',
        category: 'user_preference',
        importance: 0.9,
        temporal_kind: 'state',
        valid_from: 100,
        valid_until: 200,
        temporal_confidence: 0.8,
        embedding_state: 'pending'
      })
      expect(
        table.updateUserMetadataIfRevision({
          agentId: 'a',
          id: edited.id,
          expectedRevision: edited.decision_revision,
          temporal: {
            temporalKind: 'event',
            validFrom: 300,
            validUntil: 400,
            temporalConfidence: 0.95,
            temporalPrecision: 'exact',
            temporalTimeZone: 'UTC'
          }
        })
      ).toBe(true)
      expect(table.getById('user')).toMatchObject({
        temporal_kind: 'event',
        valid_from: 300,
        valid_until: 400,
        temporal_confidence: 0.95,
        decision_revision: edited.decision_revision + 1,
        embedding_state: 'pending'
      })

      table.insert({ id: 'internal', agentId: 'a', kind: 'working', content: 'cache' })
      const internal = table.getById('internal')!
      expect(
        table.archiveActiveMemory({
          agentId: 'a',
          id: internal.id,
          expectedRevision: internal.decision_revision
        })
      ).toBe(false)

      table.insert({ id: 'head', agentId: 'a', kind: 'semantic', content: 'head' })
      table.insert({ id: 'old', agentId: 'a', kind: 'semantic', content: 'old' })
      seedTestSupersession(db, 'old', 'head')
      const superseded = table.getById('old')!
      const head = table.getById('head')!
      expect(
        table.reviveSupersededMemory({
          agentId: 'a',
          id: superseded.id,
          expectedRevision: superseded.decision_revision,
          retiredHead: { id: head.id, expectedRevision: head.decision_revision + 1 }
        })
      ).toBe(false)
      expect(table.getById('old')?.superseded_by).toBe('head')
      expect(table.getById('head')).toMatchObject({
        superseded_by: null,
        decision_revision: head.decision_revision
      })
      expect(
        table.reviveSupersededMemory({
          agentId: 'a',
          id: superseded.id,
          expectedRevision: superseded.decision_revision,
          retiredHead: { id: head.id, expectedRevision: head.decision_revision }
        })
      ).toBe(true)
      expect(table.getById('old')).toMatchObject({
        superseded_by: null,
        embedding_state: 'pending',
        decision_revision: superseded.decision_revision + 1
      })
      expect(table.getById('head')).toMatchObject({
        superseded_by: 'old',
        decision_revision: head.decision_revision + 1
      })

      table.insert({ id: 'target', agentId: 'a', kind: 'semantic', content: 'target' })
      const target = table.getById('target')!
      expect(
        table.markConflictIfRevision('a', target.id, target.decision_revision, 'challenged')
      ).toBe(true)
      table.insert({
        id: 'challenger',
        agentId: 'a',
        kind: 'semantic',
        content: 'challenger',
        lifecycleState: 'conflicted',
        embeddingState: 'pending',
        conflictWith: target.id
      })
      const challengedTarget = table.getById('target')!
      const challenger = table.getById('challenger')!
      const ftsMetaBeforeRejectedTransitions = db
        .prepare(
          `SELECT mutation_generation, indexed_generation
           FROM agent_memory_fts_meta WHERE key = 'agent_memory_fts'`
        )
        .get()
      expect(table.search('a', 'target').map((row) => row.id)).toContain('target')
      expect(
        table.archiveActiveMemory({
          agentId: 'a',
          id: challengedTarget.id,
          expectedRevision: challengedTarget.decision_revision
        })
      ).toBe(false)
      expect(
        table.archiveResolvedConflictTarget({
          agentId: 'a',
          id: challengedTarget.id,
          expectedRevision: challengedTarget.decision_revision,
          challengerId: challenger.id
        })
      ).toBe(false)
      expect(table.search('a', 'target').map((row) => row.id)).toContain('target')
      expect(
        db
          .prepare(
            `SELECT mutation_generation, indexed_generation
             FROM agent_memory_fts_meta WHERE key = 'agent_memory_fts'`
          )
          .get()
      ).toEqual(ftsMetaBeforeRejectedTransitions)
      expect(
        table.activateResolvedChallenger({
          agentId: 'a',
          id: challenger.id,
          expectedRevision: challenger.decision_revision,
          targetId: challengedTarget.id,
          content: 'resolved challenger',
          provenanceKey: 'resolved-provenance',
          category: 'user_preference',
          temporal: {
            temporalKind: 'state',
            validFrom: 100,
            validUntil: null,
            temporalConfidence: 0.8,
            temporalPrecision: 'exact',
            temporalTimeZone: 'UTC'
          },
          at: 200
        })
      ).toBe(true)
      const activated = table.getById('challenger')!
      expect(activated).toMatchObject({
        content: 'resolved challenger',
        provenance_key: 'resolved-provenance',
        category: 'user_preference',
        last_accessed: 200,
        temporal_kind: 'state',
        valid_from: 100,
        valid_until: null,
        temporal_confidence: 0.8,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC',
        decision_revision: challenger.decision_revision + 1
      })
      expect(
        table.archiveResolvedConflictTarget({
          agentId: 'a',
          id: challengedTarget.id,
          expectedRevision: challengedTarget.decision_revision,
          challengerId: activated.id
        })
      ).toBe(true)
      expect(table.getById('target')).toMatchObject({
        lifecycle_state: 'archived',
        superseded_by: 'challenger',
        conflict_state: null,
        decision_revision: challengedTarget.decision_revision + 1
      })

      const secondTarget = table.insert({
        id: 'target-preserve-temporal',
        agentId: 'a',
        kind: 'semantic',
        content: 'second target'
      })
      expect(
        table.markConflictIfRevision(
          'a',
          secondTarget.id,
          secondTarget.decision_revision,
          'challenged'
        )
      ).toBe(true)
      const temporalChallenger = table.insert({
        id: 'challenger-preserve-temporal',
        agentId: 'a',
        kind: 'semantic',
        content: 'time-bound challenger',
        lifecycleState: 'conflicted',
        embeddingState: 'pending',
        conflictWith: secondTarget.id,
        temporal: {
          temporalKind: 'state',
          validFrom: 300,
          validUntil: 400,
          temporalConfidence: 0.9,
          temporalPrecision: 'exact',
          temporalTimeZone: 'UTC'
        }
      })
      expect(
        table.activateResolvedChallenger({
          agentId: 'a',
          id: temporalChallenger.id,
          expectedRevision: temporalChallenger.decision_revision,
          targetId: secondTarget.id,
          content: 'rewritten time-bound challenger',
          provenanceKey: 'rewritten-time-bound-challenger',
          at: 350
        })
      ).toBe(true)
      expect(table.getById(temporalChallenger.id)).toMatchObject({
        content: 'rewritten time-bound challenger',
        temporal_kind: 'state',
        valid_from: 300,
        valid_until: 400,
        temporal_confidence: 0.9,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      })
    } finally {
      db.close()
    }
  })

  it('rejects invalid canonical insert states before they reach SQLite', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      expect(() =>
        table.insert({
          id: 'ready-user',
          agentId: 'a',
          kind: 'semantic',
          content: 'ready user',
          lifecycleState: 'active',
          embeddingState: 'ready'
        })
      ).toThrow(/Invalid memory insert state/)
      expect(() =>
        table.insert({
          id: 'orphan-challenger',
          agentId: 'a',
          kind: 'semantic',
          content: 'orphan challenger',
          lifecycleState: 'conflicted',
          embeddingState: 'pending'
        })
      ).toThrow(/Invalid memory insert state/)
      expect(() =>
        table.insert({
          id: 'pending-persona',
          agentId: 'a',
          kind: 'persona',
          content: 'pending persona',
          lifecycleState: 'active',
          embeddingState: 'pending'
        })
      ).toThrow(/Invalid memory insert state/)
      expect(
        table.insert({
          id: 'challenger',
          agentId: 'a',
          kind: 'semantic',
          content: 'challenger',
          lifecycleState: 'conflicted',
          embeddingState: 'pending',
          conflictWith: 'target'
        })
      ).toMatchObject({ lifecycle_state: 'conflicted', embedding_state: 'pending' })
    } finally {
      db.close()
    }
  })

  it('repairs legacy status shadow from canonical state idempotently and by agent', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({
        id: 'a-ready',
        agentId: 'a',
        kind: 'semantic',
        content: 'ready'
      })
      seedTestCanonicalState(db, 'a-ready', 'active', 'ready')
      table.insert({
        id: 'b-archived',
        agentId: 'b',
        kind: 'semantic',
        content: 'archived'
      })
      seedTestCanonicalState(db, 'b-archived', 'archived', 'pending')
      db.exec('DROP TRIGGER agent_memory_legacy_status_bridge_au')
      db.exec("UPDATE agent_memory SET status = 'error'")

      expect(table.countLegacyShadowMismatches()).toBe(2)
      expect(table.countLegacyShadowMismatches('a')).toBe(1)
      expect(repairTestLegacyShadow(db, 'a')).toBe(1)
      expect(repairTestLegacyShadow(db, 'a')).toBe(0)
      expect(table.countLegacyShadowMismatches()).toBe(1)
      expect(repairTestLegacyShadow(db)).toBe(1)
      expect(table.countLegacyShadowMismatches()).toBe(0)
      expect(db.prepare('SELECT id, status FROM agent_memory ORDER BY id').all()).toEqual([
        { id: 'a-ready', status: 'embedded' },
        { id: 'b-archived', status: 'archived' }
      ])
    } finally {
      db.close()
    }
  })

  it('applies identical exact-scope filters to id lookup and keyword recall', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const insert = (id: string, scope?: { type: 'agent' } | { type: 'session'; id: string }) =>
        table.insert({
          id,
          agentId: 'agent-x',
          kind: 'semantic',
          content: `scopekeyword ${id}`,
          scope
        })

      insert('global')
      insert('session-1', { type: 'session', id: 'session-1' })
      insert('session-2', { type: 'session', id: 'session-2' })
      table.insert({
        id: 'other-agent',
        agentId: 'agent-y',
        kind: 'semantic',
        content: 'scopekeyword other agent',
        scope: { type: 'session', id: 'session-1' }
      })

      const applicable = [{ type: 'agent' as const }, { type: 'session' as const, id: 'session-1' }]
      expect(
        table
          .listApplicableByIds(
            'agent-x',
            ['session-2', 'global', 'other-agent', 'session-1'],
            applicable
          )
          .map((row) => row.id)
          .sort()
      ).toEqual(['global', 'session-1'])
      expect(table.search('agent-x', 'scopekeyword').map((row) => row.id)).toEqual(['global'])
      expect(
        table
          .search('agent-x', 'scopekeyword', 20, { scopeFilter: applicable })
          .map((row) => row.id)
          .sort()
      ).toEqual(['global', 'session-1'])
      expect(
        table
          .search('agent-x', 'scopekeyword', 20, {
            scopeFilter: [{ type: 'session', id: 'session-2' }]
          })
          .map((row) => row.id)
      ).toEqual(['session-2'])
      expect(
        table.getCognitiveMaintenanceInput('agent-x', {
          kinds: ['semantic'],
          watermark: 0,
          limit: 20
        })
      ).toMatchObject({
        eligibleCount: 1,
        topRows: [expect.objectContaining({ id: 'global' })]
      })
    } finally {
      db.close()
    }
  })

  it('lists memories by ids for one agent without lifecycle status filtering', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      table.insert({ id: 'active', agentId: 'a', kind: 'semantic', content: 'active' })
      table.insert({ id: 'archived', agentId: 'a', kind: 'semantic', content: 'archived' })
      table.insert({ id: 'superseded', agentId: 'a', kind: 'semantic', content: 'superseded' })
      table.insert({ id: 'other-agent', agentId: 'b', kind: 'semantic', content: 'other' })
      archiveTestMemory(table, 'archived')
      seedTestSupersession(db, 'superseded', 'active')

      expect(table.listByIds('a', [])).toEqual([])

      const rows = table.listByIds('a', [
        'superseded',
        'missing',
        'archived',
        'other-agent',
        'active',
        'active'
      ])
      const ids = rows.map((row) => row.id).sort()
      const rowsById = new Map<string, (typeof rows)[number]>(rows.map((row) => [row.id, row]))

      expect(ids).toEqual(['active', 'archived', 'superseded'])
      expect(rowsById.get('archived')?.status).toBe('archived')
      expect(rowsById.get('superseded')?.superseded_by).toBe('active')
      expect(rowsById.has('other-agent')).toBe(false)
    } finally {
      db.close()
    }
  })

  it('returns current embedding dimensions and detects stale embedded rows with targeted queries', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      table.insert({
        id: 'current',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'current',
        createdAt: 2000
      })
      setTestMemoryStatus(db, table, 'current', 'embedded', {
        embeddingId: 'current',
        embeddingDim: 4,
        embeddingModel: 'p:m'
      })
      table.insert({
        id: 'wrong-dim',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'wrong dim',
        createdAt: 1000
      })
      setTestMemoryStatus(db, table, 'wrong-dim', 'embedded', {
        embeddingId: 'wrong-dim',
        embeddingDim: 8,
        embeddingModel: 'p:m'
      })
      table.insert({
        id: 'persona',
        agentId: 'deepchat',
        kind: 'persona',
        content: 'persona is injected separately'
      })
      setTestMemoryStatus(db, table, 'persona', 'embedded', {
        embeddingId: 'persona',
        embeddingDim: 8,
        embeddingModel: 'legacy:model'
      })
      table.insert({
        id: 'working',
        agentId: 'deepchat',
        kind: 'working',
        content: 'working cache'
      })
      setTestMemoryStatus(db, table, 'working', 'embedded', {
        embeddingId: 'working',
        embeddingDim: 8,
        embeddingModel: 'legacy:model'
      })
      const superseded = table.insert({
        id: 'superseded',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'old'
      })
      setTestMemoryStatus(db, table, 'superseded', 'embedded', {
        embeddingId: 'superseded',
        embeddingDim: 8,
        embeddingModel: 'legacy:model'
      })
      seedTestSupersession(db, superseded.id, 'current')
      table.insert({
        id: 'persona-only',
        agentId: 'excluded-agent',
        kind: 'persona',
        content: 'persona'
      })
      setTestMemoryStatus(db, table, 'persona-only', 'embedded', {
        embeddingId: 'persona-only',
        embeddingDim: 8,
        embeddingModel: 'legacy:model'
      })
      table.insert({
        id: 'working-only',
        agentId: 'excluded-agent',
        kind: 'working',
        content: 'working'
      })
      setTestMemoryStatus(db, table, 'working-only', 'embedded', {
        embeddingId: 'working-only',
        embeddingDim: 8,
        embeddingModel: 'legacy:model'
      })
      const excludedSuperseded = table.insert({
        id: 'excluded-superseded',
        agentId: 'excluded-agent',
        kind: 'semantic',
        content: 'old excluded'
      })
      setTestMemoryStatus(db, table, 'excluded-superseded', 'embedded', {
        embeddingId: 'excluded-superseded',
        embeddingDim: 8,
        embeddingModel: 'legacy:model'
      })
      seedTestSupersession(db, excludedSuperseded.id, 'persona-only')

      expect(table.getCurrentEmbeddingDimension('deepchat', 'p:m')).toBe(4)
      expect(table.hasStaleEmbeddings('deepchat', 4, 'p:m')).toBe(true)
      expect(table.countStaleEmbeddings('deepchat', 4, 'p:m')).toBe(1)
      expect(table.hasStaleEmbeddings('deepchat', 8, 'legacy:model')).toBe(true)
      expect(table.getCurrentEmbeddingDimension('deepchat', 'missing:model')).toBeNull()
      expect(table.getCurrentEmbeddingDimension('excluded-agent', 'legacy:model')).toBeNull()
      expect(table.hasStaleEmbeddings('excluded-agent', 4, 'p:m')).toBe(false)
      expect(table.countStaleEmbeddings('excluded-agent', 4, 'p:m')).toBe(0)
    } finally {
      db.close()
    }
  })

  it('computes memory health stats with full-table counters and bounded access previews', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      table.insert({
        id: 'e1',
        agentId: 'a',
        kind: 'episodic',
        category: 'user_preference',
        content: 'event',
        importance: 0.1,
        status: 'embedded'
      })
      table.insert({
        id: 's1',
        agentId: 'a',
        kind: 'semantic',
        category: 'project_fact',
        content: 'fact',
        importance: 0.3,
        status: 'pending_embedding'
      })
      table.insert({
        id: 'r1',
        agentId: 'a',
        kind: 'reflection',
        content: 'reflection',
        importance: 0.5,
        status: 'error'
      })
      db.prepare("UPDATE agent_memory SET category = 'legacy_unknown' WHERE id = 'r1'").run()
      table.insert({
        id: 'p1',
        agentId: 'a',
        kind: 'persona',
        category: 'heuristic',
        content: 'persona',
        importance: 0.7,
        status: 'archived'
      })
      table.insert({
        id: 'w1',
        agentId: 'a',
        kind: 'working',
        content: 'working',
        importance: 0.9,
        status: 'fts_only'
      })
      table.insert({
        id: 'c1',
        agentId: 'a',
        kind: 'semantic',
        category: 'anti_pattern',
        content: 'conflict',
        importance: 0.2,
        status: 'conflicted'
      })
      seedTestConflictState(db, 'c1', 'challenged')
      const superseded = table.insert({
        id: 'old',
        agentId: 'a',
        kind: 'semantic',
        category: 'task_outcome',
        content: 'old',
        importance: 0.8,
        status: 'embedded'
      })
      seedTestSupersession(db, superseded.id, 's1')
      table.insert({ id: 'other', agentId: 'b', kind: 'semantic', content: 'other' })

      table.recordAccess('e1', 600)
      table.recordAccess('e1', 700)
      table.recordAccess('r1', 650)
      table.setConfidence('e1', 0.8)
      table.setConfidence('s1', 0.4)

      const stats = table.getHealthStats('a')
      expect(stats.totalRows).toBe(7)
      expect(stats.byKind).toEqual({
        episodic: 1,
        semantic: 3,
        reflection: 1,
        persona: 1,
        working: 1
      })
      expect(stats.byCategory).toMatchObject({
        user_preference: 1,
        project_fact: 1,
        task_outcome: 1,
        heuristic: 1,
        anti_pattern: 1,
        uncategorized: 2
      })
      expect(stats.byStatus).toEqual({
        pending_embedding: 1,
        embedded: 2,
        error: 1,
        fts_only: 1,
        archived: 1,
        conflicted: 1
      })
      expect(stats.neverAccessed).toBe(5)
      expect(stats.importanceAvg).toBeCloseTo(0.5)
      expect(stats.importanceMedian).toBe(0.5)
      expect(stats.confidenceAvg).toBeCloseTo(0.6)
      expect(stats.conflicted).toBe(1)
      expect(stats.challenged).toBe(1)

      table.recordAccess('p1', 800)
      table.recordAccess('c1', 900)
      table.recordAccess('old', 1000)
      table.recordAccess('w1', 1100)
      expect(table.listTopAccessed('a', 5).map((row) => row.id)).toEqual(['e1', 'r1'])
    } finally {
      db.close()
    }
  })

  it('returns zero memory health stats for an empty agent', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      const stats = table.getHealthStats('empty')
      expect(stats.totalRows).toBe(0)
      expect(stats.byKind).toEqual({
        episodic: 0,
        semantic: 0,
        reflection: 0,
        persona: 0,
        working: 0
      })
      expect(stats.byCategory).toEqual({
        user_preference: 0,
        project_fact: 0,
        task_outcome: 0,
        heuristic: 0,
        anti_pattern: 0,
        uncategorized: 0
      })
      expect(stats.byStatus).toEqual({
        pending_embedding: 0,
        embedded: 0,
        error: 0,
        fts_only: 0,
        archived: 0,
        conflicted: 0
      })
      expect(stats.neverAccessed).toBe(0)
      expect(stats.importanceAvg).toBeNull()
      expect(stats.importanceMedian).toBeNull()
      expect(stats.confidenceAvg).toBeNull()
      expect(stats.conflicted).toBe(0)
      expect(stats.challenged).toBe(0)
    } finally {
      db.close()
    }
  })

  it('computes even-count importance median and null confidence average in SQLite', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      for (const [id, importance] of [
        ['m1', 0.1],
        ['m2', 0.3],
        ['m3', 0.7],
        ['m4', 0.9]
      ] as const) {
        table.insert({
          id,
          agentId: 'a',
          kind: 'semantic',
          content: id,
          importance,
          status: 'embedded'
        })
      }

      const stats = table.getHealthStats('a')
      expect(stats.totalRows).toBe(4)
      expect(stats.importanceAvg).toBeCloseTo(0.5)
      expect(stats.importanceMedian).toBeCloseTo(0.5)
      expect(stats.confidenceAvg).toBeNull()
    } finally {
      db.close()
    }
  })

  it('isolates exact content tombstones by non-agent scope', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const forgottenScope = { type: 'project', id: 'project-1' } as const
      const otherScope = { type: 'project', id: 'project-2' } as const
      const original = table.insert({
        id: 'forgotten-project',
        agentId: 'a',
        kind: 'semantic',
        content: 'Project Saffron is paused',
        provenanceKey: 'project-1-source',
        scope: forgottenScope
      })
      expect(
        table.tombstoneAndDelete({
          agentId: 'a',
          id: original.id,
          expectedRevision: original.decision_revision,
          createdAt: 1_000
        })
      ).toMatchObject({ id: original.id })

      expect(
        table.insertClaimUnlessTombstoned({
          id: 'same-project',
          agentId: 'a',
          kind: 'semantic',
          content: ' Project   Saffron is paused ',
          provenanceKey: 'project-1-independent-source',
          scope: forgottenScope
        })
      ).toBeNull()
      const otherProject = table.insertClaimUnlessTombstoned({
        id: 'other-project',
        agentId: 'a',
        kind: 'semantic',
        content: 'Project Saffron is paused',
        provenanceKey: 'project-2-source',
        scope: otherScope
      })
      expect(otherProject).toMatchObject({ id: 'other-project' })
      if (!otherProject) throw new Error('expected cross-scope insert to succeed')
      expect(
        table.insertClaimUnlessTombstoned({
          id: 'agent-scope',
          agentId: 'a',
          kind: 'semantic',
          content: 'Project Saffron is paused',
          provenanceKey: 'agent-source'
        })
      ).toMatchObject({ id: 'agent-scope' })

      const editableReplay = table.insert({
        id: 'project-edit-replay',
        agentId: 'a',
        kind: 'semantic',
        content: 'Unrelated project claim',
        provenanceKey: 'project-edit-source',
        scope: forgottenScope
      })
      expect(
        table.updateUserContentAndInvalidateEmbedding({
          agentId: 'a',
          id: editableReplay.id,
          expectedRevision: editableReplay.decision_revision,
          content: 'Project Saffron is paused',
          provenanceKey: 'project-edit-replay-source',
          at: 1_001
        })
      ).toEqual({ action: 'suppressed', reason: 'forgotten' })
      expect(table.getById(editableReplay.id)).toMatchObject({
        content: 'Unrelated project claim',
        provenance_key: 'project-edit-source',
        decision_revision: editableReplay.decision_revision
      })

      const archivedReplay = table.insert({
        id: 'project-archived-replay',
        agentId: 'a',
        kind: 'semantic',
        content: 'Project Saffron is paused',
        provenanceKey: 'project-archived-source',
        status: 'archived',
        scope: forgottenScope
      })
      expect(
        table.restoreArchivedMemory({
          agentId: 'a',
          id: archivedReplay.id,
          expectedRevision: archivedReplay.decision_revision
        })
      ).toBe(false)

      const supersessionHead = table.insert({
        id: 'project-supersession-head',
        agentId: 'a',
        kind: 'semantic',
        content: 'Current project status',
        scope: forgottenScope
      })
      const supersededReplay = table.insert({
        id: 'project-superseded-replay',
        agentId: 'a',
        kind: 'semantic',
        content: 'Project Saffron is paused',
        provenanceKey: 'project-superseded-source',
        supersededBy: supersessionHead.id,
        scope: forgottenScope
      })
      expect(
        table.reviveSupersededMemory({
          agentId: 'a',
          id: supersededReplay.id,
          expectedRevision: supersededReplay.decision_revision
        })
      ).toBe(false)

      const conflictTarget = table.insert({
        id: 'project-conflict-target',
        agentId: 'a',
        kind: 'semantic',
        content: 'Current conflict target',
        scope: forgottenScope
      })
      expect(
        table.markConflictIfRevision(
          'a',
          conflictTarget.id,
          conflictTarget.decision_revision,
          'challenged'
        )
      ).toBe(true)
      const conflictedReplay = table.insert({
        id: 'project-conflicted-replay',
        agentId: 'a',
        kind: 'semantic',
        content: 'Project Saffron is paused',
        provenanceKey: 'project-conflicted-source',
        lifecycleState: 'conflicted',
        embeddingState: 'pending',
        conflictWith: conflictTarget.id,
        scope: forgottenScope
      })
      expect(
        table.activateResolvedChallenger({
          agentId: 'a',
          id: conflictedReplay.id,
          targetId: conflictTarget.id,
          expectedRevision: conflictedReplay.decision_revision
        })
      ).toBe(false)

      expect(
        table.updateUserContentAndInvalidateEmbedding({
          agentId: 'a',
          id: otherProject.id,
          expectedRevision: otherProject.decision_revision,
          content: 'Project Saffron is paused',
          provenanceKey: 'project-2-updated-source',
          at: 1_002
        })
      ).toEqual({ action: 'updated' })
    } finally {
      db.close()
    }
  })

  it('atomically releases exact tombstones only for an explicitly reauthorized insert', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const original = table.insert({
        id: 'forgotten',
        agentId: 'a',
        kind: 'semantic',
        content: 'Secret launch plan',
        provenanceKey: 'session:secret-span'
      })
      expect(
        table.tombstoneAndDelete({
          agentId: 'a',
          id: original.id,
          expectedRevision: original.decision_revision,
          createdAt: 1_000
        })
      ).toMatchObject({ id: original.id })

      expect(
        table.insertExplicitlyReauthorizedClaim({
          id: 'unrelated',
          agentId: 'a',
          kind: 'semantic',
          content: 'Independent claim',
          provenanceKey: 'independent-source'
        })
      ).toBeNull()
      expect(db.prepare('SELECT COUNT(*) AS count FROM agent_memory_tombstone').get()).toEqual({
        count: 2
      })

      db.exec(`
        CREATE TRIGGER fail_explicit_relearn
        BEFORE INSERT ON agent_memory
        WHEN NEW.id = 'reauthorized'
        BEGIN
          SELECT RAISE(ABORT, 'forced relearn failure');
        END;
      `)
      expect(() =>
        table.insertExplicitlyReauthorizedClaim({
          id: 'reauthorized',
          agentId: 'a',
          kind: 'semantic',
          content: '  Secret   launch plan ',
          provenanceKey: 'session:secret-span'
        })
      ).toThrow(/forced relearn failure/)
      expect(table.getById('reauthorized')).toBeUndefined()
      expect(db.prepare('SELECT COUNT(*) AS count FROM agent_memory_tombstone').get()).toEqual({
        count: 2
      })

      db.exec('DROP TRIGGER fail_explicit_relearn')
      expect(
        table.insertExplicitlyReauthorizedClaim({
          id: 'reauthorized',
          agentId: 'a',
          kind: 'semantic',
          content: '  Secret   launch plan ',
          provenanceKey: 'session:secret-span'
        })
      ).toMatchObject({ id: 'reauthorized' })
      expect(db.prepare('SELECT COUNT(*) AS count FROM agent_memory_tombstone').get()).toEqual({
        count: 0
      })
    } finally {
      db.close()
    }
  })

  it('keeps raw insertion and deletion outside the runtime mutation port', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      expect(() =>
        table.insertInternalMemory({
          id: 'invalid-internal',
          agentId: 'a',
          kind: 'semantic',
          content: 'user claim'
        } as unknown as Parameters<typeof table.insertInternalMemory>[0])
      ).toThrow(/unsupported internal memory kind/)
      const claim = table.insert({
        id: 'claim',
        agentId: 'a',
        kind: 'semantic',
        content: 'user claim'
      })
      const working = table.insertInternalMemory({
        id: 'working',
        agentId: 'a',
        kind: 'working',
        content: 'working projection'
      })

      expect(table.deleteInternalMemory('a', claim.id)).toBe(false)
      expect(table.deleteInternalMemory('other', working.id)).toBe(false)
      expect(table.deleteInternalMemory('a', working.id)).toBe(true)
      expect(table.getById(claim.id)).toBeDefined()
      expect(table.getById(working.id)).toBeUndefined()
    } finally {
      db.close()
    }
  })

  it('persists idempotent derivations after parent deletion', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({
        id: 'parent',
        agentId: 'a',
        kind: 'semantic',
        content: 'source claim'
      })
      table.insert({
        id: 'child',
        agentId: 'a',
        kind: 'reflection',
        content: 'derived claim'
      })
      const edge = {
        agentId: 'a',
        parentMemoryId: 'parent',
        childMemoryId: 'child',
        derivationKind: 'reflection' as const,
        createdAt: 2_000
      }

      expect(
        table.insertDerivations([
          edge,
          edge,
          {
            ...edge,
            parentMemoryId: 'child'
          }
        ])
      ).toBe(1)
      expect(table.listDerivationsByChild('a', 'child')).toEqual([
        {
          agent_id: 'a',
          parent_memory_id: 'parent',
          child_memory_id: 'child',
          derivation_kind: 'reflection',
          created_at: 2_000
        }
      ])
      table.delete('parent')
      expect(table.listDerivationsByParent('a', 'parent')).toHaveLength(1)
      expect(table.listDerivationsByChild('other', 'child')).toEqual([])
    } finally {
      db.close()
    }
  })

  it('pages parent and child lineage by the full asymmetric keyset', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insertDerivations([
        {
          agentId: 'a',
          parentMemoryId: 'parent-a',
          childMemoryId: 'root',
          derivationKind: 'merge',
          createdAt: 100
        },
        {
          agentId: 'a',
          parentMemoryId: 'parent-a',
          childMemoryId: 'root',
          derivationKind: 'reflection',
          createdAt: 100
        },
        {
          agentId: 'a',
          parentMemoryId: 'parent-b',
          childMemoryId: 'root',
          derivationKind: 'merge',
          createdAt: 100
        },
        {
          agentId: 'a',
          parentMemoryId: 'root',
          childMemoryId: 'child-a',
          derivationKind: 'manual_edit',
          createdAt: 90
        },
        {
          agentId: 'a',
          parentMemoryId: 'root',
          childMemoryId: 'child-b',
          derivationKind: 'supersede',
          createdAt: 110
        },
        {
          agentId: 'other',
          parentMemoryId: 'other-parent',
          childMemoryId: 'root',
          derivationKind: 'merge',
          createdAt: 1
        }
      ])

      const firstParents = table.listDerivationPage('a', 'root', 'parents', null, 2)
      expect(firstParents.map((row) => [row.parent_memory_id, row.derivation_kind])).toEqual([
        ['parent-a', 'merge'],
        ['parent-a', 'reflection']
      ])
      expect(
        table
          .listDerivationPage(
            'a',
            'root',
            'parents',
            { createdAt: 100, memoryId: 'parent-a', derivationKind: 'reflection' },
            2
          )
          .map((row) => row.parent_memory_id)
      ).toEqual(['parent-b'])
      expect(
        table
          .listDerivationPage('a', 'root', 'children', null, 10)
          .map((row) => row.child_memory_id)
      ).toEqual(['child-a', 'child-b'])
    } finally {
      db.close()
    }
  })

  it('uses generation-checked dirty seeds and discards derived state on Agent retirement', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const claim = table.insert({
        id: 'claim',
        agentId: 'a',
        kind: 'semantic',
        content: 'claim',
        status: 'embedded',
        createdAt: 1_000
      })
      table.insert({
        id: 'reflection',
        agentId: 'a',
        kind: 'reflection',
        content: 'reflection',
        status: 'embedded',
        createdAt: 1_100
      })
      expect(table.countDirtySeeds('a')).toBe(2)
      const staleSeed = table.listDirtySeeds('a', 10)[0]
      expect(staleSeed).toEqual({
        memoryId: claim.id,
        generation: 1,
        claimRevision: 1,
        enqueuedAt: 1_000
      })

      expect(
        table.updateUserMetadataIfRevision({
          agentId: 'a',
          id: claim.id,
          expectedRevision: claim.decision_revision,
          importance: 0.9,
          lastAccessedAt: 2_000
        })
      ).toBe(true)
      const currentSeed = table.listDirtySeeds('a', 10).find((seed) => seed.memoryId === claim.id)!
      expect(currentSeed).toEqual({
        memoryId: claim.id,
        generation: 2,
        claimRevision: 2,
        enqueuedAt: 2_000
      })
      expect(table.listDirtySeeds('a', Number.NaN)).toEqual([])
      const reflectionSeed = table
        .listDirtySeeds('a', Number.POSITIVE_INFINITY)
        .find((seed) => seed.memoryId === 'reflection')!
      expect(reflectionSeed).toEqual({
        memoryId: 'reflection',
        generation: 1,
        claimRevision: 1,
        enqueuedAt: 1_100
      })
      table.insert({
        id: 'later-claim',
        agentId: 'a',
        kind: 'semantic',
        content: 'later claim',
        createdAt: 3_000
      })
      expect(table.deferDirtySeeds('a', [staleSeed], 2_500)).toBe(0)
      expect(table.deferDirtySeeds('a', [currentSeed], 2_500)).toBe(1)
      expect(table.listDirtySeeds('a', 10)).toEqual([
        reflectionSeed,
        {
          memoryId: 'later-claim',
          generation: 1,
          claimRevision: 1,
          enqueuedAt: 3_000
        },
        { ...currentSeed, enqueuedAt: 3_001 }
      ])
      expect(table.settleDirtySeeds('a', [staleSeed])).toBe(0)
      expect(table.settleDirtySeeds('a', [currentSeed, staleSeed])).toBe(1)

      table.insertDerivations([
        {
          agentId: 'a',
          parentMemoryId: claim.id,
          childMemoryId: 'reflection',
          derivationKind: 'manual_edit',
          createdAt: 2_000
        }
      ])
      expect(table.retireAgentMemoryNamespace('a')).toBe(3)
      expect(table.countDirtySeeds('a')).toBe(0)
      expect(table.listDerivationsByChild('a', 'reflection')).toEqual([])
    } finally {
      db.close()
    }
  })

  it('rejects stale or conflicted tombstone deletes without side effects', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const target = table.insert({
        id: 'target',
        agentId: 'a',
        kind: 'semantic',
        content: 'target fact',
        provenanceKey: 'target-source'
      })

      expect(
        table.tombstoneAndDelete({
          agentId: 'a',
          id: target.id,
          expectedRevision: target.decision_revision + 1,
          createdAt: 1_000
        })
      ).toBeNull()
      expect(
        table.tombstoneAndDelete({
          agentId: 'b',
          id: target.id,
          expectedRevision: target.decision_revision,
          createdAt: 1_000
        })
      ).toBeNull()

      table.insert({
        id: 'challenger',
        agentId: 'a',
        kind: 'semantic',
        content: 'challenger fact',
        status: 'conflicted',
        conflictWith: target.id
      })
      seedTestConflictState(db, target.id, 'challenged')
      const challenged = table.getById(target.id)!
      expect(
        table.tombstoneAndDelete({
          agentId: 'a',
          id: challenged.id,
          expectedRevision: challenged.decision_revision,
          createdAt: 1_000
        })
      ).toBeNull()

      expect(table.getById(target.id)).toBeDefined()
      expect(db.prepare('SELECT COUNT(*) AS count FROM agent_memory_tombstone').get()).toEqual({
        count: 0
      })
    } finally {
      db.close()
    }
  })

  it('tombstones claims on clear and retires the namespace for agent deletion', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({
        id: 'claim',
        agentId: 'a',
        kind: 'semantic',
        content: 'remembered claim',
        provenanceKey: 'claim-source'
      })
      table.insert({
        id: 'archived',
        agentId: 'a',
        kind: 'episodic',
        content: 'archived claim',
        provenanceKey: 'archived-source'
      })
      archiveTestMemory(table, 'archived')
      table.insert({ id: 'persona', agentId: 'a', kind: 'persona', content: 'persona text' })
      table.insert({ id: 'working', agentId: 'a', kind: 'working', content: 'working text' })
      table.insert({
        id: 'other',
        agentId: 'b',
        kind: 'semantic',
        content: 'remembered claim',
        provenanceKey: 'claim-source'
      })

      expect(completeAgentMemoryClear(table, 'a', 2_000)).toBe(4)
      expect(table.countByAgent('a')).toBe(0)
      expect(table.countDirtySeeds('a')).toBe(0)
      expect(table.getById('other')).toBeDefined()
      expect(
        db
          .prepare(
            `SELECT identity_kind, COUNT(*) AS count
             FROM agent_memory_tombstone
             WHERE agent_id = 'a'
             GROUP BY identity_kind
             ORDER BY identity_kind`
          )
          .all()
      ).toEqual([
        { identity_kind: 'content', count: 2 },
        { identity_kind: 'provenance', count: 2 }
      ])

      expect(
        table.insertClaimUnlessTombstoned({
          id: 'claim-replay',
          agentId: 'a',
          kind: 'semantic',
          content: 'remembered claim',
          provenanceKey: 'claim-source'
        })
      ).toBeNull()
      expect(
        table.insertClaimUnlessTombstoned({
          id: 'persona-replay',
          agentId: 'a',
          kind: 'persona',
          content: 'persona text'
        })
      ).toMatchObject({ id: 'persona-replay' })
      expect(
        table.insertClaimUnlessTombstoned({
          id: 'working-replay',
          agentId: 'a',
          kind: 'working',
          content: 'working text'
        })
      ).toMatchObject({ id: 'working-replay' })

      expect(table.retireAgentMemoryNamespace('a')).toBe(2)
      expect(
        db
          .prepare("SELECT COUNT(*) AS count FROM agent_memory_tombstone WHERE agent_id = 'a'")
          .get()
      ).toEqual({ count: 0 })
      expect(
        table.insertClaimUnlessTombstoned({
          id: 'claim-after-retirement',
          agentId: 'a',
          kind: 'semantic',
          content: 'remembered claim',
          provenanceKey: 'claim-source'
        })
      ).toMatchObject({ id: 'claim-after-retirement' })
    } finally {
      db.close()
    }
  })

  it('persists and resumes a large clear across bounded transactions', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      const claimCount = 600
      for (let index = 0; index < claimCount; index += 1) {
        table.insert({
          id: `claim-${index}`,
          agentId: 'a',
          kind: 'semantic',
          content: `remembered claim ${index}`,
          provenanceKey: `claim-source-${index}`
        })
      }
      table.insert({
        id: 'other-agent',
        agentId: 'b',
        kind: 'semantic',
        content: 'other agent claim',
        provenanceKey: 'other-agent-source'
      })

      expect(table.beginMemoryClear('a', 2_000)).toMatchObject({
        agentId: 'a',
        removed: 0,
        phase: 'claims'
      })
      expect(table.completeMemoryClear('a')).toBe(false)
      expect(table.listPendingMemoryClearJobs()).toHaveLength(1)
      const firstBatch = table.processMemoryClearBatch('a')
      expect(firstBatch).toMatchObject({
        removedInBatch: 256,
        job: { removed: 256, phase: 'claims' }
      })
      expect(table.countByAgent('a')).toBe(claimCount - 256)
      expect(() =>
        table.insert({
          id: 'late-write',
          agentId: 'a',
          kind: 'semantic',
          content: 'must not survive clear'
        })
      ).toThrow(/agent memory clear in progress/)
      expect(() =>
        db.prepare("UPDATE agent_memory SET content = 'escaped' WHERE id = 'claim-256'").run()
      ).toThrow(/agent memory clear in progress/)
      expect(() =>
        db.prepare("UPDATE agent_memory SET agent_id = 'b' WHERE id = 'claim-256'").run()
      ).toThrow(/agent memory clear in progress/)
      expect(() =>
        db.prepare("UPDATE agent_memory SET agent_id = 'a' WHERE id = 'other-agent'").run()
      ).toThrow(/agent memory clear in progress/)

      let job = firstBatch!.job
      while (job.phase === 'claims') {
        const batch = table.processMemoryClearBatch('a')
        if (!batch) throw new Error('clear job disappeared before completion')
        job = batch.job
      }
      expect(job.removed).toBe(claimCount)
      expect(table.listPendingMemoryClearJobs()).toEqual([job])
      expect(table.countByAgent('a')).toBe(0)
      expect(table.getById('other-agent')).toBeDefined()
      expect(
        db
          .prepare(
            `SELECT COUNT(*) AS count
             FROM agent_memory_tombstone
             WHERE agent_id = 'a'`
          )
          .get()
      ).toEqual({ count: claimCount * 2 })
      expect(table.completeMemoryClear('a')).toBe(true)
      expect(table.completeMemoryClear('a')).toBe(true)
      expect(table.listPendingMemoryClearJobs()).toEqual([])
      expect(() =>
        table.insert({
          id: 'post-clear-write',
          agentId: 'a',
          kind: 'semantic',
          content: 'allowed after cleanup'
        })
      ).not.toThrow()
    } finally {
      db.close()
    }
  })

  it('atomically skips stale bookkeeping writes while an Agent clear is pending', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      for (const id of ['access', 'batch', 'decay', 'confidence', 'consolidated']) {
        table.insert({
          id,
          agentId: 'a',
          kind: 'semantic',
          content: `${id} claim`
        })
      }
      table.insert({
        id: 'other-agent',
        agentId: 'b',
        kind: 'semantic',
        content: 'other agent claim'
      })
      const before = new Map(
        ['access', 'batch', 'decay', 'confidence', 'consolidated'].map((id) => [
          id,
          table.getById(id)
        ])
      )

      table.beginMemoryClear('a', 2_000)

      expect(() => {
        table.recordAccess('access', 3_000)
        table.recordAccessBatch(['batch', 'other-agent'], 3_000)
        table.updateDecayScore('decay', 0.25, 3_000)
        table.setConfidence('confidence', 0.9)
        table.setLastConsolidatedAt('consolidated', 3_000)
      }).not.toThrow()

      for (const [id, row] of before) {
        expect(table.getById(id)).toEqual(row)
      }
      expect(table.getById('other-agent')).toMatchObject({
        last_accessed: 3_000,
        access_count: 1
      })
    } finally {
      db.close()
    }
  })

  it('round-trips source_entry_ids lineage and leaves it null when absent', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      table.insert({
        id: 'm1',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'with lineage',
        sourceSession: 's1',
        sourceEntryIds: [11, 12]
      })
      table.insert({ id: 'm2', agentId: 'deepchat', kind: 'semantic', content: 'no lineage' })
      // Empty arrays collapse to NULL (no lineage worth recording).
      table.insert({
        id: 'm3',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'empty lineage',
        sourceEntryIds: []
      })

      const native = {
        kind: 'dim' as const,
        sessionId: 'native',
        branchId: 'main',
        through: '9007199254740993',
        messageId: 'message'
      }
      table.insert({
        id: 'native-lineage',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'native evidence',
        sourceSession: 's1',
        sourceEntryIds: [native]
      })
      expect(JSON.parse(table.getById('native-lineage')!.source_entry_ids!)).toEqual([native])
      expect(JSON.parse(table.getById('m1')!.source_entry_ids!)).toEqual([11, 12])
      expect(table.getById('m2')?.source_entry_ids).toBe(null)
      expect(table.getById('m3')?.source_entry_ids).toBe(null)
    } finally {
      db.close()
    }
  })

  it("hides the internal 'working' cache row from generic listings, recall, and embedding", () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()

      table.insert({ id: 'unit', agentId: 'a', kind: 'semantic', content: 'redis caching note' })
      table.insert({ id: 'work', agentId: 'a', kind: 'working', content: 'redis working blob' })

      // Generic listing hides working; an explicit kinds allowlist still surfaces it.
      expect(table.listByAgent('a').map((row) => row.id)).toEqual(['unit'])
      expect(table.listByAgent('a', { kinds: ['working'] }).map((row) => row.id)).toEqual(['work'])
      // Keyword recall never returns the working blob.
      expect(table.search('a', 'redis').map((row) => row.id)).toEqual(['unit'])
      // Working rows are never queued for embedding.
      expect(table.listPendingEmbedding(50, 'a').map((row) => row.id)).toEqual(['unit'])
      expect(table.listPendingEmbedding(50).map((row) => row.id)).toEqual(['unit'])
    } finally {
      db.close()
    }
  })

  it('listWorkingCandidates pages by the stable working-blob ordering cursor', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({
        id: 'm1',
        agentId: 'a',
        kind: 'semantic',
        content: 'first',
        importance: 0.4,
        createdAt: 1000
      })
      table.insert({
        id: 'm2',
        agentId: 'a',
        kind: 'episodic',
        content: 'second',
        importance: 0.8,
        createdAt: 2000
      })
      table.insert({
        id: 'm3',
        agentId: 'a',
        kind: 'semantic',
        content: 'third',
        importance: 0.9,
        createdAt: 3000
      })
      table.insert({
        id: 'm4',
        agentId: 'a',
        kind: 'semantic',
        content: 'fourth',
        importance: 0.9,
        createdAt: 4000
      })
      table.recordAccess('m3', 5000)
      table.recordAccess('m4', 5000)
      table.recordAccess('m4', 6000)
      const archived = table.insert({
        id: 'archived',
        agentId: 'a',
        kind: 'semantic',
        content: 'archived',
        importance: 1,
        createdAt: 9000
      })
      archiveTestMemory(table, archived.id)
      table.insert({ id: 'working', agentId: 'a', kind: 'working', content: 'working' })
      table.insert({
        id: 'session-only',
        agentId: 'a',
        kind: 'semantic',
        content: 'session-only',
        importance: 1,
        createdAt: 10_000,
        scope: { type: 'session', id: 'session-1' }
      })
      const superseded = table.insert({
        id: 'superseded',
        agentId: 'a',
        kind: 'semantic',
        content: 'superseded',
        importance: 1,
        createdAt: 8000
      })
      seedTestSupersession(db, superseded.id, 'm4')

      const firstPage = table.listWorkingCandidates('a', 2)
      expect(firstPage.map((row) => row.id)).toEqual(['m4', 'm3'])
      const cursorRow = firstPage[1]
      const secondPage = table.listWorkingCandidates('a', 2, {
        importance: cursorRow.importance,
        accessCount: cursorRow.access_count,
        createdAt: cursorRow.created_at,
        id: cursorRow.id
      })
      expect(secondPage.map((row) => row.id)).toEqual(['m2', 'm1'])

      for (const hasCursor of [false, true]) {
        const params = hasCursor
          ? ['a', 0.9, 0.9, 1, 0.9, 1, 3000, 0.9, 1, 3000, 'm3', 2]
          : ['a', 2]
        const plan = db
          .prepare(`EXPLAIN QUERY PLAN ${buildWorkingCandidatesSelectSql!(hasCursor)}`)
          .all(...params) as Array<{ detail: string }>
        expect(
          plan.some((row) => row.detail.includes('idx_agent_memory_working_candidates_v1'))
        ).toBe(true)
        expect(plan.some((row) => row.detail.includes('TEMP B-TREE'))).toBe(false)
      }
    } finally {
      db.close()
    }
  })
})

function ftsActive(db: InstanceType<NonNullable<typeof Database>>): boolean {
  const row = db
    .prepare(`SELECT name FROM sqlite_master WHERE type='table' AND name='agent_memory_fts'`)
    .get()
  return !!row
}

describeIfSqlite('AgentMemoryTable FTS5 + migration', () => {
  it('carries authoritative claim metadata and exposes additive migrations', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      const createSql = table.getCreateTableSQL()
      expect(createSql).toContain('embedding_model')
      expect(createSql).toContain('source_entry_ids')
      expect(createSql).toContain('confidence')
      expect(createSql).toContain('last_consolidated_at')
      expect(createSql).toContain('conflict_state')
      expect(createSql).toContain('persona_state')
      expect(createSql).toContain('conflict_with')
      expect(createSql).toContain('category')
      expect(createSql).toContain('decision_revision INTEGER NOT NULL DEFAULT 1')
      expect(createSql).toContain("temporal_kind TEXT NOT NULL DEFAULT 'atemporal'")
      expect(createSql).toContain('temporal_confidence REAL')
      expect(createSql).toContain('CREATE TABLE IF NOT EXISTS agent_memory_tombstone')
      expect(createSql).toContain('CREATE TABLE IF NOT EXISTS agent_memory_clear_job')
      expect(createSql).toContain('CREATE TABLE IF NOT EXISTS agent_memory_derivation')
      expect(createSql).toContain('CREATE TABLE IF NOT EXISTS agent_memory_dirty')
      expect(createSql).toContain('CREATE TRIGGER IF NOT EXISTS agent_memory_dirty_ai')
      expect(createSql).toContain('CREATE TRIGGER IF NOT EXISTS agent_memory_temporal_bi_v1')
      expect(createSql).toContain("scope_type TEXT NOT NULL DEFAULT 'agent'")
      expect(createSql).toContain('CREATE TRIGGER IF NOT EXISTS agent_memory_scope_bi_v1')
      expect(table.getLatestVersion()).toBe(52)
      expect(table.getMigrationSQL(32)).toMatch(/ADD COLUMN embedding_model/)
      expect(table.getMigrationSQL(33)).toMatch(/ADD COLUMN confidence/)
      expect(table.getMigrationSQL(34)).toMatch(/ADD COLUMN persona_state/)
      expect(table.getMigrationSQL(35)).toMatch(/ADD COLUMN conflict_with/)
      expect(table.getMigrationSQL(37)).toMatch(/ADD COLUMN category/)
      expect(table.getMigrationSQL(41)).toMatch(/ADD COLUMN decision_revision/)
      expect(table.getMigrationSQL(46)).toMatch(/ADD COLUMN temporal_kind/)
      expect(table.getMigrationSQL(47)).toMatch(/CREATE TABLE IF NOT EXISTS agent_memory_tombstone/)
      expect(table.getMigrationSQL(48)).toMatch(
        /CREATE TABLE IF NOT EXISTS agent_memory_derivation/
      )
      expect(table.getMigrationSQL(49)).toMatch(/DROP TRIGGER IF EXISTS agent_memory_dirty_ai/)
      expect(table.getMigrationSQL(51)).toMatch(/ADD COLUMN scope_type/)
      expect(table.getMigrationSQL(52)).toMatch(/CREATE TABLE IF NOT EXISTS agent_memory_clear_job/)
      expect(table.getMigrationSQL(31)).toBeNull()

      table.createTable()
      const columns = (
        db.prepare('PRAGMA table_info(agent_memory)').all() as Array<{ name: string }>
      ).map((column) => column.name)
      expect(columns).toContain('embedding_model')
      expect(columns).toContain('persona_state')
      expect(columns).toContain('conflict_with')
      expect(columns).toContain('category')
      expect(columns).toContain('decision_revision')
      expect(columns).toContain('temporal_kind')
      expect(columns).toContain('valid_from')
      expect(columns).toContain('valid_until')
      expect(columns).toContain('temporal_confidence')
      expect(columns).toContain('temporal_precision')
      expect(columns).toContain('temporal_timezone')
      expect(columns).toContain('scope_type')
      expect(columns).toContain('scope_id')
      expect(
        db
          .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'agent_memory_tombstone'"
          )
          .get()
      ).toEqual({ name: 'agent_memory_tombstone' })
      expect(
        db
          .prepare(
            "SELECT 1 AS present FROM sqlite_master WHERE type = 'index' AND name = 'idx_agent_memory_recall_importance_v5'"
          )
          .get()
      ).toBeUndefined()

      const row = table.insert({
        id: 'temporal',
        agentId: 'a',
        kind: 'semantic',
        content: 'User is in Shanghai this month.',
        temporal: {
          temporalKind: 'state',
          validFrom: 100,
          validUntil: 200,
          temporalConfidence: 0.9,
          temporalPrecision: 'month',
          temporalTimeZone: 'Asia/Shanghai'
        }
      })
      expect(row).toMatchObject({
        temporal_kind: 'state',
        valid_from: 100,
        valid_until: 200,
        temporal_confidence: 0.9,
        temporal_precision: 'month',
        temporal_timezone: 'Asia/Shanghai'
      })
    } finally {
      db.close()
    }
  })

  it('applies the temporal migration to a pre-temporal memory table', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      db.exec(`
        CREATE TABLE agent_memory (
          id TEXT PRIMARY KEY,
          agent_id TEXT NOT NULL,
          kind TEXT NOT NULL,
          content TEXT NOT NULL,
          created_at INTEGER NOT NULL
        );
        INSERT INTO agent_memory (id, agent_id, kind, content, created_at)
        VALUES ('legacy', 'a', 'semantic', 'legacy memory', 1),
               ('invalid', 'a', 'semantic', 'invalid temporal memory', 2);
      `)
      const table = new AgentMemoryTableCtor(db)
      const migration = table.getMigrationSQL(46)
      if (!migration) throw new Error('expected temporal migration')

      db.exec(migration)
      db.prepare("UPDATE agent_memory SET temporal_kind = 'state' WHERE id = 'invalid'").run()
      table.finalizeMigration(46)

      expect(
        db
          .prepare(
            `SELECT temporal_kind, valid_from, valid_until, temporal_confidence,
                    temporal_precision, temporal_timezone
             FROM agent_memory WHERE id = 'legacy'`
          )
          .get()
      ).toEqual({
        temporal_kind: 'atemporal',
        valid_from: null,
        valid_until: null,
        temporal_confidence: null,
        temporal_precision: null,
        temporal_timezone: null
      })
      expect(db.prepare("SELECT id FROM agent_memory WHERE id = 'invalid'").get()).toBeUndefined()
      expect(() =>
        db.prepare('UPDATE agent_memory SET temporal_confidence = 2 WHERE id = ?').run('legacy')
      ).toThrow(/CHECK constraint failed|invalid agent_memory temporal metadata/)
      expect(() =>
        db
          .prepare(
            `UPDATE agent_memory
             SET temporal_kind = 'state',
                 temporal_confidence = NULL,
                 temporal_precision = NULL,
                 temporal_timezone = NULL
             WHERE id = ?`
          )
          .run('legacy')
      ).toThrow(/invalid agent_memory temporal metadata/)
      expect(() =>
        db
          .prepare(
            `UPDATE agent_memory
             SET temporal_kind = 'state',
                 temporal_confidence = 0.9,
                 temporal_precision = 'exact',
                 temporal_timezone = 'UTC',
                 valid_from = 20,
                 valid_until = 10
             WHERE id = ?`
          )
          .run('legacy')
      ).toThrow(/invalid agent_memory temporal metadata/)
    } finally {
      db.close()
    }
  })

  it('migrates legacy rows to agent scope and enforces persisted scope pairs', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      db.exec(`
        CREATE TABLE agent_memory (
          id TEXT PRIMARY KEY,
          agent_id TEXT NOT NULL,
          user_scope TEXT,
          kind TEXT NOT NULL,
          content TEXT NOT NULL,
          importance REAL NOT NULL DEFAULT 0.5,
          access_count INTEGER NOT NULL DEFAULT 0,
          lifecycle_state TEXT NOT NULL DEFAULT 'active',
          superseded_by TEXT,
          created_at INTEGER NOT NULL
        );
        INSERT INTO agent_memory (
          id, agent_id, user_scope, kind, content, importance,
          lifecycle_state, superseded_by, created_at
        )
        VALUES (
          'legacy', 'a', 'legacy-user', 'semantic', 'legacy memory', 0.5,
          'active', NULL, 1
        );
      `)
      const table = new AgentMemoryTableCtor(db)
      const migration = table.getMigrationSQL(51)
      if (!migration) throw new Error('expected scope migration')

      db.exec(migration)
      table.finalizeMigration(51)

      expect(
        db
          .prepare('SELECT user_scope, scope_type, scope_id FROM agent_memory WHERE id = ?')
          .get('legacy')
      ).toEqual({
        user_scope: 'legacy-user',
        scope_type: 'agent',
        scope_id: null
      })
      expect(() =>
        db
          .prepare(
            "UPDATE agent_memory SET scope_type = 'agent', scope_id = 'invalid' WHERE id = ?"
          )
          .run('legacy')
      ).toThrow(/invalid agent_memory scope/)
      expect(() =>
        db
          .prepare("UPDATE agent_memory SET scope_type = 'session', scope_id = NULL WHERE id = ?")
          .run('legacy')
      ).toThrow(/invalid agent_memory scope/)
      expect(() =>
        db
          .prepare(
            "UPDATE agent_memory SET user_scope = NULL, scope_type = 'session', scope_id = 'session-1' WHERE id = ?"
          )
          .run('legacy')
      ).not.toThrow()
      expect(() =>
        db
          .prepare(
            "UPDATE agent_memory SET scope_type = 'user', scope_id = 'user-1', user_scope = 'other-user' WHERE id = ?"
          )
          .run('legacy')
      ).toThrow(/invalid agent_memory scope/)
      expect(() =>
        db
          .prepare(
            "UPDATE agent_memory SET scope_type = 'user', scope_id = 'user-1', user_scope = 'user-1' WHERE id = ?"
          )
          .run('legacy')
      ).not.toThrow()
      expect(
        db
          .prepare(
            "SELECT 1 AS present FROM sqlite_master WHERE type = 'index' AND name = 'idx_agent_memory_recall_scope_v6'"
          )
          .get()
      ).toEqual({ present: 1 })
    } finally {
      db.close()
    }
  })

  it('preserves pending-clear tombstones and counts when scope repair deletes corrupt claims', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = createV51MigratedShapeTable(db)
      const scope = { type: 'project' as const, id: 'project-1' }
      const content = 'Use Redis for the project cache.'
      const provenanceKey = buildScopedMemoryProvenanceKey('a', 'semantic', content, scope)
      table.insert({ id: 'lost', agentId: 'a', kind: 'semantic', content, scope, provenanceKey })
      table.insert({
        id: 'lost-without-provenance',
        agentId: 'a',
        kind: 'semantic',
        content,
        scope
      })
      table.insert({
        id: 'other-clearing-agent',
        agentId: 'b',
        kind: 'semantic',
        content,
        scope,
        provenanceKey
      })
      table.insert({
        id: 'other-agent',
        agentId: 'c',
        kind: 'semantic',
        content,
        scope,
        provenanceKey
      })
      table.insert({ id: 'valid', agentId: 'a', kind: 'semantic', content: 'Another valid fact.' })
      db.exec(`
        DROP TRIGGER agent_memory_scope_bi_v1;
        DROP TRIGGER agent_memory_scope_bu_v1;
        UPDATE agent_memory SET scope_id = NULL;
      `)
      table.beginMemoryClear('a', 5_000)
      table.beginMemoryClear('b', 5_500)

      const reopened = new AgentMemoryTableCtor(db)
      reopened.assertCurrentSchema()
      // A second startup must not count the repaired rows again.
      new AgentMemoryTableCtor(db).assertCurrentSchema()
      expect(reopened.listPendingMemoryClearJobs()).toEqual([
        expect.objectContaining({ agentId: 'a', removed: 2, phase: 'claims' }),
        expect.objectContaining({ agentId: 'b', removed: 1, phase: 'claims' })
      ])
      expect(completeAgentMemoryClear(reopened, 'a', 6_000)).toBe(3)
      expect(completeAgentMemoryClear(reopened, 'b', 6_000)).toBe(1)

      expect(
        reopened.insertClaimUnlessTombstoned({
          id: 'replayed',
          agentId: 'a',
          kind: 'semantic',
          content,
          scope,
          provenanceKey
        })
      ).toBeNull()
      // Scope loss cannot justify an agent-wide content tombstone, or affect another agent.
      expect(
        reopened.insertClaimUnlessTombstoned({
          id: 'agent-scope',
          agentId: 'a',
          kind: 'semantic',
          content
        })
      ).not.toBeNull()
      expect(
        reopened.insertClaimUnlessTombstoned({
          id: 'other-project',
          agentId: 'a',
          kind: 'semantic',
          content,
          scope: { type: 'project', id: 'project-2' }
        })
      ).not.toBeNull()
      expect(
        reopened.insertClaimUnlessTombstoned({
          id: 'other-replayed',
          agentId: 'c',
          kind: 'semantic',
          content,
          scope,
          provenanceKey
        })
      ).not.toBeNull()
      expect(
        db
          .prepare(
            `SELECT agent_id, identity_kind, created_at, reason FROM agent_memory_tombstone
             WHERE identity_kind = 'provenance' ORDER BY agent_id`
          )
          .all()
      ).toEqual([
        { agent_id: 'a', identity_kind: 'provenance', created_at: 5_000, reason: 'agent_clear' },
        { agent_id: 'b', identity_kind: 'provenance', created_at: 5_500, reason: 'agent_clear' }
      ])
    } finally {
      db.close()
    }
  })

  it('applies the exact-forgetting tombstone migration to an existing memory schema', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      db.exec(`
        CREATE TABLE agent_memory (
          id TEXT PRIMARY KEY,
          agent_id TEXT NOT NULL,
          kind TEXT NOT NULL,
          content TEXT NOT NULL,
          created_at INTEGER NOT NULL
        );
      `)
      const table = new AgentMemoryTableCtor(db)
      const migration = table.getMigrationSQL(47)
      if (!migration) throw new Error('expected tombstone migration')

      db.exec(migration)

      const sql = (
        db
          .prepare(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'agent_memory_tombstone'"
          )
          .get() as { sql: string }
      ).sql
      expect(sql).toContain("identity_kind IN ('provenance', 'content')")
      expect(sql).toContain("length(identity_hash) = 64 AND identity_hash NOT GLOB '*[^0-9a-f]*'")
      expect(sql).toContain("reason IN ('selective_delete', 'agent_clear')")
      expect(sql).toContain('PRIMARY KEY (agent_id, identity_kind, identity_hash)')
      expect(sql).toMatch(/WITHOUT ROWID$/u)
    } finally {
      db.close()
    }
  })

  it.each([
    {
      name: 'keeps the FTS index when a query fails on I/O pressure',
      error: Object.assign(new Error('disk I/O error'), { code: 'SQLITE_IOERR' }),
      rebuilds: false
    },
    {
      name: 'rebuilds the FTS index when a query reports corruption',
      error: Object.assign(new Error('database disk image is malformed'), {
        code: 'SQLITE_CORRUPT_VTAB'
      }),
      rebuilds: true
    }
  ])('$name', ({ error, rebuilds }) => {
    vi.useFakeTimers()
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({ id: 'm1', agentId: 'a', kind: 'semantic', content: 'redis fallback' })
      if (!ftsActive(db)) return
      const readMeta = () =>
        db
          .prepare(
            `SELECT mutation_generation, indexed_generation
             FROM agent_memory_fts_meta WHERE key = 'agent_memory_fts'`
          )
          .get() as { mutation_generation: number; indexed_generation: number }
      const originalPrepare = db.prepare.bind(db)
      const prepareSpy = vi.spyOn(db, 'prepare').mockImplementation((sql: string) => {
        if (sql.includes('fts_hits')) throw error
        return originalPrepare(sql)
      })

      const degraded = table.searchWithStrategy('a', 'redis', 20)
      expect(degraded.strategy).toBe('like-fallback')
      expect(degraded.rows.map((row) => row.id)).toEqual(['m1'])
      const dirtyMeta = readMeta()
      expect(dirtyMeta.mutation_generation > dirtyMeta.indexed_generation).toBe(rebuilds)

      prepareSpy.mockRestore()
      const execSpy = vi.spyOn(db, 'exec')
      vi.advanceTimersByTime(30_001)
      const recovered = table.searchWithStrategy('a', 'redis', 20)
      expect(recovered.strategy).toBe('fts-only')
      expect(recovered.rows.map((row) => row.id)).toEqual(['m1'])
      const dropped = execSpy.mock.calls.some(([sql]) =>
        String(sql).includes('DROP TABLE IF EXISTS agent_memory_fts;')
      )
      expect(dropped).toBe(rebuilds)
      const recoveredMeta = readMeta()
      expect(recoveredMeta.mutation_generation).toBe(recoveredMeta.indexed_generation)
    } finally {
      vi.useRealTimers()
      db.close()
    }
  })

  it('keeps the FTS mirror when recovery itself fails on I/O pressure', () => {
    vi.useFakeTimers()
    vi.stubEnv('DEEPCHAT_REQUIRE_NATIVE_SQLITE', '0')
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({ id: 'm1', agentId: 'a', kind: 'semantic', content: 'redis fallback' })
      if (!ftsActive(db)) return
      const ioError = Object.assign(new Error('disk I/O error'), { code: 'SQLITE_IOERR' })
      const originalPrepare = db.prepare.bind(db)
      let failing: 'query' | 'recovery' | 'none' = 'query'
      vi.spyOn(db, 'prepare').mockImplementation((sql: string) => {
        if (failing === 'query' && sql.includes('fts_hits')) throw ioError
        if (failing === 'recovery' && sql.includes('INSERT INTO agent_memory_fts_meta')) {
          throw ioError
        }
        return originalPrepare(sql)
      })
      const execSpy = vi.spyOn(db, 'exec')

      expect(table.searchWithStrategy('a', 'redis', 20).strategy).toBe('like-fallback')

      failing = 'recovery'
      vi.advanceTimersByTime(30_001)
      expect(table.searchWithStrategy('a', 'redis', 20).strategy).toBe('like-fallback')
      expect(ftsActive(db)).toBe(true)

      failing = 'none'
      vi.advanceTimersByTime(30_001)
      expect(table.searchWithStrategy('a', 'redis', 20)).toMatchObject({ strategy: 'fts-only' })
      const executed = execSpy.mock.calls.map(([sql]) => String(sql))
      expect(executed.some((sql) => sql.includes('DROP TABLE IF EXISTS agent_memory_fts;'))).toBe(
        false
      )
      expect(executed.some((sql) => sql.includes('INSERT INTO agent_memory_fts(rowid'))).toBe(false)
    } finally {
      vi.unstubAllEnvs()
      vi.useRealTimers()
      db.close()
    }
  })

  it('requeueForEmbedding supports a bounded id cursor for fair error retry', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      for (const id of ['err-01', 'err-02', 'err-03']) {
        table.insert({ id, agentId: 'a', kind: 'semantic', content: id, status: 'error' })
      }

      expect(table.listEmbeddingStateIds('a', ['error'], 2, 'err-01')).toEqual(['err-02', 'err-03'])
      expect(table.requeueForEmbedding('a', ['error'], 1, 'err-01')).toBe(1)

      expect(table.getById('err-01')?.status).toBe('error')
      expect(table.getById('err-02')?.status).toBe('pending_embedding')
      expect(table.getById('err-03')?.status).toBe('error')
    } finally {
      db.close()
    }
  })

  it('lists prunable vector refs and clears embedding refs without changing lifecycle state', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      table.insert({
        id: 'active',
        agentId: 'a',
        kind: 'semantic',
        content: 'active',
        createdAt: 1
      })
      setTestMemoryStatus(db, table, 'active', 'embedded', {
        embeddingId: 'active',
        embeddingDim: 3,
        embeddingModel: 'p:m'
      })
      table.insert({
        id: 'persona',
        agentId: 'a',
        kind: 'persona',
        content: 'self',
        status: 'fts_only',
        createdAt: 2
      })
      setTestMemoryStatus(db, table, 'persona', 'fts_only', {
        embeddingId: 'persona',
        embeddingDim: 3,
        embeddingModel: 'p:m'
      })
      table.insert({
        id: 'work',
        agentId: 'a',
        kind: 'working',
        content: 'working',
        status: 'fts_only',
        createdAt: 3
      })
      setTestMemoryStatus(db, table, 'work', 'fts_only', {
        embeddingId: 'work',
        embeddingDim: 3,
        embeddingModel: 'p:m'
      })
      table.insert({
        id: 'archived',
        agentId: 'a',
        kind: 'semantic',
        content: 'archived',
        createdAt: 4
      })
      setTestMemoryStatus(db, table, 'archived', 'embedded', {
        embeddingId: 'archived',
        embeddingDim: 3,
        embeddingModel: 'p:m'
      })
      archiveTestMemory(table, 'archived')
      table.insert({
        id: 'superseded',
        agentId: 'a',
        kind: 'semantic',
        content: 'superseded',
        createdAt: 5
      })
      setTestMemoryStatus(db, table, 'superseded', 'embedded', {
        embeddingId: 'superseded',
        embeddingDim: 3,
        embeddingModel: 'p:m'
      })
      seedTestSupersession(db, 'superseded', 'active')

      expect(table.listPrunableVectorRefs('a', { limit: 10 })).toEqual([
        { id: 'persona', embeddingDim: 3, embeddingModel: 'p:m' },
        { id: 'work', embeddingDim: 3, embeddingModel: 'p:m' },
        { id: 'archived', embeddingDim: 3, embeddingModel: 'p:m' },
        { id: 'superseded', embeddingDim: 3, embeddingModel: 'p:m' }
      ])
      expect(
        table.filterPrunableVectorRefs('a', ['active', 'archived', 'superseded'], 3, 'p:m')
      ).toEqual(['archived', 'superseded'])
      expect(table.filterPrunableVectorRefs('a', ['missing-row'], 3, 'p:m')).toEqual([
        'missing-row'
      ])
      expect(
        table.clearPrunableEmbeddingRefs('a', ['active', 'archived', 'superseded'], 3, 'p:m')
      ).toBe(2)
      expect(table.getById('archived')).toMatchObject({
        status: 'archived',
        embedding_id: null,
        embedding_dim: null,
        embedding_model: null
      })
      expect(table.getById('superseded')).toMatchObject({
        superseded_by: 'active',
        status: 'embedded',
        embedding_id: null,
        embedding_dim: null,
        embedding_model: null
      })
      expect(table.getById('active')?.embedding_id).toBe('active')
    } finally {
      db.close()
    }
  })

  it('v32 migration backfills source_entry_ids and embedding_model on a legacy table', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      // Reproduce a database created before either column existed.
      dropV42CanonicalArtifacts(db)
      db.exec('ALTER TABLE agent_memory DROP COLUMN source_entry_ids')
      db.exec('ALTER TABLE agent_memory DROP COLUMN embedding_model')

      const sql = table.getMigrationSQL(32)
      expect(sql).toBeTruthy()
      expect(sql).toContain('source_entry_ids')
      expect(sql).toContain('embedding_model')
      db.exec(sql as string)

      table.insert({
        id: 'm',
        agentId: 'a',
        kind: 'semantic',
        content: 'redis note',
        sourceSession: 's1',
        sourceEntryIds: [1, 2]
      })
      expect(table.getById('m')?.source_entry_ids).toBe('[1,2]')
    } finally {
      db.close()
    }
  })

  it('v33 migration adds the consolidation columns to a legacy table (T-M)', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      // Reproduce a database created before the consolidation columns existed.
      dropV42CanonicalArtifacts(db)
      db.exec('DROP INDEX IF EXISTS idx_agent_memory_conflict_fairness')
      db.exec('DROP INDEX IF EXISTS idx_agent_memory_archive_eligible')
      db.exec('DROP INDEX IF EXISTS idx_agent_memory_conflict_fairness_v2')
      db.exec('DROP INDEX IF EXISTS idx_agent_memory_archive_eligible_v2')
      db.exec('DROP INDEX IF EXISTS idx_agent_memory_conflict_state_anomaly_v2')
      db.exec('DROP INDEX IF EXISTS idx_agent_memory_lifecycle_maintenance')
      db.exec('ALTER TABLE agent_memory DROP COLUMN confidence')
      db.exec('ALTER TABLE agent_memory DROP COLUMN last_consolidated_at')
      db.exec('ALTER TABLE agent_memory DROP COLUMN conflict_state')
      // Seed the legacy row with raw SQL: table.insert() names every current column, including the
      // ones this migration is about to add, so it cannot run against the pre-migration schema.
      db.prepare(
        'INSERT INTO agent_memory (id, agent_id, kind, content, created_at) VALUES (?, ?, ?, ?, ?)'
      ).run('legacy', 'a', 'semantic', 'old fact', 1000)

      const sql = table.getMigrationSQL(33)
      expect(sql).toBeTruthy()
      db.exec(sql as string)

      const columns = (
        db.prepare('PRAGMA table_info(agent_memory)').all() as Array<{ name: string }>
      ).map((column) => column.name)
      expect(columns).toContain('confidence')
      expect(columns).toContain('last_consolidated_at')
      expect(columns).toContain('conflict_state')
      table.assertCurrentSchema()
      expect(
        db
          .prepare(
            "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_agent_memory_archive_eligible_v2'"
          )
          .get()
      ).toBeUndefined()
      // Legacy row survives the migration with neutral defaults.
      expect(table.getById('legacy')?.confidence).toBe(null)
    } finally {
      db.close()
    }
  })

  it('v34 migration adds persona_state to a legacy table and reads legacy personas as active', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      // Reproduce a database created before the persona lifecycle column existed.
      db.exec('ALTER TABLE agent_memory DROP COLUMN persona_state')
      // Seed the legacy row with raw SQL: table.insert() names persona_state, which does not exist
      // yet on the pre-migration schema, so the ORM insert path cannot run here.
      db.prepare(
        'INSERT INTO agent_memory (id, agent_id, kind, content, created_at) VALUES (?, ?, ?, ?, ?)'
      ).run('legacy-persona', 'a', 'persona', 'legacy self-model', 1000)

      const sql = table.getMigrationSQL(34)
      expect(sql).toBeTruthy()
      db.exec(sql as string)

      const columns = (
        db.prepare('PRAGMA table_info(agent_memory)').all() as Array<{ name: string }>
      ).map((column) => column.name)
      expect(columns).toContain('persona_state')
      // A pre-lifecycle persona (NULL state, not superseded) keeps reading as the active self-model.
      expect(table.getById('legacy-persona')?.persona_state).toBe(null)
      expect(table.getActivePersona('a')?.id).toBe('legacy-persona')
    } finally {
      db.close()
    }
  })

  it('v37 migration adds nullable category to a legacy table', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      db.exec('ALTER TABLE agent_memory DROP COLUMN category')
      db.prepare(
        'INSERT INTO agent_memory (id, agent_id, kind, content, created_at) VALUES (?, ?, ?, ?, ?)'
      ).run('legacy-category', 'a', 'semantic', 'legacy fact', 1000)

      const sql = table.getMigrationSQL(37)
      expect(sql).toBeTruthy()
      db.exec(sql as string)

      const columns = (
        db.prepare('PRAGMA table_info(agent_memory)').all() as Array<{ name: string }>
      ).map((column) => column.name)
      expect(columns).toContain('category')
      expect(table.getById('legacy-category')?.category).toBe(null)

      table.insert({
        id: 'categorized',
        agentId: 'a',
        kind: 'semantic',
        category: 'project_fact',
        content: 'categorized fact'
      })
      expect(table.getById('categorized')?.category).toBe('project_fact')
    } finally {
      db.close()
    }
  })

  it('v41 migration adds decision revision with a stable legacy default', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryTableCtor(db)
      table.createTable()
      dropV48DerivedArtifacts(db)
      db.exec('ALTER TABLE agent_memory DROP COLUMN decision_revision')
      db.prepare(
        'INSERT INTO agent_memory (id, agent_id, kind, content, created_at) VALUES (?, ?, ?, ?, ?)'
      ).run('legacy-revision', 'a', 'semantic', 'legacy fact', 1000)

      db.exec(table.getMigrationSQL(41) ?? '')

      expect(table.getById('legacy-revision')?.decision_revision).toBe(1)
      expect(() => db.exec(table.getMigrationSQL(41) ?? '')).toThrow(/duplicate column name/i)
    } finally {
      db.close()
    }
  })

  it('agent memory audit hasForgetEvent honors restore ordering', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryAuditTableCtor(db)
      table.createTable()
      table.insert({
        id: 'forget-1',
        agentId: 'a',
        eventType: 'memory/forget',
        actorType: 'runtime',
        status: 'completed',
        inputRefs: { memoryId: 'm1' },
        outputRefs: { memoryId: 'm1' },
        createdAt: 100
      })
      expect(table.hasForgetEvent('a', 'm1')).toBe(true)

      table.insert({
        id: 'restore-1',
        agentId: 'a',
        eventType: 'memory/restore',
        actorType: 'user',
        status: 'completed',
        inputRefs: { memoryId: 'm1' },
        outputRefs: { memoryId: 'm1' },
        createdAt: 200
      })
      expect(table.hasForgetEvent('a', 'm1')).toBe(false)

      table.insert({
        id: 'archive-1',
        agentId: 'a',
        eventType: 'memory/archive',
        actorType: 'user',
        status: 'completed',
        inputRefs: { memoryId: 'm1' },
        outputRefs: { memoryId: 'm1' },
        createdAt: 300
      })
      expect(table.hasForgetEvent('a', 'm1')).toBe(true)

      table.insert({
        id: 'restore-failed',
        agentId: 'a',
        eventType: 'memory/restore',
        actorType: 'user',
        status: 'failed',
        inputRefs: { memoryId: 'm1' },
        outputRefs: { memoryId: 'm1' },
        createdAt: 400
      })
      expect(table.hasForgetEvent('a', 'm1')).toBe(true)
      expect(table.hasForgetEvent('a', 'other')).toBe(false)
    } finally {
      db.close()
    }
  })

  it('agent memory audit migration tolerates malformed refs while backfilling memory_ref_id', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryAuditTableCtor(db)
      db.exec(`
        CREATE TABLE agent_memory_audit (
          id TEXT PRIMARY KEY,
          agent_id TEXT NOT NULL,
          event_type TEXT NOT NULL,
          actor_type TEXT NOT NULL,
          session_id TEXT,
          input_refs_json TEXT NOT NULL DEFAULT '{}',
          output_refs_json TEXT NOT NULL DEFAULT '{}',
          model_provider_id TEXT,
          model_id TEXT,
          status TEXT NOT NULL,
          reason TEXT,
          created_at INTEGER NOT NULL
        );
      `)
      const insert = db.prepare(
        `INSERT INTO agent_memory_audit (
           id,
           agent_id,
           event_type,
           actor_type,
           input_refs_json,
           output_refs_json,
           status,
           created_at
         )
         VALUES (?, 'a', 'memory/forget', 'runtime', ?, ?, 'completed', ?)`
      )
      insert.run('valid-input', '{"memoryId":"m-input"}', 'not-json', 100)
      insert.run('malformed-only', 'not-json', 'also-not-json', 200)

      expect(() => db.exec(table.getMigrationSQL(38) ?? '')).not.toThrow()
      expect(
        db.prepare('SELECT memory_ref_id FROM agent_memory_audit WHERE id = ?').get('valid-input')
      ).toEqual({ memory_ref_id: 'm-input' })
      expect(
        db
          .prepare('SELECT memory_ref_id FROM agent_memory_audit WHERE id = ?')
          .get('malformed-only')
      ).toEqual({ memory_ref_id: null })
    } finally {
      db.close()
    }
  })

  it('agent memory audit computes bounded health status counts and recent failures', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryAuditTableCtor(db)
      table.createTable()
      table.insert({
        id: 'old',
        agentId: 'a',
        eventType: 'memory/old',
        actorType: 'scheduler',
        status: 'failed',
        reason: 'old failure',
        createdAt: 100
      })
      table.insert({
        id: 'completed',
        agentId: 'a',
        eventType: 'memory/reflect',
        actorType: 'scheduler',
        status: 'completed',
        createdAt: 200
      })
      table.insert({
        id: 'skipped',
        agentId: 'a',
        eventType: 'memory/archive',
        actorType: 'scheduler',
        status: 'skipped',
        reason: 'cooldown',
        createdAt: 300
      })
      table.insert({
        id: 'failed',
        agentId: 'a',
        eventType: 'memory/maintenance_llm',
        actorType: 'scheduler',
        status: 'failed',
        reason: 'model unavailable',
        createdAt: 400
      })

      const stats = table.getHealthAuditStats('a', 3, 1)
      expect(stats).toEqual({
        completed: 1,
        skipped: 1,
        failed: 1,
        recentFailures: [
          {
            eventType: 'memory/maintenance_llm',
            status: 'failed',
            reason: 'model unavailable',
            createdAt: 400
          }
        ]
      })
      expect(table.getHealthAuditStats('missing', 200, 5)).toEqual({
        completed: 0,
        skipped: 0,
        failed: 0,
        recentFailures: []
      })
    } finally {
      db.close()
    }
  })

  it('agent memory audit list filters remain compatible with limit calls', () => {
    const db = new DatabaseCtor(':memory:')
    try {
      const table = new AgentMemoryAuditTableCtor(db)
      table.createTable()
      table.insert({
        id: 'a1',
        agentId: 'a',
        eventType: 'memory/reflect',
        actorType: 'scheduler',
        status: 'completed',
        sessionId: 's1',
        createdAt: 100
      })
      table.insert({
        id: 'a2',
        agentId: 'a',
        eventType: 'persona/evolve',
        actorType: 'runtime',
        status: 'failed',
        sessionId: 's2',
        createdAt: 200
      })
      table.insert({
        id: 'b1',
        agentId: 'b',
        eventType: 'memory/reflect',
        actorType: 'scheduler',
        status: 'completed',
        sessionId: 's1',
        createdAt: 300
      })

      expect(table.listByAgent('a', 1).map((row) => row.id)).toEqual(['a2'])
      expect(
        table
          .listByAgent('a', {
            eventType: 'memory/reflect',
            actorType: 'scheduler',
            sessionId: 's1',
            status: 'completed',
            startCreatedAt: 50,
            endCreatedAt: 150
          })
          .map((row) => row.id)
      ).toEqual(['a1'])
    } finally {
      db.close()
    }
  })
})
