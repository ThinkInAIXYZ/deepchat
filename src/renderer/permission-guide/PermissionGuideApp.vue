<template>
  <div class="flex h-full w-full flex-col overflow-hidden bg-card text-foreground select-none">
    <header
      class="flex h-[42px] shrink-0 items-center justify-between gap-2 border-b border-border bg-muted/40 pl-3.5 pr-2.5"
      style="-webkit-app-region: drag"
    >
      <div class="flex min-w-0 items-center gap-2">
        <span
          class="flex size-[22px] shrink-0 items-center justify-center rounded-md border border-border bg-card text-foreground"
        >
          <Icon icon="lucide:laptop-minimal-check" class="size-3.5" />
        </span>
        <span class="truncate text-[13px] font-semibold text-foreground">
          {{ t('settings.plugins.freefallPermissions.guide.title') }}
        </span>
        <span
          data-testid="guide-progress-badge"
          class="inline-flex shrink-0 items-center rounded-full border px-2 py-0.5 text-[11px] font-medium tabular-nums"
          :class="
            allGranted
              ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
              : 'border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300'
          "
        >
          {{ grantedCount }}/3
        </span>
      </div>
      <div
        class="flex shrink-0 items-center gap-1 text-muted-foreground"
        style="-webkit-app-region: no-drag"
      >
        <Icon icon="lucide:grip-horizontal" class="size-3.5 opacity-70" />
        <button
          type="button"
          data-testid="guide-close-btn"
          class="inline-flex size-[26px] items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          :aria-label="t('settings.plugins.freefallPermissions.guide.closeAriaLabel')"
          @click="closeGuide"
        >
          <Icon icon="lucide:x" class="size-3.5" />
        </button>
      </div>
    </header>

    <nav
      class="grid shrink-0 grid-cols-3 gap-1 border-b border-border/70 bg-card px-3 py-2"
      :aria-label="t('settings.plugins.freefallPermissions.guide.switchAriaLabel')"
    >
      <button
        v-for="tab in permissionDefs"
        :key="tab.key"
        type="button"
        :data-testid="`guide-tab-${tab.key}`"
        class="inline-flex h-[30px] items-center justify-center gap-1.5 overflow-hidden rounded-md border px-1.5 text-xs font-medium whitespace-nowrap transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        :class="
          !showDoneView && activeTab === tab.key
            ? 'border-border bg-muted font-semibold text-foreground'
            : 'border-transparent text-muted-foreground hover:bg-muted/70 hover:text-foreground'
        "
        :aria-current="!showDoneView && activeTab === tab.key ? 'step' : undefined"
        @click="selectTab(tab.key)"
      >
        <Icon
          v-if="tab.granted"
          icon="lucide:check"
          class="size-3 shrink-0 text-emerald-600 dark:text-emerald-400"
        />
        <span v-else class="size-1.5 shrink-0 rounded-full bg-amber-500" />
        <span class="truncate">{{ tab.shortName }}</span>
      </button>
    </nav>

    <main class="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3.5">
      <div v-if="showDoneView" data-testid="guide-done-view" class="flex flex-col gap-3 py-1">
        <div
          class="flex items-start gap-2.5 rounded-lg border border-emerald-500/35 bg-emerald-500/10 p-3 text-emerald-700 dark:text-emerald-400"
        >
          <Icon icon="lucide:circle-check" class="mt-0.5 size-5 shrink-0" />
          <div class="min-w-0">
            <strong class="block text-sm font-semibold">
              {{ t('settings.plugins.freefallPermissions.guide.doneTitle') }}
            </strong>
            <span class="mt-0.5 block text-xs opacity-90">
              {{ t('settings.plugins.freefallPermissions.guide.doneDescription') }}
            </span>
          </div>
        </div>

        <div class="flex flex-col gap-1.5">
          <div
            v-for="item in permissionDefs"
            :key="item.key"
            class="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-muted/35 px-2.5 py-2 text-xs"
          >
            <div class="flex min-w-0 items-center gap-2 font-medium text-foreground">
              <Icon :icon="item.icon" class="size-3.5 shrink-0 text-muted-foreground" />
              <span class="truncate">{{ item.fullName }}</span>
            </div>
            <span
              class="inline-flex shrink-0 items-center gap-1 rounded-full border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-400"
            >
              <Icon icon="lucide:check" class="size-3" />
              {{ t('settings.plugins.freefallPermissions.states.granted') }}
            </span>
          </div>
        </div>
      </div>

      <template v-else>
        <div class="flex items-center justify-between gap-2">
          <div class="flex min-w-0 items-center gap-2">
            <span
              class="flex size-7 shrink-0 items-center justify-center rounded-md"
              :class="
                currentDef.granted
                  ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-400'
                  : 'bg-primary text-primary-foreground'
              "
            >
              <Icon :icon="currentDef.icon" class="size-4" />
            </span>
            <h2 class="truncate text-sm font-semibold text-foreground">
              {{ currentDef.fullName }}
            </h2>
          </div>
          <span
            class="inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium"
            :class="
              currentDef.granted
                ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
                : 'border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300'
            "
          >
            <Icon v-if="currentDef.granted" icon="lucide:check" class="size-3" />
            <span v-else class="size-1.5 rounded-full bg-amber-500" />
            {{
              currentDef.granted
                ? t('settings.plugins.freefallPermissions.states.granted')
                : t('settings.plugins.freefallPermissions.states.missing')
            }}
          </span>
        </div>

        <div
          class="flex flex-wrap items-center gap-1 rounded-md border border-border bg-muted/40 px-2.5 py-1.5 text-[11.5px] leading-snug text-muted-foreground"
          :aria-label="t('settings.plugins.freefallPermissions.guide.pathAriaLabel')"
        >
          <span>{{ t('settings.plugins.freefallPermissions.guide.systemSettings') }}</span>
          <Icon icon="lucide:chevron-right" class="size-3 shrink-0" />
          <span>{{ t('settings.plugins.freefallPermissions.guide.privacyAndSecurity') }}</span>
          <Icon icon="lucide:chevron-right" class="size-3 shrink-0" />
          <strong class="font-semibold text-foreground">{{ currentDef.fullName }}</strong>
        </div>

        <ol class="m-0 flex list-none flex-col gap-2.5 p-0">
          <li
            v-for="(step, idx) in currentDef.steps"
            :key="`${currentDef.key}-${idx}`"
            class="grid grid-cols-[20px_minmax(0,1fr)] items-start gap-2.5 text-[12.5px] leading-relaxed text-foreground"
          >
            <span
              class="mt-0.5 flex size-5 items-center justify-center rounded-full border border-border bg-muted text-[11px] font-semibold tabular-nums text-foreground"
            >
              {{ idx + 1 }}
            </span>
            <span class="select-text">{{ step }}</span>
          </li>
        </ol>

        <div
          v-if="currentDef.note"
          :data-testid="currentDef.note.tone === 'warning' ? 'guide-avoid-note' : 'guide-info-note'"
          class="flex items-start gap-2 rounded-md border px-2.5 py-2 text-xs leading-relaxed"
          :class="
            currentDef.note.tone === 'warning'
              ? 'border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300'
              : 'border-border bg-muted/45 text-muted-foreground'
          "
        >
          <Icon icon="lucide:info" class="mt-0.5 size-3.5 shrink-0" />
          <span>{{ currentDef.note.text }}</span>
        </div>

        <div
          class="mt-auto flex items-center justify-between gap-2 border-t border-border/70 pt-2.5 text-xs text-muted-foreground"
        >
          <span class="truncate">
            {{
              t('settings.plugins.freefallPermissions.guide.finderPrompt', {
                appName: targetAppName
              })
            }}
          </span>
          <DcButton
            data-testid="guide-reveal-helper-btn"
            size="sm"
            variant="ghost"
            icon="lucide:folder"
            class="h-6 shrink-0 px-2 text-xs"
            :disabled="busy"
            @click="revealHelper"
          >
            {{ t('settings.plugins.freefallPermissions.revealInFinder') }}
          </DcButton>
        </div>
      </template>
    </main>

    <div
      v-if="feedback"
      data-testid="guide-feedback"
      role="status"
      class="flex shrink-0 items-center gap-1.5 border-t border-border/70 px-3.5 py-1.5 text-[11.5px]"
      :class="
        feedback.tone === 'success'
          ? 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
          : feedback.tone === 'warning'
            ? 'bg-amber-500/10 text-amber-700 dark:text-amber-300'
            : 'bg-destructive/10 text-destructive'
      "
    >
      <Icon
        :icon="
          feedback.tone === 'success'
            ? 'lucide:circle-check'
            : feedback.tone === 'warning'
              ? 'lucide:info'
              : 'lucide:alert-circle'
        "
        class="size-3.5 shrink-0"
      />
      <span class="truncate">{{ feedback.message }}</span>
    </div>

    <footer
      class="flex shrink-0 items-center gap-2 border-t border-border bg-muted/40 px-3.5 py-2.5"
      :class="showDoneView ? 'justify-end' : 'justify-between'"
    >
      <DcButton
        v-if="showDoneView"
        data-testid="guide-return-btn"
        size="sm"
        @click="returnToDeepChat"
      >
        <span>{{ t('settings.plugins.freefallPermissions.guide.returnToApp') }}</span>
        <Icon icon="lucide:arrow-right" class="ml-1 size-3.5" />
      </DcButton>
      <template v-else>
        <DcButton
          data-testid="guide-open-settings-btn"
          size="sm"
          variant="outline"
          :loading="openingSettings"
          :disabled="busy"
          @click="openCurrentSettings"
        >
          <span>{{ t('settings.plugins.freefallPermissions.guide.openThisSettings') }}</span>
          <Icon icon="lucide:external-link" class="ml-1 size-3" />
        </DcButton>
        <DcButton
          data-testid="guide-recheck-btn"
          size="sm"
          icon="lucide:refresh-cw"
          :loading="checking"
          :disabled="busy"
          @click="recheckPermissions"
        >
          {{
            checking
              ? t('settings.plugins.freefallPermissions.checkingButton')
              : t('settings.plugins.freefallPermissions.guide.verifyEnabled')
          }}
        </DcButton>
      </template>
    </footer>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcButton } from '@dc-ui/components/button'
