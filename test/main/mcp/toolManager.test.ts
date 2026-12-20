import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest'

import { CUA_PLUGIN_ID, FREEFALL_PLUGIN_ID } from '@shared/types/plugin'
import { ToolManager, type ComputerUsePreviewObserver } from '@/mcp/toolManager'
import { McpPreDispatchError } from '@/mcp/errors'
import { validateAndCloneMcpTool } from '@/mcp/schemaValidation'
import type { PluginRuntimeStartReason } from '@/plugin/runtimeSupervisor'
import * as toolPolicyStore from '@/plugin/toolPolicyStore'

const TOOL_POLICY_PLUGIN_ID = 'com.deepchat.plugins.permission-test'
const { registerPluginToolPolicy, unregisterPluginToolPolicies } = toolPolicyStore
const semanticNotifications = {
  occur: vi.fn(),
  recover: vi.fn()
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve
    reject = promiseReject
  })
  return { promise, resolve, reject }
}

describe('ToolManager', () => {
  const createConfirmedCuaClickResult = () => ({
    effect: 'confirmed',
    route: 'accessibility',
    evidence: [{ kind: 'window_change' }]
  })

  let warnSpy: ReturnType<typeof vi.spyOn>

  beforeEach(() => {
    vi.clearAllMocks()
    warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
  })

  afterEach(() => {
    unregisterPluginToolPolicies(TOOL_POLICY_PLUGIN_ID)
    warnSpy.mockRestore()
  })

  function createClient(
    serverName: string,
    tools = [
      {
        name: 'echo',
        description: 'Echo tool',
        inputSchema: {
          properties: {},
          required: []
        }
      }
    ],
    serverConfig: Record<string, unknown> = {}
  ) {
    return {
      serverName,
      serverConfig: {
        icons: '',
        descriptions: '',
        ...serverConfig
      },
      listTools: vi.fn().mockResolvedValue(tools),
      callTool: vi.fn().mockResolvedValue({
        content: 'ok',
        isError: false
      })
    }
  }

  function createProviderSettings(serverName: string) {
    return {
      getSetting: vi.fn(() => {
        throw new Error('input_chatMode should not be read')
      }),
      getMcpServers: vi.fn().mockResolvedValue({
        [serverName]: {}
      }),
      getAcpAgents: vi.fn().mockResolvedValue([]),
      getAgentMcpSelections: vi.fn().mockResolvedValue([])
    }
  }

  function createServerManager(clients: unknown[]) {
    const clientsByName = new Map(
      clients.map((client) => {
        const namedClient = client as { serverName: string }
        return [namedClient.serverName, client]
      })
    )
    return {
      getRunningClients: vi.fn().mockResolvedValue(clients),
      getClient: vi.fn((serverName: string) => clientsByName.get(serverName)),
      setServerLastError: vi.fn(),
      clearServerLastError: vi.fn()
    }
  }

  function createToolManager(
    providerSettings: unknown,
    serverManager: unknown,
    pluginOwners: Record<string, string> = {},
    runtime: {
      catalogs?: Array<{
        pluginId: string
        serverName: string
        displayName: string
        toolCatalog: {
          version: string
          tools: Array<{
            name: string
            description: string
            inputSchema: Record<string, unknown>
          }>
        }
      }>
      ensureRunning?: (serverName: string, reason: PluginRuntimeStartReason) => Promise<void>
      stopServer?: (serverName: string) => Promise<void>
      unavailableServers?: Set<string>
      publishEvent?: ReturnType<typeof vi.fn>
    } = {},
    computerUsePreviewObserver?: ComputerUsePreviewObserver,
    resolveCachedImageDataUrl?: (source: string, signal?: AbortSignal) => Promise<string>
  ) {
    return new ToolManager(
      providerSettings as never,
      providerSettings as never,
      serverManager as never,
      semanticNotifications,
      runtime.publishEvent ?? vi.fn(),
      {
        ownsServer: (serverName) => Object.hasOwn(pluginOwners, serverName),
        isServerAvailable: (serverName) =>
          Object.hasOwn(pluginOwners, serverName) && !runtime.unavailableServers?.has(serverName),
        getOwnerPluginId: (serverName) => pluginOwners[serverName],
        getAvailableToolCatalogs: () =>
          (runtime.catalogs ?? []).filter(
            (catalog) => !runtime.unavailableServers?.has(catalog.serverName)
          ),
        getAvailableToolServerNames: () =>
          Object.keys(pluginOwners).filter(
            (serverName) => !runtime.unavailableServers?.has(serverName)
          ),
        ensureRunning:
          runtime.ensureRunning ??
          (async (serverName) => {
            throw new Error(`Unexpected runtime start for ${serverName}`)
          }),
        ...(runtime.stopServer ? { stopServer: runtime.stopServer } : {})
      },
      computerUsePreviewObserver,
      resolveCachedImageDataUrl
    )
  }

  it('accepts representation-only schema differences and revalidates after invalidation', async () => {
    const serverName = 'catalog-server'
    const liveTool = validateAndCloneMcpTool(
      {
        name: 'inspect_screen',
        description: 'Live inspect screen',
        inputSchema: {
          required: ['display_id'],
          properties: { display_id: { type: 'integer' } },
          type: 'object'
        }
      },
      serverName
    )
    const driftedLiveTool = validateAndCloneMcpTool(
      {
        ...liveTool,
        inputSchema: {
          type: 'object',
          properties: { display_id: { type: 'number' } },
          required: ['display_id']
        }
      },
      serverName
    )
    const liveClient = createClient(serverName, [liveTool])
    liveClient.listTools.mockResolvedValueOnce([liveTool]).mockResolvedValueOnce([driftedLiveTool])
    const serverManager = createServerManager([])
    serverManager.getClient.mockReturnValue(liveClient)
    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: TOOL_POLICY_PLUGIN_ID },
      {
        ensureRunning: vi.fn().mockResolvedValue(undefined),
        catalogs: [
          {
            pluginId: TOOL_POLICY_PLUGIN_ID,
            serverName,
            displayName: 'Catalog Server',
            toolCatalog: {
              version: '1.0.0',
              tools: [
                {
                  name: 'inspect_screen',
                  description: 'Static inspect screen',
                  inputSchema: {
                    type: 'object',
                    properties: { display_id: { type: 'integer' } },
                    required: ['display_id']
                  }
                }
              ]
            }
          }
        ]
      }
    )

    const result = await manager.callTool({
      id: 'catalog-equivalent-schema',
      type: 'function',
      function: { name: 'inspect_screen', arguments: '{"display_id":1}' }
    })

    expect(result.isError).toBe(false)
    expect(liveClient.callTool).toHaveBeenCalledOnce()
    expect(serverManager.setServerLastError).not.toHaveBeenCalled()

    manager.invalidateRegistry()
    const driftedResult = await manager.callTool({
      id: 'catalog-drifted-after-invalidation',
      type: 'function',
      function: { name: 'inspect_screen', arguments: '{"display_id":1}' }
    })

    expect(driftedResult.isError).toBe(true)
    expect(driftedResult.content).toContain('at "#/properties/display_id/type" (value differs)')
    expect(liveClient.listTools).toHaveBeenCalledTimes(2)
    expect(liveClient.callTool).toHaveBeenCalledOnce()
  })

  it('fails closed for tools absent from an enabled plugin policy', async () => {
    const serverName = 'closed-policy-server'
    const client = createClient(serverName, [
      {
        name: 'known_tool',
        description: 'Known tool',
        inputSchema: { type: 'object', properties: {}, required: [] }
      },
      {
        name: 'new_upstream_tool',
        description: 'Unexpected upstream tool',
        inputSchema: { type: 'object', properties: {}, required: [] }
      }
    ])
    registerPluginToolPolicy({
      pluginId: TOOL_POLICY_PLUGIN_ID,
      serverId: serverName,
      tools: { known_tool: 'allow' },
      enabled: true
    })
    const manager = createToolManager(
      createProviderSettings(serverName),
      createServerManager([client]),
      { [serverName]: TOOL_POLICY_PLUGIN_ID }
    )

    const result = await manager.callTool({
      id: 'unknown-policy-tool',
      type: 'function',
      function: { name: 'new_upstream_tool', arguments: '{}' },
      conversationId: 'closed-policy-conversation'
    })

    expect(result).toMatchObject({
      isError: true,
      content: expect.stringContaining('not declared by its closed plugin policy')
    })
    expect(client.callTool).not.toHaveBeenCalled()
  })

  it('hard-fails when a live catalog tool schema drifts', async () => {
    const serverName = 'catalog-server'
    const liveClient = createClient(serverName, [
      {
        name: 'inspect_screen',
        description: 'Live inspect screen',
        inputSchema: {
          type: 'object',
          properties: { display_id: { type: 'integer' } },
          required: ['display_id']
        }
      }
    ])
    const serverManager = createServerManager([])
    serverManager.getClient.mockReturnValue(liveClient)
    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: TOOL_POLICY_PLUGIN_ID },
      {
        ensureRunning: vi.fn().mockResolvedValue(undefined),
        catalogs: [
          {
            pluginId: TOOL_POLICY_PLUGIN_ID,
            serverName,
            displayName: 'Catalog Server',
            toolCatalog: {
              version: '1.0.0',
              tools: [
                {
                  name: 'inspect_screen',
                  description: 'Static inspect screen',
                  inputSchema: { type: 'object', properties: {}, required: [] }
                }
              ]
            }
          }
        ]
      }
    )

    const result = await manager.callTool({
      id: 'catalog-schema-drift',
      type: 'function',
      function: { name: 'inspect_screen', arguments: '{}' }
    })

    expect(result.isError).toBe(true)
    expect(result.content).toContain(
      'schema differs from the packaged catalog for server "catalog-server" at "#/properties/display_id" (not present in packaged schema)'
    )
    expect(liveClient.callTool).not.toHaveBeenCalled()

    await expect(
      manager.callTool(
        {
          id: 'strict-catalog-schema-drift',
          type: 'function',
          function: { name: 'inspect_screen', arguments: '{}' }
        },
        { throwPreDispatchErrors: true }
      )
    ).rejects.toMatchObject({
      code: 'definition_changed',
      name: 'McpPreDispatchError'
    } satisfies Partial<McpPreDispatchError>)
    expect(liveClient.callTool).not.toHaveBeenCalled()
  })

  it('records duplicate live catalog tools as a server error', async () => {
    const serverName = 'catalog-server'
    const duplicateTool = {
      name: 'inspect_screen',
      description: 'Inspect screen',
      inputSchema: { type: 'object', properties: {}, required: [] }
    }
    const liveClient = createClient(serverName, [duplicateTool, duplicateTool])
    const serverManager = createServerManager([])
    serverManager.getClient.mockReturnValue(liveClient)
    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: TOOL_POLICY_PLUGIN_ID },
      {
        ensureRunning: vi.fn().mockResolvedValue(undefined),
        catalogs: [
          {
            pluginId: TOOL_POLICY_PLUGIN_ID,
            serverName,
            displayName: 'Catalog Server',
            toolCatalog: {
              version: '1.0.0',
              tools: [duplicateTool]
            }
          }
        ]
      }
    )

    const result = await manager.callTool({
      id: 'catalog-duplicate-tool',
      type: 'function',
      function: { name: 'inspect_screen', arguments: '{}' }
    })

    expect(result.isError).toBe(true)
    expect(result.content).toContain('returned duplicate tool "inspect_screen"')
    expect(liveClient.callTool).not.toHaveBeenCalled()
    expect(serverManager.setServerLastError).toHaveBeenCalledWith(
      serverName,
      expect.objectContaining({
        message: expect.stringContaining('returned duplicate tool "inspect_screen"')
      })
    )
  })

  it('runs permission diagnostics only through the owned runtime gate', async () => {
    const serverName = 'catalog-server'
    const liveClient = createClient(serverName, [
      {
        name: 'check_permissions',
        description: 'Check permissions',
        inputSchema: { type: 'object', properties: {}, required: [] }
      }
    ])
    liveClient.callTool.mockResolvedValue({
      structuredContent: { accessibility: true, screen_recording: false },
      content: [],
      isError: false
    })
    const serverManager = createServerManager([])
    serverManager.getClient.mockReturnValue(liveClient)
    const ensureRunning = vi.fn().mockResolvedValue(undefined)
    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: 'com.deepchat.plugins.cua' },
      {
        ensureRunning,
        catalogs: [
          {
            pluginId: 'com.deepchat.plugins.cua',
            serverName,
            displayName: 'CUA Driver',
            toolCatalog: {
              version: '0.14.1',
              tools: [
                {
                  name: 'check_permissions',
                  description: 'Check permissions',
                  inputSchema: { type: 'object', properties: {}, required: [] }
                }
              ]
            }
          }
        ]
      }
    )

    await expect(manager.checkPluginRuntimePermissions(serverName)).resolves.toMatchObject({
      structuredContent: { accessibility: true, screen_recording: false }
    })
    expect(ensureRunning).toHaveBeenCalledWith(serverName, 'runtime-test')
    expect(liveClient.listTools).toHaveBeenCalledWith({
      signal: expect.any(AbortSignal)
    })
    expect(liveClient.callTool).toHaveBeenCalledWith(
      'check_permissions',
      { prompt: false },
      { signal: expect.any(AbortSignal) }
    )

    const unowned = createToolManager(
      createProviderSettings('manual-server'),
      createServerManager([])
    )
    await expect(unowned.checkPluginRuntimePermissions('manual-server')).rejects.toThrow(
      'is not owned by a plugin runtime'
    )
  })

  it('restarts an idle helper on fresh permission checks and supports requestPluginRuntimePermission', async () => {
    const serverName = 'freefall'
    const events: string[] = []
    const checkTool = {
      name: 'check_permissions',
      description: 'Check permissions',
      inputSchema: { type: 'object', properties: {}, required: [] }
    }
    const requestTool = {
      name: 'request_permissions',
      description: 'Request permissions',
      inputSchema: {
        type: 'object',
        properties: { permission: { type: 'string' } },
        required: ['permission']
      }
    }
    const staleClient = createClient(serverName, [checkTool, requestTool])
    const freshClient = createClient(serverName, [checkTool, requestTool])
    freshClient.callTool.mockImplementation(async (name: string) => ({
      structuredContent: {
        accessibility: true,
        screen_recording: name === 'check_permissions',
        input_monitoring: true
      },
      content: [],
      isError: false
    }))
    let activeClient: ReturnType<typeof createClient> | undefined = staleClient
    const serverManager = createServerManager([staleClient])
    serverManager.getClient.mockImplementation((name: string) =>
      name === serverName ? activeClient : undefined
    )
    const ensureRunning = vi.fn().mockImplementation(async () => {
      events.push('ensureRunning')
      activeClient = freshClient
    })
    const stopServer = vi.fn().mockImplementation(async () => {
      events.push('stopServer')
      activeClient = undefined
    })

    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: FREEFALL_PLUGIN_ID },
      {
        ensureRunning,
        stopServer,
        catalogs: [
          {
            pluginId: FREEFALL_PLUGIN_ID,
            serverName,
            displayName: 'Freefall',
            toolCatalog: { version: '1.0.0', tools: [checkTool, requestTool] }
          }
        ]
      }
    )

    await expect(
      manager.checkPluginRuntimePermissions(serverName, { fresh: true })
    ).resolves.toMatchObject({
      structuredContent: {
        accessibility: true,
        screen_recording: true,
        input_monitoring: true
      }
    })
    expect(events).toEqual(['stopServer', 'ensureRunning', 'stopServer'])

    events.length = 0
    await expect(
      manager.requestPluginRuntimePermission(serverName, 'screen_recording')
    ).resolves.toMatchObject({
      structuredContent: { accessibility: true, input_monitoring: true }
    })
    expect(freshClient.callTool).toHaveBeenCalledWith(
      'request_permissions',
      { permission: 'screen_recording' },
      { signal: expect.any(AbortSignal) }
    )
    expect(events).toEqual(['ensureRunning', 'stopServer'])
  })

  it('does not stop a plugin server while another tool call is active', async () => {
    const serverName = 'freefall'
    const inFlight = deferred<{ content: string; isError: boolean }>()
    const listAppsTool = {
      name: 'list_apps',
      description: 'List apps',
      inputSchema: { type: 'object', properties: {}, required: [] }
    }
    const checkTool = {
      name: 'check_permissions',
      description: 'Check permissions',
      inputSchema: { type: 'object', properties: {}, required: [] }
    }
    const liveClient = createClient(serverName, [listAppsTool, checkTool])
    liveClient.callTool.mockImplementation((name: string) => {
      if (name === 'list_apps') {
        return inFlight.promise
      }
      return Promise.resolve({
        structuredContent: { accessibility: true, screen_recording: true, input_monitoring: true },
        content: [],
        isError: false
      })
    })
    const serverManager = createServerManager([liveClient])
    const stopServer = vi.fn().mockResolvedValue(undefined)
    registerPluginToolPolicy({
      pluginId: TOOL_POLICY_PLUGIN_ID,
      serverId: serverName,
      tools: { list_apps: 'allow', check_permissions: 'allow' },
      enabled: true
    })

    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: FREEFALL_PLUGIN_ID },
      {
        ensureRunning: vi.fn().mockResolvedValue(undefined),
        stopServer,
        catalogs: [
          {
            pluginId: FREEFALL_PLUGIN_ID,
            serverName,
            displayName: 'Freefall',
            toolCatalog: { version: '1.0.0', tools: [listAppsTool, checkTool] }
          }
        ]
      }
    )

    const activeCall = manager.callTool({
      id: 'call-active',
      type: 'function',
      function: { name: 'list_apps', arguments: '{}' }
    })
    await vi.waitFor(() => {
      expect(liveClient.callTool).toHaveBeenCalledWith(
        'list_apps',
        {},
        expect.objectContaining({ toolDefinition: listAppsTool })
      )
    })

    await manager.checkPluginRuntimePermissions(serverName, { fresh: true })
    expect(stopServer).not.toHaveBeenCalled()

    inFlight.resolve({ content: 'ok', isError: false })
    await activeCall
  })

  it('serializes concurrent fresh permission checks on the same server', async () => {
    const serverName = 'freefall'
    const firstCall = deferred<{
      structuredContent: Record<string, boolean>
      content: unknown[]
      isError: boolean
    }>()
    const checkTool = {
      name: 'check_permissions',
      description: 'Check permissions',
      inputSchema: { type: 'object', properties: {}, required: [] }
    }
    const client = createClient(serverName, [checkTool])
    let callCount = 0
    client.callTool.mockImplementation(() => {
      callCount += 1
      if (callCount === 1) {
        return firstCall.promise
      }
      return Promise.resolve({
        structuredContent: { accessibility: true, screen_recording: true, input_monitoring: true },
        content: [],
        isError: false
      })
    })
    let running = false
    const serverManager = createServerManager([])
    serverManager.getClient.mockImplementation((name: string) =>
      name === serverName && running ? client : undefined
    )
    const ensureRunning = vi.fn().mockImplementation(async () => {
      running = true
    })
    const stopServer = vi.fn().mockImplementation(async () => {
      running = false
    })

    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: FREEFALL_PLUGIN_ID },
      {
        ensureRunning,
        stopServer,
        catalogs: [
          {
            pluginId: FREEFALL_PLUGIN_ID,
            serverName,
            displayName: 'Freefall',
            toolCatalog: { version: '1.0.0', tools: [checkTool] }
          }
        ]
      }
    )

    const p1 = manager.checkPluginRuntimePermissions(serverName, { fresh: true })
    const p2 = manager.checkPluginRuntimePermissions(serverName, { fresh: true })
    await vi.waitFor(() => {
      expect(client.callTool).toHaveBeenCalledTimes(1)
    })
    expect(stopServer).not.toHaveBeenCalled()

    firstCall.resolve({
      structuredContent: { accessibility: false, screen_recording: true, input_monitoring: false },
      content: [],
      isError: false
    })
    await expect(p1).resolves.toMatchObject({
      structuredContent: { accessibility: false, screen_recording: true }
    })
    await expect(p2).resolves.toMatchObject({
      structuredContent: { accessibility: true, screen_recording: true }
    })
    expect(stopServer).toHaveBeenCalledTimes(2)
  })

  it('preserves a live Freefall snapshot across observe -> permission check -> click', async () => {
    const serverName = 'freefall'
    const observeTool = {
      name: 'get_window_state',
      description: 'Inspect window',
      inputSchema: {
        type: 'object',
        properties: {
          pid: { type: 'integer' },
          window_id: { type: 'integer' },
          include_screenshot: { type: 'boolean' }
        },
        required: ['pid', 'window_id']
      }
    }
    const clickTool = {
      name: 'click',
      description: 'Click window',
      inputSchema: {
        type: 'object',
        properties: {
          pid: { type: 'integer' },
          window_id: { type: 'integer' },
          snapshot_id: { type: 'string' },
          x: { type: 'integer' },
          y: { type: 'integer' }
        },
        required: ['pid', 'window_id', 'snapshot_id', 'x', 'y']
      }
    }
    const checkTool = {
      name: 'check_permissions',
      description: 'Check permissions',
      inputSchema: { type: 'object', properties: {}, required: [] }
    }
    const tools = [observeTool, clickTool, checkTool]

    // Simulate Freefall's in-process snapshot table, which is lost if the helper restarts.
    let activeSnapshots = new Set<string>()
    let liveClient: ReturnType<typeof createClient> | undefined

    const createStatefulHelper = () => {
      const helper = createClient(serverName, tools)
      helper.callTool.mockImplementation(async (name: string, args: Record<string, unknown>) => {
        if (name === 'get_window_state') {
          activeSnapshots.add('s12345678')
          return {
            structuredContent: {
              pid: args.pid,
              window_id: args.window_id,
              snapshot_id: 's12345678',
              width: 400,
              height: 300
            },
            content: [{ type: 'text', text: '{"snapshot_id":"s12345678"}' }],
            isError: false
          }
        }
        if (name === 'check_permissions') {
          return {
            structuredContent: {
              accessibility: true,
              screen_recording: true,
              input_monitoring: true
            },
            content: [],
            isError: false
          }
        }
        if (name === 'click') {
          if (!activeSnapshots.has(String(args.snapshot_id))) {
            return {
              content: [{ type: 'text', text: 'Computer Use failed (staleSnapshot).' }],
              isError: true
            }
          }
          activeSnapshots.delete(String(args.snapshot_id))
          return {
            structuredContent: {
              pid: args.pid,
              window_id: args.window_id,
              delivery: { status: 'posted', delivered_count: 1 }
            },
            content: [{ type: 'text', text: '{"delivery":{"status":"posted"}}' }],
            isError: false
          }
        }
        throw new Error(`Unexpected tool ${name}`)
      })
      return helper
    }

    const serverManager = createServerManager([])
    serverManager.getClient.mockImplementation((name: string) =>
      name === serverName ? liveClient : undefined
    )
    const ensureRunning = vi.fn().mockImplementation(async () => {
      liveClient ??= createStatefulHelper()
    })
    const stopServer = vi.fn().mockImplementation(async () => {
      liveClient = undefined
      activeSnapshots = new Set<string>()
    })
    registerPluginToolPolicy({
      pluginId: TOOL_POLICY_PLUGIN_ID,
      serverId: serverName,
      tools: { get_window_state: 'allow', click: 'allow', check_permissions: 'allow' },
      enabled: true
    })

    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: FREEFALL_PLUGIN_ID },
      {
        ensureRunning,
        stopServer,
        catalogs: [
          {
            pluginId: FREEFALL_PLUGIN_ID,
            serverName,
            displayName: 'Freefall',
            toolCatalog: { version: '1.0.0', tools }
          }
        ]
      }
    )

    const observed = await manager.callTool({
      id: 'call-observe',
      type: 'function',
      function: {
        name: 'get_window_state',
        arguments: JSON.stringify({ pid: 42, window_id: 7, include_screenshot: true })
      }
    })
    expect(observed.isError).toBe(false)

    // Both default automatic probes and explicit fresh checks must keep the live snapshot intact.
    await expect(manager.checkPluginRuntimePermissions(serverName)).resolves.toMatchObject({
      structuredContent: { accessibility: true, screen_recording: true, input_monitoring: true }
    })
    await expect(
      manager.checkPluginRuntimePermissions(serverName, { fresh: true })
    ).resolves.toMatchObject({
      structuredContent: { accessibility: true, screen_recording: true, input_monitoring: true }
    })
    expect(stopServer).not.toHaveBeenCalled()

    const clicked = await manager.callTool({
      id: 'call-click',
      type: 'function',
      function: {
        name: 'click',
        arguments: JSON.stringify({
          pid: 42,
          window_id: 7,
          snapshot_id: 's12345678',
          x: 10,
          y: 20
        })
      }
    })
    expect(clicked.isError).toBe(false)
    expect(stopServer).not.toHaveBeenCalled()
  })

  it.each([false, true])(
    'rechecks the first Computer Use target after startup invalidates the registry (replaced=%s)',
    async (replaced) => {
      const serverName = 'cua-driver'
      const tool = {
        name: 'check_permissions',
        description: 'Check permissions',
        inputSchema: { type: 'object', properties: {}, required: [] }
      }
      const client = createClient(serverName, [tool])
      const servers = createServerManager([])
      servers.getClient.mockReturnValue(client)
      const tools = [tool]
      const manager = createToolManager(
        createProviderSettings(serverName),
        servers,
        { [serverName]: CUA_PLUGIN_ID },
        {
          catalogs: [
            {
              pluginId: CUA_PLUGIN_ID,
              serverName,
              displayName: 'Computer Use',
              toolCatalog: { version: '1.0.0', tools }
            }
          ],
          ensureRunning: async () => {
            if (replaced) tools[0] = { ...tool, description: 'Changed tool' }
            manager.invalidateRegistry()
          }
        }
      )
      const response = await manager.callTool({
        id: 'first-call',
        type: 'function',
        function: { name: tool.name, arguments: '{}' }
      })
      expect(response.isError).toBe(replaced)
      expect(client.callTool).toHaveBeenCalledTimes(replaced ? 0 : 1)
    }
  )

  it('fails closed when a catalog runtime becomes unavailable before dispatch', async () => {
    const serverName = 'quarantined-catalog-server'
    const unavailableServers = new Set<string>()
    const liveClient = createClient(serverName, [
      {
        name: 'inspect_screen',
        description: 'Inspect screen',
        inputSchema: { type: 'object', properties: {}, required: [] }
      }
    ])
    const serverManager = createServerManager([])
    serverManager.getClient.mockReturnValue(liveClient)
    const ensureRunning = vi.fn().mockResolvedValue(undefined)
    const manager = createToolManager(
      createProviderSettings(serverName),
      serverManager,
      { [serverName]: 'com.deepchat.plugins.fixture' },
      {
        unavailableServers,
        ensureRunning,
        catalogs: [
          {
            pluginId: 'com.deepchat.plugins.fixture',
            serverName,
            displayName: 'Quarantined Catalog Server',
            toolCatalog: {
              version: '1.0.0',
              tools: [
                {
                  name: 'inspect_screen',
                  description: 'Inspect screen',
                  inputSchema: { type: 'object', properties: {}, required: [] }
                }
              ]
            }
          }
        ]
      }
    )
    const [definition] = await manager.getAllToolDefinitions()
    unavailableServers.add(serverName)

    const response = await manager.callTool({
      id: 'call-1',
      conversationId: 'conversation-1',
      type: 'function',
      function: {
        name: definition.function.name,
        arguments: '{}'
      }
    })

    expect(response).toMatchObject({
      isError: true,
      content: expect.stringContaining('is no longer available')
    })
    expect(ensureRunning).toHaveBeenCalledWith(serverName, 'tool')
    expect(liveClient.callTool).not.toHaveBeenCalled()
  })

  it('uses explicit ACP agent context instead of global chat mode', async () => {
    const client = createClient('blocked-server')
    const providerSettings = createProviderSettings('blocked-server')
    providerSettings.getAcpAgents.mockResolvedValue([{ id: 'agent-1', name: 'Agent 1' }])
    providerSettings.getAgentMcpSelections.mockResolvedValue([])

    const manager = createToolManager(
      providerSettings as never,
      createServerManager([client]) as never
    )

    const result = await manager.callTool(
      {
        id: 'tool-1',
        type: 'function',
        function: {
          name: 'echo',
          arguments: '{}'
        },
        conversationId: 'session-1',
        providerId: 'acp'
      },
      { agentId: 'agent-1' }
    )

    expect(result.isError).toBe(true)
    expect(result.content).toContain("MCP server 'blocked-server' is not allowed")
    expect(client.callTool).not.toHaveBeenCalled()
    expect(providerSettings.getSetting).not.toHaveBeenCalled()
    expect(providerSettings.getAgentMcpSelections).toHaveBeenCalledWith('agent-1')
  })

  it('filters normal MCP definitions while keeping plugin-owned definitions available', async () => {
    const normalClient = createClient('server-a')
    const blockedClient = createClient('server-b')
    const pluginClient = createClient('plugin-server', undefined, {
      source: 'plugin',
      ownerPluginId: 'plugin-a'
    })
    const providerSettings = createProviderSettings('server-a')
    const manager = createToolManager(
      providerSettings as never,
      createServerManager([normalClient, blockedClient, pluginClient]) as never,
      { 'plugin-server': 'plugin-a' }
    )

    const definitions = await manager.getAllToolDefinitions({
      agentId: 'agent-1',
      enabledServerIds: ['server-a']
    })

    expect(definitions.map((tool) => tool.server.name).sort()).toEqual([
      'plugin-server',
      'server-a'
    ])
  })

  it('publishes and recovers semantic tool-list episodes for regular servers', async () => {
    const client = createClient('regular-server')
    const providerSettings = createProviderSettings('regular-server')
    const serverManager = createServerManager([client])
    const manager = createToolManager(providerSettings as never, serverManager as never)
    client.listTools.mockRejectedValueOnce(new Error('tool list failed'))

    await expect(manager.getAllToolDefinitions()).resolves.toEqual([])

    expect(manager.snapshotCachedToolDefinitions()).toMatchObject({
      state: 'ready',
      complete: false,
      failedSourceCount: 1
    })
    expect(semanticNotifications.occur).toHaveBeenCalledWith({
      code: 'mcp.toolListFailed',
      serverName: 'regular-server'
    })

    manager.invalidateRegistry()
    await expect(manager.getAllToolDefinitions()).resolves.toHaveLength(1)

    expect(manager.snapshotCachedToolDefinitions()).toMatchObject({
      state: 'ready',
      complete: true,
      failedSourceCount: 0
    })
    expect(semanticNotifications.recover).toHaveBeenCalledWith({
      code: 'mcp.toolListFailed',
      serverName: 'regular-server'
    })
  })

  it('rejects more than eight cached image argument occurrences before MCP dispatch', async () => {
    const client = createClient('open-server')
    const providerSettings = createProviderSettings('open-server')
    const resolveCachedImageDataUrl = vi.fn().mockResolvedValue('data:image/jpeg;base64,YWJj')
    const manager = createToolManager(
      providerSettings,
      createServerManager([client]),
      {},
      {},
      undefined,
      resolveCachedImageDataUrl
    )

    const result = await manager.callTool({
      id: 'tool-image-count-limit',
      type: 'function',
      function: {
        name: 'echo',
        arguments: JSON.stringify({ images: Array(9).fill('imgcache://generated.jpg') })
      }
    })

    expect(result).toMatchObject({
      isError: true,
      content: expect.stringContaining('more than 8 cached image references')
    })
    expect(resolveCachedImageDataUrl).toHaveBeenCalledOnce()
    expect(client.callTool).not.toHaveBeenCalled()
  })

  it('snapshots cached definitions without refreshing or exposing mutable cache objects', async () => {
    const client = createClient('cached-server', [
      {
        name: 'cached_tool',
        description: 'Cached tool',
        inputSchema: { properties: { query: { type: 'string' } }, required: ['query'] }
      }
    ])
    const serverManager = createServerManager([client])
    const manager = createToolManager(
      createProviderSettings('cached-server') as never,
      serverManager as never
    )
    const initialState = {
      cached: (manager as any).cachedToolDefinitions,
      failures: (manager as any).cachedToolDefinitionFailedServerNames,
      targets: (manager as any).toolNameToTargetMap,
      generation: (manager as any).toolDefinitionsCacheGeneration,
      refresh: (manager as any).activeToolDefinitionsRefresh,
      validations: (manager as any).catalogValidationPromises
    }

    expect(manager.snapshotCachedToolDefinitions()).toEqual({ state: 'uninitialized' })
    expect(serverManager.getRunningClients).not.toHaveBeenCalled()
    expect(client.listTools).not.toHaveBeenCalled()
    expect((manager as any).cachedToolDefinitions).toBe(initialState.cached)
    expect((manager as any).cachedToolDefinitionFailedServerNames).toBe(initialState.failures)
    expect((manager as any).toolNameToTargetMap).toBe(initialState.targets)
    expect((manager as any).toolDefinitionsCacheGeneration).toBe(initialState.generation)
    expect((manager as any).activeToolDefinitionsRefresh).toBe(initialState.refresh)
    expect((manager as any).catalogValidationPromises).toBe(initialState.validations)

    await manager.getAllToolDefinitions()
    const cachedDefinitions = (manager as any).cachedToolDefinitions
    const targetMap = (manager as any).toolNameToTargetMap
    const listToolCallCount = client.listTools.mock.calls.length
    const snapshot = manager.snapshotCachedToolDefinitions()

    expect(snapshot).toMatchObject({
      state: 'ready',
      complete: true,
      failedSourceCount: 0,
      tools: [
        expect.objectContaining({ function: expect.objectContaining({ name: 'cached_tool' }) })
      ]
    })
    expect(client.listTools).toHaveBeenCalledTimes(listToolCallCount)
    expect((manager as any).cachedToolDefinitions).toBe(cachedDefinitions)
    expect((manager as any).toolNameToTargetMap).toBe(targetMap)
    if (snapshot.state === 'ready') {
      expect(snapshot.tools[0]).not.toBe(cachedDefinitions[0])
      expect(Object.isFrozen(snapshot.tools[0].function.parameters.properties.query)).toBe(true)
      expect(() => {
        ;(snapshot.tools[0].function.parameters as any).properties.query.type = 'number'
      }).toThrow(TypeError)
    }
    expect(
      ((manager as any).cachedToolDefinitions[0].function.parameters as any).properties.query.type
    ).toBe('string')

    manager.invalidateRegistry()
    expect(manager.snapshotCachedToolDefinitions()).toEqual({ state: 'uninitialized' })
    expect(client.listTools).toHaveBeenCalledTimes(listToolCallCount)
  })

  it('excludes failures outside the requested server scope from snapshot completeness', async () => {
    const failedClient = createClient('failed-server')
    failedClient.listTools.mockRejectedValueOnce(new Error('tool list failed'))
    const healthyClient = createClient('healthy-server', [
      { name: 'healthy_tool', inputSchema: { properties: {} } }
    ])
    const serverManager = createServerManager([failedClient, healthyClient])
    const providerSettings = createProviderSettings('healthy-server')
    providerSettings.getMcpServers.mockResolvedValue({
      'failed-server': {},
      'healthy-server': {}
    })
    const manager = createToolManager(providerSettings as never, serverManager as never)

    await manager.getAllToolDefinitions()

    const healthySnapshot = manager.snapshotCachedToolDefinitions({
      enabledServerIds: ['healthy-server']
    })
    expect(healthySnapshot).toMatchObject({
      state: 'ready',
      complete: true,
      failedSourceCount: 0
    })
    expect(healthySnapshot.state === 'ready' && healthySnapshot.tools).toHaveLength(1)
    expect(healthySnapshot.state === 'ready' && healthySnapshot.tools[0].function.name).toBe(
      'healthy_tool'
    )
    expect(manager.snapshotCachedToolDefinitions()).toMatchObject({
      state: 'ready',
      complete: false,
      failedSourceCount: 1
    })
  })

  it('marks an expected regular server missing from the cached refresh incomplete', async () => {
    const client = createClient('healthy-server')
    const manager = createToolManager(
      createProviderSettings('healthy-server') as never,
      createServerManager([client]) as never
    )
    await manager.getAllToolDefinitions()

    expect(
      manager.snapshotCachedToolDefinitions({
        enabledServerIds: ['healthy-server', 'startup-failed-server'],
        expectedServerNames: ['healthy-server', 'startup-failed-server']
      })
    ).toMatchObject({
      state: 'ready',
      complete: false,
      failedSourceCount: 1
    })
  })

  it('rejects unsafe cached definition graphs without invoking accessors', async () => {
    const client = createClient('unsafe-server')
    const manager = createToolManager(
      createProviderSettings('unsafe-server') as never,
      createServerManager([client]) as never
    )
    await manager.getAllToolDefinitions()
    const properties = (manager as any).cachedToolDefinitions[0].function.parameters.properties
    const getter = vi.fn(() => {
      throw new Error('accessor should not run')
    })
    Object.defineProperty(properties, 'unsafe', {
      enumerable: true,
      get: getter
    })

    expect(() => manager.snapshotCachedToolDefinitions()).toThrow(
      'Cached Tool definition snapshot contains an unsafe property.'
    )
    expect(getter).not.toHaveBeenCalled()
  })

  it('rejects cyclic cached definition graphs before cloning them', async () => {
    const client = createClient('cyclic-server')
    const manager = createToolManager(
      createProviderSettings('cyclic-server') as never,
      createServerManager([client]) as never
    )
    await manager.getAllToolDefinitions()
    const properties = (manager as any).cachedToolDefinitions[0].function.parameters.properties
    properties.self = properties

    expect(() => manager.snapshotCachedToolDefinitions()).toThrow(
      'Cached Tool definition snapshot contains an unsafe object graph.'
    )
  })

  it('cancels dispatch when the authorized server binding changes', async () => {
    const serverName = 'bound-server'
    const client = createClient(serverName)
    const providerSettings = createProviderSettings(serverName)
    const originalConfig = {
      serverId: '11111111-1111-4111-8111-111111111111',
      configGeneration: 1,
      bindingHash: 'binding-a'
    }
    providerSettings.getMcpServers.mockResolvedValue({
      [serverName]: originalConfig
    })
    const manager = createToolManager(providerSettings, createServerManager([client]))
    const [definition] = await manager.getAllToolDefinitions()

    providerSettings.getMcpServers.mockResolvedValue({
      [serverName]: {
        ...originalConfig,
        configGeneration: 2,
        bindingHash: 'binding-b'
      }
    })
    const commitDispatch = vi.fn()
    const result = await manager.callTool(
      {
        id: 'bound-call',
        type: 'function',
        function: { name: 'echo', arguments: '{}' }
      },
      {
        expectedTarget: {
          finalName: definition.function.name,
          serverName: definition.server.name,
          serverId: definition.server.id!,
          configGeneration: definition.server.configGeneration!,
          bindingHash: definition.server.bindingHash!,
          originalName: definition.raw!.name
        },
        commitDispatch
      }
    )

    expect(result).toMatchObject({
      isError: true,
      content: expect.stringContaining('server binding changed before dispatch')
    })
    expect(commitDispatch).not.toHaveBeenCalled()
    expect(client.callTool).not.toHaveBeenCalled()
  })

  it('wakes refresh waiters when configuration invalidates a blocked refresh', async () => {
    const staleClient = createClient('stale-server')
    const currentClient = createClient('current-server', [
      {
        name: 'current_tool',
        description: 'Current tool',
        inputSchema: { properties: {}, required: [] }
      }
    ])
    const staleTools = deferred<Awaited<ReturnType<typeof staleClient.listTools>>>()
    staleClient.listTools.mockReturnValue(staleTools.promise)
    const serverManager = createServerManager([staleClient])
    const manager = createToolManager(
      createProviderSettings('current-server') as never,
      serverManager as never
    )

    const blockedRefresh = manager.getAllToolDefinitions()
    await vi.waitFor(() => expect(staleClient.listTools).toHaveBeenCalledOnce())
    const waitingRefresh = manager.getAllToolDefinitions()

    serverManager.getRunningClients.mockResolvedValue([currentClient])
    manager.invalidateRegistry()

    await expect(waitingRefresh).resolves.toEqual([
      expect.objectContaining({ function: expect.objectContaining({ name: 'current_tool' }) })
    ])
    expect(currentClient.listTools).toHaveBeenCalled()

    staleTools.resolve([])
    await expect(blockedRefresh).resolves.toEqual([
      expect.objectContaining({ function: expect.objectContaining({ name: 'current_tool' }) })
    ])
  })

  it.each([
    ['stale_element_token', 'element_token is stale; call get_window_state again to refresh'],
    ['generation_mismatch', 'element_token belongs to another runtime generation'],
    ['invalid_element_token', 'element_token has invalid format']
  ])('projects the CUA refusal code %s into model-visible content', async (code, message) => {
    const client = createClient(
      'cua-driver',
      [
        {
          name: 'click',
          description: 'Click an element',
          inputSchema: {
            type: 'object',
            properties: {
              pid: { type: 'integer' },
              element_token: { type: 'string' }
            }
          }
        }
      ],
      {
        source: 'plugin',
        ownerPluginId: CUA_PLUGIN_ID
      }
    )
    const structuredContent = {
      status: 'refused',
      refusal: { code, message }
    }
    client.callTool.mockResolvedValue({
      content: [{ type: 'text', text: message }],
      structuredContent,
      isError: true
    })
    const manager = createToolManager(
      createProviderSettings('cua-driver'),
      createServerManager([client]),
      { 'cua-driver': CUA_PLUGIN_ID },
      { ensureRunning: vi.fn().mockResolvedValue(undefined) }
    )

    const result = await manager.callTool({
      id: `cua-refusal-${code}`,
      type: 'function',
      function: {
        name: 'click',
        arguments: '{"pid":10,"element_token":"garbage-token"}'
      }
    })

    expect(result.structuredContent).toBe(structuredContent)
    expect(result.ownerPluginId).toBe(CUA_PLUGIN_ID)
    expect(result.content).toEqual([
      { type: 'text', text: message },
      {
        type: 'text',
        text: `## CUA structured refusal\nrefusal.code=${JSON.stringify(code)}`
      }
    ])
  })

  it.each(['darwin', 'linux'])('keeps trusted click previews private on %s', async (platform) => {
    const original = Object.getOwnPropertyDescriptor(process, 'platform')!
    Object.defineProperty(process, 'platform', { ...original, value: platform })
    onTestFinished(() => {
      Object.defineProperty(process, 'platform', original)
    })
    const mac = platform === 'darwin'
    const serverName = mac ? 'freefall' : 'cua-driver'
    const ownerPluginId = mac ? FREEFALL_PLUGIN_ID : CUA_PLUGIN_ID
    const clickFields = mac
      ? {
          effect: 'unverifiable',
          route: 'synthetic_events',
          delivery: { status: 'posted', mode: 'background', delivered_count: 1 }
        }
      : createConfirmedCuaClickResult()
    const clickText = JSON.stringify(clickFields)
    const expectedText = mac ? clickText : '## CUA action result'
    let snapshotPolicy: 'allow' | 'ask' | 'deny' = 'allow'
    const makeClickArgs = (x: number, y: number, extra: Record<string, unknown> = {}) => ({
      pid: 12,
      window_id: 34,
      ...(mac ? { snapshot_id: 's01234567' } : {}),
      x,
      y,
      ...extra
    })
    vi.spyOn(toolPolicyStore, 'resolvePluginToolPolicy').mockImplementation(
      (_serverId, toolName) => ({
        managed: toolName === 'get_window_state',
        decision: toolName === 'get_window_state' ? snapshotPolicy : null
      })
    )
    const tools = [
      {
        name: 'click',
        description: 'Click the current window',
        inputSchema: {
          properties: {},
          required: []
        }
      },
      {
        name: 'get_window_state',
        description: 'Read the current window',
        inputSchema: {
          properties: {},
          required: []
        }
      }
    ]
    const client = createClient(serverName, tools, { source: 'plugin', ownerPluginId })
    const privateSnapshots = [
      deferred<{
        content: Array<{ type: string; mimeType: string; data: string }>
        isError: boolean
      }>(),
      deferred<{
        content: Array<{ type: string; mimeType: string; data: string }>
        isError: boolean
      }>()
    ]
    let privateSnapshotIndex = 0
    client.callTool.mockImplementation((toolName: string, args: Record<string, unknown>) => {
      if (toolName === 'click') {
        if (args.include_screenshot === true) {
          return Promise.resolve({
            content: [
              { type: 'text', text: clickText },
              { type: 'image', mimeType: 'image/jpeg', data: 'Y2xpY2s=' }
            ],
            structuredContent: clickFields,
            isError: false
          })
        }
        return Promise.resolve({
          content: clickText,
          structuredContent: clickFields,
          isError: false
        })
      }
      return privateSnapshots[privateSnapshotIndex++].promise
    })
    const publishEvent = vi.fn()
    const observer = {
      shouldCaptureAfterClick: vi.fn(() => true),
      started: vi.fn(),
      completed: vi.fn(),
      failed: vi.fn()
    }
    const providerSettings = createProviderSettings(serverName)
    const manager = new ToolManager(
      providerSettings as never,
      providerSettings as never,
      createServerManager([client]) as never,
      semanticNotifications,
      publishEvent,
      {
        ownsServer: (name) => name === serverName,
        isServerAvailable: (name) => name === serverName,
        getOwnerPluginId: (name) => (name === serverName ? ownerPluginId : undefined),
        getAvailableToolCatalogs: () => [
          {
            pluginId: ownerPluginId,
            serverName,
            displayName: serverName,
            toolCatalog: {
              version: '1',
              tools
            }
          }
        ],
        getAvailableToolServerNames: () => [serverName],
        ensureRunning: vi.fn().mockResolvedValue(undefined)
      },
      observer
    )

    const firstClickArgs = makeClickArgs(10, 20)
    const result = await manager.callTool(
      {
        id: 'cua-click-1',
        type: 'function',
        function: {
          name: 'click',
          arguments: JSON.stringify(firstClickArgs)
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )

    expect(result).toMatchObject({
      toolCallId: 'cua-click-1',
      content: expect.stringContaining(expectedText),
      isError: false,
      ownerPluginId,
      structuredContent: clickFields
    })
    expect(client.callTool).toHaveBeenNthCalledWith(
      1,
      'click',
      firstClickArgs,
      expect.objectContaining({
        toolDefinition: expect.objectContaining({ name: 'click' })
      })
    )
    await vi.waitFor(() => expect(client.callTool).toHaveBeenCalledTimes(2))
    const snapshotArgs = {
      pid: 12,
      window_id: 34,
      ...(mac ? { include_screenshot: true } : {})
    }
    if (mac) {
      const scope = client.callTool.mock.calls[0][2].computerUseScope
      expect(scope).toMatch(/^[a-f0-9]{64}$/)
      expect(client.callTool).toHaveBeenNthCalledWith(2, 'get_window_state', snapshotArgs, {
        computerUseScope: scope,
        computerUsePreview: true
      })
    } else {
      expect(client.callTool).toHaveBeenNthCalledWith(2, 'get_window_state', snapshotArgs)
    }
    expect(observer.shouldCaptureAfterClick).toHaveBeenCalledWith(
      expect.objectContaining({
        toolCallId: 'cua-click-1',
        toolName: 'click',
        conversationId: 'session-1',
        runId: 'run-1'
      })
    )
    expect(observer.started).toHaveBeenCalledWith(
      expect.objectContaining({
        toolCallId: 'cua-click-1:pip-snapshot',
        toolName: 'get_window_state',
        postedClick: mac ? { x: 10, y: 20, snapshotId: 's01234567' } : undefined,
        args: snapshotArgs
      })
    )
    expect(observer.completed).not.toHaveBeenCalled()
    expect(publishEvent).toHaveBeenCalledOnce()
    expect(publishEvent).toHaveBeenCalledWith(
      'mcp.toolCall.result',
      expect.objectContaining({
        functionName: 'click',
        content: expect.stringContaining(expectedText)
      })
    )

    privateSnapshots[0].resolve({
      content: [
        {
          type: 'image',
          mimeType: 'image/png',
          data: 'aW1hZ2U='
        }
      ],
      isError: false
    })
    await vi.waitFor(() => expect(observer.completed).toHaveBeenCalledOnce())

    expect(observer.completed).toHaveBeenCalledWith(
      expect.objectContaining({ toolCallId: 'cua-click-1:pip-snapshot' }),
      expect.objectContaining({
        toolCallId: 'cua-click-1:pip-snapshot',
        content: [
          {
            type: 'image',
            mimeType: 'image/png',
            data: 'aW1hZ2U='
          }
        ]
      })
    )
    expect(publishEvent).toHaveBeenCalledOnce()
    expect(observer.failed).not.toHaveBeenCalled()

    const laterResult = await manager.callTool(
      {
        id: 'cua-click-2',
        type: 'function',
        function: {
          name: 'click',
          arguments: JSON.stringify(makeClickArgs(30, 40))
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )
    expect(laterResult.content).toContain(expectedText)
    expect(publishEvent).toHaveBeenCalledTimes(2)

    const privateFailure = new Error('private snapshot failed')
    privateSnapshots[1].reject(privateFailure)
    await vi.waitFor(() => expect(observer.failed).toHaveBeenCalledOnce())

    expect(observer.failed).toHaveBeenCalledWith(
      expect.objectContaining({ toolCallId: 'cua-click-2:pip-snapshot' }),
      privateFailure
    )
    expect(publishEvent).toHaveBeenCalledTimes(2)

    // Under 'ask' policy, click without include_screenshot must not invoke get_window_state.
    snapshotPolicy = 'ask'
    const askResult = await manager.callTool(
      {
        id: 'cua-click-3',
        type: 'function',
        function: {
          name: 'click',
          arguments: JSON.stringify(makeClickArgs(50, 60))
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )

    expect(askResult.content).toContain(expectedText)
    expect(client.callTool).toHaveBeenCalledTimes(5)
    expect(observer.shouldCaptureAfterClick).toHaveBeenCalledTimes(2)
    expect(observer.started).toHaveBeenCalledTimes(2)

    // Under 'ask' policy on macOS, an approved click with include_screenshot reuses its image without calling get_window_state.
    const reuseResult = await manager.callTool(
      {
        id: 'cua-click-4',
        type: 'function',
        function: {
          name: 'click',
          arguments: JSON.stringify(makeClickArgs(70, 80, { include_screenshot: true }))
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )
    expect(reuseResult.content).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          type: 'text',
          text: expect.stringContaining(expectedText)
        })
      ])
    )
    expect(client.callTool).toHaveBeenCalledTimes(6)
    if (mac) {
      expect(observer.shouldCaptureAfterClick).toHaveBeenCalledTimes(3)
      expect(observer.started).toHaveBeenCalledTimes(3)
      expect(observer.completed).toHaveBeenCalledWith(
        expect.objectContaining({
          toolCallId: 'cua-click-4:pip-snapshot',
          postedClick: { x: 70, y: 80, snapshotId: 's01234567' }
        }),
        expect.objectContaining({
          content: expect.arrayContaining([
            { type: 'image', mimeType: 'image/jpeg', data: 'Y2xpY2s=' }
          ])
        })
      )
    } else {
      expect(observer.shouldCaptureAfterClick).toHaveBeenCalledTimes(2)
      expect(observer.started).toHaveBeenCalledTimes(2)
    }

    // Under 'deny' policy, never capture or emit synthetic preview snapshots even with include_screenshot.
    snapshotPolicy = 'deny'
    await manager.callTool(
      {
        id: 'cua-click-5',
        type: 'function',
        function: {
          name: 'click',
          arguments: JSON.stringify(makeClickArgs(90, 100, { include_screenshot: true }))
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )
    expect(client.callTool).toHaveBeenCalledTimes(7)
    expect(observer.started).not.toHaveBeenCalledWith(
      expect.objectContaining({ toolCallId: 'cua-click-5:pip-snapshot' })
    )
  })

  it('does not privately snapshot failed, invalid-target, or untrusted clicks', async () => {
    const trustedClient = createClient(
      'cua-driver',
      [
        {
          name: 'click',
          description: 'Click the current window',
          inputSchema: {
            properties: {},
            required: []
          }
        }
      ],
      {
        source: 'plugin',
        ownerPluginId: CUA_PLUGIN_ID
      }
    )
    trustedClient.callTool
      .mockResolvedValueOnce({ content: 'click failed', isError: true })
      .mockResolvedValueOnce({
        content: 'clicked',
        structuredContent: createConfirmedCuaClickResult(),
        isError: false
      })
    const trustedObserver = {
      shouldCaptureAfterClick: vi.fn(() => true),
      started: vi.fn(),
      completed: vi.fn(),
      failed: vi.fn()
    }
    const trustedManager = createToolManager(
      createProviderSettings('cua-driver'),
      createServerManager([trustedClient]),
      { 'cua-driver': CUA_PLUGIN_ID },
      { ensureRunning: vi.fn().mockResolvedValue(undefined) },
      trustedObserver
    )

    await trustedManager.callTool(
      {
        id: 'failed-click',
        type: 'function',
        function: {
          name: 'click',
          arguments: '{"pid":12,"window_id":34,"x":10,"y":20}'
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )
    await trustedManager.callTool(
      {
        id: 'missing-window-click',
        type: 'function',
        function: {
          name: 'click',
          arguments: '{"pid":12,"x":10,"y":20}'
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )

    expect(trustedClient.callTool).toHaveBeenCalledTimes(2)
    expect(trustedObserver.shouldCaptureAfterClick).not.toHaveBeenCalled()
    expect(trustedObserver.started).not.toHaveBeenCalled()

    const untrustedClient = createClient(
      'manual-cua',
      [
        {
          name: 'click',
          description: 'Click the current window',
          inputSchema: {
            properties: {},
            required: []
          }
        }
      ],
      {
        source: 'manual',
        sourceId: 'com.deepchat.plugins.cua'
      }
    )
    const untrustedObserver = {
      shouldCaptureAfterClick: vi.fn(() => true),
      started: vi.fn(),
      completed: vi.fn(),
      failed: vi.fn()
    }
    const untrustedManager = createToolManager(
      createProviderSettings('manual-cua'),
      createServerManager([untrustedClient]),
      {},
      {},
      untrustedObserver
    )

    await untrustedManager.callTool(
      {
        id: 'untrusted-click',
        type: 'function',
        function: {
          name: 'click',
          arguments: '{"pid":12,"window_id":34,"x":10,"y":20}'
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )

    expect(untrustedClient.callTool).toHaveBeenCalledOnce()
    expect(untrustedObserver.shouldCaptureAfterClick).not.toHaveBeenCalled()
    expect(untrustedObserver.started).not.toHaveBeenCalled()
  })

  it('does not trust a non-plugin server that spoofs the CUA source id', async () => {
    const client = createClient(
      'spoofed-cua',
      [
        {
          name: 'get_window_state',
          description: 'Read the current window',
          inputSchema: {
            properties: {},
            required: []
          }
        }
      ],
      {
        source: 'manual',
        sourceId: 'com.deepchat.plugins.cua'
      }
    )
    const observer = {
      started: vi.fn(),
      completed: vi.fn(),
      failed: vi.fn()
    }
    const manager = createToolManager(
      createProviderSettings('spoofed-cua'),
      createServerManager([client]),
      {},
      {},
      observer
    )

    await manager.callTool(
      {
        id: 'spoofed-cua-state',
        type: 'function',
        function: {
          name: 'get_window_state',
          arguments: '{"pid":12,"window_id":34}'
        },
        conversationId: 'session-1'
      },
      { runId: 'run-1' }
    )

    expect(client.callTool).toHaveBeenCalledOnce()
    expect(observer.started).not.toHaveBeenCalled()
    expect(observer.completed).not.toHaveBeenCalled()
    expect(observer.failed).not.toHaveBeenCalled()
  })

  it('fails CUA Windows launch quickly for unresolved macOS bundle ids', async () => {
    const client = createClient('cua-driver', [], {
      source: 'plugin',
      ownerPluginId: 'com.deepchat.plugins.cua'
    })
    client.callTool.mockResolvedValue({
      structuredContent: {
        apps: [
          {
            name: 'Notepad',
            aumid: 'Microsoft.WindowsNotepad_8wekyb3d8bbwe!App'
          }
        ]
      },
      content: [],
      isError: false
    })
    const providerSettings = createProviderSettings('cua-driver')
    const manager = createToolManager(
      providerSettings as never,
      createServerManager([client]) as never
    )

    const prepared = await (manager as any).prepareCuaWindowsLaunchArgs(client, {
      bundle_id: 'com.apple.TextEdit'
    })

    expect(prepared.error).toContain("Windows app target 'com.apple.TextEdit' was not found")
    expect(client.callTool).toHaveBeenCalledWith('list_apps', {})
  })
})
