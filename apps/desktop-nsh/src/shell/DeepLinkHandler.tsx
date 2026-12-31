import { signal, Text, View } from 'nsh'
import {
  isProviderInstallCustomType,
  maskApiKey,
  PROVIDER_INSTALL_VERSION,
  type ProviderInstallPreview
} from '@shared/providerDeeplink'
import type { LLM_PROVIDER } from '@shared/types/provider'
import type { MCPServerConfig } from '@shared/types/mcp'
import { coreStatus, createMcpClient, createProviderClient } from '../api'
import { openSettingsSection } from '../stores/app'
import {
  availableModels,
  loadModelCatalog,
  selectModel,
  systemPromptSetting
} from '../stores/modelCatalogStore'
import { setSessionDraft, startNewThread } from '../stores/sessionStore'
import { Badge, Button, Dialog, InlineError, pushToast, tr } from '../ui'

interface McpServerPreviewEntry {
  name: string
  type: 'stdio' | 'sse' | 'http'
  command?: string
  args?: string[]
  url?: string
  envKeys: string[]
  headerKeys: string[]
  rawConfig: MCPServerConfig
}

type PendingDeepLinkAction =
  | { kind: 'provider'; preview: ProviderInstallPreview }
  | { kind: 'mcp'; servers: McpServerPreviewEntry[] }

const pendingDeepLink = signal<PendingDeepLinkAction | null>(null)
const applyingDeepLink = signal(false)
const deepLinkError = signal<string | null>(null)

export function redactDeepLinkUrl(rawUrl: string): string {
  try {
    const parsed = new URL(rawUrl)
    const route = [parsed.hostname, parsed.pathname.replace(/^\/+/, '')].filter(Boolean).join('/')
    return `${parsed.protocol}//${route}`
  } catch {
    return 'deepchat://<invalid>'
  }
}

/** Reads a query with base64 values, where an unescaped "+" is a plus sign and not a space. */
function parseBase64Query(search: string): URLSearchParams {
  return new URLSearchParams(search.replace(/\+/g, '%2B'))
}

function decodeBase64Utf8(b64: string): string {
  const compact = b64.replace(/\s+/g, '')
  const normalized = compact.replace(/-/g, '+').replace(/_/g, '/')
  const padded = normalized + '='.repeat((4 - (normalized.length % 4)) % 4)
  if (typeof atob === 'function') {
    const binary = atob(padded)
    const bytes = new Uint8Array(binary.length)
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i)
    }
    return new TextDecoder().decode(bytes)
  }
  return Buffer.from(padded, 'base64').toString('utf8')
}

function sanitizeShortParam(val: string | null, maxLen = 4000): string {
  if (!val) return ''
  let cleaned = ''
  for (let i = 0; i < val.length && cleaned.length < maxLen; i += 1) {
    const code = val.charCodeAt(i)
    if (code >= 0x20 || code === 0x09 || code === 0x0a || code === 0x0d) {
      cleaned += val[i]
    }
  }
  return cleaned.trim().slice(0, maxLen)
}

function handleStartDeepLink(params: URLSearchParams): void {
  const msg = sanitizeShortParam(params.get('msg'), 16000)
  const modelHint = sanitizeShortParam(params.get('model'), 160)
  const systemPrompt = sanitizeShortParam(params.get('system'), 8000)

  startNewThread()
  if (msg) {
    setSessionDraft('__new__', msg)
  }
  if (systemPrompt) {
    systemPromptSetting.set(systemPrompt)
  }
  if (modelHint) {
    const lower = modelHint.toLowerCase()
    const match = availableModels().find(
      (m) => m.id.toLowerCase() === lower || m.name.toLowerCase() === lower
    )
    if (match) {
      selectModel(match.providerId, match.id, false)
    }
  }
  pushToast({
    title: msg ? tr('chat.input.reviewDraft') : tr('dialog.agentTransfer.sampleState.draft'),
    tone: 'info',
    durationMs: 2800
  })
}

