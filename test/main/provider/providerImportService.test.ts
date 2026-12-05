import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ProviderImportService } from '../../../src/main/provider/providerImportService'
import { ModelType } from '../../../src/shared/model'
import type { LLM_PROVIDER } from '@shared/types/provider'

const mockSqlite = vi.hoisted(() => ({
  rowsByPath: new Map<string, Record<string, unknown>[]>()
}))

vi.mock('node:fs', async () => {
  const actual = await vi.importActual<typeof import('node:fs')>('node:fs')
  return {
    ...actual,
    default: actual
  }
})

vi.mock('better-sqlite3-multiple-ciphers', () => {
  class MockDatabase {
    private readonly dbPath: string

    constructor(dbPath: string) {
      this.dbPath = dbPath
      if (!mockSqlite.rowsByPath.has(dbPath)) {
        throw new Error(`Mock SQLite database is not registered: ${dbPath}`)
      }
    }

    prepare(sql: string) {
      if (sql.includes('sqlite_master')) {
        return {
          get: () => ({ name: 'providers' })
        }
      }

      if (sql.includes('FROM providers')) {
        return {
          all: (...appTypes: string[]) => {
            const rows = mockSqlite.rowsByPath.get(this.dbPath) ?? []
            const allowed = new Set(appTypes)
            return rows.filter((row) => allowed.size === 0 || allowed.has(String(row.app_type)))
          }
        }
      }

      throw new Error(`Unexpected SQLite query: ${sql}`)
    }

    close() {}
  }

  return {
    default: MockDatabase
  }
})

const writeFile = (filePath: string, content: string) => {
  mkdirSync(path.dirname(filePath), { recursive: true })
  writeFileSync(filePath, content)
}

const createCcSwitchDb = (
  dbPath: string,
  rows: Array<{
    id: string
    appType: string
    name: string
    settingsConfig: Record<string, unknown>
    meta?: Record<string, unknown>
  }>
) => {
  mkdirSync(path.dirname(dbPath), { recursive: true })
  writeFileSync(dbPath, 'mock sqlite database')
  mockSqlite.rowsByPath.set(
    dbPath,
    rows.map((row) => ({
      id: row.id,
      app_type: row.appType,
      name: row.name,
      settings_config: JSON.stringify(row.settingsConfig),
      meta: JSON.stringify(row.meta ?? {})
    }))
  )
}

const writeCherryStudioConfig = (homeDir: string, appDataPath: unknown) => {
  writeFile(path.join(homeDir, '.cherrystudio/config/config.json'), JSON.stringify({ appDataPath }))
}

const createCherryStudioLevelDb = async (
  dbPath: string,
  providers: Array<{
    id: string
    name: string
    type: string
    apiKey?: string
    apiHost?: string
    baseUrl?: string
    models?: unknown[]
  }>
) => {
  mkdirSync(dbPath, { recursive: true })
  const { Level } = await import('level')
  const db = new Level(dbPath, {
    keyEncoding: 'buffer',
    valueEncoding: 'buffer'
  } as any)
  await db.open()
  await db.put(
    Buffer.from('persist:cherry-studio'),
    Buffer.from(
      JSON.stringify({
        llm: JSON.stringify({
          providers
        })
      })
    )
  )
  await db.close()
}

const createHome = () => mkdtempSync(path.join(tmpdir(), 'deepchat-provider-import-'))

const createProviderSettings = (initialProviders?: LLM_PROVIDER[]) => {
  let providers: LLM_PROVIDER[] =
    initialProviders ??
    ([
      {
        id: 'openai',
        name: 'OpenAI',
        apiType: 'openai',
        apiKey: '',
        baseUrl: 'https://api.openai.com/v1',
        enable: false
      },
      {
        id: 'deepseek',
        name: 'DeepSeek',
        apiType: 'deepseek',
        apiKey: '',
        baseUrl: 'https://api.deepseek.com/v1',
        enable: false
      }
    ] as LLM_PROVIDER[])

  const defaults = providers.map((provider) => ({ ...provider }))

  return {
    getProviders: vi.fn(() => providers),
    getDefaultProviders: vi.fn(() => defaults),
    updateProvidersBatch: vi.fn((input: { providers: LLM_PROVIDER[] }) => {
      providers = input.providers
    }),
    addCustomModel: vi.fn(),
    getCurrentProviders: () => providers
  }
}

