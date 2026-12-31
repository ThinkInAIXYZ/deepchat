import { cleanup, effect, signal, Text, token, View, WebView, type WebViewRef } from 'nsh'
import type {
  MCPContentItem,
  McpAppCsp,
  McpAppDescriptor,
  McpAppPermissions,
  McpAppPreparedView,
  PersistedMcpToolResult
} from '@shared/types/mcp'
import {
  coreStatus,
  createChatClient,
  createMcpClient,
  registerSandboxHtmlView,
  SandboxServer
} from '../../api'
import { Badge, Button, Icon, InlineError, Spinner, tr } from '../../ui'

const MCP_APP_PROTOCOL_VERSION = '2026-01-26'

export interface McpAppViewProps {
  instanceId: string
  title: string
  sandboxUrl?: string
  html?: string
  height?: number
  preparedView?: McpAppPreparedView
  descriptor?: McpAppDescriptor
  result?: PersistedMcpToolResult
  conversationId?: string
  toolInput?: Record<string, unknown>
  onRelease?: (instanceId: string) => void
}

interface SandboxBridgeMessage {
  jsonrpc?: string
  id?: string | number
  method?: string
  params?: Record<string, unknown>
}

function buildLocalDoubleSandboxHtml(innerHtml: string): string {
  const escapedSrcdoc = innerHtml
    .replace(/&/g, '&amp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
  return [
    '<!doctype html>',
    '<html><head><meta charset="utf-8">',
    '<style>html,body,iframe{margin:0;padding:0;width:100%;height:100%;border:0;overflow:hidden;background:transparent;}</style>',
    '</head><body>',
    `<iframe id="mcp-inner" sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="${escapedSrcdoc}"></iframe>`,
    '<script>',
    '(function(){',
    'var frame=document.getElementById("mcp-inner");',
    'window.addEventListener("message",function(ev){',
    'if(!frame||ev.source!==frame.contentWindow)return;',
    'if(window.nsh&&typeof window.nsh.postMessage==="function"){',
    'try{window.nsh.postMessage(JSON.stringify(ev.data));}catch(_e){}',
    '}',
    '});',
    'window.__deepchatDeliverHostMessage=function(payload){',
    'if(frame&&frame.contentWindow){frame.contentWindow.postMessage(payload,"*");}',
    '};',
    '})();',
    '</script></body></html>'
  ].join('')
}

function buildLocalSandboxCsp(csp?: McpAppCsp): string {
  const connect = csp?.connectDomains?.length ? csp.connectDomains.join(' ') : "'none'"
  const resource = csp?.resourceDomains?.length
    ? csp.resourceDomains.join(' ')
    : "'self' data: blob:"
  const frames = csp?.frameDomains?.length ? csp.frameDomains.join(' ') : "'none'"
  return [
    "default-src 'none'",
    `img-src ${resource}`,
    `style-src 'self' 'unsafe-inline' ${resource}`,
    "script-src 'self' 'unsafe-inline'",
    `connect-src ${connect}`,
    `frame-src ${frames}`,
    "frame-ancestors 'none'"
  ].join('; ')
}

function extractMessageText(params: Record<string, unknown>): string {
  if (typeof params.text === 'string' && params.text.trim()) {
    return params.text.trim()
  }
  if (Array.isArray(params.content)) {
    return params.content
      .filter(
        (entry): entry is { type: 'text'; text: string } =>
          Boolean(entry) &&
          typeof entry === 'object' &&
          (entry as { type?: unknown }).type === 'text' &&
          typeof (entry as { text?: unknown }).text === 'string'
      )
      .map((entry) => entry.text)
      .join('\n\n')
      .trim()
  }
  return ''
}

function listDeclaredCspOrigins(csp?: McpAppCsp): string[] {
  if (!csp) return []
  return Array.from(
    new Set([
      ...(csp.connectDomains ?? []),
      ...(csp.resourceDomains ?? []),
      ...(csp.frameDomains ?? []),
      ...(csp.baseUriDomains ?? [])
    ])
  )
}

function listDeclaredPermissions(permissions?: McpAppPermissions): string[] {
  if (!permissions) return []
  return [
    permissions.camera ? tr('mcp.apps.permissions.camera') : '',
    permissions.microphone ? tr('mcp.apps.permissions.microphone') : '',
    permissions.geolocation ? tr('mcp.apps.permissions.geolocation') : '',
    permissions.clipboardWrite ? tr('mcp.apps.permissions.clipboardWrite') : ''
  ].filter(Boolean)
}

/**
 * Extracts a typed `PersistedMcpToolResult` from a raw Core tool call object (persisted or live).
 */
export function extractMcpToolResult(
  rawToolCall: Record<string, unknown> | undefined
): PersistedMcpToolResult | undefined {
  const candidate = rawToolCall?.mcpResult
  if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) {
    return undefined
  }
  const rec = candidate as Partial<PersistedMcpToolResult>
  if (rec.schemaVersion !== 1 || typeof rec.serverId !== 'string') {
    return undefined
  }
  return rec as PersistedMcpToolResult
}

