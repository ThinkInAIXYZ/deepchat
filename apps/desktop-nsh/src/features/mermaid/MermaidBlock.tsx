import {
  cleanup,
  Clipboard,
  computed,
  effect,
  Image,
  Scroll,
  signal,
  Text,
  View,
  WebView
} from 'nsh'
import { Window } from 'nsh/desktop'
import { coreStatus, createFileClient, registerSandboxHtmlView, SandboxServer } from '../../api'
import { isDarkAppearance } from '../../stores/app'
import {
  Badge,
  Button,
  dismissToastsForWindow,
  Icon,
  pushToast,
  registerToastWindowOpenState,
  setActiveToastWindow,
  ToastViewport,
  tr
} from '../../ui'
import {
  buildInfographicHtml,
  buildInteractiveMermaidHtml,
  decodeMermaidSvgMarkup,
  renderMermaidDiagram
} from './mermaidPipeline'

const interactivePreviewOpen = signal(false)
const interactivePreviewTitle = signal('')
const interactivePreviewHtml = signal('')

export function openInteractiveArtifactPreview(title: string, html: string): void {
  interactivePreviewTitle.set(title)
  interactivePreviewHtml.set(html)
  interactivePreviewOpen.set(true)
  setActiveToastWindow('artifact-preview')
  queueMicrotask(() => {
    try {
      Window.get('artifact-preview')?.focus()
    } catch {
      // ignore in headless/test environments
    }
  })
}

async function handleArtifactPreviewMessage(rawData: string): Promise<void> {
  try {
    const parsed = JSON.parse(rawData) as {
      type?: string
      text?: string
      svg?: string
      dataUrl?: string
    }
    if (parsed.type === 'copy-text' || parsed.type === 'copy-svg') {
      const value = parsed.type === 'copy-svg' ? (parsed.svg ?? parsed.text) : parsed.text
      if (value) {
        await Clipboard.writeText(value)
        pushToast({
          title: tr('common.copySuccess'),
          tone: 'success',
          durationMs: 2000,
          windowId: 'artifact-preview'
        })
      }
      return
    }
    if (parsed.type === 'export-png' && typeof parsed.dataUrl === 'string' && parsed.dataUrl) {
      if (coreStatus().state === 'ready') {
        const res = await createFileClient().saveImage({
          source: parsed.dataUrl,
          mimeType: 'image/png',
          suggestedName: 'mermaid-diagram.png'
        })
        if (!res.canceled && res.path) {
          pushToast({
            title: tr('common.saved'),
            description: res.path,
            tone: 'success',
            durationMs: 2500,
            windowId: 'artifact-preview'
          })
        }
      }
    }
  } catch (err) {
    pushToast({
      title: tr('common.copyFailed'),
      description: err instanceof Error ? err.message : String(err),
      tone: 'error',
      durationMs: 3000,
      windowId: 'artifact-preview'
    })
  }
}

export function InteractiveArtifactPreviewWindow() {
  const viewId = `artifact-win-${Math.random().toString(36).slice(2, 8)}`
  registerToastWindowOpenState('artifact-preview', () => interactivePreviewOpen())

  let prevOpen = interactivePreviewOpen()
  effect(() => {
    const open = interactivePreviewOpen()
    if (open === prevOpen) return
    prevOpen = open
    queueMicrotask(() => {
      if (open) {
        setActiveToastWindow('artifact-preview')
      } else {
        dismissToastsForWindow('artifact-preview')
      }
    })
  })

  cleanup(() => {
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore
    }
  })

  const sandboxInfo = computed(() => {
    const html = interactivePreviewHtml()
    if (!interactivePreviewOpen() || !html) return null
    return registerSandboxHtmlView(
      viewId,
      html,
      "default-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
    )
  })

  return (
    <Window
      id="artifact-preview"
      title={interactivePreviewTitle() || tr('artifacts.preview')}
      open={interactivePreviewOpen()}
      defaultSize={{ width: 860, height: 640 }}
      onFocusChange={(e) => {
        if (e.focused) setActiveToastWindow('artifact-preview')
      }}
      onOpenChange={(ev) => interactivePreviewOpen.set(ev.open)}
    >
      <View class="flex-1 bg-background">
        <If when={sandboxInfo()}>
          {(info) => (
            <WebView
              testID="artifact-preview-webview"
              src={info().url}
              allowOrigin={info().origin}
              incognito
              class="flex-1"
              onMessage={(ev) => void handleArtifactPreviewMessage(ev.data)}
            />
          )}
        </If>
        <ToastViewport windowId="artifact-preview" />
      </View>
    </Window>
  )
}

