import { type AgentBootstrapItem, type TimestampMs, defineRouteContract, type } from '../common'
import type {
  AcpAgentConfig,
  BuiltinKnowledgeConfig,
  ConfigValue,
  DeepChatAgentConfig,
  LanguageDirection,
  McpServerConfig,
  ModelSelection,
  Prompt,
  ShortcutKeySetting,
  SystemPrompt,
  ThemeMode
} from '../domainSchemas'

type AgentInstallState = {
  status: 'not_installed' | 'installing' | 'installed' | 'error'
  distributionType?: 'binary' | 'npx' | 'uvx' | 'manual' | null
  version?: string | null
  installedAt?: TimestampMs | null
  lastCheckedAt?: TimestampMs | null
  installDir?: string | null
  error?: string | null
  [key: string]: unknown
}

type Agent = AgentBootstrapItem & {
  config?: DeepChatAgentConfig | null
  installState?: AgentInstallState | null
}

type AgentAvatar =
  | {
      kind: 'lucide'
      icon: string
      lightColor?: string | null
      darkColor?: string | null
      [key: string]: unknown
    }
  | {
      kind: 'monogram'
      text: string
      backgroundColor?: string | null
      [key: string]: unknown
    }
  | null

type DeepChatAgentCreateInput = {
  name: string
  enabled?: boolean
  description?: string
  icon?: string
  avatar?: AgentAvatar
  config?: DeepChatAgentConfig | null
  [key: string]: unknown
}

type DeepChatAgentUpdateInput = {
  name?: string
  enabled?: boolean
  description?: string
  icon?: string
  avatar?: AgentAvatar
  config?: DeepChatAgentConfig | null
  [key: string]: unknown
}

type AcpRegistryAgent = {
  id: string
  name: string
  version: string
  description?: string
  repository?: string
  website?: string
  authors?: string[]
  license?: string
  icon?: string
  distribution: { [key: string]: unknown }
  source: 'registry'
  enabled: boolean
  envOverride?: Record<string, string>
  installState?: AgentInstallState | null
  [key: string]: unknown
}

type AcpManualAgent = {
  id: string
  name: string
  command: string
  args?: string[]
  env?: Record<string, string>
  enabled: boolean
  description?: string
  icon?: string
  source: 'manual'
  [key: string]: unknown
}

type AcpManualAgentInput = {
  id?: string
  name: string
  command: string
  args?: string[]
  env?: Record<string, string>
  enabled: boolean
  description?: string
  icon?: string
  [key: string]: unknown
}

type AcpManualAgentUpdate = Partial<AcpManualAgentInput>

export const CONFIG_ENTRY_KEYS = [
  'init_complete',
  'assistantModel',
  'preferredModel',
  'defaultModel',
  'default_system_prompt',
  'maxFileSize',
  'input_deepThinking',
  'input_chatMode',
  'think_collapse',
  'providerOrder',
  'providerTimestamps',
  'configuredProviders',
  'providerHealth',
  'sidebar_group_mode',
  'input_enabledMcpTools'
] as const

export type ProviderHealthEntry = {
  status: 'verified' | 'needs_attention'
  fingerprint: string
  checkedAt: number
  modelId?: string
  errorMsg?: string
}

export type ConfigEntryKey = (typeof CONFIG_ENTRY_KEYS)[number]

export type ConfigEntryValues = {
  init_complete: boolean
  assistantModel: ModelSelection | null
  preferredModel: ModelSelection
  defaultModel: ModelSelection
  default_system_prompt: string
  maxFileSize: number
  input_deepThinking: boolean
  input_chatMode: string
  think_collapse: boolean
  providerOrder: string[]
  providerTimestamps: Record<string, number>
  configuredProviders: string[]
  providerHealth: Record<string, ProviderHealthEntry>
  sidebar_group_mode: string
  input_enabledMcpTools: string[]
}

export type ConfigEntryChange =
  | { key: 'init_complete'; value: boolean }
  | { key: 'assistantModel'; value: ModelSelection | null }
  | { key: 'preferredModel'; value: ModelSelection }
  | { key: 'defaultModel'; value: ModelSelection }
  | { key: 'default_system_prompt'; value: string }
  | { key: 'maxFileSize'; value: number }
  | { key: 'input_deepThinking'; value: boolean }
  | { key: 'input_chatMode'; value: string }
  | { key: 'think_collapse'; value: boolean }
  | { key: 'providerOrder'; value: string[] }
  | { key: 'providerTimestamps'; value: Record<string, number> }
  | { key: 'configuredProviders'; value: string[] }
  | { key: 'providerHealth'; value: Record<string, ProviderHealthEntry> }
  | { key: 'sidebar_group_mode'; value: string }
  | { key: 'input_enabledMcpTools'; value: string[] }

