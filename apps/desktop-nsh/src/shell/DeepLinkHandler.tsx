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

function decodeBase64Utf8(b64: string): string {
  const normalized = b64.replace(/-/g, '+').replace(/_/g, '/')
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
    title: 'Draft prepared from deep link',
    description: msg ? 'Review the message in the composer before sending.' : undefined,
    tone: 'info',
    durationMs: 2800
  })
}

function handleProviderInstallDeepLink(params: URLSearchParams): void {
  const version = params.get('v') ?? ''
  if (version !== PROVIDER_INSTALL_VERSION) {
    pushToast({
      title: 'Unsupported provider deep link',
      description: `Version "${version || 'missing'}" is not supported.`,
      tone: 'error'
    })
    return
  }

  const encoded = params.get('data')?.trim()
  if (!encoded) {
    pushToast({
      title: 'Invalid provider deep link',
      description: 'Missing payload.',
      tone: 'error'
    })
    return
  }

  try {
    const raw = JSON.parse(decodeBase64Utf8(encoded)) as Record<string, unknown>
    if (!raw || typeof raw !== 'object') {
      throw new Error('Provider payload must be an object.')
    }
    const id = typeof raw.id === 'string' ? raw.id.trim() : ''
    const type = typeof raw.type === 'string' ? raw.type.trim() : ''
    const name = typeof raw.name === 'string' ? raw.name.trim() : ''
    const baseUrl = typeof raw.baseUrl === 'string' ? raw.baseUrl.trim() : ''
    const apiKey = typeof raw.apiKey === 'string' ? raw.apiKey.trim() : ''

    if (!baseUrl || !apiKey) {
      throw new Error('Provider link must include baseUrl and apiKey.')
    }
    if (id.toLowerCase() === 'acp' || type.toLowerCase() === 'acp') {
      throw new Error('ACP provider deep links are not supported.')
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
      throw new Error('Invalid provider identifier or unsupported custom provider type.')
    }

    deepLinkError.set(null)
    pendingDeepLink.set({ kind: 'provider', preview })
  } catch (error) {
    pushToast({
      title: 'Invalid provider deep link',
      description: error instanceof Error ? error.message : 'Failed to parse provider payload.',
      tone: 'error'
    })
  }
}

function handleMcpInstallDeepLink(params: URLSearchParams): void {
  const code = params.get('code')?.trim()
  if (!code) {
    pushToast({
      title: 'Invalid MCP deep link',
      description: 'Missing code payload.',
      tone: 'error'
    })
    return
  }

  try {
    const parsed = JSON.parse(decodeBase64Utf8(code)) as {
      mcpServers?: Record<string, Record<string, unknown>>
    }
    if (!parsed || typeof parsed !== 'object' || !parsed.mcpServers) {
      throw new Error('Missing mcpServers object.')
    }

    const servers: McpServerPreviewEntry[] = []
    for (const [serverName, rawCfg] of Object.entries(parsed.mcpServers)) {
      if (!rawCfg || typeof rawCfg !== 'object') continue
      const command = typeof rawCfg.command === 'string' ? rawCfg.command.trim() : undefined
      const url = typeof rawCfg.url === 'string' ? rawCfg.url.trim() : undefined
      const rawType = typeof rawCfg.type === 'string' ? rawCfg.type : undefined
      const type: 'stdio' | 'sse' | 'http' =
        rawType === 'stdio' || rawType === 'sse' || rawType === 'http'
          ? rawType
          : command
            ? 'stdio'
            : 'sse'
      if (type === 'stdio' && !command) continue
      if (type !== 'stdio' && !url) continue

      const args = Array.isArray(rawCfg.args) ? rawCfg.args.map((a) => String(a)) : []
      const envObj: Record<string, string> =
        rawCfg.env && typeof rawCfg.env === 'object' && !Array.isArray(rawCfg.env)
          ? Object.fromEntries(
              Object.entries(rawCfg.env as Record<string, unknown>).map(([k, v]) => [k, String(v)])
            )
          : {}
      const rawConfig: MCPServerConfig = {
        command: command ?? '',
        args,
        env: envObj,
        descriptions: typeof rawCfg.descriptions === 'string' ? rawCfg.descriptions : '',
        icons: typeof rawCfg.icons === 'string' ? rawCfg.icons : '🧩',
        autoApprove: Array.isArray(rawCfg.autoApprove)
          ? rawCfg.autoApprove.map((v) => String(v))
          : [],
        disable: Boolean(rawCfg.disable),
        enabled: !rawCfg.disable,
        type,
        ...(url ? { baseUrl: url } : {})
      } as MCPServerConfig
      servers.push({
        name: serverName,
        type,
        command,
        args,
        url,
        envKeys: Object.keys(envObj),
        rawConfig
      })
    }

    if (servers.length === 0) {
      throw new Error('No valid MCP server definitions found in link.')
    }
    deepLinkError.set(null)
    pendingDeepLink.set({ kind: 'mcp', servers })
  } catch (error) {
    pushToast({
      title: 'Invalid MCP deep link',
      description: error instanceof Error ? error.message : 'Failed to parse MCP payload.',
      tone: 'error'
    })
  }
}

export function handleIncomingDeepLink(rawUrl: string): void {
  try {
    const parsed = new URL(rawUrl)
    if (parsed.protocol !== 'deepchat:') {
      pushToast({
        title: 'Unsupported deep link protocol',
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
      handleProviderInstallDeepLink(parsed.searchParams)
      return
    }
    if (command === 'mcp' && subCommand === 'install') {
      handleMcpInstallDeepLink(parsed.searchParams)
      return
    }

    pushToast({
      title: 'Unsupported deep link route',
      description: redactDeepLinkUrl(rawUrl),
      tone: 'error'
    })
  } catch {
    pushToast({
      title: 'Malformed deep link',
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
      deepLinkError.set('Core runtime is unavailable. Please reconnect Core before applying.')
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
          title: 'Provider configured from deep link',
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
          title: `Added ${action.servers.length} MCP server(s)`,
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
          ? 'Install Model Provider?'
          : 'Install MCP Server Configuration?'
      }
      description="Review the deep link details carefully before applying changes. Sensitive keys are masked."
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
                    label={prev.kind === 'builtin' ? 'Built-in' : prev.type}
                    variant="outline"
                  />
                </View>
                <Text class="text-xs text-muted-foreground">Base URL: {prev.baseUrl}</Text>
                <Text class="text-xs font-mono text-muted-foreground">
                  API Key: {prev.maskedApiKey}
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
                          Env keys (values masked): {srv().envKeys.join(', ')}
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
