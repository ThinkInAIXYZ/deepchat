<template>
  <ScrollArea v-if="remoteChannel" class="h-full w-full">
    <div class="mx-auto flex w-full max-w-4xl flex-col gap-6 px-6 py-8">
      <div class="flex items-center gap-2">
        <DcButton variant="ghost" size="sm" @click="router.push({ name: 'plugins' })">
          <Icon icon="lucide:arrow-left" class="mr-2 size-4" />
          {{ t('common.back') }}
        </DcButton>
      </div>

      <div v-if="remoteLoading" class="space-y-3">
        <div class="h-8 w-56 animate-pulse rounded bg-muted"></div>
        <div class="h-24 animate-pulse rounded-lg bg-muted/60"></div>
      </div>

      <div
        v-else-if="remoteErrorMessage"
        class="rounded-lg border border-destructive/40 px-3 py-2 text-sm text-destructive"
      >
        {{ remoteErrorMessage }}
      </div>

      <template v-else>
        <header
          class="flex flex-col gap-4 border-b border-border/70 pb-5 sm:flex-row sm:items-start sm:justify-between"
        >
          <div class="min-w-0 space-y-2">
            <div class="flex min-w-0 items-center gap-3">
              <div
                class="flex size-12 shrink-0 items-center justify-center rounded-xl border bg-muted/40"
              >
                <Icon :icon="remoteIcon" class="size-6" :class="remoteIconClass" />
              </div>
              <div class="min-w-0">
                <h1 class="truncate text-2xl font-semibold tracking-normal">
                  {{ remoteTitle }}
                </h1>
                <p class="truncate text-sm text-muted-foreground">
                  {{ remoteDescription }}
                </p>
              </div>
            </div>
            <div class="flex flex-wrap gap-2 text-xs">
              <span
                class="rounded-full border px-2 py-1"
                :class="
                  remoteEnabled
                    ? 'border-emerald-500/40 text-emerald-600'
                    : 'border-border text-muted-foreground'
                "
              >
                {{
                  remoteEnabled
                    ? t('settings.plugins.status.enabled')
                    : t('settings.plugins.status.disabled')
                }}
              </span>
              <span v-if="remoteStatus" class="rounded-full border border-border px-2 py-1">
                {{ t(`chat.sidebar.remoteControlStatus.${remoteStatus.state}`) }}
              </span>
            </div>
          </div>

          <div class="flex shrink-0 flex-wrap gap-2">
            <DcButton
              v-if="!remoteEnabled"
              :disabled="pending"
              size="sm"
              @click="enableRemotePlugin"
            >
              <Icon icon="lucide:power" class="mr-2 size-4" />
              {{ t('settings.plugins.enable') }}
            </DcButton>
            <DcButton
              v-if="remoteEnabled"
              :disabled="pending"
              size="sm"
              variant="outline"
              @click="disableRemotePlugin"
            >
              <Icon icon="lucide:power-off" class="mr-2 size-4" />
              {{ t('settings.plugins.disable') }}
            </DcButton>
          </div>
        </header>

        <div
          v-if="errorMessage"
          class="rounded-lg border border-destructive/40 px-3 py-2 text-sm text-destructive"
        >
          {{ errorMessage }}
        </div>

        <RemoteSettings
          :key="`${remoteChannel}:${remoteSettingsVersion}`"
          :channel="remoteChannel"
          embedded
          hide-channel-toggle
          hide-header
          single-channel
        />
      </template>
    </div>
  </ScrollArea>

  <ScrollArea v-else class="h-full w-full">
    <div class="mx-auto flex w-full max-w-4xl flex-col gap-6 px-6 py-8">
      <div class="flex items-center gap-2">
        <DcButton variant="ghost" size="sm" @click="router.push({ name: 'plugins' })">
          <Icon icon="lucide:arrow-left" class="mr-2 size-4" />
          {{ t('common.back') }}
        </DcButton>
      </div>

      <div v-if="loading" class="space-y-3">
        <div class="h-8 w-56 animate-pulse rounded bg-muted"></div>
        <div class="h-24 animate-pulse rounded-lg bg-muted/60"></div>
      </div>

      <div
        v-else-if="!plugin"
        class="rounded-lg border border-dashed border-border p-8 text-center text-sm text-muted-foreground"
      >
        {{ t('settings.pluginsHub.pluginNotFound') }}
      </div>

      <template v-else>
        <header
          class="flex flex-col gap-4 border-b border-border/70 pb-5 sm:flex-row sm:items-start sm:justify-between"
        >
          <div class="min-w-0 space-y-2">
            <div class="flex min-w-0 items-center gap-3">
              <div
                class="flex size-12 shrink-0 items-center justify-center rounded-xl border bg-muted/40"
              >
                <img
                  v-if="isNowledgePlugin"
                  :src="nowledgeMemIcon"
                  alt=""
                  class="size-10 object-contain"
                />
                <Icon v-else :icon="pluginIcon" class="size-6" :class="pluginIconClass" />
              </div>
              <div class="min-w-0">
                <h1 class="truncate text-2xl font-semibold tracking-normal">{{ pluginTitle }}</h1>
                <p class="text-sm text-muted-foreground" :class="{ truncate: !isNowledgePlugin }">
                  {{ pluginDescription }}
                </p>
              </div>
            </div>
            <div class="flex flex-wrap gap-2 text-xs">
              <span class="rounded-full border border-border px-2 py-1">{{ plugin.version }}</span>
              <span
                class="rounded-full border px-2 py-1"
                :class="
                  plugin.enabled
                    ? 'border-emerald-500/40 text-emerald-600'
                    : 'border-border text-muted-foreground'
                "
              >
                {{
                  plugin.enabled
                    ? t('settings.plugins.status.enabled')
                    : t('settings.plugins.status.disabled')
                }}
              </span>
            </div>
          </div>

          <div class="flex shrink-0 flex-wrap gap-2">
            <DcButton
              v-if="!plugin.enabled"
              :disabled="pending || openingPermission !== null"
              size="sm"
              @click="enablePlugin"
            >
              <Icon icon="lucide:power" class="mr-2 size-4" />
              {{ t('settings.plugins.enable') }}
            </DcButton>
            <DcButton
              v-if="plugin.enabled"
              :disabled="pending || openingPermission !== null"
              size="sm"
              variant="outline"
              @click="disablePlugin"
            >
              <Icon icon="lucide:power-off" class="mr-2 size-4" />
              {{ t('settings.plugins.disable') }}
            </DcButton>
          </div>
        </header>

        <div
          v-if="errorMessage"
          class="rounded-lg border border-destructive/40 px-3 py-2 text-sm text-destructive"
        >
          {{ errorMessage }}
        </div>

        <Alert v-if="plugin.activationError" variant="destructive">
          <Icon icon="lucide:shield-alert" />
          <AlertTitle>{{ t('settings.plugins.runtimeStates.error') }}</AlertTitle>
          <AlertDescription class="break-all">{{ plugin.activationError }}</AlertDescription>
        </Alert>

        <Alert v-else-if="runtimeIntegrityError" variant="destructive">
          <Icon icon="lucide:shield-alert" />
          <AlertTitle>{{ t('settings.plugins.runtimeStates.error') }}</AlertTitle>
          <AlertDescription class="break-all">{{ runtimeIntegrityError }}</AlertDescription>
        </Alert>

        <Alert v-else-if="runtimeQuarantined" variant="destructive">
          <Icon icon="lucide:shield-alert" />
          <AlertTitle>{{ t('settings.plugins.runtimeStates.quarantined') }}</AlertTitle>
          <AlertDescription>
            {{ t('settings.plugins.quarantineDescription') }}
          </AlertDescription>
        </Alert>

        <UserPluginDetails v-if="plugin.userPlugin" :key="plugin.id" :plugin="plugin" />

        <NowledgeMemSettings v-else-if="isNowledgePlugin" @saved="loadPlugin" />

        <template v-else>
          <FreefallPermissionsCard
            v-if="isFreefallPlugin"
            :enabled="plugin.enabled"
            :can-check="canCheckFreefallPermissions"
            :checking="permissionsChecking"
            :busy="pending"
            :opening-permission="openingPermission"
            :snapshot="freefallPermissions"
            @recheck="checkFreefallPermissions({ fresh: true })"
            @open-permission="openFreefallPermissionGuide"
            @reveal-helper="revealFreefallHelper"
          />

          <DcSectionCard :title="t('settings.plugins.runtime')">
            <template v-if="computerUseServer" #header>
              <div class="flex flex-wrap items-center gap-2">
                <h3 class="text-sm font-semibold text-foreground">
                  {{ t('settings.plugins.runtime') }}
                </h3>
                <span
                  class="inline-flex items-center rounded-full border border-border px-2 py-0.5 text-[11px] font-medium text-muted-foreground"
                >
                  {{ formatMcpRuntimeState(computerUseServer) }}
                </span>
              </div>
            </template>
            <template #actions>
              <div v-if="showRuntimeActions" class="flex flex-wrap gap-2">
                <DcButton
                  v-if="runtimeQuarantined && !runtimeIntegrityError"
                  data-testid="runtime-retry"
                  size="sm"
                  variant="outline"
                  icon="lucide:rotate-ccw"
                  :loading="runtimeActionPending === 'runtime.retry'"
                  :disabled="pending"
                  @click="runRuntimeAction('runtime.retry')"
                >
                  {{
                    runtimeActionPending === 'runtime.retry'
                      ? t('settings.plugins.retryingRuntime')
                      : t('settings.plugins.retryRuntime')
                  }}
                </DcButton>
                <DcButton
                  v-else
                  data-testid="runtime-test"
                  size="sm"
                  variant="outline"
                  icon="lucide:play"
                  :loading="runtimeActionPending === 'runtime.test'"
                  :disabled="pending"
                  @click="runRuntimeAction('runtime.test')"
                >
                  {{
                    runtimeActionPending === 'runtime.test'
                      ? t('settings.plugins.testingRuntime')
                      : t('settings.plugins.testRuntime')
                  }}
                </DcButton>
              </div>
            </template>
            <dl class="grid grid-cols-[7rem_minmax(0,1fr)] gap-x-3 gap-y-2 text-sm">
              <dt class="text-muted-foreground">{{ t('settings.plugins.runtimeState') }}</dt>
              <dd>{{ formatRuntimeState(plugin.runtime?.state) }}</dd>
              <dt class="text-muted-foreground">{{ t('settings.plugins.version') }}</dt>
              <dd>{{ plugin.runtime?.version || '-' }}</dd>
              <dt class="text-muted-foreground">{{ t('settings.plugins.command') }}</dt>
              <dd class="truncate font-mono text-xs">{{ plugin.runtime?.command || '-' }}</dd>
            </dl>
            <p v-if="plugin.runtime?.lastError" class="mt-3 break-all text-xs text-destructive">
              {{ plugin.runtime.lastError }}
            </p>
            <div
              v-if="runtimeTestFeedback"
              data-testid="runtime-test-feedback"
              role="status"
              class="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-2 text-xs"
              :class="
                runtimeTestFeedback.ok
                  ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
                  : 'border-destructive/40 bg-destructive/10 text-destructive'
              "
            >
              <div class="flex min-w-0 items-center gap-2">
                <Icon
                  :icon="runtimeTestFeedback.ok ? 'lucide:circle-check' : 'lucide:alert-circle'"
                  class="size-4 shrink-0"
                />
                <span class="min-w-0 break-words">
                  {{
                    runtimeTestFeedback.ok
                      ? t('settings.plugins.runtimeTestPassed')
                      : t('settings.plugins.runtimeTestFailed', {
                          error: runtimeTestFeedback.error
                        })
                  }}
                </span>
              </div>
              <span class="shrink-0 tabular-nums opacity-85">
                {{
                  runtimeTestFeedback.ok
                    ? t('settings.plugins.runtimeTestMeta', {
                        ms: runtimeTestFeedback.durationMs,
                        time: formatCheckedTime(runtimeTestFeedback.checkedAt)
                      })
                    : formatCheckedTime(runtimeTestFeedback.checkedAt)
                }}
              </span>
            </div>
            <div
              v-if="
                isFreefallPlugin &&
                plugin.enabled &&
                freefallMissingCount > 0 &&
                runtimeTestFeedback?.ok
              "
              data-testid="runtime-permission-cross-hint"
              class="mt-2 flex items-center gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-300"
            >
              <Icon icon="lucide:info" class="size-3.5 shrink-0" />
              <span>
                {{
                  t('settings.plugins.freefallPermissions.runtimeOkButMissingPermissions', {
                    missing: freefallMissingCount
                  })
                }}
              </span>
            </div>
            <div
              v-else-if="
                isFreefallPlugin &&
                plugin.enabled &&
                freefallMissingCount > 0 &&
                !runtimeTestFeedback
              "
              class="mt-3 flex items-center gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2 text-xs text-muted-foreground"
            >
              <Icon icon="lucide:info" class="size-3.5 shrink-0" />
              <span>{{ t('settings.plugins.freefallPermissions.runtimeScopeNote') }}</span>
            </div>
          </DcSectionCard>
        </template>

        <DcSectionCard v-if="plugin.mcpServers?.length" :title="t('routes.settings-mcp')">
          <div class="divide-y divide-border/70">
            <div
              v-for="server in plugin.mcpServers"
              :key="server.serverId"
              class="flex items-center justify-between gap-3 py-2 text-sm"
            >
              <div class="min-w-0">
                <div class="truncate font-medium">{{ server.serverId }}</div>
                <div v-if="server.lastError" class="break-all text-xs text-destructive">
                  {{ server.lastError }}
                </div>
              </div>
              <span class="shrink-0 text-xs text-muted-foreground">
                {{ formatMcpRuntimeState(server) }}
              </span>
            </div>
          </div>
        </DcSectionCard>

        <RemoteSettings
          v-if="isFeishuPlugin"
          :key="`feishu:${remoteSettingsVersion}`"
          channel="feishu"
          embedded
          hide-channel-toggle
          hide-header
          single-channel
        />

        <DcSectionCard v-if="lastActionData" :title="t('settings.pluginsHub.actionResult')">
          <pre class="max-h-64 overflow-auto rounded-md bg-muted p-3 text-xs">{{
            lastActionData
          }}</pre>
        </DcSectionCard>
      </template>
    </div>
  </ScrollArea>
