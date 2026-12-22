import { cleanup, effect, Image, signal, Text, View } from 'nsh'
import { Window } from 'nsh/desktop'
import type { ComputerUsePreviewMode, ComputerUsePreviewSurface } from '@shared/types/computerUse'
import { coreStatus, createComputerUseClient } from '../../api'
import { activeSession, activeSessionId } from '../../stores/sessionStore'
import { Badge, Button, tr } from '../../ui'

export const agentPipVisible = signal(false)
export const agentPipTitle = signal('Agent Preview')
export const agentPipFrameSrc = signal<string | null>(null)
export const agentPipStatus = signal<'running' | 'paused'>('running')

export function showAgentPreviewPip(title: string, frameSrc?: string | null): void {
  agentPipTitle.set(title)
  if (frameSrc !== undefined) agentPipFrameSrc.set(frameSrc)
  agentPipVisible.set(true)
}

export function hideAgentPreviewPip(): void {
  agentPipVisible.set(false)
}

const BASE64_CHARS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'

function bytesToBase64(bytes: Uint8Array): string {
  let out = ''
  const len = bytes.length
  for (let i = 0; i < len; i += 3) {
    const a = bytes[i]
    const b = i + 1 < len ? bytes[i + 1] : 0
    const c = i + 2 < len ? bytes[i + 2] : 0
    const triple = (a << 16) | (b << 8) | c
    out += BASE64_CHARS[(triple >> 18) & 0x3f]
    out += BASE64_CHARS[(triple >> 12) & 0x3f]
    out += i + 1 < len ? BASE64_CHARS[(triple >> 6) & 0x3f] : '='
    out += i + 2 < len ? BASE64_CHARS[triple & 0x3f] : '='
  }
  return out
}

function encodePreviewFrameDataUri(raw: unknown, mimeType = 'image/jpeg'): string | null {
  if (typeof raw === 'string') {
    return raw.startsWith('data:') ? raw : `data:${mimeType};base64,${raw}`
  }
  if (raw instanceof Uint8Array) {
    return `data:${mimeType};base64,${bytesToBase64(raw)}`
  }
  if (Array.isArray(raw)) {
    return `data:${mimeType};base64,${bytesToBase64(new Uint8Array(raw))}`
  }
  if (raw && typeof raw === 'object' && Array.isArray((raw as { data?: unknown }).data)) {
    return `data:${mimeType};base64,${bytesToBase64(new Uint8Array((raw as { data: number[] }).data))}`
  }
  return null
}

