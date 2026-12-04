import { beforeEach, describe, expect, it, vi } from 'vitest'

const environment = (path: string, status: 'active' | 'archived' | 'removed' = 'active') => ({
  path,
  name: path.split('/').pop() ?? path,
  sessionCount: 1,
  lastUsedAt: 100,
  isTemp: false,
  exists: true,
  status,
  sortOrder: 0,
  archivedAt: status === 'archived' ? 100 : null,
  removedAt: status === 'removed' ? 100 : null
})

const snapshot = (version: number, paths: string[] = ['/work/recent']) => ({
  version,
  projects: paths.map((path) => ({ path, name: path.split('/').pop()!, icon: null, exists: true })),
  environments: paths.map((path) => environment(path)),
  archivedEnvironments: [],
  removedEnvironments: [],
  defaultProjectPath: null,
  defaultChatWorkspacePath: null
})

const deferred = <T>() => {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise
    reject = rejectPromise
  })
  return { promise, resolve, reject }
}

async function setupStore() {
  vi.resetModules()
  const defaultListeners: Array<(payload: { path: string | null; version: number }) => void> = []
  const environmentListeners: Array<
    (payload: {
      action: 'reorder' | 'archive' | 'restore' | 'remove' | 'select'
      path: string | null
      version: number
    }) => void
  > = []
  const projectClient = {
    ensureChatWorkspace: vi.fn().mockResolvedValue({ path: '/mock/chat', version: 2 }),
    getSnapshot: vi.fn().mockResolvedValue(snapshot(1)),
    reorderEnvironments: vi.fn().mockResolvedValue({ updated: true }),
    archiveEnvironment: vi.fn().mockResolvedValue({ updated: true, version: 1 }),
    restoreEnvironment: vi.fn().mockResolvedValue({ updated: true }),
    removeEnvironment: vi.fn().mockResolvedValue({ clearedSessionIds: ['s1'] }),
    openDirectory: vi.fn().mockResolvedValue(undefined),
    selectDirectoryWithVersion: vi.fn().mockResolvedValue({ path: null, version: 1 }),
    onEnvironmentsChanged: vi.fn((listener) => {
      environmentListeners.push(listener)
      return () => undefined
    })
  }
  const configClient = {
    setDefaultProjectPath: vi.fn().mockResolvedValue({ path: null }),
    onDefaultProjectPathChanged: vi.fn((listener) => {
      defaultListeners.push(listener)
      return () => undefined
    })
  }

  vi.doMock('pinia', async () => {
    const actual = await vi.importActual<typeof import('pinia')>('pinia')
    return { ...actual, defineStore: (_id: string, setup: () => unknown) => setup }
  })
  vi.doMock('../../../src/renderer/api/ProjectClient', () => ({
    createProjectClient: vi.fn(() => projectClient)
  }))
  vi.doMock('../../../src/renderer/api/ConfigClient', () => ({
    createConfigClient: vi.fn(() => configClient)
  }))

  const { useProjectStore } = await import('@/stores/ui/project')
  return {
    store: useProjectStore(),
    projectClient,
    configClient,
    emitEnvironment: (version: number) =>
      environmentListeners.forEach((listener) =>
        listener({ action: 'archive', path: '/work/a', version })
      ),
    emitDefault: (version: number) =>
      defaultListeners.forEach((listener) => listener({ path: '/work/a', version }))
  }
}

describe('projectStore snapshot ownership', () => {
  beforeEach(() => vi.clearAllMocks())

  it('refreshes the project snapshot after setting the default workspace', async () => {
    const { store, projectClient, configClient } = await setupStore()
    await store.refreshProjectSnapshot()
    projectClient.getSnapshot.mockResolvedValue({
      ...snapshot(2, ['/work/default']),
      defaultProjectPath: '/work/default'
    })

    await store.setDefaultProject('/work/default')

    expect(configClient.setDefaultProjectPath).toHaveBeenCalledWith('/work/default')
    expect(projectClient.getSnapshot).toHaveBeenCalledTimes(2)
    expect(store.defaultProjectPath.value).toBe('/work/default')
  })

  it('retries a newer requested snapshot when the older in-flight read fails', async () => {
    const { store, projectClient, emitEnvironment } = await setupStore()
    const first = deferred<ReturnType<typeof snapshot>>()
    projectClient.getSnapshot
      .mockImplementationOnce(() => first.promise)
      .mockResolvedValueOnce(snapshot(2, ['/work/after-retry']))

    const request = store.refreshProjectSnapshot()
    emitEnvironment(2)
    first.reject(new Error('stale snapshot read failed'))
    await request

    expect(projectClient.getSnapshot).toHaveBeenCalledTimes(2)
    expect(store.projects.value.map((project) => project.path)).toEqual(['/work/after-retry'])
    expect(store.error.value).toBeNull()
  })

  it('clears a manually selected workspace after archive commits', async () => {
    const { store, projectClient } = await setupStore()
    projectClient.getSnapshot.mockResolvedValue(snapshot(1, ['/work/a']))
    await store.refreshProjectSnapshot()
    store.selectProject('/work/a', 'manual')

    projectClient.archiveEnvironment.mockResolvedValue({ updated: true, version: 2 })
    projectClient.getSnapshot.mockResolvedValue({
      ...snapshot(2, []),
      archivedEnvironments: [environment('/work/a', 'archived')]
    })

    await expect(store.archiveEnvironment('/work/a')).resolves.toBeUndefined()
    expect(store.selectedProjectPath.value).toBeNull()
    expect(store.selectionSource.value).toBe('none')
    expect(store.projects.value).toEqual([])
  })

  it('requires the selected version and restores the previous selection on failure', async () => {
    const { store, projectClient } = await setupStore()
    projectClient.getSnapshot.mockResolvedValue(snapshot(1, ['/work/current']))
    await store.refreshProjectSnapshot()
    store.selectProject('/work/current', 'manual')

    projectClient.selectDirectoryWithVersion.mockResolvedValue({ path: '/work/new', version: 3 })
    projectClient.getSnapshot.mockResolvedValue(snapshot(2, ['/work/new', '/work/current']))

    await expect(store.openFolderPicker()).rejects.toThrow(
      'Project snapshot version 3 was not committed'
    )
    expect(store.error.value).toBe('Project snapshot version 3 was not committed')
    expect(store.selectedProjectPath.value).toBe('/work/current')
    expect(store.selectionSource.value).toBe('manual')
    expect(store.environments.value.map((item) => item.path)).toEqual(['/work/current'])
  })
})
