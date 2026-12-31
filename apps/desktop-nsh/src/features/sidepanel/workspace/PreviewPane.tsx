import { cleanup, effect, Image, signal, Text, View, WebView } from 'nsh'
import { TextView } from 'nsh/base'
import type { WorkspaceFilePreview } from '@shared/types/workspace'
import { coreStatus, createDeviceClient, createWorkspaceClient, SandboxServer } from '../../../api'
import { Badge, Button, EmptyState, Skeleton, tr } from '../../../ui'

export interface PreviewPaneProps {
  filePath: string
  preview: WorkspaceFilePreview | null
}

const MAX_INLINE_PDF_BYTES = 25 * 1024 * 1024
const MAX_INLINE_SVG_BYTES = 5 * 1024 * 1024
const HTML_SANDBOX_CSP =
  "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'none'"
const PDF_SANDBOX_CSP = "default-src 'self'; object-src 'self'; frame-ancestors 'none'"
const SVG_SANDBOX_CSP =
  "default-src 'none'; img-src data:; style-src 'unsafe-inline'; frame-ancestors 'none'"

function parseSandboxRegistration(
  raw: string,
  fallbackOrigin: string | null
): { origin: string | null; url: string | null } {
  const trimmed = raw.trim()
  if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
    try {
      return { origin: new URL(trimmed).origin, url: trimmed }
    } catch {
      return { origin: fallbackOrigin, url: trimmed }
    }
  }
  try {
    const parsed = JSON.parse(trimmed) as { origin?: unknown; url?: unknown }
    const url = typeof parsed.url === 'string' ? parsed.url : null
    let origin = typeof parsed.origin === 'string' ? parsed.origin : fallbackOrigin
    if (!origin && url) {
      try {
        origin = new URL(url).origin
      } catch {
        origin = fallbackOrigin
      }
    }
    return { origin, url }
  } catch {
    return { origin: fallbackOrigin, url: null }
  }
}

function escapeHtmlAttr(value: string): string {
  return value.replace(/[<>&"']/g, (ch) => {
    switch (ch) {
      case '<':
        return '&lt;'
      case '>':
        return '&gt;'
      case '&':
        return '&amp;'
      case '"':
        return '&quot;'
      default:
        return '&#39;'
    }
  })
}

function buildSvgSandboxHtml(base64Svg: string, title: string): string {
  const safeTitle = escapeHtmlAttr(title)
  return `<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <title>${safeTitle}</title>
    <style>
      html, body {
        margin: 0;
        padding: 16px;
        box-sizing: border-box;
        width: 100%;
        height: 100%;
        display: flex;
        align-items: center;
        justify-content: center;
        background: transparent;
        overflow: auto;
      }
      img {
        max-width: 100%;
        max-height: 100%;
        object-fit: contain;
        display: block;
      }
    </style>
  </head>
  <body>
    <img alt="${safeTitle}" src="data:image/svg+xml;base64,${base64Svg}" />
  </body>
</html>`
}

function utf8ToBase64(text: string): string {
  if (typeof Buffer !== 'undefined') {
    return Buffer.from(text, 'utf-8').toString('base64')
  }
  const bytes = new TextEncoder().encode(text)
  let binary = ''
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  }
  return btoa(binary)
}

function base64ToUtf8(base64: string): string {
  if (typeof Buffer !== 'undefined') {
    return Buffer.from(base64, 'base64').toString('utf-8')
  }
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  return new TextDecoder().decode(bytes)
}

