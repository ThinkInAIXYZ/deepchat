import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const serverManagerMocks = vi.hoisted(() => ({
  startServer: vi.fn(),
  stopServer: vi.fn(),
  isServerRunning: vi.fn(),
  isServerActive: vi.fn(),
  getClient: vi.fn(),
  getServerLastError: vi.fn(),
  getRunningClients: vi.fn().mockResolvedValue([]),
  getActiveClients: vi.fn().mockResolvedValue([]),
  testNpmRegistrySpeed: vi.fn().mockResolvedValue('https://registry.npmjs.org/'),
  getNpmRegistry: vi.fn().mockReturnValue('https://registry.npmjs.org/'),
  updateNpmRegistryInBackground: vi.fn().mockResolvedValue(undefined),
  loadRegistryFromCache: vi.fn(),
  refreshNpmRegistry: vi.fn().mockResolvedValue('https://registry.npmjs.org/'),
  getUvRegistry: vi.fn().mockReturnValue(null)
}))

const toolManagerMocks = vi.hoisted(() => ({
  getAllToolDefinitions: vi.fn().mockResolvedValue([]),
  snapshotCachedToolDefinitions: vi.fn(() => ({ state: 'uninitialized' as const })),
  getRunningClients: vi.fn().mockResolvedValue([]),
  invalidateRegistry: vi.fn(),
  callTool: vi.fn()
}))

const publishDeepchatEventMock = vi.hoisted(() => vi.fn())
const semanticNotificationsMock = vi.hoisted(() => ({
  occur: vi.fn(),
  recover: vi.fn()
}))

vi.mock('../../../src/main/mcp/serverManager', () => ({
  ServerManager: vi.fn().mockImplementation(function ServerManager() {
    return {
      startServer: serverManagerMocks.startServer,
      stopServer: serverManagerMocks.stopServer,
      isServerRunning: serverManagerMocks.isServerRunning,
      isServerActive: serverManagerMocks.isServerActive,
      getClient: serverManagerMocks.getClient,
      getServerLastError: serverManagerMocks.getServerLastError,
      getRunningClients: serverManagerMocks.getRunningClients,
      getActiveClients: serverManagerMocks.getActiveClients,
      testNpmRegistrySpeed: serverManagerMocks.testNpmRegistrySpeed,
      getNpmRegistry: serverManagerMocks.getNpmRegistry,
      updateNpmRegistryInBackground: serverManagerMocks.updateNpmRegistryInBackground,
      loadRegistryFromCache: serverManagerMocks.loadRegistryFromCache,
      refreshNpmRegistry: serverManagerMocks.refreshNpmRegistry,
      getUvRegistry: serverManagerMocks.getUvRegistry
    }
  })
}))

vi.mock('../../../src/main/mcp/toolManager', () => ({
  ToolManager: vi.fn().mockImplementation(function ToolManager() {
    return {
      getAllToolDefinitions: toolManagerMocks.getAllToolDefinitions,
      snapshotCachedToolDefinitions: toolManagerMocks.snapshotCachedToolDefinitions,
      getRunningClients: toolManagerMocks.getRunningClients,
      invalidateRegistry: toolManagerMocks.invalidateRegistry,
      callTool: toolManagerMocks.callTool
    }
  })
}))

const childProcessRegistryMock = vi.hoisted(() => ({
  record: vi.fn(),
  clear: vi.fn(),
  reapStaleOnce: vi.fn().mockResolvedValue(null)
}))

vi.mock('@/agent/shared/process/childProcessRegistry', () => ({
  childProcessRegistry: childProcessRegistryMock
}))

import { McpService } from '../../../src/main/mcp'
import { ToolManager } from '../../../src/main/mcp/toolManager'
import type { CacheImageOptions } from '../../../src/main/platform/imageCache'

