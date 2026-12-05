<template>
  <ProviderSettingsShell
    :title="t(provider.name)"
    :subtitle="provider.id === 'chatgpt' ? t('chatgpt.offerTitle') : provider.baseUrl"
    :enabled-count="enabledModels.length"
    :enabled="provider.enable"
    :enabled-updating="isProviderStatusUpdating"
    :health="providerHealth"
    @enabled-change="handleProviderEnabledChange"
  >
    <template #connection>
      <ProviderApiConfig
        :provider="provider"
        :provider-websites="providerWebsites"
        :save="saveConnection"
        @delete-provider="showDeleteProviderDialog = true"
        @oauth-success="handleOAuthSuccess"
        @oauth-error="handleOAuthError"
      />
      <VertexProviderSettingsDetail
        v-if="provider.apiType === 'vertex'"
        :provider="provider as VERTEX_PROVIDER"
        @config-updated="handleConfigChanged"
      />
    </template>

    <template #models>
      <ProviderModelManager
        data-testid="provider-model-manager"
        :provider="provider"
        :enabled-models="enabledModels"
        :total-models-count="providerModels.length + customModels.length"
        :provider-models="providerModels"
        :custom-models="customModels"
        :is-model-list-loading="isModelListLoading"
        :is-refreshing-models="isRefreshingModels"
        @custom-model-added="handleAddModelSaved"
        @disable-all-models="disableAllModelsConfirm"
        @refresh-models="handleRefreshModels"
        @model-enabled-change="handleModelEnabledChange"
        @config-changed="handleConfigChanged"
      />
      <p
        v-if="defaultProvider?.usesProviderDb"
        class="mt-2 text-xs leading-5 text-muted-foreground"
      >
        {{ t('settings.provider.refreshModelsWithMetadataHint') }}
      </p>
      <p
        v-if="catalogLastSyncedAt"
        data-testid="provider-catalog-last-synced"
        class="mt-2 text-xs leading-5 text-muted-foreground"
      >
        {{ t('settings.data.lastSyncTime') }}: {{ catalogLastSyncedAt }}
      </p>
    </template>

    <template #advanced>
      <ProviderRateLimitConfig :provider="provider" @config-changed="handleConfigChanged" />

      <ProviderCustomHeadersEditor
        v-if="canConfigureCustomHeaders"
        :key="provider.id"
        :provider-id="provider.id"
        :model-value="provider.customHeaders"
        :save="saveCustomHeaders"
      />

      <AzureProviderConfig
        v-if="provider.id === 'azure-openai'"
        :provider="provider"
        :initial-value="azureApiVersion"
        @api-version-change="handleAzureApiVersionChange"
      />

      <GeminiSafetyConfig
        v-if="provider.id === 'gemini'"
        :provider="provider"
        :initial-safety-levels="geminiSafetyLevelsForChild"
        @safety-setting-change="handleSafetySettingChange"
      />

      <VoiceAIProviderConfig v-if="provider.id === 'voiceai'" :provider="provider" />

      <ModelScopeMcpSync v-if="provider.id === 'modelscope'" :provider="provider" />
    </template>

    <template #dialogs>
      <ProviderDialogContainer
        v-model:show-confirm-dialog="showConfirmDialog"
        v-model:show-check-model-dialog="showCheckModelDialog"
        v-model:show-disable-all-confirm-dialog="showDisableAllConfirmDialog"
        v-model:show-delete-provider-dialog="showDeleteProviderDialog"
        :provider="provider"
        :model-to-disable="modelToDisable"
        :check-result="checkResult"
        @confirm-disable-model="confirmDisable"
        @confirm-disable-all-models="confirmDisableAll"
        @confirm-delete-provider="confirmDeleteProvider"
      />
    </template>
  </ProviderSettingsShell>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useProviderStore } from '@/stores/providerStore'