</template>

<script setup lang="ts">
import UserPluginDetails from './UserPluginDetails.vue'
import FreefallPermissionsCard from './FreefallPermissionsCard.vue'
import NowledgeMemSettings from '../../../settings/components/NowledgeMemSettings.vue'
import nowledgeMemIcon from '@/assets/images/nowledge-mem.webp'
import { NOWLEDGE_PLUGIN_ID } from '@shared/types/nowledgeMemPlugin'
import { computed, onMounted, ref, watch } from 'vue'
import { useEventListener } from '@vueuse/core'
import { useRoute, useRouter } from 'vue-router'
import { useI18n } from 'vue-i18n'
import { Icon } from '@iconify/vue'
import { DcSectionCard } from '@dc-ui/components/section-card'
import { Alert, AlertDescription, AlertTitle } from '@shadcn/components/ui/alert'
import { DcButton } from '@dc-ui/components/button'
import { ScrollArea } from '@shadcn/components/ui/scroll-area'
import { createPluginClient } from '@api/PluginClient'
import { createRemoteControlClient } from '@api/RemoteControlClient'
import { usePluginCatalogStore } from '@/stores/pluginCatalog'
import RemoteSettings from '../../../settings/components/RemoteSettings.vue'
import type { ChannelSettingsMap, RemoteChannel } from '@shared/types/remote'
import {
  countGrantedFreefallPermissions,
  parseFreefallPermissionsSnapshot,
  type FreefallPermissionKey,
  type FreefallPermissionsSnapshot
} from '@shared/freefallPermissions'
import {
  CUA_PLUGIN_ID,
  FREEFALL_PLUGIN_ID,
  isComputerUsePluginId,
  type PluginActionResult,
  type PluginMcpRuntimeStatus,
  type PluginRuntimeState
} from '@shared/types/plugin'