const installToolManagerMock = () => {
  vi.mocked(ToolManager).mockImplementation(function ToolManager() {
    return {
      getAllToolDefinitions: toolManagerMocks.getAllToolDefinitions,
      snapshotCachedToolDefinitions: toolManagerMocks.snapshotCachedToolDefinitions,
      getRunningClients: toolManagerMocks.getRunningClients,
      invalidateRegistry: toolManagerMocks.invalidateRegistry,
      callTool: toolManagerMocks.callTool
    } as never
  })
}

const createMcpService = (
  providerSettings: any,
  onRegistryChanged = vi.fn(),
  mcpApps?: {
    registry: { revokeByServer(serverId: string): void }
  },
  cacheImage?: (data: string, options?: CacheImageOptions) => Promise<string>,
  onInitializationFailed?: () => void
) =>
  new McpService(
    providerSettings,
    providerSettings,
    { getCustomPrompts: vi.fn().mockResolvedValue([]) },
    providerSettings,
    { isEnabled: () => providerSettings.privacyModeEnabled === true },
    vi.fn() as never,
    {} as never,
    onRegistryChanged,
    semanticNotificationsMock,
    publishDeepchatEventMock,
    cacheImage,
    undefined,
    undefined,
    mcpApps
      ? ({
          registry: mcpApps.registry,
          permissionBroker: {},
          getPermissionMode: vi.fn(),
          validateSource: vi.fn(),
          persistModelContext: vi.fn()
        } as never)
      : undefined,
    onInitializationFailed
  )