import {
  FREEFALL_PERMISSION_ORDER,
  countGrantedFreefallPermissions,
  getFirstMissingFreefallPermission,
  getFreefallPermissionState,
  type FreefallPermissionGuideState,
  type FreefallPermissionKey,
  type FreefallPermissionsSnapshot,
  type MacosAccessibilityTier
} from '@shared/freefallPermissions'

type FeedbackState = {
  tone: 'success' | 'warning' | 'error'
  message: string
}

const { t } = useI18n()

const activeTab = ref<FreefallPermissionKey>('screen_recording')
const snapshot = ref<FreefallPermissionsSnapshot>({
  platform: 'darwin',
  accessibilityTier: 'legacy',
  accessibility: 'unknown',
  screenRecording: 'unknown',
  inputMonitoring: 'unknown'
})
const checking = ref(false)
const openingSettings = ref(false)
const feedback = ref<FeedbackState | null>(null)
const inspectTabWhileDone = ref(false)

let unsubscribeState: (() => void) | undefined

const busy = computed(() => checking.value || openingSettings.value)
const accessibilityTier = computed<MacosAccessibilityTier>(
  () => snapshot.value.accessibilityTier ?? 'legacy'
)
const targetAppName = computed(() => snapshot.value.hostAppName || 'DeepChat')
const grantedCount = computed(() => countGrantedFreefallPermissions(snapshot.value))
const allGranted = computed(() => !snapshot.value.error && grantedCount.value === 3)
const showDoneView = computed(() => allGranted.value && !inspectTabWhileDone.value)

