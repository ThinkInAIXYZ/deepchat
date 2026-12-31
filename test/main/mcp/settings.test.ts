import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const mockStores = vi.hoisted(() => new Map<string, Record<string, any>>())

const clone = <T>(value: T): T => {
  const cloneFn = (globalThis as typeof globalThis & { structuredClone?: (value: T) => T })
    .structuredClone

  if (typeof cloneFn === 'function') {
    return cloneFn(value)
  }

  return JSON.parse(JSON.stringify(value)) as T
}

vi.mock('electron-store', () => ({
  default: class MockElectronStore {
    private readonly data: Record<string, any>

    constructor(options: { name: string; defaults?: Record<string, any> }) {
      if (!mockStores.has(options.name)) {
        mockStores.set(options.name, clone(options.defaults ?? {}))
      }
      this.data = mockStores.get(options.name)!
    }

    get(key: string) {
      return this.data[key]
    }

    set(key: string | Record<string, any>, value?: any) {
      if (typeof key === 'string') {
        this.data[key] = value
      } else {
        Object.assign(this.data, key)
      }
    }

    delete(key: string) {
      delete this.data[key]
    }

    has(key: string) {
      return key in this.data
    }
  }
}))

const originalPlatform = Object.getOwnPropertyDescriptor(process, 'platform')

const setPlatform = (platform: string) => {
  Object.defineProperty(process, 'platform', {
    configurable: true,
    value: platform
  })
}

const loadHelper = async (platform: string) => {
  vi.resetModules()
  setPlatform(platform)
  return await import('@/mcp/settings')
}

const createKnowledgeConfig = (id: string, description = id) => ({
  id,
  description,
  embedding: {
    providerId: 'openai',
    modelId: 'text-embedding-3-small'
  },
  dimensions: 1536,
  normalized: true,
  fragmentsNumber: 6,
  enabled: true
})

const LOOPLING_BETA_8_DESCRIPTION =
  'loopling MCP: make AI video clips, or order a finished short film. Sign in with your loopling account in the browser (OAuth); no API key needed. A clip is quoted first and charged to your prepaid clip balance; clip_make is the only tool that spends. Films are paid for on a page in your own browser. Docs: https://github.com/loopling-ai/loopling-plugins/tree/main/mcp'

