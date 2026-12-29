import type {
  MCPContentItem,
  MCPServerConfig,
  MCPToolCall,
  MCPToolDefinition,
  MCPToolResponse,
  McpElicitationDecision,
  McpAppDescriptor,
  McpAppPreparedView,
  McpHostPreparedView,
  McpAddServerResult,
  McpClient,
  McpCredentialBinding,
  McpCredentialInput,
  McpCredentialStatus,
  McpEnterpriseIdentityProfile,
  McpEnterpriseIdentityStatus,
  McpServerAuthStatus,
  McpServerDiagnostics,
  McpSamplingDecision,
  PromptListEntry,
  Resource,
  ResourceListEntry,
  Tool
} from '@shared/types/mcp'
import { defineRouteContract, type JsonValue, type, type RouteContractInput } from '../common'
import { HOST_VIEW_KINDS } from '../../hostViews'

type MCPServerConfigUpdate = Partial<MCPServerConfig>

export const PUBLIC_MCP_CONFIG_MAX_BYTES = 768 * 1024

export const PUBLIC_MCP_DESCRIPTION_MAX_CHARACTERS = 16 * 1024

export const PUBLIC_MCP_ICON_MAX_CHARACTERS = 128

export const PUBLIC_MCP_LIST_MAX_ITEMS = 512

export type PublicMcpServerName = string

type PublicMcpEnvironment = Record<string, string>

type PublicMcpHeaders = Record<string, string>

type PublicMcpAuthorizationConfig = {
  mode: 'none' | 'interactive' | 'client_credentials' | 'private_key_jwt' | 'cross_app_access'
  protectedResourceUrl?: string
  authorizationServerIssuer?: string
  clientMetadataUrl?: string
  clientId?: string
  scopes?: string[]
  identityProfileId?: string
  keyAlgorithm?: 'RS256' | 'ES256'
}

type PublicMcpStdioConfig = {
  description: string
  icon: string
  type: 'stdio'
  command: string
  args: string[]
  environment: PublicMcpEnvironment
  inheritEnv: 'legacy' | 'minimal'
  customNpmRegistry?: string
}

type PublicMcpStdioConfigInput = {
  description?: string
  icon?: string
  type: 'stdio'
  command: string
  args?: string[]
  environment?: PublicMcpEnvironment
  inheritEnv?: 'legacy' | 'minimal'
  customNpmRegistry?: string
}

type PublicMcpSseConfig = {
  description: string
  icon: string
  type: 'sse'
  baseUrl: string
  headers: PublicMcpHeaders
}

type PublicMcpSseConfigInput = {
  description?: string
  icon?: string
  type: 'sse'
  baseUrl: string
  headers?: PublicMcpHeaders
}

type PublicMcpHttpConfig = {
  description: string
  icon: string
  type: 'http'
  baseUrl: string
  headers: PublicMcpHeaders
  authorization?: PublicMcpAuthorizationConfig
}

type PublicMcpHttpConfigInput = {
  description?: string
  icon?: string
  type: 'http'
  baseUrl: string
  headers?: PublicMcpHeaders
  authorization?: PublicMcpAuthorizationConfig
}

export type PublicMcpServerConfigInput =
  | PublicMcpStdioConfig
  | PublicMcpSseConfig
  | PublicMcpHttpConfig

export type PublicMcpServerConfigInputInput =
  | PublicMcpStdioConfigInput
  | PublicMcpSseConfigInput
  | PublicMcpHttpConfigInput

export type PublicMcpServerUpdate = {
  type?: 'stdio' | 'sse' | 'http'
  description?: string
  icon?: string
  command?: string
  args?: string[]
  environment?: PublicMcpEnvironment
  inheritEnv?: 'legacy' | 'minimal'
  baseUrl?: string
  headers?: PublicMcpHeaders
  authorization?: PublicMcpAuthorizationConfig | null
  customNpmRegistry?: string | null
}

