import { beforeEach, describe, expect, it, vi } from 'vitest'

const { getPathMock, openPathMock, existsSyncMock, mkdirSyncMock, statSyncMock } = vi.hoisted(
  () => ({
    getPathMock: vi.fn((name: string) => {
      if (name === 'temp') {
        return '/system/temp'
      }
      if (name === 'userData') {
        return '/mock/userData'
      }
      if (name === 'appData') {
        return '/mock/appData'
      }
      return `/mock/${name}`
    }),
    openPathMock: vi.fn(),
    existsSyncMock: vi.fn(),
    mkdirSyncMock: vi.fn(),
    statSyncMock: vi.fn()
  })
)

vi.mock('electron', () => ({
  app: {
    getPath: getPathMock
  },
  shell: {
    openPath: openPathMock
  }
}))

vi.mock('fs', () => ({
  default: {
    existsSync: existsSyncMock,
    mkdirSync: mkdirSyncMock,
    statSync: statSyncMock
  }
}))

import { ProjectService } from '@/project'

function createMockSqlitePresenter() {
  return {
    newProjectsTable: {
      getAll: vi.fn().mockReturnValue([]),
      getRecent: vi.fn().mockReturnValue([]),
      upsert: vi.fn(),
      delete: vi.fn()
    },
    newEnvironmentsTable: {
      list: vi.fn().mockReturnValue([]),
      syncPath: vi.fn()
    },
    newEnvironmentPreferencesTable: {
      list: vi.fn().mockReturnValue([]),
      get: vi.fn(),
      activateAtTop: vi.fn(),
      reorderActive: vi.fn(),
      markActive: vi.fn(),
      markArchived: vi.fn(),
      markRemoved: vi.fn()
    },
    newSessionsTable: {
      clearProjectDir: vi.fn().mockReturnValue([])
    },
    getDatabase: vi.fn(() => ({
      transaction: (fn: () => unknown) => fn
    }))
  } as any
}

function createMockDeviceService() {
  return {
    selectDirectory: vi.fn().mockResolvedValue({ canceled: true, filePaths: [] })
  } as any
}

function createMockSettingsStore(defaultProjectPath: string | null = null) {
  const values = new Map<string, unknown>([['defaultProjectPath', defaultProjectPath]])
  return {
    get: vi.fn((key: string) => values.get(key)),
    set: vi.fn((key: string, value: unknown) => values.set(key, value))
  } as any
}

