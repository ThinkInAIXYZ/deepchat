import { computed, watch, ref, type ComputedRef, type Ref } from 'vue'

import { useModelConfigStore } from '@/stores/modelConfigStore'

export interface UseModelTypeDetectionOptions {
  modelId: Ref<string | undefined>
  providerId: Ref<string | undefined>
  modelType: Ref<
    'chat' | 'imageGeneration' | 'videoGeneration' | 'tts' | 'embedding' | 'rerank' | undefined
  >
}

export interface UseModelTypeDetectionReturn {
  isImageGenerationModel: ComputedRef<boolean>
  isVideoGenerationModel: ComputedRef<boolean>
  isTtsModel: ComputedRef<boolean>
  modelReasoning: Ref<boolean>
}

export function useModelTypeDetection(
  options: UseModelTypeDetectionOptions
): UseModelTypeDetectionReturn {
  const { modelId, providerId, modelType } = options
  const modelConfigStore = useModelConfigStore()

  const modelReasoning = ref(false)
  let requestId = 0

  const isImageGenerationModel = computed(() => {
    return modelType.value === 'imageGeneration'
  })

  const isVideoGenerationModel = computed(() => {
    return modelType.value === 'videoGeneration'
  })

  const isTtsModel = computed(() => {
    return modelType.value === 'tts'
  })

  const fetchModelReasoning = async () => {
    const currentRequestId = ++requestId
    const currentModelId = modelId.value
    const currentProviderId = providerId.value

    if (!currentModelId || !currentProviderId) {
      modelReasoning.value = false
      return
    }

    try {
      const modelConfig = await modelConfigStore.getModelConfig(currentModelId, currentProviderId)
      if (currentRequestId !== requestId) return

      modelReasoning.value = modelConfig.reasoning || false
    } catch (error) {
      if (currentRequestId !== requestId) return

      modelReasoning.value = false
      console.error(error)
    }
  }

  watch(() => [modelId.value, providerId.value], fetchModelReasoning, { immediate: true })

  return {
    isImageGenerationModel,
    isVideoGenerationModel,
    isTtsModel,
    modelReasoning
  }
}
