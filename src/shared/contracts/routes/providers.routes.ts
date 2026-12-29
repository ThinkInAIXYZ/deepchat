import {
  type EntityId,
  type ProviderModelSummary,
  defineRouteContract,
  type,
  type RouteContractInput,
  type RouteContractOutput
} from '../common'
import { ModelType } from '../../model'
import type {
  AcpDebugAction,
  AcpDebugRunResult,
  AcpConfigState,
  EmbeddingDimensions,
  LlmProvider,
  LlmProviderSummary,
  ModelScopeMcpSyncResult,
  OllamaModel,
  ProviderCatalogRefreshResult,
  ProviderCatalogSnapshot,
  ProviderRateLimitStatus
} from '../domainSchemas'
import { PROVIDER_IMPORT_CUSTOM_API_TYPES, PROVIDER_IMPORT_SOURCE_IDS } from '../../providerImport'

export const PROVIDER_CREDENTIAL_MAX_BYTES = 64 * 1024

type PublicProviderApiType = (typeof PROVIDER_IMPORT_CUSTOM_API_TYPES)[number]

export type PublicProviderModel = {
  id: string
  name: string
  group: string
  enabled: boolean
  custom: boolean
  vision: boolean
  functionCall: boolean
  reasoning: boolean
  enableSearch: boolean
  type?: ModelType
  contextLength?: number
  maxTokens?: number
}

export type PublicProvider = {
  id: EntityId
  name: string
  apiType: string
  enabled: boolean
  custom: boolean
  storedCredentialConfigured: boolean
  models: PublicProviderModel[]
}

export const providersListPublicRoute = defineRouteContract({
  name: 'providers.listPublic',
  acceptsEmptyInput: true,
  input: type<{ enabledOnly?: boolean }>(),
  output: type<{ providers: PublicProvider[] }>()
})

export type PublicProviderSummary = Omit<PublicProvider, 'models'>

export const providersAddPublicRoute = defineRouteContract({
  name: 'providers.addPublic',
  input: type<{
    name: string
    apiType: PublicProviderApiType
    baseUrl: string
    enabled?: boolean
  }>(),
  output: type<{ provider: PublicProviderSummary }>()
})

export const providersUpdatePublicRoute = defineRouteContract({
  name: 'providers.updatePublic',
  input: type<{
    providerId: EntityId
    updates: {
      name?: string
      apiType?: PublicProviderApiType
      baseUrl?: string
      enabled?: boolean
    }
  }>(),
  output: type<{ provider: PublicProviderSummary; requiresRebuild: boolean }>()
})

export const providersSetCredentialRoute = defineRouteContract({
  name: 'providers.setCredential',
  input: type<
    | {
        providerId: EntityId
        action: 'set'
        kind: 'api-key'
        value: string
      }
    | {
        providerId: EntityId
        action: 'clear'
        kind: 'api-key'
      }
  >(),
  output: type<{
    providerId: EntityId
    action: 'set' | 'clear'
    kind: 'api-key'
    storedApiKeyConfigured: boolean
  }>()
})

type ProviderImportSourceId = (typeof PROVIDER_IMPORT_SOURCE_IDS)[number]

type ProviderImportCustomApiType = (typeof PROVIDER_IMPORT_CUSTOM_API_TYPES)[number]

type ProviderImportTargetKind = 'builtin' | 'custom' | 'unsupported'

type ProviderImportWarning =
  | 'already_configured'
  | 'missing_api_key'
  | 'unsupported_provider'
  | 'overwrites_previous_selection'
  | 'credential_only_import'

type ProviderImportApplyStatus = 'created' | 'updated' | 'skipped' | 'overwritten'

type ProviderIdPayload = { providerId: EntityId }

export const providersListModelsRoute = defineRouteContract({
  name: 'providers.listModels',
  input: type<ProviderIdPayload>(),
  output: type<{ providerModels: ProviderModelSummary[]; customModels: ProviderModelSummary[] }>()
})

export const providersTestConnectionRoute = defineRouteContract({
  name: 'providers.testConnection',
  input: type<{ providerId: EntityId; modelId?: string }>(),
  output: type<{ isOk: boolean; errorMsg: string | null }>()
})

