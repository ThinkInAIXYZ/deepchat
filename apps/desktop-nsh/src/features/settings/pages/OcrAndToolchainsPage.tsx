import { cleanup, effect, signal, Text, View } from 'nsh'
import type { OcrRuntimeStatus } from '@shared/contracts/routes/ocr.routes'
import {
  TOOLCHAIN_KINDS,
  type ToolchainInstallProgress,
  type ToolchainKind,
  type ToolchainKindStatus,
  type ToolchainSource,
  type ToolchainStatusSnapshot
} from '@shared/types/toolchains'
import {
  coreStatus,
  createOcrClient,
  createSettingsClient,
  createToolchainClient,
  offlinePreviewMode
} from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  InlineError,
  pushToast,
  Select,
  StatusPill,
  Switch,
  tr
} from '../../../ui'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface OcrStatusView {
  available: boolean
  processState: string
  version?: string
  strategy?: string
  cacheEntries: number
  cacheLogicalBytes: number
  hasCache: boolean
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${Math.round(bytes)} B`
}

function formatDownloadReason(reason: string | null | undefined): string {
  if (!reason) return tr('common.error.operationFailed')
  const key = `settings.toolchains.downloadReasons.${reason}`
  const translated = tr(key)
  return translated === key ? reason : translated
}

function computeInstallProgress(install: ToolchainInstallProgress | null): {
  determinate: boolean
  percent: number
  label: string
} {
  if (!install || install.phase === 'idle') {
    return { determinate: false, percent: 0, label: '' }
  }
  if (install.phase === 'downloading' && install.totalBytes !== null && install.totalBytes > 0) {
    const percent = Math.min(
      100,
      Math.max(2, Math.round((install.receivedBytes / install.totalBytes) * 100))
    )
    return {
      determinate: true,
      percent,
      label: `${formatBytes(install.receivedBytes)} / ${formatBytes(install.totalBytes)} (${percent}%)`
    }
  }
  const indeterminatePct =
    install.phase === 'probing'
      ? 18
      : install.phase === 'downloading'
        ? 45
        : install.phase === 'verifying'
          ? 78
          : install.phase === 'extracting'
            ? 88
            : 96
  const label =
    install.receivedBytes > 0
      ? `${install.phase} · ${formatBytes(install.receivedBytes)}`
      : install.phase
  return { determinate: false, percent: indeterminatePct, label }
}

function mapOcrRuntimeStatus(raw: OcrRuntimeStatus): OcrStatusView {
  return {
    available: raw.availability.status === 'available',
    processState: raw.process?.state ?? 'not-started',
    version: raw.availability.lightOcrVersion || undefined,
    strategy: raw.process?.engine?.strategy || undefined,
    // K09: Strictly read contract fields cache.entryCount and cache.logicalBytes!
    cacheEntries: raw.cache ? raw.cache.entryCount : 0,
    cacheLogicalBytes: raw.cache ? raw.cache.logicalBytes : 0,
    hasCache: raw.cache !== null
  }
}

function createPlaceholderToolchain(kind: ToolchainKind): ToolchainKindStatus {
  return {
    kind,
    selection: { source: 'unconfigured' },
    derived: false,
    availability: 'unconfigured',
    reason: 'unconfigured',
    resolvedVersion: null,
    resolvedPath: null,
    bundledAvailable: false,
    managedAvailable: false,
    system: null,
    install: null,
    ocrCompatible: null
  }
}

export function OcrAndToolchainsPage() {
  const autoExtract = signal(true)
  const ocrBackend = signal<'auto' | 'cpu'>('auto')
  const ocrStatus = signal<OcrStatusView>({
    available: false,
    processState: 'not-started',
    cacheEntries: 0,
    cacheLogicalBytes: 0,
    hasCache: false
  })
  const ocrLoadError = signal<string | null>(null)
  const clearCacheOpen = signal(false)
  const clearingCache = signal(false)
  const clearCacheError = signal<string | null>(null)

  const toolchainSnapshot = signal<ToolchainStatusSnapshot | null>(null)
  const toolchainLoadError = signal<string | null>(null)
  const busyKind = signal<ToolchainKind | null>(null)
  let hydrated = false
  let stopToolchainChanged: (() => void) | null = null
  let stopToolchainProgress: (() => void) | null = null

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    const [settingsRes, ocrRes, tcRes] = await Promise.allSettled([
      createSettingsClient().getSnapshot(['ocrAutoExtractForNonVisionModels', 'ocrBackend']),
      createOcrClient().getRuntimeStatus(),
      createToolchainClient().getStatus()
    ])

    if (settingsRes.status === 'fulfilled') {
      const snap = settingsRes.value as Record<string, unknown>
      if (typeof snap.ocrAutoExtractForNonVisionModels === 'boolean') {
        autoExtract.set(snap.ocrAutoExtractForNonVisionModels)
      }
      if (snap.ocrBackend === 'auto' || snap.ocrBackend === 'cpu') {
        ocrBackend.set(snap.ocrBackend)
      }
    }

    if (ocrRes.status === 'fulfilled') {
      ocrStatus.set(mapOcrRuntimeStatus(ocrRes.value))
      ocrLoadError.set(null)
    } else {
      const err = ocrRes.reason
      ocrLoadError.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    }

    if (tcRes.status === 'fulfilled') {
      toolchainSnapshot.set(tcRes.value)
      toolchainLoadError.set(null)
    } else {
      const err = tcRes.reason
      toolchainLoadError.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    }
  }

  const attachToolchainEvents = () => {
    stopToolchainChanged?.()
    stopToolchainProgress?.()
    const client = createToolchainClient()
    stopToolchainChanged = client.onChanged(() => {
      void refresh()
    })
    stopToolchainProgress = client.onProgress((progress) => {
      const snap = toolchainSnapshot()
      if (!snap) return
      toolchainSnapshot.set({
        ...snap,
        [progress.kind]: {
          ...snap[progress.kind],
          install: {
            kind: progress.kind,
            phase: progress.phase,
            receivedBytes: progress.receivedBytes,
            totalBytes: progress.totalBytes,
            error: progress.error
          }
        }
      })
    })
  }

  const detachToolchainEvents = () => {
    stopToolchainChanged?.()
    stopToolchainChanged = null
    stopToolchainProgress?.()
    stopToolchainProgress = null
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        attachToolchainEvents()
        void refresh()
      })
    } else if (!ready) {
      hydrated = false
      detachToolchainEvents()
    }
  })

  cleanup(() => {
    detachToolchainEvents()
  })

  const updateAutoExtract = async (val: boolean) => {
    const previous = autoExtract()
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) autoExtract.set(val)
      return
    }
    autoExtract.set(val)
    try {
      const res = await createSettingsClient().update([
        { key: 'ocrAutoExtractForNonVisionModels', value: val }
      ])
      if (typeof res.values.ocrAutoExtractForNonVisionModels === 'boolean') {
        autoExtract.set(res.values.ocrAutoExtractForNonVisionModels)
      }
    } catch (error) {
      autoExtract.set(previous)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const updateOcrBackend = async (next: 'auto' | 'cpu') => {
    const previous = ocrBackend()
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) ocrBackend.set(next)
      return
    }
    ocrBackend.set(next)
    try {
      const res = await createSettingsClient().update([{ key: 'ocrBackend', value: next }])
      if (res.values.ocrBackend === 'auto' || res.values.ocrBackend === 'cpu') {
        ocrBackend.set(res.values.ocrBackend)
      }
    } catch (error) {
      ocrBackend.set(previous)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const confirmClearOcrCache = async () => {
    if (clearingCache()) return
    if (coreStatus().state !== 'ready') {
      clearCacheError.set('Core runtime is unavailable.')
      return
    }
    clearingCache.set(true)
    clearCacheError.set(null)
    try {
      const result = await createOcrClient().clearCache()
      ocrStatus.update((prev) => ({
        ...prev,
        cacheEntries: result.cache.entryCount,
        cacheLogicalBytes: result.cache.logicalBytes,
        hasCache: true
      }))
      clearCacheOpen.set(false)
      pushToast({ title: tr('settings.ocr.cacheCleared'), tone: 'success' })
      void refresh()
    } catch (error) {
      const msg = error instanceof Error ? error.message : tr('settings.ocr.clearCacheFailed')
      clearCacheError.set(msg)
      pushToast({
        title: tr('settings.ocr.clearCacheFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      clearingCache.set(false)
    }
  }

  const runToolchainOp = async (kind: ToolchainKind, op: () => Promise<unknown>) => {
    if (busyKind() || coreStatus().state !== 'ready') return
    busyKind.set(kind)
    try {
      await op()
      await refresh()
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      await refresh()
    } finally {
      busyKind.set(null)
    }
  }

  const runInstallOrRepair = async (kind: ToolchainKind, mode: 'install' | 'repair') => {
    if (busyKind() || coreStatus().state !== 'ready') return
    busyKind.set(kind)
    try {
      const client = createToolchainClient()
      const res = mode === 'repair' ? await client.repair(kind) : await client.install(kind)
      await refresh()
      if (res && res.status === 'cancelled') {
        return
      }
      pushToast({
        title: `${toolchainTitle(kind)} · ${tr('settings.toolchains.availability.ready')}`,
        tone: 'success'
      })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      await refresh()
    } finally {
      busyKind.set(null)
    }
  }

  // K10: Direct source switching among bundled, managed, system, custom, unconfigured
  const changeToolchainSource = async (tc: ToolchainKindStatus, nextSource: ToolchainSource) => {
    const client = createToolchainClient()
    if (nextSource === 'custom') {
      await runToolchainOp(tc.kind, () => client.pickCustom(tc.kind))
      return
    }
    if (nextSource === 'managed') {
      if (tc.managedAvailable) {
        await runToolchainOp(tc.kind, () => client.setSource(tc.kind, { source: 'managed' }))
        return
      }
      await runInstallOrRepair(tc.kind, 'install')
      return
    }
    await runToolchainOp(tc.kind, () => client.setSource(tc.kind, { source: nextSource }))
  }

  const toolchainTitle = (kind: ToolchainKind): string => {
    if (kind === 'node') return tr('settings.toolchains.nodeTitle')
    if (kind === 'uv') return tr('settings.toolchains.uvTitle')
    return tr('settings.toolchains.cloudflaredTitle')
  }

  const sourceOptionItems = (tc: ToolchainKindStatus) => {
    const current = tc.selection.source
    const items: Array<{ value: ToolchainSource; title: string }> = []
    if (tc.bundledAvailable || current === 'bundled') {
      items.push({ value: 'bundled', title: tr('settings.toolchains.sources.bundled') })
    }
    if (tc.managedAvailable || current === 'managed') {
      items.push({ value: 'managed', title: tr('settings.toolchains.sources.managed') })
    }
    if (tc.system || current === 'system') {
      items.push({ value: 'system', title: tr('settings.toolchains.sources.system') })
    }
    items.push({ value: 'custom', title: tr('settings.toolchains.sources.custom') })
    items.push({ value: 'unconfigured', title: tr('settings.toolchains.sources.unconfigured') })
    return items
  }

  const toolchainList = (): ToolchainKindStatus[] => {
    const snap = toolchainSnapshot()
    return TOOLCHAIN_KINDS.map((kind) => snap?.[kind] ?? createPlaceholderToolchain(kind))
  }

  const isInstalling = (tc: ToolchainKindStatus) =>
    tc.install !== null && tc.install.phase !== 'idle'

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
            onChange={(val) => void updateAutoExtract(val)}
          />
        }
      >
        <If when={Boolean(ocrLoadError())}>
          <InlineError message={ocrLoadError()!} onRetry={() => void refresh()} />
        </If>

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
                  void updateOcrBackend(next)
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
            <View testID="ocr-cache-summary">
              <Badge
                label={`${tr('settings.ocr.cacheEntries')}: ${ocrStatus().cacheEntries} · ${tr('settings.ocr.cacheUsage')}: ${formatBytes(ocrStatus().cacheLogicalBytes)}`}
                variant="secondary"
              />
            </View>
          </View>
          <Button
            testID="ocr-clear-cache-btn"
            variant="outline"
            size="sm"
            icon="trash-2"
            disabled={clearingCache() || ocrStatus().cacheEntries === 0}
            label={tr('settings.ocr.clearCache')}
            onPress={() => {
              clearCacheError.set(null)
              clearCacheOpen.set(true)
            }}
          />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard
        title={tr('settings.toolchains.bannerAction')}
        description={tr('settings.toolchains.description')}
      >
        <If when={Boolean(toolchainLoadError())}>
          <InlineError message={toolchainLoadError()!} onRetry={() => void refresh()} />
        </If>

        <Each of={toolchainList()}>
          {(tc) => {
            const installing = () => isInstalling(tc())
            const isBusy = () => busyKind() === tc().kind || installing()
            const availabilityStatus = () =>
              tc().availability === 'ready'
                ? 'connected'
                : tc().availability === 'unconfigured'
                  ? 'idle'
                  : 'warning'
            const resolvedPathText = () => tc().resolvedPath || tc().selection.customPath || ''
            const progressInfo = () => computeInstallProgress(tc().install)
            const canRevert = () =>
              tc().bundledAvailable || (Boolean(tc().system) && tc().selection.source !== 'system')
            return (
              <View
                testID={`toolchain-card-${tc().kind}`}
                class="rounded-lg border border-border bg-background p-3 gap-2.5"
              >
                <View class="flex-row items-center justify-between gap-2 flex-wrap">
                  <View class="flex-row items-center gap-2 flex-wrap">
                    <Text class="text-sm font-medium text-foreground">
                      {toolchainTitle(tc().kind)}
                    </Text>
                    <StatusPill
                      status={availabilityStatus()}
                      label={
                        tc().availability === 'ready'
                          ? (tc().resolvedVersion ?? tr('settings.toolchains.availability.ready'))
                          : tr(`settings.toolchains.availability.${tc().availability}`)
                      }
                    />
                    <Badge
                      label={
                        tc().derived && tc().selection.source !== 'unconfigured'
                          ? tr('settings.toolchains.sources.autoNamed', {
                              source: tr(`settings.toolchains.sources.${tc().selection.source}`)
                            })
                          : tr(`settings.toolchains.sources.${tc().selection.source}`)
                      }
                      variant="outline"
                    />
                  </View>
                </View>

                <If when={Boolean(tc().system)}>
                  <View
                    testID={`toolchain-system-detected-${tc().kind}`}
                    class="rounded-md border border-success/30 bg-success-bg px-3 py-2 gap-0.5"
                  >
                    <Text class="text-xs font-medium text-success">
                      {tr('settings.toolchains.systemDetected', { path: tc().system!.path })}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.toolchains.systemDetectedHint')}
                    </Text>
                  </View>
                </If>

                <SettingsFieldRow
                  label={tr('settings.toolchains.source')}
                  control={
                    <View class="w-48">
                      <Select
                        testID={`toolchain-source-${tc().kind}`}
                        value={tc().selection.source}
                        items={sourceOptionItems(tc())}
                        disabled={isBusy()}
                        onChange={(val) => {
                          if (
                            val === 'bundled' ||
                            val === 'managed' ||
                            val === 'system' ||
                            val === 'custom' ||
                            val === 'unconfigured'
                          ) {
                            void changeToolchainSource(tc(), val)
                          }
                        }}
                      />
                    </View>
                  }
                />

                <If when={Boolean(tc().resolvedVersion) || Boolean(resolvedPathText())}>
                  <View class="gap-1 rounded-md border border-border/60 bg-card px-2.5 py-2">
                    <If when={Boolean(tc().resolvedVersion)}>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.toolchains.version')}: {tc().resolvedVersion}
                      </Text>
                    </If>
                    <If when={Boolean(resolvedPathText())}>
                      <Text class="text-xs font-mono text-foreground truncate">
                        {tr('settings.toolchains.path')}: {resolvedPathText()}
                      </Text>
                    </If>
                  </View>
                </If>

                <If
                  when={
                    tc().kind === 'node' &&
                    tc().availability === 'ready' &&
                    tc().ocrCompatible === false
                  }
                >
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.toolchains.ocrPinHint')}
                  </Text>
                </If>

                <If when={installing()}>
                  <View testID={`toolchain-progress-${tc().kind}`} class="gap-1.5">
                    <View class="flex-row items-center justify-between gap-2">
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.toolchains.installing')}
                      </Text>
                      <Text class="text-xs font-mono text-muted-foreground">
                        {progressInfo().label}
                      </Text>
                    </View>
                    <View class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
                      <View
                        class={
                          progressInfo().determinate
                            ? 'h-full rounded-full bg-primary transition-all duration-150'
                            : 'h-full rounded-full bg-primary animate-pulse'
                        }
                        style={{ width: `${progressInfo().percent}%` }}
                      />
                    </View>
                  </View>
                </If>

                <If when={Boolean(tc().install?.error)}>
                  <InlineError message={formatDownloadReason(tc().install!.error)} />
                </If>

                <View class="flex-row items-center gap-1.5 flex-wrap">
                  <Button
                    testID={`toolchain-install-${tc().kind}`}
                    variant={tc().availability !== 'ready' ? 'primary' : 'outline'}
                    size="sm"
                    icon="download"
                    label={tr('settings.toolchains.install')}
                    loading={busyKind() === tc().kind}
                    disabled={isBusy()}
                    onPress={() => void runInstallOrRepair(tc().kind, 'install')}
                  />
                  <If when={tc().selection.source === 'managed'}>
                    <Button
                      variant="outline"
                      size="sm"
                      label={tr('settings.toolchains.repair')}
                      disabled={isBusy()}
                      onPress={() => void runInstallOrRepair(tc().kind, 'repair')}
                    />
                  </If>
                  <If when={canRevert()}>
                    <Button
                      testID={`toolchain-revert-${tc().kind}`}
                      variant="outline"
                      size="sm"
                      icon="rotate-ccw"
                      label={tr('settings.toolchains.revert')}
                      disabled={isBusy()}
                      onPress={() =>
                        void runToolchainOp(tc().kind, () =>
                          createToolchainClient().revert(tc().kind)
                        )
                      }
                    />
                  </If>
                  <Button
                    variant="ghost"
                    size="sm"
                    icon="folder-open"
                    label={tr('settings.toolchains.sources.custom')}
                    disabled={isBusy()}
                    onPress={() =>
                      void runToolchainOp(tc().kind, () =>
                        createToolchainClient().pickCustom(tc().kind)
                      )
                    }
                  />
                  <If when={installing()}>
                    <Button
                      variant="ghost"
                      size="sm"
                      icon="x"
                      label={tr('settings.toolchains.cancelInstall')}
                      onPress={() =>
                        void createToolchainClient()
                          .cancelInstall(tc().kind)
                          .then(() => refresh())
                      }
                    />
                  </If>
                </View>
              </View>
            )
          }}
        </Each>
      </SettingsSectionCard>

      <ConfirmDialog
        open={clearCacheOpen()}
        title={tr('settings.ocr.clearCacheTitle')}
        description={
          clearCacheError()
            ? `${tr('settings.ocr.clearCacheDescription')} (${clearCacheError()})`
            : tr('settings.ocr.clearCacheDescription')
        }
        confirmLabel={tr('settings.ocr.clearCacheConfirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={clearingCache()}
        onConfirm={() => void confirmClearOcrCache()}
        onCancel={() => {
          if (!clearingCache()) clearCacheOpen.set(false)
        }}
      />
    </SettingsPageShell>
  )
}