import { useModelStore } from '@/stores/modelStore'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'
import type { LLM_PROVIDER, RENDERER_MODEL_META, VERTEX_PROVIDER } from '@shared/types/provider'
import ProviderSettingsShell from './ProviderSettingsShell.vue'
import ProviderApiConfig from './ProviderApiConfig.vue'
import AzureProviderConfig from './AzureProviderConfig.vue'
import GeminiSafetyConfig from './GeminiSafetyConfig.vue'
import VertexProviderSettingsDetail from './VertexProviderSettingsDetail.vue'
import ProviderRateLimitConfig from './ProviderRateLimitConfig.vue'
import ModelScopeMcpSync from './ModelScopeMcpSync.vue'
import ProviderModelManager from './ProviderModelManager.vue'
import ProviderDialogContainer from './ProviderDialogContainer.vue'
import { levelToValueMap, safetyCategories } from '@/lib/gemini'
import type { SafetyCategoryKey, SafetySettingValue } from '@/lib/gemini'
import VoiceAIProviderConfig from './VoiceAIProviderConfig.vue'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'
import {
  supportsProviderCustomHeaders,
  type ProviderCustomHeaders
} from '@shared/providerCustomHeaders'
import ProviderCustomHeadersEditor from './ProviderCustomHeadersEditor.vue'
import { isProviderReadyForOnboarding } from './providerOnboardingReadiness'
import { createProviderCatalogClient } from '../../api/ProviderCatalogClient'
import type { ProviderCatalogSnapshot } from '@shared/types/providerCatalog'

interface ProviderWebsites {
  official: string
  apiKey: string
  docs: string
  models: string
  defaultBaseUrl: string
}

const valueToLevelMap: Record<SafetySettingValue, number> = {
  BLOCK_NONE: 0,
  BLOCK_LOW_AND_ABOVE: 1,
  BLOCK_MEDIUM_AND_ABOVE: 2,
  BLOCK_ONLY_HIGH: 3,
  HARM_BLOCK_THRESHOLD_UNSPECIFIED: 2
}

const props = defineProps<{
  provider: LLM_PROVIDER
  activeOnboardingStepId?: string | null
}>()

const emit = defineEmits<{
  'provider-configured': []
  'provider-model-enabled': []
}>()

const { t } = useI18n()
const providerStore = useProviderStore()
const modelStore = useModelStore()
const providerCatalogClient = createProviderCatalogClient()
const uiSettingsStore = useUiSettingsStore()
const azureApiVersion = ref('')
const geminiSafetyLevels = reactive<Record<string, number>>({})

const emptyModels: RENDERER_MODEL_META[] = []

const providerModels = ref<RENDERER_MODEL_META[]>([])
const customModels = ref<RENDERER_MODEL_META[]>([])
const isModelListLoading = ref(true)
const isRefreshingModels = ref(false)
const catalogSnapshot = ref<ProviderCatalogSnapshot | null>(null)
const catalogLastSyncedAt = computed(() =>
  catalogSnapshot.value?.fetchedAt
    ? new Date(catalogSnapshot.value.fetchedAt).toLocaleString()
    : null
)

const applyCatalogState = (snapshot: ProviderCatalogSnapshot) => {
  if (snapshot.providerId !== props.provider.id) {
    return
  }
  const current = catalogSnapshot.value
  if (current?.providerId === snapshot.providerId && snapshot.revision < current.revision) {
    return
  }
  catalogSnapshot.value = snapshot
}

const refreshCatalogSnapshot = async (providerId: string) => {
  try {
    applyCatalogState(await providerCatalogClient.getCatalog(providerId))
  } catch (error) {
    if (import.meta.env.DEV) console.debug('Failed to refresh catalog state:', error)
  }
}

const unsubscribeCatalogChanged = providerCatalogClient.onCatalogChanged((payload) => {
  if (payload.providerId !== props.provider.id || payload.status === 'refreshing') {
    return
  }
  void refreshCatalogSnapshot(payload.providerId)
})
onBeforeUnmount(unsubscribeCatalogChanged)
const isProviderStatusUpdating = ref(false)
const hasInitializedModelList = ref(false)

