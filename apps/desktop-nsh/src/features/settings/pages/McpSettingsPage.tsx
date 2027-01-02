import { cleanup, effect, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type {
  MCPServerConfig,
  McpAuthorizationMode,
  PromptListEntry,
  ResourceListEntry
} from '@shared/types/mcp'
import type { MCPToolDefinition } from '@shared/types/core/mcp'
import { coreStatus, createDeviceClient, createMcpClient, offlinePreviewMode } from '../../../api'
import { McpBuiltinMarket } from '../../mcp/McpBuiltinMarket'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  Icon,
  InlineError,
  Input,
  pushToast,
  Select,
  Skeleton,
  StatusPill,
  Switch,
  TextArea,
  tr
} from '../../../ui'
import {
  formatEnvJson,
  formatKeyValueHeaders,
  formatServerSummaryCommand,
  getLocalizedServerDescription,
  getLocalizedServerName,
  parseEnvJson,
  parseKeyValueHeaders,
  parseMcpJsonSnippet,
  type McpServerItem,
  type McpTransportType
} from '../components/McpServerHelpers'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

type McpFilter = 'all' | 'running' | 'stopped' | 'builtIn' | 'custom'
type DetailTab = 'config' | 'tools' | 'prompts' | 'resources' | 'diagnostics'

interface McpDiagnosticsSnapshot {
  serverId?: string
  owner?: string
  transport?: string
  connectionState?: string
  era?: string
  protocolVersion?: string
  serverImplementation?: { name?: string; version?: string } | null
  probe?: { outcome?: string; reasonCode?: string } | null
  extensions?: string[]
  clientExtensions?: Array<{ id: string; revision?: string }>
  cacheState?: string
  subscriptions?: string[]
  auth?: { state?: string; mode?: string; persistent?: boolean } | null
}

interface NpmRegistrySnapshot {
  currentRegistry?: string | null
  customRegistry?: string | null
  autoDetectEnabled: boolean
}

interface BuiltinCredentialSpec {
  envKey: string
  aliasKeys?: string[]
  label: string
  placeholder: string
  testTool: string
  testArgs: Record<string, unknown>
}

const BUILTIN_CREDENTIAL_SPECS: Record<string, BuiltinCredentialSpec> = {
  braveSearch: {
    envKey: 'apiKey',
    aliasKeys: ['BRAVE_API_KEY'],
    label: 'Brave Search API Key (env.apiKey)',
    placeholder: 'BSA...',
    testTool: 'brave_web_search',
    testArgs: { query: 'deepchat', count: 1 }
  },
  bochaSearch: {
    envKey: 'apiKey',
    aliasKeys: ['BOCHA_API_KEY'],
    label: 'Bocha Search API Key (env.apiKey)',
    placeholder: 'sk-...',
    testTool: 'bocha_web_search',
    testArgs: { query: 'deepchat', count: 1 }
  },
  contextSearch: {
    envKey: 'apiKey',
    aliasKeys: ['CONTEXT_API_KEY'],
    label: 'Context Search API Key (env.apiKey)',
    placeholder: 'ctx_...',
    testTool: 'context_web_search',
    testArgs: { query: 'deepchat' }
  },
  'deepchat-inmemory/deep-research-server': {
    envKey: 'BOCHA_API_KEY',
    aliasKeys: ['apiKey'],
    label: 'Deep Research API Key (env.BOCHA_API_KEY)',
    placeholder: 'sk-...',
    testTool: 'deep_research',
    testArgs: { query: 'deepchat', count: 1 }
  }
}

function isPlaceholderApiKey(raw: unknown): boolean {
  if (typeof raw !== 'string') return true
  const trimmed = raw.trim()
  if (!trimmed) return true
  const lower = trimmed.toLowerCase()
  return (
    lower.startsWith('your_') ||
    lower.startsWith('your-') ||
    lower === 'placeholder' ||
    lower === 'changeme' ||
    lower === 'change-me' ||
    lower === 'replace_me' ||
    lower === 'replace-me' ||
    lower === 'xxx' ||
    lower === 'api_key' ||
    lower === 'apikey' ||
    lower === '<api_key>' ||
    lower === '<your_api_key>'
  )
}

function readConfiguredBuiltinKey(
  env: Record<string, unknown> | undefined,
  spec: BuiltinCredentialSpec
): string {
  if (!env) return ''
  for (const key of [spec.envKey, ...(spec.aliasKeys ?? [])]) {
    const val = env[key]
    if (typeof val === 'string' && !isPlaceholderApiKey(val)) {
      return val.trim()
    }
  }
  return ''
}

function redactSecretFromMessage(message: string, secret: string): string {
  const trimmed = secret.trim()
  if (!trimmed || trimmed.length < 4) return message
  return message.split(trimmed).join('[redacted]')
}

const FALLBACK_SERVERS: McpServerItem[] = [
  {
    name: 'filesystem-local',
    config: {
      type: 'stdio',
      command: 'npx',
      args: ['-y', '@modelcontextprotocol/server-filesystem', '/tmp'],
      env: {},
      descriptions: 'Local filesystem access via MCP',
      icons: '📁',
      enabled: true
    },
    running: false,
    isBuiltIn: false,
    isManaged: false
  },
  {
    name: 'bochaSearch',
    config: {
      type: 'inmemory',
      command: '',
      args: [],
      env: { apiKey: '' },
      descriptions: 'DeepChat built-in Bocha Search service',
      icons: '🔍',
      enabled: false
    },
    running: false,
    isBuiltIn: true,
    isManaged: false
  }
]

const JSON_IMPORT_PLACEHOLDER = `{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path"]
    }
  }
}`

/**
 * Full MCP Settings & Server Detail Editor matching `McpSettingsView.vue`, `McpServers.vue`,
 * `McpServerForm.vue`, tool/prompt/resource inspectors, redacted diagnostics, and NPM registry config.
 */
