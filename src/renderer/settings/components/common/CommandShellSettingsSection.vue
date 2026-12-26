<template>
  <section
    v-if="shellSettingsSupported"
    class="flex flex-col gap-2"
    data-testid="command-shell-settings"
  >
    <div class="flex min-h-8 flex-col items-stretch gap-2 sm:flex-row sm:items-center sm:gap-4">
      <span
        class="flex min-w-0 flex-1 items-center gap-3 text-sm font-medium leading-5"
        :dir="langStore.dir"
      >
        <Icon icon="lucide:terminal" class="size-4 shrink-0 text-muted-foreground" />
        <span class="truncate">{{ t('settings.common.commandShell.title') }}</span>
      </span>
      <div class="w-full shrink-0 sm:w-48">
        <Select
          :model-value="config.preference"
          :disabled="loading || saving"
          @update:model-value="updatePreference"
        >
          <SelectTrigger
            data-testid="command-shell-preference"
            class="h-8! w-full border-border text-sm hover:bg-accent"
            :aria-label="t('settings.common.commandShell.title')"
            @mousedown.capture="suppressOverrideBlurForPointerFocus"
            @blur="saveOverride"
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent
            align="end"
            @pointerdown.capture="suppressOverrideBlurForPointerFocus"
            @focusout="saveOverride"
          >
            <SelectItem value="auto">{{ t('settings.common.commandShell.auto') }}</SelectItem>
            <template v-if="isWindows">
              <SelectItem value="windows-powershell">
                {{ t('settings.common.commandShell.windowsPowerShell') }}
              </SelectItem>
              <SelectItem value="powershell-core">
                {{ t('settings.common.commandShell.powerShellCore') }}
              </SelectItem>
              <SelectItem value="cmd">
                {{ t('settings.common.commandShell.commandPrompt') }}
              </SelectItem>
              <SelectItem value="git-bash">
                {{ t('settings.common.commandShell.gitBash') }}
              </SelectItem>
              <SelectItem value="wsl">{{ t('settings.common.commandShell.wsl') }}</SelectItem>
            </template>
            <template v-else>
              <SelectItem value="bash">{{ t('settings.common.commandShell.bash') }}</SelectItem>
              <SelectItem value="zsh">{{ t('settings.common.commandShell.zsh') }}</SelectItem>
              <SelectItem value="fish">{{ t('settings.common.commandShell.fish') }}</SelectItem>
            </template>
          </SelectContent>
        </Select>
      </div>
    </div>

    <template v-if="config.preference === 'git-bash' || editRejectedOverride">
      <div class="flex min-h-8 flex-col items-stretch gap-2 sm:flex-row sm:items-center sm:gap-4">
        <span
          class="flex min-w-0 flex-1 items-center gap-3 text-sm font-medium leading-5"
          :dir="langStore.dir"
        >
          <Icon icon="lucide:file-terminal" class="size-4 shrink-0 text-muted-foreground" />
          <span class="truncate">{{ t('settings.common.commandShell.executable') }}</span>
        </span>
        <div class="flex w-full min-w-0 items-center gap-1.5 sm:ml-auto sm:max-w-[320px]">
          <Input
            v-model="overrideDraft"
            data-testid="command-shell-executable"
            class="h-8 min-w-0 flex-1 text-sm"
            :aria-label="t('settings.common.commandShell.executable')"
            :disabled="loading || saving"
            :placeholder="t('settings.common.commandShell.autoDetect')"
            @blur="saveOverride"
            @keydown.enter="handleOverrideEnter"
          />
          <DcButton
            variant="outline"
            size="icon"
            icon="lucide:folder-open"
            :label="t('settings.common.commandShell.browse')"
            :tooltip="t('settings.common.commandShell.browse')"
            :disabled="loading || saving"
            data-testid="command-shell-browse"
            @mousedown.prevent
            @click="browseForExecutable"
          />
          <DcButton
            v-if="config.gitBashExecutableOverride"
            variant="ghost"
            size="icon"
            icon="lucide:x"
            :label="t('settings.common.commandShell.clearOverride')"
            :tooltip="t('settings.common.commandShell.clearOverride')"
            :disabled="loading || saving"
            data-testid="command-shell-clear"
            @mousedown.prevent
            @click="clearOverride"
          />
        </div>
      </div>
    </template>

    <p v-if="isWsl" class="text-xs text-muted-foreground sm:pl-[220px]">
      {{ t('settings.common.commandShell.wslScope') }}
    </p>
    <template v-if="showStatus">
      <div class="flex min-h-8 items-start gap-3">
        <span class="hidden min-w-[220px] shrink-0 sm:block" />
        <div class="flex w-full min-w-0 items-start gap-2 text-xs sm:ml-auto sm:max-w-[320px]">
          <Icon :icon="statusIcon" class="mt-0.5 size-3.5 shrink-0" :class="statusIconClass" />
          <span class="min-w-0 flex-1 break-words" role="status" data-testid="command-shell-status">
            {{ statusText }}
          </span>
          <DcButton
            variant="ghost"
            size="icon-xs"
            icon="lucide:refresh-cw"
            :icon-class="checking ? 'animate-spin' : undefined"
            :label="t('settings.common.commandShell.refresh')"
            :tooltip="t('settings.common.commandShell.refresh')"
            :disabled="loading || saving || checking"
            data-testid="command-shell-refresh"
            @mousedown.prevent
            @click="refreshFromControls"
          />
        </div>
      </div>
    </template>

    <div
      v-if="operationError"
      role="alert"
      class="break-words text-xs text-destructive sm:pl-[220px]"
    >
      {{ operationError }}
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { createDeviceClient } from '@api/DeviceClient'
import { createSettingsClient } from '@api/SettingsClient'
import { DcButton } from '@dc-ui/components/button'
import { Input } from '@shadcn/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '@shadcn/components/ui/select'
import { useLanguageStore } from '@/stores/language'
import {
  AgentCommandShellPreferenceSchema,
  DEFAULT_AGENT_COMMAND_SHELL_CONFIG,
  type AgentCommandShellConfig
} from '@shared/commandShell'