const { t } = useI18n()
const route = useRoute()
const router = useRouter()
const pluginClient = createPluginClient()
const remoteControlClient = createRemoteControlClient()
const pluginCatalogStore = usePluginCatalogStore()

const loading = ref(false)
const remoteLoading = ref(false)
const pending = ref(false)
const runtimeActionPending = ref<'runtime.test' | 'runtime.retry' | null>(null)
const runtimeTestFeedback = ref<
  | { ok: true; durationMs: number; checkedAt: number }
  | { ok: false; error: string; checkedAt: number }
  | null
>(null)
const permissionsChecking = ref(false)
const openingPermission = ref<FreefallPermissionKey | null>(null)
const errorMessage = ref('')
const remoteErrorMessage = ref('')
const lastActionData = ref('')
const remoteSettingsVersion = ref(0)
let lastPermissionCheckAt = 0
let guideOpenedSinceLastCheck = false
const FEISHU_PLUGIN_ID = 'com.deepchat.plugins.feishu'
const remoteI18nKeyByChannel: Record<RemoteChannel, string> = {
  telegram: 'telegram',
  feishu: 'feishu',
  qqbot: 'qqbot',
  discord: 'discord',
  'weixin-ilink': 'weixinIlink'
}
const remoteIconByChannel: Record<RemoteChannel, string> = {
  telegram: 'lucide:send',
  feishu: 'lucide:message-circle',
  qqbot: 'lucide:bot',
  discord: 'lucide:radio-tower',
  'weixin-ilink': 'lucide:messages-square'
}
const remoteIconClassByChannel: Record<RemoteChannel, string> = {
  telegram: 'text-sky-500',
  feishu: 'text-blue-500',
  qqbot: 'text-emerald-500',
  discord: 'text-indigo-500',
  'weixin-ilink': 'text-green-500'
}
const COMPUTER_USE_ICON = 'lucide:laptop-minimal-check'

