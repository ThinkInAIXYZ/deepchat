<template>
  <DcSectionCard data-testid="freefall-permissions-card">
    <template #header>
      <div class="flex flex-wrap items-center gap-2">
        <h3 class="text-sm font-semibold text-foreground">
          {{ t('settings.plugins.freefallPermissions.title') }}
        </h3>
        <span
          v-if="!enabled"
          class="inline-flex items-center rounded-full border border-border px-2 py-0.5 text-[11px] font-medium text-muted-foreground"
        >
          {{ t('settings.plugins.freefallPermissions.checkedAfterEnable') }}
        </span>
        <span
          v-else-if="checking"
          class="inline-flex items-center gap-1.5 rounded-full border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 text-[11px] font-medium text-sky-700 dark:text-sky-300"
        >
          <Icon icon="lucide:loader-circle" class="size-3 animate-spin" />
          {{ t('settings.plugins.freefallPermissions.checking') }}
        </span>
        <span
          v-else-if="snapshot?.error"
          class="inline-flex items-center rounded-full border border-destructive/40 bg-destructive/10 px-2 py-0.5 text-[11px] font-medium text-destructive"
        >
          {{ t('settings.plugins.freefallPermissions.checkFailedBadge') }}
        </span>
        <span
          v-else-if="allGranted"
          class="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium tabular-nums text-emerald-700 dark:text-emerald-400"
        >
          <span class="size-1.5 rounded-full bg-emerald-500" />
          {{ t('settings.plugins.freefallPermissions.allReadyBadge') }}
        </span>
        <span
          v-else-if="snapshot"
          class="inline-flex items-center gap-1.5 rounded-full border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium tabular-nums text-amber-700 dark:text-amber-300"
        >
          <span class="size-1.5 rounded-full bg-amber-500" />
          {{
            t('settings.plugins.freefallPermissions.progressBadge', {
              granted: grantedCount,
              missing: missingCount
            })
          }}
        </span>
      </div>
    </template>

    <template #actions>
      <DcButton
        v-if="enabled && canCheck"
        data-testid="freefall-permissions-recheck"
        size="sm"
        variant="outline"
        icon="lucide:refresh-cw"
        :loading="checking"
        :disabled="checking || busy"
        @click="emit('recheck')"
      >
        {{
          checking
            ? t('settings.plugins.freefallPermissions.checkingButton')
            : t('settings.plugins.freefallPermissions.recheck')
        }}
      </DcButton>
    </template>

    <div
      v-if="enabled && snapshot?.error"
      class="mb-3 rounded-lg border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs text-destructive"
    >
      {{ snapshot.error }}
    </div>

    <div
      v-else-if="enabled && !allGranted && !checking && snapshot"
      class="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
    >
      <div class="flex min-w-0 items-start gap-2">
        <Icon icon="lucide:info" class="mt-0.5 size-3.5 shrink-0 text-foreground/70" />
        <span class="leading-relaxed">{{ helperAttributionHint }}</span>
      </div>
      <DcButton
        v-if="snapshot.hostAppPath || snapshot.helperAppPath"
        data-testid="freefall-reveal-helper"
        size="sm"
        variant="ghost"
        icon="lucide:folder"
        class="h-7 shrink-0 px-2 text-xs"
        :disabled="busy"
        @click="emit('reveal-helper')"
      >
        {{ t('settings.plugins.freefallPermissions.revealInFinder') }}
      </DcButton>
    </div>

    <div class="flex flex-col gap-2">
      <div
        v-for="(item, index) in permissionRows"
        :key="item.key"
        :data-testid="`freefall-permission-row-${item.key}`"
        class="grid grid-cols-[2rem_minmax(0,1fr)_auto_auto] items-center gap-3 rounded-lg border px-3 py-2.5 transition-colors"
        :class="
          item.isCurrentStep
            ? 'border-foreground/25 bg-muted/45'
            : item.state === 'granted'
              ? 'border-border/60 bg-background/60'
              : 'border-border bg-background'
        "
      >
        <div
          class="flex size-8 shrink-0 items-center justify-center rounded-lg border"
          :class="
            item.state === 'granted'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
              : item.isCurrentStep
                ? 'border-primary bg-primary text-primary-foreground'
                : 'border-border bg-muted/50 text-muted-foreground'
          "
        >
          <Icon :icon="item.icon" class="size-4" />
        </div>

        <div class="min-w-0">
          <div class="flex flex-wrap items-center gap-1.5">
            <span class="text-sm font-medium text-foreground">{{ item.name }}</span>
            <span
              v-if="item.isCurrentStep"
              class="rounded bg-primary/10 px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-foreground"
            >
              {{
                t('settings.plugins.freefallPermissions.stepTag', { current: index + 1, total: 3 })
              }}
            </span>
          </div>
          <p class="mt-0.5 text-xs text-muted-foreground">
            {{ item.purpose }}
          </p>
        </div>

        <div class="shrink-0">
          <span
            v-if="!enabled"
            class="inline-flex items-center rounded-full border border-border px-2 py-0.5 text-[11px] text-muted-foreground"
          >
            {{ t('settings.plugins.freefallPermissions.states.pendingEnable') }}
          </span>
          <span
            v-else-if="checking && !snapshot"
            class="inline-flex items-center rounded-full border border-border px-2 py-0.5 text-[11px] text-muted-foreground"
          >
            {{ t('settings.plugins.freefallPermissions.states.checking') }}
          </span>
          <span
            v-else-if="item.state === 'granted'"
            class="inline-flex items-center gap-1 rounded-full border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-400"
          >
            <Icon icon="lucide:check" class="size-3" />
            {{ t('settings.plugins.freefallPermissions.states.granted') }}
          </span>
          <span
            v-else-if="item.state === 'missing'"
            class="inline-flex items-center gap-1.5 rounded-full border border-amber-500/35 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium text-amber-700 dark:text-amber-300"
          >
            <span class="size-1.5 rounded-full bg-amber-500" />
            {{ t('settings.plugins.freefallPermissions.states.missing') }}
          </span>
          <span
            v-else
            class="inline-flex items-center rounded-full border border-border px-2 py-0.5 text-[11px] text-muted-foreground"
          >
            {{ t('settings.plugins.freefallPermissions.states.unknown') }}
          </span>
        </div>

        <div class="flex min-w-[5.25rem] justify-end">
          <span v-if="enabled && item.state === 'granted'" class="text-xs text-muted-foreground">
            {{ t('settings.plugins.freefallPermissions.noActionNeeded') }}
          </span>
          <DcButton
            v-else-if="enabled && canCheck"
            :data-testid="`freefall-open-permission-${item.key}`"
            size="sm"
            :variant="item.isCurrentStep ? 'default' : 'outline'"
            :loading="openingPermission === item.key"
            :disabled="busy || openingPermission !== null"
            @click="emit('open-permission', item.key)"
          >
            <span>{{ t('settings.plugins.freefallPermissions.openSettings') }}</span>
            <Icon icon="lucide:external-link" class="ml-1 size-3" />
          </DcButton>
        </div>
      </div>
    </div>
  </DcSectionCard>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcSectionCard } from '@dc-ui/components/section-card'
