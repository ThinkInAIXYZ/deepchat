import { createHash } from 'node:crypto'
import logger from '@shared/logger'
import {
  TOOL_EXECUTION,
  type MCPContentItem,
  type MCPTextContent,
  type MCPServerConfig,
  type MCPToolCall,
  type MCPToolDefinition,
  type McpToolDefinitionsSnapshot,
  type MCPToolResponse,
  type McpExpectedToolTarget,
  type Resource,
  type Tool,
  type ToolDispatchCommit,
  type ToolOutcomeProjectionRegistrar,
  type ToolCallResult
} from '@shared/types/mcp'
import type { AgentSettingsPort } from '@/agent/settings'
import { ServerManager } from './serverManager'
import { McpClient } from './mcpClient'
import { jsonrepair } from 'jsonrepair'
import { getExplicitlyDeniedPluginTools, resolvePluginToolPolicy } from '@/plugin/toolPolicyStore'
import type { DeepchatEventPublisher } from '@shared/contracts/events'
import type { SemanticNotificationPublisher } from '@/notifications'
import { awaitWithAbort } from '@/lib/awaitWithAbort'
import type { McpSettings } from './settings'
import { CUA_PLUGIN_ID, FREEFALL_PLUGIN_ID, isComputerUsePluginId } from '@shared/types/plugin'
import type { FreefallPermissionKey } from '@shared/freefallPermissions'
import {
  appendCuaResultProjections,
  normalizeCuaToolArguments,
  validateCuaSnapshotTargetArguments
} from '@/plugin/cuaToolAdapter'
import type {
  PluginOwnedToolCatalogRegistration,
  PluginRuntimeStartReason
} from '@/plugin/runtimeSupervisor'
import { createPersistedMcpToolResult, getToolVisibility } from './resultProjection'
import { resolveCachedImageDataUrl as resolveCachedImageDataUrlFromDisk } from '@/platform/imageCache'
import { findJsonValueDifference, type JsonValueDifference } from './schemaValidation'
import { types as nodeTypes } from 'node:util'
import { McpPreDispatchError, type McpPreDispatchErrorCode } from './errors'

const isAbortError = (error: unknown): boolean =>
  error instanceof Error && (error.name === 'AbortError' || error.name === 'CanceledError')

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)

const deepFreeze = <T>(value: T, seen = new Set<object>()): T => {
  if (!value || typeof value !== 'object' || seen.has(value)) return value
  seen.add(value)
  for (const key of Reflect.ownKeys(value)) {
    deepFreeze(Reflect.get(value, key), seen)
  }
  return Object.freeze(value)
}

const PLUGIN_RUNTIME_DIAGNOSTIC_TIMEOUT_MS = 30_000
const FREEFALL_SNAPSHOT_TTL_MS = 120_000
const TOOL_CATALOG_VALIDATION_TIMEOUT_MS = 30_000
const MAX_SCHEMA_DIFFERENCE_PATH_LENGTH = 512
const MAX_CACHED_IMAGE_ARGUMENT_REFERENCES = 8
const MAX_MCP_EXECUTION_ARGUMENT_BYTES = 32 * 1024 * 1024
const MAX_CACHED_TOOL_SNAPSHOT_DEFINITIONS = 1_024
const MAX_CACHED_TOOL_SNAPSHOT_DEFINITION_BYTES = 256 * 1_024
const MAX_CACHED_TOOL_SNAPSHOT_TOTAL_BYTES = 4 * 1_024 * 1_024
const MAX_CACHED_TOOL_SNAPSHOT_DEFINITION_NODES = 100_000
const MAX_CACHED_TOOL_SNAPSHOT_TOTAL_NODES = 500_000
const MAX_CACHED_TOOL_SNAPSHOT_DEPTH = 64
const MAX_CACHED_TOOL_SNAPSHOT_SOURCES = 1_024
const MAX_CACHED_TOOL_SNAPSHOT_SOURCE_NAME_BYTES = 1_024
const CACHED_IMAGE_REFERENCE_PATTERN = /^imgcache:\/\/\S+$/i
const CACHED_IMAGE_PREFIX_LENGTH = 'imgcache://'.length

const SCHEMA_DIFFERENCE_REASONS: Record<JsonValueDifference['kind'], string> = {
  type: 'type differs',
  value: 'value differs',
  'array-length': 'array length differs',
  'missing-key': 'missing from live schema',
  'unexpected-key': 'not present in packaged schema'
}

const formatSchemaDifference = (difference: JsonValueDifference): string => {
  const path =
    difference.path.length <= MAX_SCHEMA_DIFFERENCE_PATH_LENGTH
      ? difference.path
      : `${difference.path.slice(0, MAX_SCHEMA_DIFFERENCE_PATH_LENGTH - 3)}...`
  return `${JSON.stringify(path)} (${SCHEMA_DIFFERENCE_REASONS[difference.kind]})`
}

type McpToolAccessContext = {
  enabledTools?: string[]
  enabledServerIds?: string[]
  agentId?: string
  conversationId?: string
  includeRegularServers?: boolean
  expectedServerNames?: string[]
}

export type ComputerUsePreviewCall = {
  conversationId: string
  runId: string
  toolCallId: string
  toolName: string
  args: Record<string, unknown>
  dispatchSequence: number
  postedClick?: { x: number; y: number; snapshotId: string }
  source: {
    serverName: string
    ownerPluginId?: string
  }
}

export type ComputerUsePreviewObserver = {
  shouldCaptureAfterClick?(call: ComputerUsePreviewCall): boolean
  started(call: ComputerUsePreviewCall): void
  completed(call: ComputerUsePreviewCall, result: MCPToolResponse): void
  failed(call: ComputerUsePreviewCall, error: unknown): void
}

type ActiveToolDefinitionsRefresh = {
  completion: Promise<void>
  settle: () => void
}

type CachedImageDataUrlResolver = (source: string, signal?: AbortSignal) => Promise<string>

type CachedImageResolutionContext = {
  dataUrls: Map<string, Promise<string>>
  referenceCount: number
  expandedBytes: number
}

type PluginMcpOwnershipPort = {
  ownsServer(serverName: string): boolean
  isServerAvailable(serverName: string): boolean
  getOwnerPluginId(serverName: string): string | undefined
  getAvailableToolCatalogs(): PluginOwnedToolCatalogRegistration[]
  getAvailableToolServerNames(): string[]
  ensureRunning(serverName: string, reason: PluginRuntimeStartReason): Promise<void>
  stopServer?(serverName: string): Promise<void>
}

const NO_PLUGIN_OWNERSHIP: PluginMcpOwnershipPort = {
  ownsServer: () => false,
  isServerAvailable: () => false,
  getOwnerPluginId: () => undefined,
  getAvailableToolCatalogs: () => [],
  getAvailableToolServerNames: () => [],
  ensureRunning: async (serverName) => {
    throw new Error(`Plugin runtime server "${serverName}" is not registered`)
  }
}

type ToolSource = {
  serverName: string
  displayName: string
  icon: string
  tools: readonly Tool[]
  client?: McpClient
  catalogBacked: boolean
}

type ToolTarget = {
  serverName: string
  originalName: string
  client?: McpClient
  catalogBacked: boolean
  catalogTool?: Tool
  definition: MCPToolDefinition
}

type CatalogValidationState = {
  readonly liveTools: ReadonlyMap<string, Tool>
  readonly verifiedToolNames: Set<string>
}

const normalizeStringList = (items?: string[]): string[] | undefined => {
  if (!Array.isArray(items)) {
    return undefined
  }
  return Array.from(new Set(items.map((item) => item.trim()).filter(Boolean)))
}

const normalizeToolAccessContext = (
  input?: string[] | McpToolAccessContext
): McpToolAccessContext => {
  if (Array.isArray(input)) {
    return { enabledTools: normalizeStringList(input) }
  }
  return {
    enabledTools: normalizeStringList(input?.enabledTools),
    enabledServerIds: normalizeStringList(input?.enabledServerIds),
    agentId: input?.agentId?.trim() || undefined,
    conversationId: input?.conversationId?.trim() || undefined,
    includeRegularServers: input?.includeRegularServers,
    expectedServerNames: normalizeStringList(input?.expectedServerNames)
  }
}