/**
 * Isolated-origin MCP App surface backed by Rust `SandboxServer` (`127.0.0.1:<port>/s/<token>/`).
 * All bridge messages are verified server-side in Headless Core against immutable instance binding;
 * page-claimed identity is never trusted.
 */
export function McpAppView(props: McpAppViewProps) {
  const suspended = signal(false)
  const errorMsg = signal<string | null>(null)
  const detailsExpanded = signal(false)
  const released = signal(false)
  const dynamicHeight = signal<number>(props.height ?? 320)
  const displayMode = signal<'inline' | 'fullscreen'>('inline')
  let webViewRef: WebViewRef | null = null
  let alreadyReleased = false

  const effectiveSandboxUrl = props.preparedView?.sandboxUrl ?? props.sandboxUrl ?? ''
  const effectiveHtml = props.preparedView?.html ?? props.html ?? ''
  const effectiveCsp = props.preparedView?.csp
  const effectivePermissions = props.preparedView?.permissions

  let resolvedUrl = effectiveSandboxUrl
  let resolvedOrigin = ''
  let ownedLocalViewId: string | null = null

  if (resolvedUrl.startsWith('http://127.0.0.1:')) {
    try {
      resolvedOrigin = new URL(resolvedUrl).origin
    } catch {
      resolvedOrigin = ''
    }
  } else if (effectiveHtml) {
    ownedLocalViewId = `mcp-local-${props.instanceId}`
    const registered = registerSandboxHtmlView(
      ownedLocalViewId,
      buildLocalDoubleSandboxHtml(effectiveHtml),
      buildLocalSandboxCsp(effectiveCsp)
    )
    resolvedOrigin = registered?.origin ?? ''
    resolvedUrl = registered?.url ?? ''
  }

  const releaseOnce = () => {
    if (alreadyReleased) return
    alreadyReleased = true
    if (ownedLocalViewId) {
      try {
        SandboxServer.unregisterView(ownedLocalViewId)
      } catch {
        // ignore
      }
      ownedLocalViewId = null
    }
    if (props.onRelease) {
      props.onRelease(props.instanceId)
    } else if (coreStatus().state === 'ready') {
      void createMcpClient()
        .releaseAppView(props.instanceId)
        .catch(() => {})
    }
  }

  cleanup(releaseOnce)

  const deliverToSandbox = (payloadObj: Record<string, unknown>) => {
    if (!webViewRef) return
    const payload = JSON.stringify(payloadObj)
    try {
      webViewRef.injectJavaScript(
        `window.__deepchatDeliverHostMessage && window.__deepchatDeliverHostMessage(${payload});`
      )
    } catch {
      // ignore if webview unmounted
    }
  }

  const postReply = (id: string | number | undefined, result?: unknown, error?: string) => {
    if (id === undefined) return
    deliverToSandbox(
      error
        ? { jsonrpc: '2.0', id, error: { code: -32000, message: error } }
        : { jsonrpc: '2.0', id, result }
    )
  }

  const postNotification = (method: string, params: Record<string, unknown>) => {
    deliverToSandbox({ jsonrpc: '2.0', method, params })
  }

  const buildHostContext = () => ({
    toolInfo: props.preparedView?.tool ? { tool: props.preparedView.tool } : undefined,
    displayMode: displayMode(),
    availableDisplayModes: ['inline', 'fullscreen'],
    platform: 'desktop',
    userAgent: 'DeepChat',
    safeAreaInsets: { top: 0, right: 0, bottom: 0, left: 0 },
    containerDimensions: {
      maxWidth: 800,
      maxHeight: displayMode() === 'fullscreen' ? 680 : dynamicHeight()
    }
  })

  const sendInitialToolPayloads = () => {
    postNotification('ui/notifications/tool-input', {
      arguments: props.toolInput ?? {}
    })
    if (props.result) {
      const resultMeta: Record<string, unknown> = {
        ...props.result.meta,
        ...(props.result.truncated
          ? { 'io.deepchat/persistence-truncated': props.result.truncated }
          : {})
      }
      postNotification('ui/notifications/tool-result', {
        content: props.result.content ?? [],
        ...(props.result.structuredContent !== undefined
          ? { structuredContent: props.result.structuredContent }
          : {}),
        ...(Object.keys(resultMeta).length > 0 ? { _meta: resultMeta } : {}),
        ...(props.result.isError ? { isError: true } : {})
      })
    }
  }

  const handleSandboxMessage = async (rawData: string) => {
    let msg: SandboxBridgeMessage
    try {
      msg = JSON.parse(rawData) as SandboxBridgeMessage
    } catch {
      return
    }
    if (!msg.method) return
    const params = msg.params ?? {}

    if (msg.method === 'ping') {
      postReply(msg.id, {})
      return
    }

    if (msg.method === 'ui/initialize') {
      postReply(msg.id, {
        protocolVersion: MCP_APP_PROTOCOL_VERSION,
        hostInfo: { name: 'DeepChat', version: '1.0.0' },
        hostCapabilities: {
          openLinks: {},
          serverTools: {},
          serverResources: {},
          updateModelContext: { text: {}, resource: {}, resourceLink: {}, structuredContent: {} },
          message: { text: {} }
        },
        hostContext: buildHostContext()
      })
      return
    }

    if (msg.method === 'ui/notifications/initialized') {
      sendInitialToolPayloads()
      return
    }

    if (msg.method === 'ui/notifications/size-changed') {
      const h = Number(params.height)
      if (Number.isFinite(h)) {
        dynamicHeight.set(Math.max(120, Math.min(800, Math.round(h))))
      }
      return
    }

    if (msg.method === 'ui/request-display-mode') {
      const requested = params.mode === 'fullscreen' ? 'fullscreen' : 'inline'
      displayMode.set(requested)
      postReply(msg.id, { mode: requested })
      postNotification('ui/notifications/host-context-changed', buildHostContext())
      return
    }

    if (msg.method === 'ui/notifications/request-teardown') {
      released.set(true)
      releaseOnce()
      return
    }

    if (coreStatus().state !== 'ready') {
      postReply(msg.id, undefined, 'DeepChat Core is not connected')
      return
    }

    const client = createMcpClient()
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
        case 'tools/list': {
          const res = await client.listAppTools(
            props.instanceId,
            typeof params.cursor === 'string' ? params.cursor : undefined
          )
          postReply(msg.id, res)
          break
        }
        case 'resources/read': {
          const res = await client.readAppResource(props.instanceId, String(params.uri ?? ''))
          postReply(msg.id, {
            contents: res.contents.map((entry) => ({
              uri: entry.uri,
              ...(entry.mimeType ? { mimeType: entry.mimeType } : {}),
              ...(entry.text !== undefined ? { text: entry.text } : { blob: entry.blob ?? '' }),
              ...(entry._meta ? { _meta: entry._meta } : {})
            }))
          })
          break
        }
        case 'resources/list': {
          const res = await client.listAppResources(
            props.instanceId,
            typeof params.cursor === 'string' ? params.cursor : undefined
          )
          postReply(msg.id, res)
          break
        }
        case 'resources/templates/list': {
          const res = await client.listAppResourceTemplates(
            props.instanceId,
            typeof params.cursor === 'string' ? params.cursor : undefined
          )
          postReply(msg.id, res)
          break
        }
        case 'prompts/list': {
          const res = await client.listAppPrompts(
            props.instanceId,
            typeof params.cursor === 'string' ? params.cursor : undefined
          )
          postReply(msg.id, res)
          break
        }
        case 'ui/open-link': {
          const opened = await client.openAppLink(props.instanceId, String(params.url ?? ''))
          postReply(msg.id, opened ? {} : { isError: true })
          break
        }
        case 'ui/message': {
          const text = extractMessageText(params)
          if (!text) {
            postReply(msg.id, { isError: true })
            break
          }
          const approved = await client.authorizeAppMessage(props.instanceId, text)
          if (!approved) {
            postReply(msg.id, { isError: true })
            break
          }
          if (props.conversationId) {
            await createChatClient().sendMessage(props.conversationId, text)
          }
          postReply(msg.id, {})
          break
        }
        case 'ui/update-model-context': {
          const res = await client.updateAppModelContext(props.instanceId, {
            content: params.content as MCPContentItem[] | undefined,
            structuredContent: params.structuredContent as Record<string, unknown> | undefined
          })
          if (!res.approved) {
            postReply(msg.id, undefined, 'The user denied the MCP App model-context update')
          } else {
            postReply(msg.id, {})
          }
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

  const cspOrigins = listDeclaredCspOrigins(effectiveCsp)
  const declaredPerms = listDeclaredPermissions(effectivePermissions)

  return (
    <If when={!released()}>
      <View
        testID={`mcp-app-view-${props.instanceId}`}
        class="w-full mt-2 rounded-xl border border-border bg-card overflow-hidden"
      >
        <View class="h-9 px-3 border-b border-border bg-sidebar flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2 flex-1 min-w-0">
            <Badge label={tr('mcp.apps.title')} variant="info" />
            <Text class="text-xs font-medium text-foreground truncate">{props.title}</Text>
          </View>
          <View class="flex-row items-center gap-1 shrink-0">
            <Button
              variant="ghost"
              size="icon"
              icon="shield-check"
              accessibilityLabel={tr('mcp.apps.securityDetails')}
              onPress={() => detailsExpanded.update((v) => !v)}
            />
            <Button
              variant="ghost"
              size="icon"
              icon={displayMode() === 'fullscreen' ? 'minimize-2' : 'maximize-2'}
              accessibilityLabel={
                displayMode() === 'fullscreen'
                  ? tr('mcp.apps.returnInline')
                  : tr('mcp.apps.fullscreen')
              }
              onPress={() => {
                const next = displayMode() === 'fullscreen' ? 'inline' : 'fullscreen'
                displayMode.set(next)
                postNotification('ui/notifications/host-context-changed', buildHostContext())
              }}
            />
          </View>
        </View>

        <If when={detailsExpanded()}>
          <View class="px-3 py-2 border-b border-border bg-muted/40 gap-1.5">
            <View class="gap-0.5">
              <Text class="text-xs font-medium text-foreground">
                {tr('mcp.apps.allowedOrigins')}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {cspOrigins.length > 0 ? cspOrigins.join(', ') : tr('mcp.apps.noneDeclared')}
              </Text>
            </View>
            <View class="gap-0.5">
              <Text class="text-xs font-medium text-foreground">
                {tr('mcp.apps.requestedPermissions')}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {declaredPerms.length > 0 ? declaredPerms.join(', ') : tr('mcp.apps.noneDeclared')}
              </Text>
            </View>
            <If when={Boolean(props.preparedView?.advisoryDomain)}>
              <View class="gap-0.5">
                <Text class="text-xs font-medium text-foreground">
                  {tr('mcp.apps.advisoryDomain')}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {props.preparedView?.advisoryDomain}
                </Text>
              </View>
            </If>
          </View>
        </If>

        <If when={errorMsg()}>
          {(msg) => (
            <View class="p-2">
              <InlineError message={msg()} />
            </View>
          )}
        </If>

        <If when={Boolean(resolvedUrl && resolvedOrigin)}>
          <View style={{ height: displayMode() === 'fullscreen' ? 560 : dynamicHeight() }}>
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

        <If when={suspended()}>
          <View class="px-3 py-2 border-t border-border bg-muted/40 flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground flex-1">
              {tr('mcp.apps.toolAccessSuspended')}
            </Text>
            <Button
              variant="outline"
              size="sm"
              label={tr('mcp.apps.retryAccess')}
              onPress={() => {
                if (coreStatus().state === 'ready') {
                  void createMcpClient()
                    .retryAppToolAccess(props.instanceId)
                    .then(() => suspended.set(false))
                    .catch((err) => errorMsg.set(err instanceof Error ? err.message : String(err)))
                }
              }}
            />
          </View>
        </If>
      </View>
    </If>
  )
}

export interface McpToolAppEmbedProps {
  descriptor: McpAppDescriptor
  result: PersistedMcpToolResult
  conversationId: string
  messageId: string
  blockId: string
  toolArgs?: string
}

function parseToolInputRecord(raw?: string): Record<string, unknown> {
  if (!raw?.trim()) return {}
  try {
    const parsed: unknown = JSON.parse(raw)
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {}
  } catch {
    return {}
  }
}

/**
 * Tool-card lifecycle wrapper that prepares an isolated MCP App view via `prepareAppView`,
 * renders `<McpAppView>`, and releases the view deterministically on unmount or session switch.
 */
export function McpToolAppEmbed(props: McpToolAppEmbedProps) {
  const status = signal<'loading' | 'ready' | 'error'>('loading')
  const prepared = signal<McpAppPreparedView | null>(null)
  const errorMsg = signal<string>('')
  let prepareRevision = 0
  let disposed = false
  let activeInstanceId: string | null = null

  const releaseActiveInstance = () => {
    const id = activeInstanceId
    activeInstanceId = null
    if (id && coreStatus().state === 'ready') {
      void createMcpClient()
        .releaseAppView(id)
        .catch(() => {})
    }
  }

  const prepare = async () => {
    if (coreStatus().state !== 'ready') {
      status.set('error')
      errorMsg.set('DeepChat Core is not connected')
      return
    }
    const rev = ++prepareRevision
    status.set('loading')
    errorMsg.set('')
    releaseActiveInstance()
    prepared.set(null)
    try {
      const view = await createMcpClient().prepareAppView({
        descriptor: props.descriptor,
        conversationId: props.conversationId,
        messageId: props.messageId,
        blockId: props.blockId,
        toolInput: parseToolInputRecord(props.toolArgs)
      })
      if (disposed || rev !== prepareRevision) {
        void createMcpClient()
          .releaseAppView(view.instanceId)
          .catch(() => {})
        return
      }
      activeInstanceId = view.instanceId
      prepared.set(view)
      status.set('ready')
    } catch (error) {
      if (disposed || rev !== prepareRevision) return
      status.set('error')
      errorMsg.set(error instanceof Error ? error.message : String(error))
    }
  }

  let lastIdentity = ''
  effect(() => {
    const ready = coreStatus().state === 'ready'
    const identity = `${props.conversationId}:${props.messageId}:${props.blockId}:${props.descriptor.resourceUri}`
    if (!ready || identity === lastIdentity) return
    lastIdentity = identity
    queueMicrotask(() => void prepare())
  })

  cleanup(() => {
    disposed = true
    prepareRevision += 1
    releaseActiveInstance()
  })

  return (
    <View testID={`mcp-tool-app-embed-${props.blockId}`} class="w-full">
      <If when={status() === 'loading'}>
        <View class="mt-2 h-24 rounded-lg border border-border bg-card items-center justify-center flex-row gap-2">
          <Spinner size={16} color={token('muted-foreground')} />
          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
        </View>
      </If>

      <If when={status() === 'error'}>
        <View class="mt-2 rounded-lg border border-border bg-card p-3 gap-2">
          <View class="flex-row items-center gap-2">
            <Icon name="alert-circle" size={14} color={token('destructive')} />
            <Text class="text-xs font-medium text-foreground">{tr('mcp.apps.loadError')}</Text>
          </View>
          <If when={Boolean(errorMsg())}>
            <Text class="text-xs text-muted-foreground">{errorMsg()}</Text>
          </If>
          <View class="flex-row">
            <Button
              variant="outline"
              size="sm"
              label={tr('mcp.apps.retry')}
              onPress={() => void prepare()}
            />
          </View>
        </View>
      </If>

      <If when={status() === 'ready' ? prepared() : null}>
        {(view) => (
          <McpAppView
            instanceId={view().instanceId}
            title={props.descriptor.serverName || props.descriptor.toolName}
            preparedView={view()}
            descriptor={props.descriptor}
            result={props.result}
            conversationId={props.conversationId}
            toolInput={parseToolInputRecord(props.toolArgs)}
            onRelease={(id) => {
              if (activeInstanceId === id) {
                releaseActiveInstance()
              }
            }}
          />
        )}
      </If>
    </View>
  )
}
