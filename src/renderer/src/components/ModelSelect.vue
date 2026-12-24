<template>
  <div class="space-y-2 p-2" :dir="langStore.dir">
    <Input
      ref="searchInputRef"
      v-model="keyword"
      :aria-label="t('model.search.placeholder')"
      class="w-full text-sm"
      :placeholder="t('model.search.placeholder')"
    />
    <div class="flex max-h-64 flex-col overflow-y-auto">
      <p v-if="!filteredProviders.length" role="status" class="p-2 text-sm text-muted-foreground">
        {{ t('chat.modelPicker.empty') }}
      </p>
      <div
        v-for="provider in filteredProviders"
        :key="provider.id"
        role="group"
        :aria-label="provider.name"
      >
        <div class="px-2 text-xs text-muted-foreground">{{ provider.name }}</div>
        <div class="p-1">
          <button
            v-for="model in provider.models"
            :key="`${provider.id}-${model.id}`"
            type="button"
            :aria-pressed="isSelected(provider.id, model.id)"
            :title="model.name"
            class="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-start hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring aria-pressed:bg-accent aria-pressed:text-accent-foreground"
            @click="handleModelSelect(provider.id, model)"
          >
            <ModelIcon
              v-if="provider.id === 'acp'"
              class="h-4 w-4"
              :model-id="model.id"
              :is-dark="themeStore.isDark"
            />
            <ModelIcon
              v-else
              class="h-4 w-4"
              :model-id="provider.id"
              :is-dark="themeStore.isDark"
            />
            <span class="flex-1 truncate text-sm">{{ model.name }}</span>
            <Icon
              v-if="isSelected(provider.id, model.id)"
              icon="lucide:check"
              class="size-4"
              aria-hidden="true"
            />
          </button>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, type PropType } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { Input } from '@shadcn/components/ui/input'
import type { RENDERER_MODEL_META } from '@shared/types/provider'
import { ModelType } from '@shared/model'
import ModelIcon from './icons/ModelIcon.vue'
import { useProviderStore } from '@/stores/providerStore'
import { useModelStore } from '@/stores/modelStore'
import { useThemeStore } from '@/stores/theme'
import { useLanguageStore } from '@/stores/language'
import { useChatMode } from '@/components/chat-input/composables/useChatMode'

const { t } = useI18n()
const keyword = ref('')
const searchInputRef = ref<InstanceType<typeof Input> | null>(null)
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
  respectChatMode: {
    type: Boolean,
    default: true
  },
  excludeProviders: {
    type: Array as PropType<string[]>,
    default: () => []
  },
  visionOnly: {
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

  return sortedProviders
    .filter((provider) => provider.enable && !props.excludeProviders.includes(provider.id))
    .map((provider) => {
      if (props.respectChatMode) {
        if (currentMode === 'acp agent' && provider.id !== 'acp') {
          return null
        }
        if (currentMode !== 'acp agent' && provider.id === 'acp') {
          return null
        }
      }

      const enabledProvider = enabledModels.find((item) => item.providerId === provider.id)
      if (!enabledProvider || enabledProvider.models.length === 0) {
        return null
      }

      const filteredModels = enabledProvider.models.filter((model) => {
        const matchType =
          props.type && props.type.length > 0
            ? model.type !== undefined && props.type.includes(model.type as ModelType)
            : model.type !== ModelType.Judgment
        const matchVision = !props.visionOnly || Boolean(model.vision)
        return matchType && matchVision
      })

      if (filteredModels.length === 0) {
        return null
      }

      return {
        id: provider.id,
        name: provider.name,
        models: filteredModels
      }
    })
    .filter(
      (provider): provider is { id: string; name: string; models: RENDERER_MODEL_META[] } =>
        provider !== null
    )
})

const filteredProviders = computed(() => {
  if (!keyword.value) {
    return providers.value
  }

  const lowerKeyword = keyword.value.toLowerCase()
  return providers.value
    .map((provider) => ({
      ...provider,
      models: provider.models.filter((model) => model.name.toLowerCase().includes(lowerKeyword))
    }))
    .filter((provider) => provider.models.length > 0)
})

const isSelected = (providerId: string, modelId: string) => {
  return props.selectedProviderId === providerId && props.selectedModelId === modelId
}

const handleModelSelect = (providerId: string, model: RENDERER_MODEL_META) => {
  emit('update:model', model, providerId)
}

const focusSearchInput = (): boolean => {
  const el = searchInputRef.value?.$el
  if (!(el instanceof HTMLElement)) {
    return false
  }
  el.focus({ preventScroll: true })
  return true
}

defineExpose({
  focusSearchInput
})
</script>