const pluginId = computed(() => String(route.params.pluginId ?? ''))
const remoteChannel = computed<RemoteChannel | null>(() => {
  const id = pluginId.value
  if (!id.startsWith('remote:')) {
    return null
  }

  const channel = id.slice('remote:'.length)
  return ['telegram', 'feishu', 'qqbot', 'discord', 'weixin-ilink'].includes(channel)
    ? (channel as RemoteChannel)
    : null
})
const plugin = computed(() => pluginCatalogStore.getPlugin(pluginId.value))
const remoteStatus = computed(() => {
  const channel = remoteChannel.value
  return channel ? (pluginCatalogStore.remoteStatuses[channel] ?? null) : null
})
const isFeishuPlugin = computed(() => pluginId.value === FEISHU_PLUGIN_ID)
const isNowledgePlugin = computed(() => pluginId.value === NOWLEDGE_PLUGIN_ID)
const isFreefallPlugin = computed(() => pluginId.value === FREEFALL_PLUGIN_ID)
const isComputerUsePlugin = computed(() => isComputerUsePluginId(pluginId.value))
const freefallPermissions = computed(() => pluginCatalogStore.freefallPermissions)
const freefallMissingCount = computed(() => {
  const snapshot = freefallPermissions.value
  if (!snapshot || snapshot.error) {
    return 0
  }
  return Math.max(0, 3 - countGrantedFreefallPermissions(snapshot))
})
const remoteEnabled = computed(() => Boolean(remoteStatus.value?.enabled))
const remoteTitle = computed(() => {
  const channel = remoteChannel.value
  return channel ? t(`settings.remote.${remoteI18nKeyByChannel[channel]}.title`) : ''
})
const remoteDescription = computed(() => {
  const channel = remoteChannel.value
  return channel ? t(`settings.remote.${remoteI18nKeyByChannel[channel]}.description`) : ''
})
const remoteIcon = computed(() => {
  const channel = remoteChannel.value
  return channel ? remoteIconByChannel[channel] : 'lucide:puzzle'
})
const remoteIconClass = computed(() => {
  const channel = remoteChannel.value
  return channel ? remoteIconClassByChannel[channel] : undefined
})
const pluginIcon = computed(() => {
  if (isFeishuPlugin.value) {
    return remoteIconByChannel.feishu
  }
  return isComputerUsePlugin.value ? COMPUTER_USE_ICON : 'lucide:puzzle'
})
const pluginIconClass = computed(() =>
  isFeishuPlugin.value ? remoteIconClassByChannel.feishu : undefined
)
const pluginTitle = computed(() =>
  isFeishuPlugin.value ? t('settings.remote.feishu.title') : (plugin.value?.name ?? '')
)
const pluginDescription = computed(() => {
  if (isNowledgePlugin.value) return t('settings.nowledgePlugin.summary')
  if (pluginId.value === FREEFALL_PLUGIN_ID) return t('settings.pluginsHub.freefallDescription')
  if (pluginId.value === CUA_PLUGIN_ID) return t('settings.pluginsHub.cuaDescription')
  if (isFeishuPlugin.value) {
    return t('settings.remote.feishu.description')
  }
  if (plugin.value?.userPlugin) return plugin.value.userPlugin.package.description
  return plugin.value ? `${plugin.value.publisher} · ${plugin.value.id}` : ''
})
// Each official Computer Use plugin declares exactly one on-demand MCP server.
const computerUseServer = computed(() =>
  isComputerUsePlugin.value ? plugin.value?.mcpServers?.[0] : undefined
)
const runtimeQuarantined = computed(() => computerUseServer.value?.lifecycleState === 'quarantined')
const runtimeIntegrityError = computed(() => computerUseServer.value?.integrityError)
const runtimeUnavailable = computed(
  () => plugin.value?.runtime?.state === 'missing' || plugin.value?.runtime?.state === 'error'
)
const showRuntimeActions = computed(
  () =>
    isComputerUsePlugin.value &&
    plugin.value?.enabled === true &&
    !plugin.value.activationError &&
    !runtimeUnavailable.value &&
    Boolean(computerUseServer.value)
)
const canCheckFreefallPermissions = computed(
  () =>
    isFreefallPlugin.value &&
    showRuntimeActions.value &&
    !runtimeQuarantined.value &&
    !runtimeIntegrityError.value
)

