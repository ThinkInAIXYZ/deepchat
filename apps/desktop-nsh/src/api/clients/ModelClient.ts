import type { DeepchatBridge } from '@shared/contracts/bridge'
import type { ProviderModelSummary } from '@shared/contracts/common'
import type { ModelStatusMap, ProviderModelCatalog } from '@shared/contracts/domainSchemas'
import * as events from '@shared/contracts/events/models.events'
import * as routes from '@shared/contracts/routes/models.routes'

import type { IModelConfig, ModelConfig, RENDERER_MODEL_META } from '@shared/types/provider'
import type {
  CapabilityRouteOverride,
  CapabilitySnapshotQuery
} from '@shared/types/model-capabilities'
import { getDeepchatBridge } from './core'

function applyModelStatusMap(
  models: ProviderModelSummary[] | undefined,
  statusMap: ModelStatusMap | undefined
): ProviderModelSummary[] {
  const list = Array.isArray(models) ? models : []
  if (!statusMap) return list
  return list.map((model) =>
    Object.hasOwn(statusMap, model.id) ? { ...model, enabled: Boolean(statusMap[model.id]) } : model
  )
}

export function resolveCatalogModels(catalog: ProviderModelCatalog): ProviderModelSummary[] {
  const baseModels =
    catalog.providerModels.length > 0 ? catalog.providerModels : catalog.dbProviderModels
  if (catalog.customModels.length === 0) return baseModels
  const customIds = new Set(catalog.customModels.map((m) => m.id))
  return [
    ...baseModels.filter((m) => !customIds.has(m.id)),
    ...catalog.customModels.map((m) => (m.isCustom ? m : { ...m, isCustom: true }))
  ]
}

