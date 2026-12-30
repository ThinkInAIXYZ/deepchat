import { EventEmitter } from 'node:events'
import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { webContents } from 'electron'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { OAuthService } from '@/provider/auth'
import { TraceEngineAuth } from '@/provider/auth/traceEngine'
import type { LLM_PROVIDER } from '@shared/types/provider'

const home = vi.hoisted(() => ({ dir: '' }))

vi.mock('node:os', async (importOriginal) => ({
  ...(await importOriginal<typeof import('node:os')>()),
  homedir: () => home.dir
}))
vi.mock('@/provider/auth/chatgpt', () => ({ initializeGlobalChatGPTAuth: vi.fn() }))
vi.mock('@/provider/auth/xaiGrok', () => ({ initializeGlobalXaiGrokAuth: vi.fn() }))

type Reply = [status: number, body: Record<string, unknown>]

describe('Trace Engine connection', () => {
  let server: Server
  let port: number
  let tokenReplies: Reply[]
  let requests: Array<{ url?: string; body: Record<string, string> }>

  beforeEach(async () => {
    home.dir = await mkdtemp(path.join(tmpdir(), 'trace-engine-'))
    vi.stubEnv('APPDATA', home.dir)
    vi.stubEnv('XDG_CONFIG_HOME', home.dir)
    tokenReplies = []
    requests = []
    server = createServer(async (request, response) => {
      const chunks: Buffer[] = []
      for await (const chunk of request) chunks.push(chunk as Buffer)
      requests.push({ url: request.url, body: JSON.parse(Buffer.concat(chunks).toString()) })
      const reply: Reply | undefined =
        request.url === '/oauth/device_authorization'
          ? [200, { device_code: 'device-1', user_code: 'TULIP-42', expires_in: 300, interval: 1 }]
          : tokenReplies.shift()
      // With no reply queued, hold the request open as Trace Engine does while the user decides.
      if (reply) response.writeHead(reply[0]).end(JSON.stringify(reply[1]))
    })
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
    port = (server.address() as AddressInfo).port
    const state =
      process.platform === 'darwin'
        ? path.join(home.dir, 'Library', 'Application Support', 'TraceEngine')
        : path.join(home.dir, 'TraceEngine')
    await mkdir(state, { recursive: true })
    await writeFile(path.join(state, 'gateway.json'), JSON.stringify({ port }))
  })

  afterEach(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
    await rm(home.dir, { recursive: true, force: true })
    vi.unstubAllEnvs()
  })

  const approved = (): Reply => [
    200,
    { access_token: 'issued-key', base_url: `http://127.0.0.1:${port}/v1` }
  ]

  it('returns the address and key once the user approves', async () => {
    tokenReplies = [[400, { error: 'authorization_pending' }], approved()]
    const auth = new TraceEngineAuth()

    await expect(auth.begin()).resolves.toBe('TULIP-42')
    await expect(auth.waitForApproval()).resolves.toEqual({
      baseUrl: `http://127.0.0.1:${port}/v1`,
      apiKey: 'issued-key'
    })
    expect(requests[0].body).toEqual({ client_name: 'DeepChat' })
    expect(requests.at(-1)?.body.device_code).toBe('device-1')
  })

  it.each(['access_denied', 'expired_token', 'something_else'])('fails on %s', async (error) => {
    tokenReplies = [[400, { error }]]
    const auth = new TraceEngineAuth()
    await auth.begin()
    await expect(auth.waitForApproval()).rejects.toThrow()
  })

  it('rejects an address on another computer', async () => {
    tokenReplies = [[200, { access_token: 'issued-key', base_url: 'https://example.com/v1' }]]
    const auth = new TraceEngineAuth()
    await auth.begin()
    await expect(auth.waitForApproval()).rejects.toThrow()
  })

  it('does not follow redirects', async () => {
    let redirected = false
    const other = createServer((_request, response) => {
      redirected = true
      response.end('{}')
    })
    await new Promise<void>((resolve) => other.listen(0, '127.0.0.1', resolve))
    const auth = new TraceEngineAuth()
    await auth.begin()
    server.removeAllListeners('request')
    server.on('request', (_request, response) => {
      const { port: otherPort } = other.address() as AddressInfo
      response.writeHead(307, { Location: `http://127.0.0.1:${otherPort}/` }).end()
    })
    await expect(auth.waitForApproval()).rejects.toThrow()
    expect(redirected).toBe(false)
    await new Promise((resolve) => other.close(resolve))
  })

  it('drops a request cancelled before the code arrives', async () => {
    const auth = new TraceEngineAuth()
    const starting = auth.begin()
    auth.cancel()
    await expect(starting).rejects.toThrow()
    await expect(auth.waitForApproval()).resolves.toBeNull()
  })

  it('returns nothing when cancelled while waiting', async () => {
    const auth = new TraceEngineAuth()
    await auth.begin()
    const waiting = auth.waitForApproval()
    await vi.waitFor(() => expect(requests).toHaveLength(2))
    auth.cancel()
    await expect(waiting).resolves.toBeNull()
  })

  describe('from a settings window', () => {
    const provider: LLM_PROVIDER = {
      id: 'trace-engine',
      name: 'Trace Engine',
      apiType: 'openai-completions',
      apiKey: '',
      baseUrl: 'http://127.0.0.1:47631/v1',
      enable: true
    }
    let windows: Map<number, EventEmitter>
    let setProviderById: ReturnType<typeof vi.fn>
    let service: OAuthService

    beforeEach(() => {
      windows = new Map(
        [1, 2].map((id) => [id, Object.assign(new EventEmitter(), { isDestroyed: () => false })])
      )
      vi.mocked(webContents.fromId).mockImplementation(
        (id) => windows.get(id) as unknown as Electron.WebContents
      )
      setProviderById = vi.fn()
      service = new OAuthService(
        { getProviderById: (id) => ({ ...provider, id }), setProviderById },
        vi.fn()
      )
    })

    afterEach(() => {
      vi.mocked(webContents.fromId).mockReset()
    })

    const tokenRequests = () => requests.filter(({ url }) => url === '/oauth/token')

    it('saves the connection on the Trace Engine provider only', async () => {
      tokenReplies = [approved()]
      await service.beginTraceEngineConnect(1)
      await expect(service.finishTraceEngineConnect('openai')).rejects.toThrow()
      expect(setProviderById).not.toHaveBeenCalled()

      tokenReplies = [approved()]
      await service.beginTraceEngineConnect(1)
      await expect(service.finishTraceEngineConnect('trace-engine')).resolves.toBe(true)
      expect(setProviderById).toHaveBeenCalledWith('trace-engine', {
        ...provider,
        apiKey: 'issued-key',
        baseUrl: `http://127.0.0.1:${port}/v1`
      })
      expect(windows.get(1)?.eventNames()).toEqual([])
    })

    it.each([
      ['closes', 'destroyed', undefined],
      ['reloads', 'did-start-navigation', { isMainFrame: true, isSameDocument: false }]
    ])('writes nothing when the window %s before a late approval', async (_, event, details) => {
      let approveLate = () => {}
      await service.beginTraceEngineConnect(1)
      server.prependListener('request', (_request, response) => {
        const [status, body] = approved()
        approveLate = () => response.writeHead(status).end(JSON.stringify(body))
      })
      const finishing = service.finishTraceEngineConnect('trace-engine')
      await vi.waitFor(() => expect(tokenRequests()).toHaveLength(1))

      windows.get(1)?.emit(event, details)
      approveLate()

      await expect(finishing).resolves.toBe(false)
      expect(setProviderById).not.toHaveBeenCalled()
      expect(windows.get(1)?.eventNames()).toEqual([])
    })

    it('stops when the window closes before the code arrives', async () => {
      const starting = service.beginTraceEngineConnect(1)
      windows.get(1)?.emit('destroyed')
      await expect(starting).rejects.toThrow()
      await expect(service.finishTraceEngineConnect('trace-engine')).resolves.toBe(false)
      expect(tokenRequests()).toHaveLength(0)
    })

    it('keeps waiting when the settings page changes section', async () => {
      await service.beginTraceEngineConnect(1)
      windows.get(1)?.emit('did-start-navigation', { isMainFrame: true, isSameDocument: true })
      tokenReplies = [approved()]
      await expect(service.finishTraceEngineConnect('trace-engine')).resolves.toBe(true)
    })

    it('leaves a newer request alone when the earlier window closes', async () => {
      await service.beginTraceEngineConnect(1)
      const earlier = service.finishTraceEngineConnect('trace-engine')
      await vi.waitFor(() => expect(tokenRequests()).toHaveLength(1))

      await service.beginTraceEngineConnect(2)
      await expect(earlier).resolves.toBe(false)
      windows.get(1)?.emit('destroyed')
      expect(windows.get(2)?.listenerCount('destroyed')).toBe(1)

      tokenReplies = [approved()]
      await expect(service.finishTraceEngineConnect('trace-engine')).resolves.toBe(true)
      expect(setProviderById).toHaveBeenCalledTimes(1)
    })
  })
})