function getPermissionMeta(key: FreefallPermissionKey) {
  const params = { appName: targetAppName.value }
  if (key === 'screen_recording') {
    return {
      key,
      shortName: t('settings.plugins.freefallPermissions.items.screenRecording.shortName'),
      fullName: t('settings.plugins.freefallPermissions.items.screenRecording.name'),
      icon: 'lucide:monitor',
      steps: [
        t('settings.plugins.freefallPermissions.guide.steps.screenRecording.step1', params),
        t('settings.plugins.freefallPermissions.guide.steps.screenRecording.step2', params)
      ],
      note: null
    }
  }
  if (key === 'input_monitoring') {
    return {
      key,
      shortName: t('settings.plugins.freefallPermissions.items.inputMonitoring.shortName'),
      fullName: t('settings.plugins.freefallPermissions.items.inputMonitoring.name'),
      icon: 'lucide:keyboard',
      steps: [
        t('settings.plugins.freefallPermissions.guide.steps.inputMonitoring.step1', params),
        t('settings.plugins.freefallPermissions.guide.steps.inputMonitoring.step2', params)
      ],
      note:
        accessibilityTier.value === 'protectionOverride'
          ? {
              tone: 'info' as const,
              text: t('settings.plugins.freefallPermissions.guide.inputAutoGranted273')
            }
          : null
    }
  }
  const tier = accessibilityTier.value
  const steps =
    tier === 'protectionOverride'
      ? [
          t(
            'settings.plugins.freefallPermissions.guide.steps.accessibility.protectionOverride.step1',
            params
          ),
          t(
            'settings.plugins.freefallPermissions.guide.steps.accessibility.protectionOverride.step2',
            params
          ),
          t(
            'settings.plugins.freefallPermissions.guide.steps.accessibility.protectionOverride.step3',
            params
          )
        ]
      : [
          t(`settings.plugins.freefallPermissions.guide.steps.accessibility.${tier}.step1`, params),
          t(`settings.plugins.freefallPermissions.guide.steps.accessibility.${tier}.step2`, params)
        ]
  return {
    key,
    shortName: t(`settings.plugins.freefallPermissions.items.accessibility.shortNames.${tier}`),
    fullName: t(`settings.plugins.freefallPermissions.items.accessibility.names.${tier}`),
    icon: 'lucide:shield-check',
    steps,
    note:
      tier === 'protectionOverride'
        ? {
            tone: 'warning' as const,
            text: t('settings.plugins.freefallPermissions.guide.avoidAccessibility273')
          }
        : null
  }
}