export type ProxyMode = 'system' | 'none' | 'custom'

export type UpdateChannel = 'stable' | 'beta'

export const configGetEntriesRoute = defineRouteContract({
  name: 'config.getEntries',
  acceptsEmptyInput: true,
  input: type<{ keys?: ConfigEntryKey[] }>(),
  output: type<{ version: TimestampMs; values: Partial<ConfigEntryValues> }>()
})

export const configUpdateEntriesRoute = defineRouteContract({
  name: 'config.updateEntries',
  input: type<{ changes: ConfigEntryChange[] }>(),
  output: type<{
    version: TimestampMs
    changedKeys: ConfigEntryKey[]
    values: Partial<ConfigEntryValues>
  }>()
})

export const configGetLanguageRoute = defineRouteContract({
  name: 'config.getLanguage',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    requestedLanguage: string
    locale: string
    direction: LanguageDirection
  }>()
})

export const configSetLanguageRoute = defineRouteContract({
  name: 'config.setLanguage',
  input: type<{ language: string }>(),
  output: type<{
    requestedLanguage: string
    locale: string
    direction: LanguageDirection
  }>()
})

export const configGetThemeRoute = defineRouteContract({
  name: 'config.getTheme',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ theme: ThemeMode; isDark: boolean }>()
})

export const configSetThemeRoute = defineRouteContract({
  name: 'config.setTheme',
  input: type<{ theme: ThemeMode }>(),
  output: type<{ theme: ThemeMode; isDark: boolean }>()
})

type EnabledPayload = { enabled: boolean }

export const configGetFloatingButtonRoute = defineRouteContract({
  name: 'config.getFloatingButton',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<EnabledPayload>()
})

export const configSetFloatingButtonRoute = defineRouteContract({
  name: 'config.setFloatingButton',
  input: type<EnabledPayload>(),
  output: type<EnabledPayload>()
})

export const configGetSyncSettingsRoute = defineRouteContract({
  name: 'config.getSyncSettings',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ enabled: boolean; folderPath: string }>()
})

export const configUpdateSyncSettingsRoute = defineRouteContract({
  name: 'config.updateSyncSettings',
  acceptsEmptyInput: true,
  input: type<{ enabled?: boolean; folderPath?: string }>(),
  output: type<{ enabled: boolean; folderPath: string }>()
})

export const configGetProxySettingsRoute = defineRouteContract({
  name: 'config.getProxySettings',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ mode: ProxyMode; customProxyUrl: string }>()
})

export const configSetProxyModeRoute = defineRouteContract({
  name: 'config.setProxyMode',
  input: type<{ mode: ProxyMode }>(),
  output: type<{ mode: ProxyMode; customProxyUrl: string }>()
})

export const configSetCustomProxyUrlRoute = defineRouteContract({
  name: 'config.setCustomProxyUrl',
  input: type<{ url: string }>(),
  output: type<{ mode: ProxyMode; customProxyUrl: string }>()
})

export const configOpenLoggingFolderRoute = defineRouteContract({
  name: 'config.openLoggingFolder',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ opened: boolean }>()
})

export const configGetUpdateChannelRoute = defineRouteContract({
  name: 'config.getUpdateChannel',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ channel: UpdateChannel }>()
})

export const configSetUpdateChannelRoute = defineRouteContract({
  name: 'config.setUpdateChannel',
  input: type<{ channel: UpdateChannel }>(),
  output: type<{ channel: UpdateChannel }>()
})

export const configGetSkillDraftSuggestionsRoute = defineRouteContract({
  name: 'config.getSkillDraftSuggestions',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<EnabledPayload>()
})

export const configSetSkillDraftSuggestionsRoute = defineRouteContract({
  name: 'config.setSkillDraftSuggestions',
  input: type<EnabledPayload>(),
  output: type<EnabledPayload>()
})

type ProviderDbRefreshResult = {
  status: 'updated' | 'not-modified' | 'skipped' | 'error'
  lastUpdated: number | null
  providersCount: number
  message?: string
}