describe('ProviderImportService', () => {
  let homeDir = ''

  afterEach(() => {
    mockSqlite.rowsByPath.clear()
    vi.unstubAllEnvs()
    if (homeDir) {
      rmSync(homeDir, { recursive: true, force: true })
      homeDir = ''
    }
  })

  it('scans Windows APPDATA and user profile paths', async () => {
    homeDir = createHome()
    const appDataDir = path.join(homeDir, 'AppData', 'Roaming')
    writeFile(path.join(appDataDir, 'alma/chat_threads.db'), 'not a sqlite database')
    writeFile(
      path.join(homeDir, '.hermes/config.yaml'),
      [
        'llm:',
        '  providers:',
        '    - id: windows-openai',
        '      name: Windows OpenAI',
        '      type: openai-compatible',
        '      apiKey: sk-windows',
        '      baseUrl: https://windows.example.com/v1'
      ].join('\n')
    )
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)

    const providerSettings = createProviderSettings()
    const service = new ProviderImportService(providerSettings as any, {
      homeDir,
      platform: 'win32',
      appDataDir
    })

    const result = await service.scan()

    expect(result.sources.find((source) => source.id === 'alma')).toMatchObject({
      status: 'error',
      configPath: '%APPDATA%\\alma\\chat_threads.db'
    })
    expect(result.sources.find((source) => source.id === 'cherry-studio')).toMatchObject({
      status: 'not_found',
      configPath: '%APPDATA%\\CherryStudio\\Local Storage\\leveldb'
    })
    expect(result.sources.find((source) => source.id === 'hermes')).toMatchObject({
      status: 'found',
      configPath: '%USERPROFILE%\\.hermes\\config.yaml',
      providerCount: 1,
      selectable: true
    })
    expect(result.providers).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          sourceId: 'hermes',
          sourceProviderId: 'windows-openai',
          targetKind: 'custom',
          targetProviderId: 'hermes_windows-openai'
        })
      ])
    )
    expect(warnSpy).toHaveBeenCalled()

    warnSpy.mockRestore()
  })

  it('scans Hermes and OpenClaw configs and maps builtin and custom providers', async () => {
    homeDir = createHome()
    writeFile(
      path.join(homeDir, '.hermes/config.yaml'),
      [
        'llm:',
        '  providers:',
        '    - id: openai',
        '      name: OpenAI',
        '      type: openai',
        '      apiKey: sk-openai',
        '      baseUrl: https://api.openai.com/v1',
        '      models:',
        '        - id: gpt-4o',
        '          name: GPT-4o',
        '    - id: custom-one',
        '      name: Team Gateway',
        '      type: openai-compatible',
        '      apiKey: sk-custom',
        '      baseUrl: https://gateway.example.com/v1'
      ].join('\n')
    )
    writeFile(
      path.join(homeDir, '.openclaw/gateway.yaml'),
      [
        'providers:',
        '  - id: deepseek',
        '    name: DeepSeek',
        '    type: deepseek',
        '    apiKey: sk-deepseek',
        '    baseUrl: https://api.deepseek.com/v1'
      ].join('\n')
    )

    const providerSettings = createProviderSettings()
    const service = new ProviderImportService(providerSettings as any, {
      homeDir,
      platform: 'darwin'
    })

    const result = await service.scan()

    expect(result.sources.find((source) => source.id === 'hermes')).toMatchObject({
      status: 'found',
      providerCount: 2,
      selectable: true,
      defaultSelected: true
    })
    expect(result.sources.find((source) => source.id === 'openclaw')).toMatchObject({
      status: 'found',
      providerCount: 1,
      selectable: true,
      defaultSelected: true
    })
    expect(result.providers).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          sourceId: 'hermes',
          sourceProviderId: 'openai',
          targetKind: 'builtin',
          targetProviderId: 'openai',
          defaultSelected: true,
          modelPreview: ['GPT-4o']
        }),
        expect.objectContaining({
          sourceId: 'hermes',
          sourceProviderId: 'custom-one',
          targetKind: 'custom',
          targetProviderId: 'hermes_custom-one',
          defaultSelected: true
        }),
        expect.objectContaining({
          sourceId: 'openclaw',
          sourceProviderId: 'deepseek',
          targetKind: 'builtin',
          targetProviderId: 'deepseek',
          defaultSelected: true
        })
      ])
    )
  })

  it('hides missing-key providers and maps unknown key-url providers to custom', async () => {
    homeDir = createHome()
    writeFile(
      path.join(homeDir, '.hermes/config.yaml'),
      [
        'llm:',
        '  providers:',
        '    - id: deepseek',
        '      name: DeepSeek',
        '      type: deepseek',
        '      baseUrl: https://api.deepseek.com/v1',
        '    - id: legacy-only',
        '      name: Legacy Only',
        '      type: legacy-wire',
        '      apiKey: sk-legacy',
        '      baseUrl: https://legacy.example.com',
        '    - id: credential-only',
        '      name: Credential Only',
        '      type: legacy-wire',
        '      apiKey: sk-token'
      ].join('\n')
    )

    const providerSettings = createProviderSettings()
    const service = new ProviderImportService(providerSettings as any, {
      homeDir,
      platform: 'darwin'
    })

    const result = await service.scan()

    expect(result.sources.find((source) => source.id === 'hermes')).toMatchObject({
      status: 'found',
      providerCount: 2,
      selectable: true,
      defaultSelected: true
    })
    expect(result.providers).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          sourceProviderId: 'legacy-only',
          targetKind: 'custom',
          targetProviderId: 'hermes_legacy-only',
          targetApiType: 'openai-completions',
          selectable: true,
          defaultSelected: true,
          warnings: []
        }),
        expect.objectContaining({
          sourceProviderId: 'credential-only',
          targetKind: 'unsupported',
          selectable: false,
          defaultSelected: false,
          warnings: ['unsupported_provider']
        })
      ])
    )
    expect(result.providers).not.toEqual(
      expect.arrayContaining([expect.objectContaining({ sourceProviderId: 'deepseek' })])
    )
  })

  it.each(['jev', 'workers-ai'] as const)(
    'tags imported models as judgment models when the target api type is %s',
    async (targetApiType) => {
      // Imported sources carry no model type, and the picker filters read "no type" as "not a
      // judgment model" — so an untagged import would land in every chat picker and fail only at
      // request time.
      homeDir = createHome()
      writeFile(
        path.join(homeDir, '.hermes/config.yaml'),
        [
          'llm:',
          '  providers:',
          '    - id: judge-plan',
          '      name: Judge Plan',
          '      type: vendor-judge',
          '      apiKey: sk-judge',
          '      baseUrl: https://api.judge.example.com',
          '      models:',
          '        - id: jev-1.13.0',
          '          name: Jev 1.13.0'
        ].join('\n')
      )

      const providerSettings = createProviderSettings()
      const service = new ProviderImportService(providerSettings as any, {
        homeDir,
        platform: 'darwin'
      })
      const scan = await service.scan()
      const provider = scan.providers[0]

      service.apply({
        sessionId: scan.sessionId,
        selections: [
          {
            sourceId: 'hermes',
            providerIds: [provider.id],
            providerOptions: {
              [provider.id]: {
                targetApiType
              }
            }
          }
        ]
      })

      // Imported models land in the custom-model store, which `getModels()` merges into the catalog.
      expect(providerSettings.addCustomModel).toHaveBeenCalledWith(
        expect.any(String),
        expect.objectContaining({ id: 'jev-1.13.0', type: ModelType.Judgment })
      )
    }
  )

  it('scans CC Switch non-Codex providers and hides empty or Codex rows', async () => {
    homeDir = createHome()
    createCcSwitchDb(path.join(homeDir, '.cc-switch/cc-switch.db'), [
      {
        id: 'claude-official',
        appType: 'claude',
        name: 'Claude Official',
        settingsConfig: { env: {} }
      },
      {
        id: 'deepseek',
        appType: 'claude',
        name: 'DeepSeek',
        settingsConfig: {
          env: {
            ANTHROPIC_BASE_URL: 'https://api.deepseek.com/anthropic',
            ANTHROPIC_AUTH_TOKEN: 'sk-deepseek',
            ANTHROPIC_MODEL: 'deepseek-v4-pro'
          }
        }
      },
      {
        id: 'minimax-en',
        appType: 'claude-desktop',
        name: 'MiniMax en',
        settingsConfig: {
          env: {
            ANTHROPIC_BASE_URL: 'https://api.minimax.io/anthropic',
            ANTHROPIC_API_KEY: 'sk-minimax',
            ANTHROPIC_MODEL: 'MiniMax-M2.7'
          }
        },
        meta: {
          claudeDesktopModelRoutes: {
            sonnet: {
              model: 'MiniMax-M2.7'
            }
          }
        }
      },
      {
        id: 'gemini-native',
        appType: 'gemini',
        name: 'Gemini Native',
        settingsConfig: {
          env: {
            GEMINI_API_KEY: 'sk-gemini',
            GOOGLE_GEMINI_BASE_URL: 'https://generativelanguage.googleapis.com',
            GEMINI_MODEL: 'gemini-3-pro'
          }
        }
      },
      {
        id: 'opencode-gateway',
        appType: 'opencode',
        name: 'OpenCode Gateway',
        settingsConfig: {
          npm: '@ai-sdk/openai-compatible',
          options: {
            apiKey: 'sk-opencode',
            baseURL: 'https://opencode.example.com/v1'
          },
          models: {
            'gpt-5.4': { name: 'GPT-5.4' }
          }
        }
      },
      {
        id: 'openclaw-gateway',
        appType: 'openclaw',
        name: 'OpenClaw Gateway',
        settingsConfig: {
          apiKey: 'sk-openclaw',
          baseUrl: 'https://openclaw.example.com/v1',
          api: 'openai-responses',
          models: [{ id: 'gpt-5.4', name: 'GPT-5.4' }]
        }
      },
      {
        id: 'hermes-gateway',
        appType: 'hermes',
        name: 'Hermes Gateway',
        settingsConfig: {
          api_key: 'sk-hermes',
          base_url: 'https://hermes.example.com/v1',
          api_mode: 'anthropic_messages',
          models: {
            'claude-sonnet': { name: 'Claude Sonnet' }
          }
        }
      },
      {
        id: 'codex-gateway',
        appType: 'codex',
        name: 'Codex Gateway',
        settingsConfig: {
          auth: { OPENAI_API_KEY: 'sk-codex' },
          config: 'model = "gpt-5.4"'
        }
      }
    ])

    const providerSettings = createProviderSettings([
      {
        id: 'openai',
        name: 'OpenAI',
        apiType: 'openai',
        apiKey: '',
        baseUrl: 'https://api.openai.com/v1',
        enable: false
      },
      {
        id: 'deepseek',
        name: 'DeepSeek',
        apiType: 'deepseek',
        apiKey: '',
        baseUrl: 'https://api.deepseek.com/v1',
        enable: false
      },
      {
        id: 'minimax',
        name: 'MiniMax',
        apiType: 'anthropic',
        apiKey: '',
        baseUrl: 'https://api.minimaxi.com/anthropic',
        enable: false
      },
      {
        id: 'gemini',
        name: 'Gemini',
        apiType: 'gemini',
        apiKey: '',
        baseUrl: 'https://generativelanguage.googleapis.com',
        enable: false
      }
    ] as LLM_PROVIDER[])
    const service = new ProviderImportService(providerSettings as any, {
      homeDir,
      platform: 'darwin'
    })

    const scan = await service.scan()

    expect(scan.sourceOrder[0]).toBe('cc-switch')
    expect(scan.sources.find((source) => source.id === 'cc-switch')).toMatchObject({
      status: 'found',
      configPath: '~/.cc-switch/cc-switch.db',
      providerCount: 6,
      selectable: true,
      defaultSelected: true
    })
    expect(scan.providers).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          sourceId: 'cc-switch',
          sourceProviderId: 'deepseek',
          targetKind: 'builtin',
          targetProviderId: 'deepseek',
          modelPreview: ['deepseek-v4-pro'],
          warnings: ['credential_only_import']
        }),
        expect.objectContaining({
          sourceId: 'cc-switch',
          sourceProviderId: 'minimax-en',
          targetKind: 'builtin',
          targetProviderId: 'minimax',
          targetApiType: 'anthropic',
          modelPreview: ['MiniMax-M2.7']
        }),
        expect.objectContaining({
          sourceId: 'cc-switch',
          sourceProviderId: 'gemini-native',
          targetKind: 'builtin',
          targetProviderId: 'gemini',
          targetApiType: 'gemini'
        }),
        expect.objectContaining({
          sourceId: 'cc-switch',
          sourceProviderId: 'opencode-gateway',
          targetKind: 'custom',
          targetProviderId: 'ccswitch_opencode-gateway',
          targetApiType: 'openai-completions',
          modelPreview: ['GPT-5.4']
        }),
        expect.objectContaining({
          sourceId: 'cc-switch',
          sourceProviderId: 'openclaw-gateway',
          targetKind: 'custom',
          targetApiType: 'openai-responses'
        }),
        expect.objectContaining({
          sourceId: 'cc-switch',
          sourceProviderId: 'hermes-gateway',
          targetKind: 'custom',
          targetApiType: 'anthropic',
          modelPreview: ['Claude Sonnet']
        })
      ])
    )
    expect(scan.providers).not.toEqual(
      expect.arrayContaining([
        expect.objectContaining({ sourceProviderId: 'claude-official' }),
        expect.objectContaining({ sourceProviderId: 'codex-gateway' })
      ])
    )
  })

  it('uses Cherry Studio custom data directory from app config', async () => {
    homeDir = createHome()
    const defaultCherryPath = path.join(
      homeDir,
      'Library/Application Support/CherryStudio/Local Storage/leveldb'
    )
    const customCherryDataDir = path.join(homeDir, 'Downloads/cherrydata')
    const customCherryPath = path.join(customCherryDataDir, 'Local Storage/leveldb')
    writeCherryStudioConfig(homeDir, [
      {
        executablePath: '/Applications/Cherry Studio.app/Contents/MacOS/Cherry Studio',
        dataPath: customCherryDataDir
      }
    ])
    await createCherryStudioLevelDb(defaultCherryPath, [
      {
        id: 'default-openai',
        name: 'Default OpenAI',
        type: 'openai',
        apiKey: 'sk-default',
        apiHost: 'https://api.openai.com/v1'
      }
    ])
    await createCherryStudioLevelDb(customCherryPath, [
      {
        id: 'ppio',
        name: 'PPIO',
        type: 'openai',
        apiKey: 'sk-ppio',
        apiHost: 'https://api.ppinfra.com/v3/openai',
        models: [{ id: 'deepseek-r1', name: 'DeepSeek R1' }]
      }
    ])

    const providerSettings = createProviderSettings([
      {
        id: 'ppio',
        name: 'PPIO',
        apiType: 'ppio',
        apiKey: '',
        baseUrl: 'https://api.ppinfra.com/v3/openai',
        enable: false
      } as LLM_PROVIDER
    ])
    const service = new ProviderImportService(providerSettings as any, {
      homeDir,
      platform: 'darwin'
    })

    const result = await service.scan()

    expect(result.sources.find((source) => source.id === 'cherry-studio')).toMatchObject({
      status: 'found',
      configPath: '~/Downloads/cherrydata/Local Storage/leveldb',
      providerCount: 1,
      selectable: true
    })
    expect(result.providers).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          sourceId: 'cherry-studio',
          sourceProviderId: 'ppio',
          targetKind: 'builtin',
          targetProviderId: 'ppio',
          modelPreview: ['DeepSeek R1']
        })
      ])
    )
    expect(result.providers).not.toEqual(
      expect.arrayContaining([expect.objectContaining({ sourceProviderId: 'default-openai' })])
    )
  })

  it('applies selected providers in source order and lets later sources overwrite earlier ones', async () => {
    homeDir = createHome()
    writeFile(
      path.join(homeDir, '.hermes/config.yaml'),
      [
        'llm:',
        '  providers:',
        '    - id: openai',
        '      name: OpenAI',
        '      type: openai',
        '      apiKey: sk-hermes',
        '      baseUrl: https://api.openai.com/v1'
      ].join('\n')
    )
    writeFile(
      path.join(homeDir, '.openclaw/gateway.yaml'),
      [
        'providers:',
        '  - id: openai',
        '    name: OpenAI',
        '    type: openai',
        '    apiKey: sk-openclaw',
        '    baseUrl: https://api.openai.com/v1'
      ].join('\n')
    )

    const providerSettings = createProviderSettings()
    const service = new ProviderImportService(providerSettings as any, {
      homeDir,
      platform: 'darwin'
    })
    const scan = await service.scan()
    const hermesProvider = scan.providers.find((provider) => provider.sourceId === 'hermes')!
    const openclawProvider = scan.providers.find((provider) => provider.sourceId === 'openclaw')!

    const result = service.apply({
      sessionId: scan.sessionId,
      selections: [
        { sourceId: 'hermes', providerIds: [hermesProvider.id] },
        { sourceId: 'openclaw', providerIds: [openclawProvider.id] }
      ]
    })

    expect(result.summary).toMatchObject({
      imported: 1,
      updated: 1,
      overwritten: 1
    })
    expect(result.results).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ id: hermesProvider.id, status: 'overwritten' }),
        expect.objectContaining({ id: openclawProvider.id, status: 'updated' })
      ])
    )
    expect(
      providerSettings.getCurrentProviders().find((provider) => provider.id === 'openai')
    ).toMatchObject({
      apiKey: 'sk-openclaw',
      enable: true
    })
  })
})
