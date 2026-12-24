import { describe, expect, it, vi } from 'vitest'
import { McpAppHost } from '@/mcp/apps/appHost'
import {
  isValidMcpSandboxUrl,
  mcpAppsPrepareHostViewRoute,
  mcpAppsPrepareHtmlRenderRoute,
  mcpAppsPrepareViewRoute
} from '@shared/contracts/routes/mcp.routes'
import type { McpAppDescriptor, Tool } from '@shared/types/mcp'

const context = { webContentsId: 7, windowId: 11 }
const descriptor: McpAppDescriptor = {
  schemaVersion: 1,
  serverId: 'server-id',
  configGeneration: 3,
  bindingHash: 'binding-hash',
  serverName: 'apps-server',
  toolName: 'render_chart',
  resourceUri: 'ui://chart/index.html',
  resourceMimeType: 'text/html;profile=mcp-app'
}
const tool: Tool = {
  name: 'render_chart',
  inputSchema: { type: 'object', properties: {} },
  annotations: { readOnlyHint: true },
  _meta: {
    ui: {
      resourceUri: descriptor.resourceUri,
      visibility: ['model', 'app']
    }
  }
}

const createHarness = () => {
  let currentConfig = {
    serverId: descriptor.serverId,
    configGeneration: descriptor.configGeneration,
    bindingHash: descriptor.bindingHash,
    enabled: true
  }
  const getMcpServers = vi.fn(async () => ({
    'apps-server': currentConfig
  }))
  const client = {
    isServerRunning: vi.fn(() => true),
    listTools: vi.fn().mockResolvedValue([tool]),
    listToolsPage: vi.fn().mockResolvedValue({ tools: [tool] }),
    readResourceContents: vi.fn().mockResolvedValue([
      {
        uri: descriptor.resourceUri,
        mimeType: descriptor.resourceMimeType,
        text: '<main>Chart</main>'
      }
    ]),
    listResourcesPage: vi
      .fn()
      .mockResolvedValueOnce({
        resources: [],
        nextCursor: 'second-page'
      })
      .mockResolvedValueOnce({
        resources: [
          {
            uri: descriptor.resourceUri,
            name: 'Chart',
            _meta: {
              ui: {
                csp: { connectDomains: ['https://api.example.com'] },
                permissions: { clipboardWrite: {} },
                prefersBorder: false,
                domain: 'charts.example.com'
              }
            }
          }
        ]
      }),
    callTool: vi.fn().mockResolvedValue({
      content: [{ type: 'text', text: 'done' }],
      structuredContent: ['north', 42]
    })
  }
  const instance = {
    instanceId: 'instance-id',
    webContentsId: context.webContentsId,
    windowId: context.windowId,
    conversationId: 'conversation-id',
    messageId: 'message-id',
    blockId: 'block-id',
    descriptor,
    toolInput: { points: [1, 2] },
    html: '<main>Chart</main>',
    csp: { connectDomains: ['https://api.example.com'] },
    permissions: { clipboardWrite: {} },
    prefersBorder: false,
    advisoryDomain: 'charts.example.com',
    expiresAt: Date.now() + 60_000,
    toolAccessSuspended: false
  }
  const registry = {
    create: vi.fn((input: Record<string, unknown>) => ({ ...instance, ...input })),
    assertOwned: vi.fn(() => instance),
    revoke: vi.fn(),
    requestConsent: vi.fn().mockResolvedValue(true),
    submitConsent: vi.fn()
  }
  const permissionBroker = {
    requestAppDecision: vi.fn().mockResolvedValue({ allowed: true })
  }
  const validateSource = vi.fn(() => true)
  const readHtmlRenderSource = vi.fn<
    (input: { conversationId: string; messageId: string; blockId: string }) => {
      title: string
      html: string
      panelId: string
    } | null
  >(() => ({ title: 'Revenue', html: '<main>Revenue</main>', panelId: 'panel-1' }))
  const host = new McpAppHost({
    settings: {
      getMcpServers
    } as never,
    serverManager: {
      getClient: vi.fn(() => client)
    } as never,
    permissionBroker: permissionBroker as never,
    registry: registry as never,
    ensureServerRunning: vi.fn(),
    getPermissionMode: vi.fn().mockResolvedValue('default'),
    validateSource,
    readHtmlRenderSource,
    listHtmlRenderSections: vi.fn(() => []),
    persistModelContext: vi.fn(() => true)
  })

  return {
    client,
    host,
    permissionBroker,
    registry,
    validateSource,
    readHtmlRenderSource,
    setConfig: (config: typeof currentConfig) => {
      currentConfig = config
    }
  }
}