function assertBoundedCachedToolSnapshot(definitions: readonly MCPToolDefinition[]): void {
  if (definitions.length > MAX_CACHED_TOOL_SNAPSHOT_DEFINITIONS) {
    throw new Error('Cached Tool definition snapshot exceeds its definition limit.')
  }

  let totalBytes = 0
  let totalNodes = 0
  for (const definition of definitions) {
    const ancestors = new Set<object>()
    const stack: Array<
      | { readonly kind: 'enter'; readonly value: unknown; readonly depth: number }
      | { readonly kind: 'exit'; readonly value: object }
    > = [{ kind: 'enter', value: definition, depth: 0 }]
    let definitionBytes = 0
    let definitionNodes = 0
    const addBytes = (bytes: number): void => {
      definitionBytes += bytes
      totalBytes += bytes
      if (
        definitionBytes > MAX_CACHED_TOOL_SNAPSHOT_DEFINITION_BYTES ||
        totalBytes > MAX_CACHED_TOOL_SNAPSHOT_TOTAL_BYTES
      ) {
        throw new Error('Cached Tool definition snapshot exceeds its byte limit.')
      }
    }

    while (stack.length > 0) {
      const item = stack.pop()
      if (!item) break
      if (item.kind === 'exit') {
        ancestors.delete(item.value)
        continue
      }
      definitionNodes += 1
      totalNodes += 1
      if (
        definitionNodes > MAX_CACHED_TOOL_SNAPSHOT_DEFINITION_NODES ||
        totalNodes > MAX_CACHED_TOOL_SNAPSHOT_TOTAL_NODES ||
        item.depth > MAX_CACHED_TOOL_SNAPSHOT_DEPTH
      ) {
        throw new Error('Cached Tool definition snapshot exceeds its structural limit.')
      }

      if (item.value === null) {
        addBytes(4)
        continue
      }
      if (typeof item.value === 'boolean') {
        addBytes(item.value ? 4 : 5)
        continue
      }
      if (typeof item.value === 'number') {
        if (!Number.isFinite(item.value)) {
          throw new Error('Cached Tool definition snapshot contains a non-JSON value.')
        }
        addBytes(Buffer.byteLength(JSON.stringify(item.value), 'utf8'))
        continue
      }
      if (typeof item.value === 'string') {
        if (Buffer.byteLength(item.value, 'utf8') > MAX_CACHED_TOOL_SNAPSHOT_DEFINITION_BYTES) {
          throw new Error('Cached Tool definition snapshot exceeds its byte limit.')
        }
        addBytes(Buffer.byteLength(JSON.stringify(item.value), 'utf8'))
        continue
      }
      if (!item.value || typeof item.value !== 'object') {
        throw new Error('Cached Tool definition snapshot contains a non-JSON value.')
      }
      if (ancestors.has(item.value) || nodeTypes.isProxy(item.value)) {
        throw new Error('Cached Tool definition snapshot contains an unsafe object graph.')
      }
      if (Object.getOwnPropertySymbols(item.value).length > 0) {
        throw new Error('Cached Tool definition snapshot contains a symbol property.')
      }

      ancestors.add(item.value)
      stack.push({ kind: 'exit', value: item.value })
      if (Array.isArray(item.value)) {
        const keys = Object.getOwnPropertyNames(item.value).filter((key) => key !== 'length')
        if (keys.length !== item.value.length) {
          throw new Error('Cached Tool definition snapshot contains an invalid array.')
        }
        addBytes(2 + Math.max(0, item.value.length - 1))
        for (let index = item.value.length - 1; index >= 0; index -= 1) {
          const descriptor = Object.getOwnPropertyDescriptor(item.value, String(index))
          if (!descriptor?.enumerable || !('value' in descriptor)) {
            throw new Error('Cached Tool definition snapshot contains an unsafe property.')
          }
          stack.push({ kind: 'enter', value: descriptor.value, depth: item.depth + 1 })
        }
        continue
      }

      const prototype = Object.getPrototypeOf(item.value)
      if (prototype !== Object.prototype && prototype !== null) {
        throw new Error('Cached Tool definition snapshot contains a non-JSON object.')
      }
      const keys = Object.getOwnPropertyNames(item.value)
      let includedProperties = 0
      for (let index = keys.length - 1; index >= 0; index -= 1) {
        const key = keys[index]
        const descriptor = Object.getOwnPropertyDescriptor(item.value, key)
        if (!descriptor?.enumerable || !('value' in descriptor)) {
          throw new Error('Cached Tool definition snapshot contains an unsafe property.')
        }
        if (descriptor.value === undefined) continue
        addBytes(
          Buffer.byteLength(JSON.stringify(key), 'utf8') + 1 + (includedProperties > 0 ? 1 : 0)
        )
        includedProperties += 1
        stack.push({ kind: 'enter', value: descriptor.value, depth: item.depth + 1 })
      }
      addBytes(2)
    }
  }
}

function assertBoundedCachedToolSnapshotSources(serverNames: readonly string[]): void {
  if (serverNames.length > MAX_CACHED_TOOL_SNAPSHOT_SOURCES) {
    throw new Error('Cached Tool definition snapshot exceeds its source limit.')
  }
  for (const serverName of serverNames) {
    if (Buffer.byteLength(serverName, 'utf8') > MAX_CACHED_TOOL_SNAPSHOT_SOURCE_NAME_BYTES) {
      throw new Error('Cached Tool definition snapshot exceeds its source-name limit.')
    }
  }
}

export class ToolManager {
  private readonly agentSettings: Pick<AgentSettingsPort, 'getAcpAgents' | 'getAgentMcpSelections'>
  private readonly mcpSettings: McpSettings
  private serverManager: ServerManager
  private cachedToolDefinitions: MCPToolDefinition[] | null = null
  private cachedToolDefinitionFailedServerNames: ReadonlySet<string> | null = null
  private cachedToolDefinitionSuccessfulServerNames: ReadonlySet<string> | null = null
  private toolNameToTargetMap: Map<string, ToolTarget> | null = null
  private catalogValidationPromises = new WeakMap<McpClient, Promise<CatalogValidationState>>()
  private toolDefinitionsCacheGeneration = 0
  private nextPreviewDispatchSequence = 0
  private activeToolDefinitionsRefresh: ActiveToolDefinitionsRefresh | null = null
  private readonly activeServerCallCounts = new Map<string, number>()
  private readonly permissionOperationQueues = new Map<string, Promise<void>>()
  private readonly liveSnapshotExpiries = new Map<string, number>()

  constructor(
    agentSettings: Pick<AgentSettingsPort, 'getAcpAgents' | 'getAgentMcpSelections'>,
    mcpSettings: McpSettings,
    serverManager: ServerManager,
    private readonly semanticNotifications: SemanticNotificationPublisher,
    private readonly publishEvent: DeepchatEventPublisher,
    private readonly pluginOwnership: PluginMcpOwnershipPort = NO_PLUGIN_OWNERSHIP,
    private readonly computerUsePreviewObserver?: ComputerUsePreviewObserver,
    private readonly resolveCachedImageDataUrl: CachedImageDataUrlResolver = resolveCachedImageDataUrlFromDisk
  ) {
    this.agentSettings = agentSettings
    this.mcpSettings = mcpSettings
    this.serverManager = serverManager
  }

  public invalidateRegistry(): void {
    console.info('MCP client list updated, clearing tool definitions cache and target map.')
    this.toolDefinitionsCacheGeneration += 1
    this.activeToolDefinitionsRefresh?.settle()
    this.activeToolDefinitionsRefresh = null
    this.cachedToolDefinitions = null
    this.cachedToolDefinitionFailedServerNames = null
    this.cachedToolDefinitionSuccessfulServerNames = null
    this.toolNameToTargetMap = null
    this.catalogValidationPromises = new WeakMap()
  }

  public snapshotCachedToolDefinitions(
    access?: string[] | McpToolAccessContext
  ): McpToolDefinitionsSnapshot {
    if (
      this.cachedToolDefinitions === null ||
      this.cachedToolDefinitionFailedServerNames === null ||
      this.cachedToolDefinitionSuccessfulServerNames === null ||
      this.toolNameToTargetMap === null
    ) {
      return Object.freeze({ state: 'uninitialized' })
    }
    const context = normalizeToolAccessContext(access)
    const selectedDefinitions = this.filterToolDefinitionsByContext(
      this.cachedToolDefinitions,
      context
    )
    assertBoundedCachedToolSnapshot(selectedDefinitions)
    const tools = selectedDefinitions.map((definition) => deepFreeze(structuredClone(definition)))
    const hasExplicitExpectedServerNames = context.expectedServerNames !== undefined
    const expectedServerNames = Array.from(
      new Set([
        ...(context.expectedServerNames ?? []),
        ...this.pluginOwnership.getAvailableToolServerNames()
      ])
    )
    assertBoundedCachedToolSnapshotSources(expectedServerNames)
    const expectedServerNameSet = new Set(expectedServerNames)
    const failedServerNames = new Set(
      [...this.cachedToolDefinitionFailedServerNames].filter((serverName) =>
        hasExplicitExpectedServerNames
          ? expectedServerNameSet.has(serverName)
          : this.isServerAllowedByContext(serverName, context)
      )
    )
    for (const serverName of expectedServerNames) {
      if (
        !this.cachedToolDefinitionSuccessfulServerNames.has(serverName) &&
        !this.cachedToolDefinitionFailedServerNames.has(serverName)
      ) {
        failedServerNames.add(serverName)
      }
    }
    const failedSourceCount = failedServerNames.size
    return Object.freeze({
      state: 'ready',
      tools: Object.freeze(tools),
      complete: failedSourceCount === 0,
      failedSourceCount
    })
  }