function formatCheckedTime(timestamp: number): string {
  return new Date(timestamp).toLocaleTimeString([], {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit'
  })
}

function formatRuntimeState(state?: PluginRuntimeState): string {
  if (!state) {
    return '-'
  }
  return t(`settings.plugins.runtimeStates.${state}`)
}

function formatMcpRuntimeState(server: PluginMcpRuntimeStatus): string {
  if (server.lifecycleState === 'quarantined') {
    return t('settings.plugins.runtimeStates.quarantined')
  }
  if (server.running) {
    return t('settings.plugins.runtimeStates.running')
  }
  if (!server.enabled) {
    return t('common.disabled')
  }
  if (isComputerUsePlugin.value && runtimeUnavailable.value) {
    return formatRuntimeState(plugin.value?.runtime?.state)
  }
  if (server.lifecycleState === 'error') {
    return t('settings.plugins.runtimeStates.error')
  }
  if (computerUseServer.value?.serverId === server.serverId) {
    return t('settings.plugins.runtimeStates.readyOnDemand')
  }
  return t('settings.plugins.runtimeStates.installed')
}

async function loadPlugin(): Promise<void> {
  if (!pluginId.value) {
    return
  }
  loading.value = !plugin.value
  errorMessage.value = ''
  const version = pluginCatalogStore.capturePluginRefresh()
  try {
    const nextPlugin = await pluginClient.getPlugin(pluginId.value)
    if (nextPlugin) {
      pluginCatalogStore.replacePlugin(nextPlugin, version)
    }
    if (canCheckFreefallPermissions.value) {
      void checkFreefallPermissions()
    } else if (isFreefallPlugin.value && !plugin.value?.enabled) {
      pluginCatalogStore.clearFreefallPermissions()
    }
  } catch (error) {
    errorMessage.value = error instanceof Error ? error.message : t('settings.plugins.loadFailed')
  } finally {
    loading.value = false
  }
}

