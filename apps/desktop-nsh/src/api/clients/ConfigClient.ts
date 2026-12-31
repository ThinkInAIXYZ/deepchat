import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/config.events'
import * as routes from '@shared/contracts/routes/config.routes'
import type {
  ConfigEntryKey,
  ConfigEntryValues,
  DeepchatRouteInput
} from '@shared/contracts/routes'

import type { Prompt, SystemPrompt } from '@shared/types/prompt'
import type { AcpAgentInstallState } from '@shared/types/acp'
import type { AcpManualAgent, AcpRegistryAgent } from '@shared/types/acp'
import type { ShortcutKeySetting } from '@shared/types/desktop'
import type { BuiltinKnowledgeConfig } from '@shared/types/knowledge'
import type { HookTestResult, HooksNotificationsSettings } from '@shared/hooksNotifications'
import type {
  Agent,
  CreateDeepChatAgentInput,
  UpdateDeepChatAgentInput
} from '@shared/types/agent-interface'
import { getDeepchatBridge } from './core'
import { createSettingsClient } from './SettingsClient'

type VoiceAIConfig = {
  audioFormat: string
  model: string
  language: string
  temperature: number
  topP: number
  agentId: string
}

const cloneHooksNotificationsConfigForIpc = (
  config: HooksNotificationsSettings
): HooksNotificationsSettings => ({
  hooks: config.hooks.map((hook) => ({
    id: hook.id,
    name: hook.name,
    enabled: hook.enabled,
    command: hook.command,
    events: [...hook.events]
  }))
})

type GeminiSafetyValue =
  | 'BLOCK_NONE'
  | 'BLOCK_ONLY_HIGH'
  | 'BLOCK_MEDIUM_AND_ABOVE'
  | 'BLOCK_LOW_AND_ABOVE'
  | 'HARM_BLOCK_THRESHOLD_UNSPECIFIED'

type ProxyMode = 'system' | 'none' | 'custom'
type UpdateChannel = 'stable' | 'beta'

function toPlainKnowledgeConfigs(configs: BuiltinKnowledgeConfig[]): BuiltinKnowledgeConfig[] {
  return configs.map((config) => {
    const plainConfig: BuiltinKnowledgeConfig = {
      id: config.id,
      description: config.description,
      embedding: {
        providerId: config.embedding.providerId,
        modelId: config.embedding.modelId
      },
      dimensions: config.dimensions,
      normalized: config.normalized,
      fragmentsNumber: config.fragmentsNumber,
      enabled: config.enabled
    }

    if (config.rerank) {
      plainConfig.rerank = {
        providerId: config.rerank.providerId,
        modelId: config.rerank.modelId
      }
    }
    if (typeof config.chunkSize === 'number') {
      plainConfig.chunkSize = config.chunkSize
    }
    if (typeof config.chunkOverlap === 'number') {
      plainConfig.chunkOverlap = config.chunkOverlap
    }
    if (config.separators) {
      plainConfig.separators = [...config.separators]
    }

    return plainConfig
  })
}

function toPlainIpcValue<T>(value: T): T {
  if (value === null || typeof value !== 'object') {
    return value
  }

  if (value instanceof Date) {
    return new Date(value.getTime()) as T
  }

  if (Array.isArray(value)) {
    return value.map((item) => toPlainIpcValue(item)) as T
  }

  const plain: Record<string, unknown> = {}
  for (const [key, nestedValue] of Object.entries(value as Record<string, unknown>)) {
    plain[key] = toPlainIpcValue(nestedValue)
  }

  return plain as T
}

