import {
  Animated,
  AnimatedValue,
  AudioPlayer,
  cleanup,
  Clipboard,
  effect,
  Image,
  openUrl,
  reduceMotion,
  signal,
  Text,
  token,
  Video,
  View,
  WebView,
  type JSX
} from 'nsh'
import {
  Button as BaseButton,
  Collapsible,
  TextView,
  type TextViewCustomNode,
  type TextViewInline,
  type TextViewRange,
  type TextViewRef
} from 'nsh/base'
import {
  coreStatus,
  createMcpClient,
  MediaBridge,
  registerSandboxHtmlView,
  SandboxServer
} from '../../../api'
import {
  copyWithCotEnabled,
  isDarkAppearance,
  openSettingsSection,
  setThinkCollapsePreference,
  thinkCollapsePreference,
  traceDebugEnabled,
  uiFontScale
} from '../../../stores/app'
import {
  messagesBySession,
  activeInterruptedQuestion,
  activePendingInteraction,
  activeSearchMatches,
  chatSearchActiveIndex,
  chatSearchQuery,
  deleteMessagesFrom,
  editAndResubmitUserMessage,
  forkFromMessage,
  htmlRenderSectionRevision,
  infographicCustomRenderer,
  isActiveStreaming,
  loadSessionMessages,
  mermaidCustomRenderer,
  resolveAgentOrModelDisplayName,
  retryAssistantMessage,
  selectedVariantByMessageId,
  sendChatMessage,
  shouldRenderAssistantErrorFallback,
  type ChatMessageBlock,
  type ChatMessageItem
} from '../../../stores/chatStreamStore'
import { agents } from '../../../stores/projectStore'
import { activeSessionId, selectSession } from '../../../stores/sessionStore'
import { quoteToComposer } from '../../../stores/uiLayoutStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  Icon,
  InlineError,
  ProviderIcon,
  pushToast,
  Spinner,
  TextArea,
  tr,
  type IconName
} from '../../../ui'
import {
  formatInterruptedReason,
  acpScopeLabel,
  formatPermissionDescription,
  formatToolDisplayName as stripToolDisplayPrefix,
  isInteractionInterrupted
} from '../../cli/ToolInteractionBlocks'
import { openMessageTraceDialog } from '../../inspector/TraceDialog'
import { McpToolAppEmbed } from '../../mcp/McpAppView'
import { openMessageMemoryImpact } from '../../settings/components/MessageMemoryImpactDialog'
import { SkillDraftReview, skillDraftId } from './SkillDraftReview'

function resolveSafeMediaSrc(uri?: string): string | null {
  if (!uri) return null
  if (uri.startsWith('imgcache://') || uri.startsWith('deepcdn://')) {
    try {
      return `file://${MediaBridge.resolveImagePath(uri, null)}`
    } catch {
      return null
    }
  }
  if (
    uri.startsWith('http://') ||
    uri.startsWith('https://') ||
    uri.startsWith('file://') ||
    uri.startsWith('data:')
  ) {
    return uri
  }
  if (uri.startsWith('/') || /^[A-Za-z]:[\\/]/.test(uri)) {
    return `file://${uri}`
  }
  return null
}