describe('MCP App host', () => {
  it('prepares an html_render page only from its saved block, with no remote hosts in its CSP', async () => {
    const { host, registry, readHtmlRenderSource } = createHarness()
    const input = {
      conversationId: 'conversation-id',
      messageId: 'message-id',
      blockId: 'block-id'
    }

    const prepared = await host.prepareHtmlRenderView(input, context)

    expect(readHtmlRenderSource).toHaveBeenCalledWith(input)
    expect(registry.create).toHaveBeenCalledWith(
      expect.objectContaining({ descriptor: null, title: 'Revenue' })
    )
    expect(prepared.html).toContain('<main>Revenue</main>')
    expect(prepared.html).toContain("'ui/initialize'")
    expect(prepared.csp).toEqual({})

    readHtmlRenderSource.mockReturnValueOnce(null)
    await expect(host.prepareHtmlRenderView(input, context)).rejects.toThrow()
  })

  it('hydrates an exact saved App binding and finds metadata on later resource pages', async () => {
    const { client, host, registry } = createHarness()

    const prepared = await host.prepareView(
      {
        descriptor,
        conversationId: 'conversation-id',
        messageId: 'message-id',
        blockId: 'block-id',
        toolInput: { points: [1, 2] }
      },
      context
    )

    expect(client.listResourcesPage).toHaveBeenNthCalledWith(1, undefined)
    expect(client.listResourcesPage).toHaveBeenNthCalledWith(2, 'second-page')
    expect(registry.create).toHaveBeenCalledWith(
      expect.objectContaining({
        descriptor,
        html: '<main>Chart</main>',
        csp: { connectDomains: ['https://api.example.com'] },
        permissions: { clipboardWrite: {} },
        prefersBorder: false,
        advisoryDomain: 'charts.example.com'
      })
    )
    expect(prepared).toMatchObject({
      instanceId: 'instance-id',
      sandboxUrl: 'mcp-app://instance-id/sandbox.html',
      sandbox: 'allow-scripts allow-same-origin'
    })
  })

  it('does not create an App instance if its binding changes while resources load', async () => {
    const { client, host, registry, setConfig } = createHarness()
    let resolveResource!: (value: Awaited<ReturnType<typeof client.readResourceContents>>) => void
    client.readResourceContents.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveResource = resolve
      })
    )
    const preparing = host.prepareView(
      {
        descriptor,
        conversationId: 'conversation-id',
        messageId: 'message-id',
        blockId: 'block-id',
        toolInput: { points: [1, 2] }
      },
      context
    )
    await vi.waitFor(() => expect(client.readResourceContents).toHaveBeenCalled())

    setConfig({
      serverId: descriptor.serverId,
      configGeneration: descriptor.configGeneration + 1,
      bindingHash: 'changed-binding',
      enabled: true
    })
    resolveResource([
      {
        uri: descriptor.resourceUri,
        mimeType: descriptor.resourceMimeType,
        text: '<main>Chart</main>'
      }
    ])

    await expect(preparing).rejects.toThrow('binding changed')
    expect(registry.create).not.toHaveBeenCalled()
  })

  it('rechecks the App binding after tool consent before dispatch', async () => {
    const { client, host, permissionBroker, setConfig } = createHarness()
    let resolveDecision!: (value: { allowed: boolean }) => void
    permissionBroker.requestAppDecision.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveDecision = resolve
      })
    )
    const call = host.callTool('instance-id', 'render_chart', { region: 'north' }, context)
    await vi.waitFor(() => expect(permissionBroker.requestAppDecision).toHaveBeenCalled())

    setConfig({
      serverId: descriptor.serverId,
      configGeneration: descriptor.configGeneration + 1,
      bindingHash: 'changed-binding',
      enabled: true
    })
    resolveDecision({ allowed: true })

    await expect(call).rejects.toThrow('binding changed')
    expect(client.callTool).not.toHaveBeenCalled()
  })

  it('U01: accepts mcp-app:// and registered loopback NSH sandbox URLs while rejecting external origins', () => {
    const validLoopback =
      'http://127.0.0.1:49215/view/instance-1234567890abcdef/0123456789abcdef0123456789abcdef/index.html'
    const validElectron = 'mcp-app://instance-1234567890abcdef/sandbox.html'
    const invalidUrls = [
      'https://evil.example/view/a/0123456789abcdef0123456789abcdef/index.html',
      'http://example.com/view/a/0123456789abcdef0123456789abcdef/index.html',
      'http://127.0.0.1:49215/other/index.html',
      'http://127.0.0.1:49215/view/a/shorttoken/index.html',
      'http://127.0.0.1:49215/view/a/0123456789abcdef0123456789abcdef/../../etc/passwd',
      'http://127.0.0.1:49215/view/a/0123456789abcdef0123456789abcdef/index.html?x=1',
      'http://localhost:49215/view/a/0123456789abcdef0123456789abcdef/index.html',
      'https://127.0.0.1:49215/view/a/0123456789abcdef0123456789abcdef/index.html',
      'file:///tmp/index.html',
      'javascript:alert(1)'
    ]

    expect(isValidMcpSandboxUrl(validLoopback)).toBe(true)
    expect(isValidMcpSandboxUrl(validElectron)).toBe(true)
    for (const bad of invalidUrls) {
      expect(isValidMcpSandboxUrl(bad), bad).toBe(false)
    }

    const baseHostView = {
      instanceId: 'instance-1234567890abcdef',
      html: '<main>ALPHA-673</main>',
      sandbox: 'allow-scripts allow-same-origin' as const,
      expiresAt: Date.now() + 60_000
    }
    const baseAppView = {
      ...baseHostView,
      tool: {
        name: 'render_chart',
        inputSchema: { type: 'object' }
      }
    }

    for (const sandboxUrl of [validElectron, validLoopback]) {
      expect(
        mcpAppsPrepareHtmlRenderRoute.output.safeParse({ view: { ...baseHostView, sandboxUrl } })
          .success
      ).toBe(true)
      expect(
        mcpAppsPrepareHostViewRoute.output.safeParse({ view: { ...baseHostView, sandboxUrl } })
          .success
      ).toBe(true)
      expect(
        mcpAppsPrepareViewRoute.output.safeParse({ view: { ...baseAppView, sandboxUrl } }).success
      ).toBe(true)
    }

    for (const sandboxUrl of invalidUrls) {
      expect(
        mcpAppsPrepareHtmlRenderRoute.output.safeParse({ view: { ...baseHostView, sandboxUrl } })
          .success
      ).toBe(false)
      expect(
        mcpAppsPrepareHostViewRoute.output.safeParse({ view: { ...baseHostView, sandboxUrl } })
          .success
      ).toBe(false)
      expect(
        mcpAppsPrepareViewRoute.output.safeParse({ view: { ...baseAppView, sandboxUrl } }).success
      ).toBe(false)
    }
  })
})
