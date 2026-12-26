import type { DeepchatBridge } from '@shared/contracts/bridge'
import type { MCPContentItem } from '@shared/types/mcp'
import type { McpServerStatusChangedPayload } from '@shared/types/core/mcp'
import type { HostViewKind } from '@shared/hostViews'
import * as events from '@shared/contracts/events/mcp.events'
import * as routes from '@shared/contracts/routes/mcp.routes'

import type {
  MCPServerConfig,
  MCPToolCall,
  McpAppConsentRequestPayload,
  McpAppDescriptor,
  McpCredentialBinding,
  McpCredentialInput,
  McpCredentialKind,
  McpElicitationDecision,
  McpElicitationRequestPayload,
  McpEnterpriseIdentityProfile,
  McpEnterpriseIdentityStatus,
  McpSamplingDecision,
  PromptListEntry,
  ResourceListEntry
} from '@shared/types/mcp'
import { getDeepchatBridge } from './core'

export function createMcpClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getMcpServers() {
    const result = await bridge.invoke(routes.mcpGetServersRoute.name, {})
    return result.servers
  }

  async function getMcpEnabled() {
    const result = await bridge.invoke(routes.mcpGetEnabledRoute.name, {})
    return result.enabled
  }

  async function getMcpClients() {
    const result = await bridge.invoke(routes.mcpGetClientsRoute.name, {})
    return result.clients
  }

  async function getAllToolDefinitions(enabledMcpTools?: string[]) {
    const result = await bridge.invoke(routes.mcpListToolDefinitionsRoute.name, {
      enabledMcpTools
    })
    return result.tools
  }

  async function getAllPrompts() {
    const result = await bridge.invoke(routes.mcpListPromptsRoute.name, {})
    return result.prompts
  }

  async function getAllResources() {
    const result = await bridge.invoke(routes.mcpListResourcesRoute.name, {})
    return result.resources
  }

  async function callTool(request: MCPToolCall) {
    return await bridge.invoke(routes.mcpCallToolRoute.name, { request })
  }

  async function addMcpServer(serverName: string, config: MCPServerConfig) {
    const result = await bridge.invoke(routes.mcpAddServerRoute.name, { serverName, config })
    return result.result
  }

  async function updateMcpServer(serverName: string, config: Partial<MCPServerConfig>) {
    await bridge.invoke(routes.mcpUpdateServerRoute.name, { serverName, config })
  }

  async function removeMcpServer(serverName: string) {
    await bridge.invoke(routes.mcpRemoveServerRoute.name, { serverName })
  }

  async function setMcpServerEnabled(serverName: string, enabled: boolean) {
    const result = await bridge.invoke(routes.mcpSetServerEnabledRoute.name, {
      serverName,
      enabled
    })
    return result.enabled
  }

  async function setMcpEnabled(enabled: boolean) {
    const result = await bridge.invoke(routes.mcpSetEnabledRoute.name, { enabled })
    return result.enabled
  }

  async function isServerRunning(serverName: string) {
    const result = await bridge.invoke(routes.mcpIsServerRunningRoute.name, { serverName })
    return result.running
  }

  async function startServer(serverName: string) {
    await bridge.invoke(routes.mcpStartServerRoute.name, { serverName })
  }

  async function stopServer(serverName: string) {
    await bridge.invoke(routes.mcpStopServerRoute.name, { serverName })
  }

  async function resolveServerId(serverName: string): Promise<string> {
    const servers = await getMcpServers()
    const serverId = servers[serverName]?.serverId
    if (!serverId) {
      throw new Error(`MCP server identity is unavailable for ${serverName}`)
    }
    return serverId
  }

  async function getServerAuthStatus(serverName: string) {
    const result = await bridge.invoke(routes.mcpGetServerAuthStatusRoute.name, {
      serverId: await resolveServerId(serverName)
    })
    return result.status
  }

  async function getServerDiagnostics(serverName: string, serverId?: string) {
    const result = await bridge.invoke(routes.mcpGetServerDiagnosticsRoute.name, {
      serverId: serverId || (await resolveServerId(serverName))
    })
    return result.diagnostics
  }

  async function startServerAuth(serverName: string) {
    const result = await bridge.invoke(routes.mcpStartServerAuthRoute.name, {
      serverId: await resolveServerId(serverName)
    })
    return result.status
  }

  async function completeServerAuthFromCallbackUrl(serverName: string, callbackUrl: string) {
    const result = await bridge.invoke(routes.mcpCompleteServerAuthFromCallbackUrlRoute.name, {
      serverId: await resolveServerId(serverName),
      callbackUrl
    })
    return result.status
  }

  async function logoutServerAuth(serverName: string) {
    const result = await bridge.invoke(routes.mcpLogoutServerAuthRoute.name, {
      serverId: await resolveServerId(serverName)
    })
    return result.status
  }

  async function getCredentialStatus(serverId: string) {
    const result = await bridge.invoke(routes.mcpCredentialsGetStatusRoute.name, { serverId })
    return result.credentials
  }

  async function setCredential(binding: McpCredentialBinding, credential: McpCredentialInput) {
    const result = await bridge.invoke(routes.mcpCredentialsSetRoute.name, {
      binding,
      credential
    })
    return result.status
  }

  async function removeCredential(binding: McpCredentialBinding, kind: McpCredentialKind) {
    const result = await bridge.invoke(routes.mcpCredentialsRemoveRoute.name, { binding, kind })
    return result.status
  }

  async function listEnterpriseProfiles() {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesListRoute.name, {})
    return result.profiles
  }

  async function saveEnterpriseProfile(profile: McpEnterpriseIdentityProfile) {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesSaveRoute.name, { profile })
    return result.profile
  }

  async function removeEnterpriseProfile(profileId: string) {
    await bridge.invoke(routes.mcpEnterpriseProfilesRemoveRoute.name, { profileId })
  }

  async function setEnterpriseProfileClientSecret(profileId: string, secret: string) {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesSetClientSecretRoute.name, {
      profileId,
      secret
    })
    return result.status
  }

  async function getEnterpriseProfileStatus(profileId: string) {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesGetStatusRoute.name, {
      profileId
    })
    return result.status
  }

  async function startEnterpriseProfileAuth(profileId: string) {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesStartAuthRoute.name, {
      profileId
    })
    return result.status
  }

  async function completeEnterpriseProfileAuth(profileId: string, callbackUrl: string) {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesCompleteAuthRoute.name, {
      profileId,
      callbackUrl
    })
    return result.status
  }

  async function logoutEnterpriseProfile(profileId: string) {
    const result = await bridge.invoke(routes.mcpEnterpriseProfilesLogoutRoute.name, { profileId })
    return result.status
  }

  async function getPrompt(prompt: PromptListEntry, args?: Record<string, unknown>) {
    const result = await bridge.invoke(routes.mcpGetPromptRoute.name, { prompt, args })
    return result.result
  }

  async function readResource(resource: ResourceListEntry) {
    const result = await bridge.invoke(routes.mcpReadResourceRoute.name, { resource })
    return result.resource
  }

  async function submitSamplingDecision(decision: McpSamplingDecision) {
    await bridge.invoke(routes.mcpSubmitSamplingDecisionRoute.name, { decision })
  }

  async function cancelSamplingRequest(requestId: string, reason?: string) {
    await bridge.invoke(routes.mcpCancelSamplingRequestRoute.name, { requestId, reason })
  }

  async function submitElicitationDecision(decision: McpElicitationDecision) {
    await bridge.invoke(routes.mcpSubmitElicitationDecisionRoute.name, { decision })
  }

  async function cancelElicitationRequest(requestId: string, reason?: string) {
    await bridge.invoke(routes.mcpCancelElicitationRequestRoute.name, { requestId, reason })
  }

  async function prepareAppView(input: {
    descriptor: McpAppDescriptor
    conversationId: string
    messageId: string
    blockId: string
    toolInput: Record<string, unknown>
  }) {
    const result = await bridge.invoke(routes.mcpAppsPrepareViewRoute.name, input)
    return result.view
  }

  async function prepareHostView(kind: HostViewKind) {
    const result = await bridge.invoke(routes.mcpAppsPrepareHostViewRoute.name, { kind })
    return result.view
  }

  async function prepareHtmlRenderView(input: {
    conversationId: string
    messageId: string
    blockId: string
  }) {
    const result = await bridge.invoke(routes.mcpAppsPrepareHtmlRenderRoute.name, input)
    return result.view
  }

  async function readHtmlRenderSections(input: {
    conversationId: string
    messageId: string
    blockId: string
  }) {
    const result = await bridge.invoke(routes.mcpAppsReadHtmlRenderSectionsRoute.name, input)
    return result.sections
  }

  async function releaseAppView(instanceId: string) {
    await bridge.invoke(routes.mcpAppsReleaseViewRoute.name, { instanceId })
  }

  async function callAppTool(instanceId: string, name: string, args: Record<string, unknown>) {
    const result = await bridge.invoke(routes.mcpAppsCallToolRoute.name, {
      instanceId,
      name,
      arguments: args
    })
    return result.call
  }

  async function readAppResource(instanceId: string, uri: string) {
    return await bridge.invoke(routes.mcpAppsReadResourceRoute.name, { instanceId, uri })
  }

  async function listAppTools(instanceId: string, cursor?: string) {
    return await bridge.invoke(routes.mcpAppsListToolsRoute.name, { instanceId, cursor })
  }

  async function listAppResources(instanceId: string, cursor?: string) {
    return await bridge.invoke(routes.mcpAppsListResourcesRoute.name, { instanceId, cursor })
  }

  async function listAppResourceTemplates(instanceId: string, cursor?: string) {
    return await bridge.invoke(routes.mcpAppsListResourceTemplatesRoute.name, {
      instanceId,
      cursor
    })
  }

  async function listAppPrompts(instanceId: string, cursor?: string) {
    return await bridge.invoke(routes.mcpAppsListPromptsRoute.name, { instanceId, cursor })
  }

  async function openAppLink(instanceId: string, url: string) {
    const result = await bridge.invoke(routes.mcpAppsOpenLinkRoute.name, { instanceId, url })
    return result.opened
  }

  async function authorizeAppMessage(instanceId: string, text: string) {
    const result = await bridge.invoke(routes.mcpAppsAuthorizeMessageRoute.name, {
      instanceId,
      text
    })
    return result.approved
  }

  async function updateAppModelContext(
    instanceId: string,
    input: {
      content?: MCPContentItem[]
      structuredContent?: Record<string, unknown>
    }
  ) {
    return await bridge.invoke(routes.mcpAppsUpdateModelContextRoute.name, {
      instanceId,
      ...input
    })
  }

  async function retryAppToolAccess(instanceId: string) {
    await bridge.invoke(routes.mcpAppsRetryToolAccessRoute.name, { instanceId })
  }

  async function submitAppConsent(requestId: string, approved: boolean) {
    await bridge.invoke(routes.mcpAppsSubmitConsentRoute.name, { requestId, approved })
  }

  async function getNpmRegistryStatus() {
    const result = await bridge.invoke(routes.mcpGetNpmRegistryStatusRoute.name, {})
    return result.status
  }

  async function refreshNpmRegistry() {
    const result = await bridge.invoke(routes.mcpRefreshNpmRegistryRoute.name, {})
    return result.registry
  }

  async function setCustomNpmRegistry(registry: string | undefined) {
    await bridge.invoke(routes.mcpSetCustomNpmRegistryRoute.name, { registry })
  }

  async function setAutoDetectNpmRegistry(enabled: boolean) {
    await bridge.invoke(routes.mcpSetAutoDetectNpmRegistryRoute.name, { enabled })
  }

  async function clearNpmRegistryCache() {
    await bridge.invoke(routes.mcpClearNpmRegistryCacheRoute.name, {})
  }

  async function listMcpRouterServers(page: number, limit: number) {
    return await bridge.invoke(routes.mcpRouterListServersRoute.name, { page, limit })
  }

  async function installMcpRouterServer(serverKey: string) {
    const result = await bridge.invoke(routes.mcpRouterInstallServerRoute.name, { serverKey })
    return result.installed
  }

  async function getMcpRouterApiKey() {
    const result = await bridge.invoke(routes.mcpRouterGetApiKeyRoute.name, {})
    return result.key
  }

  async function setMcpRouterApiKey(key: string) {
    await bridge.invoke(routes.mcpRouterSetApiKeyRoute.name, { key })
  }

  async function isServerInstalled(source: string, sourceId: string) {
    const result = await bridge.invoke(routes.mcpRouterIsServerInstalledRoute.name, {
      source,
      sourceId
    })
    return result.installed
  }

  async function listInstalledServerIds(source: string, sourceIds: string[]) {
    const result = await bridge.invoke(routes.mcpRouterListInstalledServerIdsRoute.name, {
      source,
      sourceIds
    })
    return result.installedSourceIds
  }

  function onServerStarted(listener: (payload: { serverName: string; version: number }) => void) {
    return bridge.on(events.mcpServerStartedEvent.name, listener)
  }

  function onServerStopped(listener: (payload: { serverName: string; version: number }) => void) {
    return bridge.on(events.mcpServerStoppedEvent.name, listener)
  }

  function onConfigChanged(
    listener: (payload: {
      mcpServers: Record<string, MCPServerConfig>
      mcpEnabled: boolean
      version: number
    }) => void
  ) {
    return bridge.on(events.mcpConfigChangedEvent.name, listener)
  }

  function onServerStatusChanged(listener: (payload: McpServerStatusChangedPayload) => void) {
    return bridge.on(events.mcpServerStatusChangedEvent.name, listener)
  }

  function onServerAuthChanged(
    listener: (payload: {
      serverName: string
      status: Awaited<ReturnType<typeof getServerAuthStatus>>
      version: number
    }) => void
  ) {
    return bridge.on(events.mcpServerAuthChangedEvent.name, listener)
  }

  function onToolCallResult(
    listener: (payload: {
      functionName?: string
      content: string | MCPContentItem[]
      version: number
    }) => void
  ) {
    return bridge.on(events.mcpToolCallResultEvent.name, listener)
  }

  function onSamplingRequest(listener: (payload: { request: unknown; version: number }) => void) {
    return bridge.on(events.mcpSamplingRequestEvent.name, (payload) => {
      listener(payload as { request: unknown; version: number })
    })
  }

  function onSamplingDecision(listener: (payload: { decision: unknown; version: number }) => void) {
    return bridge.on(events.mcpSamplingDecisionEvent.name, (payload) => {
      listener(payload as { decision: unknown; version: number })
    })
  }

  function onSamplingCancelled(
    listener: (payload: { requestId: string; reason?: string; version: number }) => void
  ) {
    return bridge.on(events.mcpSamplingCancelledEvent.name, listener)
  }

  function onElicitationRequest(
    listener: (payload: { request: McpElicitationRequestPayload; version: number }) => void
  ) {
    return bridge.on(events.mcpElicitationRequestEvent.name, listener)
  }

  function onElicitationDecision(
    listener: (payload: { decision: McpElicitationDecision; version: number }) => void
  ) {
    return bridge.on(events.mcpElicitationDecisionEvent.name, listener)
  }

  function onElicitationCancelled(
    listener: (payload: { requestId: string; reason?: string; version: number }) => void
  ) {
    return bridge.on(events.mcpElicitationCancelledEvent.name, listener)
  }

  function onAppConsentRequest(
    listener: (payload: { request: McpAppConsentRequestPayload; version: number }) => void
  ) {
    return bridge.on(events.mcpAppConsentRequestEvent.name, listener)
  }

  function onEnterpriseAuthChanged(
    listener: (payload: { status: McpEnterpriseIdentityStatus; version: number }) => void
  ) {
    return bridge.on(events.mcpEnterpriseAuthChangedEvent.name, listener)
  }

  return {
    getMcpServers,
    getMcpEnabled,
    getMcpClients,
    getAllToolDefinitions,
    getAllPrompts,
    getAllResources,
    callTool,
    addMcpServer,
    updateMcpServer,
    removeMcpServer,
    setMcpServerEnabled,
    setMcpEnabled,
    isServerRunning,
    startServer,
    stopServer,
    getServerAuthStatus,
    getServerDiagnostics,
    startServerAuth,
    completeServerAuthFromCallbackUrl,
    logoutServerAuth,
    getCredentialStatus,
    setCredential,
    removeCredential,
    listEnterpriseProfiles,
    saveEnterpriseProfile,
    removeEnterpriseProfile,
    setEnterpriseProfileClientSecret,
    getEnterpriseProfileStatus,
    startEnterpriseProfileAuth,
    completeEnterpriseProfileAuth,
    logoutEnterpriseProfile,
    getPrompt,
    readResource,
    submitSamplingDecision,
    cancelSamplingRequest,
    submitElicitationDecision,
    cancelElicitationRequest,
    prepareAppView,
    prepareHostView,
    prepareHtmlRenderView,
    readHtmlRenderSections,
    releaseAppView,
    callAppTool,
    listAppTools,
    readAppResource,
    listAppResources,
    listAppResourceTemplates,
    listAppPrompts,
    openAppLink,
    authorizeAppMessage,
    updateAppModelContext,
    retryAppToolAccess,
    submitAppConsent,
    getNpmRegistryStatus,
    refreshNpmRegistry,
    setCustomNpmRegistry,
    setAutoDetectNpmRegistry,
    clearNpmRegistryCache,
    listMcpRouterServers,
    installMcpRouterServer,
    getMcpRouterApiKey,
    setMcpRouterApiKey,
    isServerInstalled,
    listInstalledServerIds,
    onServerStarted,
    onServerStopped,
    onConfigChanged,
    onServerStatusChanged,
    onServerAuthChanged,
    onToolCallResult,
    onSamplingRequest,
    onSamplingDecision,
    onSamplingCancelled,
    onElicitationRequest,
    onElicitationDecision,
    onElicitationCancelled,
    onAppConsentRequest,
    onEnterpriseAuthChanged
  }
}

export type McpClient = ReturnType<typeof createMcpClient>
