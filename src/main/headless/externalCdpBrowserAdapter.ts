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
  emitEvent?: (name: string, payload: unknown) => void
  previewCaptureIntervalMs?: number
}

interface NavigationWaiter {
  resolve: (outcome: { errorText?: string; unreachableUrl?: string; timedOut?: boolean }) => void
  timer: ReturnType<typeof setTimeout>
  targetUrl?: string
  sawTargetCommit?: boolean
  resolveOnFrameNavigated?: boolean
}

interface CdpSessionState {
  sessionId: string
  targetId: string
  wsUrl: string
  mainFrameId: string | null
  url: string
  title: string
  loading: boolean
  pageStatus: BrowserPageStatus
  lastError: string | null
  canGoBack: boolean
  canGoForward: boolean
  createdAt: number
  updatedAt: number
  nextCmdId: number
  ws: WebSocket | null
  pending: Map<number, { resolve: (val: unknown) => void; reject: (err: Error) => void }>
  navWaiter: NavigationWaiter | null
  previewMode: BrowserPreviewMode
  previewRunId: string
  previewSequence: number
  previewTimer: ReturnType<typeof setInterval> | null
  previewInFlight: boolean
}

interface CdpNavigationHistoryEntry {
  id: number
  url: string
  title?: string
}

interface CdpNavigationHistoryResult {
  currentIndex?: number
  entries?: CdpNavigationHistoryEntry[]
}

const MAX_PREVIEW_FRAME_BYTES = 512 * 1024
const DEFAULT_PREVIEW_INTERVAL_MS = 500
const DEFAULT_NAV_TIMEOUT_MS = 15_000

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

function isChromeErrorUrl(url: string | undefined | null): boolean {
  if (!url) return false
  return url.startsWith('chrome-error://')
}

export class ExternalCdpBrowserAdapter implements IYoBrowserPresenter {
  private readonly userDataPath: string
  private readonly overrideExecutable?: string
  private readonly fixedEndpointUrl?: string
  private readonly headless: boolean
  private readonly emitEvent?: (name: string, payload: unknown) => void
  private readonly previewCaptureIntervalMs: number
  private browserChild: ChildProcess | null = null
  private debugHttpOrigin: string | null = null
  private launchingOriginPromise: Promise<string> | null = null
  private readonly sessions = new Map<string, CdpSessionState>()
  private readonly pendingSessions = new Map<string, Promise<CdpSessionState>>()

