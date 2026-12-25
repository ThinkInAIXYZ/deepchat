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

  it.skipIf(!hasChrome)(
    'U06/U07/U08/U09/V01/V03/V04/W01 (real Chrome): timeout loading state, superseded nav, untitled reset, evaluate isError, editable guard, external close recovery, abort latency, and dynamic title push',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-wave2-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const slowResponses: http.ServerResponse[] = []
      const server = http.createServer((req, res) => {
        const reqPath = req.url || '/'
        if (reqPath.startsWith('/slow')) {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.write(
            `<!doctype html><html><head><title>loading</title></head><body>WAIT${' '.repeat(2048)}`
          )
          slowResponses.push(res)
          return
        }
        if (reqPath === '/redirect-src') {
          res.writeHead(302, { Location: '/redirect-dest' })
          res.end()
          return
        }
        if (reqPath === '/empty') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<b>untitled</b>')
          return
        }
        if (reqPath === '/readonly') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Read Only</title></head><body><p>Static</p></body></html>'
          )
          return
        }
        if (reqPath === '/editable') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Editable</title></head>
            <body style="margin:0;padding:0">
              <input id="inp" style="position:fixed;left:10px;top:10px;width:200px;height:36px" />
              <div id="ce" contenteditable="true" style="position:fixed;left:10px;top:60px;width:200px;height:36px"></div>
            </body></html>`)
          return
        }
        if (reqPath === '/dynamic-title') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Initial title</title></head><body>
            <h1 id="h">Initial title</h1>
            <script>
              setTimeout(() => { document.title = 'Second title'; document.getElementById('h').textContent = 'Second title'; }, 350);
              setTimeout(() => { document.title = 'Final title'; document.getElementById('h').textContent = 'Final title'; }, 750);
            </script>
          </body></html>`)
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end(
          `<!doctype html><html><head><title>Local ${reqPath}</title></head><body>${reqPath}</body></html>`
        )
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        for (const r of slowResponses) {
          try {
            r.end()
          } catch {
            // ignore
          }
        }
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const emitted: Array<{ name: string; payload: unknown }> = []
      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250,
        emitEvent: (name, payload) => emitted.push({ name, payload })
      })
      cleanups.push(() => browser.shutdown())

      // V01: Brand-new unnavigated session rejects type & click without creating about:blank
      await expect(
        browser.toolHandler.callTool('yo_browser_type', { text: 'ONLY-QA' }, 'fresh-type')
      ).rejects.toThrow(/yo_browser_navigate/i)
      expect((await browser.getBrowserStatus('fresh-type')).initialized).toBe(false)

      await expect(
        browser.toolHandler.callTool('yo_browser_click', { x: 45, y: 40 }, 'fresh-click')
      ).rejects.toThrow(/yo_browser_navigate/i)
      expect((await browser.getBrowserStatus('fresh-click')).initialized).toBe(false)

      // V01: Read-only page without editable focus rejects type; focused input & contentEditable succeed
      await browser.loadUrl('v01-sess', `${baseUrl}/readonly`)
      await expect(
        browser.toolHandler.callTool('yo_browser_type', { text: 'NOPE' }, 'v01-sess')
      ).rejects.toThrow(/No editable element is focused/i)

      await browser.loadUrl('v01-sess', `${baseUrl}/editable`)
      await browser.toolHandler.callTool('yo_browser_click', { x: 40, y: 24 }, 'v01-sess')
      const typedInput = JSON.parse(
        await browser.toolHandler.callTool('yo_browser_type', { text: 'QA73' }, 'v01-sess')
      ) as { typed: number }
      expect(typedInput.typed).toBe(4)
      const readInp = JSON.parse(
        await browser.toolHandler.callTool(
          'yo_browser_evaluate',
          { expression: 'document.getElementById("inp").value' },
          'v01-sess'
        )
      ) as { result?: { value?: string } }
      expect(readInp.result?.value).toBe('QA73')

      await browser.toolHandler.callTool('yo_browser_click', { x: 40, y: 74 }, 'v01-sess')
      const typedCe = JSON.parse(
        await browser.toolHandler.callTool('yo_browser_type', { text: 'CE-OK' }, 'v01-sess')
      ) as { typed: number }
      expect(typedCe.typed).toBe(5)
      const readCe = JSON.parse(
        await browser.toolHandler.callTool(
          'yo_browser_evaluate',
          { expression: 'document.getElementById("ce").textContent' },
          'v01-sess'
        )
      ) as { result?: { value?: string } }
      expect(readCe.result?.value).toBe('CE-OK')

      // U09: AgentToolManager marks script throws and rejected promises as isError=true, while null succeeds
      const manager = new AgentToolManager({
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
            getToolDefinitions: () => browser.toolHandler.getToolDefinitions(),
            callTool: (toolName, args, conversationId, runId, beforeMutation, signal) =>
              browser.toolHandler.callTool(
                toolName,
                args,
                conversationId,
                runId,
                beforeMutation,
                signal
              )
          } as never
        })
      })
      const okNull = await manager.callTool(
        'yo_browser_evaluate',
        { expression: 'null' },
        'v01-sess'
      )
      expect(typeof okNull === 'string' ? false : okNull.rawData?.isError).toBeFalsy()

      const errThrow = await manager.callTool(
        'yo_browser_evaluate',
        { expression: 'document.querySelector("missing").textContent' },
        'v01-sess'
      )
      expect(typeof errThrow).toBe('object')
      if (typeof errThrow !== 'string') {
        expect(errThrow.rawData?.isError).toBe(true)
        expect(errThrow.content).toMatch(/TypeError|null/i)
      }

      const errReject = await manager.callTool(
        'yo_browser_evaluate',
        { expression: 'Promise.reject(new Error("async boom"))' },
        'v01-sess'
      )
      expect(typeof errReject).toBe('object')
      if (typeof errReject !== 'string') {
        expect(errReject.rawData?.isError).toBe(true)
        expect(errReject.content).toMatch(/async boom/i)
      }

      // U08: Untitled page clears previous site's title; next titled page restores it
      const titled = await browser.loadUrl('u08-sess', `${baseUrl}/ok0`)
      expect(titled.page?.title).toBe('Local /ok0')
      const untitled = await browser.loadUrl('u08-sess', `${baseUrl}/empty`)
      expect(untitled.page?.url).toBe(`${baseUrl}/empty`)
      expect(untitled.page?.title).toBe('')
      const untitledLater = await browser.getBrowserStatus('u08-sess')
      expect(untitledLater.page?.title).toBe('')
      const titledAgain = await browser.loadUrl('u08-sess', `${baseUrl}/ok1`)
      expect(titledAgain.page?.title).toBe('Local /ok1')

      // U06: Slow page exceeding timeout returns loading=true / status=Loading (NOT ready), then becomes Ready once finished
      const slowStatus = await browser.loadUrl('u06-sess', `${baseUrl}/slow-u06`, 1_000)
      expect(slowStatus.loading).toBe(true)
      expect(slowStatus.page?.status).toBe(BrowserPageStatus.Loading)
      const slowResp = slowResponses.pop()
      slowResp?.end('COMPLETE</body></html>')
      await vi.waitFor(
        async () => {
          const st = await browser.getBrowserStatus('u06-sess')
          expect(st.loading).toBe(false)
          expect(st.page?.status).toBe(BrowserPageStatus.Ready)
        },
        { timeout: 5_000 }
      )
      const slowBody = JSON.parse(
        await browser.toolHandler.callTool(
          'yo_browser_evaluate',
          { expression: 'document.body.innerText' },
          'u06-sess'
        )
      ) as { result?: { value?: string } }
      expect(slowBody.result?.value).toContain('COMPLETE')

      // U07: Concurrent navigation supersedes earlier slow call instead of reporting newer page as success; redirects still succeed
      const navSlow = browser.loadUrl('u07-sess', `${baseUrl}/slow-u07`, 10_000)
      await new Promise((resolve) => setTimeout(resolve, 250))
      const navNew = browser.loadUrl('u07-sess', `${baseUrl}/new0`, 10_000)
      const [slowSettled, newSettled] = await Promise.allSettled([navSlow, navNew])
      expect(slowSettled.status).toBe('rejected')
      if (slowSettled.status === 'rejected') {
        expect(String(slowSettled.reason)).toMatch(/superseded/i)
      }
      expect(newSettled.status).toBe('fulfilled')
      if (newSettled.status === 'fulfilled') {
        expect(newSettled.value.page?.url).toBe(`${baseUrl}/new0`)
        expect(newSettled.value.page?.status).toBe(BrowserPageStatus.Ready)
      }
      const redirRes = await browser.loadUrl('u07-sess', `${baseUrl}/redirect-src`)
      expect(redirRes.page?.url).toBe(`${baseUrl}/redirect-dest`)
      expect(redirRes.page?.status).toBe(BrowserPageStatus.Ready)

      // V04: Aborting mid-navigation rejects promptly (< 1.5s) and does not break follow-up navigation
      await browser.loadUrl('v04-sess', `${baseUrl}/initial`)
      const abortCtrl = new AbortController()
      const t0 = Date.now()
      setTimeout(() => abortCtrl.abort(new DOMException('User cancelled', 'AbortError')), 200)
      await expect(
        browser.toolHandler.callTool(
          'yo_browser_navigate',
          { url: `${baseUrl}/slow-v04` },
          'v04-sess',
          undefined,
          undefined,
          abortCtrl.signal
        )
      ).rejects.toMatchObject({ name: 'AbortError' })
      expect(Date.now() - t0).toBeLessThan(1_500)
      const afterAbort = await browser.loadUrl('v04-sess', `${baseUrl}/after-abort`)
      expect(afterAbort.page?.url).toBe(`${baseUrl}/after-abort`)
      expect(afterAbort.page?.status).toBe(BrowserPageStatus.Ready)

      // W01: Dynamic document.title changes push browser.status.changed automatically twice without refresh/getStatus
      await browser.loadUrl('w01-sess', `${baseUrl}/dynamic-title`)
      await vi.waitFor(
        () => {
          const titles = emitted
            .filter(
              (e) =>
                e.name === 'browser.status.changed' &&
                (e.payload as { sessionId?: string }).sessionId === 'w01-sess'
            )
            .map(
              (e) => (e.payload as { status?: { page?: { title?: string } } }).status?.page?.title
            )
          expect(titles).toContain('Second title')
          expect(titles).toContain('Final title')
        },
        { timeout: 5_000 }
      )

      // V03: External tab close removes session, emits closed, and subsequent loadUrl recovers cleanly
      const beforeClose = await browser.loadUrl('v03-sess', `${baseUrl}/before-close`)
      const targetId = beforeClose.page?.id
      expect(targetId).toBeTruthy()
      const debugOrigin = (browser as unknown as { debugHttpOrigin: string }).debugHttpOrigin
      await fetch(`${debugOrigin}/json/close/${encodeURIComponent(targetId!)}`)
      await vi.waitFor(
        async () => {
          const st = await browser.getBrowserStatus('v03-sess')
          expect(st.initialized).toBe(false)
          expect(st.page).toBeNull()
        },
        { timeout: 4_000 }
      )
      expect(
        emitted.some(
          (e) =>
            e.name === 'browser.status.changed' &&
            (e.payload as { sessionId?: string; reason?: string }).sessionId === 'v03-sess' &&
            (e.payload as { reason?: string }).reason === 'closed'
        )
      ).toBe(true)
      const afterReopen = await browser.loadUrl('v03-sess', `${baseUrl}/after-close`)
      expect(afterReopen.initialized).toBe(true)
      expect(afterReopen.page?.status).toBe(BrowserPageStatus.Ready)
      expect(afterReopen.page?.url).toBe(`${baseUrl}/after-close`)
    },
    35_000
  )

  it.skipIf(!hasChrome)(
    'V02/X14 (real Chrome): destroy during cold launch prevents abandoned page registration and reuse of profileDir after shutdown succeeds cleanly',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-cold-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const server = http.createServer((req, res) => {
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end(
          `<!doctype html><html><head><title>Page ${req.url}</title></head><body>ok</body></html>`
        )
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(() => new Promise<void>((resolve) => server.close(() => resolve())))

      // V02: destroy while cold Chrome launch is still in progress
      const adapter1 = createExternalCdpBrowserAdapter({ userDataPath })
      cleanups.push(() => adapter1.shutdown())
      const navPromise = adapter1.toolHandler.callTool(
        'yo_browser_navigate',
        { url: `${baseUrl}/abandoned` },
        'abandoned-sess'
      )
      await new Promise((resolve) => setTimeout(resolve, 40))
      await adapter1.destroySessionBrowser('abandoned-sess')
      await expect(navPromise).rejects.toThrow(/destroyed|aborted/i)

      // Wait briefly to ensure background Chrome startup never registers the destroyed session
      await new Promise((resolve) => setTimeout(resolve, 600))
      const abandonedStatus = await adapter1.getBrowserStatus('abandoned-sess')
      expect(abandonedStatus.initialized).toBe(false)
      expect(abandonedStatus.page).toBeNull()

      // Other sessions still work cleanly on the same adapter
      const healthy = await adapter1.loadUrl('other-sess', `${baseUrl}/healthy`)
      expect(healthy.page?.status).toBe(BrowserPageStatus.Ready)
      expect(healthy.page?.title).toBe('Page /healthy')

      // X14: shutdown releases SingletonLock cleanly so a second adapter reusing the exact same userDataPath succeeds
      await adapter1.shutdown()
      const adapter2 = createExternalCdpBrowserAdapter({ userDataPath })
      cleanups.push(() => adapter2.shutdown())
      const reused = await adapter2.loadUrl('reused-sess', `${baseUrl}/reused`)
      expect(reused.page?.status).toBe(BrowserPageStatus.Ready)
      expect(reused.page?.title).toBe('Page /reused')
      await adapter2.shutdown()
    },
    30_000
  )

  it.skipIf(!hasChrome)(
    'W02/W03/W04/W05 (real Chrome): verifies actual typed text (maxlength/number/beforeinput/selection), same-origin iframe focus, slow reload, and slow back/forward/cache/anchor states',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w2w5-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const counts = new Map<string, number>()
      const heldResponses = new Map<string, http.ServerResponse[]>()
      const holdSlow = (key: string, res: http.ServerResponse) => {
        res.writeHead(200, {
          'Content-Type': 'text/html; charset=utf-8',
          'Cache-Control': 'no-store'
        })
        res.write(
          `<!doctype html><html><head><title>loading</title></head><body>WAIT${' '.repeat(2048)}`
        )
        const list = heldResponses.get(key) ?? []
        list.push(res)
        heldResponses.set(key, list)
      }

      const server = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0]
        const hit = (counts.get(reqPath) ?? 0) + 1
        counts.set(reqPath, hit)

        if (reqPath === '/w02-plain') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<!doctype html><html><body><input id="t" /></body></html>')
          return
        }
        if (reqPath === '/w02-select') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<!doctype html><html><body><input id="t" value="hello world" /></body></html>')
          return
        }
        if (reqPath === '/w02-max3') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<!doctype html><html><body><input id="t" maxlength="3" /></body></html>')
          return
        }
        if (reqPath === '/w02-number') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<!doctype html><html><body><input id="t" type="number" /></body></html>')
          return
        }
        if (reqPath === '/w02-prevent') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" onbeforeinput="event.preventDefault()" /></body></html>'
          )
          return
        }
        if (reqPath === '/w02-readonly') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<!doctype html><html><body><input id="t" readonly /></body></html>')
          return
        }
        if (reqPath === '/w03-iframe') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><p id="outer">OUTER</p><iframe id="f" srcdoc="<input id=inner>"></iframe></body></html>'
          )
          return
        }
        if (reqPath === '/w03-iframe-ro') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><iframe id="f" srcdoc="<input id=inner readonly>"></iframe></body></html>'
          )
          return
        }
        if (reqPath === '/w04-reload') {
          if (hit === 1) {
            res.writeHead(200, {
              'Content-Type': 'text/html; charset=utf-8',
              'Cache-Control': 'no-store'
            })
            res.end(
              '<!doctype html><html><head><title>First</title></head><body>FIRST</body></html>'
            )
          } else {
            holdSlow('/w04-reload', res)
          }
          return
        }
        if (reqPath === '/w04-fast') {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store'
          })
          res.end(
            `<!doctype html><html><head><title>Fast ${hit}</title></head><body>FAST-${hit}</body></html>`
          )
          return
        }
        if (reqPath === '/w05-back') {
          if (hit === 1) {
            res.writeHead(200, {
              'Content-Type': 'text/html; charset=utf-8',
              'Cache-Control': 'no-store',
              'Set-Cookie': 'w05=back1; Path=/'
            })
            res.end(
              '<!doctype html><html><head><title>Back1</title></head><body>BACK-INIT</body></html>'
            )
          } else {
            holdSlow('/w05-back', res)
          }
          return
        }
        if (reqPath === '/w05-fwd') {
          if (hit === 1) {
            res.writeHead(200, {
              'Content-Type': 'text/html; charset=utf-8',
              'Cache-Control': 'no-store',
              'Set-Cookie': 'w05=fwd1; Path=/'
            })
            res.end(
              '<!doctype html><html><head><title>Fwd1</title></head><body>FWD-INIT</body></html>'
            )
          } else {
            holdSlow('/w05-fwd', res)
          }
          return
        }
        if (reqPath === '/w05-other') {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store',
            'Set-Cookie': `w05=other-${hit}; Path=/`
          })
          res.end('<!doctype html><html><head><title>Other</title></head><body>OTHER</body></html>')
          return
        }
        if (reqPath === '/w05-cached') {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'max-age=60'
          })
          res.end(
            '<!doctype html><html><head><title>Cached</title></head><body>CACHED</body></html>'
          )
          return
        }
        if (reqPath === '/w05-anchor') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Anchor</title></head><body><div id="a">A</div><div id="b">B</div></body></html>'
          )
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><body>ok</body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        for (const list of heldResponses.values()) {
          for (const r of list) {
            try {
              r.end()
            } catch {
              // ignore
            }
          }
        }
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const browser = createExternalCdpBrowserAdapter({ userDataPath })
      cleanups.push(() => browser.shutdown())

      const manager = new AgentToolManager({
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
            getToolDefinitions: () => browser.toolHandler.getToolDefinitions(),
            callTool: (toolName, args, conversationId, runId, beforeMutation, signal) =>
              browser.toolHandler.callTool(
                toolName,
                args,
                conversationId,
                runId,
                beforeMutation,
                signal
              )
          } as never
        })
      })
      const dimResolver = createDimDesktopTools({
        desktop: manager,
        mcp: {
          getAllToolDefinitions: vi.fn(async () => []),
          callTool: vi.fn(async () => ({ content: '', rawData: { content: '' } }))
        } as never,
        cacheImage: vi.fn(async () => 'imgcache://mock'),
        supportsVision: vi.fn(async () => true),
        selection: vi.fn(async () => ({ agentId: 'deepchat', disabled: [], bridgeServerNames: [] }))
      })
      const dimTools = await dimResolver({ sessionId: 'w02-sess' } as never)
      const dimType = dimTools.find((t) => t.definition.function.name === 'yo_browser_type')!
      expect(dimType).toBeDefined()

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      // W02: plain input succeeds with verified full write
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-plain`)
      await evalVal('w02-sess', 'document.getElementById("t").focus()')
      const plainRes = await dimType.execute(
        {
          id: 'c1',
          name: 'yo_browser_type',
          arguments: { text: 'ABCDEFG' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(plainRes.isError).toBeFalsy()
      expect(JSON.parse(String(plainRes.content))).toMatchObject({
        typed: 7,
        requestedLength: 7,
        status: 'written',
        verified: true
      })
      expect(await evalVal('w02-sess', 'document.getElementById("t").value')).toBe('ABCDEFG')

      // W02: replacing a longer selection reports exact inserted length (not length diff -3)
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-select`)
      await evalVal(
        'w02-sess',
        '(() => { const el = document.getElementById("t"); el.focus(); el.setSelectionRange(6, 11); })()'
      )
      const selRes = await dimType.execute(
        {
          id: 'c2',
          name: 'yo_browser_type',
          arguments: { text: 'QA' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(selRes.isError).toBeFalsy()
      expect(JSON.parse(String(selRes.content))).toMatchObject({
        typed: 2,
        requestedLength: 2,
        status: 'written',
        verified: true
      })
      expect(await evalVal('w02-sess', 'document.getElementById("t").value')).toBe('hello QA')

      // W02: maxlength=3 flags partial write (isError=true, typed=3 of 7)
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-max3`)
      await evalVal('w02-sess', 'document.getElementById("t").focus()')
      const maxRes = await dimType.execute(
        {
          id: 'c3',
          name: 'yo_browser_type',
          arguments: { text: 'ABCDEFG' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(maxRes.isError).toBe(true)
      expect(String(maxRes.content)).toMatch(/yobrowser_type_partial|wrote 3 of 7/i)
      expect(await evalVal('w02-sess', 'document.getElementById("t").value')).toBe('ABC')

      // W02: type=number rejects non-numeric text (isError=true, typed=0) and accepts digits
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-number`)
      await evalVal('w02-sess', 'document.getElementById("t").focus()')
      const numReject = await dimType.execute(
        {
          id: 'c4',
          name: 'yo_browser_type',
          arguments: { text: 'ABCDEFG' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(numReject.isError).toBe(true)
      expect(String(numReject.content)).toMatch(/yobrowser_type_rejected|wrote 0 of 7/i)
      expect(await evalVal('w02-sess', 'document.getElementById("t").value')).toBe('')

      // Fresh <input type="number"> accepts valid digits ("E" from "ABCDEFG" leaves badInput buffer dirty)
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-number`)
      await evalVal('w02-sess', 'document.getElementById("t").focus()')
      const numOk = await dimType.execute(
        {
          id: 'c5',
          name: 'yo_browser_type',
          arguments: { text: '123' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(numOk.isError).toBeFalsy()
      expect(await evalVal('w02-sess', 'document.getElementById("t").value')).toBe('123')

      // W02: onbeforeinput preventDefault flags rejected write (isError=true, typed=0)
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-prevent`)
      await evalVal('w02-sess', 'document.getElementById("t").focus()')
      const prevRes = await dimType.execute(
        {
          id: 'c6',
          name: 'yo_browser_type',
          arguments: { text: 'ABCDEFG' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(prevRes.isError).toBe(true)
      expect(String(prevRes.content)).toMatch(/yobrowser_type_rejected|wrote 0 of 7/i)
      expect(await evalVal('w02-sess', 'document.getElementById("t").value')).toBe('')

      // W02: readonly input still fails as non-editable
      await browser.loadUrl('w02-sess', `${baseUrl}/w02-readonly`)
      await evalVal('w02-sess', 'document.getElementById("t").focus()')
      const roRes = await dimType.execute(
        {
          id: 'c7',
          name: 'yo_browser_type',
          arguments: { text: 'ABCDEFG' },
          sessionId: 'w02-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(roRes.isError).toBe(true)
      expect(String(roRes.content)).toMatch(/yobrowser_no_editable_target/i)

      // W03: same-origin iframe focused input succeeds; readonly inside iframe still rejected
      await browser.loadUrl('w03-sess', `${baseUrl}/w03-iframe`)
      await evalVal(
        'w03-sess',
        'document.getElementById("f").contentDocument.getElementById("inner").focus()'
      )
      expect(await evalVal('w03-sess', 'document.activeElement.tagName')).toBe('IFRAME')
      expect(
        await evalVal(
          'w03-sess',
          'document.getElementById("f").contentDocument.activeElement.tagName'
        )
      ).toBe('INPUT')
      const iframeTyped = JSON.parse(
        await browser.toolHandler.callTool('yo_browser_type', { text: 'ABC' }, 'w03-sess')
      ) as { typed: number; status: string }
      expect(iframeTyped).toMatchObject({ typed: 3, status: 'written' })
      expect(
        await evalVal(
          'w03-sess',
          'document.getElementById("f").contentDocument.getElementById("inner").value'
        )
      ).toBe('ABC')
      expect(await evalVal('w03-sess', 'document.getElementById("outer").textContent')).toBe(
        'OUTER'
      )

      await browser.loadUrl('w03-sess', `${baseUrl}/w03-iframe-ro`)
      await evalVal(
        'w03-sess',
        'document.getElementById("f").contentDocument.getElementById("inner").focus()'
      )
      await expect(
        browser.toolHandler.callTool('yo_browser_type', { text: 'ABC' }, 'w03-sess')
      ).rejects.toThrow(/No editable element is focused/i)

      // W04: slow reload exceeding timeout stays Loading (NOT ready), then becomes Ready on COMPLETE
      const w04Init = await browser.loadUrl('w04-sess', `${baseUrl}/w04-reload`)
      expect(w04Init.page?.status).toBe(BrowserPageStatus.Ready)
      await browser.reload('w04-sess', 1_000)
      const w04Mid = await browser.getBrowserStatus('w04-sess')
      expect(w04Mid.loading).toBe(true)
      expect(w04Mid.page?.status).toBe(BrowserPageStatus.Loading)
      expect(await evalVal('w04-sess', 'document.readyState')).toBe('loading')

      heldResponses.get('/w04-reload')?.pop()?.end('<h1>COMPLETE</h1></body></html>')
      await vi.waitFor(
        async () => {
          const done = await browser.getBrowserStatus('w04-sess')
          expect(done.loading).toBe(false)
          expect(done.page?.status).toBe(BrowserPageStatus.Ready)
        },
        { timeout: 5_000 }
      )
      expect(await evalVal('w04-sess', 'document.body.innerText')).toContain('COMPLETE')

      // Normal fast reload completes as Ready
      await browser.loadUrl('w04-sess', `${baseUrl}/w04-fast`)
      await browser.reload('w04-sess', 5_000)
      const w04Fast = await browser.getBrowserStatus('w04-sess')
      expect(w04Fast.loading).toBe(false)
      expect(w04Fast.page?.status).toBe(BrowserPageStatus.Ready)
      expect(w04Fast.page?.title).toBe('Fast 2')

      // W05: goBack to no-store slow page updates URL while staying Loading (NOT 24ms ready), then transitions to Ready
      await browser.loadUrl('w05-sess', `${baseUrl}/w05-back`)
      await browser.loadUrl('w05-sess', `${baseUrl}/w05-other`)
      await browser.goBack('w05-sess', 1_000)
      expect(counts.get('/w05-back')).toBe(2)
      const w05BackMid = await browser.getBrowserStatus('w05-sess')
      expect(w05BackMid.page?.url).toBe(`${baseUrl}/w05-back`)
      expect(w05BackMid.loading).toBe(true)
      expect(w05BackMid.page?.status).toBe(BrowserPageStatus.Loading)
      heldResponses.get('/w05-back')?.pop()?.end('<h1>COMPLETE</h1></body></html>')
      await vi.waitFor(
        async () => {
          const done = await browser.getBrowserStatus('w05-sess')
          expect(done.loading).toBe(false)
          expect(done.page?.status).toBe(BrowserPageStatus.Ready)
        },
        { timeout: 5_000 }
      )
      expect(await evalVal('w05-sess', 'document.body.innerText')).toContain('COMPLETE')

      // W05: goForward to no-store slow page also stays Loading until body completes
      await browser.loadUrl('w05-fwd-sess', `${baseUrl}/w05-other`)
      await browser.loadUrl('w05-fwd-sess', `${baseUrl}/w05-fwd`)
      await browser.goBack('w05-fwd-sess', 5_000)
      await browser.goForward('w05-fwd-sess', 1_000)
      const w05FwdMid = await browser.getBrowserStatus('w05-fwd-sess')
      expect(w05FwdMid.page?.url).toBe(`${baseUrl}/w05-fwd`)
      expect(w05FwdMid.loading).toBe(true)
      expect(w05FwdMid.page?.status).toBe(BrowserPageStatus.Loading)
      heldResponses.get('/w05-fwd')?.pop()?.end('<h1>FWD-DONE</h1></body></html>')
      await vi.waitFor(
        async () => {
          const done = await browser.getBrowserStatus('w05-fwd-sess')
          expect(done.loading).toBe(false)
          expect(done.page?.status).toBe(BrowserPageStatus.Ready)
        },
        { timeout: 5_000 }
      )

      // W05: cacheable page back & same-document hash anchor back/forward both finish promptly as Ready
      await browser.loadUrl('w05-cache-sess', `${baseUrl}/w05-cached`)
      await browser.loadUrl('w05-cache-sess', `${baseUrl}/w05-other`)
      await browser.goBack('w05-cache-sess', 5_000)
      const w05Cached = await browser.getBrowserStatus('w05-cache-sess')
      expect(w05Cached.page?.url).toBe(`${baseUrl}/w05-cached`)
      expect(w05Cached.loading).toBe(false)
      expect(w05Cached.page?.status).toBe(BrowserPageStatus.Ready)

      await browser.loadUrl('w05-anchor-sess', `${baseUrl}/w05-anchor#a`)
      await browser.loadUrl('w05-anchor-sess', `${baseUrl}/w05-anchor#b`)
      await browser.goBack('w05-anchor-sess', 5_000)
      const w05AnchorBack = await browser.getBrowserStatus('w05-anchor-sess')
      expect(w05AnchorBack.page?.url).toBe(`${baseUrl}/w05-anchor#a`)
      expect(w05AnchorBack.loading).toBe(false)
      expect(w05AnchorBack.page?.status).toBe(BrowserPageStatus.Ready)
      await browser.goForward('w05-anchor-sess', 5_000)
      const w05AnchorFwd = await browser.getBrowserStatus('w05-anchor-sess')
      expect(w05AnchorFwd.page?.url).toBe(`${baseUrl}/w05-anchor#b`)
      expect(w05AnchorFwd.loading).toBe(false)
      expect(w05AnchorFwd.page?.status).toBe(BrowserPageStatus.Ready)
    },
    35_000
  )

  it.skipIf(!hasChrome)(
    'W06/W07/W08/W09 (real Chrome): select-all email/number replacement, multiline contenteditable, same-value maxlength truncation, and link/script slow navigation status events',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w6w9-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const slowArticles: http.ServerResponse[] = []
      const server = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0]
        if (reqPath === '/w06-email') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="email" value="a@example.com" /></body></html>'
          )
          return
        }
        if (reqPath === '/w06-email-max') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="email" maxlength="5" value="a@b.c" /></body></html>'
          )
          return
        }
        if (reqPath === '/w06-number') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="number" value="1234" /></body></html>'
          )
          return
        }
        if (reqPath === '/w07-ce') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><body>
            <div id="rich" contenteditable="true"></div>
            <div id="plain" contenteditable="plaintext-only"></div>
            <div id="paras" contenteditable="true"><p>Para1</p><p>Para2</p></div>
            <div id="blocked" contenteditable="true"></div>
            <script>
              document.getElementById("blocked").addEventListener("input", (e) => {
                const el = e.currentTarget
                if (el.innerText.length > 5) el.textContent = el.innerText.slice(0, 5)
              })
            </script>
            <textarea id="ta"></textarea>
          </body></html>`)
          return
        }
        if (reqPath === '/w08-max3') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" value="ABC" maxlength="3" /></body></html>'
          )
          return
        }
        if (reqPath === '/w09-links') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Links</title></head>
            <body style="margin:0;padding:0">
              <a id="go" href="/w09-article" style="display:block;width:100px;height:60px;background:#2563eb;color:#fff">Go</a>
            </body></html>`)
          return
        }
        if (reqPath === '/w09-article') {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store'
          })
          res.write(
            `<!doctype html><html><head><title>Article</title></head><body><h1>WAIT</h1>${' '.repeat(2048)}`
          )
          slowArticles.push(res)
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><body>ok</body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        for (const r of slowArticles) {
          try {
            r.end()
          } catch {
            // ignore
          }
        }
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const emitted: Array<{ name: string; payload: unknown }> = []
      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250,
        emitEvent: (name, payload) => emitted.push({ name, payload })
      })
      cleanups.push(() => browser.shutdown())

      const manager = new AgentToolManager({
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
            getToolDefinitions: () => browser.toolHandler.getToolDefinitions(),
            callTool: (toolName, args, conversationId, runId, beforeMutation, signal) =>
              browser.toolHandler.callTool(
                toolName,
                args,
                conversationId,
                runId,
                beforeMutation,
                signal
              )
          } as never
        })
      })
      const dimResolver = createDimDesktopTools({
        desktop: manager,
        mcp: {
          getAllToolDefinitions: vi.fn(async () => []),
          callTool: vi.fn(async () => ({ content: '', rawData: { content: '' } }))
        } as never,
        cacheImage: vi.fn(async () => 'imgcache://mock'),
        supportsVision: vi.fn(async () => true),
        selection: vi.fn(async () => ({ agentId: 'deepchat', disabled: [], bridgeServerNames: [] }))
      })
      const dimTools = await dimResolver({ sessionId: 'w68-sess' } as never)
      const dimType = dimTools.find((t) => t.definition.function.name === 'yo_browser_type')!

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      // W06: select-all replacement on <input type="email"> and <input type="number"> succeeds as full write
      await browser.loadUrl('w68-sess', `${baseUrl}/w06-email`)
      await evalVal(
        'w68-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
      )
      const emailRes = await dimType.execute(
        {
          id: 'w6-1',
          name: 'yo_browser_type',
          arguments: { text: 'b@example.com' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(emailRes.isError).toBeFalsy()
      expect(JSON.parse(String(emailRes.content))).toMatchObject({
        typed: 13,
        requestedLength: 13,
        status: 'written',
        verified: true
      })
      expect(await evalVal('w68-sess', 'document.getElementById("t").value')).toBe('b@example.com')

      await browser.loadUrl('w68-sess', `${baseUrl}/w06-number`)
      await evalVal(
        'w68-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
      )
      const numRes = await dimType.execute(
        {
          id: 'w6-2',
          name: 'yo_browser_type',
          arguments: { text: '1235' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(numRes.isError).toBeFalsy()
      expect(JSON.parse(String(numRes.content))).toMatchObject({
        typed: 4,
        requestedLength: 4,
        status: 'written',
        verified: true
      })
      expect(await evalVal('w68-sess', 'document.getElementById("t").value')).toBe('1235')

      // W06 control: maxlength-truncated select-all on email still reports partial
      await browser.loadUrl('w68-sess', `${baseUrl}/w06-email-max`)
      await evalVal(
        'w68-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
      )
      const emailTrunc = await dimType.execute(
        {
          id: 'w6-3',
          name: 'yo_browser_type',
          arguments: { text: 'x@y.zz' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(emailTrunc.isError).toBe(true)
      expect(String(emailTrunc.content)).toMatch(/yobrowser_type_partial|wrote 5 of 6/i)

      // W07: multiline contenteditable (EN, ZH, blank lines, plaintext-only, existing paragraphs, textarea) all succeed; blocked newline fails
      await browser.loadUrl('w68-sess', `${baseUrl}/w07-ce`)
      for (const [id, text] of [
        ['rich', 'Line1\nLine2'],
        ['rich', '验收\n浏览器'],
        ['rich', 'Line1\n\nLine2'],
        ['plain', 'Line1\nLine2'],
        ['ta', 'Line1\nLine2']
      ] as const) {
        await evalVal(
          'w68-sess',
          `(() => { const el=document.getElementById(${JSON.stringify(id)}); if('value' in el) el.value=''; else el.innerHTML=''; el.focus(); })()`
        )
        const r = await dimType.execute(
          {
            id: `w7-${id}`,
            name: 'yo_browser_type',
            arguments: { text },
            sessionId: 'w68-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(r.isError, `${id} ${JSON.stringify(text)} => ${r.content}`).toBeFalsy()
        expect(JSON.parse(String(r.content))).toMatchObject({
          typed: text.length,
          requestedLength: text.length,
          status: 'written',
          verified: true
        })
      }

      // W07: existing paragraphs append multiline
      await evalVal(
        'w68-sess',
        `(() => {
          const el=document.getElementById("paras");
          const p2=el.querySelectorAll("p")[1];
          const range=document.createRange();
          range.selectNodeContents(p2);
          range.collapse(false);
          const sel=window.getSelection();
          sel.removeAllRanges();
          sel.addRange(range);
          el.focus();
        })()`
      )
      const paraRes = await dimType.execute(
        {
          id: 'w7-para',
          name: 'yo_browser_type',
          arguments: { text: ' extra\nLine3' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(paraRes.isError).toBeFalsy()
      expect(JSON.parse(String(paraRes.content))).toMatchObject({
        typed: 12,
        requestedLength: 12,
        status: 'written',
        verified: true
      })

      // W07 control: editor actively blocking newlines still reports partial write
      await evalVal('w68-sess', 'document.getElementById("blocked").focus()')
      const blockedCe = await dimType.execute(
        {
          id: 'w7-blocked',
          name: 'yo_browser_type',
          arguments: { text: 'Line1\nLine2' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(blockedCe.isError).toBe(true)
      expect(String(blockedCe.content)).toMatch(/yobrowser_type_partial|wrote 5 of 11/i)

      // W08: maxlength=3 select-all "ABC" + type "ABCDE" reports partial (3/5, actualText="ABC") rather than not_written (0/5)
      await browser.loadUrl('w68-sess', `${baseUrl}/w08-max3`)
      await evalVal(
        'w68-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.setSelectionRange(0, 3); })()'
      )
      const sameValTrunc = await dimType.execute(
        {
          id: 'w8-1',
          name: 'yo_browser_type',
          arguments: { text: 'ABCDE' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(sameValTrunc.isError).toBe(true)
      expect(String(sameValTrunc.content)).toMatch(/yobrowser_type_partial/i)
      expect(String(sameValTrunc.content)).toMatch(/wrote 3 of 5/i)
      expect(String(sameValTrunc.content)).toContain('"actualText":"ABC"')

      // W08 control: caret at end of already-full maxlength=3 input still reports not_written (0/3)
      await browser.loadUrl('w68-sess', `${baseUrl}/w08-max3`)
      await evalVal(
        'w68-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.setSelectionRange(3, 3); })()'
      )
      const fullRej = await dimType.execute(
        {
          id: 'w8-2',
          name: 'yo_browser_type',
          arguments: { text: '123' },
          sessionId: 'w68-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(fullRej.isError).toBe(true)
      expect(String(fullRej.content)).toMatch(/yobrowser_type_rejected|wrote 0 of 3/i)

      // W09: clicking link via yo_browser_click (and via page script) to slow /w09-article emits loading=true/status=loading (NEVER ready) until DONE completes
      const checkW09Trigger = async (sid: string, trigger: () => Promise<void>) => {
        await browser.loadUrl(sid, `${baseUrl}/w09-links`)
        await browser.setPreviewMode(sid, 'capturing', 1, `run-${sid}`)
        const startIdx = emitted.length
        await trigger()

        await vi.waitFor(
          () => {
            const evs = emitted
              .slice(startIdx)
              .filter(
                (e) =>
                  e.name === 'browser.status.changed' &&
                  (e.payload as { sessionId?: string }).sessionId === sid
              )
              .map(
                (e) =>
                  (
                    e.payload as {
                      status?: { loading?: boolean; page?: { url?: string; status?: string } }
                    }
                  ).status
              )
            const articleEvents = evs.filter((s) => s?.page?.url === `${baseUrl}/w09-article`)
            expect(articleEvents.length).toBeGreaterThanOrEqual(1)
            for (const st of articleEvents) {
              expect(st?.loading).toBe(true)
              expect(st?.page?.status).toBe(BrowserPageStatus.Loading)
            }
          },
          { timeout: 4_000 }
        )

        // Even after waiting > 400ms while streaming WAIT with preview capture active, NO ready event has fired for /w09-article
        await new Promise((resolve) => setTimeout(resolve, 450))
        const midArticleEvents = emitted
          .slice(startIdx)
          .filter(
            (e) =>
              e.name === 'browser.status.changed' &&
              (e.payload as { sessionId?: string }).sessionId === sid
          )
          .map(
            (e) =>
              (
                e.payload as {
                  status?: { loading?: boolean; page?: { url?: string; status?: string } }
                }
              ).status
          )
          .filter((s) => s?.page?.url === `${baseUrl}/w09-article`)
        expect(midArticleEvents.some((s) => s?.page?.status === BrowserPageStatus.Ready)).toBe(
          false
        )
        expect(midArticleEvents[midArticleEvents.length - 1]?.loading).toBe(true)

        // Finish streaming response -> transitions cleanly via event to Ready with title "Article"
        slowArticles.pop()?.end('<h2>DONE</h2></body></html>')
        await vi.waitFor(
          () => {
            const latest = emitted
              .slice(startIdx)
              .filter(
                (e) =>
                  e.name === 'browser.status.changed' &&
                  (e.payload as { sessionId?: string }).sessionId === sid
              )
              .map(
                (e) =>
                  (
                    e.payload as {
                      status?: {
                        loading?: boolean
                        page?: { url?: string; title?: string; status?: string }
                      }
                    }
                  ).status
              )
              .pop()
            expect(latest?.page?.url).toBe(`${baseUrl}/w09-article`)
            expect(latest?.loading).toBe(false)
            expect(latest?.page?.status).toBe(BrowserPageStatus.Ready)
            expect(latest?.page?.title).toBe('Article')
          },
          { timeout: 5_000 }
        )
        await browser.setPreviewMode(sid, 'stopped', 1, `run-${sid}`)
      }

      await checkW09Trigger('w09-click', async () => {
        await browser.toolHandler.callTool('yo_browser_click', { x: 26, y: 22 }, 'w09-click')
      })
      await checkW09Trigger('w09-script', async () => {
        await evalVal('w09-script', 'document.getElementById("go").click()')
      })
    },
    35_000
  )

  it.skipIf(!hasChrome)(
    'W10/W11/W12/W13 (real Chrome): guards synchronous oninput reversion, preserves loading across in-flight replaceState, classifies contenteditable NBSP whitespace normalization, and annotates navigate title snapshots',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w10w13-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const slowAssets: http.ServerResponse[] = []
      const server = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0]
        if (reqPath === '/w10-num') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="number" min="100" value="123" oninput="if(this.validity.rangeUnderflow)this.value=this.defaultValue" /></body></html>'
          )
          return
        }
        if (reqPath === '/w10-email') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="email" value="qa@example.com" oninput="if(!this.validity.valid)this.value=this.defaultValue" /></body></html>'
          )
          return
        }
        if (reqPath === '/w11-links') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Links</title></head>
            <body style="margin:0;padding:0">
              <a id="go" href="/w11-article" style="display:block;width:100px;height:60px;background:#2563eb;color:#fff">Go</a>
            </body></html>`)
          return
        }
        if (reqPath === '/w11-article') {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store'
          })
          res.end(`<!doctype html><html><head><title>Article</title></head><body>
            <h1>WAIT</h1>
            <img src="/w11-big.svg?t=${Date.now()}-${Math.random()}" />
            <script>
              setTimeout(() => history.replaceState(null, '', '/w11-alias'), 150)
              window.addEventListener('load', () => { document.body.innerHTML = 'DONE' })
            </script>
          </body></html>`)
          return
        }
        if (reqPath === '/w11-big.svg') {
          res.writeHead(200, {
            'Content-Type': 'image/svg+xml',
            'Cache-Control': 'no-store'
          })
          slowAssets.push(res)
          return
        }
        if (reqPath === '/w12-ce') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><body>
            <div id="rich" contenteditable="true" style="width:300px;height:100px"></div>
            <div id="prewrap" contenteditable="true" style="width:300px;height:100px;white-space:pre-wrap"></div>
            <div id="plain" contenteditable="plaintext-only" style="width:300px;height:100px"></div>
            <textarea id="ta"></textarea>
          </body></html>`)
          return
        }
        if (reqPath === '/w13-static') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Static Title</title></head><body>ok</body></html>'
          )
          return
        }
        if (reqPath === '/w13-delayed') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><body>
            <h1>WAIT</h1>
            <script>
              setTimeout(() => {
                document.title = 'QA TITLE'
                document.body.innerText = 'DONE'
              }, 350)
            </script>
          </body></html>`)
          return
        }
        if (reqPath === '/w13-untitled') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end('<!doctype html><html><body><b>no title</b></body></html>')
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><body>ok</body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        for (const r of slowAssets) {
          try {
            r.end('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>')
          } catch {
            // ignore
          }
        }
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const emitted: Array<{ name: string; payload: unknown }> = []
      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250,
        emitEvent: (name, payload) => emitted.push({ name, payload })
      })
      cleanups.push(() => browser.shutdown())

      const manager = new AgentToolManager({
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
            getToolDefinitions: () => browser.toolHandler.getToolDefinitions(),
            callTool: (toolName, args, conversationId, runId, beforeMutation, signal) =>
              browser.toolHandler.callTool(
                toolName,
                args,
                conversationId,
                runId,
                beforeMutation,
                signal
              )
          } as never
        })
      })
      const dimResolver = createDimDesktopTools({
        desktop: manager,
        mcp: {
          getAllToolDefinitions: vi.fn(async () => []),
          callTool: vi.fn(async () => ({ content: '', rawData: { content: '' } }))
        } as never,
        cacheImage: vi.fn(async () => 'imgcache://mock'),
        supportsVision: vi.fn(async () => true),
        selection: vi.fn(async () => ({ agentId: 'deepchat', disabled: [], bridgeServerNames: [] }))
      })
      const dimTools = await dimResolver({ sessionId: 'w10-sess' } as never)
      const dimType = dimTools.find((t) => t.definition.function.name === 'yo_browser_type')!

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      // W10: synchronously reverted inputs must NOT report written even when input is a substring of old value
      for (const [pagePath, inputText, expectErr, expectedValue] of [
        ['/w10-num', '12', true, '123'],
        ['/w10-num', '42', true, '123'],
        ['/w10-num', '124', false, '124'],
        ['/w10-email', 'qa', true, 'qa@example.com'],
        ['/w10-email', 'te', true, 'qa@example.com'],
        ['/w10-email', 'te@example.com', false, 'te@example.com']
      ] as const) {
        await browser.loadUrl('w10-sess', `${baseUrl}${pagePath}`)
        await evalVal(
          'w10-sess',
          '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
        )
        const res = await dimType.execute(
          {
            id: `w10-${pagePath}-${inputText}`,
            name: 'yo_browser_type',
            arguments: { text: inputText },
            sessionId: 'w10-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(Boolean(res.isError), `${pagePath} ${inputText} => ${res.content}`).toBe(expectErr)
        expect(await evalVal('w10-sess', 'document.getElementById("t").value')).toBe(expectedValue)
        if (!expectErr) {
          expect(JSON.parse(String(res.content))).toMatchObject({
            typed: inputText.length,
            requestedLength: inputText.length,
            status: 'written',
            verified: true
          })
        }
      }

      // W12: rich-text contenteditable NBSP whitespace conversion returns distinct non-error status with raw actualText
      await browser.loadUrl('w10-sess', `${baseUrl}/w12-ce`)
      for (const text of ['  1. title\n    2. content', ' Hello', 'Hello ', '  第一行\n  第二行']) {
        await evalVal(
          'w10-sess',
          '(() => { const el=document.getElementById("rich"); el.innerHTML=""; el.focus(); })()'
        )
        const r = await dimType.execute(
          {
            id: `w12-rich-${text.length}`,
            name: 'yo_browser_type',
            arguments: { text },
            sessionId: 'w10-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(r.isError, `rich ${JSON.stringify(text)} => ${r.content}`).toBeFalsy()
        const parsed = JSON.parse(String(r.content)) as {
          status: string
          typed: number
          requestedLength: number
          verified: boolean
          whitespaceNormalized?: boolean
          nbspConvertedCount?: number
          actualText?: string
          note?: string
        }
        expect(parsed.status).toBe('written_normalized_whitespace')
        expect(parsed.typed).toBe(text.length)
        expect(parsed.requestedLength).toBe(text.length)
        expect(parsed.verified).toBe(true)
        expect(parsed.whitespaceNormalized).toBe(true)
        expect(parsed.nbspConvertedCount).toBeGreaterThan(0)
        expect(parsed.actualText).toContain('\u00a0')
        expect(parsed.note).toMatch(/U\+00A0/i)
      }

      // W12 controls: pre-wrap, plaintext-only, and textarea keep exact status === 'written'
      for (const elId of ['prewrap', 'plain', 'ta'] as const) {
        const text = '  1. title\n    2. content'
        await evalVal(
          'w10-sess',
          `(() => { const el=document.getElementById(${JSON.stringify(elId)}); if('value' in el) el.value=''; else el.innerHTML=''; el.focus(); })()`
        )
        const r = await dimType.execute(
          {
            id: `w12-${elId}`,
            name: 'yo_browser_type',
            arguments: { text },
            sessionId: 'w10-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(r.isError).toBeFalsy()
        expect(JSON.parse(String(r.content))).toMatchObject({
          status: 'written',
          typed: text.length,
          requestedLength: text.length,
          verified: true
        })
      }

      // W11: history.replaceState during pending <img> subresource updates URL while preserving Loading until load finishes
      const checkW11 = async (sid: string, trigger: () => Promise<void>) => {
        await browser.loadUrl(sid, `${baseUrl}/w11-links`)
        const startIdx = emitted.length
        const triggerPromise = trigger()

        await vi.waitFor(
          () => {
            const aliasEvents = emitted
              .slice(startIdx)
              .filter(
                (e) =>
                  e.name === 'browser.status.changed' &&
                  (e.payload as { sessionId?: string }).sessionId === sid
              )
              .map(
                (e) =>
                  (
                    e.payload as {
                      status?: { loading?: boolean; page?: { url?: string; status?: string } }
                    }
                  ).status
              )
              .filter((s) => s?.page?.url === `${baseUrl}/w11-alias`)
            expect(aliasEvents.length).toBeGreaterThanOrEqual(1)
            for (const st of aliasEvents) {
              expect(st?.loading).toBe(true)
              expect(st?.page?.status).toBe(BrowserPageStatus.Loading)
            }
          },
          { timeout: 4_000 }
        )

        // Interactive readyState with pending subresource must still report loading=true
        const midStatus = await browser.getBrowserStatus(sid)
        expect(midStatus.page?.url).toBe(`${baseUrl}/w11-alias`)
        expect(midStatus.loading).toBe(true)
        expect(midStatus.page?.status).toBe(BrowserPageStatus.Loading)
        expect(await evalVal(sid, 'document.readyState')).toBe('interactive')

        // Complete pending /w11-big.svg -> transitions cleanly to Ready with DONE body
        slowAssets
          .pop()
          ?.end('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>')
        await triggerPromise

        await vi.waitFor(
          () => {
            const latest = emitted
              .slice(startIdx)
              .filter(
                (e) =>
                  e.name === 'browser.status.changed' &&
                  (e.payload as { sessionId?: string }).sessionId === sid
              )
              .map(
                (e) =>
                  (
                    e.payload as {
                      status?: { loading?: boolean; page?: { url?: string; status?: string } }
                    }
                  ).status
              )
              .pop()
            expect(latest?.page?.url).toBe(`${baseUrl}/w11-alias`)
            expect(latest?.loading).toBe(false)
            expect(latest?.page?.status).toBe(BrowserPageStatus.Ready)
          },
          { timeout: 5_000 }
        )
        expect(await evalVal(sid, 'document.body.innerText')).toBe('DONE')

        // Control: pure history.replaceState on an already-complete document stays Ready immediately
        const afterIdx = emitted.length
        await evalVal(sid, "history.replaceState(null, '', '/w11-done-alias')")
        await vi.waitFor(
          () => {
            const latest = emitted
              .slice(afterIdx)
              .filter(
                (e) =>
                  e.name === 'browser.status.changed' &&
                  (e.payload as { sessionId?: string }).sessionId === sid
              )
              .map(
                (e) =>
                  (
                    e.payload as {
                      status?: { loading?: boolean; page?: { url?: string; status?: string } }
                    }
                  ).status
              )
              .pop()
            expect(latest?.page?.url).toBe(`${baseUrl}/w11-done-alias`)
            expect(latest?.loading).toBe(false)
            expect(latest?.page?.status).toBe(BrowserPageStatus.Ready)
          },
          { timeout: 3_000 }
        )
      }

      await checkW11('w11-click', async () => {
        await browser.toolHandler.callTool('yo_browser_click', { x: 26, y: 22 }, 'w11-click')
      })
      await checkW11('w11-script', async () => {
        await evalVal('w11-script', 'document.getElementById("go").click()')
      })
      await checkW11('w11-loadurl', async () => {
        await browser.loadUrl('w11-loadurl', `${baseUrl}/w11-article`, 5_000)
      })

      // W13: navigate tool description and snapshot payload distinguish static vs empty-at-load-snapshot dynamic titles
      const navDef = browser.toolHandler
        .getToolDefinitions()
        .find((d) => d.function.name === 'yo_browser_navigate')
      expect(navDef?.function.description).toMatch(/yo_browser_evaluate|document\.title|snapshot/i)

      const staticNav = JSON.parse(
        await browser.toolHandler.callTool(
          'yo_browser_navigate',
          { url: `${baseUrl}/w13-static` },
          'w13-sess'
        )
      ) as { page?: { title?: string }; titleState?: string; note?: string }
      expect(staticNav.page?.title).toBe('Static Title')
      expect(staticNav.titleState).toBe('populated')
      expect(staticNav.note).toBeUndefined()

      const delayedNav = JSON.parse(
        await browser.toolHandler.callTool(
          'yo_browser_navigate',
          { url: `${baseUrl}/w13-delayed` },
          'w13-sess'
        )
      ) as { page?: { title?: string }; titleState?: string; note?: string }
      expect(delayedNav.page?.title).toBe('')
      expect(delayedNav.titleState).toBe('empty_at_load_snapshot')
      expect(delayedNav.note).toMatch(/yo_browser_evaluate/i)

      await new Promise((resolve) => setTimeout(resolve, 500))
      expect(await evalVal('w13-sess', 'document.title')).toBe('QA TITLE')

      const untitledNav = JSON.parse(
        await browser.toolHandler.callTool(
          'yo_browser_navigate',
          { url: `${baseUrl}/w13-untitled` },
          'w13-sess'
        )
      ) as { page?: { title?: string }; titleState?: string }
      expect(untitledNav.page?.title).toBe('')
      expect(untitledNav.titleState).toBe('empty_at_load_snapshot')
      expect(await evalVal('w13-sess', 'document.title')).toBe('')
    },
    35_000
  )

  it.skipIf(!hasChrome)(
    'W14/W15/W16 (real Chrome): settles SPA pushState back/forward immediately without timeout, and classifies oninput clamping or casing rewrites as unverified rather than written or fake partial',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w14w16-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const server = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0]
        if (reqPath === '/w14-prev') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Prev</title></head><body><h1>PREV</h1></body></html>'
          )
          return
        }
        if (reqPath === '/w14-spa' || reqPath === '/w14-one' || reqPath === '/w14-two') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>SPA Home</title></head><body>
            <h1 id="view">HOME</h1>
            <script>
              const render = () => {
                const p = location.pathname;
                const h = location.hash;
                if (h === '#sec1') { document.title = 'Sec 1'; document.getElementById('view').textContent = 'SEC1'; return; }
                if (h === '#sec2') { document.title = 'Sec 2'; document.getElementById('view').textContent = 'SEC2'; return; }
                if (p === '/w14-one') { document.title = 'Step One'; document.getElementById('view').textContent = 'ONE'; return; }
                if (p === '/w14-two') { document.title = 'Step Two'; document.getElementById('view').textContent = 'TWO'; return; }
                document.title = 'SPA Home';
                document.getElementById('view').textContent = 'HOME';
              };
              window.__go = (next) => { history.pushState({ next }, '', next); render(); };
              window.addEventListener('popstate', render);
              window.addEventListener('hashchange', render);
              render();
            </script>
          </body></html>`)
          return
        }
        if (reqPath === '/w15-clamp') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="number" min="100" value="250" oninput="if(this.validity.rangeUnderflow)this.value=this.min" /></body></html>'
          )
          return
        }
        if (reqPath === '/w15-clamp-empty') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="number" min="100" value="" oninput="if(this.validity.rangeUnderflow)this.value=this.min" /></body></html>'
          )
          return
        }
        if (reqPath === '/w16-email') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="email" value="abc@x.com" oninput="this.value=this.value.toLowerCase()" /></body></html>'
          )
          return
        }
        if (reqPath === '/w16-email-xyz') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="email" value="qa@xyz.com" oninput="this.value=this.value.toLowerCase()" /></body></html>'
          )
          return
        }
        if (reqPath === '/w16-email-empty') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="email" value="" oninput="this.value=this.value.toLowerCase()" /></body></html>'
          )
          return
        }
        if (reqPath === '/w16-max') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="number" max="100" value="50" oninput="if(this.validity.rangeOverflow)this.value=this.max" /></body></html>'
          )
          return
        }
        if (reqPath === '/w16-max-empty') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><body><input id="t" type="number" max="100" value="" oninput="if(this.validity.rangeOverflow)this.value=this.max" /></body></html>'
          )
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><body>ok</body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250
      })
      cleanups.push(() => browser.shutdown())

      const manager = new AgentToolManager({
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
            getToolDefinitions: () => browser.toolHandler.getToolDefinitions(),
            callTool: (toolName, args, conversationId, runId, beforeMutation, signal) =>
              browser.toolHandler.callTool(
                toolName,
                args,
                conversationId,
                runId,
                beforeMutation,
                signal
              )
          } as never
        })
      })
      const dimResolver = createDimDesktopTools({
        desktop: manager,
        mcp: {
          getAllToolDefinitions: vi.fn(async () => []),
          callTool: vi.fn(async () => ({ content: '', rawData: { content: '' } }))
        } as never,
        cacheImage: vi.fn(async () => 'imgcache://mock'),
        supportsVision: vi.fn(async () => true),
        selection: vi.fn(async () => ({ agentId: 'deepchat', disabled: [], bridgeServerNames: [] }))
      })
      const dimTools = await dimResolver({ sessionId: 'w15-sess' } as never)
      const dimType = dimTools.find((t) => t.definition.function.name === 'yo_browser_type')!

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      // W14: SPA history.pushState back/forward settles immediately without waiting for timeout
      await browser.loadUrl('w14-sess', `${baseUrl}/w14-prev`)
      await browser.loadUrl('w14-sess', `${baseUrl}/w14-spa`)
      await evalVal('w14-sess', "window.__go('/w14-one')")
      await evalVal('w14-sess', "window.__go('/w14-two')")
      expect(await evalVal('w14-sess', 'document.getElementById("view").textContent')).toBe('TWO')

      const tBack1 = Date.now()
      await browser.goBack('w14-sess', 4_500)
      expect(Date.now() - tBack1).toBeLessThan(1_500)
      const stBack1 = await browser.getBrowserStatus('w14-sess')
      expect(stBack1.loading).toBe(false)
      expect(stBack1.page?.status).toBe(BrowserPageStatus.Ready)
      expect(stBack1.page?.url).toBe(`${baseUrl}/w14-one`)
      expect(stBack1.page?.title).toBe('Step One')
      expect(stBack1.canGoBack).toBe(true)
      expect(stBack1.canGoForward).toBe(true)
      expect(await evalVal('w14-sess', 'document.getElementById("view").textContent')).toBe('ONE')

      const tFwd1 = Date.now()
      await browser.goForward('w14-sess', 4_500)
      expect(Date.now() - tFwd1).toBeLessThan(1_500)
      const stFwd1 = await browser.getBrowserStatus('w14-sess')
      expect(stFwd1.loading).toBe(false)
      expect(stFwd1.page?.status).toBe(BrowserPageStatus.Ready)
      expect(stFwd1.page?.url).toBe(`${baseUrl}/w14-two`)
      expect(stFwd1.page?.title).toBe('Step Two')
      expect(stFwd1.canGoBack).toBe(true)
      expect(stFwd1.canGoForward).toBe(false)
      expect(await evalVal('w14-sess', 'document.getElementById("view").textContent')).toBe('TWO')

      const tBack2 = Date.now()
      await browser.goBack('w14-sess', 4_500)
      await browser.goBack('w14-sess', 4_500)
      expect(Date.now() - tBack2).toBeLessThan(2_000)
      expect((await browser.getBrowserStatus('w14-sess')).page?.url).toBe(`${baseUrl}/w14-spa`)

      // W14 hash navigation control
      await evalVal('w14-sess', "location.hash = '#sec1'")
      await evalVal('w14-sess', "location.hash = '#sec2'")
      const tHashBack = Date.now()
      await browser.goBack('w14-sess', 4_500)
      expect(Date.now() - tHashBack).toBeLessThan(1_500)
      expect((await browser.getBrowserStatus('w14-sess')).page?.url).toBe(`${baseUrl}/w14-spa#sec1`)
      const tHashFwd = Date.now()
      await browser.goForward('w14-sess', 4_500)
      expect(Date.now() - tHashFwd).toBeLessThan(1_500)
      expect((await browser.getBrowserStatus('w14-sess')).page?.url).toBe(`${baseUrl}/w14-spa#sec2`)

      // W14 cross-document back control after same-document history
      await browser.goBack('w14-sess', 4_500)
      await browser.goBack('w14-sess', 4_500)
      await browser.goBack('w14-sess', 4_500)
      const stPrev = await browser.getBrowserStatus('w14-sess')
      expect(stPrev.loading).toBe(false)
      expect(stPrev.page?.status).toBe(BrowserPageStatus.Ready)
      expect(stPrev.page?.url).toBe(`${baseUrl}/w14-prev`)

      // W15: oninput min-clamping (e.g. "10" -> "100", "1" -> "100", "23" -> "100") must NEVER report written
      for (const [pagePath, selectAll, inputText, expectErr, expectedValue] of [
        ['/w15-clamp', true, '10', true, '100'],
        ['/w15-clamp-empty', false, '10', true, '100'],
        ['/w15-clamp', true, '1', true, '100'],
        ['/w15-clamp', true, '23', true, '100'],
        ['/w15-clamp', true, '101', false, '101']
      ] as const) {
        await browser.loadUrl('w15-sess', `${baseUrl}${pagePath}`)
        await evalVal(
          'w15-sess',
          selectAll
            ? '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
            : 'document.getElementById("t").focus()'
        )
        const res = await dimType.execute(
          {
            id: `w15-${pagePath}-${inputText}`,
            name: 'yo_browser_type',
            arguments: { text: inputText },
            sessionId: 'w15-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(Boolean(res.isError), `${pagePath} ${inputText} => ${res.content}`).toBe(expectErr)
        expect(await evalVal('w15-sess', 'document.getElementById("t").value')).toBe(expectedValue)
        if (expectErr) {
          expect(String(res.content)).toContain('yobrowser_type_unverified')
          expect(String(res.content)).toContain('"status":"unverified"')
          expect(String(res.content)).toContain('"pageModified":true')
          expect(String(res.content)).toContain(`"actualValue":"${expectedValue}"`)
        } else {
          expect(JSON.parse(String(res.content))).toMatchObject({
            typed: inputText.length,
            requestedLength: inputText.length,
            status: 'written',
            verified: true
          })
        }
      }

      // W16: oninput lowercasing or max-clamping must report unverified consistently regardless of prior value (never fake partial)
      for (const [pagePath, selectAll, inputText, expectedValue] of [
        ['/w16-email', true, 'QA@X.COM', 'qa@x.com'],
        ['/w16-email-empty', false, 'QA@X.COM', 'qa@x.com'],
        ['/w16-email-xyz', true, 'TEST@XYZ.COM', 'test@xyz.com'],
        ['/w16-max', true, '999', '100'],
        ['/w16-max-empty', false, '999', '100']
      ] as const) {
        await browser.loadUrl('w15-sess', `${baseUrl}${pagePath}`)
        await evalVal(
          'w15-sess',
          selectAll
            ? '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
            : 'document.getElementById("t").focus()'
        )
        const res = await dimType.execute(
          {
            id: `w16-${pagePath}-${inputText}`,
            name: 'yo_browser_type',
            arguments: { text: inputText },
            sessionId: 'w15-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(res.isError, `${pagePath} ${inputText} => ${res.content}`).toBe(true)
        expect(String(res.content)).toContain('yobrowser_type_unverified')
        expect(String(res.content)).not.toContain('yobrowser_type_partial')
        expect(String(res.content)).toContain('"status":"unverified"')
        expect(String(res.content)).toContain('"pageModified":true')
        expect(String(res.content)).toContain(`"actualValue":"${expectedValue}"`)
        expect(await evalVal('w15-sess', 'document.getElementById("t").value')).toBe(expectedValue)
      }
    },
    35_000
  )

  it.skipIf(!hasChrome)(
    'W17/W19/W22 (real Chrome): detects window-capture oninput clamping, distinguishes destructive selection filtering from beforeinput rejection, and rejects out-of-viewport clicks with zero DOM side effects',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w17w22-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const server = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0]
        if (reqPath === '/w17-win-capture') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><body>
            <input id="t" type="number" min="100" value="250" />
            <script>
              window.addEventListener('input', (ev) => {
                if (ev.target && ev.target.validity && ev.target.validity.rangeUnderflow) {
                  ev.target.value = ev.target.min;
                }
              }, { capture: true, once: true });
            </script>
          </body></html>`)
          return
        }
        if (reqPath === '/w19-filter') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><body>
            <input id="filtered" value="A-old-Z" oninput="this.value=this.value.replace(/[0-9]/g,'')" />
            <input id="filtered-all" value="OLD" oninput="this.value=this.value.replace(/[0-9]/g,'')" />
            <input id="filtered-empty" value="" oninput="this.value=this.value.replace(/[0-9]/g,'')" />
            <textarea id="filtered-ta" oninput="this.value=this.value.replace(/[0-9]/g,'')">OLD</textarea>
            <input id="prevented" value="A-old-Z" onbeforeinput="event.preventDefault()" />
            <input id="normal" value="A-old-Z" />
          </body></html>`)
          return
        }
        if (reqPath === '/w22-tall') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><body style="margin:0;padding:0;height:2950px">
            <button id="top-btn" style="position:absolute;top:60px;left:0;width:120px;height:60px">Top</button>
            <button id="bottom-btn" style="position:absolute;top:2800px;left:0;width:120px;height:60px">Bottom</button>
            <script>
              window.__topClicks = 0;
              window.__bottomClicks = 0;
              window.__docClicks = [];
              document.getElementById('top-btn').addEventListener('click', () => { window.__topClicks += 1; });
              document.getElementById('bottom-btn').addEventListener('click', () => { window.__bottomClicks += 1; });
              document.addEventListener('click', (e) => { window.__docClicks.push([e.clientX, e.clientY]); });
            </script>
          </body></html>`)
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><body>ok</body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250
      })
      cleanups.push(() => browser.shutdown())

      const manager = new AgentToolManager({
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
            getToolDefinitions: () => browser.toolHandler.getToolDefinitions(),
            callTool: (toolName, args, conversationId, runId, beforeMutation, signal) =>
              browser.toolHandler.callTool(
                toolName,
                args,
                conversationId,
                runId,
                beforeMutation,
                signal
              )
          } as never
        })
      })
      const dimResolver = createDimDesktopTools({
        desktop: manager,
        mcp: {
          getAllToolDefinitions: vi.fn(async () => []),
          callTool: vi.fn(async () => ({ content: '', rawData: { content: '' } }))
        } as never,
        cacheImage: vi.fn(async () => 'imgcache://mock'),
        supportsVision: vi.fn(async () => true),
        selection: vi.fn(async () => ({ agentId: 'deepchat', disabled: [], bridgeServerNames: [] }))
      })
      const dimTools = await dimResolver({ sessionId: 'w17-sess' } as never)
      const dimType = dimTools.find((t) => t.definition.function.name === 'yo_browser_type')!
      const dimClick = dimTools.find((t) => t.definition.function.name === 'yo_browser_click')!

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      // W17: page registers window capture-phase input listener before yo_browser_type
      await browser.loadUrl('w17-sess', `${baseUrl}/w17-win-capture`)
      await evalVal(
        'w17-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
      )
      const w17Clamped = await dimType.execute(
        {
          id: 'w17-10',
          name: 'yo_browser_type',
          arguments: { text: '10' },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(w17Clamped.isError).toBe(true)
      expect(String(w17Clamped.content)).toContain('yobrowser_type_unverified')
      expect(String(w17Clamped.content)).toContain('"pageModified":true')
      expect(String(w17Clamped.content)).toContain('"actualValue":"100"')
      expect(await evalVal('w17-sess', 'document.getElementById("t").value')).toBe('100')

      // W17 control: valid value 101 still succeeds as written (3/3)
      await browser.loadUrl('w17-sess', `${baseUrl}/w17-win-capture`)
      await evalVal(
        'w17-sess',
        '(() => { const el=document.getElementById("t"); el.focus(); el.select(); })()'
      )
      const w17Valid = await dimType.execute(
        {
          id: 'w17-101',
          name: 'yo_browser_type',
          arguments: { text: '101' },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(w17Valid.isError).toBeFalsy()
      expect(JSON.parse(String(w17Valid.content))).toMatchObject({
        typed: 3,
        requestedLength: 3,
        status: 'written',
        verified: true
      })
      expect(await evalVal('w17-sess', 'document.getElementById("t").value')).toBe('101')

      // W19: destructive oninput filtering (losing selection) vs preserved beforeinput rejection
      await browser.loadUrl('w17-sess', `${baseUrl}/w19-filter`)

      // Partial selection deleted: "A-old-Z" -> "A--Z" => unverified with pageModified=true & actualValue="A--Z"
      await evalVal(
        'w17-sess',
        '(() => { const el=document.getElementById("filtered"); el.focus(); el.setSelectionRange(2, 5); })()'
      )
      const w19PartialDel = await dimType.execute(
        {
          id: 'w19-partial',
          name: 'yo_browser_type',
          arguments: { text: '123' },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(w19PartialDel.isError).toBe(true)
      expect(String(w19PartialDel.content)).toContain('yobrowser_type_unverified')
      expect(String(w19PartialDel.content)).toContain('"pageModified":true')
      expect(String(w19PartialDel.content)).toContain('"actualValue":"A--Z"')
      expect(await evalVal('w17-sess', 'document.getElementById("filtered").value')).toBe('A--Z')

      // Select-all deleted on input & textarea: "OLD" -> "" => unverified with pageModified=true & actualValue=""
      for (const elId of ['filtered-all', 'filtered-ta'] as const) {
        await evalVal(
          'w17-sess',
          `(() => { const el=document.getElementById(${JSON.stringify(elId)}); el.focus(); el.select(); })()`
        )
        const r = await dimType.execute(
          {
            id: `w19-${elId}`,
            name: 'yo_browser_type',
            arguments: { text: '123' },
            sessionId: 'w17-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(r.isError).toBe(true)
        expect(String(r.content)).toContain('yobrowser_type_unverified')
        expect(String(r.content)).toContain('"pageModified":true')
        expect(String(r.content)).toContain('"actualValue":""')
      }

      // beforeinput prevented: "A-old-Z" preserved unchanged => rejected with valueChanged=false & actualValue="A-old-Z"
      await evalVal(
        'w17-sess',
        '(() => { const el=document.getElementById("prevented"); el.focus(); el.setSelectionRange(2, 5); })()'
      )
      const w19Prevented = await dimType.execute(
        {
          id: 'w19-prevented',
          name: 'yo_browser_type',
          arguments: { text: '123' },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(w19Prevented.isError).toBe(true)
      expect(String(w19Prevented.content)).toContain('yobrowser_type_rejected')
      expect(String(w19Prevented.content)).toContain('"valueChanged":false')
      expect(String(w19Prevented.content)).toContain('"actualValue":"A-old-Z"')
      expect(await evalVal('w17-sess', 'document.getElementById("prevented").value')).toBe(
        'A-old-Z'
      )

      // Empty field filtered: "" stays "" => rejected with valueChanged=false
      await evalVal('w17-sess', 'document.getElementById("filtered-empty").focus()')
      const w19Empty = await dimType.execute(
        {
          id: 'w19-empty',
          name: 'yo_browser_type',
          arguments: { text: '123' },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(w19Empty.isError).toBe(true)
      expect(String(w19Empty.content)).toContain('yobrowser_type_rejected')
      expect(String(w19Empty.content)).toContain('"valueChanged":false')

      // Normal partial replacement control: "A-old-Z" -> "A-123-Z"
      await evalVal(
        'w17-sess',
        '(() => { const el=document.getElementById("normal"); el.focus(); el.setSelectionRange(2, 5); })()'
      )
      const w19Normal = await dimType.execute(
        {
          id: 'w19-normal',
          name: 'yo_browser_type',
          arguments: { text: '123' },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(w19Normal.isError).toBeFalsy()
      expect(await evalVal('w17-sess', 'document.getElementById("normal").value')).toBe('A-123-Z')

      // W22: reject out-of-viewport / negative / exact-edge / fullPage coordinates without DOM side effects
      await browser.loadUrl('w17-sess', `${baseUrl}/w22-tall`)
      const vp = (await evalVal(
        'w17-sess',
        '({ w: window.innerWidth, h: window.innerHeight })'
      )) as { w: number; h: number }
      expect(vp.w).toBeGreaterThan(100)
      expect(vp.h).toBeGreaterThan(100)

      // Valid in-viewport click hits top button and focuses it
      const validClick = await dimClick.execute(
        {
          id: 'w22-ok',
          name: 'yo_browser_click',
          arguments: { x: 10, y: 90 },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(validClick.isError).toBeFalsy()
      expect(await evalVal('w17-sess', 'window.__topClicks')).toBe(1)
      expect(await evalVal('w17-sess', 'document.activeElement.id')).toBe('top-btn')
      const docClicksBefore = (await evalVal('w17-sess', 'window.__docClicks.length')) as number

      // Out-of-viewport coordinates (negative, fullPage Y, exact width/height, huge X) must fail with zero clicks and preserve focus
      for (const [cx, cy] of [
        [-15, 90],
        [10, -1],
        [vp.w, 10],
        [10, vp.h],
        [10, 2830],
        [9999, 10]
      ]) {
        const bad = await dimClick.execute(
          {
            id: `w22-bad-${cx}-${cy}`,
            name: 'yo_browser_click',
            arguments: { x: cx, y: cy },
            sessionId: 'w17-sess',
            turnId: 't1'
          },
          new AbortController().signal
        )
        expect(bad.isError, `(${cx}, ${cy}) => ${bad.content}`).toBe(true)
        expect(String(bad.content)).toContain('yobrowser_click_out_of_viewport')
      }
      expect(await evalVal('w17-sess', 'window.__docClicks.length')).toBe(docClicksBefore)
      expect(await evalVal('w17-sess', 'document.activeElement.id')).toBe('top-btn')

      // Inside bottom-right corner (w-1, h-1) is valid
      const edgeOk = await dimClick.execute(
        {
          id: 'w22-edge-ok',
          name: 'yo_browser_click',
          arguments: { x: vp.w - 1, y: vp.h - 1 },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(edgeOk.isError).toBeFalsy()

      // Scrolling bottom button into view and clicking its viewport coordinates succeeds
      const btnRect = (await evalVal(
        'w17-sess',
        '(() => { const b=document.getElementById("bottom-btn"); b.scrollIntoView({block:"center"}); const r=b.getBoundingClientRect(); return { x: Math.round(r.left + r.width/2), y: Math.round(r.top + r.height/2) }; })()'
      )) as { x: number; y: number }
      const afterScrollClick = await dimClick.execute(
        {
          id: 'w22-scrolled',
          name: 'yo_browser_click',
          arguments: { x: btnRect.x, y: btnRect.y },
          sessionId: 'w17-sess',
          turnId: 't1'
        },
        new AbortController().signal
      )
      expect(afterScrollClick.isError).toBeFalsy()
      expect(await evalVal('w17-sess', 'window.__bottomClicks')).toBe(1)
    },
    35_000
  )

  it.skipIf(!hasChrome)(
    'W18/W20/W21 (real Chrome): settles loading-phase same-document goBack on load finish, refreshes canGoBack/canGoForward during slow load, and follows/cleans popup tabs per session without affecting other sessions',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w18w21-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const slowAssets: http.ServerResponse[] = []
      const server = http.createServer((req, res) => {
        const reqPath = (req.url || '/').split('?')[0]
        if (reqPath === '/w20-links') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Links</title></head>
            <body style="margin:0;padding:0">
              <a id="go" href="/w20-article" style="display:block;width:120px;height:60px;background:#2563eb;color:#fff">Go</a>
            </body></html>`)
          return
        }
        if (reqPath === '/w20-second') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Second</title></head><body>SECOND</body></html>'
          )
          return
        }
        if (reqPath === '/w20-article') {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Cache-Control': 'no-store'
          })
          res.end(`<!doctype html><html><head><title>Article</title></head><body>
            <h1 id="state">WAIT</h1>
            <img src="/w20-big.svg?t=${Date.now()}-${Math.random()}" />
            <script>
              setTimeout(() => history.replaceState(null, '', '/w20-alias'), 100)
              setTimeout(() => history.pushState(null, '', '/w20-next'), 220)
              window.addEventListener('load', () => {
                document.getElementById('state').textContent = 'DONE ' + location.pathname
              })
            </script>
          </body></html>`)
          return
        }
        if (reqPath === '/w20-big.svg') {
          res.writeHead(200, {
            'Content-Type': 'image/svg+xml',
            'Cache-Control': 'no-store'
          })
          slowAssets.push(res)
          return
        }
        if (reqPath === '/w21-a') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Page A</title></head>
            <body style="margin:0;padding:0">
              <a id="blank" href="/w21-pop" target="_blank" style="display:block;width:250px;height:60px;background:#0ea5e9;color:#fff">popup</a>
            </body></html>`)
          return
        }
        if (reqPath === '/w21-pop') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Popup 1</title></head>
            <body style="margin:0;padding:0">
              <a id="blank2" href="/w21-pop2" target="_blank" rel="noopener" style="display:block;width:250px;height:60px;background:#10b981;color:#fff">popup2</a>
              <button id="winopen" onclick="window.open('/w21-pop2', '_blank')" style="display:block;width:250px;height:60px;background:#f59e0b;color:#fff">winopen</button>
            </body></html>`)
          return
        }
        if (reqPath === '/w21-pop2') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Popup 2</title></head><body><h1>POP2</h1></body></html>'
          )
          return
        }
        if (reqPath === '/w21-b') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>Page B</title></head><body><h1>PAGE B</h1></body></html>'
          )
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><body>ok</body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        for (const r of slowAssets) {
          try {
            r.end('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>')
          } catch {
            // ignore
          }
        }
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const emitted: Array<{ name: string; payload: unknown }> = []
      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250,
        emitEvent: (name, payload) => emitted.push({ name, payload })
      })
      cleanups.push(() => browser.shutdown())

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      // W20: Case 1 (fresh /w20-links -> click -> /w20-article -> /w20-next): events refresh canGoBack=true, canGoForward=false while still Loading
      // AND W18: calling goBack while /w20-big.svg is pending stays loading until SVG completes, then settles immediately (< 1.5s, NOT 6.2s timeout!)
      await browser.loadUrl('w18-sess', `${baseUrl}/w20-links`)
      const startIdx1 = emitted.length
      await browser.toolHandler.callTool('yo_browser_click', { x: 24, y: 20 }, 'w18-sess')

      await vi.waitFor(
        () => {
          const latest = emitted
            .slice(startIdx1)
            .filter(
              (e) =>
                e.name === 'browser.status.changed' &&
                (e.payload as { sessionId?: string }).sessionId === 'w18-sess'
            )
            .map(
              (e) =>
                (
                  e.payload as {
                    status?: {
                      loading?: boolean
                      canGoBack?: boolean
                      canGoForward?: boolean
                      page?: { url?: string; status?: string }
                    }
                  }
                ).status
            )
            .pop()
          expect(latest?.page?.url).toBe(`${baseUrl}/w20-next`)
          expect(latest?.loading).toBe(true)
          expect(latest?.page?.status).toBe(BrowserPageStatus.Loading)
          expect(latest?.canGoBack).toBe(true)
          expect(latest?.canGoForward).toBe(false)
        },
        { timeout: 4_000 }
      )

      // W18: invoke goBack during pending slow image; finish image after 350ms -> must settle right after load (not wait 6200ms timeout!)
      const goBackStart = Date.now()
      const backPromise = browser.goBack('w18-sess', 6_200)
      await new Promise((resolve) => setTimeout(resolve, 350))
      // While slow image is still open, page is still loading and backPromise hasn't falsely claimed Ready
      expect((await browser.getBrowserStatus('w18-sess')).loading).toBe(true)
      const finishTime = Date.now()
      slowAssets.pop()?.end('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>')
      await backPromise
      const afterFinishMs = Date.now() - finishTime
      const totalBackMs = Date.now() - goBackStart
      expect(afterFinishMs).toBeLessThan(1_500)
      expect(totalBackMs).toBeLessThan(3_000)

      const settledW18 = await browser.getBrowserStatus('w18-sess')
      expect(settledW18.loading).toBe(false)
      expect(settledW18.page?.status).toBe(BrowserPageStatus.Ready)
      expect(settledW18.page?.url).toBe(`${baseUrl}/w20-alias`)
      expect(await evalVal('w18-sess', 'document.getElementById("state").textContent')).toBe(
        'DONE /w20-alias'
      )

      // W20: Case 2 (/w20-links -> /w20-second -> goBack to /w20-links [canGoForward=true] -> click link): forward history must clear to false in events during loading!
      await browser.loadUrl('w20-sess', `${baseUrl}/w20-links`)
      await browser.loadUrl('w20-sess', `${baseUrl}/w20-second`)
      await browser.goBack('w20-sess', 4_000)
      const beforeClickStatus = await browser.getBrowserStatus('w20-sess')
      expect(beforeClickStatus.canGoForward).toBe(true)
      expect(beforeClickStatus.canGoBack).toBe(false)

      const startIdx2 = emitted.length
      await browser.toolHandler.callTool('yo_browser_click', { x: 24, y: 20 }, 'w20-sess')
      await vi.waitFor(
        () => {
          const latest = emitted
            .slice(startIdx2)
            .filter(
              (e) =>
                e.name === 'browser.status.changed' &&
                (e.payload as { sessionId?: string }).sessionId === 'w20-sess'
            )
            .map(
              (e) =>
                (
                  e.payload as {
                    status?: {
                      loading?: boolean
                      canGoBack?: boolean
                      canGoForward?: boolean
                      page?: { url?: string }
                    }
                  }
                ).status
            )
            .pop()
          expect(latest?.page?.url).toBe(`${baseUrl}/w20-next`)
          expect(latest?.loading).toBe(true)
          expect(latest?.canGoBack).toBe(true)
          expect(latest?.canGoForward).toBe(false)
        },
        { timeout: 4_000 }
      )
      const polledW20 = await browser.getBrowserStatus('w20-sess')
      expect(polledW20.canGoBack).toBe(true)
      expect(polledW20.canGoForward).toBe(false)
      slowAssets.pop()?.end('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>')

      // W21: target="_blank" and consecutive popups follow active page in session A, close fallback restores parent, and destroySessionBrowser('a') closes ALL A-owned tabs while keeping session B intact
      await browser.loadUrl('w21-a', `${baseUrl}/w21-a`)
      await browser.loadUrl('w21-b', `${baseUrl}/w21-b`)

      const clickPop1 = JSON.parse(
        await browser.toolHandler.callTool('yo_browser_click', { x: 22, y: 20 }, 'w21-a')
      ) as { clicked?: boolean; openedNewPage?: boolean; url?: string }
      expect(clickPop1.clicked).toBe(true)
      expect(clickPop1.openedNewPage).toBe(true)
      expect(clickPop1.url).toBe(`${baseUrl}/w21-pop`)
      expect(await evalVal('w21-a', 'location.pathname')).toBe('/w21-pop')
      expect(await evalVal('w21-b', 'location.pathname')).toBe('/w21-b')

      // Consecutive popup from /w21-pop -> /w21-pop2
      const clickPop2 = JSON.parse(
        await browser.toolHandler.callTool('yo_browser_click', { x: 22, y: 20 }, 'w21-a')
      ) as { clicked?: boolean; openedNewPage?: boolean; url?: string }
      expect(clickPop2.openedNewPage).toBe(true)
      expect(await evalVal('w21-a', 'location.pathname')).toBe('/w21-pop2')

      // Closing child popup via window.close() falls back cleanly to parent (/w21-pop)
      await evalVal('w21-a', 'window.close()').catch(() => {})
      await vi.waitFor(
        async () => {
          expect(await evalVal('w21-a', 'location.pathname')).toBe('/w21-pop')
        },
        { timeout: 4_000 }
      )

      // Open another popup via window.open('/w21-pop2') button click and then destroy session A -> ALL A tabs (/w21-a, /w21-pop, /w21-pop2) must be gone while session B stays alive!
      const clickWinOpen = JSON.parse(
        await browser.toolHandler.callTool('yo_browser_click', { x: 22, y: 80 }, 'w21-a')
      ) as { clicked?: boolean; openedNewPage?: boolean; url?: string }
      expect(clickWinOpen.clicked).toBe(true)
      expect(clickWinOpen.openedNewPage).toBe(true)
      expect(await evalVal('w21-a', 'location.pathname')).toBe('/w21-pop2')

      const debugOrigin = (browser as unknown as { debugHttpOrigin?: string }).debugHttpOrigin
      expect(debugOrigin).toBeTruthy()

      await browser.destroySessionBrowser('w21-a')
      await vi.waitFor(
        async () => {
          const listResp = await fetch(`${debugOrigin}/json/list`)
          const pages = ((await listResp.json()) as Array<{ type?: string; url?: string }>).filter(
            (t) => t.type === 'page' && t.url?.startsWith(baseUrl)
          )
          const urls = pages.map((p) => p.url)
          expect(urls.some((u) => u?.includes('/w21-a'))).toBe(false)
          expect(urls.some((u) => u?.includes('/w21-pop'))).toBe(false)
          expect(urls.some((u) => u?.includes('/w21-b'))).toBe(true)
        },
        { timeout: 4_000 }
      )
      expect(await evalVal('w21-b', 'location.pathname')).toBe('/w21-b')
    },
    40_000
  )

  it.skipIf(!hasChrome)(
    'W25 (real Chrome): yo_browser_click succeeds and returns openedNewPage when window.open is followed by synchronous main-thread work on the opener',
    async () => {
      const userDataPath = fs.mkdtempSync(path.join(os.tmpdir(), 'deepchat-real-cdp-w25-'))
      cleanups.push(async () => {
        fs.rmSync(userDataPath, { recursive: true, force: true })
      })

      const server = http.createServer((req, res) => {
        const parsed = new URL(req.url || '/', 'http://127.0.0.1')
        if (parsed.pathname === '/w25-open') {
          const ms = Math.max(0, Math.min(200, Number(parsed.searchParams.get('ms') || '0')))
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(`<!doctype html><html><head><title>Opener</title></head>
            <body style="margin:0;padding:0">
              <button id="open-btn" style="width:200px;height:72px" onclick="window.open('/w25-result'); const t = performance.now(); while (performance.now() - t < ${ms}) {}">Open</button>
            </body></html>`)
          return
        }
        if (parsed.pathname === '/w25-result') {
          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          res.end(
            '<!doctype html><html><head><title>result</title></head><body><h1>RESULT</h1></body></html>'
          )
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
        res.end('<!doctype html><html><head><title>B</title></head><body><h1>B</h1></body></html>')
      })
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
      const addr = server.address()
      const baseUrl = `http://127.0.0.1:${typeof addr === 'object' && addr ? addr.port : 0}`
      cleanups.push(async () => {
        await new Promise<void>((resolve) => server.close(() => resolve()))
      })

      const browser = createExternalCdpBrowserAdapter({
        userDataPath,
        previewCaptureIntervalMs: 250
      })
      cleanups.push(() => browser.shutdown())

      const evalVal = async (sid: string, expression: string) => {
        const res = await browser.toolHandler.callTool('yo_browser_evaluate', { expression }, sid)
        return (JSON.parse(res) as { result?: { value?: unknown } }).result?.value
      }

      await browser.loadUrl('w25-b', `${baseUrl}/w25-b`)

      for (const ms of [0, 10, 50, 100]) {
        const sid = `w25-a-${ms}`
        await browser.loadUrl(sid, `${baseUrl}/w25-open?ms=${ms}`)
        const raw = await browser.toolHandler.callTool('yo_browser_click', { x: 22, y: 25 }, sid)
        const parsed = JSON.parse(raw) as {
          clicked?: boolean
          openedNewPage?: boolean
          url?: string
          title?: string
        }
        expect(parsed.clicked, `ms=${ms}`).toBe(true)
        expect(parsed.openedNewPage, `ms=${ms}`).toBe(true)
        expect(parsed.url, `ms=${ms}`).toBe(`${baseUrl}/w25-result`)
        expect(parsed.title, `ms=${ms}`).toBe('result')
        expect(await evalVal(sid, 'location.pathname')).toBe('/w25-result')
        expect(await evalVal('w25-b', 'location.pathname')).toBe('/w25-b')
        await browser.destroySessionBrowser(sid)
      }

      const debugOrigin = (browser as unknown as { debugHttpOrigin?: string }).debugHttpOrigin
      expect(debugOrigin).toBeTruthy()
      await vi.waitFor(
        async () => {
          const listResp = await fetch(`${debugOrigin}/json/list`)
          const pages = ((await listResp.json()) as Array<{ type?: string; url?: string }>).filter(
            (t) => t.type === 'page' && t.url?.startsWith(baseUrl)
          )
          expect(pages.map((p) => p.url)).toEqual([`${baseUrl}/w25-b`])
        },
        { timeout: 4_000 }
      )
    },
    35_000
  )
})