const modelToDisable = ref<RENDERER_MODEL_META | null>(null)
const showConfirmDialog = ref(false)
const showDisableAllConfirmDialog = ref(false)
const showDeleteProviderDialog = ref(false)
const enabledModels = computed(() => {
  const enabledModelsList = [
    ...customModels.value.filter((m) => m.enabled),
    ...providerModels.value.filter((m) => m.enabled)
  ]
  const uniqueModels = new Map<string, RENDERER_MODEL_META>()

  enabledModelsList.forEach((model) => {
    if (!uniqueModels.has(model.id)) {
      uniqueModels.set(model.id, model)
    }
  })

  return Array.from(uniqueModels.values())
})
const checkResult = ref<boolean>(false)
const showCheckModelDialog = ref(false)
const providerHealth = computed(() => providerStore.getProviderHealth(props.provider.id))
const canConfigureCustomHeaders = computed(() => supportsProviderCustomHeaders(props.provider))
const scrollToOnboardingSection = (stepId?: string | null) => {
  if (stepId !== 'provider-model') {
    return
  }
  void nextTick(() => {
    document
      .querySelector('[data-testid="provider-models-section"]')
      ?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  })
}

const defaultProvider = computed(() =>
  providerStore.defaultProviders.find((provider) => provider.id === props.provider.id)
)
const providerWebsites = computed<ProviderWebsites | undefined>(
  () => defaultProvider.value?.websites as ProviderWebsites | undefined
)

const providerModelsSource = computed(
  () =>
    modelStore.allProviderModels
      .find((p) => p.providerId === props.provider.id)
      ?.models.filter((model) => !model.isCustom) ?? emptyModels
)

const customModelsSource = computed(
  () =>
    modelStore.customModels.find((p) => p.providerId === props.provider.id)?.models ?? emptyModels
)

const maybeEmitProviderConfigured = (provider: LLM_PROVIDER) => {
  if (isProviderReadyForOnboarding(provider)) {
    emit('provider-configured')
  }
}

const handleProviderEnabledChange = async (enabled: boolean) => {
  if (isProviderStatusUpdating.value || enabled === props.provider.enable) {
    return
  }

  isProviderStatusUpdating.value = true
  try {
    await providerStore.updateProviderStatus(props.provider.id, enabled)
  } catch (error) {
    console.error('Failed to update provider status:', error)
  } finally {
    isProviderStatusUpdating.value = false
  }
}

const validateApiKey = async () => {
  if (!props.provider.enable) {
    return false
  }

  try {
    const resp = await providerStore.checkProvider(props.provider.id)
    if (resp.isOk) {
      if (import.meta.env.DEV) console.debug('Provider verification succeeded')
      checkResult.value = true
      showCheckModelDialog.value = true
      await modelStore.refreshProviderCatalog(props.provider.id, 'user')
      await modelStore.applyInitialModelRecommendations(props.provider.id)
      return true
    } else {
      if (import.meta.env.DEV) console.debug('Provider verification failed:', resp.errorMsg)
      checkResult.value = false
      showCheckModelDialog.value = true
      return false
    }
  } catch (error) {
    console.error('Failed to validate API key:', error)
    checkResult.value = false
    showCheckModelDialog.value = true
    return false
  }
}

const syncModels = () => {
  if (!hasInitializedModelList.value) {
    isModelListLoading.value = true
  }

  providerModels.value = providerModelsSource.value
  customModels.value = customModelsSource.value

  if (!hasInitializedModelList.value) {
    hasInitializedModelList.value = true
  }
  isModelListLoading.value = false
}

watch(
  [providerModelsSource, customModelsSource],
  () => {
    syncModels()
  },
  { immediate: true }
)

