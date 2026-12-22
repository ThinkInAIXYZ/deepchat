import { cleanup, Image, Scroll, signal, Text, View, WebView } from 'nsh'
import { Window } from 'nsh/desktop'
import { registerSandboxHtmlView, SandboxServer } from '../../api'
import { isDarkAppearance } from '../../stores/app'
import { Badge, Button, Icon } from '../../ui'
import {
  buildInfographicHtml,
  buildInteractiveMermaidHtml,
  renderMermaidDiagram
} from './mermaidPipeline'

const interactivePreviewOpen = signal(false)
const interactivePreviewTitle = signal('Interactive Diagram Preview')
const interactivePreviewHtml = signal('')

export function openInteractiveArtifactPreview(title: string, html: string): void {
  interactivePreviewTitle.set(title)
  interactivePreviewHtml.set(html)
  interactivePreviewOpen.set(true)
}

export function InteractiveArtifactPreviewWindow() {
  const viewId = `artifact-win-${Math.random().toString(36).slice(2, 8)}`

  cleanup(() => {
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore
    }
  })

  const sandboxInfo = () => {
    const html = interactivePreviewHtml()
    if (!interactivePreviewOpen() || !html) return null
    return registerSandboxHtmlView(
      viewId,
      html,
      "default-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
    )
  }

  return (
    <Window
      id="artifact-preview"
      title={interactivePreviewTitle()}
      open={interactivePreviewOpen()}
      defaultSize={{ width: 820, height: 620 }}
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
            />
          )}
        </If>
      </View>
    </Window>
  )
}

export function MermaidBlock(props: { code: string; blockId: string }) {
  const showSource = signal(false)
  const rendered = () => renderMermaidDiagram(props.code, isDarkAppearance())

  return (
    <View
      testID={`mermaid-block-${props.blockId}`}
      class="rounded-xl border border-border bg-card p-3 gap-2 my-2"
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="git-branch" size={14} />
          <Text class="text-xs font-medium text-foreground">Mermaid Diagram</Text>
          <Badge
            label={
              rendered().supported
                ? `${rendered().nodeCount} nodes · ${rendered().edgeCount} edges`
                : 'Source Only'
            }
            variant="secondary"
          />
        </View>
        <View class="flex-row items-center gap-1">
          <Button
            variant="ghost"
            size="sm"
            icon="code"
            label={showSource() ? 'Diagram' : 'Source'}
            onPress={() => showSource.update((v) => !v)}
          />
          <Button
            variant="outline"
            size="sm"
            icon="maximize-2"
            label="Expand"
            onPress={() =>
              openInteractiveArtifactPreview(
                'Mermaid Diagram Preview',
                buildInteractiveMermaidHtml(props.code, isDarkAppearance())
              )
            }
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
              width: Math.max(360, rendered().width),
              height: Math.max(160, rendered().height)
            }}
          />
        </Scroll>
      </If>

      <If when={showSource() || !rendered().supported}>
        <Text class="text-xs font-mono text-muted-foreground">{props.code}</Text>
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

  const built = () => buildInfographicHtml(props.code, isDarkAppearance())
  const sandbox = () => {
    if (showSource() || renderFailed()) return null
    return registerSandboxHtmlView(
      viewId,
      built().html,
      "default-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'none'; connect-src 'none'; frame-ancestors 'none'"
    )
  }

  return (
    <View
      testID={`infographic-block-${props.blockId}`}
      class="rounded-xl border border-border bg-card p-3 gap-2 my-2"
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="sparkles" size={14} />
          <Text class="text-xs font-medium text-foreground">{built().title}</Text>
          <Badge label="Infographic" variant="secondary" />
        </View>
        <View class="flex-row items-center gap-1">
          <Button
            variant="ghost"
            size="sm"
            icon="code"
            label={showSource() ? 'Visual' : 'Source'}
            onPress={() => {
              renderFailed.set(false)
              showSource.update((v) => !v)
            }}
          />
          <Button
            variant="outline"
            size="sm"
            icon="maximize-2"
            label="Expand"
            onPress={() => openInteractiveArtifactPreview(built().title, built().html)}
          />
        </View>
      </View>

      <If when={!showSource() && !renderFailed() && Boolean(sandbox())}>
        <View class="rounded-lg border border-border overflow-hidden" style={{ height: 260 }}>
          <WebView
            src={sandbox()!.url}
            allowOrigin={sandbox()!.origin}
            incognito
            class="flex-1"
            onError={() => renderFailed.set(true)}
          />
        </View>
      </If>

      <If when={showSource() || renderFailed() || !sandbox()}>
        <Text class="text-xs font-mono text-muted-foreground">{props.code}</Text>
      </If>
    </View>
  )
}