export const providersTestPublicConnectionRoute = defineRouteContract({
  name: 'providers.testPublicConnection',
  input: type<RouteContractInput<typeof providersTestConnectionRoute>>(),
  output: type<RouteContractOutput<typeof providersTestConnectionRoute>>()
})

export const providersListRoute = defineRouteContract({
  name: 'providers.list',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ providers: LlmProvider[] }>()
})

export const providersListSummariesRoute = defineRouteContract({
  name: 'providers.listSummaries',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ providers: LlmProviderSummary[] }>()
})

export const providersListDefaultsRoute = defineRouteContract({
  name: 'providers.listDefaults',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    providers: Array<LlmProvider & { usesProviderDb: boolean }>
  }>()
})

export const providersSetByIdRoute = defineRouteContract({
  name: 'providers.setById',
  input: type<{ providerId: EntityId; provider: LlmProvider }>(),
  output: type<{ provider: LlmProvider }>()
})

export const providersUpdateRoute = defineRouteContract({
  name: 'providers.update',
  input: type<{ providerId: EntityId; updates: Partial<LlmProvider> }>(),
  output: type<{ provider: LlmProvider; requiresRebuild: boolean }>()
})

export const providersAddRoute = defineRouteContract({
  name: 'providers.add',
  input: type<{ provider: LlmProvider }>(),
  output: type<{ provider: LlmProvider }>()
})

export const providersValidateDraftRoute = defineRouteContract({
  name: 'providers.validateDraft',
  input: type<{ provider: LlmProvider; loadModels?: boolean }>(),
  output: type<{
    isOk: boolean
    errorMsg: string | null
    models: Array<{
      id: string
      name: string
      type?: string
    }>
  }>()
})

export const providersRemoveRoute = defineRouteContract({
  name: 'providers.remove',
  input: type<ProviderIdPayload>(),
  output: type<{ removed: boolean }>()
})

export const providersReorderRoute = defineRouteContract({
  name: 'providers.reorder',
  input: type<{ providers: LlmProvider[] }>(),
  output: type<{ providers: LlmProvider[] }>()
})

export const providersGetRateLimitStatusRoute = defineRouteContract({
  name: 'providers.getRateLimitStatus',
  input: type<ProviderIdPayload>(),
  output: type<{ status: ProviderRateLimitStatus }>()
})

type ProviderKeyStatus = {
  remainNum?: number
  limit_remaining?: string
  usage?: string
}

export const providersGetKeyStatusRoute = defineRouteContract({
  name: 'providers.getKeyStatus',
  input: type<ProviderIdPayload>(),
  output: type<{ status: ProviderKeyStatus | null }>()
})

export const providersUpdateRateLimitRoute = defineRouteContract({
  name: 'providers.updateRateLimit',
  input: type<{
    providerId: EntityId
    enabled: boolean
    qpsLimit: number
  }>(),
  output: type<{ config: { enabled: boolean; qpsLimit: number } }>()
})

export const providersGetEmbeddingDimensionsRoute = defineRouteContract({
  name: 'providers.getEmbeddingDimensions',
  input: type<{ providerId: EntityId; modelId: string }>(),
  output: type<{ result: { data: EmbeddingDimensions; errorMsg?: string } }>()
})

export const providersSyncModelScopeMcpServersRoute = defineRouteContract({
  name: 'providers.syncModelScopeMcpServers',
  input: type<{
    providerId: EntityId
    syncOptions?: {
      page_number?: number
      page_size?: number
      timeout?: number
      retryCount?: number
    }
  }>(),
  output: type<{ result: ModelScopeMcpSyncResult }>()
})

export const providersRunAcpDebugActionRoute = defineRouteContract({
  name: 'providers.runAcpDebugAction',
  input: type<{
    requestId: string
    agentId: string
    action: AcpDebugAction
    payload?: Record<string, unknown>
    sessionId?: string
    workdir?: string
    methodName?: string
  }>(),
  output: type<{ result: AcpDebugRunResult }>()
})