  private isPluginOwnedClient(client: McpClient): boolean {
    return this.pluginOwnership.ownsServer(client.serverName)
  }

  public async getRunningClients(): Promise<McpClient[]> {
    return this.serverManager.getRunningClients()
  }

  private beginServerCall(serverName: string): void {
    this.activeServerCallCounts.set(
      serverName,
      (this.activeServerCallCounts.get(serverName) ?? 0) + 1
    )
  }

  private endServerCall(serverName: string): void {
    const next = (this.activeServerCallCounts.get(serverName) ?? 0) - 1
    if (next <= 0) {
      this.activeServerCallCounts.delete(serverName)
    } else {
      this.activeServerCallCounts.set(serverName, next)
    }
  }

  private hasActiveServerCalls(serverName: string): boolean {
    return (this.activeServerCallCounts.get(serverName) ?? 0) > 0
  }

  private recordLiveSnapshot(serverName: string, structuredContent: unknown): void {
    if (
      !structuredContent ||
      typeof structuredContent !== 'object' ||
      Array.isArray(structuredContent)
    ) {
      return
    }
    const snapshotId = (structuredContent as Record<string, unknown>).snapshot_id
    if (typeof snapshotId === 'string' && snapshotId.length > 0) {
      this.liveSnapshotExpiries.set(serverName, Date.now() + FREEFALL_SNAPSHOT_TTL_MS)
    }
  }

  private hasLiveSnapshot(serverName: string): boolean {
    const expiresAt = this.liveSnapshotExpiries.get(serverName)
    if (expiresAt === undefined) {
      return false
    }
    if (expiresAt <= Date.now()) {
      this.liveSnapshotExpiries.delete(serverName)
      return false
    }
    return true
  }

  private async stopIdlePluginServer(serverName: string): Promise<void> {
    if (!this.pluginOwnership.stopServer) {
      return
    }
    await this.pluginOwnership.stopServer(serverName)
    this.liveSnapshotExpiries.delete(serverName)
  }

  public async checkPluginRuntimePermissions(
    serverName: string,
    options?: { fresh?: boolean }
  ): Promise<unknown> {
    return await this.runPluginRuntimePermissionTool(
      serverName,
      'check_permissions',
      { prompt: false },
      { fresh: options?.fresh ?? false }
    )
  }

  public async requestPluginRuntimePermission(
    serverName: string,
    permission: FreefallPermissionKey
  ): Promise<unknown> {
    return await this.runPluginRuntimePermissionTool(
      serverName,
      'request_permissions',
      { permission },
      { fresh: false }
    )
  }

  private async runPluginRuntimePermissionTool(
    serverName: string,
    toolName: 'check_permissions' | 'request_permissions',
    args: Record<string, unknown>,
    options?: { fresh?: boolean }
  ): Promise<unknown> {
    if (!this.pluginOwnership.ownsServer(serverName)) {
      throw new Error(`MCP server "${serverName}" is not owned by a plugin runtime`)
    }
    if (!this.pluginOwnership.isServerAvailable(serverName)) {
      throw new Error(`Plugin runtime server "${serverName}" is not available`)
    }

    const previous = this.permissionOperationQueues.get(serverName) ?? Promise.resolve()
    let releaseQueue = () => {}
    const current = new Promise<void>((resolve) => {
      releaseQueue = resolve
    })
    const queueTail = previous.then(() => current)
    this.permissionOperationQueues.set(serverName, queueTail)

    await previous
    try {
      if (!this.pluginOwnership.isServerAvailable(serverName)) {
        throw new Error(`Plugin runtime server "${serverName}" is not available`)
      }

      const wasRunningBefore = Boolean(this.serverManager.getClient(serverName))
      if (!wasRunningBefore) {
        this.liveSnapshotExpiries.delete(serverName)
      }
      const canRestartIdleHelper =
        !this.hasActiveServerCalls(serverName) && !this.hasLiveSnapshot(serverName)
      const shouldFreshRestart = Boolean(options?.fresh) && canRestartIdleHelper

      // macOS caches Screen Recording and Input Monitoring TCC status per process; restart only on explicit fresh probes when no live snapshot is active.
      if (shouldFreshRestart && wasRunningBefore) {
        await this.stopIdlePluginServer(serverName)
      }

      try {
        await this.pluginOwnership.ensureRunning(serverName, 'runtime-test')
        if (!this.pluginOwnership.isServerAvailable(serverName)) {
          throw new Error(`Plugin runtime server "${serverName}" is no longer available`)
        }
        const client = this.serverManager.getClient(serverName)
        if (!client) {
          throw new Error(`Plugin runtime server "${serverName}" has no running client`)
        }
        const signal = AbortSignal.timeout(PLUGIN_RUNTIME_DIAGNOSTIC_TIMEOUT_MS)
        const catalogTool = this.getCatalogTool(serverName, toolName)
        await this.verifyCatalogTool(client, catalogTool, signal)
        const result = await client.callTool(toolName, args, { signal })
        if (result.isError) {
          const detail = result.content
            ?.filter((item): item is MCPTextContent => item.type === 'text')
            .map((item) => item.text)
            .filter(Boolean)
            .join('; ')
          throw new Error(detail || `Plugin runtime server "${serverName}" permission check failed`)
        }
        return result
      } finally {
        if (
          (shouldFreshRestart || !wasRunningBefore) &&
          !this.hasActiveServerCalls(serverName) &&
          !this.hasLiveSnapshot(serverName) &&
          this.pluginOwnership.stopServer &&
          this.serverManager.getClient(serverName)
        ) {
          await this.stopIdlePluginServer(serverName).catch((error) => {
            logger.warn(
              `[MCP] Failed to stop idle plugin runtime "${serverName}" after ${toolName}:`,
              error
            )
          })
        }
      }
    } finally {
      releaseQueue()
      if (this.permissionOperationQueues.get(serverName) === queueTail) {
        this.permissionOperationQueues.delete(serverName)
      }
    }
  }