const { t } = useI18n()
const langStore = useLanguageStore()
const deviceClient = createDeviceClient()
const settingsClient = createSettingsClient()

const isWindows = ref(false)
const shellSettingsSupported = ref(false)
const loading = ref(true)
const saving = ref(false)
const checking = ref(false)
const operationError = ref('')
const config = ref<AgentCommandShellConfig>({ ...DEFAULT_AGENT_COMMAND_SHELL_CONFIG })
const overrideDraft = ref('')
const editRejectedOverride = ref(false)
const isWsl = computed(() => isWindows.value && config.value.preference === 'wsl')
const showStatus = computed(() => isWsl.value || config.value.preference === 'git-bash')
const checks = ref<Awaited<ReturnType<typeof settingsClient.checkCommandShell>> | null>(null)
const available = computed(() =>
  isWsl.value ? checks.value?.wsl?.available : checks.value?.gitBash.available
)
let configRequestId = 0
let availabilityRequestId = 0
let configLoadRequestId = 0
let suppressOverrideBlur = false
let stopCommandShellChanged: (() => void) | null = null
let disposed = false

const statusIcon = computed(() => {
  if (checking.value) return 'lucide:loader-circle'
  return available.value ? 'lucide:circle-check' : 'lucide:circle-alert'
})

const statusIconClass = computed(() => {
  if (checking.value) return 'animate-spin text-muted-foreground'
  return available.value ? 'text-emerald-600' : 'text-destructive'
})

const statusText = computed(() => {
  if (isWsl.value) {
    if (checking.value) return t('settings.common.commandShell.wslChecking')
    const wsl = checks.value?.wsl
    if (!wsl) return t('settings.common.commandShell.wslCheckFailed')
    return wsl.available
      ? t('settings.common.commandShell.wslAvailable', { distribution: wsl.distribution })
      : t('settings.common.commandShell.wslUnavailable')
  }
  if (checking.value) return t('settings.common.commandShell.checking')
  const gitBash = checks.value?.gitBash
  if (!gitBash) return t('settings.common.commandShell.checkFailed')
  if (gitBash.available) {
    return t('settings.common.commandShell.available', {
      path: gitBash.executable
    })
  }
  return t(`settings.common.commandShell.errors.${gitBash.error}`)
})

const applyConfig = (value: AgentCommandShellConfig) => {
  config.value = value
  editRejectedOverride.value = false
  overrideDraft.value = value.gitBashExecutableOverride ?? ''
}

const persistConfig = async (next: AgentCommandShellConfig): Promise<boolean> => {
  const requestId = ++configRequestId
  saving.value = true
  operationError.value = ''
  try {
    const saved = await settingsClient.updateCommandShell(next)
    if (requestId !== configRequestId) return false
    applyConfig(saved)
    return true
  } catch (error) {
    console.error('[CommandShellSettings] Failed to update command shell:', error)
    if (requestId === configRequestId) {
      const reason = error instanceof Error ? error.message : String(error)
      operationError.value = [t('settings.common.commandShell.updateFailed'), reason].join(' ')
      if (
        next.preference === 'wsl' &&
        /wsl|distribution/i.test(reason) &&
        !/choose a Windows shell/i.test(reason)
      ) {
        operationError.value += ' ' + t('settings.common.commandShell.wslUnavailable')
      }
      // Discovery can fail before the user has ever entered a custom path.
      editRejectedOverride.value = next.preference === 'git-bash'
    }
    return false
  } finally {
    if (requestId === configRequestId) saving.value = false
  }
}

const refreshAvailability = async (forceRefresh = false) => {
  const requestId = ++availabilityRequestId
  checking.value = true
  operationError.value = ''
  try {
    const result = await settingsClient.checkCommandShell(forceRefresh)
    if (requestId === availabilityRequestId) checks.value = result
  } catch (error) {
    console.error('[CommandShellSettings] Failed to check command shell:', error)
    if (requestId === availabilityRequestId) {
      checks.value = null
    }
  } finally {
    if (requestId === availabilityRequestId) checking.value = false
  }
}