type HookEventName =
  | 'SessionStart'
  | 'UserPromptSubmit'
  | 'PreToolUse'
  | 'PostToolUse'
  | 'PostToolUseFailure'
  | 'PermissionRequest'
  | 'Stop'
  | 'SessionEnd'

type HookCommandItem = {
  id: string
  name: string
  enabled: boolean
  command: string
  events: HookEventName[]
}

type HooksNotificationsSettings = { hooks: HookCommandItem[] }

type HookTestResult = {
  success: boolean
  durationMs: number
  exitCode?: number | null
  stdout?: string
  stderr?: string
  error?: string
  statusCode?: number
  retryAfterMs?: number
}

export const configRefreshProviderDbRoute = defineRouteContract({
  name: 'config.refreshProviderDb',
  acceptsEmptyInput: true,
  input: type<{ force?: boolean }>(),
  output: type<{ result: ProviderDbRefreshResult }>()
})

export const configGetHooksNotificationsRoute = defineRouteContract({
  name: 'config.getHooksNotifications',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ config: HooksNotificationsSettings }>()
})

export const configSetHooksNotificationsRoute = defineRouteContract({
  name: 'config.setHooksNotifications',
  input: type<{ config: HooksNotificationsSettings }>(),
  output: type<{ config: HooksNotificationsSettings }>()
})

export const configTestHookCommandRoute = defineRouteContract({
  name: 'config.testHookCommand',
  input: type<{ hookId: string }>(),
  output: type<{ result: HookTestResult }>()
})

export const configGetDefaultProjectPathRoute = defineRouteContract({
  name: 'config.getDefaultProjectPath',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ path: string | null }>()
})

export const configSetDefaultProjectPathRoute = defineRouteContract({
  name: 'config.setDefaultProjectPath',
  input: type<{ path: string | null }>(),
  output: type<{ path: string | null }>()
})

type ShortcutsPayload = { shortcuts: ShortcutKeySetting }

export const configGetShortcutKeysRoute = defineRouteContract({
  name: 'config.getShortcutKeys',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ShortcutsPayload>()
})

export const configSetShortcutKeysRoute = defineRouteContract({
  name: 'config.setShortcutKeys',
  input: type<ShortcutsPayload>(),
  output: type<ShortcutsPayload>()
})

export const configResetShortcutKeysRoute = defineRouteContract({
  name: 'config.resetShortcutKeys',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ShortcutsPayload>()
})

type CustomPromptsPayload = { prompts: Prompt[] }

export const configListCustomPromptsRoute = defineRouteContract({
  name: 'config.listCustomPrompts',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<CustomPromptsPayload>()
})

export const configSetCustomPromptsRoute = defineRouteContract({
  name: 'config.setCustomPrompts',
  input: type<CustomPromptsPayload>(),
  output: type<CustomPromptsPayload>()
})

export const configAddCustomPromptRoute = defineRouteContract({
  name: 'config.addCustomPrompt',
  input: type<{ prompt: Prompt }>(),
  output: type<CustomPromptsPayload>()
})

export const configUpdateCustomPromptRoute = defineRouteContract({
  name: 'config.updateCustomPrompt',
  input: type<{ promptId: string; updates: Partial<Prompt> }>(),
  output: type<CustomPromptsPayload>()
})

export const configDeleteCustomPromptRoute = defineRouteContract({
  name: 'config.deleteCustomPrompt',
  input: type<{ promptId: string }>(),
  output: type<CustomPromptsPayload>()
})

type SystemPromptsResult = { prompts: SystemPrompt[]; defaultPromptId: string }

export const configGetSystemPromptsRoute = defineRouteContract({
  name: 'config.getSystemPrompts',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<SystemPromptsResult>()
})

export const configSetSystemPromptsRoute = defineRouteContract({
  name: 'config.setSystemPrompts',
  input: type<{ prompts: SystemPrompt[] }>(),
  output: type<SystemPromptsResult>()
})

export const configAddSystemPromptRoute = defineRouteContract({
  name: 'config.addSystemPrompt',
  input: type<{ prompt: SystemPrompt }>(),
  output: type<SystemPromptsResult>()
})

export const configUpdateSystemPromptRoute = defineRouteContract({
  name: 'config.updateSystemPrompt',
  input: type<{ promptId: string; updates: Partial<SystemPrompt> }>(),
  output: type<SystemPromptsResult>()
})

export const configDeleteSystemPromptRoute = defineRouteContract({
  name: 'config.deleteSystemPrompt',
  input: type<{ promptId: string }>(),
  output: type<SystemPromptsResult>()
})

