import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as providersEvents from '@shared/contracts/events/providers.events'
import * as miscEvents from '@shared/contracts/events/misc.providers.events'
import * as routes from '@shared/contracts/routes/providers.routes'

import type { ProviderImportSelection } from '@shared/providerImport'
import type {
  KeyStatus,
  LLM_PROVIDER,
  ModelScopeMcpSyncOptions,
  ModelScopeMcpSyncResult
} from '@shared/types/provider'
import type { AcpDebugEventEntry, AcpDebugRequest, AcpDebugRunResult } from '@shared/types/acp'
import { getDeepchatBridge } from './core'

type ProviderModelScopeMcpSyncOptions = ModelScopeMcpSyncOptions & {
  page_number?: number
  page_size?: number
}

export function createProviderClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getProviders() {
    const result = await bridge.invoke(routes.providersListRoute.name, {})
    return result.providers
  }

  async function getProviderSummaries() {
    const result = await bridge.invoke(routes.providersListSummariesRoute.name, {})
    return result.providers
  }

  async function getDefaultProviders() {
    const result = await bridge.invoke(routes.providersListDefaultsRoute.name, {})
    return result.providers
  }

  async function setProviderById(providerId: string, provider: LLM_PROVIDER) {
    const result = await bridge.invoke(routes.providersSetByIdRoute.name, {
      providerId,
      provider
    })
    return result.provider
  }

  async function updateProviderAtomic(providerId: string, updates: Partial<LLM_PROVIDER>) {
    const result = await bridge.invoke(routes.providersUpdateRoute.name, {
      providerId,
      updates
    })
    return result.requiresRebuild
  }

  async function addProviderAtomic(provider: LLM_PROVIDER) {
    const result = await bridge.invoke(routes.providersAddRoute.name, { provider })
    return result.provider
  }

  async function validateDraftProvider(provider: LLM_PROVIDER, options?: { loadModels?: boolean }) {
    return await bridge.invoke(routes.providersValidateDraftRoute.name, {
      provider,
      ...(options?.loadModels === undefined ? {} : { loadModels: options.loadModels })
    })
  }

  async function removeProviderAtomic(providerId: string) {
    const result = await bridge.invoke(routes.providersRemoveRoute.name, { providerId })
    return result.removed
  }

  async function reorderProvidersAtomic(providers: LLM_PROVIDER[]) {
    const result = await bridge.invoke(routes.providersReorderRoute.name, { providers })
    return result.providers
  }

  async function listModels(providerId: string) {
    return await bridge.invoke(routes.providersListModelsRoute.name, { providerId })
  }

  async function testConnection(input: { providerId: string; modelId?: string }) {
    return await bridge.invoke(routes.providersTestConnectionRoute.name, input)
  }

  async function getProviderRateLimitStatus(providerId: string) {
    const result = await bridge.invoke(routes.providersGetRateLimitStatusRoute.name, { providerId })
    return result.status
  }

  async function getKeyStatus(providerId: string): Promise<KeyStatus | null> {
    const result = await bridge.invoke(routes.providersGetKeyStatusRoute.name, { providerId })
    return result.status
  }

  async function updateProviderRateLimit(providerId: string, enabled: boolean, qpsLimit: number) {
    const result = await bridge.invoke(routes.providersUpdateRateLimitRoute.name, {
      providerId,
      enabled,
      qpsLimit
    })
    return result.config
  }

  async function getEmbeddingDimensions(providerId: string, modelId: string) {
    const result = await bridge.invoke(routes.providersGetEmbeddingDimensionsRoute.name, {
      providerId,
      modelId
    })
    return result.result
  }

  async function syncModelScopeMcpServers(
    providerId: string,
    syncOptions?: ProviderModelScopeMcpSyncOptions
  ): Promise<ModelScopeMcpSyncResult> {
    const result = await bridge.invoke(routes.providersSyncModelScopeMcpServersRoute.name, {
      providerId,
      syncOptions
    })
    return result.result as ModelScopeMcpSyncResult
  }

  async function runAcpDebugAction(request: AcpDebugRequest): Promise<AcpDebugRunResult> {
    const result = await bridge.invoke(routes.providersRunAcpDebugActionRoute.name, {
      requestId: request.requestId,
      agentId: request.agentId,
      action: request.action,
      payload: request.payload,
      sessionId: request.sessionId,
      workdir: request.workdir,
      methodName: request.methodName
    })
    return result.result as AcpDebugRunResult
  }

  async function refreshModels(providerId: string) {
    return await bridge.invoke(routes.providersRefreshModelsRoute.name, { providerId })
  }

  async function listOllamaModels(providerId: string) {
    const result = await bridge.invoke(routes.providersListOllamaModelsRoute.name, { providerId })
    return result.models
  }

  async function listOllamaRunningModels(providerId: string) {
    const result = await bridge.invoke(routes.providersListOllamaRunningModelsRoute.name, {
      providerId
    })
    return result.models
  }

  async function pullOllamaModels(providerId: string, modelName: string) {
    const result = await bridge.invoke(routes.providersPullOllamaModelRoute.name, {
      providerId,
      modelName
    })
    return result.success
  }

  async function warmupAcpProcess(agentId: string, workdir?: string) {
    return await bridge.invoke(routes.providersWarmupAcpProcessRoute.name, {
      agentId,
      workdir
    })
  }

  async function getAcpProcessConfigOptions(agentId: string, workdir?: string) {
    const result = await bridge.invoke(routes.providersGetAcpProcessConfigOptionsRoute.name, {
      agentId,
      workdir
    })
    return result.state
  }

  async function scanProviderImports() {
    return await bridge.invoke(routes.providersImportScanRoute.name, {})
  }

  async function applyProviderImports(sessionId: string, selections: ProviderImportSelection[]) {
    return await bridge.invoke(routes.providersImportApplyRoute.name, {
      sessionId,
      selections: selections.map((selection) => {
        const providerOptions = selection.providerOptions
          ? Object.fromEntries(
              Object.entries(selection.providerOptions).map(([providerId, options]) => [
                providerId,
                {
                  targetApiType: options.targetApiType
                }
              ])
            )
          : undefined

        return {
          sourceId: selection.sourceId,
          providerIds: [...selection.providerIds],
          ...(providerOptions ? { providerOptions } : {})
        }
      })
    })
  }

  function onProvidersChanged(
    listener: (payload: {
      reason:
        | 'providers'
        | 'provider-atomic-update'
        | 'provider-batch-update'
        | 'provider-db-loaded'
        | 'provider-db-updated'
      providerIds?: string[]
      version: number
    }) => void
  ) {
    return bridge.on(providersEvents.providersChangedEvent.name, listener)
  }

  function onOllamaPullProgress(
    listener: (payload: {
      eventId: string
      providerId: string
      modelName: string
      completed?: number
      total?: number
      status?: string
      version: number
    }) => void
  ) {
    return bridge.on(miscEvents.providersOllamaPullProgressEvent.name, listener)
  }

  function onRateLimitEvent(
    listener: (payload: {
      providerId: string
      config?: {
        enabled: boolean
        qpsLimit: number
      }
      queueLength?: number
      requestId?: string
      timestamp?: number
      currentQps?: number
      version: number
    }) => void
  ) {
    const offConfig = bridge.on(providersEvents.providersRateLimitConfigUpdatedEvent.name, listener)
    const offQueued = bridge.on(providersEvents.providersRateLimitRequestQueuedEvent.name, listener)
    const offExecuted = bridge.on(
      providersEvents.providersRateLimitRequestExecutedEvent.name,
      listener
    )

    return () => {
      offConfig()
      offQueued()
      offExecuted()
    }
  }

  function onAcpDebugEvent(
    listener: (payload: {
      webContentsId?: number
      agentId: string
      event: AcpDebugEventEntry
      version: number
    }) => void
  ) {
    return bridge.on(providersEvents.providersAcpDebugEvent.name, listener)
  }

  return {
    getProviders,
    getProviderSummaries,
    getDefaultProviders,
    setProviderById,
    updateProviderAtomic,
    addProviderAtomic,
    validateDraftProvider,
    removeProviderAtomic,
    reorderProvidersAtomic,
    listModels,
    testConnection,
    getProviderRateLimitStatus,
    getKeyStatus,
    updateProviderRateLimit,
    getEmbeddingDimensions,
    syncModelScopeMcpServers,
    runAcpDebugAction,
    refreshModels,
    listOllamaModels,
    listOllamaRunningModels,
    pullOllamaModels,
    warmupAcpProcess,
    getAcpProcessConfigOptions,
    scanProviderImports,
    applyProviderImports,
    onProvidersChanged,
    onOllamaPullProgress,
    onRateLimitEvent,
    onAcpDebugEvent
  }
}

export type ProviderClient = ReturnType<typeof createProviderClient>
