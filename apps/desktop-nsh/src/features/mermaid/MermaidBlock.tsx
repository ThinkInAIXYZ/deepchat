import { cleanup, Image, signal, Text, View, WebView } from 'nsh'
import { Window } from 'nsh/desktop'
import { SandboxServer } from '../../api'
import { isDarkAppearance } from '../../stores/app'
import { Badge, Button, Icon } from '../../ui'
import { buildInteractiveMermaidHtml, renderMermaidToCachedSvgDataUri } from './mermaidPipeline'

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
    try {
      const origin = SandboxServer.origin()
      const url = SandboxServer.registerView(
        viewId,
        'html',
        html,
        "default-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
      )
      return { origin, url }
    } catch {
      return null
    }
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
  const svgUri = () => renderMermaidToCachedSvgDataUri(props.code, isDarkAppearance())

  return (
    <View
      testID={`mermaid-block-${props.blockId}`}
      class="rounded-xl border border-border bg-card p-3 gap-2 my-2"
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5">
          <Icon name="git-branch" size={14} />
          <Text class="text-xs font-medium text-foreground">Mermaid Diagram</Text>
          <Badge label="Static SVG" variant="secondary" />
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

      <If when={!showSource()}>
        <View class="items-center justify-center rounded-lg bg-background p-2">
          <Image src={svgUri()} style={{ width: 460, height: 220 }} />
        </View>
      </If>

      <If when={showSource()}>
        <Text class="text-xs font-mono text-muted-foreground">{props.code}</Text>
      </If>
    </View>
  )
}
