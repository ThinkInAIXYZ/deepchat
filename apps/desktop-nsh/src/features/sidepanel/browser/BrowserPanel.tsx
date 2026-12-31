import { cleanup, effect, Image, signal, Storage, Text, View, WebView } from 'nsh'
import type { BrowserPageStatus, YoBrowserStatus } from '@shared/types/browser'
import { coreStatus, createBrowserClient, offlinePreviewMode } from '../../../api'
import { acpDraftSessionId, ensureAcpComposerState } from '../../../stores/modelCatalogStore'
import {
  defaultChatWorkspacePath,
  selectedAgent,
  selectedAgentId,
  selectedProjectPath
} from '../../../stores/projectStore'
import {
  activeSessionId,
  ensureNewThreadDraftSession,
  getMatchingNewThreadDraftSessionId
} from '../../../stores/sessionStore'
import { Badge, Button, EmptyState, InlineError, Input, pushToast, Tabs, tr } from '../../../ui'
import { uint8ArrayToBase64 } from '../utils'

const DEFAULT_BROWSER_URL = 'https://nsh.dev'
const PREVIEW_VIEWPORT_PADDING = 24
const PREVIEW_HEADER_HEIGHT = 28
const FALLBACK_PREVIEW_AVAIL_WIDTH = 260
const FALLBACK_PREVIEW_AVAIL_HEIGHT = 180
const OFFLINE_SEED_FRAME_PNG =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'

interface FrameMeta {
  width: number
  height: number
  sequence: number
  runId: string
  timestamp: number
}

interface MeasuredBox {
  width: number
  height: number
}

function updateMeasuredBox(
  target: { (): MeasuredBox | null; set: (next: MeasuredBox | null) => void },
  size: { width: number; height: number }
): void {
  const width = Math.floor(size.width)
  const height = Math.floor(size.height)
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return
  const prev = target()
  if (prev && prev.width === width && prev.height === height) return
  target.set({ width, height })
}

function formatBrowserError(err: unknown): string {
  const raw = (err instanceof Error ? err.message : String(err)).trim()
  if (!raw) return tr('common.error.operationFailed')
  if (raw.startsWith('[')) {
    try {
      const parsed = JSON.parse(raw) as unknown
      if (Array.isArray(parsed) && parsed.length > 0) {
        const summaries = parsed
          .map((issue) => {
            if (!issue || typeof issue !== 'object') return null
            const rec = issue as { path?: unknown; message?: unknown }
            const msg = typeof rec.message === 'string' ? rec.message.trim() : ''
            const pathStr = Array.isArray(rec.path) ? rec.path.join('.') : ''
            if (pathStr && msg) return `${pathStr}: ${msg}`
            return msg || null
          })
          .filter((item): item is string => Boolean(item))
        if (summaries.length > 0) {
          return summaries.join('; ')
        }
      }
    } catch {
      // fall through to raw message
    }
  }
  return raw
}

function captureModeLabel(mode: 'capturing' | 'rendering' | 'stopped'): string {
  switch (mode) {
    case 'capturing':
      return tr('common.browser.captureModeCapturing')
    case 'rendering':
      return tr('common.browser.captureModeRendering')
    case 'stopped':
      return tr('common.browser.captureModeStopped')
  }
}

function decodePreviewFrameToDataUri(mimeType: string, data: unknown): string | null {
  if (!data) return null
  if (typeof data === 'string') {
    const trimmed = data.trim()
    if (!trimmed) return null
    return trimmed.startsWith('data:') ? trimmed : `data:${mimeType};base64,${trimmed}`
  }
  if (data instanceof Uint8Array) {
    if (data.byteLength === 0) return null
    return `data:${mimeType};base64,${uint8ArrayToBase64(data)}`
  }
  if (data instanceof ArrayBuffer) {
    if (data.byteLength === 0) return null
    return `data:${mimeType};base64,${uint8ArrayToBase64(new Uint8Array(data))}`
  }
  if (Array.isArray(data)) {
    if (data.length === 0) return null
    return `data:${mimeType};base64,${uint8ArrayToBase64(Uint8Array.from(data))}`
  }
  if (
    typeof data === 'object' &&
    'data' in data &&
    Array.isArray((data as { data: unknown }).data)
  ) {
    const raw = (data as { data: number[] }).data
    if (raw.length === 0) return null
    return `data:${mimeType};base64,${uint8ArrayToBase64(Uint8Array.from(raw))}`
  }
  return null
}