const handlePublishedConfig = (value: AgentCommandShellConfig) => {
  configLoadRequestId += 1
  configRequestId += 1
  availabilityRequestId += 1
  saving.value = false
  checking.value = false
  operationError.value = ''
  checks.value = null
  applyConfig(value)
  if (showStatus.value) {
    void refreshAvailability()
  }
}

const updatePreference = async (value: unknown) => {
  if (saving.value) return
  const parsed = AgentCommandShellPreferenceSchema.safeParse(value)
  if (!parsed.success) return

  const normalizedOverride = overrideDraft.value.trim()
  const existingOverride = config.value.gitBashExecutableOverride ?? ''
  if (parsed.data === config.value.preference && normalizedOverride === existingOverride) return

  const { gitBashExecutableOverride: _existing, ...baseConfig } = config.value
  const saved = await persistConfig({
    ...baseConfig,
    preference: parsed.data,
    ...(normalizedOverride ? { gitBashExecutableOverride: normalizedOverride } : {})
  })
  if (!saved) return
  availabilityRequestId += 1
  checks.value = null
  checking.value = false
  if (showStatus.value) await refreshAvailability()
}

const suppressOverrideBlurForPointerFocus = () => {
  suppressOverrideBlur = true
  queueMicrotask(() => {
    suppressOverrideBlur = false
  })
}

const isPreferenceFocusTarget = (target: EventTarget | null): boolean =>
  target instanceof Element &&
  Boolean(target.closest('[data-slot="select-trigger"], [data-slot="select-content"]'))

const saveOverride = async (event?: FocusEvent) => {
  if (event && isPreferenceFocusTarget(event.relatedTarget)) return
  if (saving.value || suppressOverrideBlur) return
  const normalized = overrideDraft.value.trim()
  if (normalized === (config.value.gitBashExecutableOverride ?? '')) {
    overrideDraft.value = normalized
    return
  }

  const { gitBashExecutableOverride: _existing, ...baseConfig } = config.value
  const saved = await persistConfig({
    ...baseConfig,
    preference: 'git-bash',
    ...(normalized ? { gitBashExecutableOverride: normalized } : {})
  })
  if (!saved) {
    overrideDraft.value = config.value.gitBashExecutableOverride ?? ''
    return
  }
  availabilityRequestId += 1
  checks.value = null
  // Saving already clears Git Bash's validation cache.
  await refreshAvailability()
}

const handleOverrideEnter = (event: KeyboardEvent) => {
  if (event.isComposing || event.keyCode === 229) return
  event.preventDefault()
  void saveOverride()
}

const refreshFromControls = async () => {
  if (saving.value || checking.value) return
  const normalized = overrideDraft.value.trim()
  if (normalized !== (config.value.gitBashExecutableOverride ?? '')) {
    await saveOverride()
    return
  }
  overrideDraft.value = normalized
  await refreshAvailability(true)
}

const browseForExecutable = async () => {
  if (saving.value) return
  operationError.value = ''
  try {
    const result = await deviceClient.selectFiles({
      filters: [{ name: 'Git Bash', extensions: ['exe'] }],
      multiple: false
    })
    if (result.canceled || !result.filePaths[0]) return
    overrideDraft.value = result.filePaths[0]
    await saveOverride()
  } catch (error) {
    console.error('[CommandShellSettings] Failed to select Git Bash:', error)
    operationError.value = t('settings.common.commandShell.browseFailed')
  }
}

const clearOverride = async () => {
  if (saving.value) return
  overrideDraft.value = ''
  await saveOverride()
}

onMounted(async () => {
  stopCommandShellChanged = settingsClient.onCommandShellChanged(({ config: publishedConfig }) => {
    if (!disposed) handlePublishedConfig(publishedConfig)
  })
  let shouldCheckAvailability = false
  let currentConfigLoadRequestId: number | null = null
  try {
    const deviceInfo = await deviceClient.getDeviceInfo()
    if (disposed) return
    isWindows.value = deviceInfo.platform === 'win32'
    shellSettingsSupported.value = ['darwin', 'linux', 'win32'].includes(deviceInfo.platform)
    if (!shellSettingsSupported.value) return

    currentConfigLoadRequestId = ++configLoadRequestId
    const savedConfig = await settingsClient.getCommandShell()
    if (disposed || currentConfigLoadRequestId !== configLoadRequestId) return
    applyConfig(savedConfig)
    shouldCheckAvailability = showStatus.value
  } catch (error) {
    if (
      disposed ||
      (currentConfigLoadRequestId !== null && currentConfigLoadRequestId !== configLoadRequestId)
    ) {
      return
    }
    console.error('[CommandShellSettings] Failed to load command shell settings:', error)
    operationError.value = t('settings.common.commandShell.loadFailed')
  } finally {
    loading.value = false
  }
  if (shouldCheckAvailability) await refreshAvailability()
})

onBeforeUnmount(() => {
  disposed = true
  configLoadRequestId += 1
  configRequestId += 1
  availabilityRequestId += 1
  stopCommandShellChanged?.()
  stopCommandShellChanged = null
})
</script>