function handleProviderInstallDeepLink(params: URLSearchParams): void {
  const version = params.get('v') ?? ''
  if (version !== PROVIDER_INSTALL_VERSION) {
    pushToast({
      title: tr('common.notifications.providerDeeplinkFailed.title'),
      description: tr('common.notifications.providerDeeplinkFailed.reasons.unsupported-version'),
      tone: 'error'
    })
    return
  }

  const encoded = params.get('data')?.trim()
  if (!encoded) {
    pushToast({
      title: tr('common.notifications.providerDeeplinkFailed.title'),
      description: tr('common.notifications.providerDeeplinkFailed.reasons.invalid-payload'),
      tone: 'error'
    })
    return
  }

  try {
    const raw = JSON.parse(decodeBase64Utf8(encoded)) as Record<string, unknown>
    if (!raw || typeof raw !== 'object') {
      throw new Error(tr('common.notifications.providerDeeplinkFailed.reasons.invalid-payload'))
    }
    const id = typeof raw.id === 'string' ? raw.id.trim() : ''
    const type = typeof raw.type === 'string' ? raw.type.trim() : ''
    const name = typeof raw.name === 'string' ? raw.name.trim() : ''
    const baseUrl = typeof raw.baseUrl === 'string' ? raw.baseUrl.trim() : ''
    const apiKey = typeof raw.apiKey === 'string' ? raw.apiKey.trim() : ''

    if (!baseUrl || !apiKey) {
      throw new Error(tr('mcp.errors.invalidParameters', { params: 'baseUrl, apiKey' }))
    }
    if (id.toLowerCase() === 'acp' || type.toLowerCase() === 'acp') {
      throw new Error(
        tr('common.notifications.providerDeeplinkFailed.reasons.unsupported-provider')
      )
    }

    let preview: ProviderInstallPreview
    if (id) {
      preview = {
        kind: 'builtin',
        id,
        baseUrl,
        apiKey,
        maskedApiKey: maskApiKey(apiKey),
        iconModelId: id,
        willOverwrite: true
      }
    } else if (type && name && isProviderInstallCustomType(type)) {
      preview = {
        kind: 'custom',
        name,
        type,
        baseUrl,
        apiKey,
        maskedApiKey: maskApiKey(apiKey),
        iconModelId: type
      }
    } else {
      throw new Error(
        tr('common.notifications.providerDeeplinkFailed.reasons.unsupported-provider')
      )
    }

    deepLinkError.set(null)
    pendingDeepLink.set({ kind: 'provider', preview })
  } catch (error) {
    pushToast({
      title: tr('common.notifications.providerDeeplinkFailed.title'),
      description:
        error instanceof Error
          ? error.message
          : tr('common.notifications.providerDeeplinkFailed.reasons.invalid-payload'),
      tone: 'error'
    })
  }
}

