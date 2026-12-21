import { spawn, type ChildProcess } from 'node:child_process'
import * as fs from 'node:fs'
import * as path from 'node:path'
import {
  BrowserPageStatus,
  type BrowserImportApplyResult,
  type BrowserImportPreview,
  type BrowserImportScanResult,
  type BrowserPageInfo,
  type BrowserPreviewMode,
  type BrowserPreviewModeResult,
  type DownloadInfo,
  type ScreenshotOptions,
  type YoBrowserStatus
} from '@shared/types/browser'
import type { IYoBrowserPresenter } from '@shared/types/desktop'
import { TOOL_EXECUTION, type MCPToolDefinition } from '@shared/types/mcp'

export interface ExternalCdpBrowserAdapterOptions {
  userDataPath: string
  browserExecutablePath?: string
  cdpEndpointUrl?: string
  headless?: boolean
}

interface CdpSessionState {
  sessionId: string
  wsUrl: string
  url: string
  title: string
  loading: boolean
  canGoBack: boolean
  canGoForward: boolean
  nextCmdId: number
  ws: WebSocket | null
  pending: Map<number, { resolve: (val: unknown) => void; reject: (err: Error) => void }>
}

const MAC_CANDIDATES = [
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
  '/Applications/Chromium.app/Contents/MacOS/Chromium',
  '/Applications/Brave Browser.app/Contents/MacOS/Brave Browser'
]

const WIN_CANDIDATES = [
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
  'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe'
]

const LINUX_CANDIDATES = [
  '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable',
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
  '/usr/bin/microsoft-edge'
]

export function detectExternalChromiumBinary(
  overridePath?: string,
  platform: NodeJS.Platform = process.platform
): string | null {
  const candidates = [
    overridePath?.trim(),
    process.env.DEEPCHAT_EXTERNAL_BROWSER_BIN?.trim(),
    ...(platform === 'darwin'
      ? MAC_CANDIDATES
      : platform === 'win32'
        ? WIN_CANDIDATES
        : LINUX_CANDIDATES)
  ].filter((p): p is string => Boolean(p))

  for (const candidate of candidates) {
    try {
      if (fs.existsSync(candidate)) {
        return candidate
      }
    } catch {
      // continue searching
    }
  }
  return null
}