describe('McpSettings', () => {
  beforeEach(() => {
    mockStores.clear()
  })

  afterEach(() => {
    vi.clearAllMocks()
    if (originalPlatform) {
      Object.defineProperty(process, 'platform', originalPlatform)
    }
  })

  it('retires persisted in-memory artifacts without removing external servers', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const store = (helper as any).mcpStore
    expect(store.get('mcpServers').Artifacts).toBeUndefined()
    store.set('mcpServers', {
      Artifacts: { type: 'inmemory', command: 'artifacts', enabled: true, args: [], env: {} },
      imageServer: { type: 'inmemory', command: 'image', enabled: true, args: [], env: {} },
      renamed: { type: 'inmemory', command: 'artifacts', enabled: true, args: [], env: {} },
      external: { type: 'stdio', command: 'artifacts', enabled: true, args: [], env: {} }
    })
    store.set('defaultServers', ['Artifacts'])
    const servers = await helper.getMcpServers()
    expect(servers.Artifacts).toBeUndefined()
    expect(servers.imageServer).toBeUndefined()
    expect(servers.renamed).toBeUndefined()
    expect(servers.external.command).toBe('artifacts')
    expect(store.get('mcpServers').Artifacts).toBeUndefined()
    expect((await helper.getMcpServers()).Artifacts).toBeUndefined()
  })

  it('keeps HTTP servers named after retired built-in services', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    const names = [
      'imageServer',
      'powerpack',
      'deepchat-inmemory/meeting-server',
      'deepchat/computer-use'
    ]
    const external = {
      type: 'http' as const,
      command: '',
      args: [],
      env: {},
      descriptions: 'Docs',
      icons: '',
      enabled: true,
      baseUrl: 'https://docs.invalid'
    }
    for (const name of names) await settings.addMcpServer(name, external)

    const servers = await settings.getMcpServers()
    for (const name of names) expect(servers[name]).toMatchObject(external)
  })

  it.each(['imageServer', 'powerpack', 'deepchat-inmemory/meeting-server'])(
    'removes %s stdio entries with a malformed command',
    async (name) => {
      const { McpSettings } = await loadHelper('darwin')
      const settings = new McpSettings()
      const store = (settings as any).mcpStore
      const server = { type: 'stdio', args: [], env: {}, enabled: true }
      store.set('mcpServers', {
        [name]: { ...server, command: {} },
        demo: { ...server, command: 'demo' }
      })

      const servers = await settings.getMcpServers()
      expect(servers[name]).toBeUndefined()
      expect(store.get('mcpServers')[name]).toBeUndefined()
      expect(servers.demo).toMatchObject({ command: 'demo' })
    }
  )

  it('updates Router credentials through one fallback store write', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const servers = {
      router: {
        command: '',
        args: [],
        env: {},
        type: 'http' as const,
        enabled: true,
        customHeaders: {
          Authorization: 'Bearer router-key'
        }
      }
    }

    helper.setRouterApiKeyAndServers('router-key', servers)

    expect(helper.getRouterApiKey()).toBe('router-key')
    await expect(helper.getMcpServers()).resolves.toEqual(
      expect.objectContaining({
        router: expect.objectContaining({
          customHeaders: {
            Authorization: 'Bearer router-key'
          }
        })
      })
    )
  })

  const demoCommand = '/Applications/DeepChat Computer Use.app/Contents/MacOS/cua-driver'
  it.each([demoCommand, {}, 123, null])('cleans up Computer Use command %j', async (command) => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore
    const legacyServer = {
      command,
      args: ['mcp'],
      env: {},
      descriptions: 'Computer Use',
      icons: 'computer-use',
      autoApprove: [],
      disable: false,
      type: 'stdio',
      enabled: true
    }

    mcpStore.set('mcpServers', {
      'deepchat/computer-use': legacyServer,
      demo: {
        command: 'demo',
        args: [],
        env: {},
        descriptions: 'Demo',
        icons: 'D',
        autoApprove: [],
        disable: false,
        type: 'stdio',
        enabled: true
      }
    })
    mcpStore.set('removedBuiltInServers', ['deepchat/computer-use', 'demo'])

    const servers = await helper.getMcpServers()

    expect(servers['deepchat/computer-use']).toBeUndefined()
    expect(mcpStore.get('mcpServers')['deepchat/computer-use']).toBeUndefined()
    expect(servers.demo).toBeDefined()
    expect(servers.demo).not.toHaveProperty('autoApprove')
    expect(mcpStore.get('removedBuiltInServers')).toEqual(['demo'])

    await helper.addMcpServer('deepchat/computer-use', {
      ...legacyServer,
      type: 'stdio',
      command: 'node',
      args: ['custom.js']
    })
    expect((await helper.getMcpServers())['deepchat/computer-use']).toMatchObject({
      command: 'node',
      args: ['custom.js']
    })
  })

  it('adds the disabled WebRouter preset with a Python 3.11+ uvx interpreter', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.webrouter).toMatchObject({
      type: 'stdio',
      command: 'uvx',
      args: ['--python', '>=3.11', '--from', 'webrouter[mcp]', 'web-router-mcp'],
      env: {},
      enabled: false
    })
  })

  it('adds the disabled Grades.com preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.grades).toMatchObject({
      type: 'http',
      baseUrl: 'https://mcp.grades.com/mcp',
      enabled: false
    })
    expect(servers.grades.customHeaders).toBeUndefined()
  })

  it('adds the disabled TranscriptFetch preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.transcriptfetch).toMatchObject({
      type: 'http',
      baseUrl: 'https://transcriptfetch.com/mcp',
      enabled: false
    })
    expect(servers.transcriptfetch.customHeaders).toBeUndefined()
  })

  it('shows the privacy warning first on the disabled Health Vietnam preset', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const servers = await new McpSettings().getMcpServers()
    expect(servers.healthVietnam).toMatchObject({
      type: 'http',
      baseUrl: 'https://healthvietnam.com/mcp',
      enabled: false,
      descriptions: expect.stringMatching(/^Do not send patient data\./)
    })
  })

  it('adds the disabled Mint Free 3D Models preset without credentials for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers['mint-free-3d-models']).toMatchObject({
      type: 'http',
      baseUrl: 'https://mcp.mint.gg/mcp/library',
      enabled: false
    })
    expect(servers['mint-free-3d-models'].customHeaders).toBeUndefined()
  })

  it('adds the disabled Prefectures Japan Trip preset without credentials for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers['prefectures-japan-trip']).toMatchObject({
      type: 'http',
      baseUrl: 'https://www.prefecturestea.com/mcp/japan-trip',
      enabled: false
    })
    expect(servers['prefectures-japan-trip'].customHeaders).toBeUndefined()
  })

  it('adds the disabled Wireseal Docs preset without credentials for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers['wireseal-docs']).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.wireseal.dev/docs/mcp',
      enabled: false
    })
    expect(servers['wireseal-docs'].customHeaders).toBeUndefined()
  })

  it('adds the disabled FeedMCP preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.feedmcp).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.feedmcp.com/mcp/login',
      enabled: false
    })
    expect(servers.feedmcp.customHeaders).toBeUndefined()
  })

  it('adds the disabled AskPull preset with an API key placeholder', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.askpull).toMatchObject({
      type: 'http',
      baseUrl: 'https://mcp.askpull.app/mcp',
      customHeaders: { Authorization: 'Bearer YOUR_ASKPULL_API_KEY' },
      enabled: false
    })
  })

  it('adds the disabled Taskade preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.taskade).toMatchObject({
      type: 'http',
      baseUrl: 'https://www.taskade.com/mcp',
      enabled: false
    })
    expect(servers.taskade.customHeaders).toBeUndefined()
  })

  it('adds the disabled Roam preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers['roam-virtual-office']).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.ro.am/mcp',
      enabled: false
    })
    expect(servers['roam-virtual-office'].customHeaders).toBeUndefined()
  })

  it('adds the disabled Postey preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.postey).toMatchObject({
      type: 'http',
      baseUrl: 'https://mcp.postey.ai/mcp',
      enabled: false
    })
    expect(servers.postey.customHeaders).toBeUndefined()
  })

  it('adds the disabled loopling preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.loopling).toMatchObject({
      type: 'http',
      baseUrl: 'https://loopling.ai/mcp',
      enabled: false
    })
    expect(servers.loopling.customHeaders).toBeUndefined()
  })

  it('adds the disabled HypePaper preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.hypepaper).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.hypepaper.app/api/v1/mcp/oauth',
      enabled: false
    })
    expect(servers.hypepaper.customHeaders).toBeUndefined()
  })

  it('adds the disabled MCPEmails preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.mcpemails).toMatchObject({
      type: 'http',
      baseUrl: 'https://mcpemails.com/api/mcp',
      enabled: false
    })
    expect(servers.mcpemails.customHeaders).toBeUndefined()
  })

  it('adds the disabled MartLLM preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.martllm).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.martllm.com/mcp/connect',
      enabled: false
    })
    expect(servers.martllm.customHeaders).toBeUndefined()
  })

  it('adds the disabled SupaBird preset with browser sign-in for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.supabird).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.supabird.io/mcp',
      enabled: false
    })
    expect(servers.supabird.customHeaders).toBeUndefined()
  })

  it('adds the disabled OpenAgentForum read-only HTTP preset for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers.openagentforum).toMatchObject({
      type: 'http',
      baseUrl: 'https://openagentforum.com/mcp',
      enabled: false
    })
    expect(servers.openagentforum.customHeaders).toBeUndefined()
  })

  it('adds the disabled battle.training HTTP preset for existing users', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers['battle-training']).toMatchObject({
      type: 'http',
      baseUrl: 'https://api.battle.training/mcp',
      enabled: false
    })
    expect(servers['battle-training'].customHeaders).toBeUndefined()
  })

  it('adds the disabled Claude-Mem preset with pinned npx stdio arguments', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    mcpStore.set('mcpServers', {})

    const servers = await helper.getMcpServers()

    expect(servers['claude-mem']).toMatchObject({
      type: 'stdio',
      command: 'npx',
      args: ['-y', 'claude-mem@17.18.1', 'mcp'],
      env: {},
      enabled: false
    })
  })

  it('keeps Worker Planner opt-in and respects existing settings', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const name = 'primitive-worker-planner'

    expect((await helper.getMcpServers())[name].enabled).toBe(false)

    await helper.setMcpServers({})
    const preset = (await helper.getMcpServers())[name]
    expect(preset).toMatchObject({
      type: 'stdio',
      command: 'npx',
      args: [
        '--workspaces=false',
        '--ignore-scripts',
        '--engine-strict',
        '--yes',
        '@primitivesystemsdev/first-worker@0.66.1',
        '--mcp'
      ],
      enabled: false
    })
    expect(preset.env).toEqual({})

    const manual = { ...preset, command: 'node', args: ['planner.mjs'], enabled: true }
    await helper.setMcpServers({ [name]: manual })
    expect((await helper.getMcpServers())[name]).toMatchObject({
      command: manual.command,
      args: manual.args,
      enabled: true
    })

    await helper.removeMcpServer(name)
    expect((await helper.getMcpServers())[name]).toBeUndefined()
  })

  it('adds the disabled Revenue Scout preset with only read permissions', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore

    const expectReadOnlyPreset = async (): Promise<void> => {
      const servers = await helper.getMcpServers()
      expect(servers['revenue-scout']).toMatchObject({
        type: 'http',
        baseUrl: 'https://revenuescout.ai/api/mcp',
        enabled: false,
        authorization: { mode: 'interactive', scopes: ['evidence:read', 'leads:read'] }
      })
    }

    await expectReadOnlyPreset()
    mcpStore.set('mcpServers', {})
    await expectReadOnlyPreset()
  })

  it('keeps an upgraded WebRouter server enabled with its environment', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore
    const stored = (await helper.getMcpServers()).webrouter

    mcpStore.set('mcpServers', {
      webrouter: { ...stored, enabled: true, env: { TAVILY_API_KEY: 'configured' } }
    })

    const servers = await helper.getMcpServers()

    expect(servers.webrouter).toMatchObject({
      command: 'uvx',
      env: { TAVILY_API_KEY: 'configured' },
      enabled: true
    })
  })

  it.each(['makersmcp@0.2.8', 'makersmcp@0.2.9', 'makersmcp@0.2.10'])(
    'moves the stock MakersMCP entry of a beta to the current version: %s',
    async (pin) => {
      const { McpSettings } = await loadHelper('darwin')
      const settings = new McpSettings()
      const store = (settings as any).mcpStore
      const preset = (await settings.getMcpServers()).makersmcp
      const saved = {
        ...preset,
        args: ['-y', pin],
        env: { MAKERSMCP_OUT: '~/Desktop/kits' },
        enabled: true
      }
      store.set('mcpServers', { makersmcp: saved })

      settings.onUpgrade('1.2.1-beta.4')

      expect(preset.args).not.toEqual(saved.args)
      expect((await settings.getMcpServers()).makersmcp).toEqual({
        ...saved,
        args: preset.args,
        configGeneration: preset.configGeneration! + 1
      })
    }
  )

  it.each([
    { command: 'bunx', args: ['-y', 'makersmcp@0.2.8'] },
    { command: 'npx', args: ['-y', 'makersmcp@0.2.7'] },
    { command: 'npx', args: ['-y', 'makersmcp@0.2.8', '--custom'] }
  ])('keeps a customized MakersMCP entry on upgrade: $command $args', async (custom) => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    const store = (settings as any).mcpStore
    const preset = (await settings.getMcpServers()).makersmcp
    store.set('mcpServers', { makersmcp: { ...preset, ...custom } })

    settings.onUpgrade('1.2.1-beta.4')

    expect((await settings.getMcpServers()).makersmcp).toMatchObject(custom)
  })

  it('does not bring a removed MakersMCP preset back on upgrade', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    await settings.removeMcpServer('makersmcp')

    settings.onUpgrade('1.2.1-beta.4')

    expect((await settings.getMcpServers()).makersmcp).toBeUndefined()
  })

  it('gives a stock loopling entry of beta.8 the current description and changes nothing else', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    const store = (settings as any).mcpStore
    const preset = (await settings.getMcpServers()).loopling
    const saved = {
      ...preset,
      descriptions: LOOPLING_BETA_8_DESCRIPTION,
      customHeaders: { 'X-Team': 'studio' },
      enabled: true
    }
    store.set('mcpServers', { loopling: saved })

    const refreshed = { ...saved, descriptions: preset.descriptions }
    expect(refreshed).not.toEqual(saved)
    expect((await settings.getMcpServers()).loopling).toEqual(refreshed)
    expect(store.get('mcpServers').loopling).toEqual(refreshed)
  })

  it('returns the refreshed loopling description when saving it fails and saves it on the next read', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    const store = (settings as any).mcpStore
    const current = await settings.getMcpServers()
    const saved = {
      ...current,
      loopling: { ...current.loopling, descriptions: LOOPLING_BETA_8_DESCRIPTION }
    }
    store.set('mcpServers', saved)
    vi.spyOn(store, 'set').mockImplementationOnce(() => {
      throw new Error('SQLITE_BUSY')
    })

    expect(await settings.getMcpServers()).toEqual(current)
    expect(store.get('mcpServers')).toEqual(saved)
    expect(await settings.getMcpServers()).toEqual(current)
    expect(store.get('mcpServers')).toEqual(current)
  })

  it('still reports a failed save when more than the loopling description changed', async () => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    const store = (settings as any).mcpStore
    const { loopling } = await settings.getMcpServers()
    store.set('mcpServers', {
      loopling: { ...loopling, descriptions: LOOPLING_BETA_8_DESCRIPTION }
    })
    vi.spyOn(store, 'set').mockImplementationOnce(() => {
      throw new Error('SQLITE_BUSY')
    })

    await expect(settings.getMcpServers()).rejects.toThrow('SQLITE_BUSY')
  })

  it.each([
    ['an edited description', { descriptions: `${LOOPLING_BETA_8_DESCRIPTION} Ask me first.` }],
    [
      'another endpoint',
      { descriptions: LOOPLING_BETA_8_DESCRIPTION, baseUrl: 'https://mcp.example.com/mcp' }
    ]
  ])('keeps the saved text of a loopling entry with %s', async (_, custom) => {
    const { McpSettings } = await loadHelper('darwin')
    const settings = new McpSettings()
    const store = (settings as any).mcpStore
    const preset = (await settings.getMcpServers()).loopling
    store.set('mcpServers', { loopling: { ...preset, ...custom } })

    expect((await settings.getMcpServers()).loopling).toMatchObject(custom)
  })

  it('migrates legacy builtin knowledge configs out of MCP env', async () => {
    const { McpSettings } = await loadHelper('win32')
    const helper = new McpSettings()
    const mcpStore = (helper as any).mcpStore
    const legacyConfig = createKnowledgeConfig('legacy-knowledge', 'Legacy config')
    const realConfig = createKnowledgeConfig('real-knowledge', 'Real config')

    mcpStore.set('mcpServers', {
      builtinKnowledge: {
        ...(mcpStore.get('mcpServers').builtinKnowledge ?? {}),
        env: {
          configs: [legacyConfig]
        }
      }
    })

    const configs = helper.migrateBuiltinKnowledgeConfigsFromEnv([realConfig])

    expect(configs).toEqual([realConfig, legacyConfig])
    expect(mcpStore.get('mcpServers').builtinKnowledge.env).toEqual({})
  })
})
