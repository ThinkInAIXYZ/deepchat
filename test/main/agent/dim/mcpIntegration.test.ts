import { randomUUID } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { expect, it, vi } from 'vitest'
import { DimModelBridge } from '@/agent/dim/modelBridge'
import { DimMcp } from '@/agent/dim/mcp'
import { DimProductGateway } from '@/agent/dim/productGateway'
import { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { McpOAuthManager } from '@/mcp/mcpOAuthManager'
import { nativeMcpSessionConfiguration } from '@/mcp/nativeSessionConfiguration'
import { McpOAuthCredentialStore } from '@/mcp/oauthCredentialStore'
import type { MCPServerConfig } from '@shared/types/mcp'

vi.unmock('fs')
vi.unmock('node:fs')

it.runIf(process.env.DEEPCHAT_DIM_SMOKE === '1')(
  'refreshes only the rejected native MCP grant once on the next concurrent export',
  async () => {
    const profile = await mkdtemp(path.join(os.tmpdir(), 'dc-mcp-'))
    let refreshes = 0
    let status = 200
    let rejections = 0
    const initial = randomUUID()
    const rotated = randomUUID()
    const other = randomUUID()
    const fixture = createServer(async (request, response) => {
      let body = ''
      for await (const chunk of request) body += chunk
      const json = (result: object) => {
        response.writeHead(200, { 'Content-Type': 'application/json' })
        response.end(JSON.stringify(result))
      }
      if (request.url?.includes('oauth-protected-resource'))
        return json({ resource: endpoint, authorization_servers: [issuer] })
      if (request.url?.includes('oauth-authorization-server'))
        return json({
          issuer,
          authorization_endpoint: issuer + '/authorize',
          token_endpoint: issuer + '/token',
          response_types_supported: ['code'],
          grant_types_supported: ['authorization_code', 'refresh_token'],
          token_endpoint_auth_methods_supported: ['none']
        })
      if (
        request.url === '/token' &&
        new URLSearchParams(body).get('grant_type') === 'refresh_token'
      ) {
        refreshes++
        return json({ access_token: rotated, token_type: 'Bearer', expires_in: 3600 })
      }
      if (request.method !== 'POST') return response.writeHead(405).end()
      if (request.headers.authorization === `Bearer ${initial}` && status !== 200) {
        rejections++
        return response.writeHead(status).end()
      }
      const { method, id } = JSON.parse(body)
      if (id === undefined) return response.writeHead(202).end()
      const result =
        method === 'initialize'
          ? {
              protocolVersion: '2025-03-26',
              capabilities: { tools: {} },
              serverInfo: { name: 'fixture', version: '1' }
            }
          : { tools: [] }
      json({ jsonrpc: '2.0', id, result })
    })
    await new Promise<void>((resolve) => fixture.listen(0, '127.0.0.1', resolve))
    const issuer = `http://127.0.0.1:${(fixture.address() as { port: number }).port}`
    const endpoint = issuer + '/mcp'
    const store = new McpOAuthCredentialStore(path.join(profile, 'credentials.json'))
    const manager = new McpOAuthManager(store, vi.fn())
    const server = (token: string): MCPServerConfig => {
      const identity = { serverId: randomUUID(), configGeneration: 1, bindingHash: 'a'.repeat(64) }
      store.saveEntry(identity.serverId, {
        binding: {
          ...identity,
          endpoint,
          authorizationServerIssuer: issuer,
          protectedResourceUrl: endpoint,
          clientId: 'fixture'
        },
        clientInformation: { client_id: 'fixture', issuer },
        tokens: {
          access_token: token,
          refresh_token: randomUUID(),
          token_type: 'Bearer',
          issuer,
          expires_in: 3600
        },
        tokenExpiresAt: Date.now() + 3_600_000
      })
      return {
        ...identity,
        enabled: true,
        type: 'http',
        baseUrl: endpoint,
        command: '',
        args: [],
        env: {},
        descriptions: '',
        icons: ''
      }
    }
    const servers = { first: server(initial), second: server(other) }
    const select = async () =>
      (
        await nativeMcpSessionConfiguration({
          servers,
          enabled: true,
          pluginOwns: () => false,
          stdio: async () => null,
          authorization: (name, config) => manager.nativeAuthorization(name, config)
        })
      ).servers
    const gateway = new DimProductGateway({
      resolve: async () => ({ version: '1', tools: [], execute: async () => ({ content: '' }) }),
      mcpAuthRejected: (lease) => manager.rejectNativeAuthorization(lease)
    })
    const host = new DimRuntimeSupervisor({
      runtimeRoot: path.resolve(process.env.DEEPCHAT_DIM_TEST_RUNTIME_ROOT ?? 'runtime/dim'),
      nodeExecutable: path.resolve(
        'runtime/node',
        process.platform === 'win32' ? 'node.exe' : 'bin/node'
      ),
      profileRoot: profile,
      nativePlugins: true,
      gateway
    })
    let selection = select
    const mcp = new DimMcp({
      host,
      isCurrent: () => true,
      resolve: () => selection(),
      failed: vi.fn()
    })
    try {
      const client = await host.start()
      const model = await new DimModelBridge(host).configure({
        key: 'mcp-fixture',
        displayName: 'MCP fixture',
        connection: {
          driverKind: 'openai-compatible',
          baseUrl: issuer + '/v1',
          auth: { type: 'anonymous' }
        },
        model: {
          modelId: 'fixture',
          displayName: 'Fixture',
          status: 'active',
          capabilities: {
            modalities: ['text'],
            structuredOutput: false,
            vision: false,
            audio: false,
            reasoning: false,
            contextWindow: 65536,
            maxOutputTokens: 4096,
            toolCalling: true,
            streaming: true
          }
        }
      })
      const { sessionId } = await client.call<{ sessionId: string }>('deepchat.host.launch', {
        cwd: profile,
        model: { ...model }
      })
      const binding = {
        sessionId,
        dimSessionId: sessionId,
        branchId: 'main',
        generation: 1,
        cursor: '0',
        nextOrderSeq: 1,
        activeTurnId: null,
        assistantMessageId: null,
        status: 'idle' as const
      }
      await mcp.refresh(binding)
      await mcp.close(sessionId)
      const old = await select()
      status = 403
      await expect(mcp.refresh(binding)).rejects.toThrow()
      status = 401
      await expect(mcp.refresh(binding)).rejects.toThrow()
      expect(rejections).toBe(2)
      expect(refreshes).toBe(0)
      const batch = await Promise.all(Array.from({ length: 8 }, select))
      for (const { first, second } of batch) {
        expect(first.type !== 'stdio' && first.headers.Authorization === `Bearer ${rotated}`).toBe(
          true
        )
        expect(second.type !== 'stdio' && second.headers.Authorization === `Bearer ${other}`).toBe(
          true
        )
      }
      expect(refreshes).toBe(1)
      // A different session may still have the old header mounted after rotation.
      selection = async () => old
      await expect(mcp.refresh(binding)).rejects.toThrow()
      expect(rejections).toBe(3)
      selection = select
      await mcp.refresh(binding)
      await mcp.refresh(binding)
      expect(refreshes).toBe(1)
    } finally {
      await mcp.stop()
      await host.stop()
      await gateway.stop()
      fixture.closeAllConnections()
      await new Promise<void>((resolve) => fixture.close(() => resolve()))
      await rm(profile, { recursive: true, force: true })
    }
  },
  60_000
)
