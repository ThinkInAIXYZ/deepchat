<template>
  <div
    class="artifact-dialog-content flex h-full min-h-0 w-full items-stretch justify-center overflow-auto p-4"
    data-testid="svg-artifact-root"
  >
    <div
      v-if="isLoading"
      class="flex min-h-full w-full flex-1 flex-col items-center justify-center p-8 text-center"
    >
      <Spinner class="size-6 text-blue-500" />
      <p class="text-sm text-muted-foreground mt-2">{{ t('artifacts.sanitizingSvg') }}</p>
    </div>

    <div
      v-else-if="hasError"
      class="flex min-h-full w-full flex-1 flex-col items-center justify-center p-8 text-center"
    >
      <Icon icon="lucide:alert-triangle" class="w-6 h-6 text-yellow-500" />
      <p class="text-sm text-muted-foreground mt-2">{{ t('artifacts.svgSanitizationFailed') }}</p>
    </div>

    <div
      v-else-if="imageUrl"
      class="flex min-h-full w-full flex-1 items-center justify-center"
      data-testid="svg-artifact-content"
    >
      <img
        :src="imageUrl"
        :alt="block.artifact.title"
        class="max-h-full max-w-full object-contain"
      />
    </div>

    <div
      v-else
      class="flex min-h-full w-full flex-1 flex-col items-center justify-center p-8 text-center"
    >
      <Icon icon="lucide:image" class="w-6 h-6 text-gray-400" />
      <p class="text-sm text-muted-foreground mt-2">{{ t('artifacts.noSvgContent') }}</p>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { svgImageUrl } from '@/lib/svgImageUrl'
import { createDeviceClient } from '@api/DeviceClient'
import { Icon } from '@iconify/vue'
import { Spinner } from '@shadcn/components/ui/spinner'
import { useI18n } from 'vue-i18n'

const { t } = useI18n()
const deviceClient = createDeviceClient()

const props = defineProps<{
  block: {
    artifact: {
      type: string
      title: string
    }
    content: string
  }
}>()

const imageUrl = ref<string>('')
const isLoading = ref(false)
const hasError = ref(false)

const sanitizeSvgContent = async (content: string) => {
  if (!content) {
    imageUrl.value = ''
    return
  }

  isLoading.value = true
  hasError.value = false

  try {
    const result = await deviceClient.sanitizeSvgContent(content)
    imageUrl.value = result ? svgImageUrl(result) : ''

    if (!result) {
      hasError.value = true
      console.warn('SVG content was rejected by sanitizer')
    }
  } catch (error) {
    console.error('SVG sanitization failed:', error)
    imageUrl.value = ''
    hasError.value = true
  } finally {
    isLoading.value = false
  }
}

watch(
  () => props.block.content,
  (newContent) => {
    sanitizeSvgContent(newContent)
  },
  { immediate: true }
)
</script>