  public async getAllToolDefinitions(
    access?: string[] | McpToolAccessContext,
    options?: { signal?: AbortSignal }
  ): Promise<MCPToolDefinition[]> {
    options?.signal?.throwIfAborted()
    const context = normalizeToolAccessContext(access)
    if (this.cachedToolDefinitions !== null) {
      return this.filterToolDefinitionsByContext(this.cachedToolDefinitions, context)
    }

    const activeRefresh = this.activeToolDefinitionsRefresh
    if (activeRefresh) {
      await awaitWithAbort(activeRefresh.completion, options?.signal)
      return await this.getAllToolDefinitions(access, options)
    }

    let resolveRefresh = () => {}
    const refreshCompletion = new Promise<void>((resolve) => {
      resolveRefresh = resolve
    })
    const refresh: ActiveToolDefinitionsRefresh = {
      completion: refreshCompletion,
      settle: () => resolveRefresh()
    }
    this.activeToolDefinitionsRefresh = refresh

    try {
      const refreshGeneration = this.toolDefinitionsCacheGeneration
      console.info('Fetching/refreshing tool definitions and target map...')
      const clients = await awaitWithAbort(this.serverManager.getRunningClients(), options?.signal)
      const loadedSources = await this.loadToolSources(clients ?? [], options?.signal)
      const sources = loadedSources.sources
      const serverConfigs = await awaitWithAbort(this.mcpSettings.getMcpServers(), options?.signal)
      const results: MCPToolDefinition[] = []
      const nextToolNameToTargetMap = new Map<string, ToolTarget>()

      if (sources.length === 0) {
        console.warn('No live MCP tools or on-demand plugin tool catalogs found.')
      }

      const toolNameToServerMap: Map<string, string> = new Map()
      const toolsToRename: Map<string, Set<string>> = new Map()

      for (const source of sources) {
        const currentServerRenames = toolsToRename.get(source.serverName) ?? new Set<string>()
        for (const tool of source.tools) {
          if (!getToolVisibility(tool).includes('model')) {
            continue
          }
          const originalServerName = toolNameToServerMap.get(tool.name)
          if (originalServerName && originalServerName !== source.serverName) {
            console.warn(
              `Conflict detected for tool '${tool.name}' between server '${originalServerName}' and '${source.serverName}'. Marking for rename.`
            )
            const originalServerRenames = toolsToRename.get(originalServerName) ?? new Set()
            originalServerRenames.add(tool.name)
            toolsToRename.set(originalServerName, originalServerRenames)
            currentServerRenames.add(tool.name)
          } else if (!originalServerName) {
            toolNameToServerMap.set(tool.name, source.serverName)
          }
        }
        if (currentServerRenames.size > 0) {
          toolsToRename.set(source.serverName, currentServerRenames)
        }
      }

      for (const source of sources) {
        const renamesForThisServer = toolsToRename.get(source.serverName) ?? new Set()
        for (const tool of source.tools) {
          if (!getToolVisibility(tool).includes('model')) {
            continue
          }
          let finalName = tool.name
          let finalDescription = tool.description ?? ''
          const originalName = tool.name

          if (renamesForThisServer.has(originalName)) {
            finalName = `${source.serverName}_${originalName}`
            finalDescription = `[${source.serverName}] ${tool.description ?? ''}`
          }

          const namePattern = /^[a-zA-Z0-9_-]+$/
          if (!namePattern.test(finalName)) {
            console.error(
              `Generated tool name '${finalName}' is invalid. Skipping tool '${originalName}' from server '${source.serverName}'. Please ensure the tool name matches the allowed pattern: /^[a-zA-Z0-9_-]+$/`
            )
            continue
          }

          const properties = isRecord(tool.inputSchema.properties)
            ? tool.inputSchema.properties
            : {}
          const toolProperties = Object.fromEntries(
            Object.entries(properties).map(([key, value]) => [
              key,
              isRecord(value) && !value.description
                ? { ...value, description: `Params of ${key}` }
                : value
            ])
          )

          const serverConfig = serverConfigs[source.serverName]
          const definition: MCPToolDefinition = {
            execution: TOOL_EXECUTION.write,
            type: 'function',
            function: {
              name: finalName,
              description: finalDescription,
              parameters: {
                type: 'object',
                properties: toolProperties,
                required: Array.isArray(tool.inputSchema.required) ? tool.inputSchema.required : []
              }
            },
            server: {
              name: source.serverName,
              icons: source.icon,
              description: source.displayName,
              id: serverConfig?.serverId,
              configGeneration: serverConfig?.configGeneration,
              bindingHash: serverConfig?.bindingHash
            },
            raw: {
              name: tool.name,
              title: tool.title,
              description: tool.description,
              icons: tool.icons,
              inputSchema: tool.inputSchema,
              outputSchema: tool.outputSchema,
              annotations: tool.annotations,
              _meta: tool._meta,
              execution: tool.execution
            }
          }
          results.push(definition)

          nextToolNameToTargetMap.set(finalName, {
            serverName: source.serverName,
            originalName,
            client: source.client,
            catalogBacked: source.catalogBacked,
            catalogTool: tool,
            definition: deepFreeze(structuredClone({ ...definition, source: 'mcp' as const }))
          })
        }
      }

      options?.signal?.throwIfAborted()
      if (refreshGeneration !== this.toolDefinitionsCacheGeneration) {
        if (this.activeToolDefinitionsRefresh === refresh) {
          this.activeToolDefinitionsRefresh = null
        }
        return await this.getAllToolDefinitions(access, options)
      }
      this.cachedToolDefinitions = results
      this.cachedToolDefinitionFailedServerNames = new Set(loadedSources.failedServerNames)
      this.cachedToolDefinitionSuccessfulServerNames = new Set(
        sources.map((source) => source.serverName)
      )
      this.toolNameToTargetMap = nextToolNameToTargetMap
      console.info(`Cached ${results.length} final tool definitions and populated target map.`)

      return this.filterToolDefinitionsByContext(this.cachedToolDefinitions, context)
    } finally {
      refresh.settle()
      if (this.activeToolDefinitionsRefresh === refresh) {
        this.activeToolDefinitionsRefresh = null
      }
    }
  }

  private async loadToolSources(
    clients: McpClient[],
    signal?: AbortSignal
  ): Promise<{ sources: ToolSource[]; failedServerNames: ReadonlySet<string> }> {
    const catalogRegistrations = this.pluginOwnership.getAvailableToolCatalogs()
    const catalogServerNames = new Set(
      catalogRegistrations.map((registration) => registration.serverName)
    )
    const sources: ToolSource[] = []
    const failedServerNames = new Set<string>()

    for (const client of clients) {
      if (
        (this.pluginOwnership.ownsServer(client.serverName) &&
          !this.pluginOwnership.isServerAvailable(client.serverName)) ||
        catalogServerNames.has(client.serverName)
      ) {
        continue
      }

      try {
        const tools = await awaitWithAbort(client.listTools({ signal }), signal)
        this.serverManager.clearServerLastError(client.serverName)
        if (!this.isPluginOwnedClient(client)) {
          this.recoverToolListNotification(client.serverName)
        }
        if (!tools) {
          continue
        }
        sources.push({
          serverName: client.serverName,
          displayName: client.serverConfig.descriptions as string,
          icon: client.serverConfig.icons as string,
          tools: this.filterExplicitlyDeniedTools(client.serverName, tools),
          client,
          catalogBacked: false
        })
      } catch (error) {
        if (signal?.aborted) {
          throw error
        }
        failedServerNames.add(client.serverName)
        this.handleToolListError(client, error)
      }
    }

    for (const registration of catalogRegistrations) {
      sources.push({
        serverName: registration.serverName,
        displayName: registration.displayName,
        icon: 'plugin',
        tools: this.filterExplicitlyDeniedTools(
          registration.serverName,
          registration.toolCatalog.tools
        ),
        catalogBacked: true
      })
    }
    return { sources, failedServerNames }
  }

  private filterExplicitlyDeniedTools(serverName: string, tools: readonly Tool[]): readonly Tool[] {
    const deniedTools = new Set(getExplicitlyDeniedPluginTools(serverName))
    return deniedTools.size === 0 ? tools : tools.filter((tool) => !deniedTools.has(tool.name))
  }

  private handleToolListError(client: McpClient, error: unknown): void {
    const errorMessage = error instanceof Error ? error.message : String(error)
    const serverName = client.serverName || 'Unknown server'
    console.error(`Failed to get tool list from server '${serverName}':`, errorMessage)
    this.serverManager.setServerLastError(serverName, errorMessage)
    if (this.isPluginOwnedClient(client)) {
      return
    }

    this.semanticNotifications.occur({
      code: 'mcp.toolListFailed',
      serverName
    })
  }

  private recoverToolListNotification(serverName: string): void {
    this.semanticNotifications.recover({
      code: 'mcp.toolListFailed',
      serverName
    })
  }

  private filterToolDefinitionsByContext(
    toolDefinitions: MCPToolDefinition[],
    context: McpToolAccessContext
  ): MCPToolDefinition[] {
    if (
      !context.enabledTools &&
      !context.enabledServerIds &&
      context.includeRegularServers !== false
    ) {
      return toolDefinitions
    }

    return toolDefinitions.filter((toolDef) => {
      const finalName = toolDef.function.name
      const target = this.toolNameToTargetMap?.get(finalName)
      const originalName = target?.originalName || finalName
      if (
        context.enabledTools &&
        !context.enabledTools.includes(finalName) &&
        !context.enabledTools.includes(originalName)
      ) {
        return false
      }
      return this.isServerAllowedByContext(toolDef.server.name, context)
    })
  }

  private isServerAllowedByContext(serverName: string, context: McpToolAccessContext): boolean {
    if (this.pluginOwnership.isServerAvailable(serverName)) {
      return true
    }
    if (context.includeRegularServers === false) {
      return false
    }
    return !context.enabledServerIds || context.enabledServerIds.includes(serverName)
  }

  private describeExpectedTargetMismatch(
    finalName: string,
    target: ToolTarget | undefined,
    expected: McpExpectedToolTarget | undefined,
    config?: MCPServerConfig | null
  ): string | null {
    if (!expected) {
      return null
    }
    if (expected.finalName !== finalName) {
      return 'the authorized tool name no longer matches the requested tool'
    }
    if (
      !target ||
      target.serverName !== expected.serverName ||
      target.originalName !== expected.originalName
    ) {
      return 'the authorized MCP tool now resolves to a different target'
    }
    if (config === null) {
      return 'the authorized MCP server configuration is no longer available'
    }
    if (
      config &&
      (config.serverId !== expected.serverId ||
        config.configGeneration !== expected.configGeneration ||
        config.bindingHash !== expected.bindingHash)
    ) {
      return 'the authorized MCP server binding changed before dispatch'
    }
    return null
  }

  private createTargetChangedResponse(
    toolCallId: string,
    reason: string,
    throwError = false
  ): MCPToolResponse {
    return this.createPreDispatchErrorResponse(
      toolCallId,
      'target_changed',
      `Error: MCP tool execution was cancelled because ${reason}. Refresh tools and retry.`,
      throwError
    )
  }

  private createPreDispatchErrorResponse(
    toolCallId: string,
    code: McpPreDispatchErrorCode,
    content: string,
    throwError = false
  ): MCPToolResponse {
    if (throwError) throw new McpPreDispatchError(content, code)
    return {
      toolCallId,
      content,
      isError: true
    }
  }

