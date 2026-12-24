import { cleanup, effect, Image, signal, Text, View, WebView } from 'nsh'
import type { BrowserPageStatus, YoBrowserStatus } from '@shared/types/browser'
import { coreStatus, createBrowserClient, offlinePreviewMode } from '../../../api'
import { activeSessionId } from '../../../stores/sessionStore'
import { Badge, Button, EmptyState, InlineError, Input, pushToast, Tabs, tr } from '../../../ui'
import { uint8ArrayToBase64 } from '../utils'

interface FrameMeta {
  width: number
  height: number
  sequence: number
  runId: string
  timestamp: number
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

function normalizeUrlInput(raw: string): string | null {
  const target = raw.trim()
  if (!target) return null
  if (/^https?:\/\//i.test(target)) return target
  return null
}

export function BrowserPanel() {
  const mode = signal<'cdp' | 'webview'>('cdp')
  const urlDraft = signal('https://nsh.dev')
  const activeUrl = signal('https://nsh.dev')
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

  let disposed = false
  let sessionEpoch = 0
  let pauseEpoch = 0
  let lastSessionId: string | null = null
  let lastRunId: string | null = null
  let lastFrameSequence = -1

  const currentBrowserSessionId = () => activeSessionId() ?? 'default'

  const activeError = () =>
    cdpError() ??
    (cdpPageStatus() === 'error'
      ? tr('common.browser.navigationFailedDescription', { url: activeUrl() })
      : null)

  const applyStatus = (status: YoBrowserStatus | null) => {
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
    if (status.page?.url && status.page.url !== 'about:blank') {
      activeUrl.set(status.page.url)
      urlDraft.set(status.page.url)
    }
    pageTitle.set(status.page?.title ?? null)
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
        const res = await requestPreviewMode(sid, 'capturing', lastRunId ?? undefined)
        if (
          !disposed &&
          epoch === sessionEpoch &&
          sid === currentBrowserSessionId() &&
          !res.ok &&
          res.error
        ) {
          cdpError.set(res.error)
        }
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
      if (payload.sessionId !== expectedSid) return
      if (cdpPaused()) return

      if (lastRunId === payload.runId && payload.sequence <= lastFrameSequence) {
        return
      }
      const dataUri = decodePreviewFrameToDataUri(payload.mimeType || 'image/jpeg', payload.data)
      if (!dataUri) return

      lastRunId = payload.runId
      lastFrameSequence = payload.sequence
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
      if (ev.sessionId !== currentBrowserSessionId()) return
      applyStatus(ev.status)
      if (ev.reason === 'closed') {
        lastRunId = null
        lastFrameSequence = -1
        cdpFrameDataUri.set(null)
        cdpFrameMeta.set(null)
      }
    })

    unsubActivityChanged = client.onActivityChanged((ev) => {
      if (disposed) return
      if (ev.sessionId !== currentBrowserSessionId()) return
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

  // Clear stale frames & stop prior session capture on active session switch (D07)
  effect(() => {
    const sid = currentBrowserSessionId()
    const coreState = coreStatus().state
    const prevSid = lastSessionId
    const sessionChanged = prevSid !== null && prevSid !== sid
    lastSessionId = sid
    const epoch = ++sessionEpoch

    queueMicrotask(() => {
      if (disposed || epoch !== sessionEpoch) return
      if (sessionChanged) {
        if (prevSid && coreState === 'ready') {
          void createBrowserClient()
            .setPreviewMode(prevSid, 'stopped', lastRunId ?? undefined)
            .catch(() => {})
        }
        lastRunId = null
        lastFrameSequence = -1
        cdpFrameDataUri.set(null)
        cdpFrameMeta.set(null)
        cdpError.set(null)
        cdpPageStatus.set(null)
        cdpLoadingStatus.set(false)
        cdpPaused.set(false)
        cdpPausePending.set(false)
        cdpInitialized.set(false)
        canGoBack.set(false)
        canGoForward.set(false)
        pageTitle.set(null)
      }
      if (coreState === 'ready') {
        void hydrateSessionStatus(sid, epoch)
      }
    })
  })

  cleanup(() => {
    disposed = true
    sessionEpoch += 1
    pauseEpoch += 1
    unsubPreviewFrame()
    unsubStatusChanged()
    unsubActivityChanged()
    if (coreStatus().state === 'ready' && lastSessionId) {
      void createBrowserClient()
        .setPreviewMode(lastSessionId, 'stopped', lastRunId ?? undefined)
        .catch(() => {})
    }
  })

  const handleModeChange = (nextMode: 'cdp' | 'webview') => {
    if (nextMode === mode()) return
    mode.set(nextMode)
    if (coreStatus().state !== 'ready') return
    const sid = currentBrowserSessionId()
    if (nextMode === 'webview') {
      void createBrowserClient()
        .setPreviewMode(sid, 'stopped', lastRunId ?? undefined)
        .catch(() => {})
    } else if (!cdpPaused() && cdpInitialized() && cdpPageStatus() !== 'error') {
      void requestPreviewMode(sid, 'capturing', lastRunId ?? undefined).then((res) => {
        if (!disposed && sid === currentBrowserSessionId() && !res.ok && res.error) {
          cdpError.set(res.error)
        }
      })
    }
  }

  const navigate = async () => {
    const target = normalizeUrlInput(urlDraft())
    if (!target) {
      pushToast({ title: tr('common.browser.invalidUrl'), tone: 'warning' })
      return
    }
    activeUrl.set(target)
    cdpError.set(null)
    cdpPageStatus.set(null)

    if (mode() === 'cdp') {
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
      const sid = currentBrowserSessionId()
      const epoch = sessionEpoch
      loading.set(true)
      try {
        const client = createBrowserClient()
        const status = await client.loadUrl(sid, target)
        if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
        applyStatus(status)
        if (status.page?.status === 'error') {
          return
        }
        const desiredMode = cdpPaused() ? 'stopped' : 'capturing'
        const modeRes = await requestPreviewMode(sid, desiredMode, lastRunId ?? undefined)
        if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
        if (!modeRes.ok && modeRes.error) {
          cdpError.set(modeRes.error)
        }
      } catch (err) {
        if (disposed || epoch !== sessionEpoch || sid !== currentBrowserSessionId()) return
        const msg = formatBrowserError(err)
        cdpError.set(msg)
        pushToast({
          title: tr('common.browser.navigationFailed'),
          description: msg,
          tone: 'error'
        })
      } finally {
        if (!disposed && epoch === sessionEpoch) {
          loading.set(false)
        }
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
      applyStatus(status)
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
    const meta = cdpFrameMeta()
    if (!meta || meta.width <= 0 || meta.height <= 0) {
      return { width: 380, height: 260 }
    }
    const maxW = 560
    const maxH = 380
    const scale = Math.min(maxW / meta.width, maxH / meta.height, 1)
    return {
      width: Math.max(180, Math.round(meta.width * scale)),
      height: Math.max(120, Math.round(meta.height * scale))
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

  return (
    <View testID="external-browser-panel" class="flex-1 bg-background">
      <View class="p-2 border-b border-border bg-card gap-2">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Tabs
            value={mode()}
            onChange={(id) => handleModeChange(id as 'cdp' | 'webview')}
            items={[
              { id: 'cdp', label: tr('common.browser.modeExternalCdp'), icon: 'globe' },
              { id: 'webview', label: tr('common.browser.modeQuickWebView'), icon: 'eye' }
            ]}
          />
          <Badge label={tr('common.browser.zeroBundledChromium')} variant="outline" />
        </View>

        <View class="flex-row items-center gap-1.5">
          <If when={mode() === 'cdp'}>
            <View class="flex-row items-center gap-1">
              <Button
                variant="ghost"
                size="icon"
                icon="arrow-left"
                accessibilityLabel={tr('common.browser.back')}
                disabled={!canGoBack() || loading()}
                onPress={() => void runNavAction('back')}
              />
              <Button
                variant="ghost"
                size="icon"
                icon="arrow-right"
                accessibilityLabel={tr('common.browser.forward')}
                disabled={!canGoForward() || loading()}
                onPress={() => void runNavAction('forward')}
              />
              <Button
                variant="ghost"
                size="icon"
                icon="refresh-cw"
                accessibilityLabel={tr('common.browser.reload')}
                disabled={!cdpInitialized() || loading()}
                onPress={() => void runNavAction('reload')}
              />
            </View>
          </If>
          <View class="flex-1 min-w-0">
            <Input
              testID="browser-url-input"
              value={urlDraft()}
              placeholder={tr('common.browser.addressPlaceholder')}
              onChange={(v) => urlDraft.set(v)}
              onSubmit={() => void navigate()}
            />
          </View>
          <Button
            testID="browser-go-btn"
            variant="primary"
            size="sm"
            label={tr('common.browser.go')}
            loading={loading()}
            onPress={() => void navigate()}
          />
          <If when={mode() === 'cdp'}>
            <Button
              testID="browser-pause-btn"
              variant={cdpPaused() ? 'secondary' : 'outline'}
              size="sm"
              icon={cdpPaused() ? 'play' : 'pause'}
              label={cdpPaused() ? tr('common.browser.resume') : tr('common.browser.pause')}
              loading={cdpPausePending()}
              onPress={() => void togglePause()}
            />
          </If>
        </View>

        <If when={mode() === 'cdp' && Boolean(cdpFrameDataUri()) && Boolean(activeError())}>
          <InlineError message={activeError()!} />
        </If>
      </View>

      <If when={mode() === 'cdp'}>
        <View class="flex-1 bg-background">
          <If when={Boolean(cdpFrameDataUri())}>
            <View class="flex-1">
              <View class="h-7 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2">
                <Text class="text-xs text-muted-foreground flex-1 truncate">
                  {pageTitle() || activeUrl()}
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
              <View class="flex-1 items-center justify-center p-3">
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
                        : tr('common.browser.waitingFramesDescription', { url: activeUrl() })
                      : tr('common.browser.cdpReadyDescription')
                }
              />
            </View>
          </If>
        </View>
      </If>

      <If when={mode() === 'webview'}>
        <View class="flex-1">
          <View class="px-3 py-1 bg-muted border-b border-border">
            <Text class="text-xs text-muted-foreground truncate">{activeUrl()}</Text>
          </View>
          <WebView src={activeUrl()} incognito class="flex-1" />
        </View>
      </If>
    </View>
  )
}