export const providersRefreshModelsRoute = defineRouteContract({
  name: 'providers.refreshModels',
  input: type<ProviderIdPayload>(),
  output: type<{ refreshed: boolean }>()
})

export const providersCatalogGetRoute = defineRouteContract({
  name: 'providers.catalog.get',
  input: type<ProviderIdPayload>(),
  output: type<{ catalog: ProviderCatalogSnapshot }>()
})

export const providersCatalogListRoute = defineRouteContract({
  name: 'providers.catalog.list',
  acceptsEmptyInput: true,
  input: type<{ providerIds?: EntityId[] }>(),
  output: type<{ catalogs: ProviderCatalogSnapshot[] }>()
})

export const providersCatalogRefreshRoute = defineRouteContract({
  name: 'providers.catalog.refresh',
  input: type<{ providerId: EntityId; reason?: 'user' | 'config' }>(),
  output: type<{ result: ProviderCatalogRefreshResult; catalog: ProviderCatalogSnapshot }>()
})

export const providersCatalogEnsureFreshRoute = defineRouteContract({
  name: 'providers.catalog.ensureFresh',
  input: type<ProviderIdPayload>(),
  output: type<{ scheduled: boolean }>()
})

export const providersListOllamaModelsRoute = defineRouteContract({
  name: 'providers.listOllamaModels',
  input: type<ProviderIdPayload>(),
  output: type<{ models: OllamaModel[] }>()
})

export const providersListOllamaRunningModelsRoute = defineRouteContract({
  name: 'providers.listOllamaRunningModels',
  input: type<ProviderIdPayload>(),
  output: type<{ models: OllamaModel[] }>()
})

export const providersPullOllamaModelRoute = defineRouteContract({
  name: 'providers.pullOllamaModel',
  input: type<{ providerId: EntityId; modelName: string }>(),
  output: type<{ success: boolean }>()
})

export const providersWarmupAcpProcessRoute = defineRouteContract({
  name: 'providers.warmupAcpProcess',
  input: type<{ agentId: string; workdir?: string }>(),
  output: type<{ warmedUp: boolean }>()
})

export const providersGetAcpProcessConfigOptionsRoute = defineRouteContract({
  name: 'providers.getAcpProcessConfigOptions',
  input: type<{ agentId: string; workdir?: string }>(),
  output: type<{ state: AcpConfigState | null }>()
})

export const providersImportScanRoute = defineRouteContract({
  name: 'providers.import.scan',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{
    sessionId: string
    sourceOrder: ProviderImportSourceId[]
    sources: Array<{
      id: ProviderImportSourceId
      name: string
      status: 'found' | 'not_found' | 'error' | 'unsupported_platform'
      configPath: string
      providerCount: number
      selectable: boolean
      defaultSelected: boolean
      message?: string
    }>
    providers: Array<{
      id: string
      sourceId: ProviderImportSourceId
      sourceName: string
      sourceProviderId: string
      name: string
      sourceType: string
      targetKind: ProviderImportTargetKind
      targetProviderId: string
      targetProviderName: string
      targetApiType: string
      apiKeyMasked: string
      baseUrl: string
      modelCount: number
      modelPreview: string[]
      configured: boolean
      selectable: boolean
      defaultSelected: boolean
      warnings: ProviderImportWarning[]
    }>
  }>()
})

export const providersImportApplyRoute = defineRouteContract({
  name: 'providers.import.apply',
  input: type<{
    sessionId: string
    selections: Array<{
      sourceId: ProviderImportSourceId
      providerIds: string[]
      providerOptions?: Record<string, { targetApiType?: ProviderImportCustomApiType }>
    }>
  }>(),
  output: type<{
    summary: {
      imported: number
      created: number
      updated: number
      skipped: number
      overwritten: number
      models: number
    }
    results: Array<{
      id: string
      sourceId: ProviderImportSourceId
      sourceName: string
      sourceProviderId: string
      name: string
      targetKind: ProviderImportTargetKind
      targetProviderId: string
      targetProviderName: string
      status: ProviderImportApplyStatus
      modelCount: number
      message?: string
    }>
  }>()
})