export function McpSettingsPage() {
  const isOfflinePreview = offlinePreviewMode()
  const marketOpen = signal(false)
  const mcpEnabled = signal(true)
  const mcpLoading = signal(!isOfflinePreview)
  const mcpLoaded = signal(isOfflinePreview)
  const servers = signal<McpServerItem[]>(isOfflinePreview ? FALLBACK_SERVERS : [])
  const allTools = signal<MCPToolDefinition[]>([])
  const allPrompts = signal<PromptListEntry[]>([])
  const allResources = signal<ResourceListEntry[]>([])
  const busyServers = signal<Record<string, 'starting' | 'stopping'>>({})
  const serverErrors = signal<Record<string, string>>({})

  const searchQuery = signal('')
  const activeFilter = signal<McpFilter>('all')
  const selectedName = signal<string | null>(isOfflinePreview ? FALLBACK_SERVERS[0].name : null)
  const detailTab = signal<DetailTab>('config')

  // Detail config form signals
  const formIcon = signal('🔌')
  const formDescriptions = signal('')
  const formType = signal<McpTransportType>('stdio')
  const formCommand = signal('')
  const formArgsText = signal('')
  const formEnvJson = signal('{}')
  const formCwd = signal('')
  const formInheritEnv = signal<'legacy' | 'minimal'>('legacy')
  const formNpmRegistry = signal('')
  const formFolders = signal<string[]>([])
  const formBaseUrl = signal('')
  const formCustomHeaders = signal('')
  const formAuthMode = signal<McpAuthorizationMode>('interactive')
  const formAuthClientId = signal('')
  const formAuthScopes = signal('')
  const formAuthIssuer = signal('')
  const formAuthProtectedResource = signal('')
  const formAuthClientMetadataUrl = signal('')
  const formBuiltinApiKey = signal('')
  const formBuiltinKeyConfigured = signal(false)
  const builtinVerifyBusy = signal(false)
  const builtinVerifyResult = signal<{ ok: boolean; message: string } | null>(null)
  const formError = signal<string | null>(null)
  const saving = signal(false)

  // Tools / Prompts / Resources inspection state
  const selectedToolName = signal<string | null>(null)
  const toolArgsJson = signal('{}')
  const toolResult = signal<string | null>(null)
  const runningTool = signal(false)
  const promptResult = signal<string | null>(null)
  const resourceResult = signal<string | null>(null)

  // Diagnostics & OAuth state
  const diagnostics = signal<McpDiagnosticsSnapshot | null>(null)
  const diagLoading = signal(false)
  const diagError = signal<string | null>(null)
  const authCallbackOpen = signal(false)
  const authCallbackUrl = signal('')
  const authCallbackServer = signal<string | null>(null)
  const authCallbackError = signal<string | null>(null)
  let authCallbackGeneration = 0
  let startingAuthFlow: { serverName: string; generation: number } | null = null
  let submittingAuthCallbackGeneration: number | null = null
  let deferredAuthSuccess: { serverName: string; generation: number } | null = null

  const hasDeferredAuthSuccess = (serverName: string, generation: number) =>
    deferredAuthSuccess?.serverName === serverName && deferredAuthSuccess.generation === generation

  const closeAuthCallbackDialog = () => {
    authCallbackGeneration += 1
    startingAuthFlow = null
    deferredAuthSuccess = null
    authCallbackOpen.set(false)
    authCallbackServer.set(null)
    authCallbackUrl.set('')
    authCallbackError.set(null)
  }

  // Delete confirm dialog
  const deleteConfirmOpen = signal(false)

  // Add Server dialog (JSON quick import + manual form)
  const addOpen = signal(false)
  const addMode = signal<'json' | 'manual'>('manual')
  const addJsonText = signal('')
  const addJsonError = signal<string | null>(null)
  const addName = signal('')
  const addIcon = signal('🔌')
  const addDescriptions = signal('')
  const addType = signal<'stdio' | 'http' | 'sse'>('stdio')
  const addCommand = signal('npx')
  const addArgsText = signal('')
  const addEnvJson = signal('{}')
  const addBaseUrl = signal('')
  const addCustomHeaders = signal('')
  const addSubmitting = signal(false)

  // NPM Registry dialog
  const npmDialogOpen = signal(false)
  const npmStatus = signal<NpmRegistrySnapshot>({
    currentRegistry: null,
    customRegistry: null,
    autoDetectEnabled: true
  })
  const npmCustomDraft = signal('')
  const npmBusy = signal(false)

  let hydratedCoreReady = false

  const selectedItem = () => servers().find((s) => s.name === selectedName()) ?? null

  const loadServerIntoForm = (item: McpServerItem) => {
    const cfg = item.config
    selectedName.set(item.name)
    formIcon.set(cfg.icons || '🔌')
    formDescriptions.set(cfg.descriptions || '')
    formType.set(
      cfg.type === 'sse' || cfg.type === 'http' || cfg.type === 'inmemory' ? cfg.type : 'stdio'
    )
    formCommand.set(cfg.command || '')
    formArgsText.set((cfg.args ?? []).join('\n'))
    formFolders.set([...(cfg.args ?? [])])
    formEnvJson.set(formatEnvJson(cfg.env))
    formCwd.set(cfg.cwd || '')
    formInheritEnv.set(cfg.inheritEnv === 'minimal' ? 'minimal' : 'legacy')
    formNpmRegistry.set(cfg.customNpmRegistry || '')
    formBaseUrl.set(cfg.baseUrl || '')
    formCustomHeaders.set(formatKeyValueHeaders(cfg.customHeaders))
    formAuthMode.set(cfg.authorization?.mode ?? 'interactive')
    formAuthClientId.set(cfg.authorization?.clientId ?? '')
    formAuthScopes.set((cfg.authorization?.scopes ?? []).join(' '))
    formAuthIssuer.set(cfg.authorization?.authorizationServerIssuer ?? '')
    formAuthProtectedResource.set(cfg.authorization?.protectedResourceUrl ?? '')
    formAuthClientMetadataUrl.set(cfg.authorization?.clientMetadataUrl ?? '')
    const credSpec = BUILTIN_CREDENTIAL_SPECS[item.name]
    if (credSpec) {
      const configuredKey = readConfiguredBuiltinKey(
        cfg.env as Record<string, unknown> | undefined,
        credSpec
      )
      formBuiltinApiKey.set(configuredKey)
      formBuiltinKeyConfigured.set(configuredKey.length > 0)
    } else {
      formBuiltinApiKey.set('')
      formBuiltinKeyConfigured.set(false)
    }
    builtinVerifyResult.set(null)
    formError.set(null)
    toolResult.set(null)
    promptResult.set(null)
    resourceResult.set(null)
    diagnostics.set(null)
    diagError.set(null)
    selectedToolName.set(null)
    markSettingsDirty(false)
  }

  const refreshDiagnostics = async (serverName: string) => {
    if (coreStatus().state !== 'ready') {
      diagnostics.set({
        serverId: serverName,
        owner: 'local',
        transport: selectedItem()?.config.type ?? 'stdio',
        connectionState: selectedItem()?.running ? 'connected' : 'stopped',
        era: '2025-03-26',
        extensions: [],
        clientExtensions: [],
        subscriptions: []
      })
      return
    }
    diagLoading.set(true)
    diagError.set(null)
    try {
      const result = await createMcpClient().getServerDiagnostics(serverName)
      diagnostics.set((result ?? null) as McpDiagnosticsSnapshot | null)
    } catch (error) {
      diagError.set(error instanceof Error ? error.message : String(error))
    } finally {
      diagLoading.set(false)
    }
  }

  const refreshMcp = async (preferredName?: string) => {
    if (coreStatus().state !== 'ready') return
    mcpLoading.set(true)
    try {
      const client = createMcpClient()
      const [enabled, serverMap, clients, tools, resources, prompts, npmReg] = await Promise.all([
        client.getMcpEnabled(),
        client.getMcpServers(),
        client.getMcpClients().catch(() => []),
        client.getAllToolDefinitions().catch(() => []),
        client.getAllResources().catch(() => []),
        client.getAllPrompts().catch(() => []),
        client.getNpmRegistryStatus().catch(() => null)
      ])
      mcpEnabled.set(enabled)
      const runningNames = new Set(clients.filter((c) => c.isRunning).map((c) => c.name))
      const mapped: McpServerItem[] = Object.entries(serverMap)
        .filter(([, cfg]) => {
          const rec = cfg as MCPServerConfig & { managedByPlugin?: boolean }
          return !(rec.ownerPluginId || rec.source === 'plugin' || rec.managedByPlugin)
        })
        .map(([name, cfg]) => {
          const rec = cfg as MCPServerConfig & { managedByPlugin?: boolean }
          const isPluginManaged = Boolean(
            rec.ownerPluginId || rec.source === 'plugin' || rec.managedByPlugin
          )
          return {
            name,
            config: cfg,
            running: runningNames.has(name),
            isBuiltIn:
              cfg.type === 'inmemory' || cfg.source === 'deepchat' || cfg.source === 'builtin',
            isManaged: isPluginManaged
          }
        })
        .sort((a, b) => {
          if (a.running !== b.running) return a.running ? -1 : 1
          const aEnabled = a.config.enabled !== false
          const bEnabled = b.config.enabled !== false
          if (aEnabled !== bEnabled) return aEnabled ? -1 : 1
          return a.name.localeCompare(b.name)
        })

      servers.set(mapped)
      allTools.set(tools)
      allResources.set(resources)
      allPrompts.set(prompts)

      if (npmReg) {
        npmStatus.set({
          currentRegistry: npmReg.currentRegistry ?? null,
          customRegistry: npmReg.customRegistry ?? null,
          autoDetectEnabled: npmReg.autoDetectEnabled !== false
        })
        npmCustomDraft.set(npmReg.customRegistry ?? '')
      }

      const targetName = preferredName ?? selectedName()
      const target = mapped.find((s) => s.name === targetName) ?? mapped[0]
      if (target) {
        loadServerIntoForm(target)
      } else {
        selectedName.set(null)
      }
    } catch {
      // ignore offline errors
    } finally {
      mcpLoading.set(false)
      mcpLoaded.set(true)
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydratedCoreReady) {
      hydratedCoreReady = true
      queueMicrotask(() => void refreshMcp())
    } else if (!ready) {
      hydratedCoreReady = false
    }
  })

  try {
    const mcpClient = createMcpClient()
    const unsubStatus = mcpClient.onServerStatusChanged((ev) => {
      const name = ev.serverName || ev.name
      if (!name) return
      const phase = ev.lifecycleStatus
      if (phase === 'connecting' || phase === 'retrying') {
        busyServers.update((m) => ({ ...m, [name]: 'starting' }))
      } else {
        busyServers.update((m) => {
          if (!(name in m)) return m
          const next = { ...m }
          delete next[name]
          return next
        })
      }
      if (phase === 'failed' || phase === 'timeout') {
        serverErrors.update((m) => ({
          ...m,
          [name]: ev.message || tr('settings.mcp.error')
        }))
      } else if (ev.isRunning || phase === 'connected' || phase === 'stopped') {
        serverErrors.update((m) => {
          if (!(name in m)) return m
          const next = { ...m }
          delete next[name]
          return next
        })
      }
      servers.update((list) =>
        list.map((s) =>
          s.name === name
            ? {
                ...s,
                running: Boolean(ev.isRunning)
              }
            : s
        )
      )
    })
    const unsubAuth = mcpClient.onServerAuthChanged((ev) => {
      const serverName = ev.serverName || ev.status?.serverName
      const status = ev.status
      if (!serverName || !status) return
      const matchesOpenDialog = authCallbackOpen() && authCallbackServer() === serverName
      const matchesPendingStart =
        startingAuthFlow?.serverName === serverName &&
        startingAuthFlow.generation === authCallbackGeneration
      if (!matchesOpenDialog && !matchesPendingStart) {
        return
      }
      if (matchesPendingStart || submittingAuthCallbackGeneration === authCallbackGeneration) {
        if (status.authenticated || status.state === 'authenticated') {
          deferredAuthSuccess = { serverName, generation: authCallbackGeneration }
        }
        return
      }
      if (status.authenticated || status.state === 'authenticated') {
        closeAuthCallbackDialog()
        void refreshMcp(selectedName() ?? serverName)
        pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
      } else if (matchesOpenDialog && (status.state === 'error' || status.error)) {
        const msg = status.error || tr('settings.mcp.authFailed')
        if (authCallbackError() === msg) return
        authCallbackError.set(msg)
        pushToast({
          title: tr('settings.mcp.authFailed'),
          description: msg,
          tone: 'error'
        })
      }
    })
    cleanup(() => {
      unsubStatus()
      unsubAuth()
    })
  } catch {
    // Bridge not installed in standalone offline preview
  }

  // Load initial fallback form only in standalone offline preview
  if (isOfflinePreview) {
    loadServerIntoForm(FALLBACK_SERVERS[0])
  }

  const runningCount = () => servers().filter((s) => s.running).length
  const builtInCount = () => servers().filter((s) => s.isBuiltIn).length
  const customCount = () => servers().filter((s) => !s.isBuiltIn).length

  const filteredServers = () => {
    const q = searchQuery().trim().toLowerCase()
    const filter = activeFilter()
    return servers().filter((item) => {
      if (filter === 'running' && !item.running) return false
      if (filter === 'stopped' && item.running) return false
      if (filter === 'builtIn' && !item.isBuiltIn) return false
      if (filter === 'custom' && item.isBuiltIn) return false
      if (!q) return true
      const title = getLocalizedServerName(item).toLowerCase()
      const desc = getLocalizedServerDescription(item).toLowerCase()
      return (
        item.name.toLowerCase().includes(q) ||
        title.includes(q) ||
        desc.includes(q) ||
        item.config.type.toLowerCase().includes(q)
      )
    })
  }

  const serverTools = () => {
    const name = selectedName()
    if (!name) return []
    return allTools().filter((t) => t.server?.name === name)
  }

  const serverPrompts = () => {
    const name = selectedName()
    if (!name) return []
    return allPrompts().filter((p) => p.client?.name === name)
  }

  const serverResources = () => {
    const name = selectedName()
    if (!name) return []
    return allResources().filter((r) => r.client?.name === name)
  }

  const activeTool = () => {
    const list = serverTools()
    const picked = selectedToolName()
    return list.find((t) => t.function.name === picked) ?? list[0] ?? null
  }

  const isSelectedReadOnly = () => Boolean(selectedItem()?.isManaged)
  const isSelectedBuiltIn = () => Boolean(selectedItem()?.isBuiltIn)
  const isSelectedIdentityLocked = () => isSelectedReadOnly() || isSelectedBuiltIn()
  const selectedCredentialSpec = () => {
    const item = selectedItem()
    if (!item || !item.isBuiltIn) return null
    return BUILTIN_CREDENTIAL_SPECS[item.name] ?? null
  }
  const isBuildInFileSystem = () =>
    formType() === 'inmemory' && selectedName() === 'buildInFileSystem'
  const isRemoteType = () => formType() === 'http' || formType() === 'sse'
  const showNpmRegistryField = () =>
    formType() === 'stdio' && ['npx', 'node'].includes(formCommand().trim().toLowerCase())

  const handleToggleGlobal = async (enabled: boolean) => {
    mcpEnabled.set(enabled)
    if (coreStatus().state === 'ready') {
      await createMcpClient()
        .setMcpEnabled(enabled)
        .catch(() => {})
    }
  }

  const handleToggleServerEnabled = async (item: McpServerItem, enabled: boolean) => {
    if (busyServers()[item.name]) return
    busyServers.update((m) => ({ ...m, [item.name]: enabled ? 'starting' : 'stopping' }))
    serverErrors.update((m) => {
      if (!(item.name in m)) return m
      const next = { ...m }
      delete next[item.name]
      return next
    })
    servers.update((list) =>
      list.map((s) =>
        s.name === item.name
          ? { ...s, config: { ...s.config, enabled }, running: enabled ? s.running : false }
          : s
      )
    )
    if (coreStatus().state !== 'ready') {
      servers.update((list) =>
        list.map((s) => (s.name === item.name ? { ...s, running: enabled } : s))
      )
      busyServers.update((m) => {
        const next = { ...m }
        delete next[item.name]
        return next
      })
      return
    }
    try {
      await createMcpClient().setMcpServerEnabled(item.name, enabled)
      await refreshMcp(selectedName() ?? item.name)
      if (detailTab() === 'diagnostics' && selectedName() === item.name) {
        void refreshDiagnostics(item.name)
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      servers.update((list) =>
        list.map((s) =>
          s.name === item.name
            ? { ...s, config: { ...s.config, enabled: !enabled }, running: false }
            : s
        )
      )
      serverErrors.update((m) => ({ ...m, [item.name]: msg }))
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      busyServers.update((m) => {
        if (!(item.name in m)) return m
        const next = { ...m }
        delete next[item.name]
        return next
      })
    }
  }

  const validateBuiltinApiKeyDraft = (
    draftKey: string,
    credSpec: BuiltinCredentialSpec,
    requireNonEmpty: boolean
  ): string | null => {
    const field = `env.${credSpec.envKey}`
    if (!draftKey) {
      return requireNonEmpty ? tr('settings.mcp.serverForm.apiKeyEmptyError', { field }) : null
    }
    if (isPlaceholderApiKey(draftKey)) {
      return tr('settings.mcp.serverForm.apiKeyPlaceholderError', { field })
    }
    if (/\s/.test(draftKey)) {
      return tr('settings.mcp.serverForm.apiKeyWhitespaceError', { field })
    }
    return null
  }

  const handleSaveServer = async (options?: {
    requireBuiltinApiKey?: boolean
  }): Promise<boolean> => {
    const item = selectedItem()
    if (!item || item.isManaged) return false
    formError.set(null)

    const credSpec = item.isBuiltIn ? (BUILTIN_CREDENTIAL_SPECS[item.name] ?? null) : null
    if (item.isBuiltIn) {
      let nextEnv: Record<string, unknown>
      if (credSpec) {
        const draftKey = formBuiltinApiKey().trim()
        const validationMessage = validateBuiltinApiKeyDraft(
          draftKey,
          credSpec,
          Boolean(options?.requireBuiltinApiKey)
        )
        if (validationMessage) {
          builtinVerifyResult.set({ ok: false, message: validationMessage })
          return false
        }
        builtinVerifyResult.set(null)
        const existingEnv =
          item.config.env && typeof item.config.env === 'object' ? { ...item.config.env } : {}
        for (const aliasKey of credSpec.aliasKeys ?? []) {
          delete existingEnv[aliasKey]
        }
        existingEnv[credSpec.envKey] = draftKey
        nextEnv = existingEnv
      } else {
        const parsedEnv = parseEnvJson(formEnvJson())
        if (!parsedEnv.valid) {
          formError.set(tr('settings.mcp.serverForm.envInvalid'))
          return false
        }
        nextEnv = parsedEnv.env
      }

      const nextConfig: Partial<MCPServerConfig> = {
        icons: formIcon().trim() || '🔌',
        descriptions: formDescriptions().trim(),
        enabled: item.config.enabled,
        env: nextEnv
      }
      if (isBuildInFileSystem()) {
        nextConfig.args = formFolders().filter((f) => f.trim().length > 0)
      }

      saving.set(true)
      try {
        if (coreStatus().state === 'ready') {
          await createMcpClient().updateMcpServer(item.name, nextConfig)
          await refreshMcp(item.name)
        } else {
          servers.update((list) =>
            list.map((s) =>
              s.name === item.name ? { ...s, config: { ...s.config, ...nextConfig } } : s
            )
          )
          if (credSpec) {
            const savedKey = String(nextEnv[credSpec.envKey] ?? '')
            formBuiltinApiKey.set(savedKey)
            formBuiltinKeyConfigured.set(savedKey.length > 0)
          }
        }
        markSettingsDirty(false)
        pushToast({ title: tr('settings.mcp.saveSuccess'), tone: 'success', durationMs: 2000 })
        return true
      } catch (error) {
        const msg = error instanceof Error ? error.message : tr('settings.mcp.saveFailed')
        formError.set(credSpec ? redactSecretFromMessage(msg, formBuiltinApiKey()) : msg)
        return false
      } finally {
        saving.set(false)
      }
    }

    const type = formType()
    const remote = type === 'http' || type === 'sse'
    if (remote && !formBaseUrl().trim()) {
      formError.set(tr('settings.mcp.serverForm.baseUrlPlaceholder'))
      return false
    }
    if (!remote && type === 'stdio' && !formCommand().trim()) {
      formError.set(tr('settings.mcp.serverForm.commandRequired'))
      return false
    }

    const parsedEnv = parseEnvJson(formEnvJson())
    if (!remote && !parsedEnv.valid) {
      formError.set(tr('settings.mcp.serverForm.envInvalid'))
      return false
    }

    const parsedHeaders = parseKeyValueHeaders(formCustomHeaders())
    if (remote && !parsedHeaders.valid) {
      formError.set(tr('settings.mcp.serverForm.invalidKeyValueFormat'))
      return false
    }

    const nextArgs = isBuildInFileSystem()
      ? formFolders().filter((f) => f.trim().length > 0)
      : formArgsText()
          .split(/\r?\n/)
          .map((line) => line.trim())
          .filter(Boolean)

    const nextConfig: Partial<MCPServerConfig> = {
      type,
      icons: formIcon().trim() || '🔌',
      descriptions: formDescriptions().trim(),
      enabled: item.config.enabled
    }

    if (remote) {
      nextConfig.command = ''
      nextConfig.args = []
      nextConfig.env = {}
      nextConfig.baseUrl = formBaseUrl().trim()
      nextConfig.customHeaders = parsedHeaders.headers
      if (type === 'http') {
        const scopes = formAuthScopes()
          .split(/[\s,]+/)
          .map((s) => s.trim())
          .filter(Boolean)
        nextConfig.authorization = {
          mode: formAuthMode(),
          clientId: formAuthClientId().trim() || undefined,
          scopes: scopes.length > 0 ? scopes : undefined,
          authorizationServerIssuer: formAuthIssuer().trim() || undefined,
          protectedResourceUrl: formAuthProtectedResource().trim() || undefined,
          clientMetadataUrl: formAuthClientMetadataUrl().trim() || undefined
        }
      }
    } else {
      nextConfig.command = formCommand().trim()
      nextConfig.args = nextArgs
      nextConfig.env = parsedEnv.env
      nextConfig.cwd = formCwd().trim() || undefined
      nextConfig.inheritEnv = formInheritEnv()
      nextConfig.customNpmRegistry = showNpmRegistryField() ? formNpmRegistry().trim() : ''
    }

    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        await createMcpClient().updateMcpServer(item.name, nextConfig)
        await refreshMcp(item.name)
      } else {
        servers.update((list) =>
          list.map((s) =>
            s.name === item.name ? { ...s, config: { ...s.config, ...nextConfig } } : s
          )
        )
      }
      markSettingsDirty(false)
      pushToast({ title: tr('settings.mcp.saveSuccess'), tone: 'success', durationMs: 2000 })
      return true
    } catch (error) {
      formError.set(error instanceof Error ? error.message : tr('settings.mcp.saveFailed'))
      return false
    } finally {
      saving.set(false)
    }
  }

  const handleClearBuiltinKey = async () => {
    const item = selectedItem()
    const spec = selectedCredentialSpec()
    if (!item || !spec) return
    formError.set(null)
    builtinVerifyResult.set(null)
    const nextEnv =
      item.config.env && typeof item.config.env === 'object' ? { ...item.config.env } : {}
    for (const aliasKey of spec.aliasKeys ?? []) {
      delete nextEnv[aliasKey]
    }
    nextEnv[spec.envKey] = ''

    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        await createMcpClient().updateMcpServer(item.name, { env: nextEnv })
        await refreshMcp(item.name)
      } else {
        servers.update((list) =>
          list.map((s) =>
            s.name === item.name ? { ...s, config: { ...s.config, env: nextEnv } } : s
          )
        )
      }
      formBuiltinApiKey.set('')
      formBuiltinKeyConfigured.set(false)
      markSettingsDirty(false)
      pushToast({ title: tr('settings.mcp.saveSuccess'), tone: 'info', durationMs: 2000 })
    } catch (error) {
      formError.set(error instanceof Error ? error.message : tr('settings.mcp.saveFailed'))
    } finally {
      saving.set(false)
    }
  }

  const handleVerifyBuiltinSearch = async () => {
    const item = selectedItem()
    const spec = selectedCredentialSpec()
    if (!item || !spec) return
    builtinVerifyResult.set(null)

    const draftKey = formBuiltinApiKey().trim()
    const validationMessage = validateBuiltinApiKeyDraft(draftKey, spec, true)
    if (validationMessage) {
      builtinVerifyResult.set({
        ok: false,
        message: validationMessage
      })
      return
    }

    const savedKey = readConfiguredBuiltinKey(
      item.config.env as Record<string, unknown> | undefined,
      spec
    )
    if (draftKey !== savedKey) {
      const savedOk = await handleSaveServer({ requireBuiltinApiKey: true })
      if (!savedOk) return
    }

    const activeKey = formBuiltinApiKey().trim()
    const activeValidationMessage = validateBuiltinApiKeyDraft(activeKey, spec, true)
    if (activeValidationMessage) {
      builtinVerifyResult.set({
        ok: false,
        message: activeValidationMessage
      })
      return
    }

    if (coreStatus().state !== 'ready') {
      builtinVerifyResult.set({
        ok: false,
        message: tr('common.error.operationFailed')
      })
      return
    }

    builtinVerifyBusy.set(true)
    let startedTemporarily = false
    try {
      const client = createMcpClient()
      const current = selectedItem()
      if (current && !current.running) {
        await client.startServer(item.name)
        startedTemporarily = !current.config.enabled
      }
      const res = await client.callTool({
        id: `nsh-verify-${Date.now()}`,
        type: 'function',
        function: {
          name: spec.testTool,
          arguments: JSON.stringify(spec.testArgs)
        },
        server: {
          name: item.name,
          icons: item.config.icons || '',
          description: item.config.descriptions || ''
        }
      })
      const isErr = Boolean(
        res && typeof res === 'object' && 'rawData' in res && res.rawData?.isError
      )
      if (isErr) {
        const text =
          res && typeof res === 'object' && 'content' in res && typeof res.content === 'string'
            ? redactSecretFromMessage(res.content, activeKey)
            : tr('common.error.operationFailed')
        builtinVerifyResult.set({ ok: false, message: text })
      } else {
        builtinVerifyResult.set({
          ok: true,
          message: `${tr('settings.mcp.serverForm.credentialConfigured')} (${spec.testTool})`
        })
      }
    } catch (error) {
      const rawMsg = error instanceof Error ? error.message : String(error)
      builtinVerifyResult.set({
        ok: false,
        message: redactSecretFromMessage(rawMsg, activeKey)
      })
    } finally {
      if (startedTemporarily) {
        await createMcpClient()
          .stopServer(item.name)
          .catch(() => {})
      }
      builtinVerifyBusy.set(false)
    }
  }

  const handleConfirmDelete = async () => {
    const item = selectedItem()
    deleteConfirmOpen.set(false)
    if (!item || item.isBuiltIn) return
    try {
      if (coreStatus().state === 'ready') {
        await createMcpClient().removeMcpServer(item.name)
        await refreshMcp()
      } else {
        servers.update((list) => list.filter((s) => s.name !== item.name))
        const next = servers()[0]
        if (next) loadServerIntoForm(next)
        else selectedName.set(null)
      }
      pushToast({
        title: tr('settings.mcp.removeServer'),
        description: item.name,
        tone: 'info',
        durationMs: 2000
      })
    } catch (error) {
      pushToast({
        title: tr('mcp.errors.removeServerFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const handleAddFolder = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const res = await createDeviceClient().selectDirectory()
      if (!res.canceled && res.filePaths.length > 0) {
        const picked = res.filePaths[0]
        if (!formFolders().includes(picked)) {
          formFolders.update((list) => [...list, picked])
          markSettingsDirty(true)
        }
      }
    } catch (error) {
      pushToast({
        title: tr('settings.mcp.serverForm.selectFolderError'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const handleParseAddJson = () => {
    addJsonError.set(null)
    try {
      const parsed = parseMcpJsonSnippet(addJsonText())
      addName.set(parsed.serverName)
      addType.set(parsed.type === 'inmemory' ? 'stdio' : parsed.type)
      addIcon.set(parsed.icons)
      addDescriptions.set(parsed.descriptions)
      addCommand.set(parsed.command)
      addArgsText.set(parsed.args.join('\n'))
      addEnvJson.set(formatEnvJson(parsed.env))
      addBaseUrl.set(parsed.baseUrl)
      addCustomHeaders.set(formatKeyValueHeaders(parsed.customHeaders))
      addMode.set('manual')
      pushToast({
        title: tr('settings.mcp.serverForm.parseSuccess'),
        tone: 'success',
        durationMs: 1800
      })
    } catch (error) {
      addJsonError.set(
        error instanceof Error ? error.message : tr('settings.mcp.serverForm.parseError')
      )
    }
  }

  const handleAddServerSubmit = async () => {
    const name = addName().trim()
    if (!name) {
      addJsonError.set(tr('settings.mcp.serverForm.nameRequired'))
      return
    }
    const type = addType()
    const remote = type === 'http' || type === 'sse'
    if (remote && !addBaseUrl().trim()) {
      addJsonError.set(tr('settings.mcp.serverForm.baseUrlPlaceholder'))
      return
    }
    if (!remote && !addCommand().trim()) {
      addJsonError.set(tr('settings.mcp.serverForm.commandRequired'))
      return
    }
    const envParsed = parseEnvJson(addEnvJson())
    if (!remote && !envParsed.valid) {
      addJsonError.set(tr('settings.mcp.serverForm.envInvalid'))
      return
    }
    const headersParsed = parseKeyValueHeaders(addCustomHeaders())
    if (remote && !headersParsed.valid) {
      addJsonError.set(tr('settings.mcp.serverForm.invalidKeyValueFormat'))
      return
    }

    const config: MCPServerConfig = {
      type,
      command: remote ? '' : addCommand().trim(),
      args: remote
        ? []
        : addArgsText()
            .split(/\r?\n/)
            .map((line) => line.trim())
            .filter(Boolean),
      env: remote ? {} : envParsed.env,
      descriptions: addDescriptions().trim(),
      icons: addIcon().trim() || '🔌',
      baseUrl: remote ? addBaseUrl().trim() : undefined,
      customHeaders: remote ? headersParsed.headers : undefined,
      enabled: true
    }

    addSubmitting.set(true)
    addJsonError.set(null)
    try {
      if (coreStatus().state === 'ready') {
        await createMcpClient().addMcpServer(name, config)
        await refreshMcp(name)
      } else {
        const nextItem: McpServerItem = {
          name,
          config,
          running: false,
          isBuiltIn: false,
          isManaged: false
        }
        servers.update((list) => [...list.filter((s) => s.name !== name), nextItem])
        loadServerIntoForm(nextItem)
      }
      addName.set('')
      addDescriptions.set('')
      addArgsText.set('')
      addEnvJson.set('{}')
      addBaseUrl.set('')
      addCustomHeaders.set('')
      addJsonText.set('')
      addOpen.set(false)
      pushToast({ title: tr('settings.mcp.saveSuccess'), description: name, tone: 'success' })
    } catch (error) {
      addJsonError.set(error instanceof Error ? error.message : tr('mcp.errors.addServerFailed'))
    } finally {
      addSubmitting.set(false)
    }
  }

  const handleRunTool = async () => {
    const tool = activeTool()
    if (!tool || coreStatus().state !== 'ready') return
    runningTool.set(true)
    toolResult.set(null)
    try {
      const res = await createMcpClient().callTool({
        id: `nsh-debug-${Date.now()}`,
        type: 'function',
        function: {
          name: tool.function.name,
          arguments: toolArgsJson().trim() || '{}'
        },
        server: tool.server
      })
      toolResult.set(JSON.stringify(res, null, 2))
    } catch (error) {
      toolResult.set(error instanceof Error ? error.message : String(error))
    } finally {
      runningTool.set(false)
    }
  }

  const handleStartOAuth = async () => {
    const item = selectedItem()
    if (!item || coreStatus().state !== 'ready') return
    const generation = ++authCallbackGeneration
    startingAuthFlow = { serverName: item.name, generation }
    deferredAuthSuccess = null
    authCallbackError.set(null)
    authCallbackUrl.set('')
    try {
      const status = (await createMcpClient().startServerAuth(item.name)) as
        | (Awaited<ReturnType<ReturnType<typeof createMcpClient>['startServerAuth']>> & {
            authUrl?: string
            started?: boolean
          })
        | null
        | undefined
      if (generation !== authCallbackGeneration) return
      if (status?.authenticated || status?.state === 'authenticated') {
        closeAuthCallbackDialog()
        void refreshMcp(selectedName() ?? item.name)
        pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
        return
      }
      const authStarted =
        Boolean(status) &&
        status?.state === 'authenticating' &&
        !status?.error &&
        status?.started !== false &&
        (status?.authUrl === undefined ||
          (typeof status.authUrl === 'string' && status.authUrl.trim().length > 0))
      if (!authStarted) {
        closeAuthCallbackDialog()
        pushToast({
          title: tr('settings.mcp.authFailed'),
          description: status?.error || tr('settings.mcp.authFailed'),
          tone: 'error'
        })
        return
      }
      // Reconcile any authenticated event deferred during startServerAuth against live status
      // before opening the dialog so an earlier attempt finishing during server lookup cannot
      // discard a new sign-in while a genuinely fast loopback completion still auto-closes.
      if (hasDeferredAuthSuccess(item.name, generation)) {
        deferredAuthSuccess = null
        const latest = await createMcpClient()
          .getServerAuthStatus(item.name)
          .catch(() => null)
        if (generation !== authCallbackGeneration) return
        if (latest?.authenticated || latest?.state === 'authenticated') {
          closeAuthCallbackDialog()
          void refreshMcp(selectedName() ?? item.name)
          pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
          return
        }
      }
      startingAuthFlow = null
      deferredAuthSuccess = null
      authCallbackServer.set(item.name)
      authCallbackOpen.set(true)
      // Reconcile status once opened in case a fast loopback callback finished while startServerAuth was in flight.
      void createMcpClient()
        .getServerAuthStatus(item.name)
        .then((latest) => {
          if (
            generation !== authCallbackGeneration ||
            !authCallbackOpen() ||
            authCallbackServer() !== item.name ||
            submittingAuthCallbackGeneration === authCallbackGeneration ||
            !latest
          ) {
            return
          }
          if (latest.authenticated || latest.state === 'authenticated') {
            closeAuthCallbackDialog()
            void refreshMcp(selectedName() ?? item.name)
            pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
          } else if (latest.state === 'error' || latest.error) {
            const msg = latest.error || tr('settings.mcp.authFailed')
            if (authCallbackError() === msg) return
            authCallbackError.set(msg)
            pushToast({
              title: tr('settings.mcp.authFailed'),
              description: msg,
              tone: 'error'
            })
          }
        })
        .catch(() => {})
    } catch (error) {
      if (generation !== authCallbackGeneration) return
      closeAuthCallbackDialog()
      pushToast({
        title: tr('settings.mcp.authFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const reconcileManualCallbackFailure = async (
    serverName: string,
    generation: number,
    msg: string
  ) => {
    if (generation !== authCallbackGeneration) return
    const latest = hasDeferredAuthSuccess(serverName, generation)
      ? null
      : await createMcpClient()
          .getServerAuthStatus(serverName)
          .catch(() => null)
    if (generation !== authCallbackGeneration) return
    if (
      hasDeferredAuthSuccess(serverName, generation) ||
      latest?.authenticated ||
      latest?.state === 'authenticated'
    ) {
      closeAuthCallbackDialog()
      void refreshMcp(selectedName() ?? serverName)
      pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
      return
    }
    authCallbackError.set(msg)
    pushToast({
      title: tr('settings.mcp.authFailed'),
      description: msg,
      tone: 'error'
    })
  }

  const handleSubmitOAuthCallback = async () => {
    const serverName = authCallbackServer() ?? selectedItem()?.name
    const url = authCallbackUrl().trim()
    if (!serverName || !url || coreStatus().state !== 'ready') return
    const generation = authCallbackGeneration
    submittingAuthCallbackGeneration = generation
    deferredAuthSuccess = null
    authCallbackError.set(null)
    try {
      const status = await createMcpClient().completeServerAuthFromCallbackUrl(serverName, url)
      if (generation !== authCallbackGeneration) return
      if (!status?.authenticated || status.state === 'error' || status.error) {
        const msg = status?.error || tr('settings.mcp.authFailed')
        await reconcileManualCallbackFailure(serverName, generation, msg)
        return
      }
      closeAuthCallbackDialog()
      void refreshMcp(selectedName() ?? serverName)
      pushToast({ title: tr('settings.mcp.completeAuthentication'), tone: 'success' })
    } catch (error) {
      if (generation !== authCallbackGeneration) return
      const msg = error instanceof Error ? error.message : String(error)
      await reconcileManualCallbackFailure(serverName, generation, msg)
    } finally {
      if (submittingAuthCallbackGeneration === generation) {
        submittingAuthCallbackGeneration = null
      }
    }
  }

  const filterChips: Array<{ id: McpFilter; labelKey: string }> = [
    { id: 'all', labelKey: 'settings.mcp.center.filters.all' },
    { id: 'running', labelKey: 'settings.mcp.center.filters.running' },
    { id: 'stopped', labelKey: 'settings.mcp.center.filters.stopped' },
    { id: 'builtIn', labelKey: 'settings.mcp.center.filters.builtIn' },
    { id: 'custom', labelKey: 'settings.mcp.center.filters.custom' }
  ]

  return (
    <View testID="settings-mcp-page" class="flex-1 bg-background">
      <If when={marketOpen()}>
        <McpBuiltinMarket
          mcpEnabled={mcpEnabled()}
          onBack={() => {
            marketOpen.set(false)
            void refreshMcp()
          }}
          onInstalled={() => void refreshMcp()}
        />
      </If>

      <If when={!marketOpen()}>
        <View class="flex-1 bg-background">
          <View class="px-5 py-3.5 border-b border-border flex-row items-center justify-between gap-3 bg-background">
            <View class="flex-1 min-w-0 gap-0.5">
              <Text class="text-base font-semibold text-foreground">
                {tr('settings.mcp.center.title')}
              </Text>
              <View class="flex-row items-center gap-3 flex-wrap">
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.totalServers')}: {servers().length}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.center.running')}: {runningCount()}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.center.builtIn')}: {builtInCount()}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.center.custom')}: {customCount()}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {tr('mcp.tools.toolsCount', { count: allTools().length })}
                </Text>
              </View>
            </View>

            <View class="flex-row items-center gap-2 shrink-0">
              <Button
                testID="mcp-open-market-btn"
                variant="outline"
                size="sm"
                icon="blocks"
                label={tr('routes.settings-mcp-market')}
                onPress={() => marketOpen.set(true)}
              />
              <Button
                variant="outline"
                size="sm"
                icon="package"
                label={tr('settings.mcp.npmRegistry.title')}
                onPress={() => npmDialogOpen.set(true)}
              />
              <Button
                variant="outline"
                size="sm"
                icon="refresh-cw"
                label={tr('mcp.tools.refresh')}
                loading={mcpLoading()}
                onPress={() => void refreshMcp()}
              />
              <Button
                testID="mcp-add-server-btn"
                variant="primary"
                size="sm"
                icon="plus"
                label={tr('settings.mcp.addServer')}
                onPress={() => {
                  addJsonError.set(null)
                  addMode.set('manual')
                  addOpen.set(true)
                }}
              />
              <Switch
                testID="mcp-global-switch"
                checked={mcpEnabled()}
                accessibilityLabel={tr('settings.mcp.enabledTitle')}
                onChange={(v) => void handleToggleGlobal(v)}
              />
            </View>
          </View>

          <If when={!mcpEnabled()}>
            <View class="flex-1 items-center justify-center p-8 gap-2">
              <Icon name="server" size={28} color={token('muted-foreground')} />
              <Text class="text-sm text-muted-foreground">{tr('settings.mcp.enableToAccess')}</Text>
            </View>
          </If>

          <If when={mcpEnabled()}>
            <View class="flex-1 flex-row min-h-0">
              <View class="w-64 border-r border-border bg-sidebar/40 min-h-0">
                <View class="p-3 border-b border-border gap-2">
                  <Input
                    testID="mcp-server-search-input"
                    value={searchQuery()}
                    placeholder={tr('settings.mcp.center.searchPlaceholder')}
                    onChange={(v) => searchQuery.set(v)}
                  />
                  <View class="flex-row items-center gap-1">
                    <Each of={filterChips}>
                      {(chip) => (
                        <BaseButton
                          onPress={() => activeFilter.set(chip().id)}
                          class={
                            activeFilter() === chip().id
                              ? 'px-1.5 py-0.5 rounded bg-primary'
                              : 'px-1.5 py-0.5 rounded border border-border bg-card hover:bg-accent'
                          }
                        >
                          <Text
                            style={{ fontSize: 11 }}
                            class={
                              activeFilter() === chip().id
                                ? 'font-medium text-primary-foreground'
                                : 'text-muted-foreground'
                            }
                          >
                            {tr(chip().labelKey)}
                          </Text>
                        </BaseButton>
                      )}
                    </Each>
                  </View>
                </View>

                <Scroll class="flex-1">
                  <View class="p-2.5 gap-1.5">
                    <If when={!mcpLoaded() && mcpLoading() && servers().length === 0}>
                      <View class="gap-2">
                        <Skeleton class="h-12 rounded-lg" />
                        <Skeleton class="h-12 rounded-lg" />
                        <Skeleton class="h-12 rounded-lg" />
                        <Skeleton class="h-12 rounded-lg" />
                        <Skeleton class="h-12 rounded-lg" />
                      </View>
                    </If>
                    <Each of={filteredServers()}>
                      {(item) => {
                        const isSelected = () => selectedName() === item().name
                        const isEnabled = () => item().config.enabled !== false
                        const busyState = () => busyServers()[item().name]
                        const hasError = () => Boolean(serverErrors()[item().name])
                        return (
                          <View
                            class={
                              isSelected()
                                ? 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-lg border border-primary bg-accent/40'
                                : 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-lg border border-transparent hover:bg-accent/30'
                            }
                          >
                            <BaseButton
                              testID={`mcp-server-row-${item().name}`}
                              onPress={() => {
                                loadServerIntoForm(item())
                                if (detailTab() === 'diagnostics') {
                                  void refreshDiagnostics(item().name)
                                }
                              }}
                              class="flex-1 min-w-0 flex-row items-center gap-2"
                            >
                              <Text class="text-sm shrink-0">{item().config.icons || '🔌'}</Text>
                              <View class="flex-1 min-w-0 gap-0.5">
                                <Text class="text-xs font-medium text-foreground truncate">
                                  {getLocalizedServerName(item())}
                                </Text>
                                <View class="flex-row items-center gap-1.5">
                                  <View
                                    class={busyState() ? 'animate-pulse' : undefined}
                                    style={{
                                      width: 6,
                                      height: 6,
                                      borderRadius: 3,
                                      backgroundColor: busyState()
                                        ? token('warning')
                                        : hasError()
                                          ? token('destructive')
                                          : item().running
                                            ? token('success')
                                            : token('muted-foreground')
                                    }}
                                  />
                                  <Text class="text-xs text-muted-foreground truncate">
                                    {busyState() === 'starting'
                                      ? tr('settings.mcp.starting')
                                      : busyState() === 'stopping'
                                        ? tr('common.loading')
                                        : item().config.type}
                                  </Text>
                                </View>
                              </View>
                            </BaseButton>
                            <Switch
                              checked={isEnabled()}
                              disabled={Boolean(busyState())}
                              onChange={(checked) =>
                                void handleToggleServerEnabled(item(), checked)
                              }
                            />
                          </View>
                        )
                      }}
                    </Each>

                    <If when={mcpLoaded() && filteredServers().length === 0}>
                      <Text class="px-2 py-6 text-xs text-muted-foreground text-center">
                        {tr('settings.mcp.center.noResults')}
                      </Text>
                    </If>
                  </View>
                </Scroll>
              </View>

              <View testID="mcp-server-detail-panel" class="flex-1 min-w-0 min-h-0 bg-background">
                <If when={!mcpLoaded() && mcpLoading()}>
                  <View class="p-6 gap-4 max-w-3xl">
                    <Skeleton class="h-10 w-64 rounded-lg" />
                    <Skeleton class="h-28 rounded-xl" />
                    <Skeleton class="h-44 rounded-xl" />
                  </View>
                </If>

                <If when={mcpLoaded() && !selectedItem()}>
                  <View class="flex-1 items-center justify-center p-8 gap-2">
                    <Icon name="server" size={28} color={token('muted-foreground')} />
                    <Text class="text-sm font-medium text-foreground">
                      {tr('settings.mcp.noServersFound')}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.mcp.noServersDescription')}
                    </Text>
                  </View>
                </If>

                <If when={selectedItem()}>
                  {(item) => {
                    const detailBusy = () => busyServers()[item().name]
                    const detailError = () => serverErrors()[item().name]
                    const detailEnabled = () => item().config.enabled !== false
                    return (
                      <View class="flex-1 min-h-0">
                        <View class="px-5 py-3.5 border-b border-border gap-3">
                          <View class="flex-row items-start justify-between gap-3">
                            <View class="flex-1 min-w-0 gap-1">
                              <View class="flex-row items-center gap-2 min-w-0">
                                <Text class="text-base shrink-0">
                                  {item().config.icons || '🔌'}
                                </Text>
                                <Text class="text-base font-semibold text-foreground truncate flex-1">
                                  {getLocalizedServerName(item())}
                                </Text>
                              </View>
                              <View class="flex-row items-center gap-2 flex-wrap">
                                <Badge label={item().config.type} variant="outline" />
                                <StatusPill
                                  status={
                                    detailBusy()
                                      ? 'connecting'
                                      : detailError()
                                        ? 'error'
                                        : item().running
                                          ? 'connected'
                                          : 'idle'
                                  }
                                  label={
                                    detailBusy() === 'starting'
                                      ? tr('settings.mcp.starting')
                                      : detailBusy() === 'stopping'
                                        ? tr('common.loading')
                                        : detailError()
                                          ? tr('settings.mcp.error')
                                          : item().running
                                            ? tr('settings.mcp.running')
                                            : tr('settings.mcp.stopped')
                                  }
                                />
                                <If when={item().isBuiltIn}>
                                  <Badge
                                    label={tr('settings.mcp.center.builtIn')}
                                    variant="secondary"
                                  />
                                </If>
                                <Text class="text-xs text-muted-foreground truncate flex-1">
                                  {getLocalizedServerDescription(item()) ||
                                    formatServerSummaryCommand(item().config)}
                                </Text>
                              </View>
                            </View>

                            <View class="flex-row items-center gap-2 shrink-0">
                              <Switch
                                testID="mcp-server-detail-switch"
                                checked={detailEnabled()}
                                disabled={Boolean(detailBusy())}
                                accessibilityLabel={getLocalizedServerName(item())}
                                onChange={(checked) =>
                                  void handleToggleServerEnabled(item(), checked)
                                }
                              />
                              <If when={!item().isManaged && detailTab() === 'config'}>
                                <Button
                                  testID="mcp-server-save-btn"
                                  variant="primary"
                                  size="sm"
                                  icon="save"
                                  label={tr('common.save')}
                                  loading={saving()}
                                  onPress={() => void handleSaveServer()}
                                />
                              </If>
                              <If when={!item().isBuiltIn}>
                                <Button
                                  testID="mcp-server-delete-btn"
                                  variant="destructive"
                                  size="icon"
                                  icon="trash-2"
                                  accessibilityLabel={tr('settings.mcp.removeServer')}
                                  onPress={() => deleteConfirmOpen.set(true)}
                                />
                              </If>
                            </View>
                          </View>

                          <If when={Boolean(detailError())}>
                            <InlineError message={detailError()!} />
                          </If>

                          <View class="flex-row items-center gap-1.5">
                            <BaseButton
                              testID="mcp-tab-config"
                              onPress={() => detailTab.set('config')}
                              class={
                                detailTab() === 'config'
                                  ? 'flex-row items-center gap-1 px-2.5 py-1 rounded-md bg-primary'
                                  : 'flex-row items-center gap-1 px-2.5 py-1 rounded-md border border-border bg-card hover:bg-accent'
                              }
                            >
                              <Icon
                                name="settings"
                                size={12}
                                color={
                                  detailTab() === 'config'
                                    ? token('primary-foreground')
                                    : token('muted-foreground')
                                }
                              />
                              <Text
                                class={
                                  detailTab() === 'config'
                                    ? 'text-xs font-medium text-primary-foreground'
                                    : 'text-xs text-foreground'
                                }
                              >
                                {tr('settings.mcp.editServer')}
                              </Text>
                            </BaseButton>

                            <BaseButton
                              testID="mcp-tab-tools"
                              onPress={() => detailTab.set('tools')}
                              class={
                                detailTab() === 'tools'
                                  ? 'flex-row items-center gap-1 px-2.5 py-1 rounded-md bg-primary'
                                  : 'flex-row items-center gap-1 px-2.5 py-1 rounded-md border border-border bg-card hover:bg-accent'
                              }
                            >
                              <Icon
                                name="wrench"
                                size={12}
                                color={
                                  detailTab() === 'tools'
                                    ? token('primary-foreground')
                                    : token('muted-foreground')
                                }
                              />
                              <Text
                                class={
                                  detailTab() === 'tools'
                                    ? 'text-xs font-medium text-primary-foreground'
                                    : 'text-xs text-foreground'
                                }
                              >
                                {tr('settings.mcp.tabs.tools')} ({serverTools().length})
                              </Text>
                            </BaseButton>

                            <BaseButton
                              testID="mcp-tab-prompts"
                              onPress={() => detailTab.set('prompts')}
                              class={
                                detailTab() === 'prompts'
                                  ? 'flex-row items-center gap-1 px-2.5 py-1 rounded-md bg-primary'
                                  : 'flex-row items-center gap-1 px-2.5 py-1 rounded-md border border-border bg-card hover:bg-accent'
                              }
                            >
                              <Icon
                                name="message-square"
                                size={12}
                                color={
                                  detailTab() === 'prompts'
                                    ? token('primary-foreground')
                                    : token('muted-foreground')
                                }
                              />
                              <Text
                                class={
                                  detailTab() === 'prompts'
                                    ? 'text-xs font-medium text-primary-foreground'
                                    : 'text-xs text-foreground'
                                }
                              >
                                {tr('settings.mcp.tabs.prompts')} ({serverPrompts().length})
                              </Text>
                            </BaseButton>

                            <BaseButton
                              testID="mcp-tab-resources"
                              onPress={() => detailTab.set('resources')}
                              class={
                                detailTab() === 'resources'
                                  ? 'flex-row items-center gap-1 px-2.5 py-1 rounded-md bg-primary'
                                  : 'flex-row items-center gap-1 px-2.5 py-1 rounded-md border border-border bg-card hover:bg-accent'
                              }
                            >
                              <Icon
                                name="folder"
                                size={12}
                                color={
                                  detailTab() === 'resources'
                                    ? token('primary-foreground')
                                    : token('muted-foreground')
                                }
                              />
                              <Text
                                class={
                                  detailTab() === 'resources'
                                    ? 'text-xs font-medium text-primary-foreground'
                                    : 'text-xs text-foreground'
                                }
                              >
                                {tr('settings.mcp.tabs.resources')} ({serverResources().length})
                              </Text>
                            </BaseButton>

                            <BaseButton
                              testID="mcp-tab-diagnostics"
                              onPress={() => {
                                detailTab.set('diagnostics')
                                void refreshDiagnostics(item().name)
                              }}
                              class={
                                detailTab() === 'diagnostics'
                                  ? 'flex-row items-center gap-1 px-2.5 py-1 rounded-md bg-primary'
                                  : 'flex-row items-center gap-1 px-2.5 py-1 rounded-md border border-border bg-card hover:bg-accent'
                              }
                            >
                              <Icon
                                name="activity"
                                size={12}
                                color={
                                  detailTab() === 'diagnostics'
                                    ? token('primary-foreground')
                                    : token('muted-foreground')
                                }
                              />
                              <Text
                                class={
                                  detailTab() === 'diagnostics'
                                    ? 'text-xs font-medium text-primary-foreground'
                                    : 'text-xs text-foreground'
                                }
                              >
                                {tr('settings.mcp.diagnostics.title')}
                              </Text>
                            </BaseButton>
                          </View>
                        </View>

                        <Scroll class="flex-1">
                          <View class="p-6 gap-4 max-w-3xl">
                            <If when={detailTab() === 'config'}>
                              <If when={item().isManaged}>
                                <View class="rounded-lg border border-info bg-info-bg px-4 py-3 gap-0.5">
                                  <Text class="text-xs font-semibold text-foreground">
                                    {tr('settings.mcp.managedServerReadOnly')}
                                  </Text>
                                  <Text class="text-xs text-muted-foreground">
                                    {tr('settings.mcp.managedServerReadOnlyDesc')}
                                  </Text>
                                </View>
                              </If>

                              <If when={Boolean(formError())}>
                                <View class="rounded-lg border border-destructive bg-card px-4 py-2.5">
                                  <Text class="text-xs text-destructive">{formError()}</Text>
                                </View>
                              </If>

                              <If when={selectedCredentialSpec()}>
                                {(spec) => (
                                  <SettingsSectionCard
                                    title={tr('settings.knowledgeBase.apiKey')}
                                    action={
                                      <View testID="mcp-builtin-apikey-status-badge">
                                        <Badge
                                          label={
                                            formBuiltinKeyConfigured()
                                              ? tr('settings.mcp.serverForm.credentialConfigured')
                                              : tr('settings.mcp.serverForm.apiKeyRequiredStatus')
                                          }
                                          variant={
                                            formBuiltinKeyConfigured() ? 'success' : 'warning'
                                          }
                                        />
                                      </View>
                                    }
                                  >
                                    <If
                                      when={!formBuiltinKeyConfigured() && !builtinVerifyResult()}
                                    >
                                      <View
                                        testID="mcp-builtin-apikey-missing-hint"
                                        class="rounded-md border border-warning bg-muted/40 px-3 py-2 flex-row items-center gap-2"
                                      >
                                        <Icon
                                          name="alert-triangle"
                                          size={14}
                                          color={token('warning')}
                                        />
                                        <Text class="text-xs text-foreground flex-1">
                                          {tr('settings.mcp.serverForm.apiKeyRequiredHint', {
                                            field: `env.${spec().envKey}`
                                          })}
                                        </Text>
                                      </View>
                                    </If>

                                    <Input
                                      testID="mcp-builtin-apikey-input"
                                      label={spec().label}
                                      value={formBuiltinApiKey()}
                                      placeholder={spec().placeholder}
                                      masked
                                      onChange={(v) => {
                                        formBuiltinApiKey.set(v)
                                        builtinVerifyResult.set(null)
                                        markSettingsDirty(true)
                                      }}
                                    />

                                    <View class="flex-row items-center gap-2 flex-wrap">
                                      <Button
                                        testID="mcp-builtin-apikey-save-btn"
                                        variant="primary"
                                        size="sm"
                                        icon="save"
                                        label={tr('common.save')}
                                        loading={saving()}
                                        onPress={() =>
                                          void handleSaveServer({ requireBuiltinApiKey: true })
                                        }
                                      />
                                      <Button
                                        testID="mcp-builtin-apikey-test-btn"
                                        variant="outline"
                                        size="sm"
                                        icon="play"
                                        label={tr('settings.provider.verifyKey')}
                                        loading={builtinVerifyBusy()}
                                        onPress={() => void handleVerifyBuiltinSearch()}
                                      />
                                      <Button
                                        testID="mcp-builtin-apikey-clear-btn"
                                        variant="ghost"
                                        size="sm"
                                        icon="x"
                                        label={tr('common.clear')}
                                        disabled={
                                          saving() ||
                                          (!formBuiltinKeyConfigured() &&
                                            !formBuiltinApiKey().trim())
                                        }
                                        onPress={() => void handleClearBuiltinKey()}
                                      />
                                    </View>

                                    <If when={builtinVerifyResult()}>
                                      {(res) => (
                                        <View
                                          testID="mcp-builtin-apikey-verify-result"
                                          class={
                                            res().ok
                                              ? 'rounded-md border border-success bg-muted/30 px-3 py-2 flex-row items-center gap-2'
                                              : 'rounded-md border border-destructive bg-card px-3 py-2 flex-row items-center gap-2'
                                          }
                                        >
                                          <Icon
                                            name={res().ok ? 'check-circle-2' : 'alert-circle'}
                                            size={14}
                                            color={
                                              res().ok ? token('success') : token('destructive')
                                            }
                                          />
                                          <Text
                                            class={
                                              res().ok
                                                ? 'text-xs text-foreground flex-1'
                                                : 'text-xs text-destructive flex-1'
                                            }
                                          >
                                            {res().message}
                                          </Text>
                                        </View>
                                      )}
                                    </If>
                                  </SettingsSectionCard>
                                )}
                              </If>

                              <SettingsSectionCard
                                title={tr('settings.mcp.editServerDialog.title')}
                              >
                                <View class="flex-row gap-3">
                                  <Input
                                    label={tr('settings.mcp.serverForm.name')}
                                    value={item().name}
                                    readonly
                                    class="flex-1"
                                  />
                                  <Input
                                    label={tr('settings.mcp.serverForm.icons')}
                                    value={formIcon()}
                                    readonly={isSelectedReadOnly()}
                                    style={{ width: 96 }}
                                    onChange={(v) => {
                                      formIcon.set(v)
                                      markSettingsDirty(true)
                                    }}
                                  />
                                </View>

                                <Input
                                  label={tr('settings.mcp.serverForm.descriptions')}
                                  value={formDescriptions()}
                                  placeholder={tr(
                                    'settings.mcp.serverForm.descriptionsPlaceholder'
                                  )}
                                  readonly={isSelectedReadOnly()}
                                  onChange={(v) => {
                                    formDescriptions.set(v)
                                    markSettingsDirty(true)
                                  }}
                                />

                                <Select
                                  label={tr('settings.mcp.serverForm.type')}
                                  value={formType()}
                                  disabled={isSelectedIdentityLocked() || formType() === 'inmemory'}
                                  items={[
                                    {
                                      value: 'stdio',
                                      title: tr('settings.mcp.serverForm.typeStdio')
                                    },
                                    {
                                      value: 'http',
                                      title: tr('settings.mcp.serverForm.typeHttp')
                                    },
                                    { value: 'sse', title: tr('settings.mcp.serverForm.typeSse') },
                                    {
                                      value: 'inmemory',
                                      title: tr('settings.mcp.serverForm.typeInMemory')
                                    }
                                  ]}
                                  onChange={(v) => {
                                    if (v) {
                                      formType.set(v as McpTransportType)
                                      markSettingsDirty(true)
                                    }
                                  }}
                                />
                              </SettingsSectionCard>

                              <If when={!isRemoteType()}>
                                <SettingsSectionCard title={tr('settings.mcp.localProcess')}>
                                  <If when={formType() === 'stdio' || isSelectedBuiltIn()}>
                                    <Input
                                      testID="mcp-detail-command-input"
                                      label={tr('settings.mcp.serverForm.command')}
                                      value={formCommand()}
                                      placeholder={tr('settings.mcp.serverForm.commandPlaceholder')}
                                      readonly={isSelectedIdentityLocked()}
                                      onChange={(v) => {
                                        formCommand.set(v)
                                        markSettingsDirty(true)
                                      }}
                                    />
                                  </If>

                                  <If when={isBuildInFileSystem()}>
                                    <View class="gap-2">
                                      <View class="flex-row items-center justify-between">
                                        <Text class="text-xs font-medium text-foreground">
                                          {tr('settings.mcp.serverForm.folders')}
                                        </Text>
                                        <Button
                                          variant="outline"
                                          size="sm"
                                          icon="folder-plus"
                                          label={tr('settings.mcp.serverForm.addFolder')}
                                          onPress={() => void handleAddFolder()}
                                        />
                                      </View>
                                      <If when={formFolders().length === 0}>
                                        <Text class="text-xs text-muted-foreground">
                                          {tr('settings.mcp.serverForm.noFoldersSelected')}
                                        </Text>
                                      </If>
                                      <Each of={formFolders()}>
                                        {(folder) => (
                                          <View class="flex-row items-center justify-between gap-2 rounded-md border border-border bg-muted/40 px-3 py-1.5">
                                            <Text class="text-xs text-foreground flex-1 truncate">
                                              {folder()}
                                            </Text>
                                            <Button
                                              variant="ghost"
                                              size="icon"
                                              icon="x"
                                              accessibilityLabel="Remove folder"
                                              onPress={() => {
                                                formFolders.update((list) =>
                                                  list.filter((f) => f !== folder())
                                                )
                                                markSettingsDirty(true)
                                              }}
                                            />
                                          </View>
                                        )}
                                      </Each>
                                    </View>
                                  </If>

                                  <If when={!isBuildInFileSystem() && !isSelectedBuiltIn()}>
                                    <TextArea
                                      testID="mcp-detail-args-input"
                                      label={tr('settings.mcp.serverForm.args')}
                                      value={formArgsText()}
                                      placeholder={tr('settings.mcp.serverForm.argsPlaceholder')}
                                      readonly={isSelectedIdentityLocked()}
                                      minHeight={84}
                                      onChange={(v) => {
                                        formArgsText.set(v)
                                        markSettingsDirty(true)
                                      }}
                                    />
                                  </If>

                                  <If when={!selectedCredentialSpec()}>
                                    <TextArea
                                      testID="mcp-detail-env-input"
                                      label={tr('settings.mcp.serverForm.env')}
                                      value={formEnvJson()}
                                      placeholder={tr('settings.mcp.serverForm.envPlaceholder')}
                                      readonly={isSelectedReadOnly()}
                                      minHeight={92}
                                      onChange={(v) => {
                                        formEnvJson.set(v)
                                        markSettingsDirty(true)
                                      }}
                                    />
                                  </If>

                                  <If when={showNpmRegistryField()}>
                                    <Input
                                      label={tr('settings.mcp.serverForm.npmRegistry')}
                                      value={formNpmRegistry()}
                                      placeholder={tr(
                                        'settings.mcp.serverForm.npmRegistryPlaceholder'
                                      )}
                                      readonly={isSelectedReadOnly()}
                                      onChange={(v) => {
                                        formNpmRegistry.set(v)
                                        markSettingsDirty(true)
                                      }}
                                    />
                                  </If>

                                  <If when={formType() === 'stdio'}>
                                    <View class="flex-row gap-3">
                                      <Input
                                        label="Working Directory (cwd)"
                                        value={formCwd()}
                                        placeholder="/path/to/workspace"
                                        readonly={isSelectedReadOnly()}
                                        class="flex-1"
                                        onChange={(v) => {
                                          formCwd.set(v)
                                          markSettingsDirty(true)
                                        }}
                                      />
                                      <View style={{ width: 180 }}>
                                        <Select
                                          label="Env Inheritance"
                                          value={formInheritEnv()}
                                          disabled={isSelectedReadOnly()}
                                          items={[
                                            { value: 'legacy', title: 'Legacy (full env)' },
                                            { value: 'minimal', title: 'Minimal (safe)' }
                                          ]}
                                          onChange={(v) => {
                                            if (v === 'legacy' || v === 'minimal') {
                                              formInheritEnv.set(v)
                                              markSettingsDirty(true)
                                            }
                                          }}
                                        />
                                      </View>
                                    </View>
                                  </If>
                                </SettingsSectionCard>
                              </If>

                              <If when={isRemoteType()}>
                                <SettingsSectionCard title={tr('settings.mcp.httpServer')}>
                                  <Input
                                    testID="mcp-detail-baseurl-input"
                                    label={tr('settings.mcp.serverForm.baseUrl')}
                                    value={formBaseUrl()}
                                    placeholder={tr('settings.mcp.serverForm.baseUrlPlaceholder')}
                                    readonly={isSelectedReadOnly()}
                                    onChange={(v) => {
                                      formBaseUrl.set(v)
                                      markSettingsDirty(true)
                                    }}
                                  />

                                  <If when={formType() === 'sse'}>
                                    <Text class="text-xs text-muted-foreground">
                                      {tr('settings.mcp.serverForm.sseMigrationHint')}
                                    </Text>
                                  </If>

                                  <TextArea
                                    testID="mcp-detail-headers-input"
                                    label={tr('settings.mcp.serverForm.customHeaders')}
                                    value={formCustomHeaders()}
                                    placeholder={'Authorization=Bearer ...\nX-Custom-Header=value'}
                                    readonly={isSelectedReadOnly()}
                                    minHeight={84}
                                    onChange={(v) => {
                                      formCustomHeaders.set(v)
                                      markSettingsDirty(true)
                                    }}
                                  />

                                  <If when={formType() === 'http'}>
                                    <View class="gap-3 pt-2 border-t border-border">
                                      <View class="flex-row items-center justify-between gap-2">
                                        <View class="flex-1">
                                          <Select
                                            label={tr('settings.mcp.serverForm.authorizationMode')}
                                            value={formAuthMode()}
                                            disabled={isSelectedReadOnly()}
                                            items={[
                                              {
                                                value: 'interactive',
                                                title: tr(
                                                  'settings.mcp.serverForm.authorizationInteractive'
                                                )
                                              },
                                              {
                                                value: 'none',
                                                title: tr(
                                                  'settings.mcp.serverForm.authorizationNone'
                                                )
                                              },
                                              {
                                                value: 'client_credentials',
                                                title: tr(
                                                  'settings.mcp.serverForm.authorizationClientCredentials'
                                                )
                                              },
                                              {
                                                value: 'private_key_jwt',
                                                title: tr(
                                                  'settings.mcp.serverForm.authorizationPrivateKeyJwt'
                                                )
                                              },
                                              {
                                                value: 'cross_app_access',
                                                title: tr(
                                                  'settings.mcp.serverForm.authorizationEnterprise'
                                                )
                                              }
                                            ]}
                                            onChange={(v) => {
                                              if (v) {
                                                formAuthMode.set(v as McpAuthorizationMode)
                                                markSettingsDirty(true)
                                              }
                                            }}
                                          />
                                        </View>
                                        <View class="flex-row items-center gap-1.5 pt-4">
                                          <Button
                                            variant="outline"
                                            size="sm"
                                            icon="key"
                                            label={tr('settings.mcp.authenticate')}
                                            disabled={
                                              formAuthMode() === 'none' ||
                                              !(
                                                formBaseUrl().trim() ||
                                                item().config.baseUrl?.trim()
                                              )
                                            }
                                            onPress={() => void handleStartOAuth()}
                                          />
                                          <Button
                                            variant="ghost"
                                            size="sm"
                                            icon="log-out"
                                            label={tr('settings.mcp.enterpriseProfiles.signOut')}
                                            onPress={() => {
                                              if (coreStatus().state === 'ready') {
                                                void createMcpClient()
                                                  .logoutServerAuth(item().name)
                                                  .then(() =>
                                                    pushToast({
                                                      title: tr(
                                                        'settings.mcp.enterpriseProfiles.signOut'
                                                      ),
                                                      tone: 'info'
                                                    })
                                                  )
                                              }
                                            }}
                                          />
                                        </View>
                                      </View>

                                      <If when={formAuthMode() !== 'none'}>
                                        <View class="gap-2.5">
                                          <View class="flex-row gap-3">
                                            <Input
                                              label={tr('settings.mcp.enterpriseProfiles.clientId')}
                                              value={formAuthClientId()}
                                              readonly={isSelectedReadOnly()}
                                              class="flex-1"
                                              onChange={(v) => {
                                                formAuthClientId.set(v)
                                                markSettingsDirty(true)
                                              }}
                                            />
                                            <Input
                                              label={tr('settings.mcp.enterpriseProfiles.scopes')}
                                              value={formAuthScopes()}
                                              placeholder="read write"
                                              readonly={isSelectedReadOnly()}
                                              class="flex-1"
                                              onChange={(v) => {
                                                formAuthScopes.set(v)
                                                markSettingsDirty(true)
                                              }}
                                            />
                                          </View>
                                          <Input
                                            label={tr('settings.mcp.enterpriseProfiles.issuer')}
                                            value={formAuthIssuer()}
                                            placeholder="https://auth.example.com"
                                            readonly={isSelectedReadOnly()}
                                            onChange={(v) => {
                                              formAuthIssuer.set(v)
                                              markSettingsDirty(true)
                                            }}
                                          />
                                          <Input
                                            label="Protected Resource URL"
                                            value={formAuthProtectedResource()}
                                            placeholder="https://api.example.com/mcp"
                                            readonly={isSelectedReadOnly()}
                                            onChange={(v) => {
                                              formAuthProtectedResource.set(v)
                                              markSettingsDirty(true)
                                            }}
                                          />
                                        </View>
                                      </If>
                                    </View>
                                  </If>
                                </SettingsSectionCard>
                              </If>
                            </If>

                            <If when={detailTab() === 'tools'}>
                              <SettingsSectionCard
                                title={`${tr('mcp.tools.availableTools')} (${serverTools().length})`}
                                description={tr('mcp.tools.dialogDescription')}
                              >
                                <If when={serverTools().length === 0}>
                                  <Text class="text-xs text-muted-foreground">
                                    {tr('mcp.tools.noToolsAvailable')}
                                  </Text>
                                </If>
                                <If when={serverTools().length > 0}>
                                  <View class="flex-row flex-wrap gap-1.5">
                                    <Each of={serverTools()}>
                                      {(tool) => {
                                        const isPicked = () =>
                                          activeTool()?.function.name === tool().function.name
                                        return (
                                          <BaseButton
                                            onPress={() => {
                                              selectedToolName.set(tool().function.name)
                                              toolArgsJson.set('{}')
                                              toolResult.set(null)
                                            }}
                                            class={
                                              isPicked()
                                                ? 'px-2.5 py-1 rounded-md bg-primary'
                                                : 'px-2.5 py-1 rounded-md border border-border bg-background hover:bg-accent'
                                            }
                                          >
                                            <Text
                                              class={
                                                isPicked()
                                                  ? 'text-xs font-medium text-primary-foreground'
                                                  : 'text-xs text-foreground'
                                              }
                                            >
                                              {tool().function.name}
                                            </Text>
                                          </BaseButton>
                                        )
                                      }}
                                    </Each>
                                  </View>

                                  <If when={activeTool()}>
                                    {(tool) => (
                                      <View class="gap-3 pt-3 border-t border-border">
                                        <View class="gap-1">
                                          <Text class="text-sm font-semibold text-foreground">
                                            {tool().function.name}
                                          </Text>
                                          <Text class="text-xs text-muted-foreground">
                                            {tool().function.description ||
                                              tr('mcp.tools.noDescription')}
                                          </Text>
                                        </View>

                                        <View class="rounded-md border border-border bg-muted/40 p-2.5 gap-1">
                                          <Text class="text-xs font-medium text-muted-foreground">
                                            {tr('mcp.tools.parameters')}
                                          </Text>
                                          <Text class="text-xs font-mono text-foreground">
                                            {JSON.stringify(
                                              tool().function.parameters ?? {},
                                              null,
                                              2
                                            )}
                                          </Text>
                                        </View>

                                        <TextArea
                                          label={tr('mcp.tools.input')}
                                          value={toolArgsJson()}
                                          placeholder={tr('mcp.tools.jsonInputPlaceholder')}
                                          minHeight={72}
                                          onChange={(v) => toolArgsJson.set(v)}
                                        />

                                        <View class="flex-row justify-end">
                                          <Button
                                            variant="primary"
                                            size="sm"
                                            icon="play"
                                            label={tr('mcp.tools.executeButton')}
                                            loading={runningTool()}
                                            onPress={() => void handleRunTool()}
                                          />
                                        </View>

                                        <If when={Boolean(toolResult())}>
                                          <View class="rounded-md border border-border bg-muted/40 p-3 gap-1">
                                            <Text class="text-xs font-medium text-muted-foreground">
                                              {tr('mcp.tools.resultTitle')}
                                            </Text>
                                            <Text class="text-xs font-mono text-foreground">
                                              {toolResult()}
                                            </Text>
                                          </View>
                                        </If>
                                      </View>
                                    )}
                                  </If>
                                </If>
                              </SettingsSectionCard>
                            </If>

                            <If when={detailTab() === 'prompts'}>
                              <SettingsSectionCard
                                title={`${tr('settings.mcp.tabs.prompts')} (${serverPrompts().length})`}
                                description={tr('mcp.prompts.dialogDescription')}
                              >
                                <If when={serverPrompts().length === 0}>
                                  <Text class="text-xs text-muted-foreground">
                                    {tr('mcp.prompts.noPromptsAvailable')}
                                  </Text>
                                </If>
                                <Each of={serverPrompts()}>
                                  {(prompt) => (
                                    <View class="rounded-lg border border-border bg-background p-3 gap-1.5">
                                      <View class="flex-row items-center justify-between gap-2">
                                        <Text class="text-sm font-medium text-foreground">
                                          {prompt().name}
                                        </Text>
                                        <Button
                                          variant="outline"
                                          size="sm"
                                          label={tr('mcp.prompts.executeButton')}
                                          onPress={() => {
                                            if (coreStatus().state !== 'ready') return
                                            void createMcpClient()
                                              .getPrompt(prompt(), {})
                                              .then((res) =>
                                                promptResult.set(JSON.stringify(res, null, 2))
                                              )
                                              .catch((err) =>
                                                promptResult.set(
                                                  err instanceof Error ? err.message : String(err)
                                                )
                                              )
                                          }}
                                        />
                                      </View>
                                      <Text class="text-xs text-muted-foreground">
                                        {prompt().description || tr('mcp.prompts.noDescription')}
                                      </Text>
                                    </View>
                                  )}
                                </Each>
                                <If when={Boolean(promptResult())}>
                                  <View class="rounded-md border border-border bg-muted/40 p-3 gap-1">
                                    <Text class="text-xs font-medium text-muted-foreground">
                                      {tr('mcp.prompts.resultTitle')}
                                    </Text>
                                    <Text class="text-xs font-mono text-foreground">
                                      {promptResult()}
                                    </Text>
                                  </View>
                                </If>
                              </SettingsSectionCard>
                            </If>

                            <If when={detailTab() === 'resources'}>
                              <SettingsSectionCard
                                title={`${tr('settings.mcp.tabs.resources')} (${serverResources().length})`}
                                description={tr('mcp.resources.dialogDescription')}
                              >
                                <If when={serverResources().length === 0}>
                                  <Text class="text-xs text-muted-foreground">
                                    {tr('mcp.resources.noResourcesAvailable')}
                                  </Text>
                                </If>
                                <Each of={serverResources()}>
                                  {(res) => (
                                    <View class="rounded-lg border border-border bg-background p-3 flex-row items-center justify-between gap-2">
                                      <View class="flex-1 min-w-0 gap-0.5">
                                        <Text class="text-sm font-medium text-foreground truncate">
                                          {res().name || res().uri}
                                        </Text>
                                        <Text class="text-xs font-mono text-muted-foreground truncate">
                                          {res().uri}
                                        </Text>
                                      </View>
                                      <Button
                                        variant="outline"
                                        size="sm"
                                        label={tr('mcp.resources.loadContent')}
                                        onPress={() => {
                                          if (coreStatus().state !== 'ready') return
                                          void createMcpClient()
                                            .readResource(res())
                                            .then((content) =>
                                              resourceResult.set(JSON.stringify(content, null, 2))
                                            )
                                            .catch((err) =>
                                              resourceResult.set(
                                                err instanceof Error ? err.message : String(err)
                                              )
                                            )
                                        }}
                                      />
                                    </View>
                                  )}
                                </Each>
                                <If when={Boolean(resourceResult())}>
                                  <View class="rounded-md border border-border bg-muted/40 p-3 gap-1">
                                    <Text class="text-xs font-mono text-foreground">
                                      {resourceResult()}
                                    </Text>
                                  </View>
                                </If>
                              </SettingsSectionCard>
                            </If>

                            <If when={detailTab() === 'diagnostics'}>
                              <SettingsSectionCard
                                title={tr('settings.mcp.diagnostics.title')}
                                action={
                                  <Button
                                    variant="outline"
                                    size="sm"
                                    icon="refresh-cw"
                                    label={tr('mcp.tools.refresh')}
                                    loading={diagLoading()}
                                    onPress={() => void refreshDiagnostics(item().name)}
                                  />
                                }
                              >
                                <If when={Boolean(diagError())}>
                                  <Text class="text-xs text-destructive">{diagError()}</Text>
                                </If>
                                <If when={diagnostics()}>
                                  {(diag) => (
                                    <View class="gap-2">
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.serverId')}
                                        value={diag().serverId || '-'}
                                        mono
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.owner')}
                                        value={diag().owner || '-'}
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.transport')}
                                        value={diag().transport || '-'}
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.connectionState')}
                                        value={diag().connectionState || '-'}
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.era')}
                                        value={
                                          [diag().era, diag().protocolVersion]
                                            .filter(Boolean)
                                            .join(' ') || '-'
                                        }
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.serverImplementation')}
                                        value={
                                          diag().serverImplementation
                                            ? `${diag().serverImplementation?.name ?? ''} ${diag().serverImplementation?.version ?? ''}`.trim()
                                            : '-'
                                        }
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.probe')}
                                        value={
                                          diag().probe
                                            ? [diag().probe?.outcome, diag().probe?.reasonCode]
                                                .filter(Boolean)
                                                .join(' · ')
                                            : '-'
                                        }
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.extensions')}
                                        value={(diag().extensions ?? []).join(', ') || '-'}
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.cache')}
                                        value={diag().cacheState || '-'}
                                      />
                                      <DiagRow
                                        label={tr('settings.mcp.diagnostics.auth')}
                                        value={
                                          diag().auth
                                            ? [
                                                diag().auth?.state,
                                                diag().auth?.mode,
                                                diag().auth?.persistent === undefined
                                                  ? undefined
                                                  : `persistent=${String(diag().auth?.persistent)}`
                                              ]
                                                .filter(Boolean)
                                                .join(' · ')
                                            : '-'
                                        }
                                      />
                                    </View>
                                  )}
                                </If>
                              </SettingsSectionCard>
                            </If>
                          </View>
                        </Scroll>
                      </View>
                    )
                  }}
                </If>
              </View>
            </View>
          </If>

          <Dialog
            open={addOpen()}
            width={520}
            title={tr('settings.mcp.addServerDialog.title')}
            description={tr('settings.mcp.addServerDialog.description')}
            onClose={() => addOpen.set(false)}
            footer={
              <>
                <Button
                  variant="outline"
                  label={tr('common.cancel')}
                  onPress={() => addOpen.set(false)}
                />
                <If when={addMode() === 'json'}>
                  <Button
                    variant="primary"
                    label={tr('settings.mcp.serverForm.parseAndContinue')}
                    onPress={handleParseAddJson}
                  />
                </If>
                <If when={addMode() === 'manual'}>
                  <Button
                    variant="primary"
                    label={tr('settings.mcp.serverForm.add')}
                    loading={addSubmitting()}
                    onPress={() => void handleAddServerSubmit()}
                  />
                </If>
              </>
            }
          >
            <View class="gap-3">
              <View class="flex-row gap-2">
                <Button
                  variant={addMode() === 'manual' ? 'primary' : 'outline'}
                  size="sm"
                  label={tr('settings.mcp.serverForm.skipToManual')}
                  onPress={() => addMode.set('manual')}
                />
                <Button
                  variant={addMode() === 'json' ? 'primary' : 'outline'}
                  size="sm"
                  label={tr('settings.mcp.serverForm.jsonConfig')}
                  onPress={() => addMode.set('json')}
                />
              </View>

              <If when={Boolean(addJsonError())}>
                <Text class="text-xs text-destructive">{addJsonError()}</Text>
              </If>

              <If when={addMode() === 'json'}>
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.serverForm.jsonConfigIntro')}
                </Text>
                <TextArea
                  label={tr('settings.mcp.serverForm.jsonConfig')}
                  value={addJsonText()}
                  placeholder={JSON_IMPORT_PLACEHOLDER}
                  minHeight={160}
                  onChange={(v) => addJsonText.set(v)}
                />
              </If>

              <If when={addMode() === 'manual'}>
                <Scroll style={{ maxHeight: 360 }}>
                  <View class="gap-3 pr-1">
                    <View class="flex-row gap-2">
                      <Input
                        label={tr('settings.mcp.serverForm.name')}
                        value={addName()}
                        placeholder={tr('settings.mcp.serverForm.namePlaceholder')}
                        class="flex-1"
                        onChange={(v) => addName.set(v)}
                      />
                      <Input
                        label={tr('settings.mcp.serverForm.icons')}
                        value={addIcon()}
                        style={{ width: 72 }}
                        onChange={(v) => addIcon.set(v)}
                      />
                    </View>

                    <Input
                      label={tr('settings.mcp.serverForm.descriptions')}
                      value={addDescriptions()}
                      placeholder={tr('settings.mcp.serverForm.descriptionsPlaceholder')}
                      onChange={(v) => addDescriptions.set(v)}
                    />

                    <Select
                      label={tr('settings.mcp.serverForm.type')}
                      value={addType()}
                      items={[
                        { value: 'stdio', title: tr('settings.mcp.serverForm.typeStdio') },
                        { value: 'http', title: tr('settings.mcp.serverForm.typeHttp') },
                        { value: 'sse', title: tr('settings.mcp.serverForm.typeSse') }
                      ]}
                      onChange={(v) => {
                        if (v === 'stdio' || v === 'http' || v === 'sse') addType.set(v)
                      }}
                    />

                    <If when={addType() === 'stdio'}>
                      <Input
                        label={tr('settings.mcp.serverForm.command')}
                        value={addCommand()}
                        placeholder="npx"
                        onChange={(v) => addCommand.set(v)}
                      />
                      <TextArea
                        label={tr('settings.mcp.serverForm.args')}
                        value={addArgsText()}
                        placeholder={tr('settings.mcp.serverForm.argsPlaceholder')}
                        minHeight={64}
                        onChange={(v) => addArgsText.set(v)}
                      />
                      <TextArea
                        label={tr('settings.mcp.serverForm.env')}
                        value={addEnvJson()}
                        placeholder="{}"
                        minHeight={64}
                        onChange={(v) => addEnvJson.set(v)}
                      />
                    </If>

                    <If when={addType() !== 'stdio'}>
                      <Input
                        label={tr('settings.mcp.serverForm.baseUrl')}
                        value={addBaseUrl()}
                        placeholder={tr('settings.mcp.serverForm.baseUrlPlaceholder')}
                        onChange={(v) => addBaseUrl.set(v)}
                      />
                      <TextArea
                        label={tr('settings.mcp.serverForm.customHeaders')}
                        value={addCustomHeaders()}
                        placeholder="Authorization=Bearer ..."
                        minHeight={64}
                        onChange={(v) => addCustomHeaders.set(v)}
                      />
                    </If>
                  </View>
                </Scroll>
              </If>
            </View>
          </Dialog>

          <Dialog
            open={npmDialogOpen()}
            width={460}
            title={tr('settings.mcp.npmRegistry.title')}
            description={tr('settings.mcp.npmRegistry.advancedSettingsDesc')}
            onClose={() => npmDialogOpen.set(false)}
          >
            <View class="gap-3">
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.mcp.npmRegistry.currentSource')}
                </Text>
                <View class="flex-row items-center gap-1.5">
                  <Text class="text-xs font-mono text-foreground">
                    {npmStatus().currentRegistry || 'Default'}
                  </Text>
                  <Button
                    variant="ghost"
                    size="icon"
                    icon="refresh-cw"
                    accessibilityLabel={tr('settings.mcp.npmRegistry.refresh')}
                    loading={npmBusy()}
                    onPress={() => {
                      if (coreStatus().state !== 'ready') return
                      npmBusy.set(true)
                      void createMcpClient()
                        .refreshNpmRegistry()
                        .then(() => refreshMcp())
                        .finally(() => npmBusy.set(false))
                    }}
                  />
                </View>
              </View>

              <SettingsFieldRow
                label={tr('settings.mcp.npmRegistry.autoDetect')}
                description={tr('settings.mcp.npmRegistry.autoDetectDesc')}
                control={
                  <Switch
                    checked={npmStatus().autoDetectEnabled}
                    onChange={(v) => {
                      npmStatus.update((prev) => ({ ...prev, autoDetectEnabled: v }))
                      if (coreStatus().state === 'ready') {
                        void createMcpClient().setAutoDetectNpmRegistry(v)
                      }
                    }}
                  />
                }
              />

              <Input
                label={tr('settings.mcp.npmRegistry.customSource')}
                value={npmCustomDraft()}
                placeholder={tr('settings.mcp.npmRegistry.customSourcePlaceholder')}
                onChange={(v) => npmCustomDraft.set(v)}
              />

              <View class="flex-row justify-end gap-2">
                <If when={Boolean(npmStatus().customRegistry)}>
                  <Button
                    variant="outline"
                    size="sm"
                    label={tr('common.clear')}
                    onPress={() => {
                      if (coreStatus().state !== 'ready') return
                      npmBusy.set(true)
                      void createMcpClient()
                        .setCustomNpmRegistry(undefined)
                        .then(() => {
                          npmCustomDraft.set('')
                          return refreshMcp()
                        })
                        .finally(() => npmBusy.set(false))
                    }}
                  />
                </If>
                <Button
                  variant="primary"
                  size="sm"
                  label={tr('common.save')}
                  loading={npmBusy()}
                  onPress={() => {
                    if (coreStatus().state !== 'ready') return
                    npmBusy.set(true)
                    void createMcpClient()
                      .setCustomNpmRegistry(npmCustomDraft().trim() || undefined)
                      .then(() => refreshMcp())
                      .finally(() => npmBusy.set(false))
                  }}
                />
              </View>
            </View>
          </Dialog>

          <Dialog
            open={authCallbackOpen()}
            width={460}
            title={tr('settings.mcp.authCallbackTitle')}
            description={tr('settings.mcp.authCallbackDescription')}
            onClose={closeAuthCallbackDialog}
            footer={
              <>
                <Button
                  variant="outline"
                  label={tr('common.cancel')}
                  onPress={closeAuthCallbackDialog}
                />
                <Button
                  variant="primary"
                  label={tr('settings.mcp.completeAuthentication')}
                  onPress={() => void handleSubmitOAuthCallback()}
                />
              </>
            }
          >
            <View class="gap-2">
              <If when={authCallbackError()}>{(err) => <InlineError message={err()} />}</If>
              <Input
                value={authCallbackUrl()}
                placeholder={tr('settings.mcp.authCallbackPlaceholder')}
                onChange={(v) => {
                  authCallbackUrl.set(v)
                  if (authCallbackError()) authCallbackError.set(null)
                }}
              />
            </View>
          </Dialog>

          <ConfirmDialog
            open={deleteConfirmOpen()}
            title={tr('settings.mcp.removeServerDialog.title')}
            description={tr('settings.mcp.confirmRemoveServer', { name: selectedName() ?? '' })}
            confirmLabel={tr('common.confirm')}
            cancelLabel={tr('common.cancel')}
            destructive
            onConfirm={() => void handleConfirmDelete()}
            onCancel={() => deleteConfirmOpen.set(false)}
          />
        </View>
      </If>
    </View>
  )
}

function DiagRow(props: { label: string; value: string; mono?: boolean }) {
  return (
    <View class="flex-row items-start gap-3 py-1 border-b border-border/60">
      <Text class="text-xs text-muted-foreground shrink-0" style={{ width: 120 }}>
        {props.label}
      </Text>
      <Text
        class={
          props.mono ? 'text-xs font-mono text-foreground flex-1' : 'text-xs text-foreground flex-1'
        }
      >
        {props.value}
      </Text>
    </View>
  )
}