function formatMessageTime(ts: number): string {
  if (!ts) return ''
  try {
    return new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

function formatClockSeconds(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return '0:00'
  const whole = Math.floor(sec)
  const m = Math.floor(whole / 60)
  const s = whole % 60
  return `${m}:${s < 10 ? '0' : ''}${s}`
}

function formatActivityDuration(durationMs: number): string {
  const totalSec = Math.max(1, Math.round(durationMs / 1000))
  if (totalSec < 60) {
    return `${totalSec} ${tr('chat.activityCollapse.duration.second')}`
  }
  const mins = Math.floor(totalSec / 60)
  const secs = totalSec % 60
  if (secs === 0) {
    return `${mins} ${tr('chat.activityCollapse.duration.minute')}`
  }
  return `${mins} ${tr('chat.activityCollapse.duration.minute')} ${secs} ${tr('chat.activityCollapse.duration.second')}`
}

function resolveToolIcon(toolName?: string): IconName {
  const name = (toolName ?? '').toLowerCase()
  if (name.includes('terminal') || name.includes('command') || name.includes('exec')) {
    return 'terminal'
  }
  if (name.includes('read') || name.includes('list') || name.includes('get')) {
    return 'book-open'
  }
  if (name.includes('write') || name.includes('edit') || name.includes('type')) {
    return 'pencil'
  }
  if (name.includes('search') || name.includes('find')) {
    return 'search'
  }
  return 'wrench'
}

function summarizeToolArgs(raw?: string): string {
  if (!raw) return ''
  const trimmed = raw.trim()
  if (!trimmed || trimmed === '{}') return ''
  try {
    const parsed = JSON.parse(trimmed) as Record<string, unknown>
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      for (const key of [
        'path',
        'filePath',
        'appName',
        'app',
        'command',
        'query',
        'url',
        'title'
      ]) {
        const val = parsed[key]
        if (typeof val === 'string' && val.trim()) {
          return val.trim().slice(0, 48)
        }
      }
      const firstStr = Object.values(parsed).find(
        (v): v is string => typeof v === 'string' && v.trim().length > 0
      )
      if (firstStr) return firstStr.trim().slice(0, 48)
    }
  } catch {
    // Non-JSON args
  }
  return ''
}

function formatToolDisplayName(rawName?: string): string {
  if (!rawName) return tr('toolCall.title')
  return stripToolDisplayPrefix(rawName)
}

/** Smoothly rotating disclosure chevron (C09) — respects `reduceMotion()`. */
function RotatingChevron(props: { expanded: boolean }) {
  const rot = new AnimatedValue(props.expanded ? 90 : 0)
  effect(() => {
    const target = props.expanded ? 90 : 0
    if (reduceMotion()) {
      rot.set(target)
      return
    }
    void Animated.timing(rot, { toValue: target, duration: 150, easing: 'easeOut' }).start()
  })
  return (
    <View style={{ transform: [{ rotate: rot }] }}>
      <Icon name="chevron-right" size={13} color={token('muted-foreground')} />
    </View>
  )
}

function ActivitySweepBar() {
  const x = new AnimatedValue(0)
  const anim = Animated.loop(
    Animated.sequence([
      Animated.timing(x, { toValue: 28, duration: 950, easing: 'easeInOut' }),
      Animated.timing(x, { toValue: 0, duration: 950, easing: 'easeInOut' })
    ])
  )
  if (!reduceMotion()) {
    void anim.start()
  } else {
    x.set(14)
  }
  cleanup(() => anim.stop())

  return (
    <View testID="message-activity-indicator" class="h-4 justify-center self-start">
      <View class="h-1 w-10 rounded-full bg-muted overflow-hidden">
        <View
          class="h-1 w-3 rounded-full bg-muted-foreground"
          style={{ transform: [{ translateX: x }] }}
        />
      </View>
    </View>
  )
}

/** Real interactive Audio message player using NSH native AudioPlayer (C10). */
function AudioMessageBlock(props: { uri?: string; label?: string }) {
  const playing = signal(false)
  const currentTime = signal(0)
  const duration = signal(0)
  const errorText = signal<string | null>(null)
  const src = () => resolveSafeMediaSrc(props.uri)
  let player: AudioPlayer | null = null
  let unsubs: Array<() => void> = []

  const disposePlayer = () => {
    for (const u of unsubs) {
      try {
        u()
      } catch {
        // ignore
      }
    }
    unsubs = []
    if (player) {
      try {
        player.pause()
        player.dispose()
      } catch {
        // ignore
      }
      player = null
    }
    playing.set(false)
  }

  // Stop playback when switching conversations
  let mountedSession = activeSessionId()
  effect(() => {
    const sid = activeSessionId()
    if (sid !== mountedSession) {
      mountedSession = sid
      queueMicrotask(() => disposePlayer())
    }
  })
  cleanup(disposePlayer)

  const togglePlay = async () => {
    const resolved = src()
    if (!resolved) {
      errorText.set('Audio source is missing or invalid.')
      return
    }
    errorText.set(null)
    if (!player) {
      try {
        player = new AudioPlayer(resolved)
        unsubs.push(
          player.on('load', (ev) => duration.set(ev.duration || 0)),
          player.on('progress', (ev) => {
            currentTime.set(ev.currentTime || 0)
            if (ev.duration) duration.set(ev.duration)
          }),
          player.on('end', () => {
            playing.set(false)
            currentTime.set(0)
          }),
          player.on('error', (ev) => {
            playing.set(false)
            errorText.set(ev.message || `Audio playback error (${ev.code})`)
          })
        )
      } catch (err) {
        errorText.set(err instanceof Error ? err.message : String(err))
        return
      }
    }
    if (playing()) {
      player.pause()
      playing.set(false)
    } else {
      try {
        await player.play()
        playing.set(true)
      } catch (err) {
        playing.set(false)
        errorText.set(err instanceof Error ? err.message : String(err))
      }
    }
  }

  return (
    <View
      testID="message-audio-player"
      class="rounded-lg border border-border bg-card px-3 py-2 gap-1.5 self-start"
      style={{ minWidth: 240, maxWidth: 420 }}
    >
      <View class="flex-row items-center gap-2">
        <BaseButton
          accessibilityLabel={playing() ? 'Pause audio' : 'Play audio'}
          onPress={() => void togglePlay()}
          class="h-7 w-7 rounded-full bg-primary items-center justify-center"
        >
          <Icon name={playing() ? 'pause' : 'play'} size={13} color={token('primary-foreground')} />
        </BaseButton>
        <View class="flex-1 min-w-0 gap-0.5">
          <Text class="text-xs font-medium text-foreground truncate">
            {props.label || props.uri || 'Audio'}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {formatClockSeconds(currentTime())}
            {duration() > 0 ? ` / ${formatClockSeconds(duration())}` : ''}
          </Text>
        </View>
      </View>
      <If when={errorText()}>{(err) => <InlineError message={err()} />}</If>
    </View>
  )
}

/** Real playable Video message component using NSH native Video (C11). */
function VideoMessageBlock(props: { uri?: string; label?: string }) {
  const paused = signal(true)
  const errorText = signal<string | null>(null)
  const src = () => resolveSafeMediaSrc(props.uri)

  return (
    <View
      testID="message-video-player"
      class="rounded-lg border border-border bg-card overflow-hidden self-start gap-1.5"
      style={{ width: 380, maxWidth: '100%' }}
    >
      <If when={Boolean(src()) && !errorText()}>
        <Video
          src={src()!}
          paused={paused()}
          controls
          style={{ width: 380, height: 214 }}
          onError={(ev) => errorText.set(ev.message || 'Unable to load video source.')}
          onEnd={() => paused.set(true)}
        />
      </If>
      <View class="px-3 py-1.5 flex-row items-center justify-between gap-2">
        <Text class="text-xs text-muted-foreground flex-1 truncate">
          {props.label || props.uri || 'Video'}
        </Text>
        <If when={Boolean(src()) && !errorText()}>
          <Button
            variant="ghost"
            size="sm"
            icon={paused() ? 'play' : 'pause'}
            label={paused() ? 'Play' : 'Pause'}
            onPress={() => paused.update((v) => !v)}
          />
        </If>
      </View>
      <If when={!src() || Boolean(errorText())}>
        <View class="px-3 pb-2">
          <InlineError message={errorText() || 'Video source is unavailable or invalid.'} />
        </View>
      </If>
    </View>
  )
}

/** Sandboxed interactive html_render preview mounted directly inside tool cards (C18). */
function isLoopbackSandboxUrl(rawUrl: string): boolean {
  try {
    const parsed = new URL(rawUrl)
    return (
      parsed.protocol === 'http:' &&
      (parsed.hostname === '127.0.0.1' || parsed.hostname === 'localhost')
    )
  } catch {
    return false
  }
}

function injectHtmlRenderSectionsScript(
  html: string,
  sections: Array<{ id: string; html: string }>
): string {
  const sectionsJson = JSON.stringify(sections)
    .replace(/</g, '\\u003c')
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029')
  // In a top-level WebView, window.parent === window; postMessage delivers with event.source === parent
  // so htmlRender's document bootstrap listener accepts dc/html-render/sections cleanly.
  const sectionScript = `<script>window.postMessage({jsonrpc:'2.0',method:'dc/html-render/sections',params:{sections:${sectionsJson}}},'*');</script>`
  if (/<\/body>/i.test(html)) {
    return html.replace(/<\/body>/i, `${sectionScript}</body>`)
  }
  if (/<\/html>/i.test(html)) {
    return html.replace(/<\/html>/i, `${sectionScript}</html>`)
  }
  return `${html}${sectionScript}`
}

const HTML_RENDER_PREPARE_RETRIES = 5
const HTML_RENDER_PREPARE_RETRY_DELAY_MS = 200

function HtmlRenderToolView(props: {
  sessionId: string
  messageId: string
  blockId: string
  title: string
  height?: number
  panelId?: string
}) {
  const sandboxUrl = signal<string | null>(null)
  const sandboxOrigin = signal<string | null>(null)
  const loading = signal(true)
  const errorText = signal<string | null>(null)
  const viewId = `html-render-${props.blockId}-${Math.random().toString(36).slice(2, 6)}`
  let instanceIdToRelease: string | null = null
  let loadSeq = 0
  let disposed = false

  const releaseInstance = (instanceId: string | null) => {
    if (!instanceId || coreStatus().state !== 'ready') return
    void createMcpClient()
      .releaseAppView(instanceId)
      .catch(() => {})
  }

  const decorateHtml = (rawHtml: string): string => {
    const dark = isDarkAppearance()
    const hostStyle = `<style data-dc-host-vars>html:root{color-scheme:${dark ? 'dark' : 'light'};--background:${dark ? '#09090b' : '#ffffff'};--foreground:${dark ? '#fafafa' : '#18181b'};--border:${dark ? '#27272a' : '#e4e4e7'};--muted:${dark ? '#18181b' : '#f4f4f5'};--muted-foreground:${dark ? '#a1a1aa' : '#52525b'};--primary:#2563eb;}</style>`
    return rawHtml.replace('<style data-dc-host-vars></style>', hostStyle)
  }

  const prepareViewWithRetry = async (
    mcpClient: ReturnType<typeof createMcpClient>,
    seq: number
  ) => {
    for (let attempt = 0; ; attempt += 1) {
      try {
        return await mcpClient.prepareHtmlRenderView({
          conversationId: props.sessionId,
          messageId: props.messageId,
          blockId: props.blockId
        })
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err)
        const retryable = /no longer available/i.test(msg)
        if (!retryable || attempt >= HTML_RENDER_PREPARE_RETRIES || disposed || seq !== loadSeq) {
          throw err
        }
        await new Promise((resolve) => setTimeout(resolve, HTML_RENDER_PREPARE_RETRY_DELAY_MS))
        if (disposed || seq !== loadSeq) {
          throw err
        }
      }
    }
  }

  const loadView = async () => {
    const seq = ++loadSeq
    if (coreStatus().state !== 'ready') {
      loading.set(false)
      errorText.set('Core runtime is unavailable.')
      return
    }
    loading.set(true)
    errorText.set(null)
    try {
      const mcpClient = createMcpClient()
      const view = await prepareViewWithRetry(mcpClient, seq)
      const nextInstanceId =
        view && typeof (view as { instanceId?: string }).instanceId === 'string'
          ? (view as { instanceId: string }).instanceId
          : null
      if (disposed || seq !== loadSeq) {
        releaseInstance(nextInstanceId)
        return
      }
      if (instanceIdToRelease && instanceIdToRelease !== nextInstanceId) {
        releaseInstance(instanceIdToRelease)
      }
      instanceIdToRelease = nextInstanceId

      let html =
        typeof (view as { html?: string }).html === 'string' ? (view as { html: string }).html : ''
      if (props.panelId) {
        const sections = await mcpClient
          .readHtmlRenderSections({
            conversationId: props.sessionId,
            messageId: props.messageId,
            blockId: props.blockId
          })
          .catch(() => null)
        if (disposed || seq !== loadSeq) return
        if (sections && Array.isArray(sections) && sections.length > 0 && html) {
          html = injectHtmlRenderSectionsScript(html, sections)
        }
      }
      if (!html) {
        errorText.set('Empty HTML render output.')
        return
      }
      const registered = registerSandboxHtmlView(
        viewId,
        decorateHtml(html),
        "default-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
      )
      if (!registered || !isLoopbackSandboxUrl(registered.url)) {
        errorText.set('Failed to initialize sandbox preview.')
        return
      }
      sandboxOrigin.set(registered.origin)
      sandboxUrl.set(registered.url)
    } catch (err) {
      if (disposed || seq !== loadSeq) return
      errorText.set(err instanceof Error ? err.message : String(err))
    } finally {
      if (!disposed && seq === loadSeq) {
        loading.set(false)
      }
    }
  }

  effect(() => {
    const rev = props.panelId ? (htmlRenderSectionRevision()[props.panelId] ?? 0) : 0
    const dark = isDarkAppearance()
    void rev
    void dark
    queueMicrotask(() => {
      if (!disposed) {
        void loadView()
      }
    })
  })

  cleanup(() => {
    disposed = true
    loadSeq += 1
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore
    }
    releaseInstance(instanceIdToRelease)
    instanceIdToRelease = null
  })

  const frameHeight = Math.max(120, Math.min(640, props.height ?? 320))

  return (
    <View
      testID={`html-render-view-${props.blockId}`}
      class="w-full mt-1.5 rounded-xl border border-border bg-card overflow-hidden"
    >
      <View class="px-3 py-1.5 border-b border-border flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5 flex-1 min-w-0">
          <Icon name="globe" size={13} color={token('muted-foreground')} />
          <Text class="text-xs font-medium text-foreground truncate">{props.title}</Text>
          <Badge label="Sandboxed" variant="outline" />
        </View>
        <Button
          variant="ghost"
          size="icon"
          icon="refresh-cw"
          accessibilityLabel="Reload HTML preview"
          onPress={() => void loadView()}
        />
      </View>
      <If when={loading()}>
        <View class="items-center justify-center p-6 gap-2" style={{ height: 120 }}>
          <Spinner size={16} />
          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
        </View>
      </If>
      <If when={!loading() && Boolean(errorText())}>
        <View class="p-3">
          <InlineError message={errorText()!} />
        </View>
      </If>
      <If when={!loading() && !errorText() && Boolean(sandboxUrl()) && Boolean(sandboxOrigin())}>
        <WebView
          src={sandboxUrl()!}
          allowOrigin={sandboxOrigin()!}
          incognito
          style={{ height: frameHeight }}
        />
      </If>
    </View>
  )
}

const MARKDOWN_EXTENSIONS = [
  { name: 'mermaid', language: 'mermaid' },
  { name: 'infographic', language: 'infographic' }
]

function extractInlineNodesText(inlines: TextViewInline[]): string {
  return inlines
    .map((inline) => {
      if (inline.type === 'text' || inline.type === 'keyboard') return inline.text
      if (inline.type === 'code') return inline.code
      if (inline.type === 'math') return inline.tex
      if (inline.type === 'break') return '\n'
      if (inline.type === 'custom') return extractCustomFenceCode(inline)
      if ('content' in inline && Array.isArray(inline.content)) {
        return extractInlineNodesText(inline.content)
      }
      return ''
    })
    .join('')
}

/**
 * NSH 0.10.1+ provides fenced custom block bodies in `node.text` while `node.content`
 * is an optional inline node array. Preserve exact newlines and indentation, falling
 * back to legacy string `content` or inline nodes only when `text` is absent (U01).
 */
