import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'

const setup = async (options: { initialize?: boolean } = {}) => {
  vi.resetModules()
  vi.doUnmock('pinia')

  const configClient = {
    getSyncEnabled: vi.fn().mockResolvedValue(true),
    getSyncFolderPath: vi.fn().mockResolvedValue('/sync/original'),
    setSyncEnabled: vi.fn().mockResolvedValue(undefined),
    setSyncFolderPath: vi.fn().mockResolvedValue(undefined),
    onSyncSettingsChanged: vi.fn(() => () => undefined)
  }
  const syncClient = {
    getBackupStatus: vi.fn().mockResolvedValue({
      lastBackupTime: 0,
      isBackingUp: false
    }),
    listBackups: vi.fn().mockResolvedValue([]),
    startBackup: vi.fn().mockResolvedValue({
      fileName: 'backup.db',
      createdAt: Date.now(),
      size: 128
    }),
    importFromSync: vi.fn().mockResolvedValue({
      success: true,
      message: 'sync.success.importComplete',
      count: 1
    }),
    openSyncFolder: vi.fn().mockResolvedValue(undefined),
    getCloudConfig: vi.fn().mockResolvedValue({
      enabled: false,
      endpoint: '',
      bucket: '',
      region: 'auto',
      prefix: 'deepchat-backups',
      accessKeyId: '',
      hasSecret: false,
      safeStorageAvailable: true
    }),
    setCloudConfig: vi.fn(),
    testCloudConnection: vi.fn(),
    uploadToCloud: vi.fn(),
    pullFromCloud: vi.fn(),
    onBackupStarted: vi.fn(() => () => undefined),
    onBackupCompleted: vi.fn(() => () => undefined),
    onBackupError: vi.fn(() => () => undefined),
    onImportStarted: vi.fn(() => () => undefined),
    onImportCompleted: vi.fn(() => () => undefined),
    onImportError: vi.fn(() => () => undefined)
  }
  const deviceClient = {
    selectDirectory: vi.fn().mockResolvedValue({
      canceled: false,
      filePaths: ['/sync/selected']
    }),
    restartApp: vi.fn().mockResolvedValue(undefined)
  }
  const queryData = ref<unknown[]>([])
  const refetch = vi.fn(async () => {
    queryData.value = await syncClient.listBackups()
  })

  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: () => configClient
  }))
  vi.doMock('@api/SyncClient', () => ({
    createSyncClient: () => syncClient
  }))
  vi.doMock('@api/DeviceClient', () => ({
    createDeviceClient: () => deviceClient
  }))
  vi.doMock('@/composables/useIpcQuery', () => ({
    useIpcQuery: () => ({
      data: queryData,
      refetch
    })
  }))
  vi.doMock('@/composables/useIpcMutation', () => ({
    useIpcMutation: (options: { mutation: (...args: unknown[]) => Promise<unknown> }) => ({
      mutateAsync: (args: unknown[]) => options.mutation(...args)
    })
  }))

  const { createPinia, setActivePinia } = await import('pinia')
  setActivePinia(createPinia())
  const { useSyncStore } = await import('@/stores/sync')
  const store = useSyncStore()
  if (options.initialize !== false) {
    await store.initialize()
  }

  return {
    configClient,
    deviceClient,
    refetch,
    store,
    syncClient
  }
}

describe('syncStore', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('commits sync settings only after persistence succeeds', async () => {
    const { configClient, store } = await setup()
    configClient.setSyncEnabled.mockRejectedValueOnce(new Error('IPC failed'))
    configClient.setSyncFolderPath.mockRejectedValueOnce(new Error('IPC failed'))

    await expect(store.setSyncEnabled(false)).rejects.toThrow('IPC failed')
    expect(store.syncEnabled).toBe(true)

    await expect(store.setSyncFolderPath('/sync/rejected')).rejects.toThrow('IPC failed')
    expect(store.syncFolderPath).toBe('/sync/original')
  })
})