export type PublicMcpServer = {
  name: PublicMcpServerName
  type: 'sse' | 'stdio' | 'inmemory' | 'http'
  enabled: boolean
  running: boolean | null
  managedBy: 'deepchat' | 'plugin' | 'user'
  editable: boolean
  removable: boolean
  description: string
  commandName: string | null
  endpoint: { origin: string; pathPresent: boolean } | null
  argumentCount: number
  environmentEntryCount: number
  headerEntryCount: number
  authorizationMode:
    | 'none'
    | 'interactive'
    | 'client_credentials'
    | 'private_key_jwt'
    | 'cross_app_access'
    | null
  metadataTruncated: boolean
}

export const mcpListPublicRoute = defineRouteContract({
  name: 'mcp.listPublic',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ servers: PublicMcpServer[]; truncated: boolean }>()
})

export const mcpAddPublicRoute = defineRouteContract({
  name: 'mcp.addPublic',
  input: type<{ serverName: PublicMcpServerName; config: PublicMcpServerConfigInputInput }>(),
  output: type<{ server: PublicMcpServer }>()
})

export const mcpUpdatePublicRoute = defineRouteContract({
  name: 'mcp.updatePublic',
  input: type<{ serverName: PublicMcpServerName; updates: PublicMcpServerUpdate }>(),
  output: type<{ server: PublicMcpServer }>()
})

export const mcpSetPublicStatusRoute = defineRouteContract({
  name: 'mcp.setPublicStatus',
  input: type<{ serverName: PublicMcpServerName; enabled: boolean }>(),
  output: type<{ server: PublicMcpServer }>()
})

export const mcpStartPublicRoute = defineRouteContract({
  name: 'mcp.startPublic',
  input: type<{ serverName: PublicMcpServerName }>(),
  output: type<{ server: PublicMcpServer }>()
})

export const mcpStopPublicRoute = defineRouteContract({
  name: 'mcp.stopPublic',
  input: type<{ serverName: PublicMcpServerName }>(),
  output: type<{ server: PublicMcpServer }>()
})

export const mcpRemovePublicRoute = defineRouteContract({
  name: 'mcp.removePublic',
  input: type<{ serverName: PublicMcpServerName }>(),
  output: type<{ serverName: PublicMcpServerName; removed: true }>()
})

type BoundedMcpJsonObject = Record<string, unknown>

type McpContentItem = MCPContentItem

type McpAppToolResult = {
  isError?: boolean
  content: McpContentItem[]
  structuredContent?: JsonValue
  _meta?: Record<string, JsonValue>
}

type McpAppServerIcon = {
  src: string
  mimeType?: string
  sizes?: string[]
  theme?: 'light' | 'dark'
}

const NSH_SANDBOX_VIEW_PATH_RE =
  /^\/view\/[A-Za-z0-9._-]{1,128}\/[0-9a-f]{32,128}\/[A-Za-z0-9._-]{1,128}$/

export function isValidMcpSandboxUrl(raw: string): boolean {
  if (!raw || raw.length > 512) {
    return false
  }
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i)
    if (code <= 0x20 || code === 0x7f) {
      return false
    }
  }
  let parsed: URL
  try {
    parsed = new URL(raw)
  } catch {
    return false
  }
  if (parsed.username || parsed.password) {
    return false
  }
  if (parsed.protocol === 'mcp-app:') {
    if (!parsed.hostname || parsed.pathname.split('/').includes('..')) {
      return false
    }
    return raw.startsWith('mcp-app://')
  }
  if (parsed.protocol === 'http:' && parsed.hostname === '127.0.0.1') {
    const port = Number(parsed.port)
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      return false
    }
    if (parsed.search || parsed.hash) {
      return false
    }
    if (parsed.pathname.split('/').includes('..')) {
      return false
    }
    return NSH_SANDBOX_VIEW_PATH_RE.test(parsed.pathname)
  }
  return false
}

type McpAppServerResource = {
  uri: string
  name: string
  title?: string
  description?: string
  mimeType?: string
  size?: number
  icons?: McpAppServerIcon[]
  annotations?: Record<string, JsonValue>
  _meta?: Record<string, JsonValue>
}