const initProviderSettings = async () => {
  if (import.meta.env.DEV) console.debug('initData for provider:', props.provider.id)

  await providerStore.ensureDefaultProvidersReady()

  try {
    applyCatalogState(await providerCatalogClient.getCatalog(props.provider.id))
  } catch (error) {
    catalogSnapshot.value = null
    if (import.meta.env.DEV) console.debug('Failed to read provider catalog state:', error)
  }

  if (props.provider.id === 'azure-openai') {
    try {
      azureApiVersion.value = await providerStore.getAzureApiVersion()
      if (import.meta.env.DEV) console.debug('Azure API Version fetched:', azureApiVersion.value)
    } catch (error) {
      console.error('Failed to fetch Azure API Version:', error)
      azureApiVersion.value = '2024-02-01'
    }
  }

  if (props.provider.id === 'gemini') {
    if (import.meta.env.DEV) console.debug('Fetching Gemini safety settings...')

    Object.keys(geminiSafetyLevels).forEach((key) => {
      delete geminiSafetyLevels[key]
    })

    for (const key in safetyCategories) {
      const categoryKey = key as string
      try {
        const savedValue = (await providerStore.getGeminiSafety(categoryKey)) as
          | string
          | 'HARM_BLOCK_THRESHOLD_UNSPECIFIED'
        if (import.meta.env.DEV)
          console.debug(`Fetched Gemini safety for ${categoryKey}:`, savedValue)
        geminiSafetyLevels[categoryKey] =
          valueToLevelMap[savedValue as SafetySettingValue] ??
          safetyCategories[categoryKey as SafetyCategoryKey].defaultLevel
        if (import.meta.env.DEV)
          console.debug(`Set Gemini level for ${categoryKey}:`, geminiSafetyLevels[categoryKey])
      } catch (error) {
        console.error(`Failed to fetch Gemini safety setting for ${categoryKey}:`, error)
        geminiSafetyLevels[categoryKey] =
          safetyCategories[categoryKey as SafetyCategoryKey].defaultLevel
      }
    }

    if (import.meta.env.DEV)
      console.debug('All Gemini safety levels initialized:', JSON.stringify(geminiSafetyLevels))
  }
}

watch(
  () => props.provider.id,
  () => {
    scrollToOnboardingSection(props.activeOnboardingStepId)
    initProviderSettings()
  },
  { immediate: true }
)

watch(
  () => props.activeOnboardingStepId,
  (stepId) => {
    scrollToOnboardingSection(stepId)
  },
  { immediate: true }
)

const saveConnection = async (providerId: string, updates: { apiKey: string; baseUrl: string }) => {
  const result = await providerStore.updateProviderApi(providerId, updates.apiKey, updates.baseUrl)
  if (props.provider.id === providerId) {
    maybeEmitProviderConfigured(result.updated as LLM_PROVIDER)
  }
}

const saveCustomHeaders = (customHeaders?: ProviderCustomHeaders) =>
  providerStore.saveProviderCustomHeaders(props.provider.id, customHeaders)

const MODEL_TOGGLE_PERF_LOG_PREFIX = '[ModelTogglePerf]'
const getPerfNow = () =>
  import.meta.env.DEV ? (typeof performance !== 'undefined' ? performance.now() : Date.now()) : 0
const logModelTogglePerf = (phase: string, details: Record<string, unknown>) => {
  if (!import.meta.env.DEV || !uiSettingsStore.traceDebugEnabled) {
    return
  }

  console.info(`${MODEL_TOGGLE_PERF_LOG_PREFIX} ${phase}`, details)
}

const waitForNextPaint = async () => {
  if (typeof requestAnimationFrame !== 'function') {
    return
  }

  await new Promise<void>((resolve) => {
    requestAnimationFrame(() => resolve())
  })
}

const notifyModelStatusUpdateFailed = () =>
  notifyRenderer({
    kind: 'error',
    code: 'settings.provider.modelStatusUpdateFailed',
    title: t('common.error.operationFailed'),
    description: t('settings.deepchatAgents.saveFeedback.saveFailed')
  })