function handleMcpInstallDeepLink(params: URLSearchParams): void {
  const code = params.get('code')?.trim()
  if (!code) {
    pushToast({
      title: tr('chat.input.invalidLink'),
      description: tr('settings.provider.modelscope.mcpSync.invalidServerData'),
      tone: 'error'
    })
    return
  }

  try {
    const parsed = JSON.parse(decodeBase64Utf8(code)) as {
      mcpServers?: Record<string, Record<string, unknown>>
    }
    if (!parsed || typeof parsed !== 'object' || !parsed.mcpServers) {
      throw new Error(tr('settings.provider.modelscope.mcpSync.invalidServerData'))
    }

    const servers: McpServerPreviewEntry[] = []
    for (const [serverName, rawCfg] of Object.entries(parsed.mcpServers)) {
      if (!rawCfg || typeof rawCfg !== 'object') continue
      const command = typeof rawCfg.command === 'string' ? rawCfg.command.trim() : undefined
      const url = typeof rawCfg.url === 'string' ? rawCfg.url.trim() : undefined
      const rawType = typeof rawCfg.type === 'string' ? rawCfg.type.trim() : undefined

      let type: 'stdio' | 'sse' | 'http' | null = null
      if (rawCfg.type !== undefined && rawCfg.type !== null && rawType !== '') {
        if (rawType === 'stdio' || rawType === 'sse' || rawType === 'http') {
          type = rawType
        } else {
          continue
        }
      } else {
        const hasCommand = Boolean(command)
        const hasUrl = Boolean(url)
        if (hasCommand && hasUrl) {
          continue
        } else if (hasCommand) {
          type = 'stdio'
        } else if (hasUrl) {
          type = 'sse'
        } else {
          continue
        }
      }

      if (type === 'stdio' && !command) continue
      if (type !== 'stdio' && !url) continue

      const args = Array.isArray(rawCfg.args) ? rawCfg.args.map((a) => String(a)) : []
      const envObj: Record<string, string> =
        rawCfg.env && typeof rawCfg.env === 'object' && !Array.isArray(rawCfg.env)
          ? Object.fromEntries(
              Object.entries(rawCfg.env as Record<string, unknown>).map(([k, v]) => [k, String(v)])
            )
          : {}
      const rawHeaders =
        rawCfg.customHeaders &&
        typeof rawCfg.customHeaders === 'object' &&
        !Array.isArray(rawCfg.customHeaders)
          ? (rawCfg.customHeaders as Record<string, unknown>)
          : rawCfg.headers && typeof rawCfg.headers === 'object' && !Array.isArray(rawCfg.headers)
            ? (rawCfg.headers as Record<string, unknown>)
            : undefined
      const customHeaders: Record<string, string> | undefined = rawHeaders
        ? Object.fromEntries(Object.entries(rawHeaders).map(([k, v]) => [k, String(v)]))
        : undefined
      const rawConfig: MCPServerConfig = {
        command: type === 'stdio' ? command! : '',
        args,
        env: envObj,
        descriptions: typeof rawCfg.descriptions === 'string' ? rawCfg.descriptions : '',
        icons: typeof rawCfg.icons === 'string' ? rawCfg.icons : '🧩',
        autoApprove: Array.isArray(rawCfg.autoApprove)
          ? rawCfg.autoApprove.map((v) => String(v))
          : [],
        disable: Boolean(rawCfg.disable),
        enabled: false,
        type,
        baseUrl: type === 'stdio' ? '' : url!,
        ...(type !== 'stdio' && customHeaders ? { customHeaders } : {})
      } as MCPServerConfig
      servers.push({
        name: serverName,
        type,
        command: type === 'stdio' ? command : undefined,
        args,
        url: type === 'stdio' ? undefined : url,
        envKeys: Object.keys(envObj),
        headerKeys: type !== 'stdio' && customHeaders ? Object.keys(customHeaders) : [],
        rawConfig
      })
    }

    if (servers.length === 0) {
      throw new Error(tr('settings.provider.modelscope.mcpSync.invalidServerData'))
    }
    deepLinkError.set(null)
    pendingDeepLink.set({ kind: 'mcp', servers })
  } catch (error) {
    pushToast({
      title: tr('chat.input.invalidLink'),
      description:
        error instanceof Error
          ? error.message
          : tr('settings.provider.modelscope.mcpSync.invalidServerData'),
      tone: 'error'
    })
  }
}

export function handleIncomingDeepLink(rawUrl: string): void {
  try {
    const parsed = new URL(rawUrl)
    if (parsed.protocol !== 'deepchat:') {
      pushToast({
        title: tr('chat.input.invalidLink'),
        description: redactDeepLinkUrl(rawUrl),
        tone: 'error'
      })
      return
    }
    const route = [parsed.hostname, parsed.pathname.replace(/^\/+/, '')].filter(Boolean).join('/')
    const [command = '', subCommand = ''] = route.split('/')

    if (command === 'start') {
      handleStartDeepLink(parsed.searchParams)
      return
    }
    if (command === 'provider' && subCommand === 'install') {
      handleProviderInstallDeepLink(parseBase64Query(parsed.search))
      return
    }
    if (command === 'mcp' && subCommand === 'install') {
      handleMcpInstallDeepLink(parseBase64Query(parsed.search))
      return
    }

    pushToast({
      title: tr('chat.input.invalidLink'),
      description: redactDeepLinkUrl(rawUrl),
      tone: 'error'
    })
  } catch {
    pushToast({
      title: tr('chat.input.invalidLink'),
      description: redactDeepLinkUrl(rawUrl),
      tone: 'error'
    })
  }
}