function createCdpToolDefinitions(): MCPToolDefinition[] {
  return [
    {
      type: 'function',
      function: {
        name: 'yo_browser_navigate',
        description: 'Navigate the external Chromium CDP browser session to a URL.',
        parameters: {
          type: 'object',
          properties: {
            url: { type: 'string', description: 'HTTP(S) URL to navigate to.' }
          },
          required: ['url']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_screenshot',
        description: 'Capture a base64 PNG screenshot from the active external CDP browser page.',
        parameters: {
          type: 'object',
          properties: {
            fullPage: { type: 'boolean', description: 'Capture full scrollable page.' }
          }
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.read.sequential
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_evaluate',
        description: 'Evaluate a JavaScript expression inside the external CDP browser page.',
        parameters: {
          type: 'object',
          properties: {
            expression: { type: 'string', description: 'JavaScript expression to evaluate.' }
          },
          required: ['expression']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_click',
        description: 'Click at viewport coordinates (x, y) inside the external CDP browser page.',
        parameters: {
          type: 'object',
          properties: {
            x: { type: 'number' },
            y: { type: 'number' }
          },
          required: ['x', 'y']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    },
    {
      type: 'function',
      function: {
        name: 'yo_browser_type',
        description: 'Insert text into the currently focused element in the external CDP browser.',
        parameters: {
          type: 'object',
          properties: {
            text: { type: 'string' }
          },
          required: ['text']
        }
      },
      server: { name: 'yobrowser-cdp', icons: '', description: 'External Chromium CDP adapter' },
      execution: TOOL_EXECUTION.write
    }
  ]
}

export class ExternalCdpBrowserAdapter implements IYoBrowserPresenter {
  private readonly userDataPath: string
  private readonly overrideExecutable?: string
  private readonly fixedEndpointUrl?: string
  private readonly headless: boolean
  private browserChild: ChildProcess | null = null
  private debugHttpOrigin: string | null = null
  private readonly sessions = new Map<string, CdpSessionState>()

  readonly toolHandler = {
    getToolDefinitions: (): MCPToolDefinition[] => createCdpToolDefinitions(),
    callTool: async (
      toolName: string,
      args: Record<string, unknown>,
      conversationId = 'default'
    ): Promise<string> => {
      switch (toolName) {
        case 'yo_browser_navigate': {
          const url = String(args.url ?? '').trim()
          if (!/^https?:\/\//i.test(url)) {
            throw new Error('Only http:// and https:// URLs are allowed in external CDP browser')
          }
          const status = await this.loadUrl(conversationId, url)
          return JSON.stringify(status)
        }
        case 'yo_browser_screenshot': {
          const data = await this.captureScreenshot(conversationId, {
            fullPage: Boolean(args.fullPage)
          })
          return JSON.stringify({ mimeType: 'image/png', dataBase64: data })
        }
        case 'yo_browser_evaluate': {
          const expression = String(args.expression ?? '')
          const result = await this.sendCdpCommand(conversationId, 'Runtime.evaluate', {
            expression,
            returnByValue: true,
            awaitPromise: true
          })
          return JSON.stringify(result)
        }
        case 'yo_browser_click': {
          const x = Number(args.x ?? 0)
          const y = Number(args.y ?? 0)
          await this.sendCdpCommand(conversationId, 'Input.dispatchMouseEvent', {
            type: 'mousePressed',
            x,
            y,
            button: 'left',
            clickCount: 1
          })
          await this.sendCdpCommand(conversationId, 'Input.dispatchMouseEvent', {
            type: 'mouseReleased',
            x,
            y,
            button: 'left',
            clickCount: 1
          })
          return JSON.stringify({ clicked: true, x, y })
        }
        case 'yo_browser_type': {
          const text = String(args.text ?? '')
          await this.sendCdpCommand(conversationId, 'Input.insertText', { text })
          return JSON.stringify({ typed: text.length })
        }
        default:
          throw new Error(`Unsupported external CDP browser tool: ${toolName}`)
      }
    }
  }

  constructor(options: ExternalCdpBrowserAdapterOptions) {
    this.userDataPath = options.userDataPath
    this.overrideExecutable = options.browserExecutablePath
    this.fixedEndpointUrl = options.cdpEndpointUrl?.replace(/\/+$/, '')
    this.headless = options.headless ?? true
  }

  private async ensureDebugHttpOrigin(): Promise<string> {
    if (this.fixedEndpointUrl) {
      return this.fixedEndpointUrl
    }
    if (this.debugHttpOrigin && this.browserChild && this.browserChild.exitCode === null) {
      return this.debugHttpOrigin
    }

    const binary = detectExternalChromiumBinary(this.overrideExecutable)
    if (!binary) {
      throw new Error(
        'No external Chrome/Edge/Chromium installation found. Set DEEPCHAT_EXTERNAL_BROWSER_BIN or install Chrome/Edge.'
      )
    }

    const profileDir = path.join(this.userDataPath, 'external-cdp-profile')
    fs.mkdirSync(profileDir, { recursive: true })

    const args = [
      '--remote-debugging-port=0',
      `--user-data-dir=${profileDir}`,
      '--no-first-run',
      '--no-default-browser-check',
      ...(this.headless ? ['--headless=new'] : []),
      'about:blank'
    ]

    const child = spawn(binary, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true
    })
    this.browserChild = child

    const wsUrl = await new Promise<string>((resolve, reject) => {
      let stderrBuf = ''
      const timer = setTimeout(() => {
        reject(new Error('Timed out waiting for external Chromium CDP debugging endpoint'))
      }, 15_000)

      const onData = (chunk: Buffer | string) => {
        stderrBuf += typeof chunk === 'string' ? chunk : chunk.toString('utf8')
        const match = stderrBuf.match(/DevTools listening on (ws:\/\/[^\s]+)/)
        if (match) {
          clearTimeout(timer)
          child.stderr?.off('data', onData)
          resolve(match[1])
        }
      }
      child.stderr?.on('data', onData)
      child.once('exit', (code) => {
        clearTimeout(timer)
        reject(new Error(`External Chromium exited early with code ${code ?? -1}`))
      })
    })

    const parsed = new URL(wsUrl)
    this.debugHttpOrigin = `http://${parsed.host}`
    return this.debugHttpOrigin
  }

  private async ensureSession(sessionId: string): Promise<CdpSessionState> {
    const existing = this.sessions.get(sessionId)
    if (existing && existing.ws && existing.ws.readyState === WebSocket.OPEN) {
      return existing
    }

    const origin = await this.ensureDebugHttpOrigin()
    const listResp = await fetch(`${origin}/json/list`)
    if (!listResp.ok) {
      throw new Error(`CDP target discovery failed with HTTP ${listResp.status}`)
    }
    const targets = (await listResp.json()) as Array<{
      type?: string
      url?: string
      title?: string
      webSocketDebuggerUrl?: string
    }>
    const pageTarget =
      targets.find((t) => t.type === 'page' && t.webSocketDebuggerUrl) ?? targets[0]
    if (!pageTarget?.webSocketDebuggerUrl) {
      throw new Error('No debuggable page target available on external Chromium CDP endpoint')
    }

    const state: CdpSessionState = {
      sessionId,
      wsUrl: pageTarget.webSocketDebuggerUrl,
      url: pageTarget.url ?? 'about:blank',
      title: pageTarget.title ?? '',
      loading: false,
      canGoBack: false,
      canGoForward: false,
      nextCmdId: 1,
      ws: null,
      pending: new Map()
    }

    const ws = new WebSocket(state.wsUrl)
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('CDP WebSocket open timed out')), 10_000)
      ws.addEventListener('open', () => {
        clearTimeout(timer)
        resolve()
      })
      ws.addEventListener('error', () => {
        clearTimeout(timer)
        reject(new Error('CDP WebSocket connection failed'))
      })
    })

    ws.addEventListener('message', (event) => {
      try {
        const msg = JSON.parse(String(event.data)) as {
          id?: number
          result?: unknown
          error?: { message?: string }
        }
        if (typeof msg.id === 'number') {
          const waiter = state.pending.get(msg.id)
          if (waiter) {
            state.pending.delete(msg.id)
            if (msg.error) {
              waiter.reject(new Error(msg.error.message ?? 'CDP command failed'))
            } else {
              waiter.resolve(msg.result)
            }
          }
        }
      } catch {
        // ignore malformed CDP message
      }
    })

    ws.addEventListener('close', () => {
      for (const waiter of state.pending.values()) {
        waiter.reject(new Error('CDP WebSocket closed'))
      }
      state.pending.clear()
      state.ws = null
    })

    state.ws = ws
    this.sessions.set(sessionId, state)
    return state
  }

  private async sendCdpCommand<T = Record<string, unknown>>(
    sessionId: string,
    method: string,
    params: Record<string, unknown> = {}
  ): Promise<T> {
    const state = await this.ensureSession(sessionId)
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
      throw new Error('CDP WebSocket is not open')
    }
    const id = state.nextCmdId++
    return await new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        state.pending.delete(id)
        reject(new Error(`CDP command timed out: ${method}`))
      }, 20_000)
      state.pending.set(id, {
        resolve: (value) => {
          clearTimeout(timer)
          resolve(value as T)
        },
        reject: (err) => {
          clearTimeout(timer)
          reject(err)
        }
      })
      state.ws!.send(JSON.stringify({ id, method, params }))
    })
  }

  private toStatus(sessionId: string): YoBrowserStatus {
    const state = this.sessions.get(sessionId)
    const page: BrowserPageInfo | null = state
      ? {
          id: sessionId,
          url: state.url,
          title: state.title || state.url,
          status: state.loading ? BrowserPageStatus.Loading : BrowserPageStatus.Ready,
          createdAt: Date.now(),
          updatedAt: Date.now()
        }
      : null
    return {
      initialized: Boolean(state),
      page,
      canGoBack: state?.canGoBack ?? false,
      canGoForward: state?.canGoForward ?? false,
      visible: false,
      loading: state?.loading ?? false
    }
  }

  async getBrowserStatus(sessionId: string): Promise<YoBrowserStatus> {
    return this.toStatus(sessionId)
  }

  async loadUrl(sessionId: string, url: string): Promise<YoBrowserStatus> {
    const state = await this.ensureSession(sessionId)
    state.loading = true
    try {
      await this.sendCdpCommand(sessionId, 'Page.navigate', { url })
      state.url = url
      const evalRes = await this.sendCdpCommand<{ result?: { value?: string } }>(
        sessionId,
        'Runtime.evaluate',
        { expression: 'document.title', returnByValue: true }
      ).catch(() => null)
      if (evalRes?.result?.value) {
        state.title = String(evalRes.result.value)
      }
      return this.toStatus(sessionId)
    } finally {
      state.loading = false
    }
  }

  focusSessionBrowser(): boolean {
    return false
  }

  async attachSessionBrowser(): Promise<boolean> {
    return false
  }

  async updateSessionBrowserBounds(): Promise<void> {}

  async detachSessionBrowser(): Promise<void> {}

  async setPreviewMode(
    _sessionId: string,
    mode: BrowserPreviewMode
  ): Promise<BrowserPreviewModeResult> {
    return {
      mode,
      surface: 'renderer-canvas',
      applied: true
    } as unknown as BrowserPreviewModeResult
  }

  async releaseInactivePreview(): Promise<void> {}

  dismissPreview(): boolean {
    return true
  }

  async destroySessionBrowser(sessionId: string): Promise<void> {
    const state = this.sessions.get(sessionId)
    if (state) {
      try {
        state.ws?.close()
      } catch {
        // ignore
      }
      this.sessions.delete(sessionId)
    }
  }

  async goBack(sessionId: string): Promise<void> {
    await this.sendCdpCommand(sessionId, 'Runtime.evaluate', { expression: 'history.back()' })
  }

  async goForward(sessionId: string): Promise<void> {
    await this.sendCdpCommand(sessionId, 'Runtime.evaluate', { expression: 'history.forward()' })
  }

  async reload(sessionId: string): Promise<void> {
    await this.sendCdpCommand(sessionId, 'Page.reload', {})
  }

  async getNavigationState(
    sessionId: string
  ): Promise<{ canGoBack: boolean; canGoForward: boolean }> {
    const state = this.sessions.get(sessionId)
    return {
      canGoBack: state?.canGoBack ?? false,
      canGoForward: state?.canGoForward ?? false
    }
  }

  async captureScreenshot(sessionId: string, options?: ScreenshotOptions): Promise<string> {
    const res = await this.sendCdpCommand<{ data?: string }>(sessionId, 'Page.captureScreenshot', {
      format: 'png',
      captureBeyondViewport: Boolean(options?.fullPage)
    })
    return res.data ?? ''
  }

  async getBrowserPage(sessionId: string): Promise<BrowserPageInfo | null> {
    return this.toStatus(sessionId).page
  }

  async startDownload(url: string, savePath?: string): Promise<DownloadInfo> {
    return {
      id: `dl-${Date.now()}`,
      url,
      filePath: savePath ?? '',
      mimeType: 'application/octet-stream',
      receivedBytes: 0,
      totalBytes: 0,
      status: 'failed',
      error: 'Direct downloads are handled by the external browser instance.'
    }
  }

  async clearSandboxData(): Promise<void> {
    const profileDir = path.join(this.userDataPath, 'external-cdp-profile')
    await this.shutdown()
    fs.rmSync(profileDir, { recursive: true, force: true })
  }

  async scanImportSources(): Promise<BrowserImportScanResult> {
    return {
      sources: [],
      scannedAt: Date.now()
    } as unknown as BrowserImportScanResult
  }

  async previewImport(): Promise<BrowserImportPreview> {
    throw new Error('Browser profile import is managed externally in NSH Headless Core mode')
  }

  async applyImport(): Promise<BrowserImportApplyResult> {
    throw new Error('Browser profile import is managed externally in NSH Headless Core mode')
  }

  async shutdown(): Promise<void> {
    for (const sid of Array.from(this.sessions.keys())) {
      await this.destroySessionBrowser(sid)
    }
    if (this.browserChild && this.browserChild.exitCode === null) {
      try {
        this.browserChild.kill('SIGTERM')
      } catch {
        // ignore
      }
    }
    this.browserChild = null
    this.debugHttpOrigin = null
  }
}

export function createExternalCdpBrowserAdapter(
  options: ExternalCdpBrowserAdapterOptions
): ExternalCdpBrowserAdapter {
  return new ExternalCdpBrowserAdapter(options)
}
