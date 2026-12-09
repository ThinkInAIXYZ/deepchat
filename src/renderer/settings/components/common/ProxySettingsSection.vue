<template>
  <section class="flex flex-col gap-3">
    <div class="flex min-h-8 items-center gap-4">
      <span
        class="flex min-w-0 flex-1 items-center gap-3 text-sm font-medium leading-5"
        :dir="langStore.dir"
      >
        <Icon icon="lucide:globe" class="size-4 shrink-0 text-muted-foreground" />
        <span class="truncate">{{ t('settings.common.proxyMode') }}</span>
      </span>
      <div class="w-48 shrink-0">
        <Select v-model="selectedProxyMode">
          <SelectTrigger
            :aria-label="t('settings.common.proxyMode')"
            class="h-8! w-full text-sm border-border hover:bg-accent"
          >
            <SelectValue :placeholder="t('settings.common.proxyModeSelect')" />
          </SelectTrigger>
          <SelectContent align="end">
            <SelectItem v-for="mode in proxyModes" :key="mode.value" :value="mode.value">
              {{ mode.label }}
            </SelectItem>
          </SelectContent>
        </Select>
      </div>
    </div>

    <div v-if="selectedProxyMode === 'custom'" class="flex flex-col gap-1.5">
      <div class="flex min-h-8 items-center gap-4">
        <span
          class="flex min-w-0 flex-1 items-center gap-3 text-sm font-medium leading-5"
          :dir="langStore.dir"
        >
          <Icon icon="lucide:link" class="size-4 shrink-0 text-muted-foreground" />
          <span class="truncate">{{ t('settings.common.customProxyUrl') }}</span>
        </span>
        <div class="w-full max-w-[320px] shrink-0">
          <Input
            v-model="customProxyUrl"
            :aria-label="t('settings.common.customProxyUrl')"
            :placeholder="t('settings.common.customProxyUrlPlaceholder')"
            :class="{ 'border-destructive': showUrlError }"
            :aria-invalid="showUrlError"
            @input="validateProxyUrl"
            @blur="validateProxyUrl"
          />
        </div>
      </div>
      <div v-if="showUrlError" role="alert" class="pl-7 text-xs text-destructive">
        {{ t('settings.common.invalidProxyUrl') }}
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { createConfigClient } from '@api/ConfigClient'
import { Input } from '@shadcn/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@shadcn/components/ui/select'
import { useLanguageStore } from '@/stores/language'

const { t } = useI18n()
const configClient = createConfigClient()
const langStore = useLanguageStore()

type ProxyMode = Awaited<ReturnType<typeof configClient.getProxyMode>>

const selectedProxyMode = ref<ProxyMode>('system')
const customProxyUrl = ref('')
const showUrlError = ref(false)

const proxyModes: Array<{ value: ProxyMode; label: string }> = [
  { value: 'system', label: t('settings.common.proxyModeSystem') },
  { value: 'none', label: t('settings.common.proxyModeNone') },
  { value: 'custom', label: t('settings.common.proxyModeCustom') }
]

let proxyUrlDebounceTimer: number | null = null

const validateProxyUrl = () => {
  if (!customProxyUrl.value.trim()) {
    showUrlError.value = false
    return
  }

  const urlPattern =
    /^(http|https):\/\/(?:([^:@/]+)(?::([^@/]*))?@)?([a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?\.)+[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?(:[0-9]+)?(\/[^\s]*)?$/

  const isValid = urlPattern.test(customProxyUrl.value)

  showUrlError.value = !isValid

  if (isValid || !customProxyUrl.value.trim()) {
    void configClient.setCustomProxyUrl(customProxyUrl.value)
  }
}

watch(customProxyUrl, () => {
  if (proxyUrlDebounceTimer !== null) {
    clearTimeout(proxyUrlDebounceTimer)
  }
  proxyUrlDebounceTimer = window.setTimeout(() => {
    validateProxyUrl()
  }, 300)
})

watch(selectedProxyMode, (newValue) => {
  void configClient.setProxyMode(newValue)
})

onMounted(async () => {
  const settings = await configClient.getProxySettings()
  selectedProxyMode.value = settings.mode
  customProxyUrl.value = settings.customProxyUrl
  if (selectedProxyMode.value === 'custom' && customProxyUrl.value) {
    validateProxyUrl()
  }
})
</script>