function ensureSvgNamespaces(markup: string): string {
  return markup.trim().replace(/^<svg\b(?:[^"'>]|"[^"]*"|'[^']*')*>/i, (root) => {
    // Quoted values can contain both ">" and text resembling a namespace declaration.
    const attributes = root.replace(/"[^"]*"|'[^']*'/g, '')
    let namespaces = ''
    if (!/\sxmlns\s*=/.test(attributes)) {
      namespaces += ' xmlns="http://www.w3.org/2000/svg"'
    }
    if (/\sxlink:/.test(markup) && !/\sxmlns:xlink\s*=/.test(attributes)) {
      namespaces += ' xmlns:xlink="http://www.w3.org/1999/xlink"'
    }
    return root.slice(0, 4) + namespaces + root.slice(4)
  })
}

function openFileExternally(filePath: string): void {
  if (coreStatus().state === 'ready') {
    void createWorkspaceClient().openFile(filePath)
  }
}

function HtmlSandboxPreview(props: { filePath: string; html: string }) {
  const viewId = `ws-html-${Math.random().toString(36).slice(2, 10)}`
  const sandboxInfo = signal<{ url: string; origin: string } | null>(null)
  const webViewError = signal<string | null>(null)
  let registered = false

  const unregister = () => {
    if (!registered) return
    registered = false
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore cleanup error
    }
  }

  effect(() => {
    const _path = props.filePath
    const html = props.html
    void _path
    queueMicrotask(() => {
      webViewError.set(null)
      try {
        const fallbackOrigin = SandboxServer.origin()
        const raw = SandboxServer.registerView(viewId, 'html', html, HTML_SANDBOX_CSP)
        registered = true
        const parsed = parseSandboxRegistration(raw, fallbackOrigin)
        if (parsed.url && parsed.origin) {
          sandboxInfo.set({ url: parsed.url, origin: parsed.origin })
        } else {
          sandboxInfo.set(null)
        }
      } catch {
        sandboxInfo.set(null)
      }
    })
  })

  cleanup(unregister)

  return (
    <View class="flex-1 bg-background">
      <View class="h-7 px-3 border-b border-border bg-card flex-row items-center justify-between">
        <Badge label={tr('artifacts.htmlDocument')} variant="info" />
        <Text class="text-xs text-muted-foreground truncate">
          {sandboxInfo()?.origin ?? 'sandbox'}
        </Text>
      </View>
      <If when={Boolean(sandboxInfo()) && !webViewError()}>
        <WebView
          testID="workspace-html-sandbox-webview"
          src={sandboxInfo()!.url}
          allowOrigin={sandboxInfo()!.origin}
          incognito
          class="flex-1"
          onError={(ev) =>
            webViewError.set(ev.message || tr('chat.workspace.files.contextMenu.openFailed'))
          }
        />
      </If>
      <If when={!sandboxInfo() || Boolean(webViewError())}>
        <EmptyState
          icon="globe"
          title={tr('artifacts.htmlDocument')}
          description={webViewError() ?? tr('chat.workspace.files.contextMenu.openFailed')}
          actionLabel={tr('chat.workspace.files.contextMenu.openWithSystemDefault')}
          onAction={() => openFileExternally(props.filePath)}
        />
      </If>
    </View>
  )
}