function extractCustomFenceCode(node: TextViewCustomNode): string {
  if (typeof node.text === 'string') {
    return node.text
  }
  const legacyContent = (node as { content?: unknown }).content
  if (typeof legacyContent === 'string') {
    return legacyContent
  }
  if (Array.isArray(node.content)) {
    return extractInlineNodesText(node.content)
  }
  return ''
}
const STREAMING_MD_OPTIONS = { streaming: true, math: true, alerts: true }
const FINAL_MD_OPTIONS = { streaming: false, math: true, alerts: true }
const THINK_STREAMING_MD_OPTIONS = { streaming: true, math: true }
const THINK_FINAL_MD_OPTIONS = { streaming: false, math: true }

/**
 * Adaptive vsync typewriter reveal for live streaming markdown/reasoning blocks.
 * Bridges bursty LLM/IPC chunks into a continuous 60/120fps glide without remounting
 * `<TextView>`, while rendering historical or reduced-motion blocks immediately at 100%.
 */
function useSmoothStreamingText(
  getText: () => string,
  getStreaming: () => boolean
): { text: () => string; revealing: () => boolean } {
  const initialText = getText()
  const mountedStreaming = getStreaming() && !reduceMotion()
  // Start from 0 for fresh streaming blocks (first chunk <= 64 chars) so even the initial chunk
  // glides smoothly; when returning to a long mid-stream message, reveal the prefix immediately
  // and smooth all newly arriving tokens from there.
  const initialRevealed = mountedStreaming && initialText.length <= 64 ? 0 : initialText.length

  const revealedLen = signal(initialRevealed)
  let cursor = initialRevealed
  let rafId: number | null = null
  let lastFrameMs = 0
  let disposed = false

  const stopLoop = () => {
    if (rafId !== null) {
      cancelAnimationFrame(rafId)
      rafId = null
    }
    lastFrameMs = 0
  }

  const stepFrame = (nowMs: number) => {
    rafId = null
    if (disposed) return
    const target = getText()
    if (reduceMotion()) {
      cursor = target.length
      if (revealedLen() !== target.length) revealedLen.set(target.length)
      return
    }
    if (cursor > target.length) {
      cursor = target.length
      if (revealedLen() !== target.length) revealedLen.set(target.length)
      return
    }
    const backlog = target.length - cursor
    if (backlog <= 0) {
      if (revealedLen() !== target.length) revealedLen.set(target.length)
      return
    }

    const dtMs = lastFrameMs > 0 ? Math.max(4, Math.min(48, nowMs - lastFrameMs)) : 16
    lastFrameMs = nowMs

    const streamingNow = getStreaming()
    // Adaptive spring-like catch-up: smooth ~1 char/frame on small bursts, faster on large
    // backlogs so we bridge 80-200ms chunk intervals seamlessly without falling behind.
    const charsPerSec = streamingNow
      ? Math.max(26, Math.min(2400, backlog * 5.0 + 18))
      : Math.max(95, Math.min(3600, backlog * 11.0 + 45))

    cursor = Math.min(target.length, cursor + (charsPerSec * dtMs) / 1000)
    let nextInt = Math.floor(cursor)
    if (nextInt > 0 && nextInt < target.length) {
      const code = target.charCodeAt(nextInt - 1)
      if (code >= 0xd800 && code <= 0xdbff) {
        nextInt += 1
        cursor = Math.max(cursor, nextInt)
      }
    }

    if (nextInt !== revealedLen()) {
      revealedLen.set(nextInt)
    }

    if (nextInt < target.length) {
      rafId = requestAnimationFrame(stepFrame)
    } else {
      lastFrameMs = 0
    }
  }

  const ensureLoop = () => {
    if (disposed || rafId !== null) return
    lastFrameMs = 0
    rafId = requestAnimationFrame(stepFrame)
  }

  effect(() => {
    const target = getText()
    const streamingNow = getStreaming()
    const reduced = reduceMotion()
    void streamingNow
    if (reduced) {
      stopLoop()
      cursor = target.length
      queueMicrotask(() => {
        if (!disposed && revealedLen() !== target.length) {
          revealedLen.set(target.length)
        }
      })
      return
    }
    if (target.length < cursor) {
      cursor = target.length
      queueMicrotask(() => {
        if (!disposed && revealedLen() !== target.length) {
          revealedLen.set(target.length)
        }
      })
    }
    if (cursor < target.length) {
      ensureLoop()
    }
  })

  cleanup(() => {
    disposed = true
    stopLoop()
  })

  const revealing = () => getStreaming() || revealedLen() < getText().length
  const text = () => {
    const full = getText()
    const len = revealedLen()
    if (reduceMotion() || len >= full.length) return full
    return full.slice(0, len)
  }
  return { text, revealing }
}

const ERROR_I18N_KEY_RE =
  /^(?:common|chat|dialog|settings|mcp|sync|acp|agent|thread|toolCall|error|provider)(?:\.[a-zA-Z0-9_-]+)+$/

function formatLocalizedErrorMessage(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return raw
  // Match only the native stream diagnostics. Keep the original reason in the transcript.
  switch (trimmed) {
    case 'Provider stream ended without a terminal event':
    case 'Anthropic stream ended without message_stop':
    case 'Provider stream ended with an unfinished tool call':
    case 'Provider truncated a tool call':
      return tr('common.error.sessionInterrupted')
  }
  // Only translate known dot-separated i18n key namespaces (e.g. `common.error.sessionInterrupted`);
  // preserve arbitrary upstream provider error text and domains verbatim without i18n warnings (Q03).
  if (ERROR_I18N_KEY_RE.test(trimmed)) {
    const translated = tr(trimmed)
    if (
      translated &&
      translated !== trimmed &&
      !translated.endsWith(`.${trimmed}`) &&
      !translated.startsWith('en-US.') &&
      !translated.startsWith('zh-CN.')
    ) {
      return translated
    }
  }
  return raw
}

function computeTextViewSearchRanges(
  markdown: string,
  query: string,
  options?: Parameters<typeof TextView.parse>[1],
  extensions?: Parameters<typeof TextView.parse>[2]
): TextViewRange[] {
  const needle = query.trim().toLowerCase()
  if (!needle || !markdown) return []
  try {
    const doc = TextView.parse(markdown, options, extensions)
    const plain = TextView.plainText(doc)
    const lower = plain.toLowerCase()
    const ranges: TextViewRange[] = []
    let idx = lower.indexOf(needle)
    while (idx !== -1) {
      ranges.push({ start: idx, end: idx + needle.length })
      idx = lower.indexOf(needle, idx + needle.length)
    }
    return ranges
  } catch {
    return []
  }
}

export function ThinkBlock(props: { block: ChatMessageBlock }) {
  const isThinking = () => props.block.status === 'streaming' || props.block.status === 'pending'
  const startedStreaming = isThinking()
  const expanded = signal(startedStreaming ? !thinkCollapsePreference() : false)
  const now = signal(Date.now())
  const smooth = useSmoothStreamingText(() => props.block.content, isThinking)
  let manualToggle = false
  let autoFoldTimer: ReturnType<typeof setTimeout> | null = null
  let tvRef: TextViewRef | null = null

  // Temporarily reveal collapsed thinking while an active search match targets this block,
  // without mutating the user's collapse preference (Q08).
  const activeSearchOccurrenceHere = () => {
    const q = chatSearchQuery().trim()
    if (!q) return -1
    const active = activeSearchMatches()[chatSearchActiveIndex()]
    if (!active || active.blockId !== props.block.id) return -1
    return active.occurrenceInBlock
  }
  const effectiveExpanded = () => expanded() || activeSearchOccurrenceHere() >= 0

  const searchRanges = () => {
    const q = chatSearchQuery().trim()
    if (!q || smooth.revealing()) return []
    return computeTextViewSearchRanges(props.block.content, q, THINK_FINAL_MD_OPTIONS)
  }

  const currentSearchMatch = (): number | null => {
    const occ = activeSearchOccurrenceHere()
    const ranges = searchRanges()
    if (occ < 0 || ranges.length === 0) return null
    return Math.min(occ, ranges.length - 1)
  }

  effect(() => {
    const idx = currentSearchMatch()
    const ranges = searchRanges()
    if (tvRef && idx !== null && ranges[idx]) {
      tvRef.revealRange(ranges[idx])
    }
  })

  effect(() => {
    if (!isThinking()) return
    queueMicrotask(() => now.set(Date.now()))
    const timer = setInterval(() => now.set(Date.now()), 500)
    return () => clearInterval(timer)
  })

  // Smoothly auto-fold live thinking once reasoning finishes & tail finishes gliding out,
  // unless the user manually toggled this ThinkBlock.
  effect(() => {
    if (!startedStreaming || manualToggle) return
    const stillActive = isThinking() || smooth.revealing()
    if (autoFoldTimer) {
      clearTimeout(autoFoldTimer)
      autoFoldTimer = null
    }
    if (!stillActive && expanded()) {
      autoFoldTimer = setTimeout(
        () => {
          if (!manualToggle) expanded.set(false)
        },
        reduceMotion() ? 0 : 280
      )
    }
  })

  cleanup(() => {
    if (autoFoldTimer) clearTimeout(autoFoldTimer)
  })

  const seconds = () => {
    if (isThinking()) {
      const start = props.block.timestamp ?? now()
      const elapsed = Math.max(props.block.durationMs ?? 0, now() - start)
      return Math.max(0, Math.floor(elapsed / 1000))
    }
    return Math.max(0, Math.floor((props.block.durationMs ?? 0) / 1000))
  }

  const headerText = () => {
    const sec = seconds()
    if (isThinking()) {
      return sec === 0
        ? tr('chat.messages.thinking')
        : tr('chat.features.thoughtForSecondsLoading', { seconds: sec })
    }
    if (sec === 0) return tr('chat.features.thoughtForLessThanOneSecond')
    return tr('chat.features.thoughtForSeconds', { seconds: sec })
  }

  return (
    <View class="w-full items-start">
      <Collapsible
        open={effectiveExpanded()}
        reveal
        class="w-full"
        content={
          <View class="w-full pl-2">
            <View
              testID={`think-block-content-${props.block.id}`}
              class="w-full pl-3 pt-1 pb-1.5 border-l border-border"
            >
              <TextView
                ref={(r) => {
                  tvRef = r
                }}
                markdown={smooth.text()}
                options={smooth.revealing() ? THINK_STREAMING_MD_OPTIONS : THINK_FINAL_MD_OPTIONS}
                searchMatches={searchRanges()}
                currentSearchMatch={currentSearchMatch()}
                selectable
                class="text-xs text-muted-foreground"
                styles={{ root: { fontSize: Math.round(12 * uiFontScale()) } }}
              />
            </View>
          </View>
        }
      >
        <BaseButton
          testID={`think-block-toggle-${props.block.id}`}
          onPress={() => {
            manualToggle = true
            const next = !expanded()
            expanded.set(next)
            setThinkCollapsePreference(!next)
          }}
          class="h-7 flex-row items-center gap-2 px-1.5 rounded-md transition-colors duration-150 hover:bg-accent self-start"
        >
          <If when={isThinking()}>
            <Spinner size={13} color={token('muted-foreground')} />
          </If>
          <If when={!isThinking()}>
            <Icon name="brain" size={14} color={token('muted-foreground')} />
          </If>
          <Text
            class="text-xs text-muted-foreground"
            style={{ fontSize: Math.round(12 * uiFontScale()) }}
          >
            {headerText()}
          </Text>
          <RotatingChevron expanded={effectiveExpanded()} />
        </BaseButton>
      </Collapsible>
    </View>
  )
}

