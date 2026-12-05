<template>
  <Card class="w-full" :dir="langStore.dir">
    <CardContent class="flex flex-col gap-4 p-4">
      <Input
        v-model="keyword"
        :placeholder="t('model.search.placeholder')"
        :aria-label="t('model.search.placeholder')"
        class="h-9 w-full text-sm"
      />
      <ScrollArea class="h-[min(18rem,45vh)] pe-2">
        <div class="flex flex-col gap-4">
          <p v-if="!filteredProviders.length" role="status" class="text-sm text-muted-foreground">
            {{ t('chat.modelPicker.empty') }}
          </p>
          <div v-for="provider in filteredProviders" :key="provider.id" class="flex flex-col gap-2">
            <span class="px-2 text-xs font-medium text-muted-foreground">{{ provider.name }}</span>
            <div class="flex flex-col gap-1" role="group" :aria-label="provider.name">
              <DcButton
                v-for="model in provider.models"
                :key="`${provider.id}-${model.id}`"
                type="button"
                variant="ghost"
                class="w-full justify-start gap-2 text-start aria-pressed:bg-accent aria-pressed:text-accent-foreground"
                :aria-pressed="isSelected(provider.id, model.id)"
                :title="model.name"
                @click="handleModelSelect(provider.id, model)"
              >
                <ModelIcon
                  class="size-4 shrink-0"
                  :model-id="provider.id === 'acp' ? model.id : provider.id"
                  :is-dark="themeStore.isDark"
                />
                <span class="flex-1 truncate">
                  {{ model.name }}
                </span>
                <Icon
                  v-if="isSelected(provider.id, model.id)"
                  icon="lucide:check"
                  class="size-4 shrink-0"
                  aria-hidden="true"
                />
              </DcButton>
            </div>
          </div>
        </div>
      </ScrollArea>
    </CardContent>
  </Card>
</template>

<script setup lang="ts">
import { computed, ref, type PropType } from 'vue'
import { useI18n } from 'vue-i18n'
import { DcButton } from '@dc-ui/components/button'
import { Card, CardContent } from '@shadcn/components/ui/card'
import { Input } from '@shadcn/components/ui/input'
import { ScrollArea } from '@shadcn/components/ui/scroll-area'
import { useProviderStore } from '@/stores/providerStore'
import { useModelStore } from '@/stores/modelStore'
import { useThemeStore } from '@/stores/theme'
import { useLanguageStore } from '@/stores/language'
import ModelIcon from '@/components/icons/ModelIcon.vue'
import { ModelType } from '@shared/model'
import type { RENDERER_MODEL_META } from '@shared/types/provider'
import { Icon } from '@iconify/vue'
import { useChatMode } from '@/components/chat-input/composables/useChatMode'

const { t } = useI18n()
const keyword = ref('')
const providerStore = useProviderStore()
const modelStore = useModelStore()
const themeStore = useThemeStore()
const langStore = useLanguageStore()
const chatMode = useChatMode()

const emit = defineEmits<{
  (e: 'update:model', model: RENDERER_MODEL_META, providerId: string): void
}>()

const props = defineProps({
  type: {
    type: Array as PropType<ModelType[]>,
    default: undefined
  },
  requiresVision: {
    type: Boolean,
    default: false
  },
  selectedProviderId: {
    type: String,
    default: ''
  },
  selectedModelId: {
    type: String,
    default: ''
  }
})

const providers = computed(() => {
  const sortedProviders = providerStore.sortedProviders
  const enabledModels = modelStore.enabledModels
  const currentMode = chatMode.currentMode.value

  const orderedProviders = sortedProviders
    .filter((provider) => provider.enable)
    .map((provider) => {
      // In 'acp agent' mode, only show ACP provider
      if (currentMode === 'acp agent' && provider.id !== 'acp') {
        return null
      }
      // In other modes, hide ACP provider
      if (currentMode !== 'acp agent' && provider.id === 'acp') {
        return null
      }

      const enabledProvider = enabledModels.find((entry) => entry.providerId === provider.id)
      if (!enabledProvider || enabledProvider.models.length === 0) {
        return null
      }

      const models =
        props.type && props.type.length > 0
          ? enabledProvider.models.filter(
              (model) => model.type !== undefined && props.type!.includes(model.type as ModelType)
            )
          : // Judgment (System One) models are decision models, not chat models. A picker that
            // passes no type filter must not offer them: selecting one only fails at request time.
            enabledProvider.models.filter((model) => model.type !== ModelType.Judgment)

      const eligibleModels = props.requiresVision ? models.filter((model) => model.vision) : models

      if (!eligibleModels || eligibleModels.length === 0) return null

      return {
        id: provider.id,
        name: provider.name,
        models: eligibleModels
      }
    })
    .filter(
      (provider): provider is { id: string; name: string; models: RENDERER_MODEL_META[] } =>
        provider !== null
    )

  return orderedProviders
})

const filteredProviders = computed(() => {
  if (!keyword.value) return providers.value

  return providers.value
    .map((provider) => ({
      ...provider,
      models: provider.models.filter((model) =>
        model.name.toLowerCase().includes(keyword.value.toLowerCase())
      )
    }))
    .filter((provider) => provider.models.length > 0)
})

const isSelected = (providerId: string, modelId: string) => {
  return props.selectedProviderId === providerId && props.selectedModelId === modelId
}

const handleModelSelect = (providerId: string, model: RENDERER_MODEL_META) => {
  emit('update:model', model, providerId)
}
</script>