function PdfInlinePreview(props: { filePath: string; preview: WorkspaceFilePreview | null }) {
  const viewId = `ws-pdf-${Math.random().toString(36).slice(2, 10)}`
  const loading = signal(true)
  const viewerSource = signal<{ url: string; origin: string } | null>(null)
  const errorMessage = signal<string | null>(null)

  let registered = false
  let loadSeq = 0
  let disposed = false

  const unregister = () => {
    if (!registered) return
    registered = false
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore cleanup error
    }
  }

  effect(() => {
    const filePath = props.filePath
    const preview = props.preview
    const seq = ++loadSeq

    queueMicrotask(() => {
      if (disposed || seq !== loadSeq) return
      loading.set(true)
      errorMessage.set(null)
      viewerSource.set(null)
      unregister()

      if (typeof WebView.available === 'function' && !WebView.available()) {
        loading.set(false)
        errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
        return
      }

      // Always load local workspace PDFs via workspace-authorized Core RPC and serve raw
      // application/pdf bytes over a token-scoped SandboxServer view so native PDFKit renders
      // text, multi-page controls, and zoom without hitting dead /workspace/ URLs (R19).
      const declaredSize = preview?.metadata?.fileSize ?? 0
      if (declaredSize > MAX_INLINE_PDF_BYTES) {
        loading.set(false)
        errorMessage.set(
          `PDF size (${(declaredSize / (1024 * 1024)).toFixed(1)} MB) exceeds inline preview limit.`
        )
        return
      }

      void (async () => {
        try {
          if (coreStatus().state !== 'ready') {
            errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
            loading.set(false)
            return
          }
          const { base64, size } = await createWorkspaceClient().readFileBase64(
            filePath,
            MAX_INLINE_PDF_BYTES
          )
          if (disposed || seq !== loadSeq) return
          if (size > MAX_INLINE_PDF_BYTES) {
            errorMessage.set(
              `PDF size (${(size / (1024 * 1024)).toFixed(1)} MB) exceeds inline preview limit.`
            )
            loading.set(false)
            return
          }
          const fallbackOrigin = SandboxServer.origin()
          const raw = SandboxServer.registerView(viewId, 'pdf', base64, PDF_SANDBOX_CSP)
          if (disposed || seq !== loadSeq) {
            try {
              SandboxServer.unregisterView(viewId)
            } catch {
              // ignore
            }
            return
          }
          registered = true
          const parsed = parseSandboxRegistration(raw, fallbackOrigin)
          if (parsed.url && parsed.origin) {
            viewerSource.set({ url: parsed.url, origin: parsed.origin })
          } else {
            errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
          }
        } catch (err) {
          if (disposed || seq !== loadSeq) return
          errorMessage.set(
            err instanceof Error ? err.message : tr('chat.workspace.files.contextMenu.openFailed')
          )
        } finally {
          if (!disposed && seq === loadSeq) {
            loading.set(false)
          }
        }
      })()
    })
  })

  cleanup(() => {
    disposed = true
    loadSeq += 1
    unregister()
  })

  const sizeKb = () => Math.max(1, Math.round((props.preview?.metadata?.fileSize ?? 0) / 1024))

  return (
    <View testID="workspace-pdf-preview" class="flex-1 bg-background">
      <View class="h-8 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5 flex-1">
          <Badge label="PDF" variant="info" />
          <Text class="text-xs text-muted-foreground truncate">
            {props.preview?.name ?? props.filePath} · {sizeKb()} KB
          </Text>
        </View>
        <Button
          testID="workspace-pdf-open-external-btn"
          variant="ghost"
          size="sm"
          icon="external-link"
          label={tr('chat.workspace.files.contextMenu.openFile')}
          onPress={() => openFileExternally(props.filePath)}
        />
      </View>

      <If when={loading()}>
        <View class="p-4 gap-2">
          <Skeleton height={16} width="50%" />
          <Skeleton height={240} />
        </View>
      </If>

      <If when={!loading() && Boolean(viewerSource()) && !errorMessage()}>
        <WebView
          testID="workspace-pdf-preview-webview"
          src={viewerSource()!.url}
          allowOrigin={viewerSource()!.origin}
          incognito
          zoomable
          class="flex-1"
          onError={(ev) =>
            errorMessage.set(ev.message || tr('chat.workspace.files.contextMenu.openFailed'))
          }
          onMessage={(ev) => {
            try {
              const parsed = JSON.parse(ev.data) as { type?: string; message?: string }
              if (parsed.type === 'pdf-error') {
                errorMessage.set(
                  parsed.message || tr('chat.workspace.files.contextMenu.openFailed')
                )
              }
            } catch {
              // ignore non-JSON messages
            }
          }}
        />
      </If>

      <If when={!loading() && (!viewerSource() || Boolean(errorMessage()))}>
        <EmptyState
          icon="file-text"
          title={props.preview?.name ?? props.filePath}
          description={`${errorMessage() ?? tr('chat.workspace.files.contextMenu.openFailed')} (${props.preview?.mimeType ?? 'application/pdf'} · ${sizeKb()} KB)`}
          actionLabel={tr('chat.workspace.files.contextMenu.openWithSystemDefault')}
          onAction={() => openFileExternally(props.filePath)}
        />
      </If>
    </View>
  )
}