export function ToolCallBlock(props: {
  block: ChatMessageBlock
  sessionId?: string
  messageId?: string
}) {
  const expanded = signal(false)
  const isError = () => props.block.status === 'error'
  const isUnconfirmed = () =>
    props.block.status === 'unconfirmed' ||
    Boolean(props.block.unconfirmed) ||
    Boolean(props.block.interaction?.unconfirmed)
  const isRunning = () => props.block.status === 'streaming' || props.block.status === 'pending'
  const summary = () => summarizeToolArgs(props.block.toolArgs)
  const failureLabel = () => {
    if (props.block.toolName === 'web_fetch' && props.block.toolResponse) {
      try {
        const status = JSON.parse(props.block.toolResponse)?.status
        if (Number.isInteger(status) && status >= 400) return `HTTP ${status}`
      } catch {
        // Transport errors can be plain text.
      }
    }
    return tr('toolCall.failed')
  }

  return (
    <View class="w-full items-start">
      <Collapsible
        open={expanded()}
        reveal
        class="w-full"
        content={
          <View class="w-full mt-1 mb-1 rounded-md border border-border bg-card p-2.5 gap-2">
            <If when={Boolean(props.block.toolArgs)}>
              <View class="gap-1">
                <Text class="text-xs font-medium text-muted-foreground">
                  {tr('toolCall.params')}
                </Text>
                <Text class="text-xs font-mono text-foreground">{props.block.toolArgs}</Text>
              </View>
            </If>
            <If when={Boolean(props.block.toolResponse)}>
              <View class="gap-1 pt-1.5 border-t border-border">
                <Text class="text-xs font-medium text-muted-foreground">
                  {tr('toolCall.responseData')}
                </Text>
                <Text class="text-xs font-mono text-muted-foreground">
                  {props.block.toolResponse}
                </Text>
              </View>
            </If>
          </View>
        }
      >
        <BaseButton
          testID={`tool-call-trigger-${props.block.id}`}
          onPress={() => expanded.update((v) => !v)}
          class="h-7 flex-row items-center gap-2 rounded-md border border-border bg-card px-2.5 transition-colors duration-150 hover:bg-accent self-start"
          style={{ maxWidth: 680 }}
        >
          <If when={!isError() && !isUnconfirmed() && isRunning()}>
            <Spinner size={13} color={token('muted-foreground')} />
          </If>
          <If when={isError() || isUnconfirmed() || !isRunning()}>
            <Icon
              name={
                isError() || isUnconfirmed()
                  ? 'circle-alert'
                  : resolveToolIcon(props.block.toolName)
              }
              size={14}
              color={
                isError()
                  ? token('destructive')
                  : isUnconfirmed()
                    ? token('warning')
                    : token('muted-foreground')
              }
            />
          </If>
          <Text class="text-xs font-medium text-card-foreground truncate" style={{ maxWidth: 280 }}>
            {formatToolDisplayName(props.block.toolName)}
          </Text>
          <If when={summary().length > 0}>
            <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 200 }}>
              {summary()}
            </Text>
          </If>
          <If when={isError()}>
            <Text class="text-xs text-destructive">{failureLabel()}</Text>
          </If>
          <If when={!isError() && isUnconfirmed()}>
            <Text testID={`tool-call-unconfirmed-${props.block.id}`} class="text-xs text-warning">
              {tr('chat.toolCall.unconfirmed')}
            </Text>
          </If>
          <If when={!isError() && !isUnconfirmed() && isRunning()}>
            <Text class="text-xs text-muted-foreground animate-pulse">
              {tr('toolCall.response')}
            </Text>
          </If>
          <If when={!isError() && !isUnconfirmed() && !isRunning()}>
            <Text class="text-xs text-muted-foreground">{tr('toolCall.end')}</Text>
          </If>
          <RotatingChevron expanded={expanded()} />
        </BaseButton>
      </Collapsible>

      <If when={props.sessionId && skillDraftId(props.block)}>
        {(draftId) => <SkillDraftReview sessionId={props.sessionId!} draftId={draftId()} />}
      </If>

      <If
        when={
          Boolean(props.block.htmlRender) &&
          props.block.status === 'success' &&
          Boolean(props.sessionId && props.messageId)
        }
      >
        <HtmlRenderToolView
          sessionId={props.sessionId!}
          messageId={props.messageId!}
          blockId={props.block.id}
          title={props.block.htmlRender!.title}
          height={props.block.htmlRender!.height}
          panelId={props.block.htmlRender!.panelId}
        />
      </If>

      <If when={Boolean(props.block.mcpResult?.app) && Boolean(props.sessionId && props.messageId)}>
        <McpToolAppEmbed
          descriptor={props.block.mcpResult!.app!}
          result={props.block.mcpResult!}
          conversationId={props.sessionId!}
          messageId={props.messageId!}
          blockId={props.block.id}
          toolArgs={props.block.toolArgs}
        />
      </If>
    </View>
  )
}

interface ActivityGroupData {
  key: string
  blocks: ChatMessageBlock[]
  reasoningCount: number
  toolCallCount: number
  durationMs: number
}

function ActivityGroupDisclosure(props: {
  group: ActivityGroupData
  sessionId?: string
  messageId?: string
}) {
  const expanded = signal(false)
  const hasActiveSearchMatch = () => {
    const q = chatSearchQuery().trim()
    if (!q) return false
    const active = activeSearchMatches()[chatSearchActiveIndex()]
    if (!active) return false
    return props.group.blocks.some((blk) => blk.id === active.blockId)
  }
  const effectiveExpanded = () => expanded() || hasActiveSearchMatch()
  const titleText = () => {
    const parts: string[] = []
    if (props.group.reasoningCount > 0) {
      parts.push(tr('chat.activityCollapse.reasoningCount', { count: props.group.reasoningCount }))
    }
    if (props.group.toolCallCount > 0) {
      parts.push(tr('chat.activityCollapse.toolCallCount', { count: props.group.toolCallCount }))
    }
    if (props.group.durationMs >= 1000) {
      parts.push(
        tr('chat.activityCollapse.workedFor', {
          duration: formatActivityDuration(props.group.durationMs)
        })
      )
    }
    return parts.join(' · ')
  }

  return (
    <View testID={`activity-group-${props.group.key}`} class="w-full items-start">
      <Collapsible
        open={effectiveExpanded()}
        reveal
        class="w-full"
        content={
          <View class="w-full mt-1 mb-1 pl-2 border-l border-border gap-1">
            <Each of={props.group.blocks} key={(blk) => blk.id}>
              {(blk) => (
                <View class="w-full">
                  <If when={blk().type === 'reasoning'}>
                    <ThinkBlock block={blk()} />
                  </If>
                  <If when={blk().type === 'tool_call'}>
                    <ToolCallBlock
                      block={blk()}
                      sessionId={props.sessionId}
                      messageId={props.messageId}
                    />
                  </If>
                </View>
              )}
            </Each>
          </View>
        }
      >
        <BaseButton
          testID="activity-group-toggle"
          onPress={() => expanded.update((v) => !v)}
          class="h-7 flex-row items-center gap-2 px-1 rounded-md transition-colors duration-150 hover:bg-accent self-start"
        >
          <Icon name="activity" size={14} color={token('muted-foreground')} />
          <Text class="text-xs text-muted-foreground">{titleText()}</Text>
          <RotatingChevron expanded={effectiveExpanded()} />
        </BaseButton>
      </Collapsible>
    </View>
  )
}

type RenderSegment =
  | { kind: 'block'; key: string; block: ChatMessageBlock }
  | { kind: 'activity-group'; key: string; group: ActivityGroupData }

function isCollapsibleActivityBlock(block: ChatMessageBlock): boolean {
  if (block.status === 'streaming' || block.status === 'pending') return false
  if (block.htmlRender || block.mcpResult || skillDraftId(block)) return false
  if (block.type === 'tool_call') return true
  if (block.type === 'reasoning' && block.content.trim().length > 0) return true
  return false
}

