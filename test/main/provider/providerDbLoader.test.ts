import * as fs from 'node:fs'
import * as os from 'node:os'
import * as path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const state = vi.hoisted(() => ({
  getPath: vi.fn(),
  getAppPath: vi.fn()
}))
const DEFAULT_PROVIDER_DB_URL =
  'https://raw.githubusercontent.com/ThinkInAIXYZ/PublicProviderConf/refs/heads/dev/dist/all.json'

vi.mock('fs', async () => {
  const actual = await vi.importActual<typeof import('node:fs')>('node:fs')
  return {
    __esModule: true,
    ...actual,
    default: actual
  }
})

vi.mock('electron', () => ({
  app: {
    getPath: state.getPath,
    getAppPath: state.getAppPath
  }
}))

describe('ProviderDbLoader', () => {
  let tempRoot: string
  let appRoot: string
  let userDataRoot: string

  const importLoader = async () => {
    const mod = await import('../../../src/main/provider/providerDbLoader')
    return mod.ProviderDbLoader
  }

  const getCacheDir = () => path.join(userDataRoot, 'provider-db')
  const getCacheFile = () => path.join(getCacheDir(), 'providers.json')
  const getMetaFile = () => path.join(getCacheDir(), 'meta.json')

  const createAggregate = (providerIds: string[]) => ({
    providers: Object.fromEntries(
      providerIds.map((providerId) => [
        providerId,
        {
          id: providerId,
          name: providerId,
          models: [
            {
              id: `${providerId}-model`
            }
          ]
        }
      ])
    )
  })

  const writeBuiltInDb = (aggregate: Record<string, unknown>) => {
    const modelDbDir = path.join(appRoot, 'resources', 'model-db')
    fs.mkdirSync(modelDbDir, { recursive: true })
    fs.writeFileSync(path.join(modelDbDir, 'providers.json'), JSON.stringify(aggregate), 'utf-8')
  }

  const writeCachedDb = (aggregate: Record<string, unknown>) => {
    fs.mkdirSync(getCacheDir(), { recursive: true })
    fs.writeFileSync(getCacheFile(), JSON.stringify(aggregate), 'utf-8')
  }

  const writeMeta = (meta: {
    sourceUrl: string
    etag?: string
    lastUpdated: number
    ttlHours: number
    lastAttemptedAt?: number
  }) => {
    fs.mkdirSync(getCacheDir(), { recursive: true })
    fs.writeFileSync(getMetaFile(), JSON.stringify({ schemaVersion: 2, ...meta }), 'utf-8')
  }

  beforeEach(() => {
    tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-provider-db-'))
    appRoot = path.join(tempRoot, 'app-root')
    userDataRoot = path.join(tempRoot, 'user-data')
    fs.mkdirSync(appRoot, { recursive: true })
    fs.mkdirSync(userDataRoot, { recursive: true })

    state.getPath.mockImplementation((name: string) => {
      if (name === 'userData') return userDataRoot
      return userDataRoot
    })
    state.getAppPath.mockReturnValue(appRoot)
    vi.unstubAllGlobals()
    delete process.env.PROVIDER_DB_TTL_HOURS
    delete process.env.PROVIDER_DB_URL
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
    delete process.env.PROVIDER_DB_TTL_HOURS
    delete process.env.PROVIDER_DB_URL
    fs.rmSync(tempRoot, { recursive: true, force: true })
  })

  it('prefers current catalog metadata and falls back to the default source', async () => {
    const ProviderDbLoader = await importLoader()
    const loader = new ProviderDbLoader()
    expect(loader.getSourceUrl()).toBe(DEFAULT_PROVIDER_DB_URL)
    writeMeta({ sourceUrl: '  https://example.com/old.json  ', lastUpdated: 1, ttlHours: 4 })
    expect(loader.getSourceUrl()).toBe('https://example.com/old.json')
    writeMeta({ sourceUrl: 'https://example.com/new.json', lastUpdated: 2, ttlHours: 4 })
    expect(loader.getSourceUrl()).toBe('https://example.com/new.json')
    writeMeta({ sourceUrl: '  ', lastUpdated: 3, ttlHours: 4 })
    expect(loader.getSourceUrl()).toBe(DEFAULT_PROVIDER_DB_URL)
  })

  it('skips the automatic startup refresh when privacy mode is enabled', async () => {
    writeBuiltInDb(createAggregate(['builtin']))
    writeCachedDb(createAggregate(['openai']))

    const fetchMock = vi.fn()
    vi.stubGlobal('fetch', fetchMock)

    const ProviderDbLoader = await importLoader()
    const loader = new ProviderDbLoader()
    loader.setPrivacyModeResolver(() => true)

    await loader.initialize()

    expect(loader.getDb()?.providers).toHaveProperty('openai')
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('uses the bundled catalog offline after upgrading with an older legacy cache', async () => {
    writeCachedDb(createAggregate(['legacy']))
    writeMeta({
      sourceUrl: DEFAULT_PROVIDER_DB_URL,
      lastUpdated: 100,
      lastAttemptedAt: 300,
      ttlHours: 4
    })
    writeBuiltInDb({ ...createAggregate(['openai']), fetched_at: 200 })
    const ProviderDbLoader = await importLoader()
    const loader = new ProviderDbLoader()
    loader.setPrivacyModeResolver(() => true)
    await loader.initialize()
    expect(loader.getModel('openai', 'openai-model')).toBeDefined()
  })

  it('keeps the newer catalog across refreshes and restarts', async () => {
    const older = { ...createAggregate(['older']), updated_at: '2026-12-01T00:00:00Z' }
    const newer = { ...createAggregate(['newer']), updated_at: '2026-12-14T00:00:00Z' }
    writeBuiltInDb({ ...newer, fetched_at: 100 })
    writeCachedDb(older)
    writeMeta({
      sourceUrl: DEFAULT_PROVIDER_DB_URL,
      lastUpdated: Date.now(),
      etag: '"old"',
      ttlHours: 4
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(Response.json(older))
      .mockResolvedValueOnce(Response.json({ ...newer, ...createAggregate(['latest']) }))
    vi.stubGlobal('fetch', fetchMock)
    const ProviderDbLoader = await importLoader()
    const loader = new ProviderDbLoader()
    expect((await loader.refreshIfNeeded(true)).status).toBe('not-modified')
    expect(fetchMock.mock.calls[0][1].headers).not.toHaveProperty('If-None-Match')
    expect(loader.getDb()?.providers).toHaveProperty('newer')
    expect((await loader.refreshIfNeeded(true)).status).toBe('updated')
    const restarted = new ProviderDbLoader()
    expect(restarted.getDb()?.providers).toHaveProperty('latest')
    expect(restarted.getDb()?.updated_at).toBe(newer.updated_at)
  })

  it('falls back to the cache if the preferred bundle has no valid providers', async () => {
    writeCachedDb(createAggregate(['cached']))
    writeBuiltInDb({ providers: {}, fetched_at: 200 })
    const ProviderDbLoader = await importLoader()
    expect(new ProviderDbLoader().getDb()?.providers).toHaveProperty('cached')
  })

  it.each([undefined, 1])(
    'redownloads schema %s caches even with an unchanged ETag',
    async (schemaVersion) => {
      writeCachedDb(createAggregate(['zhipuai']))
      fs.writeFileSync(
        getMetaFile(),
        JSON.stringify({
          schemaVersion,
          sourceUrl: DEFAULT_PROVIDER_DB_URL,
          etag: '"same"',
          lastUpdated: Date.now(),
          ttlHours: 4
        })
      )
      const fetchMock = vi
        .fn()
        .mockResolvedValueOnce(
          new Response(
            JSON.stringify({
              providers: {
                zhipuai: {
                  id: 'zhipuai',
                  models: [
                    {
                      id: 'glm-5.3',
                      reasoning: { supported: true },
                      reasoning_options: [{ type: 'effort', values: ['low', 'high', 'max'] }]
                    }
                  ]
                }
              }
            }),
            { status: 200, headers: { etag: '"same"' } }
          )
        )
        .mockResolvedValueOnce(new Response(null, { status: 304 }))
      vi.stubGlobal('fetch', fetchMock)
      const ProviderDbLoader = await importLoader()
      const loader = new ProviderDbLoader()
      expect((await loader.refreshIfNeeded()).status).toBe('updated')
      expect(fetchMock.mock.calls[0][1].headers).not.toHaveProperty('If-None-Match')
      expect(
        loader.getModel('zhipuai', 'glm-5.3')?.extra_capabilities?.reasoning?.effort_options
      ).toEqual(['low', 'high', 'max'])
      expect((await loader.refreshIfNeeded(true)).status).toBe('not-modified')
      expect(fetchMock.mock.calls[1][1].headers['If-None-Match']).toBe('"same"')
      expect(
        new ProviderDbLoader().getModel('zhipuai', 'glm-5.3')?.extra_capabilities?.reasoning
          ?.effort_options
      ).toEqual(['low', 'high', 'max'])
    }
  )

  it('keeps manual refresh available while privacy mode is enabled', async () => {
    writeCachedDb(createAggregate(['openai']))

    const refreshedAggregate = createAggregate(['openai', 'anthropic'])
    const fetchMock = vi.fn().mockResolvedValue({
      status: 200,
      ok: true,
      headers: {
        get: vi.fn().mockReturnValue('"etag-privacy"')
      },
      text: vi.fn().mockResolvedValue(JSON.stringify(refreshedAggregate))
    })
    vi.stubGlobal('fetch', fetchMock)

    const ProviderDbLoader = await importLoader()
    const loader = new ProviderDbLoader()
    loader.setPrivacyModeResolver(() => true)

    const result = await loader.refreshIfNeeded(true)

    expect(result.status).toBe('updated')
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(loader.getDb()?.providers).toHaveProperty('anthropic')
  })
})
