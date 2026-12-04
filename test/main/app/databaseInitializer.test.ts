import { beforeEach, describe, expect, it, vi } from 'vitest'

const startupSchemaCatalog = [
  {
    name: 'new_sessions'
  },
  {
    name: 'deepchat_sessions'
  }
]

const healthyDiagnosis = {
  checkedAt: 1,
  isHealthy: true,
  issues: [],
  repairableIssues: [],
  manualIssues: []
}

const missingDraftIssue = {
  kind: 'missing_column',
  table: 'new_sessions',
  name: 'is_draft',
  repairable: true,
  message: 'Missing column "new_sessions.is_draft".',
  expectedType: 'INTEGER',
  actualType: null
}

async function createInitializerWithMocks(input: {
  MainDatabase: ReturnType<typeof vi.fn>
  repairSQLiteDatabaseFile?: ReturnType<typeof vi.fn>
  isDestructiveDatabaseError?: ReturnType<typeof vi.fn>
  classifySchemaError?: ReturnType<typeof vi.fn>
  getStartupSchemaCatalog?: ReturnType<typeof vi.fn>
  observe?: ReturnType<typeof vi.fn>
  now?: () => number
}) {
  const repairSQLiteDatabaseFile = input.repairSQLiteDatabaseFile ?? vi.fn()
  const isDestructiveDatabaseError =
    input.isDestructiveDatabaseError ?? vi.fn().mockReturnValue(false)
  const classifySchemaError = input.classifySchemaError ?? vi.fn().mockReturnValue(null)
  const getStartupSchemaCatalog =
    input.getStartupSchemaCatalog ?? vi.fn().mockReturnValue(startupSchemaCatalog)
  const observe = input.observe ?? vi.fn()

  vi.doMock('electron', () => ({
    app: {
      getPath: vi.fn().mockReturnValue('C:/Users/test/AppData/Roaming/DeepChat')
    }
  }))
  vi.doMock('@/data/mainDatabase', () => ({
    MainDatabase: input.MainDatabase,
    repairSQLiteDatabaseFile,
    isDestructiveDatabaseError
  }))
  vi.doMock('@/data/schemaCatalog', () => ({
    getStartupSchemaCatalog
  }))
  vi.doMock('@/data/schemaErrorClassifier', () => ({
    classifySchemaError
  }))

  const { DatabaseInitializer } = await import('../../../src/main/app/databaseInitializer')

  return {
    initializer: new DatabaseInitializer({
      dbPath: 'C:/tmp/deepchat-agent.db',
      observe,
      now: input.now ?? (() => 100)
    }),
    repairSQLiteDatabaseFile,
    isDestructiveDatabaseError,
    classifySchemaError,
    getStartupSchemaCatalog,
    observe
  }
}

describe('DatabaseInitializer', () => {
  beforeEach(() => {
    vi.resetModules()
  })

  it('classifies schema failures without persisting schema object names', async () => {
    const MainDatabase = vi.fn().mockImplementation(function () {
      throw new Error('no such column: private_column_name')
    })
    const classifySchemaError = vi.fn().mockReturnValue({
      reason: 'missing-column',
      dedupeKey: 'missing-column:private_column_name'
    })

    const { initializer, observe } = await createInitializerWithMocks({
      MainDatabase,
      classifySchemaError
    })

    await expect(initializer.initialize()).rejects.toThrow('no such column')
    expect(observe).toHaveBeenCalledWith(
      expect.objectContaining({
        outcome: 'failed',
        error: { category: 'schema', reason: 'missing-column' }
      })
    )
    expect(JSON.stringify(observe.mock.calls)).not.toContain('private_column_name')
  })

  it('reports only the terminal attempt schema diagnosis after a repair retry', async () => {
    const driftedPresenter = {
      runTransaction: vi.fn().mockResolvedValue(undefined),
      diagnoseSchema: vi.fn().mockResolvedValue({
        checkedAt: 1,
        isHealthy: false,
        issues: [missingDraftIssue],
        repairableIssues: [missingDraftIssue],
        manualIssues: []
      }),
      close: vi.fn()
    }
    const MainDatabase = vi
      .fn()
      .mockImplementationOnce(function () {
        return driftedPresenter
      })
      .mockImplementationOnce(function () {
        throw new Error('database is locked')
      })
    const { initializer, observe } = await createInitializerWithMocks({ MainDatabase })

    await expect(initializer.initialize()).rejects.toThrow('database is locked')
    expect(observe).toHaveBeenCalledWith({
      outcome: 'failed',
      durationMs: 0,
      repairAttempted: true,
      schemaDiagnosis: 'not_completed',
      repairableIssueCount: 0,
      manualIssueCount: 0,
      error: { category: 'persistence' }
    })
  })

  it('keeps database initialization running when the diagnostic clock throws', async () => {
    const presenterInstance = {
      runTransaction: vi.fn().mockResolvedValue(undefined),
      diagnoseSchema: vi.fn().mockResolvedValue(healthyDiagnosis),
      close: vi.fn()
    }
    const MainDatabase = vi.fn().mockImplementation(function () {
      return presenterInstance
    })
    const now = vi.fn(() => {
      throw new Error('clock unavailable')
    })
    const { initializer, observe } = await createInitializerWithMocks({ MainDatabase, now })

    await expect(initializer.initialize()).resolves.toBe(presenterInstance)

    expect(observe).toHaveBeenCalledOnce()
    expect(observe.mock.calls[0][0]).not.toHaveProperty('durationMs')
  })
})