function SvgSandboxPreview(props: { filePath: string; preview: WorkspaceFilePreview | null }) {
  const viewId = `ws-svg-${Math.random().toString(36).slice(2, 10)}`
  const loading = signal(true)
  const sandboxInfo = signal<{ url: string; origin: string } | null>(null)
  const errorMessage = signal<string | null>(null)

  let registered = false
  let loadSeq = 0
  let disposed = false

  const unregister = () => {
    if (!registered) return
    registered = false
    try {
      SandboxServer.unregisterView(viewId)
    } catch {
      // ignore cleanup error
    }
  }

  effect(() => {
    const filePath = props.filePath
    const preview = props.preview
    const seq = ++loadSeq

    queueMicrotask(() => {
      if (disposed || seq !== loadSeq) return
      loading.set(true)
      errorMessage.set(null)
      sandboxInfo.set(null)
      unregister()

      if (typeof WebView.available === 'function' && !WebView.available()) {
        loading.set(false)
        errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
        return
      }

      void (async () => {
        try {
          let rawSvg = ''
          if (coreStatus().state === 'ready') {
            const result = await createWorkspaceClient().readFileBase64(
              filePath,
              MAX_INLINE_SVG_BYTES
            )
            if (disposed || seq !== loadSeq) return
            rawSvg = result.base64 ? base64ToUtf8(result.base64) : (preview?.content ?? '')
          } else if (preview?.content) {
            rawSvg = preview.content
          }

          if (!rawSvg.trim()) {
            errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
            return
          }

          let svgMarkup = rawSvg
          if (coreStatus().state === 'ready') {
            const sanitized = await createDeviceClient().sanitizeSvgContent(rawSvg)
            if (disposed || seq !== loadSeq) return
            if (!sanitized) {
              errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
              return
            }
            svgMarkup = sanitized
          }

          const base64 = utf8ToBase64(ensureSvgNamespaces(svgMarkup))
          const html = buildSvgSandboxHtml(base64, preview?.name ?? filePath)
          const fallbackOrigin = SandboxServer.origin()
          const raw = SandboxServer.registerView(viewId, 'html', html, SVG_SANDBOX_CSP)
          if (disposed || seq !== loadSeq) {
            try {
              SandboxServer.unregisterView(viewId)
            } catch {
              // ignore
            }
            return
          }
          registered = true
          const parsed = parseSandboxRegistration(raw, fallbackOrigin)
          if (parsed.url && parsed.origin) {
            sandboxInfo.set({ url: parsed.url, origin: parsed.origin })
          } else {
            errorMessage.set(tr('chat.workspace.files.contextMenu.openFailed'))
          }
        } catch (err) {
          if (disposed || seq !== loadSeq) return
          errorMessage.set(
            err instanceof Error ? err.message : tr('chat.workspace.files.contextMenu.openFailed')
          )
        } finally {
          if (!disposed && seq === loadSeq) {
            loading.set(false)
          }
        }
      })()
    })
  })

  cleanup(() => {
    disposed = true
    loadSeq += 1
    unregister()
  })

  return (
    <View testID="workspace-svg-preview" class="flex-1 bg-background">
      <View class="h-8 px-3 border-b border-border bg-card flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1.5 flex-1">
          <Badge label="SVG" variant="info" />
          <Text class="text-xs text-muted-foreground truncate">
            {props.preview?.name ?? props.filePath}
          </Text>
        </View>
        <Button
          testID="workspace-svg-open-external-btn"
          variant="ghost"
          size="sm"
          icon="external-link"
          label={tr('chat.workspace.files.contextMenu.openFile')}
          onPress={() => openFileExternally(props.filePath)}
        />
      </View>

      <If when={loading()}>
        <View class="p-4 gap-2">
          <Skeleton height={16} width="40%" />
          <Skeleton height={220} />
        </View>
      </If>

      <If when={!loading() && Boolean(sandboxInfo()) && !errorMessage()}>
        <WebView
          testID="workspace-svg-preview-webview"
          src={sandboxInfo()!.url}
          allowOrigin={sandboxInfo()!.origin}
          incognito
          zoomable
          class="flex-1"
          onError={(ev) =>
            errorMessage.set(ev.message || tr('chat.workspace.files.contextMenu.openFailed'))
          }
        />
      </If>

      <If when={!loading() && (!sandboxInfo() || Boolean(errorMessage()))}>
        <EmptyState
          icon="image"
          title={props.preview?.name ?? props.filePath}
          description={errorMessage() ?? tr('chat.workspace.files.contextMenu.openFailed')}
          actionLabel={tr('chat.workspace.files.contextMenu.openWithSystemDefault')}
          onAction={() => openFileExternally(props.filePath)}
        />
      </If>
    </View>
  )
}

