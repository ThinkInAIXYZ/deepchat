import { cleanup, signal, Text, View, WebView, type WebViewRef } from 'nsh'
import { coreStatus, createMcpClient, SandboxServer } from '../../api'
import { Badge, Button, InlineError } from '../../ui'

export interface McpAppViewProps {
  instanceId: string
  title: string
  sandboxUrl?: string
  html?: string
  height?: number
}

interface SandboxBridgeMessage {
  id?: string | number
  method?: string
  params?: Record<string, unknown>
}

/**
 * Isolated-origin MCP App surface backed by Rust `SandboxServer` (`127.0.0.1:<port>/s/<token>/`).
 * All bridge messages are verified server-side in Headless Core against immutable instance binding;
 * page-claimed identity is never trusted.
 */
export function McpAppView(props: McpAppViewProps) {
  const suspended = signal(false)
  const errorMsg = signal<string | null>(null)
  let webViewRef: WebViewRef | null = null

  let resolvedUrl = props.sandboxUrl ?? ''
  let resolvedOrigin = ''
  let ownedLocalViewId: string | null = null

  if (resolvedUrl.startsWith('http://127.0.0.1:')) {
    try {
      resolvedOrigin = new URL(resolvedUrl).origin
    } catch {
      resolvedOrigin = ''
    }
  } else if (props.html) {
    try {
      ownedLocalViewId = `mcp-local-${props.instanceId}`
      resolvedOrigin = SandboxServer.origin()
      resolvedUrl = SandboxServer.registerView(
        ownedLocalViewId,
        'html',
        props.html,
        "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'none'; frame-ancestors 'none'"
      )
    } catch {
      resolvedUrl = ''
    }
  }

  cleanup(() => {
    if (ownedLocalViewId) {
      try {
        SandboxServer.unregisterView(ownedLocalViewId)
      } catch {
        // ignore
      }
    }
    if (coreStatus().state === 'ready') {
      void createMcpClient()
        .releaseAppView(props.instanceId)
        .catch(() => {})
    }
  })

  const postReply = (id: string | number | undefined, result?: unknown, error?: string) => {
    if (!webViewRef || id === undefined) return
    const payload = JSON.stringify(error ? { id, error: { message: error } } : { id, result })
    try {
      webViewRef.injectJavaScript(
        `window.__deepchatDeliverHostMessage && window.__deepchatDeliverHostMessage(${payload});`
      )
    } catch {
      // ignore if webview unmounted
    }
  }

  const handleSandboxMessage = async (rawData: string) => {
    let msg: SandboxBridgeMessage
    try {
      msg = JSON.parse(rawData) as SandboxBridgeMessage
    } catch {
      return
    }
    if (!msg.method || coreStatus().state !== 'ready') return
    const client = createMcpClient()
    const params = msg.params ?? {}

    try {
      switch (msg.method) {
        case 'tools/call': {
          const res = await client.callAppTool(
            props.instanceId,
            String(params.name ?? ''),
            (params.arguments as Record<string, unknown>) ?? {}
          )
          if (res.toolAccessSuspended) {
            suspended.set(true)
          }
          postReply(msg.id, res.result)
          break
        }
        case 'ui/open-link': {
          await client.openAppLink(props.instanceId, String(params.url ?? ''))
          postReply(msg.id, { opened: true })
          break
        }
        case 'ui/message': {
          const auth = await client.authorizeAppMessage(props.instanceId, String(params.text ?? ''))
          postReply(msg.id, auth)
          break
        }
        case 'ui/update-model-context': {
          await client.updateAppModelContext(
            props.instanceId,
            params as { content?: never[]; structuredContent?: Record<string, unknown> }
          )
          postReply(msg.id, { ok: true })
          break
        }
        default:
          postReply(msg.id, undefined, `Unsupported MCP App bridge method: ${msg.method}`)
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err)
      errorMsg.set(message)
      postReply(msg.id, undefined, message)
    }
  }

  return (
    <View
      testID={`mcp-app-view-${props.instanceId}`}
      class="rounded-xl border border-border bg-card overflow-hidden"
    >
      <View class="h-8 px-3 border-b border-border bg-sidebar flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-2 flex-1">
          <Badge label="MCP App Sandbox" variant="info" />
          <Text class="text-xs font-medium text-foreground truncate">{props.title}</Text>
        </View>
        <If when={suspended()}>
          <Button
            variant="secondary"
            size="sm"
            label="Retry Tool Access"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createMcpClient()
                  .retryAppToolAccess(props.instanceId)
                  .then(() => suspended.set(false))
              }
            }}
          />
        </If>
      </View>

      <If when={errorMsg()}>
        {(msg) => (
          <View class="p-2">
            <InlineError message={msg()} />
          </View>
        )}
      </If>

      <If when={Boolean(resolvedUrl && resolvedOrigin)}>
        <View style={{ height: props.height ?? 320 }}>
          <WebView
            ref={(r) => {
              webViewRef = r
            }}
            src={resolvedUrl}
            allowOrigin={resolvedOrigin}
            incognito
            onMessage={(ev) => void handleSandboxMessage(ev.data)}
            onError={(ev) => errorMsg.set(ev.message)}
            class="flex-1"
          />
        </View>
      </If>
    </View>
  )
}