function buildRenderSegments(
  blocks: ChatMessageBlock[],
  messageUpdatedAt: number,
  isStreaming: boolean
): RenderSegment[] {
  if (isStreaming) {
    return blocks.map((block) => ({ kind: 'block', key: block.id, block }))
  }
  const segments: RenderSegment[] = []
  let buffer: ChatMessageBlock[] = []

  const flushBuffer = () => {
    if (buffer.length === 0) return
    if (buffer.length === 1) {
      segments.push({ kind: 'block', key: buffer[0].id, block: buffer[0] })
    } else {
      const firstTs = buffer[0].timestamp ?? messageUpdatedAt
      const lastTs = buffer[buffer.length - 1].timestamp ?? messageUpdatedAt
      const durationMs = Math.max(0, Math.max(lastTs, messageUpdatedAt) - firstTs)
      const reasoningCount = buffer.filter((b) => b.type === 'reasoning').length
      const toolCallCount = buffer.filter((b) => b.type === 'tool_call').length
      const key = `${buffer[0].id}-${buffer[buffer.length - 1].id}`
      segments.push({
        kind: 'activity-group',
        key,
        group: { key, blocks: [...buffer], reasoningCount, toolCallCount, durationMs }
      })
    }
    buffer = []
  }

  for (const blk of blocks) {
    if (isCollapsibleActivityBlock(blk)) {
      buffer.push(blk)
    } else {
      flushBuffer()
      segments.push({ kind: 'block', key: blk.id, block: blk })
    }
  }
  flushBuffer()
  return segments
}

function ContentBlock(props: {
  block: ChatMessageBlock
  isStreaming?: boolean
  renderCustomFence: (name: string, code: string) => JSX.Element
}) {
  const isBlockStreaming = () =>
    props.block.status === 'streaming' || Boolean(props.isStreaming && !props.block.status)
  const smooth = useSmoothStreamingText(() => props.block.content, isBlockStreaming)
  let tvRef: TextViewRef | null = null

  const activeOccurrenceInBlock = () => {
    const q = chatSearchQuery().trim()
    if (!q) return -1
    const active = activeSearchMatches()[chatSearchActiveIndex()]
    if (!active || active.blockId !== props.block.id) return -1
    return active.occurrenceInBlock
  }

  const searchRanges = () => {
    const q = chatSearchQuery().trim()
    if (!q || smooth.revealing()) return []
    return computeTextViewSearchRanges(
      props.block.content,
      q,
      FINAL_MD_OPTIONS,
      MARKDOWN_EXTENSIONS
    )
  }

  const currentSearchMatch = (): number | null => {
    const occ = activeOccurrenceInBlock()
    const ranges = searchRanges()
    if (occ < 0 || ranges.length === 0) return null
    return Math.min(occ, ranges.length - 1)
  }

  effect(() => {
    const idx = currentSearchMatch()
    const ranges = searchRanges()
    if (tvRef && idx !== null && ranges[idx]) {
      tvRef.revealRange(ranges[idx])
    }
  })

  return (
    <TextView
      ref={(r) => {
        tvRef = r
      }}
      markdown={smooth.text()}
      options={smooth.revealing() ? STREAMING_MD_OPTIONS : FINAL_MD_OPTIONS}
      extensions={MARKDOWN_EXTENSIONS}
      searchMatches={searchRanges()}
      currentSearchMatch={currentSearchMatch()}
      renderCustom={(node) =>
        props.renderCustomFence(node.name || 'mermaid', extractCustomFenceCode(node))
      }
      selectable
      onLinkPress={(ev) => {
        if (ev.url.startsWith('http://') || ev.url.startsWith('https://')) {
          void openUrl(ev.url)
        }
      }}
      class="text-sm text-foreground"
      styles={{ root: { fontSize: Math.round(14 * uiFontScale()) } }}
    />
  )
}

export function MessageBlockRenderer(props: {
  block: ChatMessageBlock
  sessionId?: string
  messageId?: string
  isStreaming?: boolean
  isAcp?: boolean
  onRetry?: () => void
}) {
  const renderCustomFence = (name: string, code: string) => {
    if (name === 'infographic') {
      const customInfo = infographicCustomRenderer()
      if (customInfo) return customInfo(code, props.block.id)
    }
    const customMermaid = mermaidCustomRenderer()
    if (name === 'mermaid' && customMermaid) {
      return customMermaid(code, props.block.id)
    }
    return (
      <View class="rounded-lg border border-border bg-muted p-3 gap-1.5 my-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="git-branch" size={14} color={token('muted-foreground')} />
          <Text class="text-xs font-medium text-muted-foreground">{name}</Text>
        </View>
        <Text class="text-xs font-mono text-foreground">{code}</Text>
      </View>
    )
  }

  const isActiveSearchBlock = () => {
    const q = chatSearchQuery().trim()
    if (!q) return false
    const active = activeSearchMatches()[chatSearchActiveIndex()]
    return Boolean(active && active.blockId === props.block.id)
  }

  const questionToolId = () => props.block.questionId ?? props.block.toolId ?? props.block.id
  const dockOwnsInterruptedQuestion = () => {
    const active = activeInterruptedQuestion()
    return Boolean(
      active && active.messageId === props.messageId && active.toolCallId === questionToolId()
    )
  }

  return (
    <View
      class={
        isActiveSearchBlock()
          ? 'w-full rounded-md border border-primary/50 bg-primary/5 px-1.5 py-0.5'
          : 'w-full'
      }
    >
      <If when={props.block.type === 'content'}>
        <ContentBlock
          block={props.block}
          isStreaming={props.isStreaming}
          renderCustomFence={renderCustomFence}
        />
      </If>

      <If when={props.block.type === 'reasoning' && props.block.content.trim().length > 0}>
        <ThinkBlock block={props.block} />
      </If>

      <If when={props.block.type === 'tool_call'}>
        <ToolCallBlock
          block={props.block}
          sessionId={props.sessionId}
          messageId={props.messageId}
        />
      </If>

      <If when={props.block.type === 'activity_group'}>
        <View class="w-full items-start gap-1">
          <Each of={props.block.activities ?? []}>
            {(act) => (
              <View class="flex-row items-center gap-1.5">
                <Icon name="check" size={12} color={token('muted-foreground')} />
                <Text class="text-xs text-muted-foreground">{act().label}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>

      <If
        when={
          (props.block.type === 'approval' ||
            (props.block.type === 'action' && props.block.actionType === 'tool_call_permission')) &&
          Boolean(props.sessionId && props.messageId)
        }
      >
        <If
          when={
            props.block.interaction?.needsUserAction !== false && props.block.status === 'pending'
          }
        >
          <View
            testID={`inline-permission-pending-${props.block.toolId ?? props.block.id}`}
            class="flex-row items-center gap-2 rounded-lg border border-warning/60 bg-warning-bg px-3 py-2 self-start"
            style={{ maxWidth: 680 }}
          >
            <Icon name="shield-alert" size={14} color={token('warning')} />
            <Text class="text-xs font-medium text-foreground">
              {tr('components.messageBlockPermissionRequest.title')}
              {props.block.toolName ? `: ${formatToolDisplayName(props.block.toolName)}` : ''}
            </Text>
            <If
              when={Boolean(
                formatPermissionDescription(
                  props.block.content,
                  props.block.toolName ?? '',
                  props.block.interaction?.permissionRequestRaw
                ).trim()
              )}
            >
              <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 320 }}>
                {formatPermissionDescription(
                  props.block.content,
                  props.block.toolName ?? '',
                  props.block.interaction?.permissionRequestRaw
                )}
              </Text>
            </If>
          </View>
        </If>
        <If
          when={
            props.block.interaction?.needsUserAction === false || props.block.status !== 'pending'
          }
        >
          <If when={isInteractionInterrupted(props.block)}>
            <View
              testID={`inline-permission-interrupted-${props.block.toolId ?? props.block.id}`}
              class="rounded-lg border border-warning/50 bg-warning-bg px-3 py-2 gap-1.5 self-start"
              style={{ maxWidth: 680 }}
            >
              <View class="flex-row items-center gap-2 flex-wrap">
                <Badge label={tr('chat.interaction.interrupted')} variant="warning" />
                <Text class="text-xs text-muted-foreground">
                  {formatInterruptedReason(
                    props.block.interaction?.interruptedReason,
                    'permission'
                  )}
                </Text>
                <If when={Boolean(props.block.toolName)}>
                  <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 220 }}>
                    {formatToolDisplayName(props.block.toolName)}
                  </Text>
                </If>
              </View>
              <If when={Boolean(props.onRetry) && props.block.interaction?.recoverable !== false}>
                <View class="flex-row items-center gap-1.5">
                  <Button
                    testID={`inline-permission-retry-${props.block.toolId ?? props.block.id}`}
                    variant="outline"
                    size="sm"
                    icon="refresh-cw"
                    disabled={isActiveStreaming()}
                    label={tr('common.retry')}
                    onPress={() => props.onRetry?.()}
                  />
                </View>
              </If>
            </View>
          </If>
          <If when={!isInteractionInterrupted(props.block)}>
            <View
              testID={`inline-permission-resolved-${props.block.toolId ?? props.block.id}`}
              class="flex-row items-center gap-2 rounded-lg border border-border bg-card px-3 py-1.5 self-start"
              style={{ maxWidth: 680 }}
            >
              <Icon
                name={props.block.status === 'success' ? 'shield-check' : 'shield-alert'}
                size={14}
                color={props.block.status === 'success' ? token('success') : token('destructive')}
              />
              <Text
                class={
                  props.block.status === 'success'
                    ? 'text-xs font-medium text-success'
                    : 'text-xs font-medium text-destructive'
                }
              >
                {acpScopeLabel(
                  props.block.interaction?.acpOptions
                    ? props.block.interaction.permissionResolution
                    : undefined
                ) ||
                  (props.block.status === 'success'
                    ? tr('components.messageBlockPermissionRequest.granted')
                    : tr('components.messageBlockPermissionRequest.denied'))}
              </Text>
              <If when={Boolean(props.block.toolName)}>
                <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 260 }}>
                  {props.block.toolName}
                </Text>
              </If>
            </View>
          </If>
        </If>
      </If>

      <If
        when={
          (props.block.type === 'question' ||
            (props.block.type === 'action' && props.block.actionType === 'question_request')) &&
          Boolean(props.sessionId && props.messageId)
        }
      >
        <If
          when={
            props.block.interaction?.needsUserAction !== false && props.block.status === 'pending'
          }
        >
          <View
            testID={`inline-question-pending-${props.block.questionId ?? props.block.toolId ?? props.block.id}`}
            class="flex-row items-center gap-2 rounded-lg border border-border bg-info-bg px-3 py-2 self-start"
            style={{ maxWidth: 680 }}
          >
            <Icon name="help-circle" size={14} color={token('primary')} />
            <Text class="text-xs font-medium text-foreground">
              {props.block.interaction?.questionHeader ||
                tr('components.messageBlockQuestionRequest.title')}
            </Text>
          </View>
        </If>
        <If
          when={
            props.block.interaction?.needsUserAction === false || props.block.status !== 'pending'
          }
        >
          <If when={isInteractionInterrupted(props.block)}>
            <View
              testID={`inline-question-interrupted-${questionToolId()}`}
              class="rounded-lg border border-warning/50 bg-warning-bg px-3 py-2 gap-1.5 self-start"
              style={{ maxWidth: 680 }}
            >
              <View class="flex-row items-center gap-2 flex-wrap">
                <Badge label={tr('chat.interaction.interrupted')} variant="warning" />
                <If when={!dockOwnsInterruptedQuestion()}>
                  <Text class="text-xs text-muted-foreground">
                    {formatInterruptedReason(
                      props.block.interaction?.interruptedReason,
                      'question'
                    )}
                  </Text>
                </If>
                <If
                  when={
                    dockOwnsInterruptedQuestion() &&
                    Boolean(props.block.interaction?.questionHeader)
                  }
                >
                  <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 320 }}>
                    {props.block.interaction!.questionHeader}
                  </Text>
                </If>
              </View>
              <If
                when={
                  !dockOwnsInterruptedQuestion() &&
                  Boolean(props.onRetry) &&
                  props.block.interaction?.recoverable !== false
                }
              >
                <View class="flex-row items-center gap-1.5">
                  <Button
                    testID={`inline-question-retry-${questionToolId()}`}
                    variant="outline"
                    size="sm"
                    icon="refresh-cw"
                    disabled={isActiveStreaming()}
                    label={tr('common.retry')}
                    onPress={() => props.onRetry?.()}
                  />
                </View>
              </If>
            </View>
          </If>
          <If when={!isInteractionInterrupted(props.block)}>
            <View
              testID={`inline-question-resolved-${props.block.questionId ?? props.block.toolId ?? props.block.id}`}
              class="rounded-lg border border-border bg-card px-3 py-2 gap-1 self-start"
              style={{ maxWidth: 680 }}
            >
              <If when={Boolean(props.block.interaction?.answerText)}>
                <View class="flex-row items-center gap-1.5">
                  <Icon name="check" size={13} color={token('muted-foreground')} />
                  <Text class="text-xs font-medium text-muted-foreground">
                    {tr('components.messageBlockQuestionRequest.answerLabel')}
                  </Text>
                </View>
                <Text class="text-xs text-foreground">{props.block.interaction!.answerText}</Text>
              </If>
              <If when={!props.block.interaction?.answerText}>
                <Badge
                  label={tr('components.messageBlockQuestionRequest.rejected')}
                  variant="outline"
                />
              </If>
            </View>
          </If>
        </If>
      </If>

      <If when={props.block.type === 'action' && props.block.actionType === 'rate_limit'}>
        <RetryActionBlock block={props.block} />
      </If>

      <If when={props.block.type === 'action' && props.block.actionType === 'output_truncated'}>
        <OutputTruncatedNotice
          messageId={props.messageId}
          id={props.block.id}
          stopReason={props.block.truncationInfo?.stopReason ?? props.block.interaction?.stopReason}
          canContinue={
            props.block.truncationInfo?.canContinue ?? props.block.interaction?.canContinue ?? true
          }
        />
      </If>

      <If when={props.block.type === 'image'}>
        <View class="rounded-lg overflow-hidden border border-border self-start my-1">
          <If when={resolveSafeMediaSrc(props.block.mediaUri)}>
            {(src) => <Image src={src()} style={{ width: 280, height: 180 }} />}
          </If>
          <If when={!resolveSafeMediaSrc(props.block.mediaUri)}>
            <View class="p-3 bg-muted flex-row items-center gap-2">
              <Icon name="image" size={16} color={token('muted-foreground')} />
              <Text class="text-xs text-muted-foreground">{props.block.content}</Text>
            </View>
          </If>
        </View>
      </If>

      <If when={props.block.type === 'audio'}>
        <AudioMessageBlock uri={props.block.mediaUri} label={props.block.content} />
      </If>

      <If when={props.block.type === 'video'}>
        <VideoMessageBlock uri={props.block.mediaUri} label={props.block.content} />
      </If>

      <If when={props.block.type === 'error' || props.block.type === 'guard_stop'}>
        <View class="gap-1.5">
          <InlineError message={formatLocalizedErrorMessage(props.block.content)} />
          <View class="flex-row items-center gap-1.5">
            <If when={Boolean(props.onRetry)}>
              <Button
                testID={`error-retry-btn-${props.block.id}`}
                variant="outline"
                size="sm"
                icon="refresh-cw"
                disabled={isActiveStreaming()}
                label={tr('thread.toolbar.retry')}
                onPress={() => props.onRetry?.()}
              />
            </If>
            <If when={Boolean(props.isAcp)}>
              <Button
                variant="ghost"
                size="sm"
                icon="settings"
                label={tr('chat.acp.checkConfig')}
                onPress={() => openSettingsSection('acp')}
              />
            </If>
          </View>
        </View>
      </If>
    </View>
  )
}