export function DeepLinkConfirmationDialog() {
  const handleConfirm = async () => {
    const action = pendingDeepLink()
    if (!action) return
    if (coreStatus().state !== 'ready') {
      deepLinkError.set(tr('welcome.nsh.coreUnavailable'))
      return
    }

    applyingDeepLink.set(true)
    deepLinkError.set(null)
    try {
      if (action.kind === 'provider') {
        const client = createProviderClient()
        const prev = action.preview
        if (prev.kind === 'builtin') {
          await client.updateProviderAtomic(prev.id, {
            baseUrl: prev.baseUrl,
            apiKey: prev.apiKey,
            enable: true
          })
        } else {
          const customProvider: LLM_PROVIDER = {
            id: `custom-${Date.now()}`,
            name: prev.name,
            apiType: prev.type,
            apiKey: prev.apiKey,
            baseUrl: prev.baseUrl,
            enable: true,
            custom: true
          }
          await client.addProviderAtomic(customProvider)
        }
        await loadModelCatalog()
        pendingDeepLink.set(null)
        openSettingsSection('providers')
        pushToast({
          title: tr('settings.provider.toast.importSuccessTitle'),
          tone: 'success',
          windowId: 'settings'
        })
      } else {
        const mcpClient = createMcpClient()
        for (const srv of action.servers) {
          await mcpClient.addMcpServer(srv.name, srv.rawConfig)
        }
        pendingDeepLink.set(null)
        openSettingsSection('mcp')
        pushToast({
          title: tr('settings.provider.modelscope.mcpSync.imported', {
            count: action.servers.length
          }),
          tone: 'success',
          windowId: 'settings'
        })
      }
    } catch (error) {
      deepLinkError.set(error instanceof Error ? error.message : String(error))
    } finally {
      applyingDeepLink.set(false)
    }
  }

  return (
    <Dialog
      open={Boolean(pendingDeepLink())}
      title={
        pendingDeepLink()?.kind === 'provider'
          ? tr('settings.provider.dialog.providerDeeplinkImport.title')
          : tr('mcp.addServerDialog.title')
      }
      description={tr('chat.input.reviewSettings')}
      width={500}
      onClose={() => {
        if (!applyingDeepLink()) pendingDeepLink.set(null)
      }}
      footer={
        <>
          <Button
            variant="outline"
            label={tr('common.cancel')}
            disabled={applyingDeepLink()}
            onPress={() => pendingDeepLink.set(null)}
          />
          <Button
            variant="primary"
            label={tr('common.confirm')}
            loading={applyingDeepLink()}
            onPress={() => void handleConfirm()}
          />
        </>
      }
    >
      <View class="gap-3">
        <If when={pendingDeepLink()?.kind === 'provider'}>
          {() => {
            const action = pendingDeepLink()
            if (!action || action.kind !== 'provider') return null
            const prev = action.preview
            return (
              <View class="rounded-lg border border-border bg-muted/30 p-3 gap-1.5">
                <View class="flex-row items-center gap-2">
                  <Text class="text-sm font-semibold text-foreground">
                    {prev.kind === 'builtin' ? prev.id : prev.name}
                  </Text>
                  <Badge
                    label={
                      prev.kind === 'builtin' ? tr('settings.deepchatAgents.builtIn') : prev.type
                    }
                    variant="outline"
                  />
                </View>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.serverForm.baseUrl')} {prev.baseUrl}
                </Text>
                <Text class="text-xs font-mono text-muted-foreground">
                  {tr('welcome.apiKey')} {prev.maskedApiKey}
                </Text>
              </View>
            )
          }}
        </If>

        <If when={pendingDeepLink()?.kind === 'mcp'}>
          {() => {
            const action = pendingDeepLink()
            if (!action || action.kind !== 'mcp') return null
            return (
              <View class="gap-2">
                <Each of={action.servers}>
                  {(srv) => (
                    <View class="rounded-lg border border-border bg-muted/30 p-2.5 gap-1">
                      <View class="flex-row items-center gap-2">
                        <Text class="text-sm font-medium text-foreground">{srv().name}</Text>
                        <Badge label={srv().type} variant="outline" />
                      </View>
                      <If when={Boolean(srv().command)}>
                        <Text class="text-xs font-mono text-muted-foreground truncate">
                          {srv().command} {(srv().args ?? []).join(' ')}
                        </Text>
                      </If>
                      <If when={Boolean(srv().url)}>
                        <Text class="text-xs font-mono text-muted-foreground truncate">
                          {srv().url}
                        </Text>
                      </If>
                      <If when={srv().envKeys.length > 0}>
                        <Text class="text-xs text-muted-foreground">
                          {tr('mcp.serverForm.env')} {srv().envKeys.join(', ')}
                        </Text>
                      </If>
                      <If when={srv().headerKeys.length > 0}>
                        <Text class="text-xs text-muted-foreground">
                          {tr('traceDialog.headers')} {srv().headerKeys.join(', ')}
                        </Text>
                      </If>
                    </View>
                  )}
                </Each>
              </View>
            )
          }}
        </If>

        <If when={deepLinkError()}>{(err) => <InlineError message={err()} />}</If>
      </View>
    </Dialog>
  )
}