describe('McpService', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    installToolManagerMock()
    serverManagerMocks.startServer.mockResolvedValue(undefined)
    serverManagerMocks.stopServer.mockResolvedValue(undefined)
    serverManagerMocks.isServerRunning.mockReturnValue(false)
    serverManagerMocks.isServerActive.mockReturnValue(false)
    serverManagerMocks.getClient.mockReturnValue(undefined)
    serverManagerMocks.getServerLastError.mockReturnValue(undefined)
    serverManagerMocks.getRunningClients.mockResolvedValue([])
    serverManagerMocks.getActiveClients.mockResolvedValue([])
    serverManagerMocks.testNpmRegistrySpeed.mockResolvedValue('https://registry.npmjs.org/')
    serverManagerMocks.updateNpmRegistryInBackground.mockResolvedValue(undefined)
    serverManagerMocks.refreshNpmRegistry.mockResolvedValue('https://registry.npmjs.org/')
    toolManagerMocks.getAllToolDefinitions.mockResolvedValue([])
    toolManagerMocks.snapshotCachedToolDefinitions.mockReturnValue({ state: 'uninitialized' })
    toolManagerMocks.callTool.mockReset()
    childProcessRegistryMock.reapStaleOnce.mockResolvedValue(null)
  })

  afterEach(() => {
    vi.clearAllTimers()
    vi.useRealTimers()
  })

  it('reports only globally enabled regular servers selected by the Agent as expected', async () => {
    const providerSettings = createProviderSettings(
      true,
      false,
      {
        selected: { enabled: true },
        unselected: { enabled: true },
        disabled: { enabled: false }
      },
      ['selected', 'unselected']
    )
    const presenter = createMcpService(providerSettings)

    await presenter.snapshotCachedToolDefinitions({
      enabledServerIds: ['selected', 'disabled']
    })

    expect(toolManagerMocks.snapshotCachedToolDefinitions).toHaveBeenCalledWith({
      enabledTools: undefined,
      enabledServerIds: ['selected', 'disabled'],
      agentId: undefined,
      conversationId: undefined,
      includeRegularServers: true,
      expectedServerNames: ['selected']
    })
  })

  const createProviderSettings = (
    mcpEnabled: boolean,
    privacyModeEnabled = false,
    servers: Record<string, any> = {},
    enabledServers: string[] = []
  ) =>
    ({
      setMcpServerEnabled: vi.fn().mockResolvedValue(undefined),
      getMcpEnabled: vi.fn().mockResolvedValue(mcpEnabled),
      setMcpEnabled: vi.fn().mockResolvedValue(undefined),
      getMcpServers: vi.fn().mockResolvedValue(servers),
      getEnabledMcpServers: vi.fn().mockResolvedValue(enabledServers),
      addMcpServer: vi.fn().mockResolvedValue(undefined),
      privacyModeEnabled
    }) as any

  it('serializes concurrent adds so duplicate results remain truthful', async () => {
    const servers: Record<string, any> = {}
    const providerSettings = createProviderSettings(true)
    providerSettings.getMcpServers.mockImplementation(async () => ({ ...servers }))
    providerSettings.addMcpServer.mockImplementation(async (name: string, config: any) => {
      servers[name] = config
    })
    const presenter = createMcpService(providerSettings)
    const config = { type: 'stdio', command: 'node' } as const

    await expect(
      Promise.all([
        presenter.addMcpServer('shared-name', config),
        presenter.addMcpServer('shared-name', config)
      ])
    ).resolves.toEqual([{ status: 'added' }, { status: 'duplicate' }])

    expect(providerSettings.addMcpServer).toHaveBeenCalledOnce()
  })

  it('keeps existing manual and router servers when a market name collides', async () => {
    const servers: Record<string, unknown> = { docs: { baseUrl: 'https://manual.invalid' } }
    const settings = createProviderSettings(true, false, servers)
    settings.getRouterApiKey = () => 'fixture'
    settings.addMcpServer.mockImplementation(async (name: string, config: unknown) => {
      servers[name] = config
      return true
    })
    const presenter = createMcpService(settings)
    const fetchServer = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      Response.json({
        code: 0,
        data: { config_name: 'docs', server_url: 'https://catalog.invalid' }
      })
    )
    try {
      await expect(presenter.installMcpRouterServer('first')).resolves.toBe(false)
      expect(servers.docs).toEqual({ baseUrl: 'https://manual.invalid' })

      delete servers.docs
      await expect(presenter.installMcpRouterServer('first')).resolves.toBe(true)
      await expect(presenter.installMcpRouterServer('second')).resolves.toBe(false)
      expect(servers.docs).toMatchObject({ source: 'mcprouter', sourceId: 'first' })
    } finally {
      fetchServer.mockRestore()
    }
  })

  it('waits for orphan recovery but not hanging enabled servers during initialization', async () => {
    let finishRecovery!: () => void
    childProcessRegistryMock.reapStaleOnce.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishRecovery = resolve
        })
    )
    const providerSettings = createProviderSettings(
      true,
      false,
      {
        regular: { enabled: true },
        plugin: { enabled: true, source: 'plugin', ownerPluginId: 'com.deepchat.fixture' }
      },
      ['regular', 'plugin']
    )
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).serverManager = {
      startServer: serverManagerMocks.startServer,
      isServerActive: serverManagerMocks.isServerActive,
      testNpmRegistrySpeed: serverManagerMocks.testNpmRegistrySpeed,
      getNpmRegistry: serverManagerMocks.getNpmRegistry,
      updateNpmRegistryInBackground: serverManagerMocks.updateNpmRegistryInBackground
    }
    serverManagerMocks.startServer.mockImplementation(() => new Promise(() => {}))
    serverManagerMocks.isServerActive.mockReturnValue(true)

    const initialization = presenter.initialize()
    await vi.advanceTimersByTimeAsync(0)
    expect(serverManagerMocks.startServer).not.toHaveBeenCalled()
    finishRecovery()
    const result = Promise.race([
      initialization.then(() => 'initialized'),
      new Promise((resolve) => setTimeout(() => resolve('blocked'), 1))
    ])
    await vi.advanceTimersByTimeAsync(1)

    await expect(result).resolves.toBe('initialized')
    expect(serverManagerMocks.startServer).toHaveBeenCalledWith(
      'regular',
      expect.objectContaining({ onBackgroundConnected: expect.any(Function) })
    )
    expect(serverManagerMocks.startServer).toHaveBeenCalledTimes(1)
  })

  it('retains terminal startup diagnostics after a failed client becomes inactive', async () => {
    const serverId = '11111111-1111-4111-8111-111111111111'
    const providerSettings = createProviderSettings(true, false, {
      remote: {
        serverId,
        configGeneration: 1,
        bindingHash: 'remote-binding',
        type: 'http',
        baseUrl: 'https://mcp.example.com',
        command: '',
        args: [],
        env: {},
        enabled: true
      }
    })
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).serverManager = {
      getClient: serverManagerMocks.getClient,
      getServerLastError: serverManagerMocks.getServerLastError
    }
    serverManagerMocks.getServerLastError.mockReturnValue('connect failed')

    await expect(presenter.getServerDiagnostics(serverId)).resolves.toMatchObject({
      serverId,
      serverName: 'remote',
      connectionState: 'error',
      lifecycleStatus: 'failed',
      lastError: 'connect failed'
    })
  })

  it('keeps trusted plugin runtimes outside the global switch and stops stale source metadata', async () => {
    const providerSettings = createProviderSettings(false, false, {
      regular: { enabled: true },
      plugin: { enabled: true, source: 'plugin', ownerPluginId: 'com.deepchat.fixture' },
      trusted: { enabled: false, source: 'plugin', ownerPluginId: 'com.deepchat.trusted' }
    })
    serverManagerMocks.getActiveClients.mockResolvedValue([
      { serverName: 'regular' },
      { serverName: 'plugin' },
      { serverName: 'trusted' }
    ])
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).toolManager = {
      invalidateRegistry: toolManagerMocks.invalidateRegistry
    }
    ;(presenter as any).pluginRuntimeSupervisor.registerServer({
      pluginId: 'com.deepchat.trusted',
      serverName: 'trusted',
      startMode: 'eager',
      surfaces: ['tools']
    })
    ;(presenter as any).serverManager = {
      getActiveClients: serverManagerMocks.getActiveClients,
      stopServer: serverManagerMocks.stopServer
    }
    const stopSpy = vi.spyOn(presenter, 'stopServer').mockResolvedValue(undefined)

    await presenter.setMcpEnabled(false)

    expect(providerSettings.setMcpEnabled).toHaveBeenCalledWith(false)
    expect(stopSpy).toHaveBeenCalledTimes(1)
    expect(stopSpy).toHaveBeenCalledWith('regular')
    expect(serverManagerMocks.stopServer).toHaveBeenCalledWith('plugin')
    expect(serverManagerMocks.stopServer).not.toHaveBeenCalledWith('trusted')
  })

  it('shares one in-flight shutdown across concurrent callers', async () => {
    const providerSettings = createProviderSettings(true)
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).serverManager = {
      getActiveClients: serverManagerMocks.getActiveClients,
      stopServer: serverManagerMocks.stopServer
    }
    let resolveStop: (() => void) | undefined
    serverManagerMocks.getActiveClients.mockResolvedValue([{ serverName: 'first' }])
    serverManagerMocks.stopServer.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          resolveStop = resolve
        })
    )

    const firstShutdown = presenter.shutdown()
    const secondShutdown = presenter.shutdown()
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()

    expect(serverManagerMocks.getActiveClients).toHaveBeenCalledTimes(1)
    expect(serverManagerMocks.stopServer).toHaveBeenCalledTimes(1)

    resolveStop?.()
    await Promise.all([firstShutdown, secondShutdown])
  })

  it('rejects generic lifecycle controls for trusted plugin-owned servers', async () => {
    const providerSettings = createProviderSettings(true, false, {
      plugin: {
        enabled: false,
        source: 'plugin',
        ownerPluginId: 'com.deepchat.plugins.fixture'
      }
    })
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).toolManager = {
      invalidateRegistry: toolManagerMocks.invalidateRegistry
    }
    ;(presenter as any).pluginRuntimeSupervisor.registerServer({
      pluginId: 'com.deepchat.plugins.fixture',
      serverName: 'plugin',
      startMode: 'eager',
      surfaces: ['tools']
    })

    await expect(presenter.setMcpServerEnabled('plugin', true)).rejects.toThrow(
      'controlled by its plugin'
    )
    await expect(presenter.startServer('plugin')).rejects.toThrow(
      'cannot be started through the generic MCP route'
    )
    await expect(presenter.stopServer('plugin')).rejects.toThrow(
      'cannot be stopped through the generic MCP route'
    )

    expect(providerSettings.setMcpServerEnabled).not.toHaveBeenCalled()
    expect(serverManagerMocks.startServer).not.toHaveBeenCalled()
    expect(serverManagerMocks.stopServer).not.toHaveBeenCalled()
  })

  it('keeps plugin-owned tool definitions available when MCP is globally disabled', async () => {
    const providerSettings = createProviderSettings(false, false, {
      regular: { enabled: true },
      plugin: { enabled: true, source: 'plugin', ownerPluginId: 'com.deepchat.fixture' }
    })
    toolManagerMocks.getAllToolDefinitions.mockResolvedValueOnce([
      {
        type: 'function',
        function: {
          name: 'regular_tool',
          description: '',
          parameters: { type: 'object', properties: {} }
        },
        server: { name: 'regular', icons: '', description: '' }
      },
      {
        type: 'function',
        function: {
          name: 'plugin_tool',
          description: '',
          parameters: { type: 'object', properties: {} }
        },
        server: { name: 'plugin', icons: '', description: '' }
      }
    ])
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).toolManager = {
      getAllToolDefinitions: toolManagerMocks.getAllToolDefinitions,
      invalidateRegistry: toolManagerMocks.invalidateRegistry
    }
    ;(presenter as any).pluginRuntimeSupervisor.registerServer({
      pluginId: 'com.deepchat.plugins.fixture',
      serverName: 'plugin',
      startMode: 'eager',
      surfaces: ['tools']
    })

    const tools = await presenter.getAllToolDefinitions({ enabledServerIds: [] })

    expect(tools.map((tool) => tool.function.name)).toEqual(['plugin_tool'])
  })

  it('skips automatic npm registry probing in privacy mode and keeps manual refresh available', async () => {
    const providerSettings = createProviderSettings(true, true)
    const presenter = createMcpService(providerSettings)
    ;(presenter as any).serverManager.refreshNpmRegistry = serverManagerMocks.refreshNpmRegistry

    await vi.advanceTimersByTimeAsync(1000)
    await Promise.resolve()
    await vi.advanceTimersByTimeAsync(5000)

    expect(serverManagerMocks.testNpmRegistrySpeed).not.toHaveBeenCalled()
    expect(serverManagerMocks.updateNpmRegistryInBackground).not.toHaveBeenCalled()

    await presenter.refreshNpmRegistry()

    expect(serverManagerMocks.refreshNpmRegistry).toHaveBeenCalledTimes(1)
  })

  it('resolves installed source IDs with one config read', async () => {
    const providerSettings = createProviderSettings(true, false, {
      context7: { source: 'mcprouter', sourceId: 'context7' },
      context7Alias: { source: 'mcprouter', sourceId: 'context7' },
      localFiles: { source: 'builtin', sourceId: 'filesystem' }
    })
    const presenter = createMcpService(providerSettings)

    await expect(
      presenter.listInstalledServerIds('mcprouter', ['context7', 'filesystem', 'missing'])
    ).resolves.toEqual(['context7'])
    expect(providerSettings.getMcpServers).toHaveBeenCalledTimes(1)
  })

  it('removes every router authorization header when the API key is cleared', async () => {
    const presenter = createMcpService(createProviderSettings(true))
    const setRouterApiKeyAndServers = vi.fn()
    ;(presenter as any).mcpSettings = {
      getRouterApiKey: vi.fn().mockReturnValue('old-key'),
      getMcpServers: vi.fn().mockResolvedValue({
        primary: {
          source: 'mcprouter',
          customHeaders: {
            Authorization: 'Bearer old-key',
            'X-Router-Region': 'global'
          }
        },
        legacy: {
          source: 'mcprouter',
          customHeaders: {
            authorization: 'Bearer legacy-key'
          }
        },
        local: {
          source: 'custom',
          customHeaders: {
            Authorization: 'Bearer unrelated-key'
          }
        }
      }),
      setRouterApiKeyAndServers
    }

    await presenter.setMcpRouterApiKey('   ')

    expect(setRouterApiKeyAndServers).toHaveBeenCalledOnce()
    expect(setRouterApiKeyAndServers).toHaveBeenCalledWith('', {
      primary: {
        source: 'mcprouter',
        customHeaders: { 'X-Router-Region': 'global' }
      },
      legacy: {
        source: 'mcprouter',
        customHeaders: {}
      },
      local: {
        source: 'custom',
        customHeaders: {
          Authorization: 'Bearer unrelated-key'
        }
      }
    })
  })

  it('rewrites only router authorization headers that differ from the API key', async () => {
    const presenter = createMcpService(createProviderSettings(true))
    const setRouterApiKeyAndServers = vi.fn()
    ;(presenter as any).mcpSettings = {
      getRouterApiKey: vi.fn().mockReturnValue('current-key'),
      getMcpServers: vi.fn().mockResolvedValue({
        synchronized: {
          source: 'mcprouter',
          customHeaders: {
            Authorization: 'Bearer current-key'
          }
        },
        stale: {
          source: 'mcprouter',
          customHeaders: {
            authorization: 'Bearer old-key',
            'X-Router-Region': 'global'
          }
        }
      }),
      setRouterApiKeyAndServers
    }

    await presenter.setMcpRouterApiKey(' current-key ')

    expect(setRouterApiKeyAndServers).toHaveBeenCalledOnce()
    expect(setRouterApiKeyAndServers).toHaveBeenCalledWith('current-key', {
      synchronized: {
        source: 'mcprouter',
        customHeaders: {
          Authorization: 'Bearer current-key'
        }
      },
      stale: {
        source: 'mcprouter',
        customHeaders: {
          Authorization: 'Bearer current-key',
          'X-Router-Region': 'global'
        }
      }
    })
  })

  it('does not rewrite Router credentials that are already synchronized', async () => {
    const presenter = createMcpService(createProviderSettings(true))
    const setRouterApiKeyAndServers = vi.fn()
    ;(presenter as any).mcpSettings = {
      getRouterApiKey: vi.fn().mockReturnValue('current-key'),
      getMcpServers: vi.fn().mockResolvedValue({
        synchronized: {
          source: 'mcprouter',
          customHeaders: {
            Authorization: 'Bearer current-key'
          }
        }
      }),
      setRouterApiKeyAndServers
    }

    await presenter.setMcpRouterApiKey('current-key')

    expect(setRouterApiKeyAndServers).not.toHaveBeenCalled()
  })
})