function OutputTruncatedNotice(props: {
  messageId?: string
  id: string
  stopReason?: string
  canContinue?: boolean
}) {
  const continuing = signal(false)

  const noticeText = () => {
    if (props.stopReason === 'max_tokens') {
      return tr('chat.outputTruncated.maxTokens')
    }
    if (props.stopReason === 'max_turn_requests') {
      return tr('chat.outputTruncated.maxTurnRequests')
    }
    return tr('chat.outputTruncated.generic')
  }

  const canContinue = () => {
    const sid = activeSessionId()
    return Boolean(
      sid &&
        props.messageId &&
        props.canContinue !== false &&
        messagesBySession()[sid]?.at(-1)?.id === props.messageId
    )
  }
  const handleContinue = async () => {
    if (!canContinue() || continuing() || isActiveStreaming()) return
    continuing.set(true)
    try {
      await sendChatMessage(tr('chat.guardStop.continueMessage'))
    } finally {
      continuing.set(false)
    }
  }

  return (
    <View
      testID={`output-truncated-action-${props.id}`}
      class="flex-row items-center gap-2 rounded-lg border border-warning/40 bg-warning-bg px-3 py-1.5 self-start mt-1"
      style={{ maxWidth: 680 }}
    >
      <Icon name="circle-alert" size={14} color={token('warning')} />
      <Text class="text-xs text-foreground">{noticeText()}</Text>
      <If when={canContinue()}>
        <Button
          testID={`output-truncated-continue-${props.id}`}
          variant="outline"
          size="sm"
          label={tr('chat.outputTruncated.continue')}
          disabled={isActiveStreaming() || continuing()}
          loading={continuing()}
          onPress={() => void handleContinue()}
        />
      </If>
    </View>
  )
}

function RetryActionBlock(props: { block: ChatMessageBlock }) {
  const now = signal(Date.now())
  const isRunning = () => props.block.status === 'streaming' || props.block.status === 'pending'

  effect(() => {
    if (!isRunning()) return
    queueMicrotask(() => now.set(Date.now()))
    const timer = setInterval(() => now.set(Date.now()), 500)
    return () => clearInterval(timer)
  })

  const label = () => {
    const retry = props.block.retryInfo
    if (retry && typeof retry.attempt === 'number') {
      const attemptPart =
        typeof retry.maxAttempts === 'number' && retry.maxAttempts > 0
          ? ` (${retry.attempt}/${retry.maxAttempts})`
          : ` (#${retry.attempt})`
      const remainingSec =
        typeof retry.retryAtMs === 'number'
          ? Math.max(0, Math.ceil((retry.retryAtMs - now()) / 1000))
          : 0
      const waitPart =
        remainingSec > 0 ? ` · ${remainingSec}${tr('chat.messages.rateLimitSeconds')}` : ''
      const base =
        retry.kind === 'rate_limit'
          ? tr('chat.messages.rateLimitTitle')
          : tr('chat.acpExtensions.retry')
      return `${base}${attemptPart}${waitPart}`
    }
    const start = props.block.timestamp ?? now()
    const sec = Math.max(0, Math.floor(Math.max(0, now() - start) / 1000))
    return tr('chat.messages.rateLimitCompactLoading', { seconds: sec })
  }

  const reason = () => (props.block.retryInfo?.reason ?? props.block.content ?? '').trim()

  return (
    <View
      testID={`retry-action-${props.block.id}`}
      class="flex-row items-center gap-2 py-0.5 self-start"
      style={{ maxWidth: 680 }}
    >
      <If when={isRunning()}>
        <Spinner size={13} color={token('muted-foreground')} />
      </If>
      <If when={!isRunning()}>
        <Icon name="refresh-cw" size={13} color={token('muted-foreground')} />
      </If>
      <Text class="text-xs text-muted-foreground">{label()}</Text>
      <If when={reason().length > 0}>
        <Text class="text-xs text-muted-foreground truncate" style={{ maxWidth: 320 }}>
          {reason()}
        </Text>
      </If>
    </View>
  )
}