export function createModelClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function fetchCapabilities(query: CapabilitySnapshotQuery) {
    return await bridge.invoke(routes.modelsGetCapabilitiesRoute.name, query)
  }

  const capabilitiesCache = new Map<string, ReturnType<typeof fetchCapabilities>>()

  async function getProviderCatalog(providerId: string): Promise<ProviderModelCatalog> {
    const result = await bridge.invoke(routes.modelsGetProviderCatalogRoute.name, { providerId })
    const catalog = result?.catalog
    const modelStatusMap = catalog?.modelStatusMap ?? {}
    return {
      providerModels: applyModelStatusMap(catalog?.providerModels, modelStatusMap),
      customModels: applyModelStatusMap(catalog?.customModels, modelStatusMap),
      dbProviderModels: applyModelStatusMap(catalog?.dbProviderModels, modelStatusMap),
      modelStatusMap
    }
  }

  async function getDbProviderModels(providerId: string): Promise<ProviderModelSummary[]> {
    return (await getProviderCatalog(providerId)).dbProviderModels
  }

  async function updateModelStatus(providerId: string, modelId: string, enabled: boolean) {
    const result = await bridge.invoke(routes.modelsSetStatusRoute.name, {
      providerId,
      modelId,
      enabled
    })
    return result
  }

  async function setBatchModelStatus(
    providerId: string,
    updates: { modelId: string; enabled: boolean }[]
  ) {
    const result = await bridge.invoke(routes.modelsSetBatchStatusRoute.name, {
      providerId,
      updates
    })
    return result
  }

  async function addCustomModel(
    providerId: string,
    model: Omit<RENDERER_MODEL_META, 'providerId' | 'isCustom' | 'group'>
  ) {
    const result = await bridge.invoke(routes.modelsAddCustomRoute.name, { providerId, model })
    return result.model
  }

  async function saveCustomModel(
    providerId: string,
    originalModelId: string | undefined,
    model: Omit<RENDERER_MODEL_META, 'providerId' | 'isCustom' | 'group'>,
    config: ModelConfig
  ) {
    const result = await bridge.invoke(routes.modelsSaveCustomRoute.name, {
      providerId,
      originalModelId,
      model,
      config: config as any
    })
    return result.model
  }

  async function removeCustomModel(providerId: string, modelId: string) {
    const result = await bridge.invoke(routes.modelsRemoveCustomRoute.name, { providerId, modelId })
    return result.removed
  }

  async function updateCustomModel(
    providerId: string,
    modelId: string,
    updates: Partial<RENDERER_MODEL_META> & { enabled?: boolean }
  ) {
    const result = await bridge.invoke(routes.modelsUpdateCustomRoute.name, {
      providerId,
      modelId,
      updates
    })
    return result.updated
  }

  async function getModelConfig(
    modelId: string,
    providerId?: string,
    routeOverride?: CapabilityRouteOverride
  ) {
    const result = await bridge.invoke(routes.modelsGetConfigRoute.name, {
      modelId,
      providerId,
      ...(routeOverride ? { routeOverride } : {})
    })
    return result.config
  }

  async function setModelConfig(modelId: string, providerId: string, config: ModelConfig) {
    const result = await bridge.invoke(routes.modelsSetConfigRoute.name, {
      modelId,
      providerId,
      config: config as any
    })
    return result.config
  }

  async function resetModelConfig(modelId: string, providerId: string) {
    const result = await bridge.invoke(routes.modelsResetConfigRoute.name, {
      modelId,
      providerId
    })
    return result.reset
  }

  async function getProviderModelConfigs(providerId: string) {
    const result = await bridge.invoke(routes.modelsGetProviderConfigsRoute.name, { providerId })
    return result.configs
  }

  async function hasUserModelConfig(modelId: string, providerId: string) {
    const result = await bridge.invoke(routes.modelsHasUserConfigRoute.name, {
      modelId,
      providerId
    })
    return result.hasConfig
  }

  async function exportModelConfigs() {
    const result = await bridge.invoke(routes.modelsExportConfigsRoute.name, {})
    return result.configs
  }

  async function importModelConfigs(configs: Record<string, IModelConfig>, overwrite = false) {
    return await bridge.invoke(routes.modelsImportConfigsRoute.name, {
      configs: configs as any,
      overwrite
    })
  }

  async function getCapabilities(query: CapabilitySnapshotQuery) {
    if (query.routeOverride || query.reasoningEnabled !== undefined) {
      return (await fetchCapabilities(query)).capabilities
    }

    const cacheKey = JSON.stringify([query.providerId, query.modelId])
    const cached = capabilitiesCache.get(cacheKey)
    if (cached) {
      return (await cached).capabilities
    }

    const promise = fetchCapabilities(query)
    capabilitiesCache.set(cacheKey, promise)

    try {
      return (await promise).capabilities
    } finally {
      capabilitiesCache.delete(cacheKey)
    }
  }

  async function transcribeAudio(
    providerId: string,
    modelId: string,
    audioBase64: string,
    mimeType: string,
    filename?: string
  ) {
    const result = await bridge.invoke(routes.modelsTranscribeAudioRoute.name, {
      providerId,
      modelId,
      audioBase64,
      mimeType,
      ...(filename && { filename })
    })
    return result.text
  }

  async function supportsReasoningCapability(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).supportsReasoning
  }

  async function getReasoningPortrait(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).reasoningPortrait
  }

  async function getThinkingBudgetRange(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).thinkingBudgetRange
  }

  async function supportsSearchCapability(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).supportsSearch
  }

  async function getSearchDefaults(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).searchDefaults
  }

  async function supportsTemperatureControl(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).supportsTemperatureControl
  }

  async function getTemperatureCapability(providerId: string, modelId: string) {
    return (await getCapabilities({ providerId, modelId })).temperatureCapability
  }

  function onModelsChanged(
    listener: (payload: {
      reason:
        | 'provider-models'
        | 'custom-models'
        | 'provider-db-loaded'
        | 'provider-db-updated'
        | 'runtime-refresh'
        | 'agents'
      providerId?: string
      version: number
    }) => void
  ) {
    return bridge.on(events.modelsChangedEvent.name, listener)
  }

  function onModelStatusChanged(
    listener: (payload: {
      providerId: string
      modelId: string
      enabled: boolean
      version: number
    }) => void
  ) {
    return bridge.on(events.modelsStatusChangedEvent.name, listener)
  }

  function onModelBatchStatusChanged(
    listener: (payload: {
      providerId: string
      updates: { modelId: string; enabled: boolean }[]
      version: number
    }) => void
  ) {
    return bridge.on(events.modelBatchStatusChangedEvent.name, listener)
  }

  function onModelConfigChanged(
    listener: (payload: {
      changeType: 'updated' | 'reset' | 'imported'
      providerId?: string
      modelId?: string
      config?: unknown
      overwrite?: boolean
      version: number
    }) => void
  ) {
    return bridge.on(events.modelsConfigChangedEvent.name, listener)
  }

  return {
    getProviderCatalog,
    getDbProviderModels,
    updateModelStatus,
    setBatchModelStatus,
    addCustomModel,
    saveCustomModel,
    removeCustomModel,
    updateCustomModel,
    getModelConfig,
    setModelConfig,
    resetModelConfig,
    getProviderModelConfigs,
    hasUserModelConfig,
    exportModelConfigs,
    importModelConfigs,
    getCapabilities,
    transcribeAudio,
    supportsReasoningCapability,
    getReasoningPortrait,
    getThinkingBudgetRange,
    supportsSearchCapability,
    getSearchDefaults,
    supportsTemperatureControl,
    getTemperatureCapability,
    onModelsChanged,
    onModelStatusChanged,
    onModelBatchStatusChanged,
    onModelConfigChanged
  }
}

export type ModelClient = ReturnType<typeof createModelClient>
