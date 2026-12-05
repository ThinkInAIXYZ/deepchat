import { ref, computed, getCurrentScope, onScopeDispose, watch } from 'vue'
import { defineStore } from 'pinia'
import { createMcpClient } from '@api/McpClient'
import { createConfigClient } from '../../api/ConfigClient'
import { useIpcQuery } from '@/composables/useIpcQuery'
import { useIpcMutation } from '@/composables/useIpcMutation'
import { useI18n } from 'vue-i18n'
import { useQuery, type UseMutationReturn, type UseQueryReturn } from '@pinia/colada'
import type { Prompt } from '@shared/types/prompt'
import type {
  McpClient as McpRuntimeClient,
  MCPConfig,
  MCPContentItem,
  MCPServerConfig,
  MCPToolDefinition,
  McpServerAuthStatus,
  PromptListEntry,
  Resource,
  ResourceListEntry
} from '@shared/types/mcp'
import type {
  McpServerLifecycleStatus,
  McpServerStatusChangedPayload
} from '@shared/types/core/mcp'

const ENABLED_MCP_TOOLS_KEY = 'input_enabledMcpTools'

export const useMcpStore = defineStore('mcp', () => {
  const { t } = useI18n()
  const mcpClient = createMcpClient()
  const configClient = createConfigClient()

  const config = ref<MCPConfig>({
    mcpServers: {},
    mcpEnabled: false,
    ready: false
  })

  const mcpInstallCache = ref<string | null>(null)

  const mcpEnabled = computed(() => config.value.mcpEnabled)

  const serverStatuses = ref<Record<string, boolean>>({})
  const serverLifecycleStatuses = ref<Record<string, McpServerLifecycleStatus>>({})
  const serverStatusMessages = ref<Record<string, string>>({})
  const serverAuthStatuses = ref<Record<string, McpServerAuthStatus>>({})
  const serverLoadingStates = ref<Record<string, boolean>>({})
  const configLoading = ref(false)
  const serverLifecycleRevisions = new Map<string, number>()
  let nextServerLifecycleRevision = 0

  const advanceServerLifecycleRevision = (serverName: string): number => {
    const revision = ++nextServerLifecycleRevision
    serverLifecycleRevisions.set(serverName, revision)
    return revision
  }

  const isCurrentServerLifecycleRevision = (serverName: string, revision: number): boolean =>
    serverLifecycleRevisions.get(serverName) === revision

  const toolLoadingStates = ref<Record<string, boolean>>({})
  const toolInputs = ref<Record<string, Record<string, string>>>({})
  const toolResults = ref<Record<string, string | MCPContentItem[]>>({})
  const enabledToolNames = ref<string[]>([])

  type QueryExecuteOptions = { force?: boolean }

  const runQuery = async <T>(queryReturn: UseQueryReturn<T>, options?: QueryExecuteOptions) => {
    const runner = options?.force ? queryReturn.refetch : queryReturn.refresh
    return await runner()
  }

  const normalizeEnabledToolNames = (value: unknown): string[] => {
    if (!Array.isArray(value)) {
      return []
    }

    const normalized = value
      .filter((item): item is string => typeof item === 'string')
      .map((item) => item.trim())
      .filter(Boolean)

    return Array.from(new Set(normalized))
  }

  const hasSameToolList = (left: string[], right: string[]): boolean => {
    if (left.length !== right.length) {
      return false
    }
    return left.every((item, index) => item === right[index])
  }

  const persistEnabledToolNames = async () => {
    try {
      await configClient.setSetting(ENABLED_MCP_TOOLS_KEY, [...enabledToolNames.value])
    } catch (error) {
      console.warn('Failed to persist enabled MCP tools:', error)
    }
  }

  const setEnabledToolNames = async (names: string[], persist = true): Promise<void> => {
    const normalized = normalizeEnabledToolNames(names)
    if (hasSameToolList(enabledToolNames.value, normalized)) {
      return
    }
    enabledToolNames.value = normalized
    if (persist) {
      await persistEnabledToolNames()
    }
  }

  const loadEnabledToolNames = async () => {
    try {
      const stored = await configClient.getSetting(ENABLED_MCP_TOOLS_KEY)
      await setEnabledToolNames(normalizeEnabledToolNames(stored), false)
    } catch (error) {
      console.warn('Failed to load enabled MCP tools:', error)
      enabledToolNames.value = []
    }
  }

  interface ConfigQueryResult {
    mcpServers: MCPConfig['mcpServers']
    mcpEnabled: boolean
  }

  const configQuery = useQuery<ConfigQueryResult>({
    key: () => ['mcp', 'config'],
    staleTime: 30_000,
    gcTime: 300_000,
    query: async () => {
      const [servers, enabled] = await Promise.all([
        mcpClient.getMcpServers(),
        mcpClient.getMcpEnabled()
      ])

      return {
        mcpServers: servers ?? {},
        mcpEnabled: Boolean(enabled)
      }
    }
  })

  const toolsQuery = useIpcQuery({
    key: () => ['mcp', 'tools'],
    query: () => mcpClient.getAllToolDefinitions(),
    enabled: () => config.value.ready,
    staleTime: 30_000
  }) as UseQueryReturn<MCPToolDefinition[]>

  const clientsQuery = useIpcQuery({
    key: () => ['mcp', 'clients'],
    query: () => mcpClient.getMcpClients(),
    enabled: () => config.value.ready,
    staleTime: 30_000
  }) as UseQueryReturn<McpRuntimeClient[]>

  const resourcesQuery = useIpcQuery({
    key: () => ['mcp', 'resources'],
    query: () => mcpClient.getAllResources(),
    enabled: () => config.value.ready,
    staleTime: 30_000
  }) as UseQueryReturn<ResourceListEntry[]>

  const loadMcpPrompts = async (): Promise<PromptListEntry[]> => {
    try {
      return await mcpClient.getAllPrompts()
    } catch (error) {
      console.warn('Failed to load MCP prompts:', error)
      return []
    }
  }

  const loadCustomPrompts = async (): Promise<PromptListEntry[]> => {
    try {
      const configPrompts: Prompt[] = await configClient.getCustomPrompts()
      return configPrompts.map((prompt) => ({
        name: prompt.name,
        description: prompt.description,
        arguments: prompt.parameters || [],
        files: prompt.files || [],
        client: {
          name: 'deepchat/custom-prompts-server',
          icon: '⚙️'
        }
      }))
    } catch (error) {
      console.warn('Failed to load custom prompts from config:', error)
      return []
    }
  }

  const promptsQuery = useQuery<PromptListEntry[]>({
    key: () => ['mcp', 'prompts', config.value.mcpEnabled],
    staleTime: 60_000,
    gcTime: 300_000,
    query: async () => {
      const customPrompts = await loadCustomPrompts()
      const mcpPrompts = await loadMcpPrompts()
      return [...customPrompts, ...mcpPrompts]
    }
  })

  const tools = computed(() => toolsQuery.data.value ?? [])

  const clients = computed(() => clientsQuery.data.value ?? [])

  const resources = computed(() => resourcesQuery.data.value ?? [])

  const prompts = computed(() => promptsQuery.data.value ?? [])

  const isPluginOwnedServerConfig = (serverConfig?: Partial<MCPServerConfig> | null): boolean =>
    Boolean(serverConfig?.ownerPluginId || serverConfig?.source === 'plugin')

  const isPluginOwnedServerName = (serverName?: string | null): boolean => {
    if (!serverName) {
      return false
    }

    return isPluginOwnedServerConfig(config.value.mcpServers?.[serverName])
  }

  const isVisibleServerName = (serverName?: string | null): boolean =>
    !isPluginOwnedServerName(serverName)

  const visibleTools = computed(() =>
    tools.value.filter((tool) => isVisibleServerName(tool.server.name))
  )

  const pluginTools = computed(() =>
    tools.value.filter((tool) => isPluginOwnedServerName(tool.server.name))
  )

  const visibleResources = computed(() =>
    resources.value.filter((resource) => isVisibleServerName(resource.client.name))
  )

  const visiblePrompts = computed(() =>
    prompts.value.filter((prompt) => isVisibleServerName(prompt.client?.name))
  )

  type CallToolRequest = Parameters<(typeof mcpClient)['callTool']>[0]
  type CallToolResult = Awaited<ReturnType<(typeof mcpClient)['callTool']>>
  type CallToolMutationVars = [request: CallToolRequest]

  const callToolMutation = useIpcMutation<CallToolMutationVars, CallToolResult>({
    mutation: (request: CallToolRequest) => mcpClient.callTool(request),
    onSuccess(result, variables) {
      const request = variables?.[0]
      const toolName = request?.function?.name
      if (result && toolName) {
        toolResults.value[toolName] = result.content
      }
    },
    onError(error, variables) {
      const request = variables?.[0]
      const toolName = request?.function?.name
      console.error(t('mcp.errors.callToolFailed', { toolName }), error)
      if (toolName) {
        toolResults.value[toolName] = t('mcp.errors.toolCallError', { error: String(error) })
      }
    }
  }) as UseMutationReturn<CallToolResult, CallToolMutationVars, Error>

  const toolsLoading = computed(() =>
    config.value.mcpEnabled ? toolsQuery.isLoading.value : false
  )

  const toolsError = computed(() => Boolean(toolsQuery.error.value))

  const toolsErrorMessage = computed(() => {
    const error = toolsQuery.error.value
    if (!error) {
      return ''
    }

    return error instanceof Error ? error.message : String(error)
  })

  const refreshAfterAuthenticated = async (serverName: string) => {
    await Promise.all([
      updateServerStatus(serverName),
      loadTools({ force: true }),
      loadClients({ force: true })
    ])
  }

  const updateServerAuthStatus = async (
    serverName: string,
    refreshAuthenticated = false
  ): Promise<McpServerAuthStatus | null> => {
    try {
      const status = await mcpClient.getServerAuthStatus(serverName)
      serverAuthStatuses.value[serverName] = status
      if (refreshAuthenticated && status.authenticated) {
        await refreshAfterAuthenticated(serverName)
      }
      return status
    } catch (error) {
      console.warn('Failed to load MCP server auth status:', serverName, error)
      return null
    }
  }

  const isAuthWaitingStatus = (status?: McpServerAuthStatus) =>
    status?.state === 'required' || status?.state === 'authenticating'

  const loadAllServerAuthStatuses = async () => {
    await Promise.all(
      Object.keys(config.value.mcpServers).map((serverName) => updateServerAuthStatus(serverName))
    )
  }

  const syncConfigFromQuery = (data?: ConfigQueryResult | null) => {
    if (!data) {
      return
    }

    const previousMcpEnabled = config.value.mcpEnabled
    const previousReady = config.value.ready

    const maybeQuery = configQuery as unknown as {
      isFetching?: { value: boolean }
      isLoading?: { value: boolean }
      isRefreshing?: { value: boolean }
    }
    const queryInFlight = Boolean(
      maybeQuery.isFetching?.value || maybeQuery.isLoading?.value || maybeQuery.isRefreshing?.value
    )

    if (previousReady && previousMcpEnabled && queryInFlight && data.mcpEnabled === false) {
      return
    }

    const mcpEnabledChanged = previousMcpEnabled !== data.mcpEnabled

    if (mcpEnabledChanged) {
      console.log(`MCP enabled state changing from ${previousMcpEnabled} to ${data.mcpEnabled}`)
    }

    config.value = {
      mcpServers: data.mcpServers ?? {},
      mcpEnabled: data.mcpEnabled,
      ready: true
    }
    void loadAllServerAuthStatuses()

    if (previousReady && mcpEnabledChanged) {
      if (data.mcpEnabled) {
        Promise.all([
          loadTools({ force: true }),
          loadClients({ force: true }),
          loadPrompts({ force: true })
        ]).catch((error) => {
          console.error('Failed to refresh MCP queries after enabling:', error)
        })
      } else {
        serverStatuses.value = {}
        serverLifecycleStatuses.value = {}
        serverStatusMessages.value = {}
        toolInputs.value = {}
        toolResults.value = {}
        Promise.all([
          toolsQuery.refetch(),
          clientsQuery.refetch(),
          resourcesQuery.refetch(),
          promptsQuery.refetch()
        ]).catch((error) => {
          console.error('Failed to refresh MCP queries after disabling:', error)
        })
      }
    }
  }

  const applyToolsSnapshot = (toolDefs: MCPToolDefinition[] = []) => {
    toolDefs.forEach((tool) => {
      if (!toolInputs.value[tool.function.name]) {
        toolInputs.value[tool.function.name] = {}

        if (tool.function.parameters?.properties) {
          Object.keys(tool.function.parameters.properties).forEach((paramName) => {
            toolInputs.value[tool.function.name][paramName] = ''
          })
        }

        if (tool.function.name === 'glob_search') {
          toolInputs.value[tool.function.name] = {
            pattern: '**/*.md',
            root: '',
            excludePatterns: '',
            maxResults: '1000',
            sortBy: 'name'
          }
        }
      }
    })
  }

  const syncEnabledToolsWithDefinitions = async (toolDefs: MCPToolDefinition[] = []) => {
    const allToolNames = toolDefs.map((tool) => tool.function.name)
    const availableSet = new Set(allToolNames)
    const filtered = enabledToolNames.value.filter((name) => availableSet.has(name))
    const next = filtered.length > 0 || allToolNames.length === 0 ? filtered : allToolNames
    await setEnabledToolNames(next)
  }

  watch(
    () => configQuery.data.value,
    (data) => syncConfigFromQuery(data),
    { immediate: true }
  )

  watch(
    () => toolsQuery.data.value,
    (toolDefs) => {
      if (!config.value.mcpEnabled) {
        return
      }

      if (Array.isArray(toolDefs)) {
        applyToolsSnapshot(toolDefs as MCPToolDefinition[])
        void syncEnabledToolsWithDefinitions(toolDefs as MCPToolDefinition[])
      }
    },
    { immediate: true }
  )

  watch(
    () => config.value.mcpEnabled,
    (enabled) => {
      if (!enabled) {
        toolInputs.value = {}
        toolResults.value = {}
      }
    }
  )
  const applyServerLifecycle = (
    serverName: string,
    lifecycleStatus: McpServerLifecycleStatus,
    message?: string
  ): number => {
    const revision = advanceServerLifecycleRevision(serverName)
    serverLifecycleStatuses.value[serverName] = lifecycleStatus
    serverStatuses.value[serverName] = lifecycleStatus === 'connected'

    if (lifecycleStatus === 'failed' && message) {
      serverStatusMessages.value[serverName] = message
    } else if (lifecycleStatus !== 'failed') {
      delete serverStatusMessages.value[serverName]
    }

    return revision
  }

  const applyServerStatusEvent = (payload: McpServerStatusChangedPayload) => {
    applyServerLifecycle(payload.serverName, payload.lifecycleStatus, payload.message)
  }

  const allServerList = computed(() => {
    const servers = Object.entries(config.value.mcpServers ?? {}).map(([name, serverConfig]) => ({
      name,
      ...serverConfig,
      isRunning: serverStatuses.value[name] || false,
      lifecycleStatus:
        serverLifecycleStatuses.value[name] ??
        (serverStatuses.value[name] ? 'connected' : 'stopped'),
      errorMessage: serverStatusMessages.value[name],
      authStatus: serverAuthStatuses.value[name],
      isLoading: serverLoadingStates.value[name] || false
    }))

    return servers.sort((a, b) => {
      const aIsInmemory = a.type === 'inmemory' || a.source === 'deepchat'
      const bIsInmemory = b.type === 'inmemory' || b.source === 'deepchat'
      const aRank = (a.enabled ? 0 : 2) + (aIsInmemory ? 0 : 1)
      const bRank = (b.enabled ? 0 : 2) + (bIsInmemory ? 0 : 1)

      return aRank - bRank
    })
  })
  const serverList = computed(() =>
    allServerList.value.filter((server) => !isPluginOwnedServerConfig(server))
  )
  const pluginServerList = computed(() =>
    allServerList.value.filter((server) => isPluginOwnedServerConfig(server))
  )
  const enabledServers = computed(() =>
    config.value.mcpEnabled ? serverList.value.filter((server) => server.enabled) : []
  )
  const enabledPluginServers = computed(() =>
    pluginServerList.value.filter((server) => server.enabled)
  )
  const enabledServerCount = computed(() => enabledServers.value.length)

  const toolCount = computed(() => visibleTools.value.length)
  const hasTools = computed(() => toolCount.value > 0)

  const addServerMutation = useIpcMutation({
    mutation: (serverName: string, serverConfig: MCPServerConfig) =>
      mcpClient.addMcpServer(serverName, serverConfig)
  })

  const updateServerMutation = useIpcMutation({
    mutation: (serverName: string, serverConfig: Partial<MCPServerConfig>) =>
      mcpClient.updateMcpServer(serverName, serverConfig)
  })

  const removeServerMutation = useIpcMutation({
    mutation: (serverName: string) => mcpClient.removeMcpServer(serverName)
  })

  const setMcpServerEnabledMutation = useIpcMutation({
    mutation: (serverName: string, enabled: boolean) =>
      mcpClient.setMcpServerEnabled(serverName, enabled),
    invalidateQueries: () => [['mcp', 'config']]
  })

  const setMcpEnabledMutation = useIpcMutation({
    mutation: (enabled: boolean) => mcpClient.setMcpEnabled(enabled),
    invalidateQueries: () => [['mcp', 'config']]
  })

  const refreshServerMutationQueries = async (): Promise<void> => {
    const results = await Promise.allSettled([
      runQuery(configQuery, { force: true }),
      toolsQuery.refetch(),
      clientsQuery.refetch(),
      resourcesQuery.refetch()
    ])
    const failures = results.filter((result) => result.status === 'rejected')
    if (failures.length > 0) {
      console.warn(
        `[MCP] Server configuration was saved, but ${failures.length} follow-up queries failed`,
        failures.map((failure) => failure.reason)
      )
    }
  }

  const loadConfig = async (options?: QueryExecuteOptions) => {
    configLoading.value = true
    try {
      const state = await runQuery(configQuery, options)
      if (state.status === 'success') {
        syncConfigFromQuery(state.data)
        await updateAllServerStatuses()
      }
    } catch (error) {
      console.error(t('mcp.errors.loadConfigFailed'), error)
    } finally {
      configLoading.value = false
    }
  }

  const startEnabledServers = async () => {
    for (const [serverName, serverConfig] of Object.entries(config.value.mcpServers)) {
      if (!serverConfig.enabled || isPluginOwnedServerConfig(serverConfig)) {
        continue
      }
      try {
        const running = await mcpClient.isServerRunning(serverName)
        if (!running) {
          await mcpClient.startServer(serverName)
        }
      } catch (error) {
        console.error('Failed to auto-start MCP server', serverName, error)
      }
    }
  }

  const setMcpEnabled = async (enabled: boolean) => {
    try {
      config.value.mcpEnabled = enabled
      if (!config.value.ready) {
        config.value.ready = true
      }

      await setMcpEnabledMutation.mutateAsync([enabled])
      await runQuery(configQuery, { force: true })

      if (enabled) {
        await startEnabledServers()
        await updateAllServerStatuses()
        await new Promise((resolve) => setTimeout(resolve, 300))
        await Promise.all([
          loadTools({ force: true }),
          loadClients({ force: true }),
          loadPrompts({ force: true })
        ])
        setTimeout(async () => {
          if (config.value.mcpEnabled) {
            await Promise.all([loadTools({ force: true }), loadClients({ force: true })])
          }
        }, 1000)
      } else {
        await Promise.allSettled(
          Object.entries(config.value.mcpServers)
            .filter(([, serverConfig]) => !isPluginOwnedServerConfig(serverConfig))
            .map(([serverName]) => mcpClient.stopServer(serverName))
        )
        serverStatuses.value = Object.fromEntries(
          Object.entries(serverStatuses.value).filter(([serverName]) =>
            isPluginOwnedServerName(serverName)
          )
        )
        serverLifecycleStatuses.value = Object.fromEntries(
          Object.entries(serverLifecycleStatuses.value).filter(([serverName]) =>
            isPluginOwnedServerName(serverName)
          )
        )
        serverStatusMessages.value = Object.fromEntries(
          Object.entries(serverStatusMessages.value).filter(([serverName]) =>
            isPluginOwnedServerName(serverName)
          )
        )
        toolInputs.value = {}
        toolResults.value = {}
        await Promise.all([
          toolsQuery.refetch(),
          clientsQuery.refetch(),
          resourcesQuery.refetch(),
          promptsQuery.refetch()
        ])
      }

      return true
    } catch (error) {
      console.error(t('mcp.errors.setEnabledFailed'), error)
      config.value.mcpEnabled = !enabled
      return false
    }
  }

  const updateAllServerStatuses = async () => {
    for (const serverName of Object.keys(config.value.mcpServers)) {
      await updateServerStatus(serverName, true)
    }
    await new Promise((resolve) => setTimeout(resolve, 100))
    await Promise.all([loadTools({ force: true }), loadClients({ force: true })])
  }

  const updateServerStatus = async (serverName: string, noRefresh: boolean = false) => {
    let revision = advanceServerLifecycleRevision(serverName)
    try {
      const serverConfig = config.value.mcpServers[serverName]
      if (!config.value.mcpEnabled && !isPluginOwnedServerConfig(serverConfig)) {
        applyServerLifecycle(serverName, 'stopped')
        return
      }

      const diagnostics = await mcpClient.getServerDiagnostics(serverName, serverConfig?.serverId)
      if (!isCurrentServerLifecycleRevision(serverName, revision)) {
        return
      }
      revision = applyServerLifecycle(
        serverName,
        diagnostics.lifecycleStatus,
        diagnostics.lastError
      )
      if (!noRefresh) {
        await Promise.all([loadTools({ force: true }), loadClients({ force: true })])
        if (!isCurrentServerLifecycleRevision(serverName, revision)) {
          return
        }
      }
      const isRunning = serverStatuses.value[serverName] || false
      if (!config.value.mcpEnabled) {
        return
      }

      if (isRunning) {
        const serverTools = tools.value
          .filter((tool) => tool.server.name === serverName)
          .map((tool) => tool.function.name)
        if (serverTools.length > 0) {
          const mergedTools = Array.from(new Set([...enabledToolNames.value, ...serverTools]))
          await setEnabledToolNames(mergedTools)
        }
      } else {
        const allServerToolNames = tools.value.map((tool) => tool.function.name)
        const filteredTools = enabledToolNames.value.filter((name) =>
          allServerToolNames.includes(name)
        )
        await setEnabledToolNames(filteredTools)
      }
    } catch (error) {
      if (!isCurrentServerLifecycleRevision(serverName, revision)) {
        return
      }
      console.error(t('mcp.errors.getServerStatusFailed', { serverName }), error)
      try {
        const isRunning = await mcpClient.isServerRunning(serverName)
        if (!isCurrentServerLifecycleRevision(serverName, revision)) {
          return
        }
        applyServerLifecycle(serverName, isRunning ? 'connected' : 'stopped')
      } catch {
        if (!isCurrentServerLifecycleRevision(serverName, revision)) {
          return
        }
        applyServerLifecycle(serverName, 'stopped')
      }
    }
  }

  const addServer = async (serverName: string, serverConfig: MCPServerConfig) => {
    try {
      const result = await addServerMutation.mutateAsync([serverName, serverConfig])
      if (result.status === 'added') {
        config.value.mcpServers = {
          ...config.value.mcpServers,
          [serverName]: { ...serverConfig }
        }
        void refreshServerMutationQueries()
      }
      return result
    } catch (error) {
      console.error('[MCP] Failed to add server', error)
      return { status: 'failed' as const }
    }
  }

  const updateServer = async (serverName: string, serverConfig: Partial<MCPServerConfig>) => {
    try {
      await updateServerMutation.mutateAsync([serverName, serverConfig])
      const currentConfig = config.value.mcpServers[serverName]
      if (currentConfig) {
        config.value.mcpServers = {
          ...config.value.mcpServers,
          [serverName]: {
            ...currentConfig,
            ...serverConfig
          }
        }
      }
      void refreshServerMutationQueries()
      return true
    } catch (error) {
      console.error(t('mcp.errors.updateServerFailed'), error)
      return false
    }
  }

  const removeServer = async (serverName: string) => {
    try {
      await removeServerMutation.mutateAsync([serverName])
      const nextServers = { ...config.value.mcpServers }
      delete nextServers[serverName]
      config.value.mcpServers = nextServers
      delete serverStatuses.value[serverName]
      delete serverLifecycleStatuses.value[serverName]
      delete serverStatusMessages.value[serverName]
      delete serverAuthStatuses.value[serverName]
      delete serverLoadingStates.value[serverName]
      serverLifecycleRevisions.delete(serverName)
      void refreshServerMutationQueries()
      return true
    } catch (error) {
      console.error(t('mcp.errors.removeServerFailed'), error)
      return false
    }
  }

  const toggleServer = async (serverName: string) => {
    if (serverLoadingStates.value[serverName]) {
      return false
    }

    const serverConfig = config.value.mcpServers[serverName]
    if (!serverConfig) {
      return false
    }

    const nextEnabled = !serverConfig.enabled
    const previousConfig = { ...serverConfig }
    config.value.mcpServers = {
      ...config.value.mcpServers,
      [serverName]: { ...serverConfig, enabled: nextEnabled }
    }
    serverLoadingStates.value[serverName] = true

    try {
      await setMcpServerEnabledMutation.mutateAsync([serverName, nextEnabled])

      await runQuery(configQuery, { force: true })
      await updateServerStatus(serverName)
      return true
    } catch (error) {
      if (nextEnabled) {
        await updateServerAuthStatus(serverName)
        if (isAuthWaitingStatus(serverAuthStatuses.value[serverName])) {
          applyServerLifecycle(serverName, 'stopped')
          return true
        }
      }

      config.value.mcpServers = {
        ...config.value.mcpServers,
        [serverName]: previousConfig
      }
      try {
        await setMcpServerEnabledMutation.mutateAsync([serverName, previousConfig.enabled])
      } catch (rollbackError) {
        console.error(`Failed to rollback MCP server state for ${serverName}`, rollbackError)
      }
      console.error(t('mcp.errors.toggleServerFailed', { serverName }), error)
      return false
    } finally {
      serverLoadingStates.value[serverName] = false
    }
  }

  const startServerAuth = async (serverName: string): Promise<McpServerAuthStatus | null> => {
    if (serverLoadingStates.value[serverName]) {
      return serverAuthStatuses.value[serverName] ?? null
    }

    serverLoadingStates.value[serverName] = true
    try {
      const status = await mcpClient.startServerAuth(serverName)
      serverAuthStatuses.value[serverName] = status
      if (status.authenticated) {
        await refreshAfterAuthenticated(serverName)
      }
      return status
    } catch (error) {
      console.error('Failed to start MCP server authentication:', serverName, error)
      await updateServerAuthStatus(serverName)
      return null
    } finally {
      serverLoadingStates.value[serverName] = false
    }
  }

  const completeServerAuthFromCallbackUrl = async (
    serverName: string,
    callbackUrl: string
  ): Promise<McpServerAuthStatus | null> => {
    try {
      const status = await mcpClient.completeServerAuthFromCallbackUrl(serverName, callbackUrl)
      serverAuthStatuses.value[serverName] = status
      if (status.authenticated) {
        await refreshAfterAuthenticated(serverName)
      }
      return status
    } catch (error) {
      console.error('Failed to complete MCP server authentication:', serverName, error)
      await updateServerAuthStatus(serverName)
      return null
    }
  }

  const logoutServerAuth = async (serverName: string): Promise<McpServerAuthStatus | null> => {
    try {
      const status = await mcpClient.logoutServerAuth(serverName)
      serverAuthStatuses.value[serverName] = status
      return status
    } catch (error) {
      console.error('Failed to clear MCP server authentication:', serverName, error)
      return null
    }
  }

  const loadClients = async (options?: QueryExecuteOptions) => {
    try {
      const state = await runQuery(clientsQuery, options)
      if (state.status === 'success') {
        await Promise.all([loadPrompts(options), loadResources(options)])
      }
    } catch (error) {
      console.error(t('mcp.errors.loadClientsFailed'), error)
    }
  }

  const loadTools = async (options?: QueryExecuteOptions) => {
    try {
      const state = await runQuery(toolsQuery, options)
      if (state.status === 'success' && config.value.mcpEnabled) {
        await syncEnabledToolsWithDefinitions(state.data ?? [])
      }
    } catch (error) {
      console.error(t('mcp.errors.loadToolsFailed'), error)
    }
  }

  const loadPrompts = async (options?: QueryExecuteOptions) => {
    try {
      await runQuery(promptsQuery, options)
    } catch (error) {
      console.error(t('mcp.errors.loadPromptsFailed'), error)
    }
  }

  const loadResources = async (options?: QueryExecuteOptions) => {
    try {
      await runQuery(resourcesQuery, options)
    } catch (error) {
      console.error(t('mcp.errors.loadResourcesFailed'), error)
    }
  }

  const updateToolInput = (toolName: string, paramName: string, value: string) => {
    if (!toolInputs.value[toolName]) {
      toolInputs.value[toolName] = {}
    }
    toolInputs.value[toolName][paramName] = value
  }

  const callTool = async (toolName: string): Promise<CallToolResult> => {
    toolLoadingStates.value[toolName] = true
    try {
      const rawParams = toolInputs.value[toolName] || {}
      const params = { ...rawParams } as Record<string, unknown>

      if (toolName === 'glob_search') {
        const pattern = typeof params.pattern === 'string' ? params.pattern.trim() : ''
        if (!pattern) {
          params.pattern = '**/*.md'
        }

        if (typeof params.root === 'string' && params.root.trim() === '') {
          delete params.root
        }

        if (typeof params.excludePatterns === 'string') {
          const parsed = params.excludePatterns
            .split(',')
            .map((item) => item.trim())
            .filter(Boolean)
          if (parsed.length > 0) {
            params.excludePatterns = parsed
          } else {
            delete params.excludePatterns
          }
        }

        if (typeof params.maxResults === 'string') {
          const parsed = Number(params.maxResults)
          if (!Number.isNaN(parsed)) {
            params.maxResults = parsed
          } else {
            delete params.maxResults
          }
        }

        if (typeof params.sortBy === 'string' && params.sortBy.trim() === '') {
          delete params.sortBy
        }
      }

      const request: CallToolRequest = {
        id: Date.now().toString(),
        type: 'function',
        function: {
          name: toolName,
          arguments: JSON.stringify(params)
        }
      }

      return await callToolMutation.mutateAsync([request])
    } finally {
      toolLoadingStates.value[toolName] = false
    }
  }

  const getPrompt = async (
    prompt: PromptListEntry,
    args?: Record<string, unknown>
  ): Promise<unknown> => {
    try {
      const isCustomPrompt = prompt.client?.name === 'deepchat/custom-prompts-server'

      if (isCustomPrompt) {
        const customPrompts: Prompt[] = await configClient.getCustomPrompts()
        const matchedPrompt = customPrompts.find((p) => p.name === prompt.name)

        if (!matchedPrompt) {
          throw new Error(t('mcp.errors.promptNotFound', { name: prompt.name }))
        }

        if (!matchedPrompt.content || matchedPrompt.content.trim() === '') {
          throw new Error(t('mcp.errors.emptyPromptContent', { name: prompt.name }))
        }

        let content = matchedPrompt.content

        if (args && matchedPrompt.parameters) {
          const requiredParams = matchedPrompt.parameters
            .filter((param) => param.required)
            .map((param) => param.name)

          const missingParams = requiredParams.filter((paramName) => !(paramName in args))
          if (missingParams.length > 0) {
            throw new Error(t('mcp.errors.missingParameters', { params: missingParams.join(', ') }))
          }

          const validParamNames = matchedPrompt.parameters.map((param) => param.name)
          const invalidParams = Object.keys(args).filter((key) => !validParamNames.includes(key))
          if (invalidParams.length > 0) {
            throw new Error(t('mcp.errors.invalidParameters', { params: invalidParams.join(', ') }))
          }

          for (const [key, value] of Object.entries(args)) {
            if (value !== null && value !== undefined) {
              const placeholder = `{{${key}}}`
              let startPos = 0
              let pos

              while ((pos = content.indexOf(placeholder, startPos)) !== -1) {
                content =
                  content.substring(0, pos) +
                  String(value) +
                  content.substring(pos + placeholder.length)
                startPos = pos + String(value).length
              }
            }
          }
        }

        return { messages: [{ role: 'user', content: { type: 'text', text: content } }] }
      }

      if (!config.value.mcpEnabled && !isPluginOwnedServerName(prompt.client?.name)) {
        throw new Error(t('mcp.errors.mcpDisabled'))
      }

      return await mcpClient.getPrompt(prompt, args)
    } catch (error) {
      console.error(t('mcp.errors.getPromptFailed'), error)
      throw error
    }
  }

  const readResource = async (resource: ResourceListEntry): Promise<Resource> => {
    if (!config.value.mcpEnabled && !isPluginOwnedServerName(resource.client?.name)) {
      throw new Error(t('mcp.errors.mcpDisabled'))
    }

    try {
      return await mcpClient.readResource(resource)
    } catch (error) {
      console.error(t('mcp.errors.readResourceFailed'), error)
      throw error
    }
  }

  const eventCleanups: Array<() => void> = []
  let eventsBound = false

  const initEvents = () => {
    if (eventsBound) return
    eventsBound = true
    eventCleanups.push(
      mcpClient.onServerStarted(({ serverName }) => {
        console.log(`MCP server started: ${serverName}`)
        updateServerStatus(serverName).then(() => {
          if (config.value.mcpEnabled) {
            loadTools({ force: true }).catch((error) => {
              console.error('Failed to refresh tools after server started:', error)
            })
          }
        })
      }),
      mcpClient.onServerStopped(({ serverName }) => {
        console.log(`MCP server stopped: ${serverName}`)
        updateServerStatus(serverName).then(() => {
          if (config.value.mcpEnabled) {
            loadTools({ force: true }).catch((error) => {
              console.error('Failed to refresh tools after server stopped:', error)
            })
          }
        })
      }),
      mcpClient.onConfigChanged((payload) => {
        console.log('MCP config changed', payload)
        syncConfigFromQuery(payload)
        updateAllServerStatuses().catch((error) => {
          console.error('Failed to update server statuses after config change:', error)
        })
      }),
      mcpClient.onServerStatusChanged((payload) => {
        console.log(
          `MCP server ${payload.serverName} lifecycle changed: ${payload.lifecycleStatus}`
        )
        applyServerStatusEvent(payload)
      }),
      mcpClient.onServerAuthChanged(({ serverName, status }) => {
        serverAuthStatuses.value[serverName] = status
        if (status.authenticated) {
          void refreshAfterAuthenticated(serverName).catch((error) => {
            console.error('Failed to refresh MCP after authentication:', error)
          })
        }
      }),
      mcpClient.onToolCallResult((result) => {
        console.log(`MCP tool call result:`, result.functionName)
        if (result && result.functionName) {
          toolResults.value[result.functionName] = result.content
        }
      }),
      configClient.onCustomPromptsChanged(() => {
        console.log('Custom prompts changed, reloading prompts list')
        void loadPrompts({ force: true })
      })
    )
  }

  const init = async () => {
    initEvents()
    await loadEnabledToolNames()
    await loadConfig()

    await loadPrompts()

    if (config.value.mcpEnabled) {
      await loadTools()
      await loadClients()
    }
  }

  void init()
  if (getCurrentScope()) {
    onScopeDispose(() => {
      while (eventCleanups.length > 0) {
        eventCleanups.pop()?.()
      }
      eventsBound = false
    })
  }

  const getNpmRegistryStatus = async () => {
    return await mcpClient.getNpmRegistryStatus()
  }

  const refreshNpmRegistry = async (): Promise<string> => {
    return await mcpClient.refreshNpmRegistry()
  }

  const setCustomNpmRegistry = async (registry: string | undefined): Promise<void> => {
    await mcpClient.setCustomNpmRegistry(registry)
  }

  const setAutoDetectNpmRegistry = async (enabled: boolean): Promise<void> => {
    await mcpClient.setAutoDetectNpmRegistry(enabled)
  }

  const clearNpmRegistryCache = async (): Promise<void> => {
    await mcpClient.clearNpmRegistryCache()
  }

  const setMcpInstallCache = (value: string | null) => {
    mcpInstallCache.value = value
  }

  const clearMcpInstallCache = () => {
    mcpInstallCache.value = null
  }

  const isToolEnabled = (toolName: string): boolean => enabledToolNames.value.includes(toolName)

  const setToolEnabled = async (toolName: string, enabled: boolean): Promise<void> => {
    const current = enabledToolNames.value
    if (enabled) {
      await setEnabledToolNames([...current, toolName])
      return
    }
    await setEnabledToolNames(current.filter((name) => name !== toolName))
  }

  return {
    config,
    serverStatuses,
    serverLifecycleStatuses,
    serverStatusMessages,
    serverAuthStatuses,
    serverLoadingStates,
    configLoading,
    tools,
    visibleTools,
    pluginTools,
    toolsLoading,
    toolsError,
    toolsErrorMessage,
    toolLoadingStates,
    toolInputs,
    toolResults,
    enabledToolNames,
    prompts,
    visiblePrompts,
    resources,
    visibleResources,
    mcpEnabled,
    mcpInstallCache,

    serverList,
    pluginServerList,
    enabledServers,
    enabledPluginServers,
    enabledServerCount,
    toolCount,
    hasTools,
    clients,

    loadConfig,
    updateAllServerStatuses,
    updateServerStatus,
    addServer,
    updateServer,
    removeServer,
    toggleServer,
    updateServerAuthStatus,
    startServerAuth,
    completeServerAuthFromCallbackUrl,
    logoutServerAuth,
    setMcpEnabled,

    loadTools,
    loadClients,
    loadPrompts,
    loadResources,
    updateToolInput,
    isToolEnabled,
    setToolEnabled,
    callTool,
    getPrompt,
    readResource,

    getNpmRegistryStatus,
    refreshNpmRegistry,
    setCustomNpmRegistry,
    setAutoDetectNpmRegistry,
    clearNpmRegistryCache,
    setMcpInstallCache,
    clearMcpInstallCache
  }
})
