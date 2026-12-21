import { cleanup, Image, Text, View, WebView } from 'nsh'
import { TextView } from 'nsh/base'
import type { WorkspaceFilePreview } from '@shared/types/workspace'
import { coreStatus, createWorkspaceClient, SandboxServer } from '../../../api'
import { Badge, EmptyState } from '../../../ui'

export interface PreviewPaneProps {
  filePath: string
  preview: WorkspaceFilePreview | null
}

function HtmlSandboxPreview(props: { filePath: string; html: string }) {
  const viewId = `ws-html-${Math.random().toString(36).slice(2, 10)}`
  let sandboxUrl: string | null = null
  let sandboxOrigin: string | null = null
  try {
    sandboxOrigin = SandboxServer.origin()
    sandboxUrl = SandboxServer.registerView(
      viewId,
      'html',
      props.html,
      "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
    )
  } catch {
    sandboxUrl = null
  }

  cleanup(() => {
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore cleanup error
    }
  })

  return (
    <View class="flex-1 bg-background">
      <View class="h-7 px-3 border-b border-border bg-card flex-row items-center justify-between">
        <Badge label="Isolated Origin Sandbox" variant="info" />
        <Text class="text-xs text-muted-foreground truncate">{sandboxOrigin ?? 'sandbox'}</Text>
      </View>
      <If when={Boolean(sandboxUrl && sandboxOrigin)}>
        <WebView
          testID="workspace-html-sandbox-webview"
          src={sandboxUrl!}
          allowOrigin={sandboxOrigin!}
          incognito
          class="flex-1"
        />
      </If>
      <If when={!sandboxUrl || !sandboxOrigin}>
        <EmptyState
          icon="globe"
          title="HTML Sandbox Unavailable"
          description="Could not register isolated loopback origin for this HTML file."
        />
      </If>
    </View>
  )
}

export function PreviewPane(props: PreviewPaneProps) {
  const kind = () => props.preview?.kind ?? 'binary'

  return (
    <View class="flex-1 bg-background">
      <If when={kind() === 'markdown'}>
        <View class="flex-1 p-4">
          <TextView
            markdown={props.preview?.content ?? ''}
            options={{ math: true, alerts: true }}
            selectable
            class="flex-1 text-sm text-foreground"
          />
        </View>
      </If>

      <If when={kind() === 'image' || kind() === 'svg'}>
        <View class="flex-1 items-center justify-center p-4 gap-3">
          <Image
            src={props.preview?.previewUrl || `file://${props.filePath}`}
            style={{ width: 360, height: 260 }}
          />
          <Text class="text-xs text-muted-foreground">
            {props.preview?.name} ({kind().toUpperCase()} — static native render)
          </Text>
        </View>
      </If>

      <If when={kind() === 'html'}>
        <HtmlSandboxPreview filePath={props.filePath} html={props.preview?.content ?? ''} />
      </If>

      <If when={kind() === 'text'}>
        <View class="flex-1 p-4">
          <TextView
            markdown={`\`\`\`${props.preview?.language ?? ''}\n${props.preview?.content ?? ''}\n\`\`\``}
            selectable
            class="flex-1 text-xs text-foreground"
          />
        </View>
      </If>

      <If when={kind() === 'pdf' || kind() === 'binary'}>
        <EmptyState
          icon="file"
          title={props.preview?.name ?? props.filePath}
          description={`MIME: ${props.preview?.mimeType ?? 'application/octet-stream'} · ${Math.round((props.preview?.metadata?.fileSize ?? 0) / 1024)} KB`}
          actionLabel="Open in External App"
          onAction={() => {
            if (coreStatus().state === 'ready') {
              void createWorkspaceClient().openFile(props.filePath)
            }
          }}
        />
      </If>
    </View>
  )
}