const permissionDefs = computed(() =>
  FREEFALL_PERMISSION_ORDER.map((key) => ({
    ...getPermissionMeta(key),
    granted: getFreefallPermissionState(snapshot.value, key) === 'granted'
  }))
)

const currentDef = computed(
  () => permissionDefs.value.find((item) => item.key === activeTab.value) ?? permissionDefs.value[0]
)

function applyIncomingState(nextState: FreefallPermissionGuideState, initial = false): void {
  snapshot.value = { ...nextState.snapshot }
  if (initial || nextState.focusPermission !== false) {
    activeTab.value = nextState.activePermission
    inspectTabWhileDone.value = false
  }
}

function selectTab(key: FreefallPermissionKey): void {
  activeTab.value = key
  feedback.value = null
  if (allGranted.value) {
    inspectTabWhileDone.value = true
  }
}

async function openCurrentSettings(): Promise<void> {
  if (busy.value) {
    return
  }
  openingSettings.value = true
  feedback.value = null
  try {
    await window.freefallPermissionGuide.openSystemSettings(activeTab.value)
  } catch (error) {
    feedback.value = {
      tone: 'error',
      message: error instanceof Error ? error.message : t('settings.plugins.actionFailed')
    }
  } finally {
    openingSettings.value = false
  }
}

async function recheckPermissions(): Promise<void> {
  if (busy.value) {
    return
  }
  const checkedKey = activeTab.value
  const checkedName = currentDef.value.fullName
  checking.value = true
  feedback.value = null
  try {
    const nextSnapshot = await window.freefallPermissionGuide.checkPermissions()
    if (!nextSnapshot) {
      throw new Error(t('settings.plugins.actionFailed'))
    }
    snapshot.value = { ...nextSnapshot }
    if (nextSnapshot.error) {
      feedback.value = { tone: 'error', message: nextSnapshot.error }
      return
    }
    const nextMissing = getFirstMissingFreefallPermission(nextSnapshot)
    if (!nextMissing) {
      inspectTabWhileDone.value = false
      feedback.value = {
        tone: 'success',
        message: t('settings.plugins.freefallPermissions.guide.feedbackAllReady')
      }
      return
    }
    if (getFreefallPermissionState(nextSnapshot, checkedKey) === 'granted') {
      activeTab.value = nextMissing
      feedback.value = {
        tone: 'success',
        message: t('settings.plugins.freefallPermissions.guide.feedbackGrantedNext', {
          name: checkedName
        })
      }
    } else {
      feedback.value = {
        tone: 'warning',
        message: t('settings.plugins.freefallPermissions.guide.feedbackStillMissing', {
          name: checkedName,
          appName: targetAppName.value
        })
      }
    }
  } catch (error) {
    feedback.value = {
      tone: 'error',
      message: error instanceof Error ? error.message : t('settings.plugins.actionFailed')
    }
  } finally {
    checking.value = false
  }
}

async function revealHelper(): Promise<void> {
  feedback.value = null
  try {
    await window.freefallPermissionGuide.revealHelper()
  } catch (error) {
    feedback.value = {
      tone: 'error',
      message: error instanceof Error ? error.message : t('settings.plugins.actionFailed')
    }
  }
}

async function returnToDeepChat(): Promise<void> {
  await window.freefallPermissionGuide.returnToApp()
}

async function closeGuide(): Promise<void> {
  await window.freefallPermissionGuide.close()
}

onMounted(async () => {
  unsubscribeState = window.freefallPermissionGuide.onStateUpdated((nextState) => {
    applyIncomingState(nextState)
  })
  const initialState = await window.freefallPermissionGuide.getState()
  if (initialState) {
    applyIncomingState(initialState, true)
  }
})

onBeforeUnmount(() => {
  unsubscribeState?.()
  unsubscribeState = undefined
})
</script>