describe('ProjectService', () => {
  let sqlitePresenter: ReturnType<typeof createMockSqlitePresenter>
  let deviceService: ReturnType<typeof createMockDeviceService>
  let presenter: ProjectService

  beforeEach(() => {
    vi.clearAllMocks()
    existsSyncMock.mockReturnValue(true)
    mkdirSyncMock.mockReturnValue(undefined)
    statSyncMock.mockReturnValue({ isDirectory: () => true })
    sqlitePresenter = createMockSqlitePresenter()
    deviceService = createMockDeviceService()
    presenter = new ProjectService(
      sqlitePresenter,
      sqlitePresenter,
      deviceService,
      createMockSettingsStore(),
      vi.fn()
    )
  })

  it('persists a managed fallback when the configured directory cannot be recreated', () => {
    const configuredPath = '/mock/home/DeepChat'
    const fallbackPath = '/mock/documents/DeepChat'
    const directories = new Set([fallbackPath])
    statSyncMock.mockImplementation((path) => {
      if (!directories.has(path)) throw new Error('missing')
      return { isDirectory: () => true }
    })
    mkdirSyncMock.mockImplementation((path) => {
      if (path === configuredPath) throw new Error('denied')
      directories.add(path)
    })
    const settings = createMockSettingsStore(configuredPath)
    const publishDefault = vi.fn()
    const service = new ProjectService(
      sqlitePresenter,
      sqlitePresenter,
      deviceService,
      settings,
      publishDefault
    )

    expect(service.ensureChatWorkspace()).toEqual({ path: fallbackPath, version: 1 })
    expect(settings.get('defaultProjectPath')).toBe(fallbackPath)
    expect(publishDefault).toHaveBeenCalledWith(fallbackPath, 1)
    directories.add(configuredPath)
    expect(service.getDefaultChatWorkspacePath()).toBe(fallbackPath)
  })

  describe('versioned snapshots', () => {
    it('returns projects, all environment states, and default path from one versioned snapshot', async () => {
      const settingsStore = createMockSettingsStore('/work/default')
      sqlitePresenter.newProjectsTable.getAll.mockReturnValue([
        { path: '/work/project', name: 'project', icon: null, last_accessed_at: 10 },
        { path: ' /work/removed ', name: 'removed', icon: null, last_accessed_at: 5 }
      ])
      sqlitePresenter.newEnvironmentsTable.list.mockReturnValue([
        { path: '/work/project', session_count: 2, last_used_at: 20 }
      ])
      sqlitePresenter.newEnvironmentPreferencesTable.list.mockReturnValue([
        {
          path: '/work/archived',
          status: 'archived',
          sort_order: 2147483647,
          archived_at: 30,
          removed_at: null,
          updated_at: 30
        },
        {
          path: '/work/removed',
          status: 'removed',
          sort_order: 2147483647,
          archived_at: null,
          removed_at: 40,
          updated_at: 40
        }
      ])
      presenter = new ProjectService(
        sqlitePresenter,
        sqlitePresenter,
        deviceService,
        settingsStore,
        vi.fn()
      )

      const initial = await presenter.getSnapshot()
      await presenter.restoreEnvironment('/work/archived')
      const updated = await presenter.getSnapshot()

      expect(initial.version).toBe(0)
      expect(initial.projects.map((project) => project.path)).toEqual(['/work/project'])
      expect(initial.archivedEnvironments.map((item) => item.path)).toEqual(['/work/archived'])
      expect(initial.removedEnvironments.map((item) => item.path)).toEqual(['/work/removed'])
      expect(initial.defaultProjectPath).toBe('/work/default')
      expect(initial.defaultChatWorkspacePath).toBe('/mock/documents/DeepChat')
      expect(updated.version).toBe(1)
      expect(sqlitePresenter.newEnvironmentPreferencesTable.list).toHaveBeenCalledTimes(2)
      expect(sqlitePresenter.newEnvironmentPreferencesTable.get).not.toHaveBeenCalled()
    })

    it('persists the snapshot version across ProjectService reconstruction', () => {
      const settingsStore = createMockSettingsStore()
      const first = new ProjectService(
        sqlitePresenter,
        sqlitePresenter,
        deviceService,
        settingsStore,
        vi.fn()
      )

      first.notifyEnvironmentProjectionChanged()
      first.notifyEnvironmentProjectionChanged()

      const reconstructed = new ProjectService(
        sqlitePresenter,
        sqlitePresenter,
        deviceService,
        settingsStore,
        vi.fn()
      )

      expect(reconstructed.getSnapshotVersion()).toBe(2)
      expect(reconstructed.notifyEnvironmentProjectionChanged()).toBe(3)
    })
  })

  describe('ensureDefaultWorkspace', () => {
    it('does not migrate users with a custom default project path', async () => {
      const settingsStore = createMockSettingsStore('/work/custom')
      presenter = new ProjectService(
        sqlitePresenter,
        sqlitePresenter,
        deviceService,
        settingsStore,
        vi.fn()
      )

      await expect(presenter.ensureDefaultWorkspace()).resolves.toBeNull()

      expect(mkdirSyncMock).not.toHaveBeenCalled()
      expect(sqlitePresenter.newProjectsTable.upsert).not.toHaveBeenCalled()
    })

    it('does not migrate users with existing workspace history', async () => {
      const settingsStore = createMockSettingsStore()
      sqlitePresenter.newProjectsTable.getAll.mockReturnValue([
        { path: '/work/app', name: 'app', icon: null, last_accessed_at: 1000 }
      ])
      presenter = new ProjectService(
        sqlitePresenter,
        sqlitePresenter,
        deviceService,
        settingsStore,
        vi.fn()
      )

      await expect(presenter.ensureDefaultWorkspace()).resolves.toBeNull()

      expect(mkdirSyncMock).not.toHaveBeenCalled()
      expect(settingsStore.set).not.toHaveBeenCalled()
    })
  })

  describe('getProjects', () => {
    it('maps DB rows to Project objects', async () => {
      sqlitePresenter.newProjectsTable.getAll.mockReturnValue([
        { path: '/tmp/proj', name: 'proj', icon: 'folder', last_accessed_at: 1000 },
        { path: '/tmp/proj2', name: 'proj2', icon: null, last_accessed_at: 2000 }
      ])

      const projects = await presenter.getProjects()

      expect(projects).toHaveLength(2)
      expect(projects[0]).toEqual({
        path: '/tmp/proj',
        name: 'proj',
        icon: 'folder',
        lastAccessedAt: 1000,
        exists: true
      })
      expect(projects[1].icon).toBeNull()
    })
  })

  describe('getRecentProjects', () => {
    it.each(['getProjects', 'getRecentProjects'] as const)(
      '%s filters removed rows with one preference read regardless of project count',
      async (method) => {
        const removed = Array.from({ length: 1000 }, (_, index) => ({
          path: `/removed/${index}`,
          name: `removed-${index}`,
          icon: null,
          last_accessed_at: 4000 + index
        }))
        sqlitePresenter.newProjectsTable.getAll.mockReturnValue([
          ...removed,
          { path: '/recent1', name: 'recent1', icon: null, last_accessed_at: 3000 },
          { path: '/archived', name: 'archived', icon: null, last_accessed_at: 2000 }
        ])
        const preferences = [
          ...removed.map(({ path }) => ({ path, status: 'removed' })),
          { path: '/archived', status: 'archived' }
        ]
        sqlitePresenter.newEnvironmentPreferencesTable.list.mockReturnValue(preferences)
        sqlitePresenter.newEnvironmentPreferencesTable.get.mockImplementation((path: string) =>
          preferences.find((preference) => preference.path === path)
        )

        const projects = await (method === 'getProjects'
          ? presenter.getProjects()
          : presenter.getRecentProjects(2))

        expect(projects.map((project) => project.path)).toEqual(['/recent1', '/archived'])
        expect(sqlitePresenter.newEnvironmentPreferencesTable.list).toHaveBeenCalledTimes(1)
        expect(sqlitePresenter.newEnvironmentPreferencesTable.get).not.toHaveBeenCalled()
      }
    )
  })

  describe('getEnvironments', () => {
    it('maps environment rows with temp and exists metadata', async () => {
      sqlitePresenter.newEnvironmentsTable.list.mockReturnValue([
        {
          path: '/work/hello-world',
          session_count: 3,
          last_used_at: 1700000000000
        },
        {
          path: '/system/temp/deepchat-agent/workspaces/tmp-1',
          session_count: 1,
          last_used_at: 1700000001000
        },
        {
          path: '/mock/appData/alma/workspaces/default',
          session_count: 2,
          last_used_at: 1700000002000
        }
      ])
      existsSyncMock.mockImplementation((targetPath: string) => targetPath === '/work/hello-world')

      const environments = await presenter.getEnvironments()

      expect(environments).toEqual([
        {
          path: '/mock/appData/alma/workspaces/default',
          name: 'default',
          sessionCount: 2,
          lastUsedAt: 1700000002000,
          isTemp: true,
          exists: false,
          status: 'active',
          sortOrder: 2147483647,
          archivedAt: null,
          removedAt: null
        },
        {
          path: '/system/temp/deepchat-agent/workspaces/tmp-1',
          name: 'tmp-1',
          sessionCount: 1,
          lastUsedAt: 1700000001000,
          isTemp: true,
          exists: false,
          status: 'active',
          sortOrder: 2147483647,
          archivedAt: null,
          removedAt: null
        },
        {
          path: '/work/hello-world',
          name: 'hello-world',
          sessionCount: 3,
          lastUsedAt: 1700000000000,
          isTemp: false,
          exists: true,
          status: 'active',
          sortOrder: 2147483647,
          archivedAt: null,
          removedAt: null
        }
      ])
    })
  })

  describe('environment lifecycle', () => {
    it('clears regular project sessions and tombstones on remove', async () => {
      sqlitePresenter.newSessionsTable.clearProjectDir.mockReturnValue(['s1', 's2'])

      const result = await presenter.removeEnvironment('/work/app')

      expect(result).toEqual({ clearedSessionIds: ['s1', 's2'] })
      expect(sqlitePresenter.newSessionsTable.clearProjectDir).toHaveBeenCalledWith('/work/app')
      expect(sqlitePresenter.newEnvironmentPreferencesTable.markRemoved).toHaveBeenCalledWith(
        '/work/app'
      )
      expect(sqlitePresenter.newProjectsTable.delete).toHaveBeenCalledWith('/work/app')
      expect(sqlitePresenter.newEnvironmentsTable.syncPath).toHaveBeenCalledWith('/work/app')
    })

    it('does not reorder archived or removed environments', async () => {
      sqlitePresenter.newEnvironmentsTable.list.mockReturnValue([
        { path: '/work/active', session_count: 1, last_used_at: 100 },
        { path: '/work/archived', session_count: 1, last_used_at: 200 },
        { path: '/work/removed', session_count: 1, last_used_at: 300 }
      ])
      sqlitePresenter.newEnvironmentPreferencesTable.list.mockReturnValue([
        {
          path: '/work/archived',
          status: 'archived',
          sort_order: 2147483647,
          archived_at: 1000,
          removed_at: null,
          updated_at: 1000
        },
        {
          path: '/work/removed',
          status: 'removed',
          sort_order: 2147483647,
          archived_at: null,
          removed_at: 2000,
          updated_at: 2000
        }
      ])

      await presenter.reorderEnvironments(['/work/removed', '/work/archived', '/work/active'])

      expect(sqlitePresenter.newEnvironmentPreferencesTable.reorderActive).toHaveBeenCalledWith([
        '/work/active'
      ])
    })
  })

  describe('openDirectory', () => {
    it('throws when the shell reports an error', async () => {
      openPathMock.mockResolvedValue('failed to open')

      await expect(presenter.openDirectory('/work/hello-world')).rejects.toThrow('failed to open')
    })
  })

  describe('pathExists', () => {
    it('delegates path existence checks to the filesystem', async () => {
      existsSyncMock.mockReturnValue(true)

      await expect(presenter.pathExists('/work/hello-world')).resolves.toBe(true)
      await expect(presenter.pathExists('')).resolves.toBe(false)

      expect(existsSyncMock).toHaveBeenCalledWith('/work/hello-world')
    })
  })

  describe('selectDirectory', () => {
    it('keeps concurrent selections on distinct snapshot versions', async () => {
      deviceService.selectDirectory
        .mockResolvedValueOnce({ canceled: false, filePaths: ['/work/first'] })
        .mockResolvedValueOnce({ canceled: false, filePaths: ['/work/second'] })

      const results = await Promise.all([presenter.selectDirectory(), presenter.selectDirectory()])

      expect(results).toEqual([
        { path: '/work/first', version: 1 },
        { path: '/work/second', version: 2 }
      ])
      expect(
        sqlitePresenter.newEnvironmentPreferencesTable.activateAtTop.mock.calls.map(
          ([environmentPath]) => environmentPath
        )
      ).toEqual(['/work/first', '/work/second'])
    })
  })
})
