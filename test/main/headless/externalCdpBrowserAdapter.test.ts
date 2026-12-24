import { afterEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')

import * as fs from 'node:fs'
import * as http from 'node:http'
import * as os from 'node:os'
import * as path from 'node:path'
import { createHash } from 'node:crypto'
import type { Duplex } from 'node:stream'
import { BrowserPageStatus } from '@shared/types/browser'
import { browserPreviewFrameEvent } from '@shared/contracts/events/browser.events'
import { browserSetPreviewModeRoute } from '@shared/contracts/routes/browser.routes'
import { createDimDesktopTools } from '@/app/dimDesktopTools'
import {
  createExternalCdpBrowserAdapter,
  detectExternalChromiumBinary
} from '@/headless/externalCdpBrowserAdapter'
import { AgentToolManager } from '@/tool/agentTools/agentToolManager'
import { createAgentToolDependencies } from '../tool/agentTools/agentToolDependencies'
import { getYoBrowserToolDefinitions } from '@/tool/browser/definitions'

function encodeWsTextFrame(text: string): Buffer {
  const payload = Buffer.from(text, 'utf8')
  if (payload.length < 126) {
    return Buffer.concat([Buffer.from([0x81, payload.length]), payload])
  }
  const header = Buffer.alloc(4)
  header[0] = 0x81
  header[1] = 126
  header.writeUInt16BE(payload.length, 2)
  return Buffer.concat([header, payload])
}

function decodeWsClientFrames(buf: Buffer): string[] {
  const out: string[] = []
  let pos = 0
  while (pos + 6 <= buf.length) {
    const opcode = buf[pos] & 0x0f
    const masked = (buf[pos + 1] & 0x80) !== 0
    let len = buf[pos + 1] & 0x7f
    let offset = pos + 2
    if (len === 126) {
      if (pos + 8 > buf.length) break
      len = buf.readUInt16BE(pos + 2)
      offset = pos + 4
    }
    if (!masked || offset + 4 + len > buf.length) break
    const mask = buf.subarray(offset, offset + 4)
    const payload = Buffer.alloc(len)
    for (let i = 0; i < len; i += 1) {
      payload[i] = buf[offset + 4 + i] ^ mask[i % 4]
    }
    if (opcode === 0x1) {
      out.push(payload.toString('utf8'))
    }
    pos = offset + 4 + len
  }
  return out
}

describe('ExternalCdpBrowserAdapter (Electron-free YoBrowser CDP)', () => {
  const cleanups: Array<() => Promise<void>> = []

  afterEach(async () => {
    while (cleanups.length > 0) {
      await cleanups.pop()!()
    }
  })

  it('connects to a standard CDP HTTP+WebSocket endpoint, navigates, evaluates, screenshots, and shuts down cleanly', async () => {
    const receivedMethods: string[] = []
    const sockets = new Set<Duplex>()

    const server = http.createServer((req, res) => {
      if (req.url === '/json/list') {
        const addr = server.address()
        const port = typeof addr === 'object' && addr ? addr.port : 0
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(
          JSON.stringify([
            {
              type: 'page',
              url: 'about:blank',
              title: 'Blank',
              webSocketDebuggerUrl: `ws://127.0.0.1:${port}/devtools/page/1`
            }
          ])
        )
        return
      }
      res.writeHead(404)
      res.end()
    })

    server.on('upgrade', (req, socket) => {
      sockets.add(socket)
      const key = req.headers['sec-websocket-key'] ?? ''
      const accept = createHash('sha1')
        .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
        .digest('base64')
      socket.write(
        [
          'HTTP/1.1 101 Switching Protocols',
          'Upgrade: websocket',
          'Connection: Upgrade',
          `Sec-WebSocket-Accept: ${accept}`,
          '\r\n'
        ].join('\r\n')
      )
      socket.on('data', (chunk: Buffer) => {
        for (const decoded of decodeWsClientFrames(chunk)) {
          const cmd = JSON.parse(decoded) as { id: number; method: string }
          receivedMethods.push(cmd.method)
          let result: Record<string, unknown> = {}
          if (cmd.method === 'Runtime.evaluate') {
            result = { result: { value: 'Example Domain' } }
          } else if (cmd.method === 'Page.captureScreenshot') {
            result = { data: 'iVBORw0KGgo=' }
          }
          socket.write(encodeWsTextFrame(JSON.stringify({ id: cmd.id, result })))
        }
      })
    })

    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
    const addr = server.address()
    const port = typeof addr === 'object' && addr ? addr.port : 0

    cleanups.push(async () => {
      for (const s of sockets) s.destroy()
      await new Promise<void>((resolve) => server.close(() => resolve()))
    })

    const adapter = createExternalCdpBrowserAdapter({
      userDataPath: path.join(os.tmpdir(), `deepchat-cdp-test-${Date.now()}`),
      cdpEndpointUrl: `http://127.0.0.1:${port}`
    })
    cleanups.push(() => adapter.shutdown())

    expect(adapter.toolHandler.getToolDefinitions().length).toBeGreaterThanOrEqual(5)

    const statusJson = await adapter.toolHandler.callTool(
      'yo_browser_navigate',
      { url: 'https://example.com' },
      'sess-1'
    )
    const status = JSON.parse(statusJson) as { page: { url: string; title: string } }
    expect(status.page.url).toBe('https://example.com')
    expect(status.page.title).toBe('Example Domain')

    const shotJson = await adapter.toolHandler.callTool('yo_browser_screenshot', {}, 'sess-1')
    expect(JSON.parse(shotJson).dataBase64).toBe('iVBORw0KGgo=')

    await expect(
      adapter.toolHandler.callTool('yo_browser_navigate', { url: 'file:///etc/passwd' }, 'sess-1')
    ).rejects.toThrow(/Only http:\/\/ and https:\/\//)

    expect(receivedMethods).toContain('Page.navigate')
    expect(receivedMethods).toContain('Page.captureScreenshot')
  })

  it('returns null when override binary path does not exist on synthetic platform', () => {
    expect(detectExternalChromiumBinary('/nonexistent/chrome-bin', 'linux')).toBeNull()
  })

  it('T01: dispatches all 5 external CDP browser tools and all 3 Electron YoBrowser tools through AgentToolManager + createDimDesktopTools', async () => {
    const adapter = createExternalCdpBrowserAdapter({
      userDataPath: path.join(os.tmpdir(), `deepchat-cdp-t01-${Date.now()}`)
    })
    cleanups.push(() => adapter.shutdown())

    const runHostCatalog = async (definitions: ReturnType<typeof getYoBrowserToolDefinitions>) => {
      const routedCalls: string[] = []
      const browserCallTool = vi.fn(async (toolName: string) => {
        routedCalls.push(toolName)
        return JSON.stringify({ routed: toolName })
      })
      const desktop = new AgentToolManager({
        providerSettings: { getModelConfig: vi.fn(), isKnownModel: vi.fn() } as never,
        agentSettings: { resolveDeepChatAgentConfig: vi.fn().mockResolvedValue({}) } as never,
        skillSettings: { isEnabled: () => false } as never,
        desktopSettings: {} as never,
        dependencies: createAgentToolDependencies({
          resolveConversationSessionInfo: vi.fn().mockResolvedValue({
            agentType: 'deepchat',
            sessionKind: 'regular'
          }),
          browser: {
            getToolDefinitions: () => definitions,
            callTool: browserCallTool
          } as never
        })
      })
      const buildTools = createDimDesktopTools({
        desktop,
        mcp: { getAllToolDefinitions: vi.fn().mockResolvedValue([]), callTool: vi.fn() },
        cacheImage: vi.fn().mockResolvedValue('imgcache://shot.png'),
        supportsVision: vi.fn().mockResolvedValue(true),
        selection: vi.fn().mockResolvedValue({
          agentId: 'deepchat',
          disabled: [],
          bridgeServerNames: []
        })
      })
      const tools = await buildTools({ sessionId: 'sess-t01' } as never)
      const browserToolNames = definitions.map((d) => d.function.name)
      for (const name of browserToolNames) {
        const entry = tools.find((t) => t.definition.function.name === name)
        expect(entry).toBeDefined()
        const res = await entry!.execute(
          {
            name,
            arguments:
              name.includes('navigate') || name === 'load_url'
                ? { url: 'https://example.com' }
                : {},
            sessionId: 'sess-t01',
            turnId: 'turn-1'
          } as never,
          new AbortController().signal
        )
        expect(res.isError).toBeFalsy()
      }
      return routedCalls
    }

    const nshRouted = await runHostCatalog(adapter.toolHandler.getToolDefinitions())
    expect(nshRouted).toEqual([
      'yo_browser_navigate',
      'yo_browser_screenshot',
      'yo_browser_evaluate',
      'yo_browser_click',
      'yo_browser_type'
    ])

    const electronRouted = await runHostCatalog(getYoBrowserToolDefinitions())
    expect(electronRouted).toEqual(['get_browser_status', 'load_url', 'cdp_send'])

    // Verify yo_browser_navigate network errors surface structured yobrowser_navigation_failed
    const failingDesktop = new AgentToolManager({
      providerSettings: { getModelConfig: vi.fn(), isKnownModel: vi.fn() } as never,
      agentSettings: { resolveDeepChatAgentConfig: vi.fn().mockResolvedValue({}) } as never,
      skillSettings: { isEnabled: () => false } as never,
      desktopSettings: {} as never,
      dependencies: createAgentToolDependencies({
        resolveConversationSessionInfo: vi.fn().mockResolvedValue(null),
        browser: {
          getToolDefinitions: () => adapter.toolHandler.getToolDefinitions(),
          callTool: vi.fn().mockRejectedValue(new Error('net::ERR_CONNECTION_REFUSED'))
        } as never
      })
    })
    const navErr = await failingDesktop.callTool(
      'yo_browser_navigate',
      { url: 'http://127.0.0.1:1/closed' },
      'sess-t01'
    )
    expect(typeof navErr).not.toBe('string')
    if (typeof navErr !== 'string') {
      expect(navErr.rawData?.isError).toBe(true)
      expect(navErr.content).toContain('ERR_CONNECTION_REFUSED')
    }
  })

  it('T03/T04: setPreviewMode satisfies route contract and publishes valid JSON-roundtripped preview frames', async () => {
    const emitted: Array<{ name: string; payload: unknown }> = []
    const sockets = new Set<Duplex>()
    const jpegBytes = Buffer.from([
      0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0xff, 0xd9
    ])
    const jpegBase64 = jpegBytes.toString('base64')

    const server = http.createServer((req, res) => {
      const addr = server.address()
      const port = typeof addr === 'object' && addr ? addr.port : 0
      if (req.url?.startsWith('/json/new')) {
        res.writeHead(200, { 'Content-Type': 'application/json' })
        res.end(
          JSON.stringify({
            id: 'tab-preview-1',
            type: 'page',
            url: 'about:blank',
            title: '',
            webSocketDebuggerUrl: `ws://127.0.0.1:${port}/devtools/page/tab-preview-1`
          })
        )
        return
      }
      if (req.url?.startsWith('/json/close/')) {
        res.writeHead(200)
        res.end('Target is closing')
        return
      }
      res.writeHead(404)
      res.end()
    })

    server.on('upgrade', (req, socket) => {
      sockets.add(socket)
      const key = req.headers['sec-websocket-key'] ?? ''
      const accept = createHash('sha1')
        .update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
        .digest('base64')
      socket.write(
        [
          'HTTP/1.1 101 Switching Protocols',
          'Upgrade: websocket',
          'Connection: Upgrade',
          `Sec-WebSocket-Accept: ${accept}`,
          '\r\n'
        ].join('\r\n')
      )
      socket.on('data', (chunk: Buffer) => {
        for (const decoded of decodeWsClientFrames(chunk)) {
          const cmd = JSON.parse(decoded) as { id: number; method: string }
          let result: Record<string, unknown> = {}
          if (cmd.method === 'Page.captureScreenshot') {
            result = { data: jpegBase64 }
          } else if (cmd.method === 'Page.getLayoutMetrics') {
            result = { layoutViewport: { clientWidth: 1024, clientHeight: 768 } }
          } else if (cmd.method === 'Page.getNavigationHistory') {
            result = {
              currentIndex: 1,
              entries: [
                { id: 1, url: 'https://example.com/a', title: 'A' },
                { id: 2, url: 'https://example.com/b', title: 'B' }
              ]
            }
          }
          socket.write(encodeWsTextFrame(JSON.stringify({ id: cmd.id, result })))
        }
      })
    })

    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
    const addr = server.address()
    const port = typeof addr === 'object' && addr ? addr.port : 0
    cleanups.push(async () => {
      for (const s of sockets) s.destroy()
      await new Promise<void>((resolve) => server.close(() => resolve()))
    })

    const adapter = createExternalCdpBrowserAdapter({
      userDataPath: path.join(os.tmpdir(), `deepchat-cdp-preview-${Date.now()}`),
      cdpEndpointUrl: `http://127.0.0.1:${port}`,
      previewCaptureIntervalMs: 160,
      emitEvent: (name, payload) => emitted.push({ name, payload })
    })
    cleanups.push(() => adapter.shutdown())

    await adapter.loadUrl('sess-p', 'https://example.com/b')
    const startRes = browserSetPreviewModeRoute.output.parse(
      await adapter.setPreviewMode('sess-p', 'capturing', 1, 'run-preview-1')
    )
    expect(startRes).toEqual({ updated: true, surface: 'renderer-canvas' })

    await new Promise((resolve) => setTimeout(resolve, 420))
    const frameEvents = emitted.filter((e) => e.name === 'browser.preview.frame')
    expect(frameEvents.length).toBeGreaterThanOrEqual(2)

    // Verify JSON-RPC serialization round-trip parses cleanly through browserPreviewFrameEvent
    const parsedFrame0 = browserPreviewFrameEvent.payload.parse(
      JSON.parse(JSON.stringify(frameEvents[0].payload))
    )
    const parsedFrame1 = browserPreviewFrameEvent.payload.parse(
      JSON.parse(JSON.stringify(frameEvents[1].payload))
    )
    expect(parsedFrame0.sessionId).toBe('sess-p')
    expect(parsedFrame0.runId).toBe('run-preview-1')
    expect(parsedFrame0.data).toBeInstanceOf(Uint8Array)
    expect(parsedFrame0.data.byteLength).toBe(jpegBytes.byteLength)
    expect(parsedFrame1.sequence).toBeGreaterThan(parsedFrame0.sequence)

    const stopRes = browserSetPreviewModeRoute.output.parse(
      await adapter.setPreviewMode('sess-p', 'stopped', 1, 'run-preview-1')
    )
    expect(stopRes).toEqual({ updated: true, surface: 'none' })
    const countAfterStop = emitted.filter((e) => e.name === 'browser.preview.frame').length
    await new Promise((resolve) => setTimeout(resolve, 350))
    expect(emitted.filter((e) => e.name === 'browser.preview.frame').length).toBe(countAfterStop)
  })

  const hasChrome = Boolean(detectExternalChromiumBinary())
  it.skipIf(!hasChrome)(
    'T02/T04/T05/T06 (real Chrome): isolates tabs per session, tracks history, streams frames, detects connection errors, and runs click/type tools',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const server = http.createServer((req, res) => {
        const reqPath = req.url || '/'
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        if (reqPath === '/form') {
          res.end(`<!doctype html><html><head><title>Local /form</title></head>
            <body style="margin:0;padding:0">
              <input id="box" style="position:fixed;left:10px;top:10px;width:240px;height:40px" />
            </body></html>`)
          return
        }
        res.end(
          `<!doctype html><html><head><title>Local ${reqPath}</title></head><body style="background:${reqPath === '/A2' ? '#16a34a' : '#2563eb'};color:#fff;font-size:48px">Page ${reqPath}</body></html>`
        )
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(() => new Promise<void>((resolve) => server.close(() => resolve())))

      // Dedicated ephemeral server for T06 closed-port error testing
      const closedServer = http.createServer((req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end(
          `<!doctype html><html><head><title>Ephemeral ${req.url}</title></head><body>ok</body></html>`
        )
      })
      await new Promise<void>((resolve) => closedServer.listen(0, '127.0.0.1', () => resolve()))
      const closedAddr = closedServer.address()
      const closedBaseUrl = `http://127.0.0.1:${typeof closedAddr === 'object' && closedAddr ? closedAddr.port : 0}`

      const emitted: Array<{ name: string; payload: unknown }> = []
      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250,
        emitEvent: (name, payload) => emitted.push({ name, payload })
      })
      cleanups.push(() => browser.shutdown())

      const readTitle = async (sessionId: string) => {
        const res = await browser.toolHandler.callTool(
          'yo_browser_evaluate',
          { expression: 'document.title' },
          sessionId
        )
        return (JSON.parse(res) as { result?: { value?: string } }).result?.value
      }

      // T02: Session isolation across /A, /A2 and /B
      await browser.loadUrl('a', `${baseUrl}/A`)
      await browser.loadUrl('a', `${baseUrl}/A2`)
      await browser.loadUrl('b', `${baseUrl}/B`)
      expect(await readTitle('a')).toBe('Local /A2')
      expect(await readTitle('b')).toBe('Local /B')

      await browser.destroySessionBrowser('b')
      expect(await readTitle('a')).toBe('Local /A2')
      expect((await browser.getBrowserStatus('a')).page?.url).toBe(`${baseUrl}/A2`)

      // T04: Real Chrome preview frame streaming + pause
      const previewStart = browserSetPreviewModeRoute.output.parse(
        await browser.setPreviewMode('a', 'capturing', 1, 'run-real-1')
      )
      expect(previewStart).toEqual({ updated: true, surface: 'renderer-canvas' })
      await new Promise((resolve) => setTimeout(resolve, 600))
      const framesPage1 = emitted.filter(
        (e) =>
          e.name === 'browser.preview.frame' &&
          (e.payload as { sessionId?: string }).sessionId === 'a'
      )
      expect(framesPage1.length).toBeGreaterThanOrEqual(1)
      const firstFrameParsed = browserPreviewFrameEvent.payload.parse(
        JSON.parse(JSON.stringify(framesPage1[0].payload))
      )
      expect(firstFrameParsed.data.byteLength).toBeGreaterThan(100)

      await browser.setPreviewMode('a', 'stopped', 1, 'run-real-1')

      // T05: Real Chrome navigation history (goBack / goForward / status sync)
      await browser.loadUrl('hist', `${baseUrl}/one`)
      const stOne = await browser.getBrowserStatus('hist')
      expect(stOne.page?.title).toBe('Local /one')
      expect(stOne.canGoBack).toBe(false)
      expect(stOne.canGoForward).toBe(false)

      await browser.loadUrl('hist', `${baseUrl}/two`)
      const stTwo = await browser.getBrowserStatus('hist')
      expect(stTwo.page?.title).toBe('Local /two')
      expect(stTwo.canGoBack).toBe(true)
      expect(stTwo.canGoForward).toBe(false)

      await browser.goBack('hist')
      const stBack = await browser.getBrowserStatus('hist')
      expect(await readTitle('hist')).toBe('Local /one')
      expect(stBack.page?.url).toBe(`${baseUrl}/one`)
      expect(stBack.page?.title).toBe('Local /one')
      expect(stBack.canGoBack).toBe(false)
      expect(stBack.canGoForward).toBe(true)

      await browser.goForward('hist')
      const stForward = await browser.getBrowserStatus('hist')
      expect(await readTitle('hist')).toBe('Local /two')
      expect(stForward.page?.url).toBe(`${baseUrl}/two`)
      expect(stForward.page?.title).toBe('Local /two')
      expect(stForward.canGoBack).toBe(true)
      expect(stForward.canGoForward).toBe(false)

      // T06: Connection refused on stopped loopback server reports page.status = error (NOT ready), and recovers on healthy URL
      const okEphemeral = await browser.loadUrl('err-sess', `${closedBaseUrl}/ok`)
      expect(okEphemeral.page?.status).toBe(BrowserPageStatus.Ready)

      await new Promise<void>((resolve) => closedServer.close(() => resolve()))
      const failedLoad = await browser.loadUrl('err-sess', `${closedBaseUrl}/closed`)
      expect(failedLoad.loading).toBe(false)
      expect(failedLoad.page?.status).toBe(BrowserPageStatus.Error)

      await new Promise((resolve) => setTimeout(resolve, 440))
      const failedLater = await browser.getBrowserStatus('err-sess')
      expect(failedLater.loading).toBe(false)
      expect(failedLater.page?.status).toBe(BrowserPageStatus.Error)

      await expect(
        browser.toolHandler.callTool(
          'yo_browser_navigate',
          { url: `${closedBaseUrl}/closed-tool` },
          'err-sess'
        )
      ).rejects.toThrow(/ERR_CONNECTION_REFUSED|Failed to load|Navigation failed/i)

      // Recovers cleanly when navigating to a reachable URL
      const recovered = await browser.loadUrl('err-sess', `${baseUrl}/recovered`)
      expect(recovered.page?.status).toBe(BrowserPageStatus.Ready)
      expect(recovered.page?.title).toBe('Local /recovered')

      // T01 end-to-end click + type + screenshot on local form
      await browser.toolHandler.callTool(
        'yo_browser_navigate',
        { url: `${baseUrl}/form` },
        'form-sess'
      )
      await browser.toolHandler.callTool('yo_browser_click', { x: 60, y: 28 }, 'form-sess')
      await browser.toolHandler.callTool(
        'yo_browser_type',
        { text: 'DeepChat CDP OK' },
        'form-sess'
      )
      const valJson = await browser.toolHandler.callTool(
        'yo_browser_evaluate',
        { expression: 'document.getElementById("box").value' },
        'form-sess'
      )
      expect((JSON.parse(valJson) as { result?: { value?: string } }).result?.value).toBe(
        'DeepChat CDP OK'
      )
      const shotJson = await browser.toolHandler.callTool('yo_browser_screenshot', {}, 'form-sess')
      expect((JSON.parse(shotJson) as { dataBase64?: string }).dataBase64?.length).toBeGreaterThan(
        100
      )
    },
    30_000
  )
})