function toEncodedFileUrl(rawPath: string): string {
  const trimmed = rawPath.trim()
  if (/^(data:|https?:|imgcache:|deepcdn:)/i.test(trimmed)) {
    return trimmed
  }
  const withoutScheme = trimmed.startsWith('file://') ? trimmed.slice('file://'.length) : trimmed
  const normalized = withoutScheme.replace(/\\/g, '/')
  const isWindowsDrive = /^[A-Za-z]:\//.test(normalized)
  const segments = normalized.split('/').map((segment, index) => {
    if (index === 0 && isWindowsDrive) {
      return segment
    }
    return encodeURIComponent(segment)
  })
  const encodedPath = segments.join('/')
  if (isWindowsDrive) {
    return `file:///${encodedPath}`
  }
  return encodedPath.startsWith('/') ? `file://${encodedPath}` : `file:///${encodedPath}`
}

function RasterImagePreview(props: { filePath: string; preview: WorkspaceFilePreview | null }) {
  const failed = signal(false)

  effect(() => {
    void props.filePath
    queueMicrotask(() => failed.set(false))
  })

  return (
    <View testID="workspace-image-preview" class="flex-1 items-center justify-center p-4 gap-3">
      <If when={!failed()}>
        <Image
          src={toEncodedFileUrl(props.filePath)}
          style={{ width: 360, height: 260 }}
          onError={() => failed.set(true)}
        />
        <Text class="text-xs text-muted-foreground">{props.preview?.name} (IMAGE)</Text>
      </If>
      <If when={failed()}>
        <EmptyState
          icon="image"
          title={props.preview?.name ?? props.filePath}
          description={tr('chat.workspace.files.contextMenu.openFailed')}
          actionLabel={tr('chat.workspace.files.contextMenu.openWithSystemDefault')}
          onAction={() => openFileExternally(props.filePath)}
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

      <If when={kind() === 'image'}>
        <RasterImagePreview filePath={props.filePath} preview={props.preview} />
      </If>

      <If when={kind() === 'svg'}>
        <SvgSandboxPreview filePath={props.filePath} preview={props.preview} />
      </If>

      <If when={kind() === 'html'}>
        <HtmlSandboxPreview filePath={props.filePath} html={props.preview?.content ?? ''} />
      </If>

      <If when={kind() === 'pdf'}>
        <PdfInlinePreview filePath={props.filePath} preview={props.preview} />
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

      <If when={kind() === 'binary'}>
        <EmptyState
          icon="file"
          title={props.preview?.name ?? props.filePath}
          description={`MIME: ${props.preview?.mimeType ?? 'application/octet-stream'} · ${Math.round((props.preview?.metadata?.fileSize ?? 0) / 1024)} KB`}
          actionLabel={tr('chat.workspace.files.contextMenu.openWithSystemDefault')}
          onAction={() => openFileExternally(props.filePath)}
        />
      </If>
    </View>
  )
}
