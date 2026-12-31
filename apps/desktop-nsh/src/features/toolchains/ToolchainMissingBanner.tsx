import { cleanup, effect, signal, Text, token, View } from 'nsh'
import type { ToolchainMissingNotice } from '@shared/types/toolchains'
import { coreStatus, createToolchainClient } from '../../api'
import { openSettingsSection } from '../../stores/app'
import { Button, Icon, tr } from '../../ui'

export function ToolchainMissingBanner() {
  const missing = signal<ToolchainMissingNotice[]>([])
  const dismissed = signal(false)
  let hydrated = false
  let seenVersion = 0
  let stopMissing: (() => void) | null = null

  const detach = () => {
    stopMissing?.()
    stopMissing = null
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        detach()
        const client = createToolchainClient()
        stopMissing = client.onMissing((payload) => {
          if (payload.version < seenVersion) return
          seenVersion = payload.version
          const next = payload.missing ?? []
          missing.set(next)
          if (next.length === 0) {
            dismissed.set(false)
          }
        })
        void client
          .getStatus()
          .then((status) => {
            if (seenVersion > 0) return
            missing.set(status.missing ?? [])
          })
          .catch(() => null)
      })
    } else if (!ready) {
      hydrated = false
      seenVersion = 0
      detach()
    }
  })

  cleanup(() => {
    detach()
  })

  const visible = () => !dismissed() && missing().length > 0

  return (
    <If when={visible()}>
      <View
        testID="toolchain-missing-banner"
        class="flex-row items-center justify-between gap-3 border-b border-warning/40 bg-warning-bg px-4 py-2"
      >
        <View class="flex-row items-center gap-2.5 flex-1 min-w-0">
          <Icon name="alert-triangle" size={16} color={token('warning')} class="shrink-0" />
          <View class="flex-1 min-w-0 gap-0.5">
            <Text class="text-xs font-medium text-foreground">
              {tr('settings.toolchains.bannerTitle')}
            </Text>
            <Text class="text-xs text-muted-foreground truncate">
              {tr('settings.toolchains.bannerDescription')}
            </Text>
          </View>
        </View>
        <View class="flex-row items-center gap-1.5 shrink-0">
          <Button
            testID="toolchain-banner-open"
            variant="primary"
            size="sm"
            icon="wrench"
            label={tr('settings.toolchains.bannerAction')}
            onPress={() => openSettingsSection('ocr')}
          />
          <Button
            testID="toolchain-banner-dismiss"
            variant="ghost"
            size="icon"
            icon="x"
            accessibilityLabel={tr('common.close')}
            onPress={() => dismissed.set(true)}
          />
        </View>
      </View>
    </If>
  )
}
