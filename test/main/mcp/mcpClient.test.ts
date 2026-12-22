import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { McpClient } from '../../../src/main/mcp/mcpClient'
import { ToolchainService } from '../../../src/main/toolchains/service'
import { ToolchainResolutionError } from '../../../src/main/toolchains/errors'
import path from 'path'
import fs from 'fs'
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio'
import { ProtocolError, Client, ProtocolErrorCode } from '@modelcontextprotocol/client'

const fsExistsSyncMock = vi.hoisted(() => vi.fn())
const terminateProcessTreeMock = vi.hoisted(() => vi.fn().mockResolvedValue(true))
const childProcessRegistryMock = vi.hoisted(() => ({
  record: vi.fn(),
  clear: vi.fn(),
  terminateOwnedProcess: vi.fn(),
  reapStaleOnce: vi.fn().mockResolvedValue(null)
}))

vi.mock('@/agent/shared/process/childProcessRegistry', () => ({
  childProcessRegistry: childProcessRegistryMock
}))

vi.mock('electron', () => ({
  app: {
    getPath: vi.fn((pathType: string) => {
      if (pathType === 'home') return '/mock/home'
      return '/mock/app'
    }),
    getAppPath: vi.fn(() => '/mock/app'),
    getVersion: vi.fn(() => '1.0.0')
  }
}))

vi.mock('fs', () => ({
  existsSync: fsExistsSyncMock,
  default: {
    existsSync: fsExistsSyncMock
  }
}))

const presenterMocks = vi.hoisted(() => ({
  handleSamplingRequest: vi.fn(),
  cancelSamplingRequest: vi.fn(),
  handleElicitationRequest: vi.fn(),
  cancelElicitationRequest: vi.fn(),
  generateCompletionStandalone: vi.fn(),
  getProviderModels: vi.fn(),
  getCustomModels: vi.fn()
}))

const mockHandleSamplingRequest = presenterMocks.handleSamplingRequest
const mockCancelSamplingRequest = presenterMocks.cancelSamplingRequest
const mockHandleElicitationRequest = presenterMocks.handleElicitationRequest
const mockCancelElicitationRequest = presenterMocks.cancelElicitationRequest
const mockGenerateCompletionStandalone = presenterMocks.generateCompletionStandalone
const mockGetProviderModels = presenterMocks.getProviderModels
const mockGetCustomModels = presenterMocks.getCustomModels

function createMcpClient(
  serverName: string,
  serverConfig: Record<string, unknown>,
  npmRegistry: string | null = null,
  uvRegistry: string | null = null,
  mcpOAuthManager?: ConstructorParameters<typeof McpClient>[4],
  inMemoryServerFactory?: ConstructorParameters<typeof McpClient>[5],
  resolveMcpBindings?: NonNullable<ConstructorParameters<typeof McpClient>[6]>['resolveMcpBindings']
): McpClient {
  return new McpClient(
    serverName,
    serverConfig,
    npmRegistry,
    uvRegistry,
    mcpOAuthManager,
    inMemoryServerFactory,
    {
      resolveMcpBindings,
      sampling: {
        handleSamplingRequest: mockHandleSamplingRequest,
        cancelSamplingRequest: mockCancelSamplingRequest
      },
      elicitation: {
        handleElicitationRequest: mockHandleElicitationRequest,
        cancelElicitationRequest: mockCancelElicitationRequest
      },
      completion: {
        generateCompletionStandalone: mockGenerateCompletionStandalone
      },
      config: {
        getProviderModels: mockGetProviderModels,
        getCustomModels: mockGetCustomModels
      }
    },
    vi.fn(),
    vi.fn()
  )
}

const createLargeToolCatalog = () =>
  Array.from({ length: 151 }, (_, toolIndex) => ({
    name: `tool_${toolIndex}`,
    description: `Tool ${toolIndex}`,
    inputSchema: {
      type: 'object',
      properties: Object.fromEntries(
        Array.from({ length: 22 }, (_, propertyIndex) => [
          `field_${propertyIndex}`,
          {
            type: 'string',
            description: `Input field ${propertyIndex} owned by tool ${toolIndex}`
          }
        ])
      )
    }
  }))

const createSdkToolClient = (tools: unknown[], era: 'modern' | 'legacy') => ({
  connect: vi.fn().mockImplementation(async (transport: any) => {
    await transport?.start?.()
  }),
  callTool: vi.fn().mockResolvedValue({ content: [] }),
  listTools: vi.fn().mockResolvedValue({ tools }),
  listPrompts: vi.fn(),
  getPrompt: vi.fn(),
  listResources: vi.fn(),
  readResource: vi.fn(),
  setNotificationHandler: vi.fn(),
  setRequestHandler: vi.fn(),
  getProtocolEra: vi.fn(() => era),
  getServerCapabilities: vi.fn(() => ({ tools: {} }))
})