function isValidDomainHostname(hostname: string): boolean {
  if (!hostname || hostname.startsWith('.') || hostname.endsWith('.')) return false
  if (!hostname.includes('.')) return false
  const labels = hostname.split('.')
  return labels.every((label) => label.length > 0 && !label.startsWith('-') && !label.endsWith('-'))
}

function normalizeUrlInput(raw: string): string | null {
  const target = raw.trim()
  if (!target || /\s/.test(target)) return null

  if (/^https?:\/\//i.test(target)) {
    try {
      const parsed = new URL(target)
      if ((parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || !parsed.hostname) {
        return null
      }
      return parsed.toString()
    } catch {
      return null
    }
  }

  if (/^(?:localhost|127\.0\.0\.1|\[::1\])(?::\d{1,5})?(?:[/?#].*)?$/i.test(target)) {
    try {
      const parsed = new URL(`http://${target}`)
      if (parsed.protocol !== 'http:' || !parsed.hostname) return null
      return parsed.toString()
    } catch {
      return null
    }
  }

  if (target.startsWith('/')) return null

  const isHostWithPort = /^[^/:?#]+\.[^/:?#]+:\d{1,5}(?:[/?#].*)?$/.test(target)
  if (!isHostWithPort && /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(target)) {
    return null
  }

  try {
    const parsed = new URL(`https://${target}`)
    if (parsed.protocol !== 'https:' || !isValidDomainHostname(parsed.hostname)) {
      return null
    }
    return parsed.toString()
  } catch {
    return null
  }
}

export function BrowserPanel() {
  const mode = signal<'cdp' | 'webview'>('cdp')
  const cdpUrlDraft = signal(DEFAULT_BROWSER_URL)
  const cdpActiveUrl = signal(DEFAULT_BROWSER_URL)
  const cdpUrlDirty = signal(false)
  const webviewUrlDraft = signal(DEFAULT_BROWSER_URL)
  const webviewActiveUrl = signal(DEFAULT_BROWSER_URL)
  const webviewDisplayedUrl = signal(DEFAULT_BROWSER_URL)
  const webviewUrlDirty = signal(false)
  const pageTitle = signal<string | null>(null)
  const canGoBack = signal(false)
  const canGoForward = signal(false)
  const cdpInitialized = signal(false)
  const cdpFrameDataUri = signal<string | null>(null)
  const cdpFrameMeta = signal<FrameMeta | null>(null)
  const cdpPaused = signal(false)
  const cdpPausePending = signal(false)
  const cdpError = signal<string | null>(null)
  const cdpPageStatus = signal<BrowserPageStatus | null>(null)
  const cdpLoadingStatus = signal(false)
  const loading = signal(false)
  const toolbarWidth = signal(0)
  const stageSize = signal<MeasuredBox | null>(null)
  const previewViewportSize = signal<MeasuredBox | null>(null)

  let disposed = false
  let sessionEpoch = 0
  let pauseEpoch = 0
  let lastSessionId: string | null = null
  let lastCoreState: string | null = null
  let lastRunId: string | null = null
  let lastFrameSequence = -1
  let capturingSessionId: string | null = null
  let captureRequestInFlight = false
  let navigatingSessionId: string | null = null

  const currentBrowserSessionId = (): string | null => {
    const activeSid = activeSessionId()
    if (activeSid) return activeSid
    const agent = selectedAgent()
    if (agent.type === 'acp') {
      return acpDraftSessionId()
    }
    return getMatchingNewThreadDraftSessionId(agent.id)
  }

  const currentUrlDraft = () => (mode() === 'cdp' ? cdpUrlDraft() : webviewUrlDraft())

  const handleUrlDraftChange = (value: string) => {
    if (mode() === 'cdp') {
      cdpUrlDraft.set(value)
      cdpUrlDirty.set(value.trim() !== cdpActiveUrl().trim())
    } else {
      webviewUrlDraft.set(value)
      webviewUrlDirty.set(value.trim() !== webviewDisplayedUrl().trim())
    }
  }

  const activeError = () =>
    cdpError() ??
    (cdpPageStatus() === 'error'
      ? tr('common.browser.navigationFailedDescription', { url: cdpActiveUrl() })
      : null)

  const clearCdpFrame = () => {
    lastRunId = null
    lastFrameSequence = -1
    cdpFrameDataUri.set(null)
    cdpFrameMeta.set(null)
    previewViewportSize.set(null)
  }

  const resetCdpSessionState = () => {
    capturingSessionId = null
    captureRequestInFlight = false
    clearCdpFrame()
    cdpError.set(null)
    cdpPageStatus.set(null)
    cdpLoadingStatus.set(false)
    cdpPaused.set(false)
    cdpPausePending.set(false)
    cdpInitialized.set(false)
    canGoBack.set(false)
    canGoForward.set(false)
    pageTitle.set(null)
    cdpActiveUrl.set(DEFAULT_BROWSER_URL)
    cdpUrlDraft.set(DEFAULT_BROWSER_URL)
    cdpUrlDirty.set(false)
  }

  const applyStatus = (status: YoBrowserStatus | null, options?: { forceSyncDraft?: boolean }) => {
    if (!status) {
      cdpInitialized.set(false)
      canGoBack.set(false)
      canGoForward.set(false)
      pageTitle.set(null)
      cdpPageStatus.set(null)
      cdpLoadingStatus.set(false)
      return
    }
    cdpInitialized.set(Boolean(status.initialized))
    canGoBack.set(Boolean(status.canGoBack))
    canGoForward.set(Boolean(status.canGoForward))
    cdpPageStatus.set(status.page?.status ?? null)
    cdpLoadingStatus.set(Boolean(status.loading))
    const nextUrl = status.page?.url && status.page.url !== 'about:blank' ? status.page.url : null
    if (nextUrl) {
      cdpActiveUrl.set(nextUrl)
      if (options?.forceSyncDraft || !cdpUrlDirty()) {
        cdpUrlDraft.set(nextUrl)
        cdpUrlDirty.set(false)
      }
    }
    const rawTitle = typeof status.page?.title === 'string' ? status.page.title.trim() : ''
    const resolvedTitle = rawTitle && rawTitle !== nextUrl ? rawTitle : null
    pageTitle.set(resolvedTitle)
  }

  const requestPreviewMode = async (
    sid: string,
    targetMode: 'capturing' | 'rendering' | 'stopped',
    runId?: string
  ): Promise<{ ok: boolean; error?: string }> => {
    if (coreStatus().state !== 'ready') {
      return {
        ok: false,
        error: tr('common.browser.coreUnavailableCapture')
      }
    }
    try {
      const result = await createBrowserClient().setPreviewMode(sid, targetMode, runId)
      if (!result || result.updated === false) {
        return {
          ok: false,
          error: tr('common.browser.captureModeUnconfirmed', {
            mode: captureModeLabel(targetMode)
          })
        }
      }
      return { ok: true }
    } catch (err) {
      return {
        ok: false,
        error: formatBrowserError(err)
      }
    }
  }

  const ensureCapturing = async (
    sid: string,
    epoch: number,
    options?: { suppressTransientError?: boolean; force?: boolean }
  ) => {
    if (
      disposed ||
      coreStatus().state !== 'ready' ||
      mode() !== 'cdp' ||
      cdpPaused() ||
      cdpPausePending() ||
      epoch !== sessionEpoch ||
      sid !== currentBrowserSessionId()
    ) {
      return
    }
    if (!options?.force && (capturingSessionId === sid || captureRequestInFlight)) {
      return
    }
    captureRequestInFlight = true
    try {
      const res = await requestPreviewMode(sid, 'capturing', lastRunId ?? undefined)
      if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) {
        if (res.ok && coreStatus().state === 'ready' && sid !== currentBrowserSessionId()) {
          void createBrowserClient()
            .setPreviewMode(sid, 'stopped', undefined)
            .catch(() => {})
        }
        return
      }
      if (res.ok) {
        if (cdpPaused() || mode() !== 'cdp') {
          capturingSessionId = null
          void createBrowserClient()
            .setPreviewMode(sid, 'stopped', lastRunId ?? undefined)
            .catch(() => {})
          return
        }
        capturingSessionId = sid
        cdpError.set(null)
      } else if (res.error && !options?.suppressTransientError) {
        cdpError.set(res.error)
      }
    } finally {
      captureRequestInFlight = false
    }
  }

  const hydrateSessionStatus = async (sid: string, epoch: number) => {
    if (coreStatus().state !== 'ready') return
    try {
      const client = createBrowserClient()
      const status = await client.getStatus(sid)
      if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
      applyStatus(status)
      if (
        status.initialized &&
        status.page?.status !== 'error' &&
        mode() === 'cdp' &&
        !cdpPaused()
      ) {
        await ensureCapturing(sid, epoch, { suppressTransientError: Boolean(status.loading) })
      } else if (!status.initialized) {
        capturingSessionId = null
      }
    } catch (err) {
      if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
      cdpError.set(formatBrowserError(err))
    }
  }

  // Subscribe to Core browser preview frame + status + activity events (D07)
  let unsubPreviewFrame = () => {}
  let unsubStatusChanged = () => {}
  let unsubActivityChanged = () => {}

  try {
    const client = createBrowserClient()
    unsubPreviewFrame = client.onPreviewFrame((payload) => {
      if (disposed || mode() !== 'cdp') return
      const expectedSid = currentBrowserSessionId()
      if (!expectedSid || payload.sessionId !== expectedSid) return
      if (cdpPaused()) return

      if (lastRunId === payload.runId && payload.sequence <= lastFrameSequence) {
        return
      }
      const dataUri = decodePreviewFrameToDataUri(payload.mimeType || 'image/jpeg', payload.data)
      if (!dataUri) return

      lastRunId = payload.runId
      lastFrameSequence = payload.sequence
      capturingSessionId = payload.sessionId
      cdpFrameDataUri.set(dataUri)
      cdpFrameMeta.set({
        width: payload.width,
        height: payload.height,
        sequence: payload.sequence,
        runId: payload.runId,
        timestamp: payload.timestamp
      })
      cdpInitialized.set(true)
      cdpError.set(null)
    })

    unsubStatusChanged = client.onStatusChanged((ev) => {
      if (disposed) return
      const expectedSid = currentBrowserSessionId()
      if (!expectedSid || ev.sessionId !== expectedSid) return
      applyStatus(ev.status)
      if (ev.reason === 'closed' || !ev.status?.initialized) {
        capturingSessionId = null
        clearCdpFrame()
        return
      }
      if (
        ev.status.initialized &&
        ev.status.page?.status !== 'error' &&
        mode() === 'cdp' &&
        !cdpPaused() &&
        !cdpPausePending() &&
        capturingSessionId !== ev.sessionId
      ) {
        void ensureCapturing(ev.sessionId, sessionEpoch, {
          suppressTransientError: Boolean(ev.status.loading)
        })
      }
    })

    unsubActivityChanged = client.onActivityChanged((ev) => {
      if (disposed) return
      const expectedSid = currentBrowserSessionId()
      if (!expectedSid || ev.sessionId !== expectedSid) return
      if (ev.phase === 'failed') {
        cdpError.set(
          ev.action === 'navigate'
            ? tr('common.browser.navigationFailed')
            : tr('common.browser.actionFailed', { action: ev.action })
        )
      }
    })
  } catch {
    // standalone offline test mode
  }

  // Standalone offline UI test hook (strictly gated on TestApp `offlinePreviewMode`).
  if (offlinePreviewMode()) {
    void Storage.getItem('deepchat.nsh.test.seedBrowserFrame')
      .then(async (flag) => {
        if (disposed || flag !== '1' || cdpFrameDataUri()) return
        if (!currentBrowserSessionId()) {
          const draftSid = await ensureNewThreadDraftSession(
            selectedAgentId() || 'deepchat',
            selectedProjectPath() ?? null
          )
          if (disposed) return
          if (draftSid && lastSessionId === null) {
            lastSessionId = draftSid
          }
        }
        const seedUrl = 'http://127.0.0.1:4123/page.html'
        cdpActiveUrl.set(seedUrl)
        cdpUrlDraft.set(seedUrl)
        cdpUrlDirty.set(false)
        pageTitle.set('QA Test Page A')
        cdpInitialized.set(true)
        cdpFrameDataUri.set(OFFLINE_SEED_FRAME_PNG)
        cdpFrameMeta.set({
          width: 1280,
          height: 800,
          sequence: 1,
          runId: 'offline-seed-run',
          timestamp: Date.now()
        })
      })
      .catch(() => {})
  }

  // Clear stale frames & stop prior session capture on active session switch (D07 / U03)
  effect(() => {
    const sid = currentBrowserSessionId()
    const coreState = coreStatus().state
    const prevSid = lastSessionId
    const prevCoreState = lastCoreState
    const sidChanged = prevSid !== sid
    const coreBecameReady = prevCoreState !== 'ready' && coreState === 'ready'
    const leavingPreviousSession = prevSid !== null && prevSid !== sid

    lastSessionId = sid
    lastCoreState = coreState

    if (!sidChanged && !coreBecameReady) {
      return
    }

    const epoch = leavingPreviousSession ? ++sessionEpoch : sessionEpoch

    queueMicrotask(() => {
      if (disposed || epoch !== sessionEpoch) return
      if (leavingPreviousSession) {
        if (prevSid && coreState === 'ready') {
          void createBrowserClient()
            .setPreviewMode(prevSid, 'stopped', lastRunId ?? undefined)
            .catch(() => {})
        }
        resetCdpSessionState()
      }
      if (sid && coreState === 'ready' && navigatingSessionId !== sid) {
        void hydrateSessionStatus(sid, epoch)
      }
    })
  })

  cleanup(() => {
    disposed = true
    sessionEpoch += 1
    pauseEpoch += 1
    capturingSessionId = null
    if (coreStatus().state === 'ready' && lastSessionId) {
      void createBrowserClient()
        .setPreviewMode(lastSessionId, 'stopped', lastRunId ?? undefined)
        .catch(() => {})
    }
    unsubPreviewFrame()
    unsubStatusChanged()
    unsubActivityChanged()
  })

  const handleModeChange = (nextMode: 'cdp' | 'webview') => {
    if (nextMode === mode()) return
    if (mode() === 'webview') {
      const liveWebviewUrl = webviewDisplayedUrl()
      if (liveWebviewUrl && liveWebviewUrl !== webviewActiveUrl()) {
        webviewActiveUrl.set(liveWebviewUrl)
      }
    }
    if (nextMode === 'webview') {
      stageSize.set(null)
      previewViewportSize.set(null)
    }
    mode.set(nextMode)
    if (coreStatus().state !== 'ready') return
    const sid = currentBrowserSessionId()
    if (!sid) return
    if (nextMode === 'webview') {
      capturingSessionId = null
      void createBrowserClient()
        .setPreviewMode(sid, 'stopped', lastRunId ?? undefined)
        .catch(() => {})
    } else {
      void hydrateSessionStatus(sid, sessionEpoch)
    }
  }

  const resolveOrCreateBrowserSessionId = async (): Promise<string | null> => {
    const existing = currentBrowserSessionId()
    if (existing) return existing
    const agent = selectedAgent()
    if (agent.type === 'acp') {
      await ensureAcpComposerState({
        agentId: agent.id,
        projectDir: selectedProjectPath() || defaultChatWorkspacePath() || null,
        sessionId: null
      })
      return acpDraftSessionId()
    }
    return await ensureNewThreadDraftSession(
      selectedAgentId() || 'deepchat',
      selectedProjectPath() ?? null
    )
  }

  const navigate = async () => {
    const target = normalizeUrlInput(currentUrlDraft())
    if (!target) {
      pushToast({ title: tr('common.browser.invalidUrl'), tone: 'warning' })
      return
    }

    if (mode() === 'webview') {
      webviewActiveUrl.set(target)
      webviewDisplayedUrl.set(target)
      webviewUrlDraft.set(target)
      webviewUrlDirty.set(false)
      return
    }

    cdpActiveUrl.set(target)
    cdpUrlDraft.set(target)
    cdpUrlDirty.set(false)
    cdpError.set(null)
    cdpPageStatus.set(null)

    if (coreStatus().state !== 'ready') {
      if (!offlinePreviewMode()) {
        const msg = tr('common.browser.coreUnavailableCdp')
        cdpError.set(msg)
        pushToast({
          title: tr('common.browser.cdpUnavailable'),
          description: msg,
          tone: 'error'
        })
      }
      return
    }

    loading.set(true)
    let sid: string | null = null
    try {
      sid = await resolveOrCreateBrowserSessionId()
      if (disposed) return
      if (!sid) {
        const msg = tr('common.error.operationFailed')
        cdpError.set(msg)
        pushToast({
          title: tr('common.browser.navigationFailed'),
          description: msg,
          tone: 'error'
        })
        return
      }
      if (lastSessionId === null) {
        lastSessionId = sid
      }
      const epoch = sessionEpoch
      navigatingSessionId = sid
      const client = createBrowserClient()
      const status = await client.loadUrl(sid, target)
      if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
      applyStatus(status, { forceSyncDraft: true })
      if (status.page?.status === 'error') {
        return
      }
      if (cdpPaused()) {
        capturingSessionId = null
        const modeRes = await requestPreviewMode(sid, 'stopped', lastRunId ?? undefined)
        if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
        if (!modeRes.ok && modeRes.error) {
          cdpError.set(modeRes.error)
        }
      } else {
        await ensureCapturing(sid, epoch, { force: true })
      }
    } catch (err) {
      if (disposed || (sid && sid !== currentBrowserSessionId())) return
      const msg = formatBrowserError(err)
      cdpError.set(msg)
      pushToast({
        title: tr('common.browser.navigationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      if (sid && navigatingSessionId === sid) {
        navigatingSessionId = null
      }
      if (!disposed) {
        loading.set(false)
      }
    }
  }

  const togglePause = async () => {
    if (cdpPausePending()) return
    const nextPaused = !cdpPaused()
    const targetMode = nextPaused ? 'stopped' : 'capturing'
    const sid = currentBrowserSessionId()

    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        cdpPaused.set(nextPaused)
        return
      }
      const msg = tr('common.browser.coreUnavailablePause')
      cdpError.set(msg)
      pushToast({
        title: nextPaused ? tr('common.browser.pauseFailed') : tr('common.browser.resumeFailed'),
        description: msg,
        tone: 'error'
      })
      return
    }

    if (!sid) {
      cdpPaused.set(nextPaused)
      return
    }

    const reqEpoch = ++pauseEpoch
    cdpPausePending.set(true)
    cdpError.set(null)
    try {
      const res = await requestPreviewMode(sid, targetMode, lastRunId ?? undefined)
      if (disposed || reqEpoch !== pauseEpoch || sid !== currentBrowserSessionId()) return
      if (!res.ok) {
        const msg =
          res.error ??
          tr('common.browser.captureModeUnconfirmed', {
            mode: captureModeLabel(targetMode)
          })
        cdpError.set(msg)
        pushToast({
          title: nextPaused ? tr('common.browser.pauseFailed') : tr('common.browser.resumeFailed'),
          description: msg,
          tone: 'error'
        })
        return
      }
      capturingSessionId = nextPaused ? null : sid
      cdpPaused.set(nextPaused)
    } finally {
      if (!disposed && reqEpoch === pauseEpoch) {
        cdpPausePending.set(false)
      }
    }
  }

  const runNavAction = async (action: 'back' | 'forward' | 'reload') => {
    if (coreStatus().state !== 'ready' || loading()) return
    const sid = currentBrowserSessionId()
    if (!sid) return
    const epoch = sessionEpoch
    loading.set(true)
    cdpError.set(null)
    cdpPageStatus.set(null)
    try {
      const client = createBrowserClient()
      const status =
        action === 'back'
          ? await client.goBack(sid)
          : action === 'forward'
            ? await client.goForward(sid)
            : await client.reload(sid)
      if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
      applyStatus(status, { forceSyncDraft: true })
    } catch (err) {
      if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
      cdpError.set(formatBrowserError(err))
    } finally {
      if (!disposed && epoch === sessionEpoch) {
        loading.set(false)
      }
    }
  }

  const previewDimensions = () => {
    const vp = previewViewportSize()
    const stage = stageSize()
    let availW = FALLBACK_PREVIEW_AVAIL_WIDTH
    let availH = FALLBACK_PREVIEW_AVAIL_HEIGHT

    if (vp && stage) {
      availW = Math.max(1, Math.min(vp.width, stage.width) - PREVIEW_VIEWPORT_PADDING)
      availH = Math.max(
        1,
        Math.min(vp.height, Math.max(1, stage.height - PREVIEW_HEADER_HEIGHT)) -
          PREVIEW_VIEWPORT_PADDING
      )
    } else if (vp) {
      availW = Math.max(1, vp.width - PREVIEW_VIEWPORT_PADDING)
      availH = Math.max(1, vp.height - PREVIEW_VIEWPORT_PADDING)
    } else if (stage) {
      availW = Math.max(1, stage.width - PREVIEW_VIEWPORT_PADDING)
      availH = Math.max(1, stage.height - PREVIEW_HEADER_HEIGHT - PREVIEW_VIEWPORT_PADDING)
    }

    const meta = cdpFrameMeta()
    const srcW = meta && meta.width > 0 ? meta.width : 1280
    const srcH = meta && meta.height > 0 ? meta.height : 800
    const scale = Math.min(availW / srcW, availH / srcH, 1)
    return {
      width: Math.max(1, Math.min(availW, Math.floor(srcW * scale))),
      height: Math.max(1, Math.min(availH, Math.floor(srcH * scale))),
      maxWidth: '100%' as const,
      maxHeight: '100%' as const,
      objectFit: 'contain' as const
    }
  }

  const statusBadge = () => {
    if (Boolean(activeError()) || cdpPageStatus() === 'error') {
      return { label: tr('common.browser.statusError'), variant: 'destructive' as const }
    }
    if (cdpPaused()) {
      return { label: tr('common.browser.statusPaused'), variant: 'warning' as const }
    }
    if (loading() || cdpLoadingStatus() || cdpPageStatus() === 'loading') {
      return { label: tr('common.browser.statusLoading'), variant: 'outline' as const }
    }
    return { label: tr('common.browser.statusLive'), variant: 'info' as const }
  }

  const isNarrowToolbar = () => toolbarWidth() === 0 || toolbarWidth() < 460
  const showZeroChromiumBadge = () => toolbarWidth() === 0 || toolbarWidth() >= 360

  const renderCdpNavButtons = (compact = false) => (
    <View class="flex-row items-center gap-1 shrink-0" style={{ flexShrink: 0 }}>
      <Button
        variant="ghost"
        size="icon"
        class={compact ? 'h-7 w-7' : undefined}
        icon="arrow-left"
        accessibilityLabel={tr('common.browser.back')}
        disabled={!canGoBack() || loading()}
        onPress={() => void runNavAction('back')}
      />
      <Button
        variant="ghost"
        size="icon"
        class={compact ? 'h-7 w-7' : undefined}
        icon="arrow-right"
        accessibilityLabel={tr('common.browser.forward')}
        disabled={!canGoForward() || loading()}
        onPress={() => void runNavAction('forward')}
      />
      <Button
        variant="ghost"
        size="icon"
        class={compact ? 'h-7 w-7' : undefined}
        icon="refresh-cw"
        accessibilityLabel={tr('common.browser.reload')}
        disabled={!cdpInitialized() || loading()}
        onPress={() => void runNavAction('reload')}
      />
    </View>
  )

  const renderPauseButton = () => (
    <Button
      testID="browser-pause-btn"
      variant={cdpPaused() ? 'secondary' : 'outline'}
      size="sm"
      class="shrink-0"
      icon={cdpPaused() ? 'play' : 'pause'}
      label={cdpPaused() ? tr('common.browser.resume') : tr('common.browser.pause')}
      loading={cdpPausePending()}
      onPress={() => void togglePause()}
    />
  )

  return (
    <View testID="external-browser-panel" class="flex-1 min-w-0 overflow-hidden bg-background">
      <View
        class="p-2 border-b border-border bg-card gap-2"
        onLayout={(ev) => {
          const w = Math.floor(ev.bounds.size.width)
          if (Number.isFinite(w) && w > 0 && w !== toolbarWidth()) {
            toolbarWidth.set(w)
          }
        }}
      >
        <View class="flex-row flex-wrap items-center justify-between gap-1.5">
          <Tabs
            compact={isNarrowToolbar()}
            hideIcons={toolbarWidth() > 0 && toolbarWidth() < 320}
            value={mode()}
            onChange={(id) => handleModeChange(id as 'cdp' | 'webview')}
            items={[
              { id: 'cdp', label: tr('common.browser.modeExternalCdp'), icon: 'globe' },
              { id: 'webview', label: tr('common.browser.modeQuickWebView'), icon: 'eye' }
            ]}
          />
          <If when={showZeroChromiumBadge()}>
            <Badge label={tr('common.browser.zeroBundledChromium')} variant="outline" />
          </If>
        </View>

        <If when={isNarrowToolbar()}>
          <View class="gap-1.5">
            <View class="flex-row items-center gap-1.5">
              <View class="flex-1 min-w-0">
                <Input
                  testID="browser-url-input"
                  value={currentUrlDraft()}
                  placeholder={tr('common.browser.addressPlaceholder')}
                  onChange={(v) => handleUrlDraftChange(v)}
                  onSubmit={() => void navigate()}
                />
              </View>
              <Button
                testID="browser-go-btn"
                variant="primary"
                size="sm"
                class="shrink-0"
                label={tr('common.browser.go')}
                loading={loading()}
                onPress={() => void navigate()}
              />
            </View>
            <If when={mode() === 'cdp'}>
              <View class="flex-row items-center justify-between gap-1">
                {renderCdpNavButtons(true)}
                {renderPauseButton()}
              </View>
            </If>
          </View>
        </If>

        <If when={!isNarrowToolbar()}>
          <View class="flex-row items-center gap-1.5">
            <If when={mode() === 'cdp'}>{renderCdpNavButtons(false)}</If>
            <View class="flex-1 min-w-0">
              <Input
                testID="browser-url-input"
                value={currentUrlDraft()}
                placeholder={tr('common.browser.addressPlaceholder')}
                onChange={(v) => handleUrlDraftChange(v)}
                onSubmit={() => void navigate()}
              />
            </View>
            <Button
              testID="browser-go-btn"
              variant="primary"
              size="sm"
              class="shrink-0"
              label={tr('common.browser.go')}
              loading={loading()}
              onPress={() => void navigate()}
            />
            <If when={mode() === 'cdp'}>{renderPauseButton()}</If>
          </View>
        </If>

        <If when={mode() === 'cdp' && Boolean(cdpFrameDataUri()) && Boolean(activeError())}>
          <InlineError message={activeError()!} />
        </If>
      </View>

      <If when={mode() === 'cdp'}>
        <View
          class="flex-1 min-w-0 min-h-0 overflow-hidden bg-background"
          onLayout={(ev) => updateMeasuredBox(stageSize, ev.bounds.size)}
        >
          <If when={Boolean(cdpFrameDataUri())}>
            <View class="flex-1 min-w-0 min-h-0 overflow-hidden">
              <View class="h-7 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2">
                <Text
                  testID="browser-cdp-title"
                  class="text-xs text-muted-foreground flex-1 truncate"
                >
                  {pageTitle() || cdpActiveUrl()}
                </Text>
                <View class="flex-row items-center gap-1.5">
                  <If when={Boolean(cdpFrameMeta())}>
                    <Text class="text-xs text-muted-foreground">
                      {`${cdpFrameMeta()!.width}×${cdpFrameMeta()!.height}`}
                    </Text>
                  </If>
                  <Badge label={statusBadge().label} variant={statusBadge().variant} />
                </View>
              </View>
              <View
                testID="browser-cdp-preview-viewport"
                class="flex-1 min-w-0 min-h-0 overflow-hidden items-center justify-center p-3"
                onLayout={(ev) => updateMeasuredBox(previewViewportSize, ev.bounds.size)}
              >
                <Image
                  testID="browser-cdp-frame-image"
                  src={cdpFrameDataUri()!}
                  style={previewDimensions()}
                />
              </View>
            </View>
          </If>

          <If when={!cdpFrameDataUri()}>
            <View class="flex-1 items-center justify-center p-4">
              <EmptyState
                icon={activeError() ? 'alert-triangle' : 'globe'}
                title={
                  activeError()
                    ? cdpPageStatus() === 'error' && !cdpError()
                      ? tr('common.browser.navigationFailed')
                      : tr('common.browser.cdpIssueTitle')
                    : cdpInitialized()
                      ? cdpPaused()
                        ? tr('common.browser.previewPausedTitle')
                        : tr('common.browser.waitingFramesTitle')
                      : tr('common.browser.cdpReadyTitle')
                }
                description={
                  activeError()
                    ? activeError()!
                    : cdpInitialized()
                      ? cdpPaused()
                        ? tr('common.browser.previewPausedDescription')
                        : tr('common.browser.waitingFramesDescription', { url: cdpActiveUrl() })
                      : tr('common.browser.cdpReadyDescription')
                }
              />
            </View>
          </If>
        </View>
      </If>

      <If when={mode() === 'webview'}>
        <View class="flex-1 min-w-0 min-h-0 overflow-hidden">
          <View class="px-3 py-1 bg-muted border-b border-border">
            <Text testID="browser-webview-url" class="text-xs text-muted-foreground truncate">
              {webviewDisplayedUrl()}
            </Text>
          </View>
          <WebView
            src={webviewActiveUrl()}
            incognito
            onNavigationStateChange={(ev) => {
              if (ev.url && /^https?:\/\//i.test(ev.url)) {
                webviewDisplayedUrl.set(ev.url)
                if (!webviewUrlDirty()) {
                  webviewUrlDraft.set(ev.url)
                }
              }
            }}
            class="flex-1"
          />
        </View>
      </If>
    </View>
  )
}