async function checkFreefallPermissions(options?: { fresh?: boolean }): Promise<void> {
  if (!canCheckFreefallPermissions.value || permissionsChecking.value) {
    return
  }
  permissionsChecking.value = true
  const refreshVersion = pluginCatalogStore.beginFreefallPermissionsRefresh()
  try {
    const result = await pluginClient.invokeAction({
      pluginId: FREEFALL_PLUGIN_ID,
      actionId: 'runtime.checkPermissions',
      ...(options?.fresh ? { payload: { fresh: true } } : {})
    })
    const parsed = parseFreefallPermissionsSnapshot(result.data)
    if (parsed) {
      pluginCatalogStore.replaceFreefallPermissions(parsed, refreshVersion)
    } else if (!result.ok) {
      const previous = pluginCatalogStore.freefallPermissions
      const errorSnapshot: FreefallPermissionsSnapshot = {
        platform: previous?.platform ?? 'darwin',
        macosVersion: previous?.macosVersion,
        accessibilityTier: previous?.accessibilityTier,
        hostAppName: previous?.hostAppName,
        hostAppPath: previous?.hostAppPath,
        helperAppPath: previous?.helperAppPath,
        accessibility: 'unknown',
        screenRecording: 'unknown',
        inputMonitoring: 'unknown',
        checkedAt: Date.now(),
        error: result.error || t('settings.plugins.actionFailed')
      }
      pluginCatalogStore.replaceFreefallPermissions(errorSnapshot, refreshVersion)
    }
  } catch (error) {
    const previous = pluginCatalogStore.freefallPermissions
    pluginCatalogStore.replaceFreefallPermissions(
      {
        platform: previous?.platform ?? 'darwin',
        macosVersion: previous?.macosVersion,
        accessibilityTier: previous?.accessibilityTier,
        hostAppName: previous?.hostAppName,
        hostAppPath: previous?.hostAppPath,
        helperAppPath: previous?.helperAppPath,
        accessibility: 'unknown',
        screenRecording: 'unknown',
        inputMonitoring: 'unknown',
        checkedAt: Date.now(),
        error: error instanceof Error ? error.message : t('settings.plugins.actionFailed')
      },
      refreshVersion
    )
  } finally {
    permissionsChecking.value = false
    guideOpenedSinceLastCheck = false
    lastPermissionCheckAt = Date.now()
  }
}

