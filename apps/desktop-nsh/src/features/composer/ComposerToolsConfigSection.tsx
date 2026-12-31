import { cleanup, effect, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { AVAILABLE_TOOL_MODES, type ToolMode } from '@shared/toolMode'
import type { MCPServerConfig, MCPToolDefinition } from '@shared/types/mcp'
import type { PluginListItem } from '@shared/types/plugin'
import { coreStatus, createMcpClient, createPluginClient, createSkillClient } from '../../api'
import { openSettingsSection } from '../../stores/app'
import { isActiveStreaming } from '../../stores/chatStreamStore'
import {
  activeDisabledAgentTools,
  activePendingDisabledAgentTools,
  activeToolModeOverride,
  getConfigurableAgentToolDefinitions,
  hydrateSessionDisabledAgentTools,
  hydrateSessionToolMode,
  normalizeDisabledAgentToolNames,
  resolvedActiveToolMode,
  selectedModelId,
  selectedProviderId,
  setActiveAgentToolGroupEnabled,
  setActiveToolMode,
  toggleActiveAgentTool,
  toolModeError,
  toolModeSaving,
  waitPendingToolModeUpdate
} from '../../stores/modelCatalogStore'
import { selectedAgentId, selectedProjectPath } from '../../stores/projectStore'
import { activeSession, activeSessionId } from '../../stores/sessionStore'
import { Badge, Icon, Spinner, Switch, tr } from '../../ui'

export interface ComposerToolsConfigSectionProps {
  open: boolean
  onClosePopover?: () => void
}

interface ToolGroupItem {
  id: string
  label: string
  toolName: string
}

interface ToolGroup {
  name: string
  label: string
  items: ToolGroupItem[]
}

interface ServerStatusItem {
  name: string
  label: string
  icon?: string
  isRunning: boolean
  toolCount: number
}

const TOOL_MODE_OPTIONS: ToolMode[] = [...AVAILABLE_TOOL_MODES]

export const AGENT_TOOL_GROUP_ORDER = [
  'agent-filesystem',
  'agent-core',
  'agent-image-generation',
  'deepchat-media',
  'deepchat-skills',
  'agent-skills',
  'deepchat-memory',
  'deepchat-knowledge',
  'deepchat-session',
  'deepchat-settings',
  'yobrowser',
  'yobrowser-cdp'
] as const

export function getAgentToolGroupLabel(serverName: string): string {
  switch (serverName) {
    case 'agent-filesystem':
      return tr('chat.input.tools.groups.agentFilesystem')
    case 'agent-core':
      return tr('chat.input.tools.groups.agentCore')
    case 'agent-image-generation':
      return tr('chat.input.tools.groups.agentImageGeneration')
    case 'deepchat-media':
      return tr('settings.model.modelConfig.apiEndpoint.options.video')
    case 'deepchat-skills':
    case 'agent-skills':
      return tr('chat.input.tools.groups.agentSkills')
    case 'deepchat-memory':
      return tr('routes.settings-memory')
    case 'deepchat-knowledge':
      return tr('routes.settings-knowledge-base')
    case 'deepchat-session':
      return tr('chat.spotlight.kind.session')
    case 'deepchat-settings':
      return tr('chat.input.tools.groups.deepchatSettings')
    case 'yobrowser':
      return tr('chat.input.tools.groups.yobrowser')
    case 'yobrowser-cdp':
      return `${tr('chat.input.tools.groups.yobrowser')} (${tr('common.browser.modeExternalCdp')})`
    default:
      return serverName
  }
}

function getToolModeLabel(mode: ToolMode): string {
  return tr(`chat.input.toolMode.options.${mode}`)
}

function getMcpServerLabel(serverName: string): string {
  const key = `mcp.inmemory.${serverName}.name`
  const translated = tr(key)
  return translated && translated !== key ? translated : serverName
}

function isPluginOwnedServerConfig(serverConfig?: Partial<MCPServerConfig> | null): boolean {
  return Boolean(serverConfig?.ownerPluginId || serverConfig?.source === 'plugin')
}

export function ComposerToolsConfigSection(props: ComposerToolsConfigSectionProps) {
  const toolsLoading = signal(false)
  const agentTools = signal<MCPToolDefinition[]>([])
  const mcpLoading = signal(false)
  const mcpLoaded = signal(false)
  const enabledMcpServers = signal<ServerStatusItem[]>([])
  const enabledPluginServers = signal<ServerStatusItem[]>([])

  let latestLoadToken = 0

  const workspacePath = (): string | null => {
    const sess = activeSession()
    if (sess) {
      const projectDir = sess.projectDir?.trim()
      return projectDir ? projectDir : null
    }
    const selectedPath = selectedProjectPath()?.trim()
    return selectedPath ? selectedPath : null
  }

  const toolModeLocked = (): boolean => {
    const sid = activeSessionId()
    if (!sid) return false
    return isActiveStreaming() || activeSession()?.status === 'generating'
  }

  const toolModeDisabled = (): boolean => toolModeSaving() || toolModeLocked()

  const toolModeDescription = (): string =>
    tr(`chat.input.toolMode.descriptions.${resolvedActiveToolMode()}`)

  const toolGroups = (): ToolGroup[] => {
    const groups = new Map<string, ToolGroupItem[]>()
    for (const tool of agentTools()) {
      const serverName = tool.server?.name || 'agent-core'
      const existing = groups.get(serverName) ?? []
      existing.push({
        id: tool.function.name,
        label: tool.function.name,
        toolName: tool.function.name
      })
      groups.set(serverName, existing)
    }

    return Array.from(groups.entries())
      .map(([name, items]) => ({
        name,
        label: getAgentToolGroupLabel(name),
        items: [...items].sort((left, right) => left.label.localeCompare(right.label))
      }))
      .sort((left, right) => {
        const leftIndex = AGENT_TOOL_GROUP_ORDER.indexOf(
          left.name as (typeof AGENT_TOOL_GROUP_ORDER)[number]
        )
        const rightIndex = AGENT_TOOL_GROUP_ORDER.indexOf(
          right.name as (typeof AGENT_TOOL_GROUP_ORDER)[number]
        )
        if (leftIndex >= 0 && rightIndex >= 0) return leftIndex - rightIndex
        if (leftIndex >= 0) return -1
        if (rightIndex >= 0) return 1
        return left.name.localeCompare(right.name)
      })
  }

  const canonicalToolName = (toolName: string): string =>
    normalizeDisabledAgentToolNames([toolName])[0] ?? toolName
  const isToolEnabled = (toolName: string): boolean =>
    !activeDisabledAgentTools().includes(canonicalToolName(toolName))
  const isToolPending = (toolName: string): boolean =>
    activePendingDisabledAgentTools().includes(canonicalToolName(toolName))
  const isGroupEnabled = (group: ToolGroup): boolean =>
    group.items.some((item) => isToolEnabled(item.toolName))
  const isGroupPending = (group: ToolGroup): boolean =>
    group.items.some((item) => isToolPending(item.toolName))

  interface ToolConfigLoadContext {
    sid: string | null
    wsPath: string | null
    mode: ToolMode
    agentId: string
    providerId: string
    modelId: string
  }

  const currentLoadContext = (): ToolConfigLoadContext => ({
    sid: activeSessionId(),
    wsPath: workspacePath(),
    mode: resolvedActiveToolMode(),
    agentId: selectedAgentId(),
    providerId: selectedProviderId(),
    modelId: selectedModelId()
  })

  const loadAll = async (req: ToolConfigLoadContext) => {
    const tokenId = ++latestLoadToken

    if (coreStatus().state !== 'ready') {
      toolsLoading.set(false)
      mcpLoading.set(false)
      mcpLoaded.set(true)
      agentTools.set([])
      enabledMcpServers.set([])
      enabledPluginServers.set([])
      return
    }

    toolsLoading.set(true)
    mcpLoading.set(true)

    if (req.sid) {
      await waitPendingToolModeUpdate(req.sid)
      if (tokenId !== latestLoadToken || !props.open) return
    }

    const mcpClient = createMcpClient()
    const pluginClient = createPluginClient()

    const [
      toolDefsRes,
      _disabledRes,
      _toolModeRes,
      mcpEnabledRes,
      mcpServersRes,
      mcpClientsRes,
      mcpToolsRes,
      pluginsRes
    ] = await Promise.allSettled([
      getConfigurableAgentToolDefinitions({
        chatMode: 'agent',
        conversationId: req.sid ?? undefined,
        agentWorkspacePath: req.wsPath,
        ...(!req.sid
          ? {
              toolMode: req.mode,
              agentId: req.agentId || undefined,
              providerId: req.providerId || undefined,
              modelId: req.modelId || undefined
            }
          : {})
      }),
      req.sid ? hydrateSessionDisabledAgentTools(req.sid) : Promise.resolve([]),
      req.sid ? hydrateSessionToolMode(req.sid) : Promise.resolve(),
      mcpClient.getMcpEnabled(),
      mcpClient.getMcpServers(),
      mcpClient.getMcpClients(),
      mcpClient.getAllToolDefinitions(),
      pluginClient.listPlugins()
    ])

    if (tokenId !== latestLoadToken || !props.open) return
    if (
      !req.sid &&
      (activeSessionId() !== null ||
        resolvedActiveToolMode() !== req.mode ||
        selectedAgentId() !== req.agentId ||
        selectedProviderId() !== req.providerId ||
        selectedModelId() !== req.modelId)
    ) {
      return
    }

    if (toolDefsRes.status === 'fulfilled' && Array.isArray(toolDefsRes.value)) {
      agentTools.set(toolDefsRes.value.filter((tool) => tool.source === 'agent'))
    } else {
      agentTools.set([])
    }
    toolsLoading.set(false)

    const mcpEnabled = mcpEnabledRes.status === 'fulfilled' ? Boolean(mcpEnabledRes.value) : false
    const serversMap: Record<string, MCPServerConfig> =
      mcpServersRes.status === 'fulfilled' && mcpServersRes.value ? mcpServersRes.value : {}
    const runtimeClients =
      mcpClientsRes.status === 'fulfilled' && Array.isArray(mcpClientsRes.value)
        ? mcpClientsRes.value
        : []
    const mcpTools =
      mcpToolsRes.status === 'fulfilled' && Array.isArray(mcpToolsRes.value)
        ? mcpToolsRes.value
        : []
    const plugins: PluginListItem[] =
      pluginsRes.status === 'fulfilled' && Array.isArray(pluginsRes.value) ? pluginsRes.value : []

    const runningNames = new Set(runtimeClients.filter((c) => c.isRunning).map((c) => c.name))
    const toolCountByServer = new Map<string, number>()
    for (const tool of mcpTools) {
      const serverName = tool.server?.name
      if (!serverName) continue
      toolCountByServer.set(serverName, (toolCountByServer.get(serverName) ?? 0) + 1)
    }

    const pluginById = new Map<string, PluginListItem>()
    for (const plugin of plugins) {
      pluginById.set(plugin.id, plugin)
    }

    const mcpRows: Array<ServerStatusItem & { isInmemory: boolean }> = []
    const pluginRows: ServerStatusItem[] = []
    const seenPluginServerNames = new Set<string>()

    for (const [name, cfg] of Object.entries(serversMap)) {
      if (!cfg) continue
      const pluginOwned = isPluginOwnedServerConfig(cfg)
      if (!pluginOwned) {
        if (mcpEnabled && cfg.enabled) {
          mcpRows.push({
            name,
            label: getMcpServerLabel(name),
            icon: cfg.icons,
            isRunning: runningNames.has(name),
            toolCount: toolCountByServer.get(name) ?? 0,
            isInmemory: cfg.type === 'inmemory' || cfg.source === 'deepchat'
          })
        }
      } else if (cfg.enabled) {
        seenPluginServerNames.add(name)
        const ownerPlugin = cfg.ownerPluginId ? pluginById.get(cfg.ownerPluginId) : undefined
        const runtimeStatus = ownerPlugin?.mcpServers?.find((entry) => entry.serverId === name)
        pluginRows.push({
          name,
          label: cfg.descriptions?.trim() || ownerPlugin?.name || getMcpServerLabel(name),
          icon: cfg.icons,
          isRunning: runningNames.has(name) || Boolean(runtimeStatus?.running),
          toolCount: toolCountByServer.get(name) ?? 0
        })
      }
    }

    for (const plugin of plugins) {
      if (!plugin.enabled || !Array.isArray(plugin.mcpServers)) continue
      for (const srv of plugin.mcpServers) {
        if (!srv.enabled || seenPluginServerNames.has(srv.serverId)) continue
        seenPluginServerNames.add(srv.serverId)
        pluginRows.push({
          name: srv.serverId,
          label: plugin.name || getMcpServerLabel(srv.serverId),
          icon: 'plugin',
          isRunning: runningNames.has(srv.serverId) || Boolean(srv.running),
          toolCount: toolCountByServer.get(srv.serverId) ?? 0
        })
      }
    }

    mcpRows.sort((left, right) => {
      if (left.isInmemory !== right.isInmemory) return left.isInmemory ? -1 : 1
      return left.label.localeCompare(right.label)
    })
    pluginRows.sort((left, right) => left.label.localeCompare(right.label))

    enabledMcpServers.set(mcpRows)
    enabledPluginServers.set(pluginRows)
    mcpLoading.set(false)
    mcpLoaded.set(true)
  }

  effect(() => {
    const isOpen = props.open
    const ready = coreStatus().state === 'ready'
    const ctx = currentLoadContext()
    if (!isOpen) {
      latestLoadToken += 1
      return
    }
    void ready
    queueMicrotask(() => {
      if (!props.open) return
      void loadAll(ctx)
    })
  })

  try {
    const unsubSkill = createSkillClient().onSessionChanged((payload) => {
      const sid = activeSessionId()
      if (!props.open || !sid || payload?.conversationId !== sid) return
      void loadAll(currentLoadContext())
    })
    cleanup(unsubSkill)
  } catch {
    // bridge unavailable in standalone mode
  }

  try {
    const mcpClient = createMcpClient()
    const unsubMcpConfig = mcpClient.onConfigChanged(() => {
      if (!props.open) return
      void loadAll(currentLoadContext())
    })
    const unsubMcpStatus = mcpClient.onServerStatusChanged(() => {
      if (!props.open) return
      void loadAll(currentLoadContext())
    })
    cleanup(() => {
      unsubMcpConfig()
      unsubMcpStatus()
    })
  } catch {
    // bridge unavailable in standalone mode
  }

  const handleSelectToolMode = (mode: ToolMode) => {
    if (toolModeDisabled() || mode === activeToolModeOverride()) return
    void setActiveToolMode(mode, activeSessionId())
  }

  const handleUseModelDefault = () => {
    if (toolModeDisabled() || activeToolModeOverride() === null) return
    void setActiveToolMode(null, activeSessionId())
  }

  const handleToggleTool = (toolName: string) => {
    if (isToolPending(toolName)) return
    void toggleActiveAgentTool(toolName, activeSessionId())
  }

  const handleToggleGroup = (group: ToolGroup, enabled: boolean) => {
    if (isGroupPending(group)) return
    void setActiveAgentToolGroupEnabled(
      group.items.map((item) => item.toolName),
      enabled,
      activeSessionId()
    )
  }

  const handleOpenMcpSettings = () => {
    props.onClosePopover?.()
    openSettingsSection('mcp')
  }

  return (
    <View class="gap-3">
      {/* T08: Tool Mode */}
      <View testID="tool-mode-section" class="border-t border-border pt-3 gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-semibold text-muted-foreground">
            {tr('chat.input.toolMode.title')}
          </Text>
          <If when={activeToolModeOverride() === null}>
            <Text class="text-xs text-muted-foreground">
              {tr('chat.input.toolMode.modelDefault')}
            </Text>
          </If>
        </View>

        <View class="flex-row items-center gap-1.5">
          <Each of={TOOL_MODE_OPTIONS}>
            {(mode) => {
              const isSelected = () => resolvedActiveToolMode() === mode()
              return (
                <BaseButton
                  testID={`tool-mode-option-${mode()}`}
                  disabled={toolModeDisabled()}
                  selected={isSelected()}
                  accessibilityLabel={getToolModeLabel(mode())}
                  onPress={() => handleSelectToolMode(mode())}
                  class={
                    isSelected()
                      ? 'flex-1 h-8 px-2 rounded-md border border-primary bg-primary items-center justify-center disabled:opacity-50'
                      : 'flex-1 h-8 px-2 rounded-md border border-border bg-background items-center justify-center hover:bg-accent disabled:opacity-50'
                  }
                >
                  <Text
                    class={
                      isSelected()
                        ? 'text-xs font-medium text-primary-foreground truncate'
                        : 'text-xs font-medium text-muted-foreground truncate'
                    }
                  >
                    {getToolModeLabel(mode())}
                  </Text>
                </BaseButton>
              )
            }}
          </Each>
        </View>

        <View class="flex-row items-start justify-between gap-2">
          <Text class="text-xs text-muted-foreground flex-1">{toolModeDescription()}</Text>
          <BaseButton
            testID="tool-mode-use-default"
            disabled={toolModeDisabled() || activeToolModeOverride() === null}
            accessibilityLabel={tr('chat.input.toolMode.useModelDefault')}
            onPress={handleUseModelDefault}
            class="h-6 px-1.5 rounded-md items-center justify-center shrink-0 hover:bg-accent disabled:opacity-45"
          >
            <Text class="text-xs text-muted-foreground">
              {tr('chat.input.toolMode.useModelDefault')}
            </Text>
          </BaseButton>
        </View>

        <If when={toolModeSaving()}>
          <Text class="text-xs text-muted-foreground">{tr('chat.input.toolMode.saving')}</Text>
        </If>
        <If when={!toolModeSaving() && toolModeLocked()}>
          <Text class="text-xs text-muted-foreground">{tr('chat.input.toolMode.locked')}</Text>
        </If>
        <If when={!toolModeSaving() && !toolModeLocked() && Boolean(toolModeError())}>
          <Text class="text-xs text-destructive">{toolModeError() ?? ''}</Text>
        </If>
      </View>

      {/* T07: Built-in Agent Tools */}
      <View testID="composer-builtin-tools-section" class="border-t border-border pt-3 gap-2.5">
        <Text class="text-xs font-semibold text-muted-foreground">
          {tr('chat.input.tools.title')}
        </Text>

        <If when={toolsLoading()}>
          <View class="flex-row items-center gap-2 py-1">
            <Spinner size={12} color={token('muted-foreground')} />
            <Text class="text-xs text-muted-foreground">{tr('chat.input.tools.loading')}</Text>
          </View>
        </If>

        <If when={!toolsLoading() && toolGroups().length === 0}>
          <View class="rounded-lg border border-border px-3 py-2.5">
            <Text class="text-xs text-muted-foreground">{tr('chat.input.tools.builtinEmpty')}</Text>
          </View>
        </If>

        <If when={!toolsLoading() && toolGroups().length > 0}>
          <View class="gap-3">
            <Each of={toolGroups()}>
              {(group) => (
                <View class="gap-1.5">
                  <View class="flex-row items-center justify-between gap-2">
                    <Text class="text-xs font-medium text-muted-foreground flex-1 truncate">
                      {group().label}
                    </Text>
                    <Switch
                      testID={`tool-group-switch-${group().name}`}
                      checked={isGroupEnabled(group())}
                      disabled={isGroupPending(group())}
                      accessibilityLabel={group().label}
                      onChange={(checked) => handleToggleGroup(group(), checked)}
                    />
                  </View>

                  <View class="flex-row flex-wrap gap-1.5">
                    <Each of={group().items}>
                      {(item) => {
                        const enabled = () => isToolEnabled(item().toolName)
                        const pending = () => isToolPending(item().toolName)
                        return (
                          <BaseButton
                            testID={`tool-toggle-${item().toolName}`}
                            disabled={pending()}
                            selected={enabled()}
                            accessibilityLabel={item().label}
                            onPress={() => handleToggleTool(item().toolName)}
                            class={
                              enabled()
                                ? 'h-7 px-2.5 rounded-md border border-primary bg-primary items-center justify-center disabled:opacity-50'
                                : 'h-7 px-2.5 rounded-md border border-border bg-background items-center justify-center hover:bg-accent disabled:opacity-50'
                            }
                          >
                            <Text
                              class={
                                enabled()
                                  ? 'text-xs font-medium text-primary-foreground'
                                  : 'text-xs font-medium text-muted-foreground'
                              }
                            >
                              {item().label}
                            </Text>
                          </BaseButton>
                        )
                      }}
                    </Each>
                  </View>
                </View>
              )}
            </Each>
          </View>
        </If>
      </View>

      {/* T09: MCP Servers Status */}
      <View testID="composer-mcp-status-section" class="border-t border-border pt-3 gap-2">
        <View class="flex-row items-center justify-between gap-2">
          <Text class="text-xs font-semibold text-muted-foreground">
            {tr('chat.input.tools.mcpSection')}
          </Text>
          <BaseButton
            testID="composer-open-mcp-settings-btn"
            accessibilityLabel={tr('chat.input.mcp.openSettings')}
            onPress={handleOpenMcpSettings}
            class="h-6 px-1.5 rounded-md flex-row items-center gap-1 hover:bg-accent"
          >
            <Icon name="settings" size={12} color={token('muted-foreground')} />
            <Text class="text-xs text-muted-foreground">{tr('chat.input.mcp.openSettings')}</Text>
          </BaseButton>
        </View>

        <If when={mcpLoading() && !mcpLoaded()}>
          <View class="flex-row items-center gap-2 py-1">
            <Spinner size={12} color={token('muted-foreground')} />
            <Text class="text-xs text-muted-foreground">{tr('chat.input.tools.loading')}</Text>
          </View>
        </If>

        <If when={(!mcpLoading() || mcpLoaded()) && enabledMcpServers().length === 0}>
          <View testID="composer-mcp-empty" class="rounded-lg border border-border px-3 py-2.5">
            <Text class="text-xs text-muted-foreground">{tr('chat.input.mcp.empty')}</Text>
          </View>
        </If>

        <If when={enabledMcpServers().length > 0}>
          <View class="gap-1">
            <Each of={enabledMcpServers()}>
              {(server) => (
                <View class="flex-row items-center gap-2 rounded-md px-2 py-1.5 bg-secondary/40">
                  <If when={Boolean(server().icon && server().icon !== 'plugin')}>
                    <Text class="text-xs shrink-0">{server().icon}</Text>
                  </If>
                  <If when={!server().icon || server().icon === 'plugin'}>
                    <Icon name="plug" size={13} color={token('muted-foreground')} />
                  </If>
                  <Text class="text-xs text-popover-foreground flex-1 truncate">
                    {server().label}
                  </Text>
                  <Badge
                    label={
                      server().isRunning ? tr('settings.mcp.running') : tr('settings.mcp.stopped')
                    }
                    variant={server().isRunning ? 'success' : 'secondary'}
                  />
                  <Text class="text-xs text-muted-foreground shrink-0">
                    {String(server().toolCount)}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        </If>
      </View>

      {/* T09: Plugin Tools Status */}
      <If when={enabledPluginServers().length > 0}>
        <View testID="composer-plugin-tools-section" class="border-t border-border pt-3 gap-2">
          <Text class="text-xs font-semibold text-muted-foreground">
            {tr('chat.input.tools.pluginSection')}
          </Text>
          <View class="gap-1">
            <Each of={enabledPluginServers()}>
              {(server) => (
                <View class="flex-row items-center gap-2 rounded-md px-2 py-1.5 bg-secondary/40">
                  <If when={Boolean(server().icon && server().icon !== 'plugin')}>
                    <Text class="text-xs shrink-0">{server().icon}</Text>
                  </If>
                  <If when={!server().icon || server().icon === 'plugin'}>
                    <Icon name="puzzle" size={13} color={token('muted-foreground')} />
                  </If>
                  <Text class="text-xs text-popover-foreground flex-1 truncate">
                    {server().label}
                  </Text>
                  <Badge
                    label={
                      server().isRunning ? tr('settings.mcp.running') : tr('settings.mcp.stopped')
                    }
                    variant={server().isRunning ? 'success' : 'secondary'}
                  />
                  <Text class="text-xs text-muted-foreground shrink-0">
                    {String(server().toolCount)}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        </View>
      </If>
    </View>
  )
}