import { DcButton } from '@dc-ui/components/button'
import {
  FREEFALL_PERMISSION_ORDER,
  countGrantedFreefallPermissions,
  getFirstMissingFreefallPermission,
  getFreefallPermissionState,
  type FreefallPermissionKey,
  type FreefallPermissionState,
  type FreefallPermissionsSnapshot,
  type MacosAccessibilityTier
} from '@shared/freefallPermissions'

interface Props {
  enabled: boolean
  canCheck: boolean
  checking: boolean
  busy: boolean
  openingPermission: FreefallPermissionKey | null
  snapshot: FreefallPermissionsSnapshot | null
}

const props = defineProps<Props>()

const emit = defineEmits<{
  recheck: []
  'open-permission': [permission: FreefallPermissionKey]
  'reveal-helper': []
}>()

const { t } = useI18n()

const accessibilityTier = computed<MacosAccessibilityTier>(
  () => props.snapshot?.accessibilityTier ?? 'legacy'
)

const targetAppName = computed(() => props.snapshot?.hostAppName || 'DeepChat')

const grantedCount = computed(() =>
  props.snapshot ? countGrantedFreefallPermissions(props.snapshot) : 0
)

const missingCount = computed(() =>
  Math.max(0, FREEFALL_PERMISSION_ORDER.length - grantedCount.value)
)

const allGranted = computed(
  () => Boolean(props.snapshot) && !props.snapshot?.error && grantedCount.value === 3
)

const firstMissingPermission = computed<FreefallPermissionKey | null>(() => {
  if (!props.enabled || !props.snapshot || props.snapshot.error) {
    return null
  }
  return getFirstMissingFreefallPermission(props.snapshot)
})

const helperAttributionHint = computed(() => {
  const params = { appName: targetAppName.value }
  if (accessibilityTier.value === 'protectionOverride') {
    return t('settings.plugins.freefallPermissions.hintProtectionOverride', params)
  }
  if (accessibilityTier.value === 'deviceControl') {
    return t('settings.plugins.freefallPermissions.hintDeviceControl', params)
  }
  return t('settings.plugins.freefallPermissions.hintLegacy', params)
})

function permissionName(key: FreefallPermissionKey): string {
  if (key === 'screen_recording') {
    return t('settings.plugins.freefallPermissions.items.screenRecording.name')
  }
  if (key === 'input_monitoring') {
    return t('settings.plugins.freefallPermissions.items.inputMonitoring.name')
  }
  return t(
    `settings.plugins.freefallPermissions.items.accessibility.names.${accessibilityTier.value}`
  )
}

function permissionPurpose(key: FreefallPermissionKey): string {
  if (key === 'screen_recording') {
    return t('settings.plugins.freefallPermissions.items.screenRecording.purpose')
  }
  if (key === 'input_monitoring') {
    return accessibilityTier.value === 'protectionOverride'
      ? t('settings.plugins.freefallPermissions.items.inputMonitoring.purposeProtectionOverride')
      : t('settings.plugins.freefallPermissions.items.inputMonitoring.purpose')
  }
  return t('settings.plugins.freefallPermissions.items.accessibility.purpose')
}

function permissionIcon(key: FreefallPermissionKey): string {
  if (key === 'screen_recording') return 'lucide:monitor'
  if (key === 'accessibility') return 'lucide:shield-check'
  return 'lucide:keyboard'
}

const permissionRows = computed(() =>
  FREEFALL_PERMISSION_ORDER.map((key) => {
    const state: FreefallPermissionState = props.snapshot
      ? getFreefallPermissionState(props.snapshot, key)
      : 'unknown'
    return {
      key,
      name: permissionName(key),
      purpose: permissionPurpose(key),
      icon: permissionIcon(key),
      state,
      isCurrentStep: firstMissingPermission.value === key
    }
  })
)
</script>
