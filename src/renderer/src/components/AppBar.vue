<template>
  <div
    class="flex flex-row h-9 min-h-9 relative overflow-hidden"
    :class="[!isFullscreened && isMacOS ? '' : ' rounded-t-none']"
    :dir="langStore.dir"
  >
    <div
      class="h-full shrink-0 w-0 flex-1 flex select-none text-center text-sm font-medium flex-row items-center justify-start window-drag-region"
    >
      <div v-if="!isFullscreened && isMacOS" class="shrink-0 w-20 h-full window-drag-region"></div>
      <DcButton
        v-if="showUpdateButton"
        variant="default"
        size="sm"
        class="window-no-drag-region shrink-0 h-5 rounded-md px-2 text-[10px] font-medium shadow-none"
        :class="isMacOS ? 'ml-2' : 'ml-3'"
        :disabled="upgrade.isRestarting"
        @click="handleInstallUpdate"
      >
        {{ upgrade.isRestarting ? t('update.restarting') : t('update.topbarButton') }}
      </DcButton>
      <div class="flex-1"></div>

      <DcButton
        v-if="!isMacOS"
        class="window-no-drag-region shrink-0 w-12 bg-transparent shadow-none rounded-none hover:bg-sidebar-accent text-xs font-medium text-foreground flex items-center justify-center transition-colors motion-reduce:transition-none"
        :tooltip="t('common.minimize')"
        @click="minimizeWindow"
      >
        <MinimizeIcon class="h-3! w-3!" />
      </DcButton>
      <DcButton
        v-if="!isMacOS"
        class="window-no-drag-region shrink-0 w-12 bg-transparent shadow-none rounded-none hover:bg-sidebar-accent text-xs font-medium text-foreground flex items-center justify-center transition-colors motion-reduce:transition-none"
        :tooltip="isMaximized ? t('common.restore') : t('common.maximize')"
        @click="toggleMaximize"
      >
        <MaximizeIcon v-if="!isMaximized" class="h-3! w-3!" />
        <RestoreIcon v-else class="h-3! w-3!" />
      </DcButton>
      <DcButton
        v-if="!isMacOS"
        class="window-no-drag-region shrink-0 w-12 bg-transparent shadow-none rounded-none hover:bg-destructive hover:text-destructive-foreground text-xs font-medium text-foreground flex items-center justify-center transition-colors motion-reduce:transition-none"
        :tooltip="t('common.close')"
        @click="closeWindow"
      >
        <CloseIcon class="h-3! w-3!" />
      </DcButton>
    </div>
    <UpdateTaskCheckDialog
      :open="upgrade.showTaskRunningDialog ?? false"
      @cancel="upgrade.cancelUpdate()"
      @update-now="upgrade.confirmUpdateNow()"
      @update-after-tasks="upgrade.scheduleUpdateAfterTasks()"
    />
  </div>
</template>

<script setup lang="ts">
import { ref, onMounted, onBeforeUnmount, computed } from 'vue'
import MaximizeIcon from './icons/MaximizeIcon.vue'
import RestoreIcon from './icons/RestoreIcon.vue'
import CloseIcon from './icons/CloseIcon.vue'
import MinimizeIcon from './icons/MinimizeIcon.vue'
import { createDeviceClient } from '@api/DeviceClient'
import { createWindowClient } from '@api/WindowClient'
import { DcButton } from '@dc-ui/components/button'
import { useLanguageStore } from '@/stores/language'
import { useI18n } from 'vue-i18n'
import { useUpgradeStore } from '@/stores/upgrade'
import { useRoute } from 'vue-router'
import UpdateTaskCheckDialog from '@/components/ui/UpdateTaskCheckDialog.vue'

const langStore = useLanguageStore()
const windowClient = createWindowClient()
const deviceClient = createDeviceClient()
const upgrade = useUpgradeStore()
const route = useRoute()

const { t } = useI18n()

const isMacOS = ref(false)
const isMaximized = ref(false)
const isFullscreened = ref(false)
const showUpdateButton = computed(
  () => route.name !== 'welcome' && upgrade.shouldShowTopbarInstallButton
)

const minimizeWindow = () => {
  void windowClient.minimizeCurrent()
}

const toggleMaximize = () => {
  void windowClient.toggleMaximizeCurrent()
}

const closeWindow = () => {
  void windowClient.closeCurrent()
}

const handleInstallUpdate = async () => {
  upgrade.checkRunningTasksAndUpdate(() => {
    void upgrade.handleUpdate('auto')
  })
}

onMounted(() => {
  void upgrade.refreshStatus()
  deviceClient.getDeviceInfo().then((deviceInfo) => {
    isMacOS.value = deviceInfo.platform === 'darwin'
  })

  void windowClient.getCurrentState().then((state) => {
    isMaximized.value = state.isMaximized
    isFullscreened.value = state.isFullScreen
  })

  stopWindowStateListener = windowClient.onCurrentStateChanged((payload) => {
    isMaximized.value = payload.isMaximized
    isFullscreened.value = payload.isFullScreen
  })
})

onBeforeUnmount(() => {
  stopWindowStateListener?.()
})

let stopWindowStateListener: (() => void) | null = null
</script>

<style scoped>
.window-drag-region {
  -webkit-app-region: drag;
}

.window-no-drag-region {
  -webkit-app-region: no-drag;
}

button {
  -webkit-app-region: no-drag;
}
</style>