  async callTool(
    toolCall: MCPToolCall,
    access?: Pick<McpToolAccessContext, 'agentId' | 'enabledServerIds'> & {
      signal?: AbortSignal
      runId?: string
      expectedTarget?: McpExpectedToolTarget
      assertCurrentToolDefinition?: (definition: MCPToolDefinition) => void
      throwPreDispatchErrors?: boolean
      commitDispatch?: ToolDispatchCommit
      registerOutcomeProjection?: ToolOutcomeProjectionRegistrar
    }
  ): Promise<MCPToolResponse> {
    let previewCall: ComputerUsePreviewCall | null = null
    let previewStarted = false
    let previewTerminalNotified = false
    let dispatchBoundaryFailed = false
    let dispatchCommitted = false
    let activeCallServerName: string | null = null
    try {
      access?.signal?.throwIfAborted()
      const finalName = toolCall.function.name
      const argsString = toolCall.function.arguments

      logger.info(`[ToolManager] Calling tool:`, {
        requestedName: finalName,
        originalName: finalName,
        serverName: toolCall.server?.name || 'unknown'
      })

      await awaitWithAbort(
        this.getAllToolDefinitions(undefined, { signal: access?.signal }),
        access?.signal
      )
      access?.signal?.throwIfAborted()

      if (!this.toolNameToTargetMap) {
        console.error('Tool target map is not available.')
        return this.createPreDispatchErrorResponse(
          toolCall.id,
          'runtime_unavailable',
          'Error: Internal error - tool information not available.',
          access?.throwPreDispatchErrors
        )
      }

      const targetInfo = this.toolNameToTargetMap.get(finalName)

      if (!targetInfo) {
        console.error(`Tool '${finalName}' not found in the target map.`)
        return this.createPreDispatchErrorResponse(
          toolCall.id,
          'target_unavailable',
          `Error: Tool '${finalName}' not found or server not running.`,
          access?.throwPreDispatchErrors
        )
      }

      const { originalName, serverName: toolServerName } = targetInfo
      const targetMismatch = this.describeExpectedTargetMismatch(
        finalName,
        targetInfo,
        access?.expectedTarget
      )
      if (targetMismatch) {
        return this.createTargetChangedResponse(
          toolCall.id,
          targetMismatch,
          access?.throwPreDispatchErrors
        )
      }
      const accessContext = normalizeToolAccessContext({
        agentId: access?.agentId,
        enabledServerIds: access?.enabledServerIds,
        conversationId: toolCall.conversationId
      })
      const hintedProviderId = toolCall.providerId?.trim()
      const shouldCheckAcpAccess = Boolean(toolCall.conversationId) && hintedProviderId === 'acp'

      if (shouldCheckAcpAccess) {
        const agentId = accessContext.agentId
        if (!agentId) {
          return this.createPreDispatchErrorResponse(
            toolCall.id,
            'tool_not_allowed',
            'ACP agent context is required for MCP access control.',
            access?.throwPreDispatchErrors
          )
        }

        try {
          const acpAgents = await awaitWithAbort(this.agentSettings.getAcpAgents(), access?.signal)
          if (acpAgents.some((item) => item.id === agentId)) {
            const selections = await awaitWithAbort(
              this.agentSettings.getAgentMcpSelections(agentId),
              access?.signal
            )
            if (!selections?.length || !selections.includes(toolServerName)) {
              return this.createPreDispatchErrorResponse(
                toolCall.id,
                'tool_not_allowed',
                `MCP server '${toolServerName}' is not allowed for ACP agent '${agentId}'. Configure MCP access in ACP settings.`,
                access?.throwPreDispatchErrors
              )
            }
          }
        } catch (error) {
          if (access?.signal?.aborted || isAbortError(error)) throw error
          console.warn('[ToolManager] Failed to check ACP agent MCP access control:', error)
        }
      }
      access?.signal?.throwIfAborted()

      console.info('[MCP] ToolManager calling tool', {
        requestedName: finalName,
        originalName: originalName,
        serverName: toolServerName
      })

      let args: Record<string, unknown> = {}
      if (argsString.trim()) {
        try {
          const parsed = JSON.parse(argsString)
          if (!isRecord(parsed)) {
            throw new Error('MCP tool arguments must be a JSON object')
          }
          args = parsed
        } catch (error: unknown) {
          console.warn(
            'Error parsing tool call arguments with JSON.parse, trying jsonrepair:',
            error instanceof Error ? error.message : String(error)
          )
          try {
            const repaired = JSON.parse(jsonrepair(argsString))
            if (!isRecord(repaired)) {
              throw new Error('MCP tool arguments must be a JSON object')
            }
            args = repaired
          } catch (repairError: unknown) {
            console.error('Error parsing MCP tool arguments even after jsonrepair:', repairError)
            return this.createPreDispatchErrorResponse(
              toolCall.id,
              'invalid_request',
              'Error: MCP tool arguments must be a valid JSON object.',
              access?.throwPreDispatchErrors
            )
          }
        }
      }

      const servers = await awaitWithAbort(this.mcpSettings.getMcpServers(), access?.signal)
      access?.signal?.throwIfAborted()
      const serverConfig = servers[toolServerName]
      if (!serverConfig) {
        console.error(`Configuration for server '${toolServerName}' not found.`)
        return this.createPreDispatchErrorResponse(
          toolCall.id,
          'target_unavailable',
          `Error: Configuration missing for server '${toolServerName}'.`,
          access?.throwPreDispatchErrors
        )
      }
      const bindingMismatch = this.describeExpectedTargetMismatch(
        finalName,
        targetInfo,
        access?.expectedTarget,
        serverConfig
      )
      if (bindingMismatch) {
        return this.createTargetChangedResponse(
          toolCall.id,
          bindingMismatch,
          access?.throwPreDispatchErrors
        )
      }
      if (!this.isServerAllowedByContext(toolServerName, accessContext)) {
        return this.createPreDispatchErrorResponse(
          toolCall.id,
          'tool_not_allowed',
          `MCP server '${toolServerName}' is not allowed for DeepChat agent '${accessContext.agentId ?? 'unknown'}'. Configure MCP access in DeepChat agent settings.`,
          access?.throwPreDispatchErrors
        )
      }
      const pluginPolicy = resolvePluginToolPolicy(toolServerName, originalName)
      if (
        pluginPolicy.managed &&
        pluginPolicy.decision !== 'allow' &&
        pluginPolicy.decision !== 'ask'
      ) {
        return this.createPreDispatchErrorResponse(
          toolCall.id,
          'tool_not_allowed',
          pluginPolicy.decision === 'deny'
            ? `Tool '${originalName}' on server '${toolServerName}' is blocked by plugin policy.`
            : `Tool '${originalName}' on server '${toolServerName}' is not declared by its closed plugin policy.`,
          access?.throwPreDispatchErrors
        )
      }
      this.beginServerCall(toolServerName)
      activeCallServerName = toolServerName
      const targetClient = await this.resolveToolClient(targetInfo, access?.signal)
      access?.signal?.throwIfAborted()
      // Starting an on-demand server invalidates the registry before the first call.
      // Rebuild the targets before dispatch, without replaying any tool invocation.
      if (targetInfo.catalogBacked && !this.toolNameToTargetMap) {
        await this.getAllToolDefinitions(undefined, { signal: access?.signal })
        access?.signal?.throwIfAborted()
      }
      const preparedArgs = await this.prepareToolArguments(
        targetClient,
        originalName,
        args,
        access?.signal
      )
      access?.signal?.throwIfAborted()
      if (!preparedArgs.ok) {
        return this.createPreDispatchErrorResponse(
          toolCall.id,
          'invalid_request',
          `Error: ${preparedArgs.error}`,
          access?.throwPreDispatchErrors
        )
      }

      const currentServers = await awaitWithAbort(this.mcpSettings.getMcpServers(), access?.signal)
      access?.signal?.throwIfAborted()
      const currentTarget = this.toolNameToTargetMap?.get(finalName)
      const currentConfig = currentServers[toolServerName]
      const finalMismatch = this.describeExpectedTargetMismatch(
        finalName,
        currentTarget,
        access?.expectedTarget,
        currentConfig ?? null
      )
      if (
        finalMismatch ||
        !currentTarget ||
        !currentConfig ||
        (targetInfo.catalogBacked &&
          (!currentTarget.catalogBacked ||
            currentTarget.serverName !== toolServerName ||
            currentTarget.catalogTool !== targetInfo.catalogTool ||
            !this.pluginOwnership.isServerAvailable(toolServerName))) ||
        ((access?.expectedTarget || targetInfo.catalogBacked) &&
          this.serverManager.getClient(toolServerName) !== targetClient)
      ) {
        return this.createTargetChangedResponse(
          toolCall.id,
          finalMismatch || 'the active MCP client changed before dispatch',
          access?.throwPreDispatchErrors
        )
      }

      previewCall =
        originalName === 'get_window_state' || originalName === 'click'
          ? this.createComputerUsePreviewCall({
              client: targetClient,
              toolCall,
              toolName: originalName,
              args: preparedArgs.args,
              runId: access?.runId
            })
          : null
      const ownerPluginId = this.pluginOwnership.ownsServer(toolServerName)
        ? this.pluginOwnership.getOwnerPluginId(toolServerName)
        : undefined
      access?.signal?.throwIfAborted()
      try {
        access?.assertCurrentToolDefinition?.(currentTarget.definition)
        access?.commitDispatch?.({
          toolName: finalName,
          toolSource: 'mcp',
          normalizedArguments: preparedArgs.args,
          target: {
            serverName: toolServerName,
            originalName,
            ...(ownerPluginId ? { ownerPluginId } : {})
          }
        })
        dispatchCommitted = access?.commitDispatch !== undefined
      } catch (error) {
        dispatchBoundaryFailed = true
        throw error
      }
      if (previewCall?.toolName === 'get_window_state') {
        this.notifyComputerUsePreview('started', previewCall)
        previewStarted = true
      }

      // Bind a macOS observation to its originating turn outside model-controlled arguments.
      const computerUseScope =
        process.platform === 'darwin' &&
        ownerPluginId === FREEFALL_PLUGIN_ID &&
        toolCall.conversationId &&
        access?.runId
          ? createHash('sha256')
              .update(JSON.stringify([toolCall.conversationId, access.runId]))
              .digest('hex')
          : undefined
      const result = await targetClient.callTool(originalName, preparedArgs.args, {
        ...(access?.signal ? { signal: access.signal } : {}),
        ...(computerUseScope ? { computerUseScope } : {}),
        toolDefinition: currentTarget.catalogTool
      })
      if (ownerPluginId === FREEFALL_PLUGIN_ID && result.isError !== true) {
        this.recordLiveSnapshot(toolServerName, result.structuredContent)
      }
      const formattedResponse = this.formatToolResponse(toolCall.id, result)
      const mcpResult = currentTarget.catalogTool
        ? createPersistedMcpToolResult({
            tool: currentTarget.catalogTool,
            config: currentConfig,
            serverName: toolServerName,
            result
          })
        : undefined
      const response: MCPToolResponse = {
        ...formattedResponse,
        content:
          ownerPluginId === CUA_PLUGIN_ID
            ? appendCuaResultProjections(
                formattedResponse.content,
                originalName,
                result.structuredContent,
                result.isError === true
              )
            : formattedResponse.content,
        ...(ownerPluginId ? { ownerPluginId } : {}),
        ...(mcpResult ? { mcpResult } : {})
      }

      const projectOutcome = () => {
        if (previewCall && previewStarted) {
          this.notifyComputerUsePreview('completed', previewCall, response)
          previewTerminalNotified = true
        }

        this.publishEvent('mcp.toolCall.result', {
          functionName: toolCall.function.name,
          content: response.content,
          version: Date.now()
        })

        if (previewCall?.toolName === 'click') {
          this.scheduleComputerUsePreviewAfterClick({
            client: targetClient,
            computerUseScope,
            clickCall: previewCall,
            response,
            signal: access?.signal
          })
        }
      }
      if (dispatchCommitted && access?.registerOutcomeProjection) {
        access.registerOutcomeProjection(projectOutcome)
      } else {
        projectOutcome()
      }

      return response
    } catch (error: unknown) {
      if (previewCall && previewStarted && !previewTerminalNotified) {
        const projectFailure = () => {
          this.notifyComputerUsePreview('failed', previewCall!, error)
          previewTerminalNotified = true
        }
        if (dispatchCommitted && access?.registerOutcomeProjection) {
          access.registerOutcomeProjection(projectFailure)
        } else {
          projectFailure()
        }
      }
      if (isAbortError(error) || (access?.signal?.aborted && !dispatchCommitted)) {
        throw error
      }
      if (dispatchBoundaryFailed) {
        throw error
      }
      if (error instanceof McpPreDispatchError) {
        if (access?.throwPreDispatchErrors) throw error
      } else if (access?.throwPreDispatchErrors && !dispatchCommitted) {
        throw new McpPreDispatchError(
          'MCP runtime became unavailable before target dispatch.',
          'runtime_unavailable'
        )
      }

      const errorMessage = error instanceof Error ? error.message : String(error)
      console.error('Unhandled error during tool call:', error)
      return {
        toolCallId: toolCall.id,
        content: `Error: Failed to execute tool '${toolCall.function.name}': ${errorMessage}`,
        isError: true
      }
    } finally {
      if (activeCallServerName) {
        this.endServerCall(activeCallServerName)
      }
    }
  }