export function MermaidBlock(props: { code: string; blockId: string }) {
  const showSource = signal(false)
  const zoom = signal(1)
  const rendered = computed(() => renderMermaidDiagram(props.code, isDarkAppearance()))

  const copyContent = async () => {
    try {
      const res = rendered()
      const svgText = !showSource() && res.supported ? decodeMermaidSvgMarkup(res.dataUri) : ''
      await Clipboard.writeText(svgText || props.code)
      pushToast({
        title: tr('common.copySuccess'),
        tone: 'success',
        durationMs: 2000
      })
    } catch (err) {
      pushToast({
        title: tr('common.copyFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error',
        durationMs: 3000
      })
    }
  }

  const openExpandedPreview = () => {
    openInteractiveArtifactPreview(
      `Mermaid · ${tr('artifacts.preview')}`,
      buildInteractiveMermaidHtml(props.code, isDarkAppearance(), {
        preview: tr('common.preview'),
        source: tr('common.source'),
        copy: tr('common.copy'),
        exportPng: tr('common.export'),
        zoomIn: tr('common.zoomIn'),
        zoomOut: tr('common.zoomOut'),
        resetZoom: tr('common.resetZoom')
      })
    )
  }

  return (
    <View
      testID={`mermaid-block-${props.blockId}`}
      class="rounded-xl border border-border bg-card p-3 gap-2 my-2"
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="git-branch" size={14} />
          <Text class="text-xs font-medium text-foreground">Mermaid</Text>
          <Badge
            label={
              rendered().supported
                ? `${rendered().nodeCount} · ${rendered().edgeCount}`
                : tr('common.source')
            }
            variant="secondary"
          />
        </View>
        <View class="flex-row items-center gap-1">
          <If when={!showSource() && rendered().supported}>
            <Button
              variant="ghost"
              size="sm"
              icon="minus"
              accessibilityLabel={tr('common.zoomOut')}
              onPress={() => zoom.update((z) => Math.max(0.5, Number((z - 0.2).toFixed(2))))}
            />
            <Button
              variant="ghost"
              size="sm"
              icon="rotate-ccw"
              accessibilityLabel={tr('common.resetZoom')}
              onPress={() => zoom.set(1)}
            />
            <Button
              variant="ghost"
              size="sm"
              icon="plus"
              accessibilityLabel={tr('common.zoomIn')}
              onPress={() => zoom.update((z) => Math.min(2.5, Number((z + 0.2).toFixed(2))))}
            />
          </If>
          <Button
            testID={`mermaid-copy-btn-${props.blockId}`}
            variant="ghost"
            size="sm"
            icon="copy"
            label={tr('common.copy')}
            onPress={() => void copyContent()}
          />
          <Button
            testID={`mermaid-source-toggle-${props.blockId}`}
            variant="ghost"
            size="sm"
            icon={showSource() ? 'eye' : 'code'}
            label={showSource() ? tr('common.preview') : tr('common.source')}
            onPress={() => showSource.update((v) => !v)}
          />
          <Button
            testID={`mermaid-expand-btn-${props.blockId}`}
            variant="outline"
            size="sm"
            icon="maximize-2"
            label={tr('common.expand')}
            onPress={openExpandedPreview}
          />
        </View>
      </View>

      <If when={Boolean(rendered().notice)}>
        <Text class="text-xs text-muted-foreground">{rendered().notice}</Text>
      </If>

      <If when={!showSource() && rendered().supported}>
        <Scroll horizontal class="rounded-lg bg-background p-2" style={{ maxHeight: 420 }}>
          <Image
            src={rendered().dataUri}
            style={{
              width: Math.round(Math.max(360, rendered().width) * zoom()),
              height: Math.round(Math.max(160, rendered().height) * zoom())
            }}
          />
        </Scroll>
      </If>

      <If when={showSource() || !rendered().supported}>
        <Text
          testID={`mermaid-source-text-${props.blockId}`}
          class="text-xs font-mono text-muted-foreground"
        >
          {props.code}
        </Text>
      </If>
    </View>
  )
}

/**
 * Sandboxed visual infographic block (`infographic` code fence, C17).
 * Renders inside an isolated loopback origin WebView with strict CSP and Source toggle.
 */
export function InfographicBlock(props: { code: string; blockId: string }) {
  const showSource = signal(false)
  const renderFailed = signal(false)
  const viewId = `infographic-${props.blockId}-${Math.random().toString(36).slice(2, 6)}`

  cleanup(() => {
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore
    }
  })

  const built = computed(() => buildInfographicHtml(props.code, isDarkAppearance()))
  const sandbox = computed(() => {
    if (showSource() || renderFailed()) return null
    return registerSandboxHtmlView(
      viewId,
      built().html,
      "default-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'none'; connect-src 'none'; frame-ancestors 'none'"
    )
  })

  return (
    <View
      testID={`infographic-block-${props.blockId}`}
      class="rounded-xl border border-border bg-card p-3 gap-2 my-2"
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="sparkles" size={14} />
          <Text class="text-xs font-medium text-foreground">{built().title}</Text>
          <Badge label={tr('artifacts.preview')} variant="secondary" />
        </View>
        <View class="flex-row items-center gap-1">
          <Button
            testID={`infographic-copy-btn-${props.blockId}`}
            variant="ghost"
            size="sm"
            icon="copy"
            label={tr('common.copy')}
            onPress={() => {
              void Clipboard.writeText(props.code)
                .then(() =>
                  pushToast({
                    title: tr('common.copySuccess'),
                    tone: 'success',
                    durationMs: 2000
                  })
                )
                .catch(() => {})
            }}
          />
          <Button
            testID={`infographic-source-toggle-${props.blockId}`}
            variant="ghost"
            size="sm"
            icon={showSource() ? 'eye' : 'code'}
            label={showSource() ? tr('common.preview') : tr('common.source')}
            onPress={() => {
              renderFailed.set(false)
              showSource.update((v) => !v)
            }}
          />
          <Button
            testID={`infographic-expand-btn-${props.blockId}`}
            variant="outline"
            size="sm"
            icon="maximize-2"
            label={tr('common.expand')}
            onPress={() => openInteractiveArtifactPreview(built().title, built().html)}
          />
        </View>
      </View>

      <If when={sandbox()}>
        {(info) => (
          <View class="rounded-lg border border-border overflow-hidden" style={{ height: 260 }}>
            <WebView
              src={info().url}
              allowOrigin={info().origin}
              incognito
              class="flex-1"
              onError={() => renderFailed.set(true)}
            />
          </View>
        )}
      </If>

      <If when={showSource() || renderFailed() || !sandbox()}>
        <Text
          testID={`infographic-source-text-${props.blockId}`}
          class="text-xs font-mono text-muted-foreground"
        >
          {props.code}
        </Text>
      </If>
    </View>
  )
}