  readonly toolHandler = {
    getToolDefinitions: (): MCPToolDefinition[] => createCdpToolDefinitions(),
    callTool: async (
      toolName: string,
      args: Record<string, unknown>,
      conversationId = 'default',
      _runId?: string,
      beforeMutation?: (normalizedArguments?: Record<string, unknown>) => void,
      signal?: AbortSignal
    ): Promise<string> => {
      signal?.throwIfAborted()
      switch (toolName) {
        case 'yo_browser_navigate': {
          const url = String(args.url ?? '').trim()
          if (!/^https?:\/\//i.test(url)) {
            throw new Error('Only http:// and https:// URLs are allowed in external CDP browser')
          }
          beforeMutation?.({ url })
          const status = await this.loadUrl(conversationId, url)
          signal?.throwIfAborted()
          if (status.page?.status === BrowserPageStatus.Error) {
            const state = this.sessions.get(conversationId)
            throw new Error(state?.lastError || status.page.title || 'Navigation failed')
          }
          return JSON.stringify(status)
        }
        case 'yo_browser_screenshot': {
          const data = await this.captureScreenshot(conversationId, {
            fullPage: Boolean(args.fullPage)
          })
          signal?.throwIfAborted()
          return JSON.stringify({ mimeType: 'image/png', dataBase64: data })
        }
        case 'yo_browser_evaluate': {
          const expression = String(args.expression ?? '')
          beforeMutation?.({ expression })
          const result = await this.sendCdpCommand(conversationId, 'Runtime.evaluate', {
            expression,
            returnByValue: true,
            awaitPromise: true
          })
          signal?.throwIfAborted()
          return JSON.stringify(result)
        }
        case 'yo_browser_click': {
          const x = Number(args.x ?? 0)
          const y = Number(args.y ?? 0)
          beforeMutation?.({ x, y })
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
          signal?.throwIfAborted()
          const state = this.sessions.get(conversationId)
          if (state) {
            await this.syncNavigationState(conversationId).catch(() => {})
            if (state.previewMode !== 'stopped') {
              void this.captureAndEmitPreviewFrame(state)
            }
          }
          return JSON.stringify({ clicked: true, x, y })
        }
        case 'yo_browser_type': {
          const text = String(args.text ?? '')
          beforeMutation?.({ text })
          await this.sendCdpCommand(conversationId, 'Input.insertText', { text })
          signal?.throwIfAborted()
          const state = this.sessions.get(conversationId)
          if (state && state.previewMode !== 'stopped') {
            void this.captureAndEmitPreviewFrame(state)
          }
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
    this.emitEvent = options.emitEvent
    this.previewCaptureIntervalMs = Math.max(
      150,
      options.previewCaptureIntervalMs ?? DEFAULT_PREVIEW_INTERVAL_MS
    )
  }

  private emitStatusChanged(
    sessionId: string,
    reason: 'created' | 'updated' | 'closed' | 'focused' | 'visibility',
    status: YoBrowserStatus | null
  ): void {
    if (!this.emitEvent) return
    try {
      this.emitEvent('browser.status.changed', {
        sessionId,
        reason,
        windowId: 1,
        visible: false,
        status,
        version: Date.now()
      })
    } catch {
      // ignore event emission failures
    }
  }

  private async ensureDebugHttpOrigin(): Promise<string> {
    if (this.fixedEndpointUrl) {
      return this.fixedEndpointUrl
    }
    if (this.debugHttpOrigin && this.browserChild && this.browserChild.exitCode === null) {
      return this.debugHttpOrigin
    }
    if (this.launchingOriginPromise) {
      return await this.launchingOriginPromise
    }

    const launchPromise = (async () => {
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
    })()

    this.launchingOriginPromise = launchPromise
    try {
      return await launchPromise
    } finally {
      if (this.launchingOriginPromise === launchPromise) {
        this.launchingOriginPromise = null
      }
    }
  }

  /**
   * Allocates a dedicated Chrome page target per sessionId (T02) so independent sessions never
   * share DOM state, navigation history, or destruction lifecycle.
   */
  private async createIsolatedPageTarget(origin: string): Promise<{
    id: string
    url: string
    title: string
    webSocketDebuggerUrl: string
  }> {
    const newUrl = `${origin}/json/new?about:blank`
    let resp = await fetch(newUrl, { method: 'PUT' })
    if (resp.status === 405) {
      resp = await fetch(newUrl, { method: 'GET' })
    }
    if (resp.ok) {
      const created = (await resp.json()) as {
        id?: string
        url?: string
        title?: string
        webSocketDebuggerUrl?: string
      }
      if (created?.id && created.webSocketDebuggerUrl) {
        return {
          id: created.id,
          url: created.url ?? 'about:blank',
          title: created.title ?? '',
          webSocketDebuggerUrl: created.webSocketDebuggerUrl
        }
      }
    }

    // Fallback for minimal CDP endpoints that do not expose /json/new: pick an unclaimed page target.
    const listResp = await fetch(`${origin}/json/list`)
    if (!listResp.ok) {
      throw new Error(`CDP target discovery failed with HTTP ${listResp.status}`)
    }
    const targets = (await listResp.json()) as Array<{
      id?: string
      type?: string
      url?: string
      title?: string
      webSocketDebuggerUrl?: string
    }>
    const claimed = new Set(Array.from(this.sessions.values()).map((s) => s.targetId))
    const pageTarget =
      targets.find(
        (t) => t.type === 'page' && t.webSocketDebuggerUrl && (!t.id || !claimed.has(t.id))
      ) ??
      targets.find((t) => t.type === 'page' && t.webSocketDebuggerUrl) ??
      targets[0]
    if (!pageTarget?.webSocketDebuggerUrl) {
      throw new Error('No debuggable page target available on external Chromium CDP endpoint')
    }
    return {
      id: pageTarget.id ?? `target-${Date.now()}`,
      url: pageTarget.url ?? 'about:blank',
      title: pageTarget.title ?? '',
      webSocketDebuggerUrl: pageTarget.webSocketDebuggerUrl
    }
  }

  private settleNavWaiter(
    state: CdpSessionState,
    outcome: { errorText?: string; unreachableUrl?: string; timedOut?: boolean }
  ): void {
    const waiter = state.navWaiter
    if (!waiter) return
    state.navWaiter = null
    clearTimeout(waiter.timer)
    waiter.resolve(outcome)
  }

  private beginNavWaiter(
    state: CdpSessionState,
    timeoutMs: number,
    options?: { targetUrl?: string; resolveOnFrameNavigated?: boolean }
  ): Promise<{ errorText?: string; unreachableUrl?: string; timedOut?: boolean }> {
    this.settleNavWaiter(state, {})
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        if (state.navWaiter?.timer === timer) {
          state.navWaiter = null
        }
        resolve({ timedOut: true })
      }, timeoutMs)
      state.navWaiter = {
        resolve,
        timer,
        targetUrl: options?.targetUrl,
        sawTargetCommit: !options?.targetUrl,
        resolveOnFrameNavigated: options?.resolveOnFrameNavigated
      }
    })
  }

  private async ensureSession(sessionId: string): Promise<CdpSessionState> {
    const existing = this.sessions.get(sessionId)
    if (existing && existing.ws && existing.ws.readyState === WebSocket.OPEN) {
      return existing
    }
    const inflight = this.pendingSessions.get(sessionId)
    if (inflight) {
      return await inflight
    }

    const initPromise = (async () => {
      const origin = await this.ensureDebugHttpOrigin()
      const target = await this.createIsolatedPageTarget(origin)
      const now = Date.now()
      const state: CdpSessionState = {
        sessionId,
        targetId: target.id,
        wsUrl: target.webSocketDebuggerUrl,
        mainFrameId: null,
        url: target.url,
        title: target.title,
        loading: false,
        pageStatus: BrowserPageStatus.Idle,
        lastError: null,
        canGoBack: false,
        canGoForward: false,
        createdAt: now,
        updatedAt: now,
        nextCmdId: 1,
        ws: null,
        pending: new Map(),
        navWaiter: null,
        previewMode: 'stopped',
        previewRunId: `cdp-${sessionId}-${now}`,
        previewSequence: 0,
        previewTimer: null,
        previewInFlight: false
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
            method?: string
            params?: Record<string, unknown>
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
            return
          }
          if (typeof msg.method === 'string') {
            this.handleCdpEvent(state, msg.method, msg.params ?? {})
          }
        } catch {
          // ignore malformed CDP message
        }
      })

      ws.addEventListener('close', () => {
        this.stopPreviewLoop(state)
        this.settleNavWaiter(state, { errorText: 'CDP WebSocket closed' })
        for (const waiter of state.pending.values()) {
          waiter.reject(new Error('CDP WebSocket closed'))
        }
        state.pending.clear()
        state.ws = null
      })

      state.ws = ws
      this.sessions.set(sessionId, state)

      await this.sendCdpCommandOnState(state, 'Page.enable', {}, 5_000).catch(() => {})
      await this.sendCdpCommandOnState(state, 'Runtime.enable', {}, 5_000).catch(() => {})

      this.emitStatusChanged(sessionId, 'created', this.toStatus(sessionId))
      return state
    })()

    this.pendingSessions.set(sessionId, initPromise)
    try {
      return await initPromise
    } finally {
      if (this.pendingSessions.get(sessionId) === initPromise) {
        this.pendingSessions.delete(sessionId)
      }
    }
  }

  private handleCdpEvent(
    state: CdpSessionState,
    method: string,
    params: Record<string, unknown>
  ): void {
    if (method === 'Page.frameNavigated') {
      const frame = params.frame as
        | { id?: string; parentId?: string; url?: string; unreachableUrl?: string }
        | undefined
      if (!frame || frame.parentId) return
      if (frame.id) {
        state.mainFrameId = frame.id
      }
      state.updatedAt = Date.now()

      if (frame.unreachableUrl || isChromeErrorUrl(frame.url)) {
        const failedUrl = frame.unreachableUrl || state.url
        // Ignore stale error interstitial notifications left over from a previous failed URL
        // after a new navigation to a different targetUrl has already started (T06 recovery).
        if (
          state.navWaiter?.targetUrl &&
          frame.unreachableUrl &&
          frame.unreachableUrl !== state.navWaiter.targetUrl
        ) {
          return
        }
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        if (!state.lastError) {
          state.lastError = `Failed to load ${failedUrl}`
        }
        state.title = state.lastError
        this.settleNavWaiter(state, { unreachableUrl: failedUrl })
        this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
        return
      }

      if (frame.url) {
        state.url = frame.url
        state.lastError = null
        if (state.navWaiter) {
          state.navWaiter.sawTargetCommit = true
        }
      }
      if (state.navWaiter?.resolveOnFrameNavigated) {
        this.settleNavWaiter(state, {})
      }
      return
    }

    if (method === 'Page.navigatedWithinDocument') {
      const frameId = typeof params.frameId === 'string' ? params.frameId : null
      const url = typeof params.url === 'string' ? params.url : null
      if (url && (!state.mainFrameId || !frameId || frameId === state.mainFrameId)) {
        state.url = url
        state.lastError = null
        state.pageStatus = BrowserPageStatus.Ready
        state.updatedAt = Date.now()
        if (state.navWaiter?.resolveOnFrameNavigated) {
          this.settleNavWaiter(state, {})
        }
        void this.syncNavigationState(state.sessionId)
          .then(() => {
            this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
            if (state.previewMode !== 'stopped') {
              void this.captureAndEmitPreviewFrame(state)
            }
          })
          .catch(() => {})
      }
      return
    }

    if (method === 'Page.loadEventFired' || method === 'Page.frameStoppedLoading') {
      if (
        method === 'Page.frameStoppedLoading' &&
        state.mainFrameId &&
        typeof params.frameId === 'string' &&
        params.frameId !== state.mainFrameId
      ) {
        return
      }
      // Do not let a stale load-stop from a previous error page prematurely finish a newly started navigation.
      if (state.navWaiter && !state.navWaiter.sawTargetCommit) {
        return
      }
      state.loading = false
      state.updatedAt = Date.now()
      if (!state.lastError && state.pageStatus !== BrowserPageStatus.Error) {
        state.pageStatus = BrowserPageStatus.Ready
      }
      this.settleNavWaiter(state, {})
      if (this.sessions.get(state.sessionId) === state) {
        void this.syncNavigationState(state.sessionId)
          .then(() => {
            this.emitStatusChanged(state.sessionId, 'updated', this.toStatus(state.sessionId))
            if (state.previewMode !== 'stopped') {
              void this.captureAndEmitPreviewFrame(state)
            }
          })
          .catch(() => {})
      }
    }
  }

  private async sendCdpCommandOnState<T = Record<string, unknown>>(
    state: CdpSessionState,
    method: string,
    params: Record<string, unknown> = {},
    timeoutMs = 20_000
  ): Promise<T> {
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
      throw new Error('CDP WebSocket is not open')
    }
    const id = state.nextCmdId++
    return await new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        state.pending.delete(id)
        reject(new Error(`CDP command timed out: ${method}`))
      }, timeoutMs)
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

  private async sendCdpCommand<T = Record<string, unknown>>(
    sessionId: string,
    method: string,
    params: Record<string, unknown> = {}
  ): Promise<T> {
    const state = await this.ensureSession(sessionId)
    return await this.sendCdpCommandOnState<T>(state, method, params)
  }

  private async syncNavigationState(sessionId: string): Promise<void> {
    const state = this.sessions.get(sessionId)
    if (!state || !state.ws || state.ws.readyState !== WebSocket.OPEN) return

    const history = await this.sendCdpCommandOnState<CdpNavigationHistoryResult>(
      state,
      'Page.getNavigationHistory',
      {},
      5_000
    ).catch(() => null)

    if (history && Array.isArray(history.entries) && typeof history.currentIndex === 'number') {
      const idx = history.currentIndex
      const entries = history.entries
      // Exclude synthetic initial about:blank only when determining whether user can go back?
      // Chromium history entries include the initial about:blank at index 0 unless replaced;
      // filter leading about:blank when computing canGoBack so first real page does not offer back to blank.
      const firstRealIdx = entries.findIndex((e) => e.url && e.url !== 'about:blank')
      const minBackIdx = firstRealIdx >= 0 ? firstRealIdx : 0
      state.canGoBack = idx > minBackIdx
      state.canGoForward = idx >= 0 && idx < entries.length - 1

      const current = entries[idx]
      if (current) {
        if (isChromeErrorUrl(current.url)) {
          state.pageStatus = BrowserPageStatus.Error
          state.loading = false
          state.title = state.lastError || state.title || state.url
          state.updatedAt = Date.now()
          return
        }
        // Preserve explicit error status/title for failed navigations (T06) where Chrome
        // displays an interstitial with the requested URL and host-only title (e.g. 127.0.0.1).
        if (state.pageStatus === BrowserPageStatus.Error && state.lastError) {
          state.updatedAt = Date.now()
          return
        }
        if (current.url) {
          state.url = current.url
        }
        if (current.title) {
          state.title = current.title
        }
      }
    }

    if (state.pageStatus === BrowserPageStatus.Error && state.lastError) {
      state.updatedAt = Date.now()
      return
    }

    const evalRes = await this.sendCdpCommandOnState<{
      result?: { value?: string | { title?: string; href?: string } }
    }>(
      state,
      'Runtime.evaluate',
      {
        expression: '({ title: document.title || "", href: location.href || "" })',
        returnByValue: true
      },
      3_000
    ).catch(() => null)

    const live = evalRes?.result?.value
    if (typeof live === 'string' && live.length > 0) {
      state.title = live
    } else if (live && typeof live === 'object') {
      if (isChromeErrorUrl(live.href)) {
        state.pageStatus = BrowserPageStatus.Error
        state.loading = false
        state.title = state.lastError || state.title || state.url
      } else {
        if (live.href && live.href !== 'about:blank') {
          state.url = live.href
        }
        if (typeof live.title === 'string' && live.title.length > 0) {
          state.title = live.title
        }
      }
    }
    state.updatedAt = Date.now()
  }

  private toStatus(sessionId: string): YoBrowserStatus {
    const state = this.sessions.get(sessionId)
    const status = state
      ? state.pageStatus === BrowserPageStatus.Error
        ? BrowserPageStatus.Error
        : state.loading
          ? BrowserPageStatus.Loading
          : state.pageStatus === BrowserPageStatus.Idle
            ? BrowserPageStatus.Ready
            : state.pageStatus
      : BrowserPageStatus.Idle
    const page: BrowserPageInfo | null = state
      ? {
          id: state.targetId || sessionId,
          url: state.url,
          title: state.title || state.url,
          status,
          createdAt: state.createdAt,
          updatedAt: state.updatedAt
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
    const state = this.sessions.get(sessionId)
    if (state && state.ws && state.ws.readyState === WebSocket.OPEN) {
      await this.syncNavigationState(sessionId).catch(() => {})
    }
    return this.toStatus(sessionId)
  }

  async loadUrl(sessionId: string, url: string, timeoutMs?: number): Promise<YoBrowserStatus> {
    const state = await this.ensureSession(sessionId)
    const effectiveTimeout = Math.min(Math.max(1_000, timeoutMs ?? DEFAULT_NAV_TIMEOUT_MS), 30_000)
    state.loading = true
    state.pageStatus = BrowserPageStatus.Loading
    state.lastError = null
    state.url = url
    state.updatedAt = Date.now()
    this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))

    const navWait = this.beginNavWaiter(state, effectiveTimeout, { targetUrl: url })
    try {
      const navRes = await this.sendCdpCommandOnState<{
        frameId?: string
        loaderId?: string
        errorText?: string
      }>(state, 'Page.navigate', { url })

      if (navRes?.frameId) {
        state.mainFrameId = navRes.frameId
      }

      if (navRes?.errorText) {
        this.settleNavWaiter(state, { errorText: navRes.errorText })
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        state.lastError = navRes.errorText
        state.url = url
        state.title = navRes.errorText
        state.updatedAt = Date.now()
        await this.syncNavigationState(sessionId).catch(() => {})
        this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
        return this.toStatus(sessionId)
      }

      if (!navRes?.loaderId) {
        this.settleNavWaiter(state, {})
      }

      const outcome = await navWait
      if (outcome.unreachableUrl || outcome.errorText || state.lastError) {
        state.loading = false
        state.pageStatus = BrowserPageStatus.Error
        state.lastError = state.lastError || outcome.errorText || `Failed to load ${url}`
        state.url = url
        state.title = state.lastError
        state.updatedAt = Date.now()
        await this.syncNavigationState(sessionId).catch(() => {})
        this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
        return this.toStatus(sessionId)
      }

      state.loading = false
      if (!this.isSessionInErrorState(state)) {
        state.pageStatus = BrowserPageStatus.Ready
      }
      await this.syncNavigationState(sessionId).catch(() => {})
      this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
      if (state.previewMode !== 'stopped') {
        void this.captureAndEmitPreviewFrame(state)
      }
      return this.toStatus(sessionId)
    } catch (error) {
      this.settleNavWaiter(state, {
        errorText: error instanceof Error ? error.message : String(error)
      })
      state.loading = false
      state.pageStatus = BrowserPageStatus.Error
      state.lastError = error instanceof Error ? error.message : String(error)
      state.title = state.lastError
      state.updatedAt = Date.now()
      this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
      throw error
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

  private isSessionInErrorState(state: CdpSessionState): boolean {
    return state.pageStatus === BrowserPageStatus.Error || Boolean(state.lastError)
  }

  private isPreviewStopped(state: CdpSessionState): boolean {
    return state.previewMode === 'stopped'
  }

  private stopPreviewLoop(state: CdpSessionState): void {
    if (state.previewTimer) {
      clearInterval(state.previewTimer)
      state.previewTimer = null
    }
    state.previewMode = 'stopped'
  }

  private async captureAndEmitPreviewFrame(state: CdpSessionState): Promise<void> {
    if (
      !this.emitEvent ||
      state.previewMode === 'stopped' ||
      state.previewInFlight ||
      !state.ws ||
      state.ws.readyState !== WebSocket.OPEN
    ) {
      return
    }
    state.previewInFlight = true
    try {
      let shot = await this.sendCdpCommandOnState<{ data?: string }>(
        state,
        'Page.captureScreenshot',
        { format: 'jpeg', quality: 65 },
        5_000
      )
      let base64 = shot?.data ?? ''
      if (!base64) return

      if (Buffer.byteLength(base64, 'base64') > MAX_PREVIEW_FRAME_BYTES) {
        shot = await this.sendCdpCommandOnState<{ data?: string }>(
          state,
          'Page.captureScreenshot',
          { format: 'jpeg', quality: 35 },
          5_000
        )
        base64 = shot?.data ?? ''
        if (!base64 || Buffer.byteLength(base64, 'base64') > MAX_PREVIEW_FRAME_BYTES) {
          return
        }
      }

      // Guard against pause/stop or session teardown while screenshot was in flight (T04)
      if (this.isPreviewStopped(state) || this.sessions.get(state.sessionId) !== state) {
        return
      }

      let width = 1280
      let height = 720
      const metrics = await this.sendCdpCommandOnState<{
        layoutViewport?: { clientWidth?: number; clientHeight?: number }
      }>(state, 'Page.getLayoutMetrics', {}, 2_000).catch(() => null)
      if (metrics?.layoutViewport?.clientWidth && metrics?.layoutViewport?.clientHeight) {
        width = Math.max(1, Math.min(1920, Math.round(metrics.layoutViewport.clientWidth)))
        height = Math.max(1, Math.min(1200, Math.round(metrics.layoutViewport.clientHeight)))
      }

      state.previewSequence += 1
      this.emitEvent('browser.preview.frame', {
        sessionId: state.sessionId,
        runId: state.previewRunId,
        sequence: state.previewSequence,
        width,
        height,
        mimeType: 'image/jpeg',
        data: base64,
        timestamp: Date.now()
      })
    } catch {
      // ignore transient screenshot capture errors during page transitions
    } finally {
      state.previewInFlight = false
    }
  }

  async setPreviewMode(
    sessionId: string,
    mode: BrowserPreviewMode,
    _hostWindowId?: number,
    runId?: string
  ): Promise<BrowserPreviewModeResult> {
    const state = this.sessions.get(sessionId)
    if (mode === 'stopped') {
      if (state) {
        this.stopPreviewLoop(state)
      }
      return {
        updated: true,
        surface: 'none'
      }
    }

    if (!state || !state.ws || state.ws.readyState !== WebSocket.OPEN) {
      return {
        updated: false,
        surface: 'none'
      }
    }

    if (runId && runId !== state.previewRunId) {
      state.previewRunId = runId
      state.previewSequence = 0
    } else if (!state.previewRunId) {
      state.previewRunId = `cdp-${sessionId}-${Date.now()}`
      state.previewSequence = 0
    }

    state.previewMode = mode
    if (!state.previewTimer) {
      state.previewTimer = setInterval(() => {
        void this.captureAndEmitPreviewFrame(state)
      }, this.previewCaptureIntervalMs)
    }
    void this.captureAndEmitPreviewFrame(state)

    return {
      updated: true,
      surface: 'renderer-canvas'
    }
  }

  async releaseInactivePreview(): Promise<void> {}

  dismissPreview(sessionId?: string): boolean {
    if (sessionId) {
      const state = this.sessions.get(sessionId)
      if (state) {
        this.stopPreviewLoop(state)
      }
    }
    return true
  }

  async destroySessionBrowser(sessionId: string): Promise<void> {
    const state = this.sessions.get(sessionId)
    if (!state) return

    this.stopPreviewLoop(state)
    this.settleNavWaiter(state, { errorText: 'Session browser destroyed' })
    this.sessions.delete(sessionId)

    try {
      state.ws?.close()
    } catch {
      // ignore
    }

    const origin = this.fixedEndpointUrl || this.debugHttpOrigin
    if (origin && state.targetId) {
      await fetch(`${origin}/json/close/${encodeURIComponent(state.targetId)}`).catch(() => {})
    }
    this.emitStatusChanged(sessionId, 'closed', null)
  }

  private async navigateHistoryByOffset(sessionId: string, delta: -1 | 1): Promise<void> {
    const state = await this.ensureSession(sessionId)
    const history = await this.sendCdpCommandOnState<CdpNavigationHistoryResult>(
      state,
      'Page.getNavigationHistory',
      {}
    )
    const entries = history.entries ?? []
    const currentIndex = history.currentIndex ?? -1
    const firstRealIdx = entries.findIndex((e) => e.url && e.url !== 'about:blank')
    const minBackIdx = firstRealIdx >= 0 ? firstRealIdx : 0
    const targetIndex = currentIndex + delta

    if (targetIndex < minBackIdx || targetIndex >= entries.length) {
      await this.syncNavigationState(sessionId).catch(() => {})
      this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
      return
    }

    const targetEntry = entries[targetIndex]
    state.loading = true
    state.lastError = null
    state.pageStatus = BrowserPageStatus.Loading
    const navWait = this.beginNavWaiter(state, 5_000, { resolveOnFrameNavigated: true })
    await this.sendCdpCommandOnState(state, 'Page.navigateToHistoryEntry', {
      entryId: targetEntry.id
    })
    await navWait
    state.loading = false
    if (!this.isSessionInErrorState(state)) {
      state.pageStatus = BrowserPageStatus.Ready
    }
    await this.syncNavigationState(sessionId).catch(() => {})
    this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
    if (state.previewMode !== 'stopped') {
      void this.captureAndEmitPreviewFrame(state)
    }
  }

  async goBack(sessionId: string): Promise<void> {
    await this.navigateHistoryByOffset(sessionId, -1)
  }

  async goForward(sessionId: string): Promise<void> {
    await this.navigateHistoryByOffset(sessionId, 1)
  }

  async reload(sessionId: string): Promise<void> {
    const state = await this.ensureSession(sessionId)
    state.loading = true
    state.lastError = null
    state.pageStatus = BrowserPageStatus.Loading
    const navWait = this.beginNavWaiter(state, DEFAULT_NAV_TIMEOUT_MS)
    await this.sendCdpCommandOnState(state, 'Page.reload', {})
    await navWait
    state.loading = false
    if (!this.isSessionInErrorState(state)) {
      state.pageStatus = BrowserPageStatus.Ready
    }
    await this.syncNavigationState(sessionId).catch(() => {})
    this.emitStatusChanged(sessionId, 'updated', this.toStatus(sessionId))
    if (state.previewMode !== 'stopped') {
      void this.captureAndEmitPreviewFrame(state)
    }
  }

  async getNavigationState(
    sessionId: string
  ): Promise<{ canGoBack: boolean; canGoForward: boolean }> {
    const state = this.sessions.get(sessionId)
    if (state && state.ws && state.ws.readyState === WebSocket.OPEN) {
      await this.syncNavigationState(sessionId).catch(() => {})
    }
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
    return (await this.getBrowserStatus(sessionId)).page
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
    this.launchingOriginPromise = null
  }
}

export function createExternalCdpBrowserAdapter(
  options: ExternalCdpBrowserAdapterOptions
): ExternalCdpBrowserAdapter {
  return new ExternalCdpBrowserAdapter(options)
}