  private async resolveToolClient(target: ToolTarget, signal?: AbortSignal): Promise<McpClient> {
    let client = target.client
    if (this.pluginOwnership.ownsServer(target.serverName)) {
      await awaitWithAbort(this.pluginOwnership.ensureRunning(target.serverName, 'tool'), signal)
      signal?.throwIfAborted()
      if (!this.pluginOwnership.isServerAvailable(target.serverName)) {
        throw new Error(`Plugin runtime server "${target.serverName}" is no longer available`)
      }
      client = this.serverManager.getClient(target.serverName)
    }
    if (!client) {
      throw new Error(`MCP server "${target.serverName}" has no running client`)
    }

    if (target.catalogBacked) {
      if (!target.catalogTool) {
        throw new Error(
          `Catalog-backed MCP tool "${target.originalName}" has no packaged definition`
        )
      }
      await this.verifyCatalogTool(client, target.catalogTool, signal)
    }
    return client
  }

  private async verifyCatalogTool(
    client: McpClient,
    catalogTool: Tool,
    signal?: AbortSignal
  ): Promise<void> {
    let validationPromise = this.catalogValidationPromises.get(client)
    if (!validationPromise) {
      const validationSignal = AbortSignal.timeout(TOOL_CATALOG_VALIDATION_TIMEOUT_MS)
      validationPromise = client
        .listTools({ signal: validationSignal })
        .then((liveTools) => {
          this.serverManager.clearServerLastError(client.serverName)
          const tools = new Map<string, Tool>()
          for (const liveTool of liveTools ?? []) {
            if (tools.has(liveTool.name)) {
              throw new Error(
                `Live MCP server "${client.serverName}" returned duplicate tool "${liveTool.name}"`
              )
            }
            tools.set(liveTool.name, liveTool)
          }
          return {
            liveTools: tools,
            verifiedToolNames: new Set<string>()
          }
        })
        .catch((error) => {
          this.serverManager.setServerLastError(client.serverName, error)
          throw error
        })
      this.catalogValidationPromises.set(client, validationPromise)
      void validationPromise.catch(() => {
        if (this.catalogValidationPromises.get(client) === validationPromise) {
          this.catalogValidationPromises.delete(client)
        }
      })
    }

    const validation = await awaitWithAbort(validationPromise, signal)
    signal?.throwIfAborted()
    if (validation.verifiedToolNames.has(catalogTool.name)) {
      return
    }

    const liveTool = validation.liveTools.get(catalogTool.name)
    if (!liveTool) {
      const errorMessage = `Live MCP tool "${catalogTool.name}" is missing from catalog-backed server "${client.serverName}"`
      this.serverManager.setServerLastError(client.serverName, errorMessage)
      throw new McpPreDispatchError(errorMessage, 'definition_changed')
    }
    const difference = findJsonValueDifference(catalogTool.inputSchema, liveTool.inputSchema)
    if (difference) {
      const errorMessage = `Live MCP tool "${catalogTool.name}" schema differs from the packaged catalog for server "${client.serverName}" at ${formatSchemaDifference(difference)}`
      this.serverManager.setServerLastError(client.serverName, errorMessage)
      throw new McpPreDispatchError(errorMessage, 'definition_changed')
    }
    validation.verifiedToolNames.add(catalogTool.name)
  }

  private getCatalogTool(serverName: string, toolName: string): Tool {
    const tool = this.pluginOwnership
      .getAvailableToolCatalogs()
      .find((registration) => registration.serverName === serverName)
      ?.toolCatalog.tools.find((candidate) => candidate.name === toolName)
    if (!tool) {
      throw new Error(
        `Plugin runtime server "${serverName}" has no packaged catalog entry for "${toolName}"`
      )
    }
    return tool
  }