export const configGetDefaultSystemPromptRoute = defineRouteContract({
  name: 'config.getDefaultSystemPrompt',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ prompt: string; defaultPromptId: string }>()
})

export const configSetDefaultSystemPromptRoute = defineRouteContract({
  name: 'config.setDefaultSystemPrompt',
  input: type<{ prompt: string }>(),
  output: type<{ prompt: string; defaultPromptId: string }>()
})

export const configResetDefaultSystemPromptRoute = defineRouteContract({
  name: 'config.resetDefaultSystemPrompt',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    prompts: SystemPrompt[]
    prompt: string
    defaultPromptId: string
  }>()
})

export const configClearDefaultSystemPromptRoute = defineRouteContract({
  name: 'config.clearDefaultSystemPrompt',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ prompt: string; defaultPromptId: string }>()
})

export const configSetDefaultSystemPromptIdRoute = defineRouteContract({
  name: 'config.setDefaultSystemPromptId',
  input: type<{ promptId: string }>(),
  output: type<{
    prompts: SystemPrompt[]
    defaultPromptId: string
    prompt: string
  }>()
})

export const configGetAcpStateRoute = defineRouteContract({
  name: 'config.getAcpState',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ enabled: boolean; agents: AcpAgentConfig[] }>()
})

export const configSetAcpEnabledRoute = defineRouteContract({
  name: 'config.setAcpEnabled',
  input: type<EnabledPayload>(),
  output: type<EnabledPayload>()
})

export const configListAcpRegistryAgentsRoute = defineRouteContract({
  name: 'config.listAcpRegistryAgents',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ agents: AcpRegistryAgent[] }>()
})

export const configRefreshAcpRegistryRoute = defineRouteContract({
  name: 'config.refreshAcpRegistry',
  acceptsEmptyInput: true,
  input: type<{ force?: boolean }>(),
  output: type<{ agents: AcpRegistryAgent[] }>()
})

export const configSetAcpAgentEnabledRoute = defineRouteContract({
  name: 'config.setAcpAgentEnabled',
  input: type<{ agentId: string; enabled: boolean }>(),
  output: type<{ ok: boolean }>()
})

export const configSetAcpAgentEnvOverrideRoute = defineRouteContract({
  name: 'config.setAcpAgentEnvOverride',
  input: type<{ agentId: string; env: Record<string, string> }>(),
  output: type<{ ok: boolean }>()
})

type AgentIdPayload = { agentId: string }

export const configEnsureAcpAgentInstalledRoute = defineRouteContract({
  name: 'config.ensureAcpAgentInstalled',
  input: type<AgentIdPayload>(),
  output: type<{ installState: AgentInstallState }>()
})

export const configRepairAcpAgentRoute = defineRouteContract({
  name: 'config.repairAcpAgent',
  input: type<AgentIdPayload>(),
  output: type<{ installState: AgentInstallState }>()
})

export const configUninstallAcpRegistryAgentRoute = defineRouteContract({
  name: 'config.uninstallAcpRegistryAgent',
  input: type<AgentIdPayload>(),
  output: type<{ ok: boolean }>()
})

export const configListManualAcpAgentsRoute = defineRouteContract({
  name: 'config.listManualAcpAgents',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ agents: AcpManualAgent[] }>()
})

export const configAddManualAcpAgentRoute = defineRouteContract({
  name: 'config.addManualAcpAgent',
  input: type<AcpManualAgentInput>(),
  output: type<{ agent: AcpManualAgent }>()
})

export const configUpdateManualAcpAgentRoute = defineRouteContract({
  name: 'config.updateManualAcpAgent',
  input: type<{ agentId: string; updates: AcpManualAgentUpdate }>(),
  output: type<{ agent: AcpManualAgent | null }>()
})

export const configRemoveManualAcpAgentRoute = defineRouteContract({
  name: 'config.removeManualAcpAgent',
  input: type<AgentIdPayload>(),
  output: type<{ removed: boolean }>()
})

export const configListAgentsRoute = defineRouteContract({
  name: 'config.listAgents',
  acceptsEmptyInput: true,
  input: type<{ agentType?: 'deepchat' | 'acp'; ids?: string[] }>(),
  output: type<{ agents: Agent[] }>()
})

export const configCreateDeepChatAgentRoute = defineRouteContract({
  name: 'config.createDeepChatAgent',
  input: type<DeepChatAgentCreateInput>(),
  output: type<{ agent: Agent }>()
})

