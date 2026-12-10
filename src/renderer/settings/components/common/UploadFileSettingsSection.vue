<template>
  <div class="flex min-h-14 w-full items-center justify-between gap-4">
    <div class="flex min-w-0 flex-1 items-start gap-3">
      <Icon icon="lucide:file" class="mt-0.5 size-4 shrink-0 text-muted-foreground" />
      <div class="min-w-0 flex-1">
        <div class="text-sm font-medium leading-5">{{ t('settings.common.fileMaxSize') }}</div>
        <p class="mt-1 text-xs leading-5 text-muted-foreground">
          {{ t('settings.common.fileMaxSizeHint') }}
        </p>
      </div>
    </div>

    <div
      class="inline-flex h-8 shrink-0 items-center overflow-hidden rounded-md border border-border bg-card shadow-(--dc-field-shadow) transition-colors focus-within:border-ring"
    >
      <DcButton
        variant="ghost"
        size="icon"
        icon="lucide:minus"
        icon-size="3"
        :aria-label="`${t('common.decrease')}: ${t('settings.common.fileMaxSize')}`"
        :tooltip="t('common.decrease')"
        class="h-full w-8 rounded-none border-0 shadow-none focus-visible:bg-accent focus-visible:-outline-offset-2"
        @click="decreaseFileMaxSize"
        :disabled="fileMaxSize <= minSize"
      />

      <div
        class="flex h-full items-center border-x border-border px-2 has-[input:focus-visible]:outline-2 has-[input:focus-visible]:-outline-offset-2 has-[input:focus-visible]:outline-ring"
      >
        <Input
          :aria-label="`${t('settings.common.fileMaxSize')} (MB)`"
          type="number"
          :min="minSize"
          :max="maxSize"
          :model-value="fileMaxSize"
          @update:model-value="handleChange"
          class="h-full w-10 border-0 bg-transparent px-0 text-center text-sm font-medium tabular-nums shadow-none focus-visible:outline-none focus-visible:ring-0 focus-visible:ring-offset-0"
        />
        <span class="select-none text-xs text-muted-foreground">{{ 'MB' }}</span>
      </div>

      <DcButton
        variant="ghost"
        size="icon"
        icon="lucide:plus"
        icon-size="3"
        :aria-label="`${t('common.increase')}: ${t('settings.common.fileMaxSize')}`"
        :tooltip="t('common.increase')"
        class="h-full w-8 rounded-none border-0 shadow-none focus-visible:bg-accent focus-visible:-outline-offset-2"
        @click="increaseFileMaxSize"
        :disabled="fileMaxSize >= maxSize"
      />

      <span role="status" class="sr-only">{{ fileMaxSize }} MB</span>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { Input } from '@shadcn/components/ui/input'
import { useI18n } from 'vue-i18n'
import { createConfigClient } from '@api/ConfigClient'

const { t } = useI18n()
const configClient = createConfigClient()

const minSize = 1
const maxSize = 1024

const fileMaxSize = ref(30)

const handleChange = async (value: string | number) => {
  const numValue = typeof value === 'string' ? parseInt(value, 10) : value
  if (!isNaN(numValue) && numValue >= minSize && numValue <= maxSize) {
    try {
      await configClient.setSetting('maxFileSize', numValue * 1024 * 1024)
      fileMaxSize.value = numValue
    } catch (error) {
      console.error('Failed to set max file size:', error)
    }
  }
}

const increaseFileMaxSize = () => {
  const newValue = Math.min(fileMaxSize.value + 50, maxSize)
  handleChange(newValue)
}

const decreaseFileMaxSize = () => {
  const newValue = Math.max(fileMaxSize.value - 50, minSize)
  handleChange(newValue)
}

onMounted(async () => {
  try {
    const saved = await configClient.getSetting('maxFileSize')
    if (saved !== undefined && saved !== null) {
      fileMaxSize.value = saved / 1024 / 1024
    }
  } catch (error) {
    console.error('Failed to load max file size:', error)
  }
})
</script>

<style scoped>
input::-webkit-outer-spin-button,
input::-webkit-inner-spin-button {
  -webkit-appearance: none;
  margin: 0;
}

input[type='number'] {
  -moz-appearance: textfield;
}
</style>