type McpAppServerResourceTemplate = {
  uriTemplate: string
  name: string
  title?: string
  description?: string
  mimeType?: string
  icons?: McpAppServerIcon[]
  annotations?: Record<string, JsonValue>
  _meta?: Record<string, JsonValue>
}

type McpAppServerPrompt = {
  name: string
  title?: string
  description?: string
  arguments?: Array<{
    name: string
    description?: string
    required?: boolean
  }>
  icons?: McpAppServerIcon[]
  _meta?: Record<string, JsonValue>
}

type NpmRegistryStatus = {
  currentRegistry: string | null
  isFromCache: boolean
  lastChecked?: number
  autoDetectEnabled: boolean
  customRegistry?: string
}

export type McpRouterMarketItem = {
  uuid: string
  created_at: string
  updated_at: string
  name: string
  author_name: string
  title: string
  description: string
  content?: string
  server_key: string
  config_name?: string
  server_url?: string
}

export const mcpGetServersRoute = defineRouteContract({
  name: 'mcp.getServers',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ servers: Record<string, MCPServerConfig> }>()
})

type EnabledPayload = { enabled: boolean }

export const mcpGetEnabledRoute = defineRouteContract({
  name: 'mcp.getEnabled',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<EnabledPayload>()
})

export const mcpGetClientsRoute = defineRouteContract({
  name: 'mcp.getClients',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ clients: McpClient[] }>()
})

export const mcpListToolDefinitionsRoute = defineRouteContract({
  name: 'mcp.listToolDefinitions',
  acceptsEmptyInput: true,
  input: type<{ enabledMcpTools?: string[] }>(),
  output: type<{ tools: MCPToolDefinition[] }>()
})

export const mcpListPromptsRoute = defineRouteContract({
  name: 'mcp.listPrompts',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ prompts: PromptListEntry[] }>()
})

export const mcpListResourcesRoute = defineRouteContract({
  name: 'mcp.listResources',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ resources: ResourceListEntry[] }>()
})

export const mcpCallToolRoute = defineRouteContract({
  name: 'mcp.callTool',
  input: type<{ request: MCPToolCall }>(),
  output: type<{ content: string; rawData: MCPToolResponse }>()
})

export const mcpAddServerRoute = defineRouteContract({
  name: 'mcp.addServer',
  input: type<{ serverName: string; config: MCPServerConfig }>(),
  output: type<{ result: McpAddServerResult }>()
})

export const mcpUpdateServerRoute = defineRouteContract({
  name: 'mcp.updateServer',
  input: type<{ serverName: string; config: MCPServerConfigUpdate }>(),
  output: type<{ updated: true }>()
})

export const mcpRemoveServerRoute = defineRouteContract({
  name: 'mcp.removeServer',
  input: type<{ serverName: string }>(),
  output: type<{ removed: true }>()
})

export const mcpSetServerEnabledRoute = defineRouteContract({
  name: 'mcp.setServerEnabled',
  input: type<{ serverName: string; enabled: boolean }>(),
  output: type<EnabledPayload>()
})

export const mcpSetEnabledRoute = defineRouteContract({
  name: 'mcp.setEnabled',
  input: type<EnabledPayload>(),
  output: type<EnabledPayload>()
})

export const mcpIsServerRunningRoute = defineRouteContract({
  name: 'mcp.isServerRunning',
  input: type<{ serverName: string }>(),
  output: type<{ running: boolean }>()
})

export const mcpStartServerRoute = defineRouteContract({
  name: 'mcp.startServer',
  input: type<{ serverName: string }>(),
  output: type<{ started: true }>()
})

export const mcpStopServerRoute = defineRouteContract({
  name: 'mcp.stopServer',
  input: type<{ serverName: string }>(),
  output: type<{ stopped: true }>()
})

type ServerIdPayload = { serverId: string }