export function MessageCard(props: { message: ChatMessageItem }) {
  const editingUser = signal(false)
  const editDraft = signal('')
  const editInlineItems = signal<NonNullable<ChatMessageItem['inlineItems']>>([])
  const editSaving = signal(false)
  const deleteConfirmOpen = signal(false)
  const deleteBusy = signal(false)

  const variants = () => props.message.variants ?? [props.message]
  const activeVariantIndex = () => {
    const list = variants()
    if (list.length <= 1) return 0
    const saved = selectedVariantByMessageId()[props.message.id]
    if (typeof saved === 'number' && saved >= 0 && saved < list.length) return saved
    return list.length - 1
  }
  const activeMsg = () => variants()[activeVariantIndex()] ?? props.message

  const copyText = () => {
    const msg = activeMsg()
    const contentText = msg.blocks
      .filter((b) => b.type === 'content')
      .map((b) => b.content)
      .join('\n')
    if (!copyWithCotEnabled()) return contentText
    const thinkingText = msg.blocks
      .filter((b) => b.type === 'reasoning' && b.content.trim().length > 0)
      .map((b) => `<think>\n${b.content.trim()}\n</think>`)
      .join('\n\n')
    return thinkingText ? `${thinkingText}\n\n${contentText}` : contentText
  }

  const userPlainText = () =>
    props.message.blocks
      .filter((b) => b.type === 'content')
      .map((b) => b.content)
      .join('\n')

  const assistantSegments = () => {
    const msg = activeMsg()
    return buildRenderSegments(msg.blocks, msg.updatedAt ?? msg.createdAt, Boolean(msg.isStreaming))
  }

  const hasPendingInteraction = () => {
    const msg = activeMsg()
    const active = activePendingInteraction()
    if (active && active.messageId === msg.id) return true
    return msg.blocks.some(
      (b) =>
        (b.type === 'approval' ||
          b.type === 'question' ||
          (b.type === 'action' &&
            (b.actionType === 'tool_call_permission' || b.actionType === 'question_request'))) &&
        b.status === 'pending' &&
        b.interaction?.needsUserAction !== false
    )
  }

  const showFallbackErrorNotice = () => shouldRenderAssistantErrorFallback(activeMsg())

  const isAcpMessage = () => {
    const msg = activeMsg()
    if (msg.providerId === 'acp') return true
    if (msg.agentId && agents().some((a) => a.id === msg.agentId && a.type === 'acp')) return true
    return false
  }

  const resolvedAssistantName = () => {
    const msg = activeMsg()
    return resolveAgentOrModelDisplayName({
      agentId: msg.agentId,
      providerId: msg.providerId,
      modelId: msg.modelId
    })
  }

  const sessionRefs = () =>
    (editingUser() ? editInlineItems() : (props.message.inlineItems ?? [])).filter(
      (item): item is Extract<typeof item, { type: 'session' }> => item.type === 'session'
    )

  // Mirror Electron MessageItemUser.vue: show "未读" while waiting to be read by the active loop,
  // transition to "已读" when readAt is stamped, and auto-fade 1500ms after readAt.
  const READ_RECEIPT_VISIBLE_MS = 1500
  const userReceiptState = signal<'unread' | 'read' | null>(null)
  let userReceiptTimer: ReturnType<typeof setTimeout> | null = null

  effect(() => {
    if (userReceiptTimer) {
      clearTimeout(userReceiptTimer)
      userReceiptTimer = null
    }
    const msg = props.message
    const receipt = msg.role === 'user' ? msg.inputReceipt : undefined
    if (!receipt || msg.status === 'error') {
      queueMicrotask(() => userReceiptState.set(null))
      return
    }
    if (receipt.readAt === null || receipt.readAt === undefined) {
      queueMicrotask(() => userReceiptState.set('unread'))
      return
    }
    const remaining = receipt.readAt + READ_RECEIPT_VISIBLE_MS - Date.now()
    if (remaining <= 0) {
      queueMicrotask(() => userReceiptState.set(null))
      return
    }
    queueMicrotask(() => userReceiptState.set('read'))
    userReceiptTimer = setTimeout(() => {
      userReceiptState.set(null)
      userReceiptTimer = null
    }, remaining)
  })

  cleanup(() => {
    if (userReceiptTimer) {
      clearTimeout(userReceiptTimer)
      userReceiptTimer = null
    }
  })

  const userReceiptLabel = () => {
    const receipt = props.message.inputReceipt
    if (receipt?.delivery) {
      return tr(`chat.acpExtensions.steer_${receipt.delivery}` as never)
    }
    const st = userReceiptState()
    if (!st) return null
    return st === 'read' ? tr('chat.messageReceipt.read') : tr('chat.messageReceipt.unread')
  }

  const stepVariant = (delta: 1 | -1) => {
    const list = variants()
    if (list.length <= 1) return
    const next = Math.max(0, Math.min(list.length - 1, activeVariantIndex() + delta))
    selectedVariantByMessageId.update((map) => ({ ...map, [props.message.id]: next }))
  }

  return (
    <View testID={`message-${props.message.id}`} class="w-full group">
      <If when={props.message.role === 'user'}>
        <View
          testID={`message-user-${props.message.id}`}
          class="w-full flex-row-reverse items-start gap-2.5 pt-4 pb-1"
        >
          <View class="h-6 w-6 rounded-md bg-muted items-center justify-center shrink-0 mt-0.5">
            <Icon name="user" size={14} color={token('muted-foreground')} />
          </View>
          <View class="flex-1 items-end gap-1">
            <View class="flex-row items-center gap-2">
              <If when={userReceiptLabel()}>
                {(label) => (
                  <Text
                    testID={`user-message-receipt-${props.message.id}`}
                    class="text-xs text-muted-foreground"
                  >
                    {label()}
                  </Text>
                )}
              </If>
              <Text class="text-xs text-muted-foreground">
                {formatMessageTime(props.message.createdAt)}
              </Text>
            </View>

            <If when={!editingUser()}>
              <View class="rounded-xl bg-muted px-3.5 py-2.5 gap-1.5" style={{ maxWidth: 620 }}>
                <If when={sessionRefs().length > 0}>
                  <View class="flex-row flex-wrap gap-1">
                    <Each of={sessionRefs()}>
                      {(refItem) => (
                        <BaseButton
                          onPress={() => {
                            selectSession(refItem().sessionId)
                            void loadSessionMessages(refItem().sessionId)
                          }}
                          class="flex-row items-center gap-1 rounded-md border border-primary/30 bg-primary/10 px-2 py-0.5 hover:bg-primary/20"
                        >
                          <Icon name="message-square" size={11} color={token('primary')} />
                          <Text class="text-xs text-primary">
                            {refItem().title || refItem().sessionId}
                          </Text>
                        </BaseButton>
                      )}
                    </Each>
                  </View>
                </If>
                <Each of={props.message.blocks} key={(blk) => blk.id}>
                  {(blk) => (
                    <MessageBlockRenderer
                      block={blk()}
                      sessionId={props.message.sessionId}
                      messageId={props.message.id}
                    />
                  )}
                </Each>
              </View>

              {/* User message hover/focus toolbar (C03, C07, C08) */}
              <View class="h-6 flex-row items-center gap-0.5 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity duration-150">
                <BaseButton
                  testID={`user-copy-btn-${props.message.id}`}
                  accessibilityLabel={tr('thread.toolbar.copy')}
                  onPress={() => {
                    void Clipboard.writeText(userPlainText())
                    pushToast({
                      title: tr('common.copySuccess'),
                      tone: 'success',
                      durationMs: 1400
                    })
                  }}
                  class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent"
                >
                  <Icon name="copy" size={13} color={token('muted-foreground')} />
                </BaseButton>
                <If when={!isActiveStreaming()}>
                  <BaseButton
                    testID={`user-edit-btn-${props.message.id}`}
                    accessibilityLabel={tr('thread.toolbar.edit')}
                    onPress={() => {
                      editDraft.set(props.message.userText ?? userPlainText())
                      editInlineItems.set(props.message.inlineItems ?? [])
                      editingUser.set(true)
                    }}
                    class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent"
                  >
                    <Icon name="pencil" size={13} color={token('muted-foreground')} />
                  </BaseButton>
                  <BaseButton
                    testID={`user-delete-btn-${props.message.id}`}
                    accessibilityLabel="Delete message"
                    onPress={() => deleteConfirmOpen.set(true)}
                    class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent"
                  >
                    <Icon name="trash-2" size={13} color={token('muted-foreground')} />
                  </BaseButton>
                </If>
              </View>
            </If>

            <If when={editingUser()}>
              <View
                class="w-full rounded-xl border border-primary/50 bg-card p-3 gap-2"
                style={{ maxWidth: 620 }}
              >
                <If when={sessionRefs().length > 0}>
                  <View class="flex-row flex-wrap gap-1.5">
                    <Each of={sessionRefs()}>
                      {(refItem, index) => (
                        <BaseButton
                          testID={`user-edit-remove-ref-${props.message.id}-${index()}`}
                          accessibilityLabel={`${tr('chat.pendingInput.remove')} @${refItem().title || refItem().sessionId}`}
                          disabled={editSaving()}
                          onPress={() => {
                            const removed = refItem()
                            editInlineItems.set(
                              editInlineItems().filter((item) => item !== removed)
                            )
                          }}
                          class="flex-row items-center gap-1.5 rounded-lg border border-primary/30 bg-primary/10 px-2 py-1 hover:bg-primary/20"
                        >
                          <Icon name="message-square" size={12} color={token('primary')} />
                          <Text class="text-xs text-primary truncate" style={{ maxWidth: 220 }}>
                            {refItem().title || refItem().sessionId}
                          </Text>
                          <Icon name="x" size={12} color={token('primary')} />
                        </BaseButton>
                      )}
                    </Each>
                  </View>
                </If>
                <TextArea
                  testID={`user-edit-textarea-${props.message.id}`}
                  value={editDraft()}
                  minHeight={64}
                  onChange={(v) => editDraft.set(v)}
                />
                <View class="flex-row items-center justify-end gap-1.5">
                  <Button
                    testID={`user-edit-cancel-${props.message.id}`}
                    variant="outline"
                    size="sm"
                    label={tr('common.cancel')}
                    disabled={editSaving()}
                    onPress={() => editingUser.set(false)}
                  />
                  <Button
                    testID={`user-edit-save-${props.message.id}`}
                    variant="primary"
                    size="sm"
                    label={tr('common.save')}
                    loading={editSaving()}
                    disabled={!editDraft().trim() && !props.message.hasAttachments}
                    onPress={() => {
                      editSaving.set(true)
                      void editAndResubmitUserMessage(
                        props.message.sessionId,
                        props.message.id,
                        editDraft(),
                        editInlineItems()
                      ).then((saved) => {
                        editSaving.set(false)
                        if (saved) editingUser.set(false)
                      })
                    }}
                  />
                </View>
              </View>
            </If>
          </View>
        </View>
      </If>

      <If when={props.message.role !== 'user'}>
        <View
          testID={`message-assistant-${activeMsg().id}`}
          class="w-full flex-row items-start gap-2.5 pt-4 pb-2"
        >
          <ProviderIcon
            providerId={activeMsg().providerId}
            modelId={activeMsg().modelId}
            size={18}
            class="rounded-sm shrink-0 mt-0.5"
          />

          <View class="flex-1 gap-1.5">
            <View class="flex-row items-center gap-2">
              <Text
                class="text-xs font-semibold text-foreground"
                style={{ fontSize: Math.round(12 * uiFontScale()) }}
              >
                {resolvedAssistantName()}
              </Text>
              <Text
                class="text-xs text-muted-foreground"
                style={{ fontSize: Math.round(11 * uiFontScale()) }}
              >
                {formatMessageTime(activeMsg().createdAt)}
              </Text>
            </View>

            <View class="w-full gap-1.5">
              <Each of={assistantSegments()} key={(seg) => seg.key}>
                {(seg) => (
                  <View class="w-full">
                    <If when={seg().kind === 'activity-group'}>
                      <ActivityGroupDisclosure
                        group={
                          (seg() as { kind: 'activity-group'; group: ActivityGroupData }).group
                        }
                        sessionId={activeMsg().sessionId}
                        messageId={activeMsg().id}
                      />
                    </If>
                    <If when={seg().kind === 'block'}>
                      <MessageBlockRenderer
                        block={(seg() as { kind: 'block'; block: ChatMessageBlock }).block}
                        sessionId={activeMsg().sessionId}
                        messageId={activeMsg().id}
                        isStreaming={activeMsg().isStreaming}
                        isAcp={isAcpMessage()}
                        onRetry={() =>
                          void retryAssistantMessage(activeMsg().sessionId, activeMsg().id)
                        }
                      />
                    </If>
                  </View>
                )}
              </Each>

              <If
                when={
                  Boolean(activeMsg().truncated) &&
                  !activeMsg().isStreaming &&
                  !activeMsg().blocks.some(
                    (b) => b.type === 'action' && b.actionType === 'output_truncated'
                  )
                }
              >
                <OutputTruncatedNotice
                  messageId={activeMsg().id}
                  id={`${activeMsg().id}-meta`}
                  stopReason={activeMsg().stopReason}
                  canContinue
                />
              </If>

              <If when={showFallbackErrorNotice()}>
                <View testID={`message-error-fallback-${activeMsg().id}`} class="gap-1.5">
                  <InlineError message={tr('common.error.sessionInterrupted')} />
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      testID={`error-retry-btn-${activeMsg().id}-fallback`}
                      variant="outline"
                      size="sm"
                      icon="refresh-cw"
                      disabled={isActiveStreaming()}
                      label={tr('thread.toolbar.retry')}
                      onPress={() =>
                        void retryAssistantMessage(activeMsg().sessionId, activeMsg().id)
                      }
                    />
                    <If when={isAcpMessage()}>
                      <Button
                        variant="ghost"
                        size="sm"
                        icon="settings"
                        label={tr('chat.acp.checkConfig')}
                        onPress={() => openSettingsSection('acp')}
                      />
                    </If>
                  </View>
                </View>
              </If>

              <If when={Boolean(activeMsg().isStreaming) && !hasPendingInteraction()}>
                <View testID="message-streaming-indicator" class="py-0.5">
                  <ActivitySweepBar />
                </View>
              </If>
            </View>

            {/* Assistant hover/focus toolbar: Variant switcher, Copy (respects CoT pref), Retry, Fork, Trace, Quote, Delete */}
            <If when={!activeMsg().isStreaming}>
              <View class="h-6 flex-row items-center gap-0.5 pt-0.5 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity duration-150">
                <If when={variants().length > 1}>
                  <View class="flex-row items-center gap-0.5 mr-1">
                    <BaseButton
                      testID={`variant-prev-${props.message.id}`}
                      accessibilityLabel={tr('thread.toolbar.previousVariant')}
                      disabled={activeVariantIndex() <= 0}
                      onPress={() => stepVariant(-1)}
                      class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent disabled:opacity-40"
                    >
                      <Icon name="chevron-left" size={13} color={token('muted-foreground')} />
                    </BaseButton>
                    <Text class="text-xs text-muted-foreground px-0.5">
                      {activeVariantIndex() + 1}/{variants().length}
                    </Text>
                    <BaseButton
                      testID={`variant-next-${props.message.id}`}
                      accessibilityLabel={tr('thread.toolbar.nextVariant')}
                      disabled={activeVariantIndex() >= variants().length - 1}
                      onPress={() => stepVariant(1)}
                      class="h-6 w-6 rounded-md items-center justify-center hover:bg-accent disabled:opacity-40"
                    >
                      <Icon name="chevron-right" size={13} color={token('muted-foreground')} />
                    </BaseButton>
                  </View>
                </If>

                <If when={copyText().length > 0}>
                  <BaseButton
                    accessibilityLabel={tr('thread.toolbar.copy')}
                    onPress={() => {
                      void Clipboard.writeText(copyText())
                      pushToast({
                        title: tr('common.copySuccess'),
                        tone: 'success',
                        durationMs: 1600
                      })
                    }}
                    class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                  >
                    <Icon name="copy" size={13} color={token('muted-foreground')} />
                  </BaseButton>
                </If>

                <BaseButton
                  testID={`assistant-retry-btn-${activeMsg().id}`}
                  accessibilityLabel={tr('thread.toolbar.retry')}
                  disabled={isActiveStreaming()}
                  onPress={() => void retryAssistantMessage(activeMsg().sessionId, activeMsg().id)}
                  class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent disabled:opacity-40"
                >
                  <Icon name="refresh-cw" size={13} color={token('muted-foreground')} />
                </BaseButton>

                <BaseButton
                  testID={`assistant-fork-btn-${activeMsg().id}`}
                  accessibilityLabel={tr('thread.toolbar.fork')}
                  disabled={isActiveStreaming()}
                  onPress={() => void forkFromMessage(activeMsg().sessionId, activeMsg().id)}
                  class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent disabled:opacity-40"
                >
                  <Icon name="git-branch" size={13} color={token('muted-foreground')} />
                </BaseButton>

                <If when={traceDebugEnabled() || (activeMsg().traceCount ?? 0) > 0}>
                  <BaseButton
                    testID={`assistant-trace-btn-${activeMsg().id}`}
                    accessibilityLabel="Inspect execution trace"
                    onPress={() => void openMessageTraceDialog(activeMsg().id)}
                    class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                  >
                    <Icon name="activity" size={13} color={token('muted-foreground')} />
                  </BaseButton>
                </If>

                <BaseButton
                  testID={`assistant-memory-impact-btn-${activeMsg().id}`}
                  accessibilityLabel={tr('routes.settings-memory')}
                  onPress={() => void openMessageMemoryImpact(activeMsg().id, activeMsg().agentId)}
                  class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                >
                  <Icon name="brain" size={13} color={token('muted-foreground')} />
                </BaseButton>

                <If when={copyText().length > 0}>
                  <BaseButton
                    accessibilityLabel="Quote"
                    onPress={() => quoteToComposer(`> ${copyText().slice(0, 200)}\n\n`)}
                    class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                  >
                    <Icon name="corner-up-left" size={13} color={token('muted-foreground')} />
                  </BaseButton>
                </If>

                <BaseButton
                  testID={`assistant-delete-btn-${activeMsg().id}`}
                  accessibilityLabel="Delete message"
                  disabled={isActiveStreaming()}
                  onPress={() => deleteConfirmOpen.set(true)}
                  class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent disabled:opacity-40"
                >
                  <Icon name="trash-2" size={13} color={token('muted-foreground')} />
                </BaseButton>
              </View>
            </If>
          </View>
        </View>
      </If>

      <ConfirmDialog
        open={deleteConfirmOpen()}
        testID="delete-message-confirm-dialog"
        title={tr('dialog.deleteMessage.title')}
        description={tr('dialog.deleteMessage.description')}
        confirmLabel={tr('dialog.deleteMessage.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={deleteBusy()}
        onConfirm={() => {
          const target = activeMsg()
          if (deleteBusy()) return
          deleteBusy.set(true)
          void deleteMessagesFrom(target.sessionId, target.id).finally(() => {
            deleteBusy.set(false)
            deleteConfirmOpen.set(false)
          })
        }}
        onCancel={() => {
          if (!deleteBusy()) deleteConfirmOpen.set(false)
        }}
      />
    </View>
  )
}