export function AgentPreviewPip() {
  const previewSurface = signal<ComputerUsePreviewSurface>('none')
  const currentRunId = signal('')
  const currentEpoch = signal(-1)
  const dismissedRunId = signal('')
  let latestSequence = -1
  let lastBoundSessionId = ''
  let lastSentMode: ComputerUsePreviewMode | null = null

  let offSurface: (() => void) | null = null
  let offFrame: (() => void) | null = null

  const resetPreviewState = (runId = '', epoch = -1) => {
    const prevRun = currentRunId()
    latestSequence = -1
    currentRunId.set(runId)
    currentEpoch.set(epoch)
    if (!runId || prevRun !== runId) {
      dismissedRunId.set('')
    }
    agentPipFrameSrc.set(null)
    if (!runId) {
      agentPipVisible.set(false)
    }
  }

  const dismissCurrentPreview = () => {
    const sid = activeSessionId()
    const runId = currentRunId()
    if (runId) {
      dismissedRunId.set(runId)
    }
    agentPipVisible.set(false)
    agentPipFrameSrc.set(null)
    if (sid && runId && coreStatus().state === 'ready') {
      void createComputerUseClient()
        .dismissPreview(sid, runId)
        .catch(() => {})
    }
  }

  const syncPreviewSubscription = () => {
    if (coreStatus().state !== 'ready') return
    if (offSurface && offFrame) return
    try {
      const client = createComputerUseClient()
      if (!offSurface) {
        offSurface = client.onPreviewSurfaceChanged((payload) => {
          const sid = activeSessionId()
          if (!sid || payload.sessionId !== sid) return
          if (
            payload.surface !== 'none' &&
            (payload.runId !== currentRunId() || payload.epoch !== currentEpoch())
          ) {
            resetPreviewState(payload.runId, payload.epoch)
          }
          previewSurface.set(payload.surface)
          if (payload.surface === 'none') {
            resetPreviewState()
            return
          }
          if (payload.surface === 'renderer-canvas' && dismissedRunId() !== payload.runId) {
            const title = activeSession()?.title || 'Computer Use'
            agentPipTitle.set(title)
            agentPipVisible.set(true)
          }
        })
      }
      if (!offFrame) {
        offFrame = client.onPreviewFrame((payload) => {
          const sid = activeSessionId()
          if (!sid || payload.sessionId !== sid) return
          if (dismissedRunId() === payload.runId) return
          if (currentRunId() && payload.runId !== currentRunId()) return
          if (currentEpoch() >= 0 && payload.epoch !== currentEpoch()) return
          if (payload.sequence <= latestSequence) return
          if (agentPipStatus() === 'paused') return

          const uri = encodePreviewFrameDataUri(payload.data, payload.mimeType)
          if (!uri) return
          latestSequence = payload.sequence
          if (!currentRunId()) {
            currentRunId.set(payload.runId)
            currentEpoch.set(payload.epoch)
          }
          agentPipTitle.set(activeSession()?.title || 'Computer Use')
          agentPipFrameSrc.set(uri)
          agentPipVisible.set(true)
        })
      }
    } catch {
      // standalone mode
    }
  }

  // Bind computer-use preview lifecycle to active session working state & pause toggle
  effect(() => {
    const ready = coreStatus().state === 'ready'
    const sid = activeSessionId() ?? ''
    const sess = activeSession()
    const isWorking = Boolean(sid && (sess?.status === 'generating' || sess?.isGenerating))
    const paused = agentPipStatus() === 'paused'

    const nextMode: ComputerUsePreviewMode =
      !sid || !isWorking ? 'stopped' : paused ? 'suspended' : 'eligible'

    queueMicrotask(() => {
      if (!ready) {
        if (lastBoundSessionId) {
          lastBoundSessionId = ''
          lastSentMode = null
          previewSurface.set('none')
          resetPreviewState()
        }
        return
      }

      syncPreviewSubscription()
      const client = createComputerUseClient()

      if (lastBoundSessionId && lastBoundSessionId !== sid) {
        const prevSid = lastBoundSessionId
        void client.setPreviewMode(prevSid, 'stopped').catch(() => {})
        previewSurface.set('none')
        resetPreviewState()
        lastSentMode = null
      }

      lastBoundSessionId = sid
      if (!sid) {
        previewSurface.set('none')
        resetPreviewState()
        lastSentMode = null
        return
      }

      if (lastSentMode === nextMode) return
      lastSentMode = nextMode

      if (nextMode === 'stopped') {
        previewSurface.set('none')
        resetPreviewState()
      }

      void client
        .setPreviewMode(sid, nextMode)
        .then((res) => {
          if (activeSessionId() !== sid) return
          previewSurface.set(res?.surface ?? 'none')
          if (nextMode === 'stopped' || res?.surface === 'none') {
            resetPreviewState()
          }
        })
        .catch(() => {})
    })
  })

  cleanup(() => {
    offSurface?.()
    offSurface = null
    offFrame?.()
    offFrame = null
    if (lastBoundSessionId && coreStatus().state === 'ready') {
      void createComputerUseClient()
        .setPreviewMode(lastBoundSessionId, 'stopped')
        .catch(() => {})
    }
  })

  return (
    <Window
      id="agent-pip"
      title={agentPipTitle()}
      kind="panel"
      level="floating"
      activate={false}
      open={agentPipVisible()}
      defaultSize={{ width: 340, height: 240 }}
      onOpenChange={(ev) => {
        if (!ev.open) {
          dismissCurrentPreview()
        } else {
          agentPipVisible.set(true)
        }
      }}
    >
      <View testID="agent-preview-pip" class="flex-1 bg-card p-3 justify-between gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-semibold text-foreground truncate">{agentPipTitle()}</Text>
          <Badge
            label={
              agentPipStatus() === 'running'
                ? tr('settings.plugins.runtimeStates.running')
                : tr('common.disabled')
            }
            variant={agentPipStatus() === 'running' ? 'info' : 'warning'}
          />
        </View>

        <View class="flex-1 rounded-lg border border-border bg-background items-center justify-center overflow-hidden">
          <If when={agentPipFrameSrc()}>
            {(src) => <Image src={src()} style={{ width: 300, height: 150 }} />}
          </If>
          <If when={!agentPipFrameSrc()}>
            <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
          </If>
        </View>

        <View class="flex-row justify-end gap-1.5">
          <Button
            variant="outline"
            size="sm"
            icon={agentPipStatus() === 'running' ? 'pause' : 'play'}
            label={
              agentPipStatus() === 'running'
                ? tr('settings.plugins.disable')
                : tr('settings.plugins.enable')
            }
            onPress={() => agentPipStatus.update((s) => (s === 'running' ? 'paused' : 'running'))}
          />
          <Button
            variant="destructive"
            size="sm"
            label={tr('common.close')}
            onPress={dismissCurrentPreview}
          />
        </View>
      </View>
    </Window>
  )
}