const handleModelEnabledChange = async (
  model: RENDERER_MODEL_META,
  enabled: boolean,
  confirm: boolean = false
) => {
  if (!enabled && confirm) {
    disableModel(model)
    return
  }

  const interactionStart = getPerfNow()
  logModelTogglePerf('detail.click', {
    providerId: props.provider.id,
    modelId: model.id,
    enabled
  })

  const updated = await modelStore.updateModelStatus(props.provider.id, model.id, enabled)

  if (!updated) {
    notifyModelStatusUpdateFailed()
    return false
  }

  if (enabled) {
    emit('provider-model-enabled')
  }

  const storeComplete = getPerfNow()
  if (!import.meta.env.DEV || !uiSettingsStore.traceDebugEnabled) {
    return true
  }

  await nextTick()
  const nextTickComplete = getPerfNow()
  await waitForNextPaint()
  const paintComplete = getPerfNow()

  logModelTogglePerf('detail.settled', {
    providerId: props.provider.id,
    modelId: model.id,
    enabled,
    storeMs: Math.round(storeComplete - interactionStart),
    nextTickMs: Math.round(nextTickComplete - storeComplete),
    paintMs: Math.round(paintComplete - nextTickComplete),
    totalMs: Math.round(paintComplete - interactionStart)
  })
  return true
}

const disableModel = (model: RENDERER_MODEL_META) => {
  modelToDisable.value = model
  showConfirmDialog.value = true
}

const confirmDisable = async () => {
  if (!modelToDisable.value) {
    return
  }

  const updated = await handleModelEnabledChange(modelToDisable.value, false)
  if (!updated) {
    return
  }

  showConfirmDialog.value = false
  modelToDisable.value = null
}

const disableAllModelsConfirm = () => {
  showDisableAllConfirmDialog.value = true
}

const confirmDisableAll = async () => {
  try {
    await modelStore.disableAllModels(props.provider.id)
    showDisableAllConfirmDialog.value = false
  } catch (error) {
    console.error('Failed to disable all models:', error)
  }
}

const confirmDeleteProvider = async () => {
  try {
    await providerStore.removeProvider(props.provider.id)
    showDeleteProviderDialog.value = false
  } catch (error) {
    console.error('删除供应商失败:', error)
  }
}

const handleAzureApiVersionChange = async (value: string) => {
  const trimmedValue = value.trim()
  if (trimmedValue) {
    azureApiVersion.value = trimmedValue
    await providerStore.setAzureApiVersion(trimmedValue)
    if (import.meta.env.DEV) console.debug('Azure API Version updated:', trimmedValue)
  }
}

const handleSafetySettingChange = async (key: SafetyCategoryKey, level: number) => {
  const value = levelToValueMap[level]
  if (value) {
    geminiSafetyLevels[key] = level
    await providerStore.setGeminiSafety(key, value)
    if (import.meta.env.DEV)
      console.debug(`Gemini safety setting for ${key} updated to level ${level} (${value})`)
  }
}

const handleOAuthSuccess = async () => {
  if (import.meta.env.DEV) console.debug('OAuth authentication successful')
  await initProviderSettings()
  syncModels()
  if (await validateApiKey()) {
    emit('provider-configured')
  }
}

const handleOAuthError = (error: string) => {
  console.error('OAuth authentication failed:', error)
}

const handleConfigChanged = () => {
  return modelStore.refreshProviderModels(props.provider.id)
}

const handleRefreshModels = async () => {
  if (isRefreshingModels.value) {
    return
  }

  isRefreshingModels.value = true
  isModelListLoading.value = true

  let refreshed = false
  try {
    const { result, catalog } = await providerCatalogClient.refreshCatalog(
      props.provider.id,
      'user'
    )
    applyCatalogState(catalog)
    refreshed = result.status !== 'failed'
  } catch {
  } finally {
    try {
      await modelStore.refreshProviderModels(props.provider.id, false)
    } catch {
      refreshed = false
    }
    isRefreshingModels.value = false
    isModelListLoading.value = false
  }
  if (!refreshed) {
    notifyRenderer({
      kind: 'error',
      code: 'settings.provider.modelRefreshFailed',
      title: t('settings.provider.toast.refreshModelsFailedTitle'),
      description: t('settings.provider.toast.refreshModelsFailedDescription')
    })
  }
}

const handleAddModelSaved = () => modelStore.refreshProviderModels(props.provider.id)

const geminiSafetyLevelsForChild = computed(() => ({ ...geminiSafetyLevels }))
</script>