type ServerAuthStatusResult = { status: McpServerAuthStatus }

export const mcpGetServerAuthStatusRoute = defineRouteContract({
  name: 'mcp.getServerAuthStatus',
  input: type<ServerIdPayload>(),
  output: type<ServerAuthStatusResult>()
})

export const mcpStartServerAuthRoute = defineRouteContract({
  name: 'mcp.startServerAuth',
  input: type<ServerIdPayload>(),
  output: type<ServerAuthStatusResult>()
})

export const mcpCompleteServerAuthFromCallbackUrlRoute = defineRouteContract({
  name: 'mcp.completeServerAuthFromCallbackUrl',
  input: type<{ serverId: string; callbackUrl: string }>(),
  output: type<ServerAuthStatusResult>()
})

export const mcpLogoutServerAuthRoute = defineRouteContract({
  name: 'mcp.logoutServerAuth',
  input: type<ServerIdPayload>(),
  output: type<ServerAuthStatusResult>()
})

export const mcpCredentialsGetStatusRoute = defineRouteContract({
  name: 'mcp.credentials.getStatus',
  input: type<ServerIdPayload>(),
  output: type<{ credentials: McpCredentialStatus[] }>()
})

export const mcpCredentialsSetRoute = defineRouteContract({
  name: 'mcp.credentials.set',
  input: type<{ binding: McpCredentialBinding; credential: McpCredentialInput }>(),
  output: type<{ status: McpCredentialStatus }>()
})

export const mcpCredentialsRemoveRoute = defineRouteContract({
  name: 'mcp.credentials.remove',
  input: type<{
    binding: McpCredentialBinding
    kind: 'client_secret' | 'private_key' | 'enterprise_resource_secret'
  }>(),
  output: type<{ status: McpCredentialStatus }>()
})

export const mcpEnterpriseProfilesListRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.list',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ profiles: McpEnterpriseIdentityProfile[] }>()
})

export const mcpEnterpriseProfilesSaveRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.save',
  input: type<{ profile: McpEnterpriseIdentityProfile }>(),
  output: type<{ profile: McpEnterpriseIdentityProfile }>()
})

type EnterpriseProfileIdPayload = { profileId: string }

export const mcpEnterpriseProfilesRemoveRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.remove',
  input: type<EnterpriseProfileIdPayload>(),
  output: type<{ removed: true }>()
})

type EnterpriseIdentityStatusResult = { status: McpEnterpriseIdentityStatus }

export const mcpEnterpriseProfilesSetClientSecretRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.setClientSecret',
  input: type<{ profileId: string; secret: string }>(),
  output: type<EnterpriseIdentityStatusResult>()
})

export const mcpEnterpriseProfilesGetStatusRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.getStatus',
  input: type<EnterpriseProfileIdPayload>(),
  output: type<EnterpriseIdentityStatusResult>()
})

export const mcpEnterpriseProfilesStartAuthRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.startAuth',
  input: type<EnterpriseProfileIdPayload>(),
  output: type<EnterpriseIdentityStatusResult>()
})

export const mcpEnterpriseProfilesCompleteAuthRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.completeAuth',
  input: type<{ profileId: string; callbackUrl: string }>(),
  output: type<EnterpriseIdentityStatusResult>()
})

export const mcpEnterpriseProfilesLogoutRoute = defineRouteContract({
  name: 'mcp.enterpriseProfiles.logout',
  input: type<EnterpriseProfileIdPayload>(),
  output: type<EnterpriseIdentityStatusResult>()
})

export const mcpGetServerDiagnosticsRoute = defineRouteContract({
  name: 'mcp.getServerDiagnostics',
  input: type<{ serverId: string }>(),
  output: type<{ diagnostics: McpServerDiagnostics }>()
})

export const mcpGetPromptRoute = defineRouteContract({
  name: 'mcp.getPrompt',
  input: type<{ prompt: PromptListEntry; args?: Record<string, unknown> }>(),
  output: type<{ result: unknown }>()
})

