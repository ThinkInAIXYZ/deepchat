<template>
  <section class="flex flex-col gap-3 border-y border-border py-5">
    <div class="flex items-start gap-4">
      <div class="flex min-w-0 flex-1 items-start gap-3">
        <Icon icon="lucide:shield" class="mt-0.5 size-4 shrink-0 text-muted-foreground" />
        <div class="min-w-0">
          <div :id="privacyModeLabelId" class="text-sm font-medium leading-5">
            {{ t('settings.common.privacyMode') }}
          </div>
          <p :id="privacyModeDescriptionId" class="mt-1 text-xs leading-5 text-muted-foreground">
            {{ t('settings.common.privacyModeDescription') }}
          </p>
        </div>
      </div>
      <Switch
        id="privacy-mode-switch"
        data-testid="privacy-mode-switch"
        :disabled="isUpdatingPrivacyMode"
        :model-value="privacyModeEnabled"
        :aria-labelledby="privacyModeLabelId"
        :aria-describedby="privacyModeDescriptionId"
        @update:model-value="handlePrivacyModeChange"
      />
    </div>

    <ul class="list-disc space-y-1 pl-11 text-xs leading-5 text-muted-foreground">
      <li>{{ t('settings.common.privacyModeAutoUpdate') }}</li>
      <li>{{ t('settings.common.privacyModeProviderDb') }}</li>
      <li>{{ t('settings.common.privacyModeAcpRegistry') }}</li>
      <li>{{ t('settings.common.privacyModeNpmRegistry') }}</li>
    </ul>

    <div class="space-y-1 pl-7 text-xs leading-5 text-muted-foreground">
      <p>{{ t('settings.common.privacyModeManualActions') }}</p>
      <p>{{ t('settings.common.privacyModeIntegrations') }}</p>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { Switch } from '@shadcn/components/ui/switch'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'
import { settingsLeaveGuard } from '../../services/settingsLeaveGuard'

const { t } = useI18n()
const uiSettingsStore = useUiSettingsStore()

const privacyModeEnabled = computed(() => uiSettingsStore.privacyModeEnabled)
const isUpdatingPrivacyMode = ref(false)
const privacyModeLabelId = 'privacy-mode-label'
const privacyModeDescriptionId = 'privacy-mode-desc'

const handlePrivacyModeChange = async (value: boolean) => {
  if (isUpdatingPrivacyMode.value) {
    return
  }

  isUpdatingPrivacyMode.value = true
  try {
    await uiSettingsStore.setPrivacyModeEnabled(value)
    notifyRenderer({
      kind: 'success',
      code: 'settings.privacy.updated',
      title: t('common.saved')
    })
  } catch (error) {
    console.error('[PrivacySettingsSection] Failed to update privacy mode', error)
    notifyRenderer({
      kind: 'error',
      code: 'settings.privacy.updateFailed',
      title: t('common.error.operationFailed')
    })
  } finally {
    isUpdatingPrivacyMode.value = false
  }
}

const leaveGuardLease = settingsLeaveGuard.register({
  id: 'settings-privacy-mode',
  onDiscard: () => undefined
})
const stopLeaveRiskSync = watch(
  isUpdatingPrivacyMode,
  (busy) => leaveGuardLease.setRisk(busy ? 'busy' : 'clean'),
  { immediate: true, flush: 'sync' }
)

onBeforeUnmount(() => {
  stopLeaveRiskSync()
  leaveGuardLease.release()
})
</script>