describe('McpService sampling events', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    vi.clearAllMocks()
    installToolManagerMock()
    serverManagerMocks.getRunningClients.mockResolvedValue([])
    toolManagerMocks.getAllToolDefinitions.mockResolvedValue([])
  })

  afterEach(() => {
    vi.clearAllTimers()
    vi.useRealTimers()
  })

  const createProviderSettings = () =>
    ({
      getMcpEnabled: vi.fn().mockResolvedValue(true),
      getMcpServers: vi.fn().mockResolvedValue({}),
      getEnabledMcpServers: vi.fn().mockResolvedValue([]),
      getLanguage: vi.fn().mockReturnValue('en-US'),
      privacyModeEnabled: false
    }) as any

  it('publishes typed sampling cancellation without raw renderer channels', async () => {
    const presenter = createMcpService(createProviderSettings())
    const request = {
      requestId: 'sampling-request-2',
      serverName: 'demo-server',
      messages: [],
      requiresVision: false
    } as any

    const pendingDecision = presenter.handleSamplingRequest(request)

    await presenter.cancelSamplingRequest('sampling-request-2', 'Cancelled by test')
    await expect(pendingDecision).rejects.toThrow('Cancelled by test')

    expect(publishDeepchatEventMock).toHaveBeenCalledWith('mcp.sampling.cancelled', {
      requestId: 'sampling-request-2',
      reason: 'Cancelled by test',
      version: expect.any(Number)
    })
  })
})