export const mcpReadResourceRoute = defineRouteContract({
  name: 'mcp.readResource',
  input: type<{ resource: ResourceListEntry }>(),
  output: type<{ resource: Resource }>()
})

export const mcpSubmitSamplingDecisionRoute = defineRouteContract({
  name: 'mcp.submitSamplingDecision',
  input: type<{ decision: McpSamplingDecision }>(),
  output: type<{ submitted: true }>()
})

export const mcpCancelSamplingRequestRoute = defineRouteContract({
  name: 'mcp.cancelSamplingRequest',
  input: type<{ requestId: string; reason?: string }>(),
  output: type<{ cancelled: true }>()
})

export const mcpSubmitElicitationDecisionRoute = defineRouteContract({
  name: 'mcp.submitElicitationDecision',
  input: type<{ decision: McpElicitationDecision }>(),
  output: type<{ submitted: true }>()
})

export const mcpCancelElicitationRequestRoute = defineRouteContract({
  name: 'mcp.cancelElicitationRequest',
  input: type<{ requestId: string; reason?: string }>(),
  output: type<{ cancelled: true }>()
})

export const mcpAppsPrepareViewRoute = defineRouteContract({
  name: 'mcp.apps.prepareView',
  input: type<{
    descriptor: McpAppDescriptor
    conversationId: string
    messageId: string
    blockId: string
    toolInput: BoundedMcpJsonObject
  }>(),
  output: type<{ view: McpAppPreparedView }>()
})

export const mcpAppsPrepareHostViewRoute = defineRouteContract({
  name: 'mcp.apps.prepareHostView',
  input: type<{ kind: (typeof HOST_VIEW_KINDS)[number] }>(),
  output: type<{ view: McpHostPreparedView }>()
})

export const mcpAppsPrepareHtmlRenderRoute = defineRouteContract({
  name: 'mcp.apps.prepareHtmlRender',
  input: type<{
    conversationId: string
    messageId: string
    blockId: string
  }>(),
  output: type<{ view: McpHostPreparedView }>()
})

export const mcpAppsReadHtmlRenderSectionsRoute = defineRouteContract({
  name: 'mcp.apps.readHtmlRenderSections',
  input: type<RouteContractInput<typeof mcpAppsPrepareHtmlRenderRoute>>(),
  output: type<{ sections: Array<{ id: string; html: string }> }>()
})

export const mcpAppsReleaseViewRoute = defineRouteContract({
  name: 'mcp.apps.releaseView',
  input: type<{ instanceId: string }>(),
  output: type<{ released: true }>()
})

export const mcpAppsCallToolRoute = defineRouteContract({
  name: 'mcp.apps.callTool',
  input: type<{
    instanceId: string
    name: string
    arguments: BoundedMcpJsonObject
  }>(),
  output: type<{
    call: { result: McpAppToolResult; toolAccessSuspended: boolean }
  }>()
})

type AppListPageInput = { instanceId: string; cursor?: string }

export const mcpAppsListToolsRoute = defineRouteContract({
  name: 'mcp.apps.listTools',
  input: type<AppListPageInput>(),
  output: type<{
    tools: Tool[]
    nextCursor?: string
    _meta?: BoundedMcpJsonObject
  }>()
})

export const mcpAppsListResourcesRoute = defineRouteContract({
  name: 'mcp.apps.listResources',
  input: type<AppListPageInput>(),
  output: type<{
    resources: McpAppServerResource[]
    nextCursor?: string
    _meta?: Record<string, JsonValue>
  }>()
})

export const mcpAppsListResourceTemplatesRoute = defineRouteContract({
  name: 'mcp.apps.listResourceTemplates',
  input: type<AppListPageInput>(),
  output: type<{
    resourceTemplates: McpAppServerResourceTemplate[]
    nextCursor?: string
    _meta?: Record<string, JsonValue>
  }>()
})