vi.mock('@/agent/shared/process/processTree', () => ({
  terminateProcessTreeByPid: terminateProcessTreeMock
}))

vi.mock('@modelcontextprotocol/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@modelcontextprotocol/client')>()
  return {
    ...actual,
    Client: vi.fn().mockImplementation(function Client() {
      return {
        connect: vi.fn().mockImplementation(async (transport: any) => {
          await transport?.start?.()
        }),
        callTool: vi.fn(),
        listTools: vi.fn(),
        listPrompts: vi.fn(),
        getPrompt: vi.fn(),
        listResources: vi.fn(),
        readResource: vi.fn(),
        setNotificationHandler: vi.fn(),
        setRequestHandler: vi.fn(),
        getProtocolEra: vi.fn(() => 'modern')
      }
    }),
    SSEClientTransport: vi.fn(),
    InMemoryTransport: {
      createLinkedPair: vi.fn(() => [vi.fn(), vi.fn()])
    },
    StreamableHTTPClientTransport: vi.fn()
  }
})

vi.mock('@modelcontextprotocol/client/stdio', () => {
  const StdioClientTransport = vi.fn().mockImplementation(function StdioClientTransport() {
    return {
      stderr: {
        on: vi.fn()
      },
      close: vi.fn()
    }
  })
  StdioClientTransport.prototype.start = vi.fn().mockResolvedValue(undefined)
  return { StdioClientTransport }
})