export function createConfigClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  const settingsClient = createSettingsClient(bridge)

  async function getSetting<K extends ConfigEntryKey>(
    key: K
  ): Promise<ConfigEntryValues[K] | undefined> {
    return await settingsClient.getConfigEntry(key)
  }

  async function setSetting<K extends ConfigEntryKey>(key: K, value: ConfigEntryValues[K]) {
    return await settingsClient.setConfigEntry(key, value)
  }

  async function getLanguage() {
    const result = await bridge.invoke(routes.configGetLanguageRoute.name, {})
    return result.locale
  }

  async function getRequestedLanguage() {
    const result = await bridge.invoke(routes.configGetLanguageRoute.name, {})
    return result.requestedLanguage
  }

  async function getLanguageState() {
    return await bridge.invoke(routes.configGetLanguageRoute.name, {})
  }

  async function setLanguage(language: string) {
    return await bridge.invoke(routes.configSetLanguageRoute.name, { language })
  }

  async function getTheme() {
    const result = await bridge.invoke(routes.configGetThemeRoute.name, {})
    return result.theme
  }

  async function getCurrentThemeIsDark() {
    const result = await bridge.invoke(routes.configGetThemeRoute.name, {})
    return result.isDark
  }

  async function getThemeState() {
    return await bridge.invoke(routes.configGetThemeRoute.name, {})
  }

  async function setTheme(theme: 'dark' | 'light' | 'system') {
    const result = await bridge.invoke(routes.configSetThemeRoute.name, { theme })
    return result.isDark
  }

  async function getFloatingButtonEnabled() {
    const result = await bridge.invoke(routes.configGetFloatingButtonRoute.name, {})
    return result.enabled
  }

  async function setFloatingButtonEnabled(enabled: boolean) {
    return await bridge.invoke(routes.configSetFloatingButtonRoute.name, { enabled })
  }

  async function getSyncEnabled() {
    const result = await bridge.invoke(routes.configGetSyncSettingsRoute.name, {})
    return result.enabled
  }

  async function setSyncEnabled(enabled: boolean) {
    return await bridge.invoke(routes.configUpdateSyncSettingsRoute.name, { enabled })
  }

  async function getSyncFolderPath() {
    const result = await bridge.invoke(routes.configGetSyncSettingsRoute.name, {})
    return result.folderPath
  }

  async function setSyncFolderPath(folderPath: string) {
    return await bridge.invoke(routes.configUpdateSyncSettingsRoute.name, { folderPath })
  }

  async function getProxySettings() {
    return await bridge.invoke(routes.configGetProxySettingsRoute.name, {})
  }

  async function getProxyMode(): Promise<ProxyMode> {
    const result = await getProxySettings()
    return result.mode
  }

  async function setProxyMode(mode: ProxyMode) {
    return await bridge.invoke(routes.configSetProxyModeRoute.name, { mode })
  }

  async function getCustomProxyUrl() {
    const result = await getProxySettings()
    return result.customProxyUrl
  }

  async function setCustomProxyUrl(url: string) {
    return await bridge.invoke(routes.configSetCustomProxyUrlRoute.name, { url })
  }

  async function openLoggingFolder() {
    return await bridge.invoke(routes.configOpenLoggingFolderRoute.name, {})
  }

  async function getUpdateChannel(): Promise<UpdateChannel> {
    const result = await bridge.invoke(routes.configGetUpdateChannelRoute.name, {})
    return result.channel
  }

  async function setUpdateChannel(channel: UpdateChannel) {
    const result = await bridge.invoke(routes.configSetUpdateChannelRoute.name, { channel })
    return result.channel
  }

  async function getSkillDraftSuggestionsEnabled() {
    const result = await bridge.invoke(routes.configGetSkillDraftSuggestionsRoute.name, {})
    return result.enabled
  }

  async function setSkillDraftSuggestionsEnabled(enabled: boolean) {
    const result = await bridge.invoke(routes.configSetSkillDraftSuggestionsRoute.name, { enabled })
    return result.enabled
  }

  async function refreshProviderDb(force = false) {
    const result = await bridge.invoke(routes.configRefreshProviderDbRoute.name, { force })
    return result.result
  }

  async function getHooksNotificationsConfig(): Promise<HooksNotificationsSettings> {
    const result = await bridge.invoke(routes.configGetHooksNotificationsRoute.name, {})
    return result.config
  }

  async function setHooksNotificationsConfig(
    config: HooksNotificationsSettings
  ): Promise<HooksNotificationsSettings> {
    const result = await bridge.invoke(routes.configSetHooksNotificationsRoute.name, {
      config: cloneHooksNotificationsConfigForIpc(config)
    })
    return result.config
  }

  async function testHookCommand(hookId: string): Promise<HookTestResult> {
    const result = await bridge.invoke(routes.configTestHookCommandRoute.name, { hookId })
    return result.result
  }

  async function getDefaultProjectPath() {
    const result = await bridge.invoke(routes.configGetDefaultProjectPathRoute.name, {})
    return result.path
  }

  async function setDefaultProjectPath(path: string | null) {
    return await bridge.invoke(routes.configSetDefaultProjectPathRoute.name, { path })
  }

  async function getShortcutKey(): Promise<ShortcutKeySetting> {
    const result = await bridge.invoke(routes.configGetShortcutKeysRoute.name, {})
    return result.shortcuts
  }

  async function setShortcutKey(shortcuts: ShortcutKeySetting) {
    return await bridge.invoke(routes.configSetShortcutKeysRoute.name, {
      shortcuts: toPlainIpcValue(shortcuts)
    })
  }

  async function resetShortcutKeys() {
    return await bridge.invoke(routes.configResetShortcutKeysRoute.name, {})
  }

  async function getCustomPrompts(): Promise<Prompt[]> {
    const result = await bridge.invoke(routes.configListCustomPromptsRoute.name, {})
    return result.prompts as unknown as Prompt[]
  }

  async function setCustomPrompts(prompts: Prompt[]) {
    return await bridge.invoke(routes.configSetCustomPromptsRoute.name, {
      prompts: toPlainIpcValue(prompts) as any
    })
  }

  async function addCustomPrompt(prompt: Prompt) {
    return await bridge.invoke(routes.configAddCustomPromptRoute.name, {
      prompt: toPlainIpcValue(prompt) as any
    })
  }

  async function updateCustomPrompt(promptId: string, updates: Partial<Prompt>) {
    return await bridge.invoke(routes.configUpdateCustomPromptRoute.name, {
      promptId,
      updates: toPlainIpcValue(updates) as any
    })
  }

  async function deleteCustomPrompt(promptId: string) {
    return await bridge.invoke(routes.configDeleteCustomPromptRoute.name, { promptId })
  }

  async function getSystemPrompts(): Promise<SystemPrompt[]> {
    return (await getSystemPromptState()).prompts
  }

  async function getSystemPromptState() {
    return await bridge.invoke(routes.configGetSystemPromptsRoute.name, {})
  }

  async function getDefaultSystemPromptId() {
    const result = await bridge.invoke(routes.configGetDefaultSystemPromptRoute.name, {})
    return result.defaultPromptId
  }

  async function getDefaultSystemPrompt() {
    const result = await bridge.invoke(routes.configGetDefaultSystemPromptRoute.name, {})
    return result.prompt
  }

  async function setDefaultSystemPrompt(prompt: string) {
    return await bridge.invoke(routes.configSetDefaultSystemPromptRoute.name, { prompt })
  }

  async function resetToDefaultPrompt() {
    return await bridge.invoke(routes.configResetDefaultSystemPromptRoute.name, {})
  }

  async function clearSystemPrompt() {
    return await bridge.invoke(routes.configClearDefaultSystemPromptRoute.name, {})
  }

  async function setSystemPrompts(prompts: SystemPrompt[]) {
    return await bridge.invoke(routes.configSetSystemPromptsRoute.name, {
      prompts: toPlainIpcValue(prompts) as any
    })
  }

  async function addSystemPrompt(prompt: SystemPrompt) {
    return await bridge.invoke(routes.configAddSystemPromptRoute.name, {
      prompt: toPlainIpcValue(prompt) as any
    })
  }

  async function updateSystemPrompt(promptId: string, updates: Partial<SystemPrompt>) {
    return await bridge.invoke(routes.configUpdateSystemPromptRoute.name, {
      promptId,
      updates: toPlainIpcValue(updates) as any
    })
  }

  async function deleteSystemPrompt(promptId: string) {
    return await bridge.invoke(routes.configDeleteSystemPromptRoute.name, { promptId })
  }

  async function setDefaultSystemPromptId(promptId: string) {
    return await bridge.invoke(routes.configSetDefaultSystemPromptIdRoute.name, { promptId })
  }

  async function getAcpEnabled() {
    const result = await bridge.invoke(routes.configGetAcpStateRoute.name, {})
    return result.enabled
  }

  async function getAcpAgents() {
    const result = await bridge.invoke(routes.configGetAcpStateRoute.name, {})
    return result.agents
  }

  async function setAcpEnabled(enabled: boolean) {
    const result = await bridge.invoke(routes.configSetAcpEnabledRoute.name, { enabled })
    return result.enabled
  }

  async function listAcpRegistryAgents(): Promise<AcpRegistryAgent[]> {
    const result = await bridge.invoke(routes.configListAcpRegistryAgentsRoute.name, {})
    return result.agents as unknown as AcpRegistryAgent[]
  }

  async function refreshAcpRegistry(force = true): Promise<AcpRegistryAgent[]> {
    const result = await bridge.invoke(routes.configRefreshAcpRegistryRoute.name, { force })
    return result.agents as unknown as AcpRegistryAgent[]
  }

  async function setAcpAgentEnabled(agentId: string, enabled: boolean) {
    return await bridge.invoke(routes.configSetAcpAgentEnabledRoute.name, { agentId, enabled })
  }

  async function setAcpAgentEnvOverride(agentId: string, env: Record<string, string>) {
    return await bridge.invoke(routes.configSetAcpAgentEnvOverrideRoute.name, { agentId, env })
  }

  async function ensureAcpAgentInstalled(agentId: string): Promise<AcpAgentInstallState> {
    const result = await bridge.invoke(routes.configEnsureAcpAgentInstalledRoute.name, { agentId })
    return result.installState as unknown as AcpAgentInstallState
  }

  async function repairAcpAgent(agentId: string): Promise<AcpAgentInstallState> {
    const result = await bridge.invoke(routes.configRepairAcpAgentRoute.name, { agentId })
    return result.installState as unknown as AcpAgentInstallState
  }

  async function uninstallAcpRegistryAgent(agentId: string) {
    return await bridge.invoke(routes.configUninstallAcpRegistryAgentRoute.name, { agentId })
  }

  async function listManualAcpAgents(): Promise<AcpManualAgent[]> {
    const result = await bridge.invoke(routes.configListManualAcpAgentsRoute.name, {})
    return result.agents as unknown as AcpManualAgent[]
  }

  async function addManualAcpAgent(
    agent: Omit<AcpManualAgent, 'id' | 'source'> & { id?: string }
  ): Promise<AcpManualAgent> {
    const result = await bridge.invoke(routes.configAddManualAcpAgentRoute.name, agent)
    return result.agent as unknown as AcpManualAgent
  }

  async function updateManualAcpAgent(
    agentId: string,
    updates: Partial<Omit<AcpManualAgent, 'id' | 'source'>>
  ): Promise<AcpManualAgent | null> {
    const result = await bridge.invoke(routes.configUpdateManualAcpAgentRoute.name, {
      agentId,
      updates
    })
    return result.agent as unknown as AcpManualAgent | null
  }

  async function removeManualAcpAgent(agentId: string): Promise<boolean> {
    const result = await bridge.invoke(routes.configRemoveManualAcpAgentRoute.name, { agentId })
    return result.removed
  }

  type AcpAgents = Awaited<ReturnType<typeof getAcpAgents>>

  async function listAgents(input?: {
    agentType?: 'deepchat' | 'acp'
    ids?: string[]
  }): Promise<Agent[]> {
    const result = await bridge.invoke(routes.configListAgentsRoute.name, input ?? {})
    return result.agents
  }

  async function createDeepChatAgent(input: CreateDeepChatAgentInput): Promise<Agent> {
    const result = await bridge.invoke(
      routes.configCreateDeepChatAgentRoute.name,
      toPlainIpcValue(input) as DeepchatRouteInput<
        typeof routes.configCreateDeepChatAgentRoute.name
      >
    )
    return result.agent
  }

  async function updateDeepChatAgent(
    agentId: string,
    updates: UpdateDeepChatAgentInput
  ): Promise<Agent | null> {
    const result = await bridge.invoke(routes.configUpdateDeepChatAgentRoute.name, {
      agentId,
      updates: toPlainIpcValue(updates)
    } as DeepchatRouteInput<typeof routes.configUpdateDeepChatAgentRoute.name>)
    return result.agent
  }

  async function deleteDeepChatAgent(
    agentId: string
  ): Promise<{ removed: boolean; cleanupPendingRestart: boolean }> {
    return bridge.invoke(routes.configDeleteDeepChatAgentRoute.name, { agentId })
  }

  async function resolveDeepChatAgentConfig(agentId: string) {
    const result = await bridge.invoke(routes.configResolveDeepChatAgentConfigRoute.name, {
      agentId
    })
    return result.config
  }

  async function getAgentMcpSelections(agentId: string) {
    const result = await bridge.invoke(routes.configGetAgentMcpSelectionsRoute.name, {
      agentId
    })
    return result.selections
  }

  async function getAcpSharedMcpSelections() {
    const result = await bridge.invoke(routes.configGetAcpSharedMcpSelectionsRoute.name, {})
    return result.selections
  }

  async function setAcpSharedMcpSelections(selections: string[]) {
    return await bridge.invoke(routes.configSetAcpSharedMcpSelectionsRoute.name, {
      selections
    })
  }

  async function getMcpServers() {
    const result = await bridge.invoke(routes.configGetMcpServersRoute.name, {})
    return result.servers
  }

  async function getKnowledgeConfigs(): Promise<BuiltinKnowledgeConfig[]> {
    const result = await bridge.invoke(routes.configGetKnowledgeConfigsRoute.name, {})
    return result.configs as unknown as BuiltinKnowledgeConfig[]
  }

  async function setKnowledgeConfigs(
    configs: BuiltinKnowledgeConfig[],
    expected?: BuiltinKnowledgeConfig[],
    removeId?: string
  ) {
    const result = await bridge.invoke(routes.configSetKnowledgeConfigsRoute.name, {
      ...(expected ? { expectedConfigs: toPlainKnowledgeConfigs(expected) } : {}),
      ...(removeId ? { removeId } : {}),
      configs: toPlainKnowledgeConfigs(configs)
    })
    return result.configs as unknown as BuiltinKnowledgeConfig[]
  }

  async function getAcpRegistryIconMarkup(agentId: string, iconUrl: string) {
    const result = await bridge.invoke(routes.configGetAcpRegistryIconMarkupRoute.name, {
      agentId,
      iconUrl
    })
    return result.markup
  }

  async function getVoiceAIConfig(): Promise<VoiceAIConfig> {
    const result = await bridge.invoke(routes.configGetVoiceAiConfigRoute.name, {})
    return result.config
  }

  async function updateVoiceAIConfig(updates: Partial<VoiceAIConfig>) {
    const result = await bridge.invoke(routes.configUpdateVoiceAiConfigRoute.name, {
      updates
    })
    return result.config
  }

  async function getAzureApiVersion() {
    const result = await bridge.invoke(routes.configGetAzureApiVersionRoute.name, {})
    return result.version
  }

  async function setAzureApiVersion(version: string) {
    return await bridge.invoke(routes.configSetAzureApiVersionRoute.name, { version })
  }

  async function getGeminiSafety(key: string) {
    const result = await bridge.invoke(routes.configGetGeminiSafetyRoute.name, { key })
    return result.value
  }

  async function setGeminiSafety(key: string, value: GeminiSafetyValue) {
    const result = await bridge.invoke(routes.configSetGeminiSafetyRoute.name, { key, value })
    return result.value
  }

  async function getAwsBedrockCredential() {
    const result = await bridge.invoke(routes.configGetAwsBedrockCredentialRoute.name, {})
    return result.value
  }

  async function setAwsBedrockCredential(credential: any) {
    const result = await bridge.invoke(routes.configSetAwsBedrockCredentialRoute.name, {
      credential
    })
    return result.value
  }

  function onLanguageChanged(
    listener: (payload: {
      requestedLanguage: string
      locale: string
      direction: 'auto' | 'rtl' | 'ltr'
      version: number
    }) => void
  ) {
    return bridge.on(events.configLanguageChangedEvent.name, listener)
  }

  function onThemeChanged(
    listener: (payload: {
      theme: 'dark' | 'light' | 'system'
      isDark: boolean
      version: number
    }) => void
  ) {
    return bridge.on(events.configThemeChangedEvent.name, listener)
  }

  function onSystemThemeChanged(listener: (payload: { isDark: boolean; version: number }) => void) {
    return bridge.on(events.configSystemThemeChangedEvent.name, listener)
  }

  function onFloatingButtonChanged(
    listener: (payload: { enabled: boolean; version: number }) => void
  ) {
    return bridge.on(events.configFloatingButtonChangedEvent.name, listener)
  }

  function onSyncSettingsChanged(
    listener: (payload: { enabled: boolean; folderPath: string; version: number }) => void
  ) {
    return bridge.on(events.configSyncSettingsChangedEvent.name, listener)
  }

  function onDefaultProjectPathChanged(
    listener: (payload: { path: string | null; version: number }) => void
  ) {
    return bridge.on(events.configDefaultProjectPathChangedEvent.name, listener)
  }

  function onAgentsChanged(
    listener: (payload: {
      enabled: boolean
      agents: AcpAgents
      agentIds?: string[]
      version: number
    }) => void
  ) {
    return bridge.on(events.configAgentsChangedEvent.name, listener)
  }

  function onShortcutKeysChanged(
    listener: (payload: { shortcuts: ShortcutKeySetting; version: number }) => void
  ) {
    return bridge.on(events.configShortcutKeysChangedEvent.name, listener)
  }

  function onSystemPromptsChanged(
    listener: (payload: {
      prompts: SystemPrompt[]
      defaultPromptId: string
      prompt: string
      version: number
    }) => void
  ) {
    return bridge.on(events.configSystemPromptsChangedEvent.name, listener)
  }

  function onCustomPromptsChanged(
    listener: (payload: { prompts: Prompt[]; version: number }) => void
  ) {
    return bridge.on(events.configCustomPromptsChangedEvent.name, (payload) => {
      listener({
        ...payload,
        prompts: payload.prompts as unknown as Prompt[]
      })
    })
  }

  return {
    ...settingsClient,
    getSetting,
    setSetting,
    getLanguage,
    getRequestedLanguage,
    getLanguageState,
    setLanguage,
    getTheme,
    getCurrentThemeIsDark,
    getThemeState,
    setTheme,
    getFloatingButtonEnabled,
    setFloatingButtonEnabled,
    getSyncEnabled,
    setSyncEnabled,
    getSyncFolderPath,
    setSyncFolderPath,
    getProxySettings,
    getProxyMode,
    setProxyMode,
    getCustomProxyUrl,
    setCustomProxyUrl,
    openLoggingFolder,
    getUpdateChannel,
    setUpdateChannel,
    getSkillDraftSuggestionsEnabled,
    setSkillDraftSuggestionsEnabled,
    refreshProviderDb,
    getHooksNotificationsConfig,
    setHooksNotificationsConfig,
    testHookCommand,
    getDefaultProjectPath,
    setDefaultProjectPath,
    getShortcutKey,
    setShortcutKey,
    resetShortcutKeys,
    getCustomPrompts,
    setCustomPrompts,
    addCustomPrompt,
    updateCustomPrompt,
    deleteCustomPrompt,
    getSystemPrompts,
    getSystemPromptState,
    getDefaultSystemPromptId,
    getDefaultSystemPrompt,
    setDefaultSystemPrompt,
    resetToDefaultPrompt,
    clearSystemPrompt,
    setSystemPrompts,
    addSystemPrompt,
    updateSystemPrompt,
    deleteSystemPrompt,
    setDefaultSystemPromptId,
    getAcpEnabled,
    getAcpAgents,
    setAcpEnabled,
    listAcpRegistryAgents,
    refreshAcpRegistry,
    setAcpAgentEnabled,
    setAcpAgentEnvOverride,
    ensureAcpAgentInstalled,
    repairAcpAgent,
    uninstallAcpRegistryAgent,
    listManualAcpAgents,
    addManualAcpAgent,
    updateManualAcpAgent,
    removeManualAcpAgent,
    listAgents,
    createDeepChatAgent,
    updateDeepChatAgent,
    deleteDeepChatAgent,
    resolveDeepChatAgentConfig,
    getAgentMcpSelections,
    getAcpSharedMcpSelections,
    setAcpSharedMcpSelections,
    getMcpServers,
    getKnowledgeConfigs,
    setKnowledgeConfigs,
    getAcpRegistryIconMarkup,
    getVoiceAIConfig,
    updateVoiceAIConfig,
    getAzureApiVersion,
    setAzureApiVersion,
    getGeminiSafety,
    setGeminiSafety,
    getAwsBedrockCredential,
    setAwsBedrockCredential,
    onLanguageChanged,
    onThemeChanged,
    onSystemThemeChanged,
    onFloatingButtonChanged,
    onSyncSettingsChanged,
    onDefaultProjectPathChanged,
    onAgentsChanged,
    onShortcutKeysChanged,
    onSystemPromptsChanged,
    onCustomPromptsChanged
  }
}

export type ConfigClient = ReturnType<typeof createConfigClient>