export const configUpdateDeepChatAgentRoute = defineRouteContract({
  name: 'config.updateDeepChatAgent',
  input: type<{ agentId: string; updates: DeepChatAgentUpdateInput }>(),
  output: type<{ agent: Agent | null }>()
})

export const configDeleteDeepChatAgentRoute = defineRouteContract({
  name: 'config.deleteDeepChatAgent',
  input: type<AgentIdPayload>(),
  output: type<{ removed: boolean; cleanupPendingRestart: boolean }>()
})

export const configResolveDeepChatAgentConfigRoute = defineRouteContract({
  name: 'config.resolveDeepChatAgentConfig',
  input: type<AgentIdPayload>(),
  output: type<{ config: DeepChatAgentConfig }>()
})

type McpSelectionsPayload = { selections: string[] }

export const configGetAgentMcpSelectionsRoute = defineRouteContract({
  name: 'config.getAgentMcpSelections',
  input: type<AgentIdPayload>(),
  output: type<McpSelectionsPayload>()
})

export const configGetAcpSharedMcpSelectionsRoute = defineRouteContract({
  name: 'config.getAcpSharedMcpSelections',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<McpSelectionsPayload>()
})

export const configSetAcpSharedMcpSelectionsRoute = defineRouteContract({
  name: 'config.setAcpSharedMcpSelections',
  input: type<McpSelectionsPayload>(),
  output: type<McpSelectionsPayload>()
})

export const configGetMcpServersRoute = defineRouteContract({
  name: 'config.getMcpServers',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ servers: Record<string, McpServerConfig> }>()
})

export const configGetKnowledgeConfigsRoute = defineRouteContract({
  name: 'config.getKnowledgeConfigs',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ configs: BuiltinKnowledgeConfig[] }>()
})

export const configSetKnowledgeConfigsRoute = defineRouteContract({
  name: 'config.setKnowledgeConfigs',
  input: type<{
    expectedConfigs?: BuiltinKnowledgeConfig[]
    removeId?: string
    configs: BuiltinKnowledgeConfig[]
  }>(),
  output: type<{ configs: BuiltinKnowledgeConfig[] }>()
})

export const configGetAcpRegistryIconMarkupRoute = defineRouteContract({
  name: 'config.getAcpRegistryIconMarkup',
  input: type<{ agentId: string; iconUrl: string }>(),
  output: type<{ markup: string }>()
})

type VoiceAiConfig = {
  audioFormat: string
  model: string
  language: string
  temperature: number
  topP: number
  agentId: string
}

export const configGetVoiceAiConfigRoute = defineRouteContract({
  name: 'config.getVoiceAiConfig',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ config: VoiceAiConfig }>()
})

export const configUpdateVoiceAiConfigRoute = defineRouteContract({
  name: 'config.updateVoiceAiConfig',
  input: type<{ updates: Partial<VoiceAiConfig> }>(),
  output: type<{ config: VoiceAiConfig }>()
})

export const configGetGeminiSafetyRoute = defineRouteContract({
  name: 'config.getGeminiSafety',
  input: type<{ key: string }>(),
  output: type<{ value: string }>()
})

export const configSetGeminiSafetyRoute = defineRouteContract({
  name: 'config.setGeminiSafety',
  input: type<{
    key: string
    value:
      | 'BLOCK_NONE'
      | 'BLOCK_ONLY_HIGH'
      | 'BLOCK_MEDIUM_AND_ABOVE'
      | 'BLOCK_LOW_AND_ABOVE'
      | 'HARM_BLOCK_THRESHOLD_UNSPECIFIED'
  }>(),
  output: type<{ value: string }>()
})

export const configGetAzureApiVersionRoute = defineRouteContract({
  name: 'config.getAzureApiVersion',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ version: string }>()
})

export const configSetAzureApiVersionRoute = defineRouteContract({
  name: 'config.setAzureApiVersion',
  input: type<{ version: string }>(),
  output: type<{ version: string }>()
})

export const configGetAwsBedrockCredentialRoute = defineRouteContract({
  name: 'config.getAwsBedrockCredential',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ value?: ConfigValue }>()
})

export const configSetAwsBedrockCredentialRoute = defineRouteContract({
  name: 'config.setAwsBedrockCredential',
  input: type<{ credential: ConfigValue }>(),
  output: type<{ value?: ConfigValue }>()
})
