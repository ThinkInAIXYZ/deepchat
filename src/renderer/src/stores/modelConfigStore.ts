import { ref } from 'vue'
import { defineStore } from 'pinia'
import type { ModelConfig, IModelConfig } from '@shared/types/provider'
import type { CapabilityRouteOverride } from '@shared/types/model-capabilities'
import { createModelClient } from '../../api/ModelClient'

export const useModelConfigStore = defineStore('modelConfig', () => {
  const modelClient = createModelClient()

  const cache = ref<Record<string, ModelConfig>>({})

  const getCacheKey = (modelId: string, providerId?: string) =>
    `${providerId ?? 'default'}:${modelId}`

  const getModelConfig = async (modelId: string, providerId?: string): Promise<ModelConfig> => {
    const key = getCacheKey(modelId, providerId)
    if (cache.value[key]) {
      return cache.value[key]
    }
    const config = await modelClient.getModelConfig(modelId, providerId)
    cache.value[key] = config
    return config
  }

  modelClient.onModelConfigChanged?.((payload) => {
    if (payload.changeType === 'imported' || !payload.providerId || !payload.modelId) {
      cache.value = {}
      return
    }
    delete cache.value[getCacheKey(payload.modelId, payload.providerId)]
  })

  const getModelConfigFresh = async (
    modelId: string,
    providerId: string,
    routeOverride?: CapabilityRouteOverride
  ): Promise<ModelConfig> => {
    return await modelClient.getModelConfig(modelId, providerId, routeOverride)
  }

  const setModelConfig = async (modelId: string, providerId: string, config: ModelConfig) => {
    const saved = await modelClient.setModelConfig(modelId, providerId, config)
    cache.value[getCacheKey(modelId, providerId)] = saved
    return saved
  }

  const resetModelConfig = async (modelId: string, providerId: string) => {
    await modelClient.resetModelConfig(modelId, providerId)
    delete cache.value[getCacheKey(modelId, providerId)]
  }

  const invalidateModelConfig = (modelId: string, providerId: string) => {
    delete cache.value[getCacheKey(modelId, providerId)]
  }

  const getProviderModelConfigs = async (providerId: string) => {
    return await modelClient.getProviderModelConfigs(providerId)
  }

  const hasUserModelConfig = async (modelId: string, providerId: string) => {
    return await modelClient.hasUserModelConfig(modelId, providerId)
  }

  const importConfigs = async (configs: Record<string, IModelConfig>, overwrite = false) => {
    await modelClient.importModelConfigs(configs, overwrite)
  }

  const exportConfigs = async () => {
    return await modelClient.exportModelConfigs()
  }

  return {
    getModelConfig,
    getModelConfigFresh,
    setModelConfig,
    resetModelConfig,
    invalidateModelConfig,
    getProviderModelConfigs,
    hasUserModelConfig,
    importConfigs,
    exportConfigs
  }
})
