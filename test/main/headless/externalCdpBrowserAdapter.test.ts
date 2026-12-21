import * as http from 'node:http'
import * as os from 'node:os'
import * as path from 'node:path'
import { createHash } from 'node:crypto'
import type { Duplex } from 'node:stream'
import { afterEach, describe, expect, it } from 'vitest'
import {
  createExternalCdpBrowserAdapter,
  detectExternalChromiumBinary
} from '@/headless/externalCdpBrowserAdapter'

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

function decodeWsClientFrame(buf: Buffer): string | null {
  if (buf.length < 6) return null
  const masked = (buf[1] & 0x80) !== 0
  let len = buf[1] & 0x7f
  let offset = 2
  if (len === 126) {
    if (buf.length < 8) return null
    len = buf.readUInt16BE(2)
    offset = 4
  }
  if (!masked || buf.length < offset + 4 + len) return null
  const mask = buf.subarray(offset, offset + 4)
  const payload = Buffer.alloc(len)
  for (let i = 0; i < len; i += 1) {
    payload[i] = buf[offset + 4 + i] ^ mask[i % 4]
  }
  return payload.toString('utf8')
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
        const decoded = decodeWsClientFrame(chunk)
        if (!decoded) return
        const cmd = JSON.parse(decoded) as { id: number; method: string }
        receivedMethods.push(cmd.method)
        let result: Record<string, unknown> = {}
        if (cmd.method === 'Runtime.evaluate') {
          result = { result: { value: 'Example Domain' } }
        } else if (cmd.method === 'Page.captureScreenshot') {
          result = { data: 'iVBORw0KGgo=' }
        }
        socket.write(encodeWsTextFrame(JSON.stringify({ id: cmd.id, result })))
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
})
