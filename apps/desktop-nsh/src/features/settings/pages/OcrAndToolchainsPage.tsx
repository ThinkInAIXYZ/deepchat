import { effect, signal, Text, View } from 'nsh'
import type { ToolchainKind } from '@shared/types/toolchains'
import {
  coreStatus,
  createOcrClient,
  createSettingsClient,
  createToolchainClient
} from '../../../api'
import { Badge, Button, pushToast, Select, StatusPill, Switch, tr } from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface ToolchainSummary {
  kind: ToolchainKind
  available: boolean
  version?: string
  source?: string
  path?: string
}

interface OcrStatusView {
  available: boolean
  processRunning: boolean
  version?: string
  strategy?: string
  cacheEntries: number
  cacheSizeBytes: number
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${Math.round(bytes)} B`
}

export function OcrAndToolchainsPage() {
  const autoExtract = signal(true)
  const ocrBackend = signal<'auto' | 'cpu'>('auto')
  const ocrStatus = signal<OcrStatusView>({
    available: false,
    processRunning: false,
    cacheEntries: 0,
    cacheSizeBytes: 0
  })
  const toolchains = signal<ToolchainSummary[]>([
    { kind: 'node', available: true, source: 'bundled' },
    { kind: 'uv', available: false, source: 'unconfigured' },
    { kind: 'cloudflared', available: false, source: 'unconfigured' }
  ])
  const busyKind = signal<ToolchainKind | null>(null)
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const [settingsSnap, rawOcr, tcStatus] = await Promise.all([
        createSettingsClient()
          .getSnapshot(['ocrAutoExtractForNonVisionModels', 'ocrBackend'])
          .catch(() => ({})),
        createOcrClient()
          .getRuntimeStatus()
          .catch(() => null),
        createToolchainClient()
          .getStatus()
          .catch(() => null)
      ])
      const snap = settingsSnap as Record<string, unknown>
      if (typeof snap.ocrAutoExtractForNonVisionModels === 'boolean') {
        autoExtract.set(snap.ocrAutoExtractForNonVisionModels)
      }
      if (snap.ocrBackend === 'auto' || snap.ocrBackend === 'cpu') {
        ocrBackend.set(snap.ocrBackend)
      }

      if (rawOcr) {
        const rec = rawOcr as unknown as Record<string, unknown>
        const avail = rec.availability as { status?: string } | undefined
        const proc = rec.process as { running?: boolean } | undefined
        const cache = rec.cache as { entryCount?: number; totalBytes?: number } | undefined
        ocrStatus.set({
          available: avail?.status === 'available' || Boolean(rec.ready ?? rec.available),
          processRunning: Boolean(proc?.running),
          version: typeof rec.version === 'string' ? rec.version : undefined,
          strategy: typeof rec.strategy === 'string' ? rec.strategy : undefined,
          cacheEntries: typeof cache?.entryCount === 'number' ? cache.entryCount : 0,
          cacheSizeBytes: typeof cache?.totalBytes === 'number' ? cache.totalBytes : 0
        })
      }

      if (tcStatus) {
        const items = [tcStatus.node, tcStatus.uv, tcStatus.cloudflared].filter(Boolean)
        toolchains.set(
          items.map((item) => ({
            kind: item.kind,
            available: item.selection.source !== 'unconfigured',
            version: item.selection.version ?? undefined,
            source: item.selection.source,
            path: item.selection.customPath ?? undefined
          }))
        )
      }
    } catch {
      // ignore
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refresh())
    } else if (!ready) {
      hydrated = false
    }
  })

  const toolchainTitle = (kind: ToolchainKind): string => {
    if (kind === 'node') return tr('settings.toolchains.nodeTitle')
    if (kind === 'uv') return tr('settings.toolchains.uvTitle')
    return tr('settings.toolchains.cloudflaredTitle')
  }

  const toolchainSourceLabel = (source?: string): string => {
    if (
      source === 'bundled' ||
      source === 'managed' ||
      source === 'system' ||
      source === 'custom' ||
      source === 'unconfigured'
    ) {
      return tr(`settings.toolchains.sources.${source}`)
    }
    return source ?? tr('settings.toolchains.sources.unconfigured')
  }

  return (
    <SettingsPageShell
      title={tr('routes.settings-ocr')}
      description={tr('settings.ocr.description')}
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label={tr('mcp.tools.refresh')}
          onPress={() => void refresh()}
        />
      }
    >
      <SettingsSectionCard
        title={tr('settings.ocr.autoExtract')}
        description={tr('settings.ocr.autoExtractDescription')}
        action={
          <Switch
            testID="ocr-auto-extract-switch"
            checked={autoExtract()}
            onChange={(val) => {
              autoExtract.set(val)
              if (coreStatus().state === 'ready') {
                void createSettingsClient()
                  .update([{ key: 'ocrAutoExtractForNonVisionModels', value: val }])
                  .catch(() => {})
              }
            }}
          />
        }
      >
        <SettingsFieldRow
          label={tr('settings.ocr.backend')}
          description={tr('settings.ocr.backendDescription')}
          control={
            <View class="w-48">
              <Select
                testID="ocr-backend-select"
                value={ocrBackend()}
                items={[
                  { value: 'auto', title: tr('settings.ocr.backendAuto') },
                  { value: 'cpu', title: tr('settings.ocr.backendCpu') }
                ]}
                onChange={(val) => {
                  const next = val === 'cpu' ? 'cpu' : 'auto'
                  ocrBackend.set(next)
                  if (coreStatus().state === 'ready') {
                    void createSettingsClient()
                      .update([{ key: 'ocrBackend', value: next }])
                      .catch(() => {})
                  }
                }}
              />
            </View>
          }
        />

        <View class="flex-row items-center justify-between gap-2 pt-2 border-t border-border">
          <View class="flex-row items-center gap-2 flex-wrap">
            <StatusPill
              status={ocrStatus().available ? 'connected' : 'idle'}
              label={
                ocrStatus().available ? tr('settings.ocr.available') : tr('settings.ocr.notStarted')
              }
            />
            <If when={Boolean(ocrStatus().version)}>
              <Badge label={`v${ocrStatus().version}`} variant="outline" />
            </If>
            <Badge
              label={`${tr('settings.ocr.cacheEntries')}: ${ocrStatus().cacheEntries} (${formatBytes(
                ocrStatus().cacheSizeBytes
              )})`}
              variant="secondary"
            />
          </View>
          <Button
            variant="outline"
            size="sm"
            icon="trash-2"
            label={tr('settings.ocr.clearCache')}
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createOcrClient()
                  .clearCache()
                  .then(() => {
                    pushToast({ title: tr('settings.ocr.cacheCleared'), tone: 'success' })
                    void refresh()
                  })
              }
            }}
          />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard
        title={tr('settings.toolchains.bannerAction')}
        description={tr('settings.toolchains.description')}
      >
        <Each of={toolchains()}>
          {(tc) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="gap-0.5 flex-1 min-w-0">
                  <View class="flex-row items-center gap-2 flex-wrap">
                    <Text class="text-sm font-medium text-foreground">
                      {toolchainTitle(tc().kind)}
                    </Text>
                    <StatusPill
                      status={tc().available ? 'connected' : 'warning'}
                      label={
                        tc().available
                          ? (tc().version ?? tr('settings.toolchains.availability.ready'))
                          : tr('settings.toolchains.availability.missing')
                      }
                    />
                    <Badge label={toolchainSourceLabel(tc().source)} variant="outline" />
                  </View>
                  <If when={Boolean(tc().path)}>
                    <Text class="text-xs font-mono text-muted-foreground truncate">
                      {tc().path}
                    </Text>
                  </If>
                </View>
                <View class="flex-row items-center gap-1.5 shrink-0">
                  <Button
                    variant="outline"
                    size="sm"
                    label={
                      tc().available
                        ? tr('settings.toolchains.repair')
                        : tr('settings.toolchains.install')
                    }
                    loading={busyKind() === tc().kind}
                    onPress={() => {
                      if (coreStatus().state !== 'ready') return
                      const kind = tc().kind
                      busyKind.set(kind)
                      const client = createToolchainClient()
                      void (tc().available ? client.repair(kind) : client.install(kind))
                        .then(() => refresh())
                        .finally(() => busyKind.set(null))
                    }}
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    icon="folder-open"
                    label={tr('settings.toolchains.sources.custom')}
                    onPress={() => {
                      if (coreStatus().state !== 'ready') return
                      void createToolchainClient()
                        .pickCustom(tc().kind)
                        .then(() => refresh())
                        .catch(() => {})
                    }}
                  />
                </View>
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