async function openFreefallPermissionGuide(permission: FreefallPermissionKey): Promise<void> {
  if (pending.value || openingPermission.value) {
    return
  }
  openingPermission.value = permission
  errorMessage.value = ''
  try {
    const result = await pluginClient.invokeAction({
      pluginId: FREEFALL_PLUGIN_ID,
      actionId: 'runtime.openPermissionGuide',
      payload: {
        permission,
        openFloatingGuide: true,
        requestSystemRegistration: true
      }
    })
    if (!result.ok) {
      throw new Error(result.error || t('settings.plugins.actionFailed'))
    }
    guideOpenedSinceLastCheck = true
  } catch (error) {
    errorMessage.value = error instanceof Error ? error.message : t('settings.plugins.actionFailed')
  } finally {
    openingPermission.value = null
  }
}

async function revealFreefallHelper(): Promise<void> {
  errorMessage.value = ''
  try {
    const result = await pluginClient.invokeAction({
      pluginId: FREEFALL_PLUGIN_ID,
      actionId: 'runtime.revealHelper'
    })
    if (!result.ok) {
      throw new Error(result.error || t('settings.plugins.actionFailed'))
    }
  } catch (error) {
    errorMessage.value = error instanceof Error ? error.message : t('settings.plugins.actionFailed')
  }
}

async function loadRemotePlugin(): Promise<void> {
  const channel = remoteChannel.value
  if (!channel) {
    return
  }

  remoteLoading.value = !remoteStatus.value
  remoteErrorMessage.value = ''
  errorMessage.value = ''
  const version = pluginCatalogStore.captureRemoteRefresh()
  try {
    const status = await remoteControlClient.getChannelStatus(channel)
    pluginCatalogStore.replaceRemoteStatus(status, version)
  } catch (error) {
    if (remoteStatus.value) {
      console.warn(`[OfficialPluginDetailPage] Failed to refresh ${channel} status:`, error)
    } else {
      remoteErrorMessage.value =
        error instanceof Error ? error.message : t('common.error.requestFailed')
    }
  } finally {
    remoteLoading.value = false
  }
}

async function loadCurrentDetail(): Promise<void> {
  if (remoteChannel.value) {
    await loadRemotePlugin()
    return
  }

  await loadPlugin()
}

async function runPluginAction(
  enabled: boolean,
  action: () => Promise<PluginActionResult>,
  afterSuccess?: () => Promise<void>
): Promise<void> {
  const currentPlugin = plugin.value
  if (!currentPlugin) {
    return
  }

  pending.value = true
  errorMessage.value = ''
  lastActionData.value = ''
  const previous = pluginCatalogStore.beginPluginEnabledMutation(currentPlugin.id, enabled)
  let pluginActionSucceeded = false
  try {
    const result = await action()
    if (!result.ok) {
      throw new Error(result.error || t('settings.plugins.actionFailed'))
    }
    pluginActionSucceeded = true
    pluginCatalogStore.commitPluginMutation(result.status)
    lastActionData.value = result.data ? JSON.stringify(result.data, null, 2) : ''
    await afterSuccess?.()
  } catch (error) {
    if (!pluginActionSucceeded) {
      pluginCatalogStore.rollbackPluginMutation(previous)
    }
    errorMessage.value = error instanceof Error ? error.message : t('settings.plugins.actionFailed')
  } finally {
    pending.value = false
  }
}

async function runRuntimeAction(actionId: 'runtime.test' | 'runtime.retry'): Promise<void> {
  const currentPlugin = plugin.value
  if (!currentPlugin) {
    return
  }

  pending.value = true
  runtimeActionPending.value = actionId
  errorMessage.value = ''
  lastActionData.value = ''
  if (actionId === 'runtime.test') {
    runtimeTestFeedback.value = null
  }
  const startedAt = Date.now()
  try {
    const result = await pluginClient.invokeAction({
      pluginId: currentPlugin.id,
      actionId
    })
    if (!result.ok) {
      throw new Error(result.error || t('settings.plugins.actionFailed'))
    }
    if (result.status) {
      pluginCatalogStore.commitPluginMutation(result.status)
    } else {
      await loadPlugin()
    }
    if (actionId === 'runtime.test') {
      const data =
        result.data && typeof result.data === 'object' && !Array.isArray(result.data)
          ? (result.data as Record<string, unknown>)
          : undefined
      const checkedAt = typeof data?.checkedAt === 'number' ? data.checkedAt : Date.now()
      const durationMs =
        typeof data?.durationMs === 'number' ? data.durationMs : Math.max(0, checkedAt - startedAt)
      runtimeTestFeedback.value = {
        ok: true,
        durationMs,
        checkedAt
      }
    } else if (actionId === 'runtime.retry' && canCheckFreefallPermissions.value) {
      void checkFreefallPermissions()
    }
  } catch (error) {
    const actionError = error instanceof Error ? error.message : t('settings.plugins.actionFailed')
    await loadPlugin()
    if (actionId === 'runtime.test') {
      runtimeTestFeedback.value = {
        ok: false,
        error: actionError,
        checkedAt: Date.now()
      }
    } else {
      errorMessage.value = actionError
    }
  } finally {
    pending.value = false
    runtimeActionPending.value = null
  }
}

