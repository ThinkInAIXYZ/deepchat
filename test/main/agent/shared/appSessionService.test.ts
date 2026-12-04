import { beforeEach, describe, expect, it, vi } from 'vitest'
import { AppSessionService } from '@/agent/shared/appSessionService'

vi.mock('nanoid', () => ({ nanoid: vi.fn(() => 'mock-id-123') }))

function createMockSqlitePresenter() {
  return {
    newSessionsTable: {
      create: vi.fn(),
      get: vi.fn(),
      list: vi.fn().mockReturnValue([]),
      getDisabledAgentTools: vi.fn().mockReturnValue([]),
      updateDisabledAgentTools: vi.fn(),
      getOrchestrationPolicy: vi.fn().mockReturnValue('explicit'),
      updateOrchestrationPolicy: vi.fn(),
      update: vi.fn(),
      delete: vi.fn()
    },
    newEnvironmentsTable: {
      listPathsForSession: vi.fn().mockReturnValue([]),
      syncPath: vi.fn(),
      syncForSession: vi.fn()
    },
    deepchatSearchDocumentsTable: {
      upsert: vi.fn(),
      refreshSessionTitle: vi.fn(),
      deleteBySession: vi.fn()
    },
    deepchatSessionMetadataTable: {
      upsert: vi.fn(),
      get: vi.fn().mockReturnValue(null),
      delete: vi.fn()
    }
  } as any
}

describe('AppSessionService', () => {
  let sqlitePresenter: ReturnType<typeof createMockSqlitePresenter>
  let notifyEnvironmentProjectionChanged: ReturnType<typeof vi.fn>
  let manager: AppSessionService

  beforeEach(() => {
    sqlitePresenter = createMockSqlitePresenter()
    notifyEnvironmentProjectionChanged = vi.fn()
    manager = new AppSessionService(
      sqlitePresenter,
      sqlitePresenter,
      notifyEnvironmentProjectionChanged
    )
  })

  describe('create', () => {
    it('creates a session, syncs environments, and returns the generated id', () => {
      const id = manager.create('deepchat', 'Hello world', '/tmp/workspace')

      expect(id).toBe('mock-id-123')
      expect(sqlitePresenter.newSessionsTable.create).toHaveBeenCalledWith(
        'mock-id-123',
        'deepchat',
        'Hello world',
        '/tmp/workspace',
        {
          isDraft: undefined,
          disabledAgentTools: undefined,
          orchestrationPolicy: undefined,
          sessionKind: undefined,
          parentSessionId: undefined,
          subagentMetaJson: null
        }
      )
      expect(sqlitePresenter.deepchatSearchDocumentsTable.upsert).toHaveBeenCalledWith({
        documentKey: 'session:mock-id-123',
        sessionId: 'mock-id-123',
        documentKind: 'session',
        title: 'Hello world',
        content: '',
        updatedAt: expect.any(Number)
      })
      expect(sqlitePresenter.newEnvironmentsTable.syncPath).toHaveBeenCalledWith('/tmp/workspace')
      expect(notifyEnvironmentProjectionChanged).toHaveBeenCalledTimes(1)
    })
  })

  describe('get', () => {
    it('maps proactive policy from durable session state', () => {
      sqlitePresenter.newSessionsTable.get.mockReturnValue({
        id: 's1',
        agent_id: 'deepchat',
        title: 'Workflow',
        project_dir: '/tmp/proj',
        is_pinned: 0,
        is_draft: 0,
        session_kind: 'regular',
        parent_session_id: null,
        subagent_meta_json: null,
        orchestration_policy: 'proactive',
        created_at: 1000,
        updated_at: 2000,
        revision: 3
      })

      expect(manager.get('s1')).toMatchObject({
        id: 's1',
        orchestrationPolicy: 'proactive'
      })
    })
  })

  describe('list', () => {
    it('returns mapped records', () => {
      sqlitePresenter.newSessionsTable.list.mockReturnValue([
        {
          id: 's1',
          agent_id: 'deepchat',
          title: 'Chat 1',
          project_dir: null,
          is_pinned: 0,
          is_draft: 1,
          created_at: 1000,
          updated_at: 2000
        }
      ])

      const records = manager.list()

      expect(records).toHaveLength(1)
      expect(records[0].isPinned).toBe(false)
      expect(records[0].isDraft).toBe(true)
      expect(records[0].projectDir).toBeNull()
    })
  })

  describe('update', () => {
    it('syncs both old and new environment paths when projectDir changes', () => {
      sqlitePresenter.newSessionsTable.get.mockReturnValue({
        project_dir: '/old/dir'
      })
      sqlitePresenter.newEnvironmentsTable.listPathsForSession
        .mockReturnValueOnce(['/old/dir'])
        .mockReturnValueOnce(['/new/dir'])

      manager.update('s1', { projectDir: '/new/dir' })

      expect(sqlitePresenter.newSessionsTable.update).toHaveBeenCalledWith('s1', {
        project_dir: '/new/dir'
      })
      expect(sqlitePresenter.newEnvironmentsTable.syncPath).toHaveBeenNthCalledWith(1, '/old/dir')
      expect(sqlitePresenter.newEnvironmentsTable.syncPath).toHaveBeenNthCalledWith(2, '/new/dir')
    })
  })

  describe('delete', () => {
    it('deletes the session and syncs the removed path', () => {
      sqlitePresenter.newEnvironmentsTable.listPathsForSession.mockReturnValue(['/tmp/to-delete'])

      manager.delete('s1')

      expect(sqlitePresenter.deepchatSearchDocumentsTable.deleteBySession).toHaveBeenCalledWith(
        's1'
      )
      expect(sqlitePresenter.deepchatSessionMetadataTable.delete).toHaveBeenCalledWith('s1')
      expect(sqlitePresenter.newSessionsTable.delete).toHaveBeenCalledWith('s1')
      expect(sqlitePresenter.newEnvironmentsTable.syncPath).toHaveBeenCalledWith('/tmp/to-delete')
    })
  })

  describe('disabled tools', () => {
    it('syncs the related environment after updating disabled tools', () => {
      manager.updateDisabledAgentTools('s1', ['exec'])

      expect(sqlitePresenter.newSessionsTable.updateDisabledAgentTools).toHaveBeenCalledWith('s1', [
        'exec'
      ])
      expect(sqlitePresenter.newEnvironmentsTable.syncForSession).toHaveBeenCalledWith('s1')
    })
  })
})