  private createComputerUsePreviewCall(input: {
    client: McpClient
    toolCall: MCPToolCall
    toolName: string
    args: Record<string, unknown>
    runId?: string
  }): ComputerUsePreviewCall | null {
    const conversationId = input.toolCall.conversationId?.trim()
    const runId = input.runId?.trim()
    const ownerPluginId = this.pluginOwnership.getOwnerPluginId(input.client.serverName)
    if (
      !conversationId ||
      !runId ||
      !this.pluginOwnership.isServerAvailable(input.client.serverName) ||
      !isComputerUsePluginId(ownerPluginId)
    ) {
      return null
    }

    return {
      conversationId,
      runId,
      toolCallId: input.toolCall.id,
      dispatchSequence: ++this.nextPreviewDispatchSequence,
      toolName: input.toolName,
      args: { ...input.args },
      source: {
        serverName: input.client.serverName,
        ...(ownerPluginId ? { ownerPluginId } : {})
      }
    }
  }

  private scheduleComputerUsePreviewAfterClick(input: {
    client: McpClient
    computerUseScope?: string
    clickCall: ComputerUsePreviewCall
    response: MCPToolResponse
    signal?: AbortSignal
  }): void {
    const { clickCall } = input
    if (
      input.response.isError === true ||
      !this.pluginOwnership.isServerAvailable(input.client.serverName) ||
      this.pluginOwnership.getOwnerPluginId(input.client.serverName) !==
        clickCall.source.ownerPluginId ||
      !this.computerUsePreviewObserver?.shouldCaptureAfterClick
    ) {
      return
    }

    const pid = this.readPositiveIntegerArg(clickCall.args.pid)
    const windowId = this.readPositiveIntegerArg(clickCall.args.window_id)
    if (pid == null || windowId == null) {
      return
    }
    // Private preview snapshots require get_window_state to be allowed, unless reusing an image
    // already returned by an approved click with include_screenshot: true.
    const policy = resolvePluginToolPolicy(input.client.serverName, 'get_window_state')
    const scope = input.computerUseScope
    const reuseApprovedImage =
      Boolean(scope) &&
      clickCall.args.include_screenshot === true &&
      this.hasInlineImageContent(input.response)
    if (policy.decision !== 'allow' && !(reuseApprovedImage && policy.decision !== 'deny')) {
      return
    }

    let shouldCapture = false
    try {
      shouldCapture = this.computerUsePreviewObserver.shouldCaptureAfterClick(clickCall)
    } catch (error) {
      logger.warn('[ToolManager] Computer Use preview eligibility check failed', {
        toolCallId: clickCall.toolCallId,
        error: error instanceof Error ? error.message : String(error)
      })
    }
    if (!shouldCapture) {
      return
    }

    const { x, y, snapshot_id: snapshotId } = clickCall.args
    const fields = input.response.structuredContent
    const postedClick =
      scope &&
      clickCall.source.ownerPluginId === FREEFALL_PLUGIN_ID &&
      isRecord(fields) &&
      isRecord(fields.delivery) &&
      fields.delivery.status === 'posted' &&
      typeof snapshotId === 'string' &&
      typeof x === 'number' &&
      Number.isSafeInteger(x) &&
      x >= 0 &&
      typeof y === 'number' &&
      Number.isSafeInteger(y) &&
      y >= 0
        ? { x, y, snapshotId }
        : undefined
    const snapshotCall: ComputerUsePreviewCall = {
      ...clickCall,
      postedClick,
      toolCallId: `${clickCall.toolCallId}:pip-snapshot`,
      toolName: 'get_window_state',
      args: {
        pid,
        window_id: windowId,
        ...(scope ? { include_screenshot: true } : {})
      }
    }
    if (reuseApprovedImage) {
      if (!input.signal?.aborted) {
        this.notifyComputerUsePreview('started', snapshotCall)
        this.notifyComputerUsePreview('completed', snapshotCall, input.response)
      }
      return
    }
    // Hold an activity slot before the parent click releases its own so a fresh permission probe cannot stop the helper mid-preview.
    this.beginServerCall(input.client.serverName)
    void this.captureComputerUsePreviewSnapshot(input.client, snapshotCall, input.signal, scope)
  }

  private hasInlineImageContent(response: MCPToolResponse): boolean {
    return (
      Array.isArray(response.content) &&
      response.content.some(
        (item) =>
          item.type === 'image' &&
          typeof item.data === 'string' &&
          item.data.length > 0 &&
          typeof item.mimeType === 'string' &&
          item.mimeType.startsWith('image/')
      )
    )
  }

  private async captureComputerUsePreviewSnapshot(
    client: McpClient,
    call: ComputerUsePreviewCall,
    signal?: AbortSignal,
    computerUseScope?: string
  ): Promise<void> {
    let started = false
    try {
      signal?.throwIfAborted()
      this.notifyComputerUsePreview('started', call)
      started = true
      if (!this.pluginOwnership.isServerAvailable(client.serverName)) {
        throw new Error(`Plugin runtime server "${client.serverName}" is no longer available`)
      }
      await this.verifyCatalogTool(
        client,
        this.getCatalogTool(client.serverName, 'get_window_state'),
        signal
      )
      const result =
        signal || computerUseScope
          ? await client.callTool('get_window_state', call.args, {
              ...(signal ? { signal } : {}),
              ...(computerUseScope ? { computerUseScope, computerUsePreview: true } : {})
            })
          : await client.callTool('get_window_state', call.args)
      signal?.throwIfAborted()
      this.notifyComputerUsePreview(
        'completed',
        call,
        this.formatToolResponse(call.toolCallId, result)
      )
    } catch (error) {
      if (started) {
        this.notifyComputerUsePreview('failed', call, error)
      }
    } finally {
      this.endServerCall(client.serverName)
    }
  }

  private formatToolResponse(toolCallId: string, result: ToolCallResult): MCPToolResponse {
    let formattedContent: string | MCPContentItem[] = ''
    if (typeof result.content === 'string') {
      formattedContent = result.content
    } else if (Array.isArray(result.content)) {
      formattedContent = result.content.map((item): MCPContentItem => {
        if (typeof item === 'string') {
          return { type: 'text', text: item } as MCPTextContent
        }
        if (item && typeof item === 'object' && ('type' in item || 'text' in item)) {
          const contentItem = item as { type?: unknown; text?: unknown }
          if (
            contentItem.type === 'text' ||
            contentItem.type === 'image' ||
            contentItem.type === 'resource' ||
            contentItem.type === 'resource_link' ||
            contentItem.type === 'audio'
          ) {
            return item as MCPContentItem
          }
          if (contentItem.type && contentItem.text) {
            return { type: 'text', text: String(contentItem.text) } as MCPTextContent
          }
        }
        return { type: 'text', text: JSON.stringify(item) } as MCPTextContent
      })
    } else if (result.content) {
      formattedContent = JSON.stringify(result.content)
    }

    return {
      toolCallId,
      content: formattedContent,
      isError: result.isError,
      ...(result._meta ? { _meta: result._meta } : {}),
      ...(result.structuredContent !== undefined
        ? { structuredContent: result.structuredContent }
        : {})
    }
  }

  private readPositiveIntegerArg(value: unknown): number | null {
    return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 ? value : null
  }

  private notifyComputerUsePreview(
    phase: 'started' | 'completed' | 'failed',
    call: ComputerUsePreviewCall,
    value?: MCPToolResponse | unknown
  ): void {
    const observer = this.computerUsePreviewObserver
    if (!observer) {
      return
    }
    try {
      if (phase === 'started') {
        observer.started(call)
      } else if (phase === 'completed') {
        observer.completed(call, value as MCPToolResponse)
      } else {
        observer.failed(call, value)
      }
    } catch (error) {
      logger.warn('[ToolManager] Computer Use preview observer failed', {
        phase,
        toolCallId: call.toolCallId,
        error: error instanceof Error ? error.message : String(error)
      })
    }
  }

  private async prepareToolArguments(
    client: McpClient,
    toolName: string,
    args: Record<string, unknown>,
    signal?: AbortSignal
  ): Promise<{ ok: true; args: Record<string, unknown> } | { ok: false; error: string }> {
    let resolvedArgs: Record<string, unknown>
    try {
      const context: CachedImageResolutionContext = {
        dataUrls: new Map(),
        referenceCount: 0,
        expandedBytes: 0
      }
      resolvedArgs = (await this.resolveCachedImageArguments(args, signal, context)) as Record<
        string,
        unknown
      >
      if (Buffer.byteLength(JSON.stringify(resolvedArgs)) > MAX_MCP_EXECUTION_ARGUMENT_BYTES) {
        throw new Error('Expanded MCP tool arguments exceed the 32 MiB limit')
      }
    } catch (error) {
      if (signal?.aborted || isAbortError(error)) throw error
      return {
        ok: false,
        error: `Unable to resolve cached image reference: ${error instanceof Error ? error.message : String(error)}`
      }
    }

    if (
      !this.pluginOwnership.isServerAvailable(client.serverName) ||
      this.pluginOwnership.getOwnerPluginId(client.serverName) !== CUA_PLUGIN_ID
    ) {
      return { ok: true, args: resolvedArgs }
    }

    const normalizedArgs = normalizeCuaToolArguments(toolName, resolvedArgs)
    const validationError = validateCuaSnapshotTargetArguments(toolName, normalizedArgs)
    if (validationError) {
      return { ok: false, error: validationError }
    }
    if (toolName !== 'launch_app' || process.platform !== 'win32') {
      return { ok: true, args: normalizedArgs }
    }

    return await this.prepareCuaWindowsLaunchArgs(client, normalizedArgs, signal)
  }

