import { beforeEach, describe, expect, it, vi } from 'vitest'

const opendalMocks = vi.hoisted(() => {
  const lister = { next: vi.fn(async () => null) }
  const operator = {
    layer: vi.fn(),
    createDir: vi.fn(async () => undefined),
    lister: vi.fn(async () => lister),
    writer: vi.fn()
  }
  return {
    lister,
    operator,
    Operator: vi.fn(function Operator() {
      return operator
    })
  }
})

vi.mock('opendal', () => ({
  Operator: opendalMocks.Operator,
  TimeoutLayer: vi.fn(function TimeoutLayer() {
    return { build: () => 'timeout-layer' }
  }),
  RetryLayer: vi.fn(function RetryLayer() {
    return { build: () => 'retry-layer' }
  })
}))

import { CloudStorageService } from '@/sync/cloudStorageService'

const s3Config = {
  provider: 's3' as const,
  endpoint: 'https://account.r2.cloudflarestorage.com',
  bucket: 'deepchat',
  region: '',
  prefix: '/deepchat-backups/',
  accessKeyId: 'access-key',
  secretAccessKey: 'secret-key'
}

const webdavConfig = {
  provider: 'webdav' as const,
  url: 'https://dav.example.com/remote.php/dav/files/me/',
  username: 'me',
  password: 'app password',
  folder: '/backups/deepchat/'
}

describe('CloudStorageService', () => {
  beforeEach(() => {
    opendalMocks.Operator.mockClear()
  })

  it('keeps the S3 operator options', async () => {
    const service = new CloudStorageService(s3Config)

    expect(opendalMocks.Operator).toHaveBeenCalledWith('s3', {
      root: '/deepchat-backups',
      endpoint: 'https://account.r2.cloudflarestorage.com',
      bucket: 'deepchat',
      region: 'auto',
      access_key_id: 'access-key',
      secret_access_key: 'secret-key',
      enable_exact_buf_write: 'true'
    })

    await service.testConnection()
    expect(opendalMocks.operator.createDir).not.toHaveBeenCalled()
    expect(opendalMocks.operator.lister).toHaveBeenCalledWith('/', { limit: 1 })
  })

  it('builds a WebDAV operator rooted at the remote folder', () => {
    new CloudStorageService(webdavConfig)

    expect(opendalMocks.Operator).toHaveBeenCalledWith('webdav', {
      root: '/backups/deepchat',
      endpoint: 'https://dav.example.com/remote.php/dav/files/me',
      username: 'me',
      password: 'app password'
    })
  })

  it('omits WebDAV credentials when no username is set', () => {
    new CloudStorageService({ ...webdavConfig, username: '', password: '', folder: '' })

    expect(opendalMocks.Operator).toHaveBeenCalledWith('webdav', {
      root: '/',
      endpoint: 'https://dav.example.com/remote.php/dav/files/me'
    })
  })

  it('lists only the selected WebDAV folder when looking for the latest backup', async () => {
    await new CloudStorageService(webdavConfig).listRemoteBackups()
    expect(opendalMocks.operator.lister).toHaveBeenCalledWith('/', { recursive: false })
  })

  it('creates the WebDAV folder when testing the connection', async () => {
    // A WebDAV list of a missing folder returns no entries, so the test must create it first.
    const service = new CloudStorageService(webdavConfig)

    await service.testConnection()

    expect(opendalMocks.operator.createDir).toHaveBeenCalledWith('/')
    expect(opendalMocks.operator.createDir.mock.invocationCallOrder[0]).toBeLessThan(
      opendalMocks.operator.lister.mock.invocationCallOrder[0]
    )
  })
})