describe('McpClient Runtime Command Processing Tests', () => {
  let mockFsExistsSync: any

  beforeEach(() => {
    mockFsExistsSync = vi.mocked(fs.existsSync)
    vi.clearAllMocks()
    mockFsExistsSync.mockReset()
    mockFsExistsSync.mockReturnValue(false)
    vi.spyOn(ToolchainService, 'getInstance').mockReturnValue({
      rewriteCommand: (command: string, args: string[]) => ({ command, args }),
      resolvedBinDirs: () => [],
      prependResolvedToEnv: (env: Record<string, string>) => env,
      resolve: (kind: 'node' | 'uv') => {
        throw new ToolchainResolutionError(
          kind,
          'unconfigured',
          `${kind} toolchain is not configured`
        )
      }
    } as never)

    mockHandleSamplingRequest.mockReset()
    mockCancelSamplingRequest.mockReset()
    mockHandleElicitationRequest.mockReset()
    mockCancelElicitationRequest.mockReset()
    mockGenerateCompletionStandalone.mockReset()
    mockGetProviderModels.mockReset()
    mockGetCustomModels.mockReset()
    vi.mocked(Client).mockImplementation(function Client() {
      return {
        connect: vi.fn().mockImplementation(async (transport: any) => {
          await transport?.start?.()
        }),
        callTool: vi.fn(),
        listTools: vi.fn(),
        listPrompts: vi.fn(),
        getPrompt: vi.fn(),
        listResources: vi.fn(),
        readResource: vi.fn(),
        setNotificationHandler: vi.fn(),
        setRequestHandler: vi.fn(),
        getProtocolEra: vi.fn(() => 'modern')
      } as any
    })
    vi.mocked(StdioClientTransport).mockImplementation(function StdioClientTransport() {
      return {
        stderr: {
          on: vi.fn()
        },
        close: vi.fn()
      } as any
    })
  })

  afterEach(() => {
    ToolchainService.resetForTests()
    vi.unstubAllEnvs()
    vi.clearAllMocks()
  })

  describe('NPX Command Processing', () => {
    it('should keep npx command arguments unchanged for everything server', () => {
      const serverConfig = {
        type: 'stdio',
        command: 'npx',
        args: ['-y', '@modelcontextprotocol/server-everything']
      }

      const client = createMcpClient('everything', serverConfig)

      const processedCommand = (client as any).processCommandWithArgs('npx', [
        '-y',
        '@modelcontextprotocol/server-everything'
      ])

      expect(processedCommand.command).toContain('npx')
      expect(processedCommand.args).toEqual(['-y', '@modelcontextprotocol/server-everything'])
    })
  })

  describe('UVX Command Processing', () => {
    it('should handle uvx command with runtime path replacement', () => {
      const uvRuntimePath = path
        .join('/mock/app/runtime/uv')
        .replace('app.asar', 'app.asar.unpacked')
      const expectedUvxPath =
        process.platform === 'win32'
          ? path.join(uvRuntimePath, 'uvx.exe')
          : path.join(uvRuntimePath, 'uvx')
      vi.spyOn(ToolchainService, 'getInstance').mockReturnValue({
        rewriteCommand: () => ({ command: expectedUvxPath, args: ['osm-mcp-server'] }),
        resolvedBinDirs: () => [],
        prependResolvedToEnv: (env: Record<string, string>) => env,
        resolve: () => ({ rootDir: uvRuntimePath })
      } as never)

      const client = createMcpClient('osm-mcp-server', {
        type: 'stdio',
        command: 'uvx',
        args: ['osm-mcp-server']
      })
      const processedCommand = (client as any).processCommandWithArgs('uvx', ['osm-mcp-server'])

      expect(processedCommand.command.replace(/[\\/]+/g, '/')).toBe(
        expectedUvxPath.replace(/[\\/]+/g, '/')
      )
      expect(processedCommand.args).toEqual(['osm-mcp-server'])
    })
  })

  describe('Other Command Processing', () => {
    it('should not modify unknown commands', () => {
      const serverConfig = {
        type: 'stdio',
        command: 'python',
        args: ['server.py']
      }

      const client = createMcpClient('test', serverConfig)

      const processedCommand = (client as any).processCommandWithArgs('python', ['server.py'])

      expect(processedCommand.command).toBe('python')
      expect(processedCommand.args).toEqual(['server.py'])
    })
  })

  describe('Runtime Path Detection', () => {
    it('should expose resolved toolchain roots from the service', () => {
      vi.spyOn(ToolchainService, 'getInstance').mockReturnValue({
        rewriteCommand: (command: string, args: string[]) => ({ command, args }),
        resolvedBinDirs: () => [],
        prependResolvedToEnv: (env: Record<string, string>) => env,
        resolve: (kind: 'node' | 'uv') => ({
          rootDir: kind === 'uv' ? '/runtime/uv' : '/runtime/node'
        })
      } as never)

      const client = createMcpClient('test', { type: 'stdio' })

      expect((client as any).uvRuntimePath).toBe('/runtime/uv')
      expect((client as any).nodeRuntimePath).toBe('/runtime/node')
    })
  })

  describe('Environment Variable Processing', () => {
    it.each(['line\r\nbreak', 'x'.repeat(32769)])(
      'validates custom header bindings after resolution (%#)',
      async (value) => {
        const client = createMcpClient(
          'reviewed',
          {
            ownerPluginId: 'user.reviewed',
            type: 'http',
            baseUrl: 'https://example.com/mcp',
            environmentVariables: ['TOKEN'],
            customHeaders: { Authorization: 'Bearer ${TOKEN}' }
          },
          null,
          null,
          undefined,
          undefined,
          () => ({ TOKEN: value })
        )
        await expect(client.connect()).rejects.toThrow(/header/i)
      }
    )

    it('should coerce stdio server env values to strings before spawning', async () => {
      const client = createMcpClient('test', {
        type: 'stdio',
        command: 'node',
        args: ['server.js'],
        env: {
          TOKEN: 123,
          EMPTY: null,
          SKIP: undefined,
          PATH: '/custom/bin'
        }
      })

      await client.connect()

      const transportCalls = vi.mocked(StdioClientTransport).mock.calls
      const transportOptions = transportCalls[transportCalls.length - 1][0] as {
        env: Record<string, string>
      }

      expect(transportOptions.env.TOKEN).toBe('123')
      expect(transportOptions.env.EMPTY).toBe('')
      expect(transportOptions.env).not.toHaveProperty('SKIP')
      const pathEnv =
        transportOptions.env.PATH ?? transportOptions.env.Path ?? transportOptions.env.path
      expect(pathEnv).toContain('/custom/bin')
      expect(transportOptions.env.path).toBeUndefined()
    })

    it.each([
      ['omitted', {}],
      ['undefined', { args: undefined }]
    ])('connects a stdio server when args are %s', async (_label, extraConfig) => {
      const client = createMcpClient('optional-args', {
        type: 'stdio',
        command: 'node',
        ...extraConfig
      })

      await expect(client.connect()).resolves.toBe('connected')

      const transportCalls = vi.mocked(StdioClientTransport).mock.calls
      const transportOptions = transportCalls[transportCalls.length - 1][0] as {
        args: string[]
      }
      expect(transportOptions.args).toEqual([])
    })

    it('resolves stdio args bindings when args are provided', async () => {
      vi.stubEnv('MCP_TEST_ARG', 'resolved-arg')
      const client = createMcpClient('bound-args', {
        type: 'stdio',
        command: 'node',
        args: ['${MCP_TEST_ARG}', '~/server.js'],
        environmentVariables: ['MCP_TEST_ARG']
      })

      await client.connect()

      const transportCalls = vi.mocked(StdioClientTransport).mock.calls
      const transportOptions = transportCalls[transportCalls.length - 1][0] as {
        args: string[]
      }
      expect(transportOptions.args).toEqual(['resolved-arg', path.join('/mock/home', 'server.js')])
    })
  })

  describe('Child process registry', () => {
    it('reports an incomplete Freefall disconnect until its original helper is confirmed stopped', async () => {
      const pid = 765
      vi.mocked(StdioClientTransport).mockImplementationOnce(function (this: any) {
        this.stderr = { on: vi.fn() }
        this.close = vi.fn().mockResolvedValue(undefined)
        this.pid = pid
      } as any)
      const client = createMcpClient('freefall', {
        type: 'stdio',
        command: '/plugin/DeepChat Freefall',
        args: [],
        ownerPluginId: 'com.deepchat.plugins.freefall'
      })
      await client.connect()
      const recordId = childProcessRegistryMock.record.mock.calls[0][0].recordId
      childProcessRegistryMock.terminateOwnedProcess
        .mockResolvedValueOnce(false)
        .mockResolvedValueOnce(true)
      await expect(client.disconnect()).rejects.toThrow('shutdown is incomplete')
      expect(client.isActive()).toBe(true)
      await expect(client.connect()).rejects.toThrow('shutdown is incomplete')
      expect(childProcessRegistryMock.clear).not.toHaveBeenCalled()
      await expect(client.disconnect()).resolves.toBeUndefined()
      expect(client.isActive()).toBe(false)
      expect(childProcessRegistryMock.terminateOwnedProcess).toHaveBeenLastCalledWith(
        'mcp-stdio',
        recordId,
        pid
      )
      expect(childProcessRegistryMock.clear).toHaveBeenCalledWith('mcp-stdio', recordId)
    })

    it('keeps the record when process-tree termination is unconfirmed on disconnect', async () => {
      const pid = 765
      vi.mocked(StdioClientTransport).mockImplementationOnce(function (this: any) {
        this.stderr = {
          on: vi.fn()
        }
        this.close = vi.fn().mockResolvedValue(undefined)
        this.pid = pid
      } as any)
      const client = createMcpClient('unconfirmed-server', {
        type: 'stdio',
        command: 'node',
        args: ['server.js']
      })

      await client.connect()
      const recordId = childProcessRegistryMock.record.mock.calls[0][0].recordId

      terminateProcessTreeMock.mockResolvedValueOnce(false)
      await client.disconnect()

      expect(childProcessRegistryMock.clear).not.toHaveBeenCalled()

      terminateProcessTreeMock.mockResolvedValueOnce(true)
      await expect(client.forceTerminateStdioProcessTree('test cleanup')).resolves.toBe(true)
      expect(childProcessRegistryMock.clear).toHaveBeenCalledWith('mcp-stdio', recordId)
    })
  })

  describe('Version negotiation', () => {
    it('retries one timed-out HTTP version negotiation probe', async () => {
      const client = createMcpClient('remote-server', {
        type: 'http',
        baseUrl: 'https://example.com/mcp'
      })

      await client.connect()

      const clientOptions = vi.mocked(Client).mock.calls.at(-1)?.[1]
      expect(clientOptions?.versionNegotiation).toEqual({
        mode: 'auto',
        probe: {
          timeoutMs: 20_000,
          maxRetries: 1
        }
      })
    })
  })

  describe('Unsupported MCP capabilities', () => {
    it('does not call list methods for capabilities the server did not advertise', async () => {
      const sdkClient = {
        connect: vi.fn().mockResolvedValue(undefined),
        callTool: vi.fn(),
        listTools: vi.fn(),
        listPrompts: vi.fn(),
        getPrompt: vi.fn(),
        listResources: vi.fn(),
        listResourceTemplates: vi.fn(),
        readResource: vi.fn(),
        setNotificationHandler: vi.fn(),
        setRequestHandler: vi.fn(),
        getProtocolEra: vi.fn(() => 'modern'),
        getServerCapabilities: vi.fn(() => ({}))
      }
      vi.mocked(Client).mockImplementationOnce(function () {
        return sdkClient as any
      })
      const client = createMcpClient('minimal-server', {
        type: 'stdio',
        command: 'minimal-server',
        args: []
      })

      await expect(client.listTools()).resolves.toEqual([])
      await expect(client.listToolsPage()).resolves.toEqual({ tools: [] })
      await expect(client.listPrompts()).resolves.toEqual([])
      await expect(client.listPromptsPage()).resolves.toEqual({ prompts: [] })
      await expect(client.listResources()).resolves.toEqual([])
      await expect(client.listResourcesPage()).resolves.toEqual({ resources: [] })
      await expect(client.listResourceTemplatesPage()).resolves.toEqual({
        resourceTemplates: []
      })

      expect(sdkClient.listTools).not.toHaveBeenCalled()
      expect(sdkClient.listPrompts).not.toHaveBeenCalled()
      expect(sdkClient.listResources).not.toHaveBeenCalled()
      expect(sdkClient.listResourceTemplates).not.toHaveBeenCalled()
    })

    it('waits for background startup completion before foreground listTools calls', async () => {
      vi.useFakeTimers()
      let resolveConnect: () => void = () => undefined
      const sdkClient = {
        connect: vi.fn(
          () =>
            new Promise<void>((resolve) => {
              resolveConnect = resolve
            })
        ),
        callTool: vi.fn(),
        listTools: vi.fn().mockResolvedValue({ tools: [] }),
        listPrompts: vi.fn(),
        getPrompt: vi.fn(),
        listResources: vi.fn(),
        readResource: vi.fn(),
        setNotificationHandler: vi.fn(),
        setRequestHandler: vi.fn(),
        getProtocolEra: vi.fn(() => 'modern')
      }
      vi.mocked(Client).mockImplementationOnce(function () {
        return sdkClient as any
      })
      const client = createMcpClient('slow-server', {
        type: 'stdio',
        command: 'slow-server',
        args: []
      })

      try {
        const startupResult = client.connect({ phase: 'startup' })
        await vi.advanceTimersByTimeAsync(45_000)
        await expect(startupResult).resolves.toBe('soft-timeout-released')

        const toolsResult = client.listTools()
        await Promise.resolve()

        expect(sdkClient.listTools).not.toHaveBeenCalled()

        resolveConnect()
        await expect(toolsResult).resolves.toEqual([])
        expect(sdkClient.listTools).toHaveBeenCalledTimes(1)
      } finally {
        vi.useRealTimers()
      }
    })

    it('propagates cancellation into SDK tool discovery', async () => {
      const sdkClient = {
        connect: vi.fn().mockResolvedValue(undefined),
        callTool: vi.fn(),
        listTools: vi.fn().mockResolvedValue({ tools: [] }),
        listPrompts: vi.fn(),
        getPrompt: vi.fn(),
        listResources: vi.fn(),
        readResource: vi.fn(),
        setNotificationHandler: vi.fn(),
        setRequestHandler: vi.fn(),
        getProtocolEra: vi.fn(() => 'modern')
      }
      vi.mocked(Client).mockImplementationOnce(function () {
        return sdkClient as any
      })
      const client = createMcpClient('diagnostic-server', {
        type: 'stdio',
        command: 'diagnostic-server',
        args: []
      })
      const controller = new AbortController()

      await expect(client.listTools({ signal: controller.signal })).resolves.toEqual([])

      expect(sdkClient.listTools).toHaveBeenCalledWith(undefined, {
        signal: controller.signal
      })

      controller.abort()
      await expect(client.listTools({ signal: controller.signal })).rejects.toThrow()
      expect(sdkClient.listTools).toHaveBeenCalledOnce()
    })

    it('treats unknown paginated list methods as empty pages', async () => {
      const unsupportedError = new ProtocolError(
        ProtocolErrorCode.MethodNotFound,
        'Unknown list method'
      )
      const sdkClient = {
        connect: vi.fn().mockResolvedValue(undefined),
        callTool: vi.fn(),
        listTools: vi.fn().mockRejectedValue(unsupportedError),
        listPrompts: vi.fn().mockRejectedValue(unsupportedError),
        getPrompt: vi.fn(),
        listResources: vi.fn().mockRejectedValue(unsupportedError),
        listResourceTemplates: vi.fn().mockRejectedValue(unsupportedError),
        readResource: vi.fn(),
        setNotificationHandler: vi.fn(),
        setRequestHandler: vi.fn(),
        getProtocolEra: vi.fn(() => 'modern'),
        getServerCapabilities: vi.fn(() => ({
          tools: {},
          prompts: {},
          resources: {}
        }))
      }
      vi.mocked(Client).mockImplementationOnce(function () {
        return sdkClient as any
      })
      const client = createMcpClient('partial-server', {
        type: 'stdio',
        command: 'partial-server',
        args: []
      })

      await expect(client.listToolsPage()).resolves.toEqual({ tools: [] })
      await expect(client.listPromptsPage()).resolves.toEqual({ prompts: [] })
      await expect(client.listResourcesPage()).resolves.toEqual({ resources: [] })
      await expect(client.listResourceTemplatesPage()).resolves.toEqual({
        resourceTemplates: []
      })
    })
  })

  describe('Tool discovery validation', () => {
    it.each(['modern', 'legacy'] as const)(
      'accepts a large valid %s tool catalog without a catalog-wide key budget',
      async (era) => {
        const tools = createLargeToolCatalog()
        const responseBytes = Buffer.byteLength(JSON.stringify({ tools }), 'utf8')
        expect(responseBytes).toBeGreaterThan(260_000)
        expect(responseBytes).toBeLessThan(275_000)

        const sdkClient = createSdkToolClient(tools, era)
        vi.mocked(Client).mockImplementationOnce(function () {
          return sdkClient as any
        })
        const client = createMcpClient('large-catalog', {
          type: 'stdio',
          command: 'large-catalog',
          args: [],
          forceLegacyWire: era === 'legacy'
        })

        await expect(client.listTools()).resolves.toHaveLength(151)
        await expect(client.listToolsPage()).resolves.toMatchObject({
          tools: expect.arrayContaining([
            expect.objectContaining({ name: 'tool_0' }),
            expect.objectContaining({ name: 'tool_150' })
          ])
        })
      }
    )

    it.each([
      ['modern external', 'modern', {}],
      [
        'plugin-owned legacy',
        'legacy',
        { forceLegacyWire: true, source: 'plugin', ownerPluginId: 'com.deepchat.fixture' }
      ]
    ] as const)('keeps strict schema semantics for %s servers', async (_label, era, config) => {
      const sdkClient = createSdkToolClient(
        [
          {
            name: 'strict_tool',
            inputSchema: {
              type: 'object',
              properties: {
                remote: { $ref: 'https://example.com/input.json' }
              }
            }
          }
        ],
        era
      )
      vi.mocked(Client).mockImplementationOnce(function () {
        return sdkClient as any
      })
      const consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined)
      const client = createMcpClient('strict-server', {
        type: 'stdio',
        command: 'strict-server',
        args: [],
        ...config
      })

      await expect(client.listTools()).rejects.toThrow('remote $ref')

      consoleErrorSpy.mockRestore()
    })
  })

  describe('Path Expansion', () => {
    it('should expand environment variables in paths', () => {
      process.env.TEST_VAR = '/test/value'

      const client = createMcpClient('test', { type: 'stdio' })

      const expandedPath = (client as any).expandPath('/path/${TEST_VAR}/file')

      expect(expandedPath).toBe('/path//test/value/file')

      delete process.env.TEST_VAR
    })
  })

  describe('Tool cancellation', () => {
    const deferred = <T>() => {
      let resolve!: (value: T) => void
      let reject!: (reason?: unknown) => void
      const promise = new Promise<T>((promiseResolve, promiseReject) => {
        resolve = promiseResolve
        reject = promiseReject
      })
      return { promise, resolve, reject }
    }

    const configureConnectedClient = (sdkCallTool: ReturnType<typeof vi.fn>) => {
      const client = createMcpClient('cancellable-server', { type: 'stdio' })
      ;(client as any).client = { callTool: sdkCallTool }
      ;(client as any).isConnected = true
      return client
    }

    it('keeps private preview scope outside model-controlled tool arguments', async () => {
      const call = vi.fn().mockResolvedValue({ content: [] })
      const client = configureConnectedClient(call)
      const args = { pid: 12, window_id: 34, include_screenshot: true }
      const scope = 'a'.repeat(64)
      await client.callTool('get_window_state', args, {
        computerUseScope: scope,
        computerUsePreview: true
      })
      expect(call.mock.calls[0][0]).toEqual({
        name: 'get_window_state',
        arguments: args,
        _meta: { 'deepchat.dev/scope': scope, 'deepchat.dev/preview': true }
      })
    })

    it('rejects promptly when cancellation lands during connection setup', async () => {
      const sdkCallTool = vi.fn()
      const client = configureConnectedClient(sdkCallTool)
      const connection = deferred<any>()
      const connect = vi.spyOn(client, 'connect').mockReturnValue(connection.promise)
      ;(client as any).isConnected = false
      const abortController = new AbortController()

      const callPromise = client.callTool('echo', {}, { signal: abortController.signal })
      await vi.waitFor(() => expect(connect).toHaveBeenCalledOnce())

      abortController.abort()

      await expect(callPromise).rejects.toMatchObject({ name: 'AbortError' })
      expect(sdkCallTool).not.toHaveBeenCalled()
      connection.resolve('connected')
    })
  })

  describe('Elicitation support', () => {
    it('handles a rejected server cancellation without an unhandled rejection', async () => {
      const cancellationError = new Error('cancel failed')
      const consoleWarnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
      mockHandleElicitationRequest.mockImplementationOnce(() => new Promise(() => undefined))
      mockCancelElicitationRequest.mockRejectedValueOnce(cancellationError)
      const controller = new AbortController()
      const client = createMcpClient('server-one', {
        type: 'stdio'
      }) as unknown as {
        handleElicitationCreate(request: unknown, context: unknown): Promise<unknown>
      }

      const pending = client.handleElicitationCreate(
        {
          params: {
            mode: 'url',
            message: 'Open the authorization page',
            url: 'https://example.com/authorize'
          }
        },
        {
          mcpReq: {
            signal: controller.signal
          }
        }
      )
      controller.abort()

      await expect(pending).rejects.toMatchObject({ name: 'AbortError' })
      await new Promise<void>((resolve) => setImmediate(resolve))
      expect(mockCancelElicitationRequest).toHaveBeenCalledWith(
        expect.any(String),
        'cancelled by server'
      )
      expect(consoleWarnSpy).toHaveBeenCalledWith(
        expect.stringContaining('Failed to cancel elicitation request'),
        cancellationError
      )
      consoleWarnSpy.mockRestore()
    })
  })

  describe('Sampling support', () => {
    it('should prepare sampling payload and chat messages from request params', () => {
      const client = createMcpClient('server-one', {
        type: 'stdio',
        description: 'Sample server'
      })

      const params = {
        systemPrompt: 'You are a helpful assistant.',
        maxTokens: 128,
        modelPreferences: {
          costPriority: 0.5,
          hints: [{ name: 'fast' }, { name: null }]
        },
        messages: [
          { role: 'user', content: { type: 'text', text: 'hello' } },
          {
            role: 'assistant',
            content: { type: 'image', mimeType: 'image/jpeg', data: 'aGVsbG8=' }
          }
        ]
      }

      const { payload, chatMessages } = (client as any).prepareSamplingContext('req-123', params)

      expect(payload).toEqual({
        requestId: 'req-123',
        serverName: 'server-one',
        serverLabel: 'Sample server',
        systemPrompt: 'You are a helpful assistant.',
        maxTokens: 128,
        modelPreferences: {
          costPriority: 0.5,
          hints: [{ name: 'fast' }, { name: undefined }]
        },
        requiresVision: true,
        messages: [
          { role: 'user', type: 'text', text: 'hello' },
          {
            role: 'assistant',
            type: 'image',
            dataUrl: 'data:image/jpeg;base64,aGVsbG8=',
            mimeType: 'image/jpeg'
          }
        ]
      })

      expect(chatMessages).toEqual([
        { role: 'system', content: 'You are a helpful assistant.' },
        { role: 'user', content: 'hello' },
        {
          role: 'assistant',
          content: [
            {
              type: 'image_url',
              image_url: { url: 'data:image/jpeg;base64,aGVsbG8=', detail: 'auto' }
            }
          ]
        }
      ])
    })

    it('forwards cancellation through sampling generation without wrapping AbortError', async () => {
      const client = createMcpClient('code-reviewer', { type: 'stdio' })
      const abortController = new AbortController()
      mockHandleSamplingRequest.mockImplementation(async (payload) => ({
        requestId: payload.requestId,
        approved: true,
        providerId: 'provider-1',
        modelId: 'model-42'
      }))
      mockCancelSamplingRequest.mockResolvedValue(undefined)
      mockGenerateCompletionStandalone.mockImplementation(
        (...args: unknown[]) =>
          new Promise((_, reject) => {
            const options = args[5] as { signal?: AbortSignal } | undefined
            options?.signal?.addEventListener('abort', () => reject(options.signal?.reason), {
              once: true
            })
          })
      )

      const generating = (client as any).handleSamplingCreateMessage(
        {
          params: {
            messages: [{ role: 'user', content: { type: 'text', text: 'hello' } }]
          }
        },
        {
          mcpReq: {
            id: 'rpc-generation-cancelled',
            signal: abortController.signal
          }
        }
      )
      await vi.waitFor(() => expect(mockGenerateCompletionStandalone).toHaveBeenCalledOnce())

      abortController.abort()

      await expect(generating).rejects.toMatchObject({ name: 'AbortError' })
      expect(mockGenerateCompletionStandalone).toHaveBeenCalledWith(
        'provider-1',
        expect.any(Array),
        'model-42',
        undefined,
        undefined,
        { signal: abortController.signal, swallowErrors: false }
      )
      const samplingRequestId = mockHandleSamplingRequest.mock.calls[0][0].requestId
      expect(mockCancelSamplingRequest).toHaveBeenCalledWith(
        samplingRequestId,
        'cancelled by server'
      )
    })
  })

  describe('MCP list pagination', () => {
    it('follows nextCursor across pages in listTools and guards against repeated cursors', async () => {
      const client = createMcpClient('paginated-tools', { type: 'stdio' })
      const abortController = new AbortController()
      const sdkListTools = vi
        .fn()
        .mockResolvedValueOnce({
          tools: [{ name: 'tool_1', description: 'First', inputSchema: { type: 'object' } }],
          nextCursor: 'cursor-2'
        })
        .mockResolvedValueOnce({
          tools: [{ name: 'tool_2', description: 'Second', inputSchema: { type: 'object' } }],
          nextCursor: 'cursor-2'
        })

      ;(client as any).isConnected = true
      ;(client as any).client = {
        listTools: sdkListTools,
        getServerCapabilities: () => ({ tools: {} }),
        getProtocolEra: () => 'modern'
      }

      const tools = await client.listTools({ signal: abortController.signal })

      expect(tools.map((tool) => tool.name)).toEqual(['tool_1', 'tool_2'])
      expect(sdkListTools).toHaveBeenCalledTimes(2)
      expect(sdkListTools).toHaveBeenNthCalledWith(1, undefined, {
        signal: abortController.signal
      })
      expect(sdkListTools).toHaveBeenNthCalledWith(
        2,
        { cursor: 'cursor-2' },
        { signal: abortController.signal }
      )
    })

    it('follows nextCursor across pages in listPrompts and guards against repeated cursors', async () => {
      const client = createMcpClient('paginated-prompts', { type: 'stdio', icons: 'icon-p' })
      const sdkListPrompts = vi
        .fn()
        .mockResolvedValueOnce({
          prompts: [{ name: 'prompt_1', description: 'First prompt' }],
          nextCursor: 'p-cursor-2'
        })
        .mockResolvedValueOnce({
          prompts: [{ name: 'prompt_2', description: 'Second prompt' }],
          nextCursor: 'p-cursor-2'
        })

      ;(client as any).isConnected = true
      ;(client as any).client = {
        listPrompts: sdkListPrompts,
        getServerCapabilities: () => ({ prompts: {} })
      }

      const prompts = await client.listPrompts()

      expect(prompts.map((prompt) => prompt.name)).toEqual(['prompt_1', 'prompt_2'])
      expect(sdkListPrompts).toHaveBeenCalledTimes(2)
      expect(sdkListPrompts).toHaveBeenNthCalledWith(1)
      expect(sdkListPrompts).toHaveBeenNthCalledWith(2, { cursor: 'p-cursor-2' })
    })

    it('follows nextCursor across pages in listResources and guards against repeated cursors', async () => {
      const client = createMcpClient('paginated-resources', { type: 'stdio', icons: 'icon-r' })
      const sdkListResources = vi
        .fn()
        .mockResolvedValueOnce({
          resources: [{ uri: 'file:///a', name: 'res_1' }],
          nextCursor: 'r-cursor-2'
        })
        .mockResolvedValueOnce({
          resources: [{ uri: 'file:///b', name: 'res_2' }],
          nextCursor: 'r-cursor-2'
        })

      ;(client as any).isConnected = true
      ;(client as any).client = {
        listResources: sdkListResources,
        getServerCapabilities: () => ({ resources: {} })
      }

      const resources = await client.listResources()

      expect(resources.map((resource) => resource.name)).toEqual(['res_1', 'res_2'])
      expect(sdkListResources).toHaveBeenCalledTimes(2)
      expect(sdkListResources).toHaveBeenNthCalledWith(1)
      expect(sdkListResources).toHaveBeenNthCalledWith(2, { cursor: 'r-cursor-2' })
    })
  })
})
