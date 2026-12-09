<template>
  <section class="flex flex-col gap-3">
    <div class="flex min-h-8 items-center justify-between gap-4">
      <span
        class="flex min-w-0 flex-1 items-center gap-3 text-sm font-medium leading-5"
        :dir="langStore.dir"
      >
        <Icon icon="lucide:file-text" class="size-4 shrink-0 text-muted-foreground" />
        <span class="truncate">{{ t('settings.common.loggingEnabled') }}</span>
      </span>
      <div class="flex shrink-0 items-center gap-3">
        <DcButton
          variant="outline"
          size="sm"
          class="h-7 shrink-0 px-2.5 text-xs"
          :dir="langStore.dir"
          @click="openLogFolder"
        >
          <Icon icon="lucide:external-link" class="size-3.5 text-muted-foreground" />
          <span>{{ t('settings.common.openLogFolder') }}</span>
        </DcButton>
        <Switch
          id="logging-switch"
          :aria-label="t('settings.common.loggingEnabled')"
          :model-value="loggingEnabled"
          @update:model-value="handleLoggingChange"
        />
      </div>
    </div>

    <Dialog v-model:open="isLoggingDialogOpen" @update:open="cancelLoggingChange">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{{ t('settings.common.loggingDialogTitle') }}</DialogTitle>
          <DialogDescription>
            <div class="space-y-2">
              <p>
                {{
                  newLoggingValue
                    ? t('settings.common.loggingEnableDesc')
                    : t('settings.common.loggingDisableDesc')
                }}
              </p>
              <p>{{ t('settings.common.loggingRestartNotice') }}</p>
            </div>
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <DcButton variant="outline" @click="cancelLoggingChange">{{
            t('common.cancel')
          }}</DcButton>
          <DcButton @click="confirmLoggingChange">{{ t('common.confirm') }}</DcButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </section>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import { Switch } from '@shadcn/components/ui/switch'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '@shadcn/components/ui/dialog'
import { createConfigClient } from '@api/ConfigClient'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'
import { useLanguageStore } from '@/stores/language'

const { t } = useI18n()
const configClient = createConfigClient()
const uiSettingsStore = useUiSettingsStore()
const langStore = useLanguageStore()

const loggingEnabled = computed(() => uiSettingsStore.loggingEnabled)
const isLoggingDialogOpen = ref(false)
const newLoggingValue = ref(false)

const handleLoggingChange = (value: boolean) => {
  newLoggingValue.value = value
  isLoggingDialogOpen.value = true
}

const cancelLoggingChange = () => {
  isLoggingDialogOpen.value = false
}

const confirmLoggingChange = () => {
  uiSettingsStore.setLoggingEnabled(newLoggingValue.value)
  isLoggingDialogOpen.value = false
}

const openLogFolder = () => {
  void configClient.openLoggingFolder()
}
</script>
