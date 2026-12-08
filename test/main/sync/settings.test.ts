import { beforeEach, describe, expect, it, vi } from 'vitest'

const publishDeepchatEvent = vi.hoisted(() => vi.fn())

vi.mock('electron', () => ({
  app: { getPath: vi.fn(() => '/home/test') }
}))

import { SyncSettings } from '@/sync/settings'
import { syncSetCloudConfigRoute } from '@shared/contracts/routes/sync.routes'

function createSettings(initial: Record<string, unknown> = {}) {
  const values = new Map(Object.entries(initial))
  return {
    values,
    get: vi.fn((key: string) => values.get(key)),
    set: vi.fn((key: string, value: unknown) => values.set(key, value)),
    delete: vi.fn((key: string) => values.delete(key))
  }
}

describe('SyncSettings', () => {
  beforeEach(() => vi.clearAllMocks())

  it('owns local sync settings and publishes their current state', () => {
    const settings = createSettings({ syncFolderPath: '/sync' })
    const secrets = { get: vi.fn(() => ''), isAvailable: vi.fn(() => true) }
    const syncSettings = new SyncSettings(settings as never, secrets as never, publishDeepchatEvent)

    syncSettings.setEnabled(true)

    expect(settings.values.get('syncEnabled')).toBe(true)
    expect(publishDeepchatEvent).toHaveBeenCalledWith('config.syncSettings.changed', {
      enabled: true,
      folderPath: '/sync',
      version: expect.any(Number)
    })
  })

  it('restores the previous wrapped secret when writing cloud settings fails', () => {
    const settings = createSettings()
    settings.set.mockImplementationOnce(() => {
      throw new Error('write failed')
    })
    const secrets = {
      getWrapped: vi.fn(() => 'old-wrapped'),
      wrap: vi.fn(() => 'new-wrapped'),
      setWrapped: vi.fn(),
      restoreWrapped: vi.fn(),
      get: vi.fn(() => 'secret'),
      isAvailable: vi.fn(() => true)
    }
    const syncSettings = new SyncSettings(settings as never, secrets as never, publishDeepchatEvent)

    expect(() => syncSettings.setCloudConfig({ secretAccessKey: 'new-secret' })).toThrow(
      'write failed'
    )
    expect(secrets.restoreWrapped).toHaveBeenCalledWith('cloudSyncSecret', 'old-wrapped')
  })

  function createSecrets(initial: Record<string, string> = {}) {
    const wrapped = new Map(Object.entries(initial))
    return {
      wrapped,
      isAvailable: vi.fn(() => true),
      wrap: vi.fn((value: string) => `wrapped:${value}`),
      get: vi.fn((key: string) => wrapped.get(key)?.replace(/^wrapped:/, '') ?? ''),
      getWrapped: vi.fn((key: string) => wrapped.get(key)),
      setWrapped: vi.fn((key: string, value: string) => wrapped.set(key, value)),
      restoreWrapped: vi.fn((key: string, value: string | undefined) =>
        value === undefined ? wrapped.delete(key) : wrapped.set(key, value)
      )
    }
  }

  it('rejects embedded WebDAV credentials before the settings route saves the URL', () => {
    const input = { config: { provider: 'webdav', webdavUrl: 'https://user:pass@dav.example/dav' } }
    expect(syncSetCloudConfigRoute.input.safeParse(input).success).toBe(false)
  })

  it('stores the WebDAV password in the secret store and resolves a WebDAV config', () => {
    const settings = createSettings({
      cloudSyncConfig: { endpoint: 'https://r2.example.com', bucket: 'deepchat' }
    })
    const secrets = createSecrets({ cloudSyncSecret: 'wrapped:s3-secret' })
    const syncSettings = new SyncSettings(settings as never, secrets as never, publishDeepchatEvent)

    const view = syncSettings.setCloudConfig({
      provider: 'webdav',
      webdavUrl: 'https://dav.example.com/dav',
      webdavUsername: 'me',
      webdavPassword: 'dav-password',
      webdavFolder: 'deepchat-backups'
    })

    expect(JSON.stringify(settings.values.get('cloudSyncConfig'))).not.toContain('dav-password')
    expect(secrets.wrapped.get('cloudSyncWebdavSecret')).toBe('wrapped:dav-password')
    expect(secrets.wrapped.get('cloudSyncSecret')).toBe('wrapped:s3-secret')
    expect(view).toMatchObject({
      provider: 'webdav',
      endpoint: 'https://r2.example.com',
      hasSecret: true,
      hasWebdavPassword: true
    })
    expect(syncSettings.getResolvedCloudConfig()).toEqual({
      provider: 'webdav',
      url: 'https://dav.example.com/dav',
      username: 'me',
      password: 'dav-password',
      folder: 'deepchat-backups'
    })
  })

  it.each([{ webdavUrl: 'https://other.example.com/dav' }, { webdavUsername: 'another-user' }])(
    'forgets the saved password when the WebDAV account changes',
    (change) => {
      const settings = createSettings({
        cloudSyncConfig: {
          provider: 'webdav',
          webdavUrl: 'https://dav.example.com/dav',
          webdavUsername: 'me'
        }
      })
      const secrets = createSecrets({ cloudSyncWebdavSecret: 'wrapped:old-dav' })
      const syncSettings = new SyncSettings(
        settings as never,
        secrets as never,
        publishDeepchatEvent
      )

      expect(syncSettings.setCloudConfig({ webdavFolder: 'new-folder' }).hasWebdavPassword).toBe(
        true
      )
      expect(syncSettings.setCloudConfig(change).hasWebdavPassword).toBe(false)
      expect(syncSettings.getResolvedCloudConfig()).toBeNull()
      expect(syncSettings.setCloudConfig({ webdavPassword: 'replacement' }).hasWebdavPassword).toBe(
        true
      )
      expect(syncSettings.getResolvedCloudConfig()).toMatchObject({ password: 'replacement' })
    }
  )

  it('treats a saved config without a provider as S3', () => {
    const settings = createSettings({
      cloudSyncConfig: {
        endpoint: 'https://r2.example.com',
        bucket: 'deepchat',
        region: 'auto',
        prefix: 'deepchat-backups',
        accessKeyId: 'access-key'
      }
    })
    const secrets = createSecrets({ cloudSyncSecret: 'wrapped:s3-secret' })
    const syncSettings = new SyncSettings(settings as never, secrets as never, publishDeepchatEvent)

    expect(syncSettings.getCloudConfig()).toMatchObject({
      provider: 's3',
      webdavUrl: '',
      webdavFolder: 'deepchat-backups',
      hasWebdavPassword: false
    })
    expect(syncSettings.getResolvedCloudConfig()).toMatchObject({
      provider: 's3',
      secretAccessKey: 's3-secret'
    })
  })

  it('restores both previous secrets when writing cloud settings fails', () => {
    const settings = createSettings()
    settings.set.mockImplementationOnce(() => {
      throw new Error('write failed')
    })
    const secrets = createSecrets({
      cloudSyncSecret: 'wrapped:old-s3',
      cloudSyncWebdavSecret: 'wrapped:old-dav'
    })
    const syncSettings = new SyncSettings(settings as never, secrets as never, publishDeepchatEvent)

    expect(() =>
      syncSettings.setCloudConfig({ secretAccessKey: 'new-s3', webdavPassword: 'new-dav' })
    ).toThrow('write failed')
    expect(secrets.wrapped.get('cloudSyncSecret')).toBe('wrapped:old-s3')
    expect(secrets.wrapped.get('cloudSyncWebdavSecret')).toBe('wrapped:old-dav')
  })
})
