<template>
  <section class="flex flex-col gap-2">
    <div class="flex items-center gap-2 h-10 text-sm font-medium text-muted-foreground">
      <Icon icon="lucide:sparkles" class="w-4 h-4" />
      <span>{{ t('settings.common.defaultModel.title') }}</span>
    </div>

    <div class="flex flex-wrap items-center gap-x-4 gap-y-1.5 py-1">
      <span class="min-w-0 flex-[1_1_12rem] text-sm font-medium">{{
        t('settings.common.searchAssistantModel')
      }}</span>
      <div class="min-w-0 flex-[1_1_14rem]">
        <Popover v-model:open="assistantModelSelectOpen">
          <PopoverTrigger as-child>
            <DcButton variant="outline" class="h-8 w-full justify-between text-sm">
              <div class="flex items-center gap-2 min-w-0">
                <ModelIcon
                  v-if="selectedAssistantModel"
                  :model-id="selectedAssistantModel.providerId"
                  class="h-4 w-4"
                  :is-dark="themeStore.isDark"
                />
                <span class="truncate">{{
                  selectedAssistantModel?.model?.name || t('settings.common.selectModel')
                }}</span>
              </div>
              <ChevronDown class="h-4 w-4 opacity-50" />
            </DcButton>
          </PopoverTrigger>
          <PopoverContent
            class="w-80 max-w-[var(--reka-popover-content-available-width)] p-0"
            align="end"
          >
            <ModelSelect
              :exclude-providers="['acp']"
              :respect-chat-mode="false"
              :selected-provider-id="selectedAssistantModel?.providerId"
              :selected-model-id="selectedAssistantModel?.model.id"
              @update:model="handleAssistantModelSelect"
            />
          </PopoverContent>
        </Popover>
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-x-4 gap-y-1.5 py-1">
      <span class="min-w-0 flex-[1_1_12rem] text-sm font-medium">{{
        t('settings.common.defaultModel.chatModel')
      }}</span>
      <div class="min-w-0 flex-[1_1_14rem]">
        <Popover v-model:open="chatModelSelectOpen">
          <PopoverTrigger as-child>
            <DcButton variant="outline" class="h-8 w-full justify-between text-sm">
              <div class="flex items-center gap-2 min-w-0">
                <ModelIcon
                  v-if="selectedChatModel"
                  :model-id="selectedChatModel.providerId"
                  class="h-4 w-4"
                  :is-dark="themeStore.isDark"
                />
                <span class="truncate">{{
                  selectedChatModel?.model?.name || t('settings.common.selectModel')
                }}</span>
              </div>
              <ChevronDown class="h-4 w-4 opacity-50" />
            </DcButton>
          </PopoverTrigger>
          <PopoverContent
            class="w-80 max-w-[var(--reka-popover-content-available-width)] p-0"
            align="end"
          >
            <ModelSelect
              :exclude-providers="['acp']"
              :respect-chat-mode="false"
              :selected-provider-id="selectedChatModel?.providerId"
              :selected-model-id="selectedChatModel?.model.id"
              @update:model="handleChatModelSelect"
            />
          </PopoverContent>
        </Popover>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { ref, onBeforeUnmount, onMounted, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { Popover, PopoverContent, PopoverTrigger } from '@shadcn/components/ui/popover'
import { ChevronDown } from '@lucide/vue'
import ModelSelect from '@/components/ModelSelect.vue'
import ModelIcon from '@/components/icons/ModelIcon.vue'
import { useThemeStore } from '@/stores/theme'
import { useModelStore } from '@/stores/modelStore'
import { createConfigClient } from '@api/ConfigClient'
import { createTunnelSyncClient } from '@api/TunnelSyncClient'
import type { RENDERER_MODEL_META } from '@shared/types/provider'

const { t } = useI18n()
const themeStore = useThemeStore()
const modelStore = useModelStore()
const configClient = createConfigClient()
const tunnelSyncClient = createTunnelSyncClient()
let stopSyncEvents: (() => void) | null = null

const assistantModelSelectOpen = ref(false)
const chatModelSelectOpen = ref(false)

interface SelectedModel {
  providerId: string
  model: RENDERER_MODEL_META
}

const selectedAssistantModel = ref<SelectedModel | null>(null)
const selectedChatModel = ref<SelectedModel | null>(null)
let isSyncingModelDefaults = false
let syncAgain = false

const selectBySetting = (
  setting: { providerId: string; modelId: string } | null | undefined,
  predicate?: (model: RENDERER_MODEL_META, providerId: string) => boolean
): SelectedModel | null => {
  if (!setting?.providerId || !setting?.modelId) {
    return null
  }
  const providerEntry = modelStore.enabledModels.find(
    (item) => item.providerId === setting.providerId
  )
  if (!providerEntry) {
    return null
  }
  const matchedModel = providerEntry.models.find(
    (model) => model.id === setting.modelId && (!predicate || predicate(model, setting.providerId))
  )
  if (!matchedModel) {
    return null
  }
  return { providerId: setting.providerId, model: matchedModel }
}

const persistModelSetting = async (
  key: 'assistantModel' | 'defaultModel',
  previous: { providerId: string; modelId: string } | null | undefined,
  current: SelectedModel | null
): Promise<void> => {
  if (!current) {
    return
  }
  if (previous?.providerId === current.providerId && previous?.modelId === current.model.id) {
    return
  }
  await configClient.setSetting(key, {
    providerId: current.providerId,
    modelId: current.model.id
  })
}

const handleAssistantModelSelect = async (
  model: RENDERER_MODEL_META,
  providerId: string
): Promise<void> => {
  selectedAssistantModel.value = { providerId, model }
  await configClient.setSetting('assistantModel', { providerId, modelId: model.id })
  assistantModelSelectOpen.value = false
}

const handleChatModelSelect = async (
  model: RENDERER_MODEL_META,
  providerId: string
): Promise<void> => {
  selectedChatModel.value = { providerId, model }
  await configClient.setSetting('defaultModel', { providerId, modelId: model.id })
  chatModelSelectOpen.value = false
}

const syncModelSelections = async (): Promise<void> => {
  if (isSyncingModelDefaults) {
    syncAgain = true
    return
  }
  isSyncingModelDefaults = true
  try {
    do {
      syncAgain = false
      try {
        const assistantModelSetting = (await configClient.getSetting('assistantModel')) as
          | { providerId: string; modelId: string }
          | null
          | undefined
        const defaultModelSetting = (await configClient.getSetting('defaultModel')) as
          | { providerId: string; modelId: string }
          | undefined

        const chatSelection = selectBySetting(
          defaultModelSetting,
          (_model, providerId) => providerId !== 'acp'
        )

        const assistantSelection = selectBySetting(
          assistantModelSetting,
          (_model, providerId) => providerId !== 'acp'
        )

        selectedChatModel.value = chatSelection
        selectedAssistantModel.value = assistantSelection

        await persistModelSetting('defaultModel', defaultModelSetting, chatSelection)
        await persistModelSetting('assistantModel', assistantModelSetting, assistantSelection)
      } catch (error) {
        console.error('Failed to sync model selections:', error)
      }
    } while (syncAgain)
  } finally {
    isSyncingModelDefaults = false
  }
}

onMounted(() => {
  void syncModelSelections()
  stopSyncEvents = tunnelSyncClient.onChanged(() => void syncModelSelections())
})

onBeforeUnmount(() => stopSyncEvents?.())

watch(
  () => modelStore.enabledModels,
  () => {
    void syncModelSelections()
  },
  { deep: true }
)
</script>