async function setRemoteChannelEnabled<T extends RemoteChannel>(
  channel: T,
  remoteEnabled: boolean
): Promise<void> {
  const previous = pluginCatalogStore.beginRemoteEnabledMutation(channel, remoteEnabled)
  try {
    const settings = await remoteControlClient.getChannelSettings(channel)
    if (settings.remoteEnabled !== remoteEnabled) {
      await remoteControlClient.saveChannelSettings(channel, {
        ...settings,
        remoteEnabled
      } as ChannelSettingsMap[T])
    }
    pluginCatalogStore.commitRemoteMutation(await remoteControlClient.getChannelStatus(channel))
  } catch (error) {
    pluginCatalogStore.rollbackRemoteMutation(channel, previous)
    throw error
  }
}

async function setFeishuRemoteEnabled(remoteEnabled: boolean): Promise<void> {
  await setRemoteChannelEnabled('feishu', remoteEnabled)
}

async function runRemoteAction(action: () => Promise<void>): Promise<void> {
  pending.value = true
  errorMessage.value = ''
  try {
    await action()
    remoteSettingsVersion.value += 1
  } catch (error) {
    errorMessage.value = error instanceof Error ? error.message : t('settings.plugins.actionFailed')
  } finally {
    pending.value = false
  }
}

function enablePlugin(): void {
  const currentPlugin = plugin.value
  if (!currentPlugin) {
    return
  }
  void runPluginAction(
    true,
    () => pluginClient.enablePlugin(currentPlugin.id),
    currentPlugin.id === FEISHU_PLUGIN_ID
      ? async () => {
          await setFeishuRemoteEnabled(true)
          remoteSettingsVersion.value += 1
        }
      : currentPlugin.id === FREEFALL_PLUGIN_ID
        ? async () => {
            await checkFreefallPermissions()
          }
        : undefined
  )
}

function disablePlugin(): void {
  const currentPlugin = plugin.value
  if (!currentPlugin || openingPermission.value) {
    return
  }
  void runPluginAction(
    false,
    () => pluginClient.disablePlugin(currentPlugin.id),
    currentPlugin.id === FEISHU_PLUGIN_ID
      ? async () => {
          await setFeishuRemoteEnabled(false)
          remoteSettingsVersion.value += 1
        }
      : currentPlugin.id === FREEFALL_PLUGIN_ID
        ? async () => {
            pluginCatalogStore.clearFreefallPermissions()
            runtimeTestFeedback.value = null
          }
        : undefined
  )
}

function enableRemotePlugin(): void {
  const channel = remoteChannel.value
  if (!channel) {
    return
  }
  void runRemoteAction(() => setRemoteChannelEnabled(channel, true))
}

function disableRemotePlugin(): void {
  const channel = remoteChannel.value
  if (!channel) {
    return
  }
  void runRemoteAction(() => setRemoteChannelEnabled(channel, false))
}

useEventListener(window, 'focus', () => {
  if (!canCheckFreefallPermissions.value || permissionsChecking.value) {
    return
  }
  if (Date.now() - lastPermissionCheckAt < 600) {
    return
  }
  if (
    guideOpenedSinceLastCheck ||
    !freefallPermissions.value ||
    freefallMissingCount.value > 0 ||
    Boolean(freefallPermissions.value.error)
  ) {
    void checkFreefallPermissions({ fresh: guideOpenedSinceLastCheck })
  }
})

watch(pluginId, () => {
  runtimeTestFeedback.value = null
  guideOpenedSinceLastCheck = false
  void loadCurrentDetail()
})

onMounted(() => {
  void loadCurrentDetail()
})
</script>