export const mcpAppsListPromptsRoute = defineRouteContract({
  name: 'mcp.apps.listPrompts',
  input: type<AppListPageInput>(),
  output: type<{
    prompts: McpAppServerPrompt[]
    nextCursor?: string
    _meta?: Record<string, JsonValue>
  }>()
})

export const mcpAppsReadResourceRoute = defineRouteContract({
  name: 'mcp.apps.readResource',
  input: type<{ instanceId: string; uri: string }>(),
  output: type<{
    contents: Array<{
      uri: string
      mimeType?: string
      text?: string
      blob?: string
      _meta?: Record<string, JsonValue>
    }>
  }>()
})

export const mcpAppsOpenLinkRoute = defineRouteContract({
  name: 'mcp.apps.openLink',
  input: type<{ instanceId: string; url: string }>(),
  output: type<{ opened: boolean }>()
})

export const mcpAppsAuthorizeMessageRoute = defineRouteContract({
  name: 'mcp.apps.authorizeMessage',
  input: type<{ instanceId: string; text: string }>(),
  output: type<{ approved: boolean }>()
})

export const mcpAppsUpdateModelContextRoute = defineRouteContract({
  name: 'mcp.apps.updateModelContext',
  input: type<{
    instanceId: string
    content?: McpContentItem[]
    structuredContent?: BoundedMcpJsonObject
  }>(),
  output: type<{ approved: boolean; approvedHash?: string }>()
})

export const mcpAppsRetryToolAccessRoute = defineRouteContract({
  name: 'mcp.apps.retryToolAccess',
  input: type<{ instanceId: string }>(),
  output: type<{ retried: true }>()
})

export const mcpAppsSubmitConsentRoute = defineRouteContract({
  name: 'mcp.apps.submitConsent',
  input: type<{ requestId: string; approved: boolean }>(),
  output: type<{ submitted: true }>()
})

export const mcpGetNpmRegistryStatusRoute = defineRouteContract({
  name: 'mcp.getNpmRegistryStatus',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ status: NpmRegistryStatus }>()
})

export const mcpRefreshNpmRegistryRoute = defineRouteContract({
  name: 'mcp.refreshNpmRegistry',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ registry: string }>()
})

export const mcpSetCustomNpmRegistryRoute = defineRouteContract({
  name: 'mcp.setCustomNpmRegistry',
  acceptsEmptyInput: true,
  input: type<{ registry?: string }>(),
  output: type<{ updated: true }>()
})

export const mcpSetAutoDetectNpmRegistryRoute = defineRouteContract({
  name: 'mcp.setAutoDetectNpmRegistry',
  input: type<EnabledPayload>(),
  output: type<EnabledPayload>()
})

export const mcpClearNpmRegistryCacheRoute = defineRouteContract({
  name: 'mcp.clearNpmRegistryCache',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ cleared: true }>()
})

export const mcpRouterListServersRoute = defineRouteContract({
  name: 'mcp.router.listServers',
  input: type<{ page: number; limit: number }>(),
  output: type<{ servers: McpRouterMarketItem[] }>()
})

export const mcpRouterInstallServerRoute = defineRouteContract({
  name: 'mcp.router.installServer',
  input: type<{ serverKey: string }>(),
  output: type<{ installed: boolean }>()
})

export const mcpRouterGetApiKeyRoute = defineRouteContract({
  name: 'mcp.router.getApiKey',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ key: string }>()
})

export const mcpRouterSetApiKeyRoute = defineRouteContract({
  name: 'mcp.router.setApiKey',
  input: type<{ key: string }>(),
  output: type<{ saved: true }>()
})

export const mcpRouterIsServerInstalledRoute = defineRouteContract({
  name: 'mcp.router.isServerInstalled',
  input: type<{ source: string; sourceId: string }>(),
  output: type<{ installed: boolean }>()
})

export const mcpRouterListInstalledServerIdsRoute = defineRouteContract({
  name: 'mcp.router.listInstalledServerIds',
  input: type<{ source: string; sourceIds: string[] }>(),
  output: type<{ installedSourceIds: string[] }>()
})