  private async resolveCachedImageArguments(
    value: unknown,
    signal: AbortSignal | undefined,
    context: CachedImageResolutionContext
  ): Promise<unknown> {
    signal?.throwIfAborted()
    if (typeof value === 'string') {
      const reference = value.trim()
      if (!CACHED_IMAGE_REFERENCE_PATTERN.test(reference)) {
        return value
      }
      context.referenceCount += 1
      if (context.referenceCount > MAX_CACHED_IMAGE_ARGUMENT_REFERENCES) {
        throw new Error('MCP tool arguments contain more than 8 cached image references')
      }
      const normalizedReference =
        reference.slice(0, CACHED_IMAGE_PREFIX_LENGTH).toLowerCase() +
        reference.slice(CACHED_IMAGE_PREFIX_LENGTH)
      let dataUrl = context.dataUrls.get(normalizedReference)
      if (!dataUrl) {
        dataUrl = this.resolveCachedImageDataUrl(reference, signal)
        context.dataUrls.set(normalizedReference, dataUrl)
      }
      const resolved = await dataUrl
      context.expandedBytes += Buffer.byteLength(resolved)
      if (context.expandedBytes > MAX_MCP_EXECUTION_ARGUMENT_BYTES) {
        throw new Error('Expanded cached images exceed the 32 MiB limit')
      }
      return resolved
    }
    if (Array.isArray(value)) {
      const resolved: unknown[] = []
      for (const item of value) {
        resolved.push(await this.resolveCachedImageArguments(item, signal, context))
      }
      return resolved
    }
    if (isRecord(value)) {
      const resolved: Record<string, unknown> = {}
      for (const [key, item] of Object.entries(value)) {
        resolved[key] = await this.resolveCachedImageArguments(item, signal, context)
      }
      return resolved
    }
    return value
  }

  private async prepareCuaWindowsLaunchArgs(
    client: McpClient,
    args: Record<string, unknown>,
    signal?: AbortSignal
  ): Promise<{ ok: true; args: Record<string, unknown> } | { ok: false; error: string }> {
    const normalizedArgs = { ...args }
    const bundleId = this.readStringArg(normalizedArgs.bundle_id)
    const name = this.readStringArg(normalizedArgs.name)

    if (bundleId && !bundleId.includes('!') && this.isWindowsPathLike(bundleId)) {
      delete normalizedArgs.bundle_id
      if (
        !this.readStringArg(normalizedArgs.path) &&
        !this.readStringArg(normalizedArgs.launch_path)
      ) {
        normalizedArgs.path = bundleId
      }
      return { ok: true, args: normalizedArgs }
    }

    if (
      this.readStringArg(normalizedArgs.path) ||
      this.readStringArg(normalizedArgs.launch_path) ||
      this.readStringArg(normalizedArgs.aumid) ||
      (bundleId && bundleId.includes('!')) ||
      this.hasUrlLaunchTargets(normalizedArgs)
    ) {
      return { ok: true, args: normalizedArgs }
    }

    const target = bundleId || name
    if (!target) {
      return { ok: true, args: normalizedArgs }
    }

    const apps = await this.listCuaWindowsApps(client, signal)
    if (!apps) {
      return {
        ok: false,
        error:
          'Unable to validate the Windows app target before launching. Call list_apps first, then retry with a Windows name, path, launch_path, or aumid.'
      }
    }

    if (!this.matchesCuaWindowsApp(apps, target)) {
      return {
        ok: false,
        error: `Windows app target '${target}' was not found. Call list_apps first and use a Windows app name, path, launch_path, or aumid. Do not use macOS bundle ids on Windows.`
      }
    }

    return { ok: true, args: normalizedArgs }
  }

  private readStringArg(value: unknown): string | undefined {
    return typeof value === 'string' && value.trim() ? value.trim() : undefined
  }

  private isWindowsPathLike(value: string): boolean {
    return /^[a-zA-Z]:[\\/]/.test(value) || value.startsWith('\\\\') || /[\\/]/.test(value)
  }

  private hasUrlLaunchTargets(args: Record<string, unknown>): boolean {
    return Array.isArray(args.urls) && args.urls.some((item) => this.readStringArg(item))
  }

  private async listCuaWindowsApps(
    client: McpClient,
    signal?: AbortSignal
  ): Promise<Array<Record<string, unknown>> | null> {
    try {
      const result = (
        signal
          ? await client.callTool('list_apps', {}, { signal })
          : await client.callTool('list_apps', {})
      ) as {
        structuredContent?: unknown
        content?: unknown
      }
      signal?.throwIfAborted()
      const structured = result.structuredContent
      if (
        structured &&
        typeof structured === 'object' &&
        Array.isArray((structured as { apps?: unknown }).apps)
      ) {
        return (structured as { apps: Array<Record<string, unknown>> }).apps
      }

      const parsed = this.parseToolResultJsonObject(result.content)
      if (parsed && Array.isArray(parsed.apps)) {
        return parsed.apps as Array<Record<string, unknown>>
      }
    } catch (error) {
      if (signal?.aborted || isAbortError(error)) throw error
      console.warn('[MCP] Failed to preflight CUA Windows launch target:', error)
    }
    return null
  }

  private parseToolResultJsonObject(content: unknown): Record<string, unknown> | null {
    const text = Array.isArray(content)
      ? content
          .map((item) =>
            item && typeof item === 'object' && 'text' in item
              ? String((item as { text?: unknown }).text ?? '')
              : ''
          )
          .join('\n')
      : typeof content === 'string'
        ? content
        : ''
    if (!text.trim()) {
      return null
    }
    try {
      const parsed = JSON.parse(text)
      return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null
    } catch {
      return null
    }
  }

  private matchesCuaWindowsApp(apps: Array<Record<string, unknown>>, target: string): boolean {
    const normalizedTarget = this.normalizeWindowsAppIdentifier(target)
    return apps.some((app) => {
      const candidates = [app.name, app.bundle_id, app.launch_path, app.path, app.aumid].flatMap(
        (value) => this.windowsAppIdentifierCandidates(value)
      )
      return candidates.some(
        (candidate) =>
          candidate === normalizedTarget ||
          candidate.includes(normalizedTarget) ||
          normalizedTarget.includes(candidate)
      )
    })
  }

  private windowsAppIdentifierCandidates(value: unknown): string[] {
    const raw = this.readStringArg(value)
    if (!raw) {
      return []
    }
    const normalized = this.normalizeWindowsAppIdentifier(raw)
    const basename = raw.split(/[\\/]/).pop()
    return basename && basename !== raw
      ? [normalized, this.normalizeWindowsAppIdentifier(basename)]
      : [normalized]
  }

  private normalizeWindowsAppIdentifier(value: string): string {
    return value.trim().replace(/^"|"$/g, '').toLowerCase()
  }

  async getPromptByClient(
    clientName: string,
    promptName: string,
    params: Record<string, unknown> = {}
  ): Promise<unknown> {
    try {
      const clients = await this.getRunningClients()

      const client = clients.find((c) => c.serverName === clientName)
      if (!client) {
        throw new Error(`MCP client not found: ${clientName}`)
      }

      if (typeof client.getPrompt !== 'function') {
        throw new Error(`MCP client ${clientName} does not support getting prompt templates`)
      }

      return await client.getPrompt(promptName, params)
    } catch (error: unknown) {
      const errorMessage = error instanceof Error ? error.message : String(error)
      console.error('Failed to get prompt template:', errorMessage)
      throw new Error(`Failed to get prompt template: ${errorMessage}`)
    }
  }

  async readResourceByClient(clientName: string, resourceUri: string): Promise<Resource> {
    try {
      const clients = await this.getRunningClients()

      const client = clients.find((c) => c.serverName === clientName)
      if (!client) {
        throw new Error(`MCP client not found: ${clientName}`)
      }

      if (typeof client.readResource !== 'function') {
        throw new Error(`MCP client ${clientName} does not support reading resources`)
      }

      return await client.readResource(resourceUri)
    } catch (error: unknown) {
      const errorMessage = error instanceof Error ? error.message : String(error)
      console.error('Failed to read resource:', errorMessage)
      throw new Error(`Failed to read resource: ${errorMessage}`)
    }
  }
}
