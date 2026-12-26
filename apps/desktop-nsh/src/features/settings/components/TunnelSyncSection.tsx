import { cleanup, Clipboard, effect, signal, Text, token, View } from 'nsh'
import type { SyncHostDeviceView } from '@shared/contracts/syncHost'
import type { SyncTunnelConfig } from '@shared/contracts/routes/syncHost.routes'
import type { SyncPeerStatus } from '@shared/contracts/routes/syncPeer.routes'
import type { ToolchainInstallProgress, ToolchainKindStatus } from '@shared/types/toolchains'
import { coreStatus, createToolchainClient, createTunnelSyncClient } from '../../../api'
import { settingsActiveSection } from '../../../stores/app'
import {
  Badge,
  Button,
  ConfirmDialog,
  Icon,
  InlineError,
  Input,
  pushToast,
  StatusPill,
  Switch,
  Tabs,
  TextArea,
  tr
} from '../../../ui'
import { SettingsSectionCard } from './SettingsPrimitives'

type HostStatusResponse = Awaited<
  ReturnType<ReturnType<typeof createTunnelSyncClient>['hostStatus']>
>

function formatMib(bytes: number): string {
  return `${(Math.max(0, bytes) / (1024 * 1024)).toFixed(1)} MiB`
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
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

function computeCloudflaredProgress(install: ToolchainInstallProgress | null): {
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

function resolveTunnelText(raw: string | null | undefined): string {
  if (!raw) return ''
  if (/^sync\.[a-zA-Z0-9_.-]+$/.test(raw)) {
    return tr(raw)
  }
  return raw
}

export function TunnelSyncSection() {
  const hostData = signal<HostStatusResponse | null>(null)
  const peerStatus = signal<SyncPeerStatus | null>(null)
  const devices = signal<SyncHostDeviceView[]>([])
  const cloudflaredStatus = signal<ToolchainKindStatus | null>(null)
  const cloudflaredInstallProgress = signal<ToolchainInstallProgress | null>(null)
  const installingCloudflared = signal(false)
  const busy = signal(false)
  const errorMsg = signal<string | null>(null)

  // Host configuration draft
  const tunnelMode = signal<SyncTunnelConfig['mode']>('quick')
  const hostPort = signal('48632')
  const hostPublicUrl = signal('')
  const hostTunnelToken = signal('')
  const enableConsentOpen = signal(false)

  // Device management
  const renamingDeviceId = signal<string | null>(null)
  const renameDraft = signal('')
  const pendingRevokeDevice = signal<SyncHostDeviceView | null>(null)

  // Peer pairing & transfer
  const pairFormOpen = signal(false)
  const pairingPayload = signal('')
  const peerDeviceName = signal('')
  const peerRequestWrite = signal(false)
  const peerIncrementOpen = signal(false)
  const peerOverwriteOpen = signal(false)
  const peerForgetOpen = signal(false)

  let hydrated = false
  let hostDraftHydrated = false
  let stopChanged: (() => void) | null = null
  let stopToolchain: (() => void) | null = null
  let stopToolchainProgress: (() => void) | null = null

  const detachListeners = () => {
    stopChanged?.()
    stopChanged = null
    stopToolchain?.()
    stopToolchain = null
    stopToolchainProgress?.()
    stopToolchainProgress = null
  }

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const client = createTunnelSyncClient()
      const [hStatus, pStatus, devRes, tcRes] = await Promise.all([
        client.hostStatus().catch(() => null),
        client.peerStatus().catch(() => null),
        client.devices().catch(() => ({ devices: [] as SyncHostDeviceView[] })),
        createToolchainClient()
          .getStatus()
          .catch(() => null)
      ])
      if (hStatus) {
        hostData.set(hStatus)
        if (!hostDraftHydrated) {
          hostDraftHydrated = true
          if (hStatus.status.configuredPort) {
            hostPort.set(String(hStatus.status.configuredPort))
          }
          if (hStatus.status.configuredPort || hStatus.status.enabled) {
            tunnelMode.set(hStatus.status.tunnelConfig.mode)
            hostPublicUrl.set(hStatus.status.tunnelConfig.publicUrl)
          }
        }
      }
      if (pStatus) peerStatus.set(pStatus)
      devices.set(devRes.devices ?? [])
      const cf = tcRes?.cloudflared ?? null
      cloudflaredStatus.set(cf)
      cloudflaredInstallProgress.set(cf?.install ?? null)
    } catch (err) {
      errorMsg.set(err instanceof Error ? err.message : tr('common.error.requestFailed'))
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        detachListeners()
        const tcClient = createToolchainClient()
        stopChanged = createTunnelSyncClient().onChanged(() => void refresh())
        stopToolchain = tcClient.onChanged(() => void refresh())
        stopToolchainProgress = tcClient.onProgress((progress) => {
          if (progress.kind !== 'cloudflared') return
          const nextInstall: ToolchainInstallProgress = {
            kind: progress.kind,
            phase: progress.phase,
            receivedBytes: progress.receivedBytes,
            totalBytes: progress.totalBytes,
            error: progress.error
          }
          cloudflaredInstallProgress.set(
            progress.phase === 'idle' && progress.error === null ? null : nextInstall
          )
        })
        void refresh()
      })
    } else if (!ready) {
      hydrated = false
      detachListeners()
    }
  })

  cleanup(() => {
    detachListeners()
  })

  const cloudflaredInstalling = () => {
    const prog = cloudflaredInstallProgress()
    return installingCloudflared() || (prog !== null && prog.phase !== 'idle')
  }

  const cloudflaredProgressInfo = () => computeCloudflaredProgress(cloudflaredInstallProgress())

  const installCloudflaredInline = async () => {
    if (cloudflaredInstalling() || coreStatus().state !== 'ready') return
    installingCloudflared.set(true)
    errorMsg.set(null)
    try {
      const res = await createToolchainClient().install('cloudflared')
      await refresh()
      if (res && res.status === 'cancelled') {
        return
      }
      pushToast({
        title: `${tr('settings.toolchains.cloudflaredTitle')} · ${tr('settings.toolchains.availability.ready')}`,
        tone: 'success'
      })
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
      await refresh()
    } finally {
      installingCloudflared.set(false)
    }
  }

  const cancelCloudflaredInstall = async () => {
    if (coreStatus().state !== 'ready') return
    await createToolchainClient()
      .cancelInstall('cloudflared')
      .catch(() => null)
    await refresh()
  }

  const runAction = async (fn: () => Promise<unknown>): Promise<boolean> => {
    if (busy() || coreStatus().state !== 'ready') return false
    busy.set(true)
    errorMsg.set(null)
    try {
      await fn()
      await refresh()
      return true
    } catch (err) {
      const msg = err instanceof Error ? err.message : tr('common.error.operationFailed')
      errorMsg.set(resolveTunnelText(msg))
      pushToast({
        title: tr('common.error.operationFailed'),
        description: resolveTunnelText(msg),
        tone: 'error'
      })
      return false
    } finally {
      busy.set(false)
    }
  }

  const hostRunning = () => Boolean(hostData()?.status.enabled)
  const tunnelState = () => hostData()?.status.tunnel ?? null
  const connectionUrl = () => tunnelState()?.publicUrl ?? ''
  const canShareConnection = () =>
    hostRunning() &&
    Boolean(connectionUrl()) &&
    (tunnelState()?.phase === 'connected' || tunnelState()?.phase === 'external')

  const activePairing = () => {
    const p = hostData()?.pairing ?? null
    return p && p.expiresAt > Date.now() ? p : null
  }

  const peerTransferring = () => {
    const phase = peerStatus()?.phase
    return (
      phase === 'pairing' ||
      phase === 'preparing' ||
      phase === 'downloading' ||
      phase === 'verifying' ||
      phase === 'importing'
    )
  }

  const confirmEnableHost = async () => {
    const parsedPort = Number(hostPort().trim())
    if (
      !hostPort().trim() ||
      !Number.isInteger(parsedPort) ||
      parsedPort < 1 ||
      parsedPort > 65535
    ) {
      errorMsg.set(tr('sync.tunnel.error.invalidPort'))
      return
    }
    const mode = tunnelMode()
    const ok = await runAction(() =>
      createTunnelSyncClient().setEnabled(
        true,
        parsedPort,
        true,
        {
          mode,
          publicUrl: mode === 'quick' ? '' : hostPublicUrl().trim(),
          token: mode === 'named' ? hostTunnelToken().trim() || undefined : undefined
        },
        true
      )
    )
    if (ok) {
      enableConsentOpen.set(false)
      hostTunnelToken.set('')
      pushToast({ title: tr('sync.tunnel.enable'), tone: 'success' })
    }
  }

  const copyPairingJson = () => {
    const pairing = activePairing()
    if (!pairing || !canShareConnection()) return
    const payload = JSON.stringify({ hostUrl: connectionUrl(), ...pairing })
    void Clipboard.writeText(payload)
    pushToast({ title: tr('sync.tunnel.copied'), tone: 'success', durationMs: 1800 })
  }

  const submitPairPeer = async () => {
    const raw = pairingPayload().trim()
    const name = peerDeviceName().trim()
    if (!raw || !name) {
      errorMsg.set(tr('sync.tunnel.error.invalidPairing'))
      return
    }
    let parsed: { hostUrl?: unknown; hostId?: unknown; code?: unknown }
    try {
      parsed = JSON.parse(raw) as { hostUrl?: unknown; hostId?: unknown; code?: unknown }
    } catch {
      errorMsg.set(tr('sync.tunnel.error.invalidPairing'))
      return
    }
    if (
      typeof parsed.hostUrl !== 'string' ||
      typeof parsed.hostId !== 'string' ||
      typeof parsed.code !== 'string'
    ) {
      errorMsg.set(tr('sync.tunnel.error.invalidPairing'))
      return
    }
    const ok = await runAction(() =>
      createTunnelSyncClient().pair({
        hostUrl: parsed.hostUrl as string,
        hostId: parsed.hostId as string,
        code: parsed.code as string,
        deviceName: name,
        bidirectional: peerRequestWrite()
      })
    )
    if (ok) {
      pairingPayload.set('')
      peerRequestWrite.set(false)
      pairFormOpen.set(false)
      pushToast({ title: tr('sync.tunnel.pair'), tone: 'success' })
    }
  }

  const activeDeviceCount = () => devices().filter((d) => !d.revoked).length

  return (
    <SettingsSectionCard
      title={tr('sync.tunnel.title')}
      description={tr('sync.tunnel.description')}
      action={
        <View class="flex-row items-center gap-2 flex-wrap">
          <Badge
            label={
              cloudflaredStatus()?.availability === 'ready' && cloudflaredStatus()?.resolvedVersion
                ? `cloudflared ${cloudflaredStatus()!.resolvedVersion}`
                : `cloudflared: ${tr(`settings.toolchains.availability.${cloudflaredStatus()?.availability ?? 'unconfigured'}`)}`
            }
            variant={cloudflaredStatus()?.availability === 'ready' ? 'success' : 'outline'}
          />
          <Button
            variant="ghost"
            size="sm"
            icon="wrench"
            label={tr('sync.tunnel.manageToolchain')}
            onPress={() => settingsActiveSection.set('ocr')}
          />
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            loading={busy()}
            label={tr('mcp.tools.refresh')}
            onPress={() => void refresh()}
          />
        </View>
      }
    >
      <If when={Boolean(errorMsg())}>
        <InlineError message={errorMsg()!} />
      </If>

      <If
        when={
          cloudflaredStatus()?.availability !== 'ready' ||
          cloudflaredInstalling() ||
          Boolean(cloudflaredInstallProgress()?.error)
        }
      >
        <View
          testID="tunnel-cloudflared-missing-callout"
          class="rounded-lg border border-warning/50 bg-warning-bg p-3 gap-2.5"
        >
          <View class="flex-row items-start gap-2">
            <Icon
              name="alert-triangle"
              size={16}
              color={token('warning')}
              class="mt-0.5 shrink-0"
            />
            <View class="flex-1 min-w-0 gap-0.5">
              <Text class="text-xs font-medium text-foreground">
                {tr('settings.toolchains.cloudflaredTitle')} ·{' '}
                {tr(
                  `settings.toolchains.availability.${cloudflaredStatus()?.availability ?? 'unconfigured'}`
                )}
              </Text>
              <Text class="text-xs text-muted-foreground">{tr('sync.tunnel.installHelp')}</Text>
            </View>
          </View>

          <If when={cloudflaredInstalling()}>
            <View testID="tunnel-cloudflared-progress" class="gap-1.5">
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-xs text-muted-foreground">
                  {tr('settings.toolchains.installing')}
                </Text>
                <Text class="text-xs font-mono text-muted-foreground">
                  {cloudflaredProgressInfo().label}
                </Text>
              </View>
              <View class="h-1.5 w-full rounded-full bg-muted overflow-hidden">
                <View
                  class={
                    cloudflaredProgressInfo().determinate
                      ? 'h-full rounded-full bg-primary transition-all duration-150'
                      : 'h-full rounded-full bg-primary animate-pulse'
                  }
                  style={{ width: `${cloudflaredProgressInfo().percent}%` }}
                />
              </View>
            </View>
          </If>

          <If when={Boolean(cloudflaredInstallProgress()?.error)}>
            <InlineError message={formatDownloadReason(cloudflaredInstallProgress()!.error)} />
          </If>

          <View class="flex-row items-center gap-2 flex-wrap">
            <Button
              testID="tunnel-install-cloudflared-btn"
              variant="primary"
              size="sm"
              icon="download"
              loading={cloudflaredInstalling()}
              disabled={cloudflaredInstalling()}
              label={tr('settings.toolchains.install')}
              onPress={() => void installCloudflaredInline()}
            />
            <If when={cloudflaredInstalling()}>
              <Button
                testID="tunnel-cancel-cloudflared-btn"
                variant="outline"
                size="sm"
                icon="x"
                label={tr('settings.toolchains.cancelInstall')}
                onPress={() => void cancelCloudflaredInstall()}
              />
            </If>
            <Button
              testID="tunnel-manage-toolchain-btn"
              variant="outline"
              size="sm"
              icon="wrench"
              label={tr('sync.tunnel.manageToolchain')}
              onPress={() => settingsActiveSection.set('ocr')}
            />
          </View>
        </View>
      </If>

      {/* Host Role */}
      <View
        testID="tunnel-sync-host-section"
        class="rounded-lg border border-border bg-background p-3 gap-3"
      >
        <View class="flex-row items-center justify-between gap-2 flex-wrap">
          <View class="flex-1 min-w-0 gap-0.5">
            <View class="flex-row items-center gap-2 flex-wrap">
              <Text class="text-sm font-medium text-foreground">{tr('sync.tunnel.host')}</Text>
              <StatusPill
                status={
                  hostRunning()
                    ? tunnelState()?.phase === 'connected' || tunnelState()?.phase === 'external'
                      ? 'connected'
                      : tunnelState()?.phase === 'failed'
                        ? 'error'
                        : 'connecting'
                    : 'idle'
                }
                label={tr(`sync.tunnel.connector.${tunnelState()?.phase ?? 'stopped'}`)}
              />
              <Badge
                label={`${tr('sync.tunnel.devices')}: ${activeDeviceCount()}`}
                variant="secondary"
              />
            </View>
            <If when={canShareConnection()}>
              <Text class="text-xs font-mono text-muted-foreground truncate">
                {connectionUrl()}
              </Text>
            </If>
          </View>
          <View class="flex-row items-center gap-1.5 shrink-0">
            <If when={hostRunning()}>
              <Button
                variant="outline"
                size="sm"
                icon="refresh-cw"
                disabled={busy()}
                label={tr('sync.tunnel.publishSnapshot')}
                onPress={() => void runAction(() => createTunnelSyncClient().publish())}
              />
              <Button
                testID="tunnel-host-disable-btn"
                variant="outline"
                size="sm"
                disabled={busy()}
                label={tr('sync.tunnel.disable')}
                onPress={() => void runAction(() => createTunnelSyncClient().setEnabled(false))}
              />
            </If>
            <If when={!hostRunning()}>
              <Button
                testID="tunnel-host-enable-btn"
                variant="primary"
                size="sm"
                disabled={
                  busy() ||
                  (tunnelMode() !== 'external' && cloudflaredStatus()?.availability !== 'ready')
                }
                label={tr('sync.tunnel.enable')}
                onPress={() => {
                  errorMsg.set(null)
                  enableConsentOpen.set(true)
                }}
              />
            </If>
          </View>
        </View>

        <If when={!hostRunning()}>
          <View class="gap-2.5 pt-2 border-t border-border/60">
            <Tabs
              value={tunnelMode()}
              items={[
                { id: 'quick', label: tr('sync.tunnel.modes.quick') },
                { id: 'named', label: tr('sync.tunnel.modes.named') },
                { id: 'external', label: tr('sync.tunnel.modes.external') }
              ]}
              onChange={(id) => {
                if (id === 'quick' || id === 'named' || id === 'external') tunnelMode.set(id)
              }}
            />
            <If when={tunnelMode() !== 'quick'}>
              <View class="flex-row gap-2 flex-wrap">
                <Input
                  label={tr('sync.tunnel.publicUrl')}
                  value={hostPublicUrl()}
                  placeholder="https://sync.example.com"
                  class="flex-1 min-w-44"
                  onChange={(v) => hostPublicUrl.set(v)}
                />
                <If when={tunnelMode() === 'named'}>
                  <Input
                    label={tr('sync.tunnel.tunnelToken')}
                    masked
                    value={hostTunnelToken()}
                    placeholder={
                      hostData()?.status.hasTunnelToken ? tr('sync.tunnel.tokenSaved') : ''
                    }
                    class="flex-1 min-w-44"
                    onChange={(v) => hostTunnelToken.set(v)}
                  />
                </If>
              </View>
            </If>
            <View class="w-36">
              <Input
                label={tr('sync.tunnel.port')}
                value={hostPort()}
                onChange={(v) => hostPort.set(v)}
              />
            </View>
          </View>
        </If>

        <If when={hostRunning()}>
          <If when={Boolean(tunnelState()?.error)}>
            <InlineError message={resolveTunnelText(tunnelState()!.error)} />
          </If>

          <View class="gap-2 pt-2 border-t border-border/60">
            <View class="flex-row items-center justify-between gap-2 flex-wrap">
              <Text class="text-xs font-medium text-foreground">
                {tr('sync.tunnel.pairingCode')}
              </Text>
              <Button
                testID="tunnel-create-code-btn"
                variant="outline"
                size="sm"
                icon="key"
                disabled={busy() || !canShareConnection()}
                label={
                  activePairing()
                    ? tr('sync.tunnel.newConnection')
                    : tr('sync.tunnel.createConnection')
                }
                onPress={() => void runAction(() => createTunnelSyncClient().createCode())}
              />
            </View>

            <If when={Boolean(activePairing()) && canShareConnection()}>
              <View class="rounded-md border border-border bg-card p-2.5 gap-1.5">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-sm font-mono font-semibold text-foreground">
                    {activePairing()!.code}
                  </Text>
                  <Button
                    variant="outline"
                    size="sm"
                    icon="copy"
                    label={tr('sync.tunnel.copyConnection')}
                    onPress={copyPairingJson}
                  />
                </View>
                <Text class="text-xs font-mono text-muted-foreground">
                  {connectionUrl()} ·{' '}
                  {tr('sync.tunnel.expires', {
                    time: new Date(activePairing()!.expiresAt).toLocaleTimeString()
                  })}
                </Text>
              </View>
            </If>
          </View>

          {/* Paired Devices List */}
          <View class="gap-2 pt-2 border-t border-border/60">
            <Text class="text-xs font-medium text-foreground">
              {tr('sync.tunnel.devices')} ({activeDeviceCount()})
            </Text>
            <If when={devices().length === 0}>
              <Text class="text-xs text-muted-foreground">{tr('sync.tunnel.noPairedDevices')}</Text>
            </If>
            <Each of={devices()}>
              {(dev) => (
                <View
                  testID={`tunnel-device-${dev().deviceId}`}
                  class="rounded-md border border-border bg-card p-2.5 gap-2"
                >
                  <If when={renamingDeviceId() === dev().deviceId}>
                    <View class="flex-row items-center gap-2">
                      <Input
                        value={renameDraft()}
                        class="flex-1"
                        onChange={(v) => renameDraft.set(v)}
                      />
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={busy() || !renameDraft().trim()}
                        label={tr('common.save')}
                        onPress={() =>
                          void runAction(async () => {
                            await createTunnelSyncClient().rename(
                              dev().deviceId,
                              renameDraft().trim()
                            )
                            renamingDeviceId.set(null)
                          })
                        }
                      />
                      <Button
                        variant="ghost"
                        size="sm"
                        label={tr('common.cancel')}
                        onPress={() => renamingDeviceId.set(null)}
                      />
                    </View>
                  </If>
                  <If when={renamingDeviceId() !== dev().deviceId}>
                    <View class="flex-row items-center justify-between gap-2 flex-wrap">
                      <View class="flex-1 min-w-0 gap-0.5">
                        <View class="flex-row items-center gap-1.5 flex-wrap">
                          <Text class="text-xs font-medium text-foreground">{dev().name}</Text>
                          <If when={dev().revoked}>
                            <Badge label={tr('sync.tunnel.revoked')} variant="destructive" />
                          </If>
                          <If when={!dev().revoked}>
                            <Badge
                              label={
                                dev().writable
                                  ? tr('sync.tunnel.writeAllowed')
                                  : tr('sync.tunnel.readOnly')
                              }
                              variant={dev().writable ? 'info' : 'outline'}
                            />
                          </If>
                        </View>
                        <Text class="text-xs text-muted-foreground">
                          {dev().lastSeenAt
                            ? tr('sync.tunnel.lastSeen', {
                                time: new Date(dev().lastSeenAt!).toLocaleString()
                              })
                            : tr('sync.tunnel.neverSeen')}
                        </Text>
                      </View>
                      <View class="flex-row items-center gap-1 shrink-0">
                        <If when={!dev().revoked && dev().requestedWrite}>
                          <Button
                            variant="outline"
                            size="sm"
                            disabled={busy() || !hostData()?.status.allowWrites}
                            label={
                              dev().writable
                                ? tr('sync.tunnel.removeWrite')
                                : tr('sync.tunnel.allowWrite')
                            }
                            onPress={() =>
                              void runAction(() =>
                                createTunnelSyncClient().setDeviceWritable(
                                  dev().deviceId,
                                  !dev().writable
                                )
                              )
                            }
                          />
                        </If>
                        <Button
                          variant="ghost"
                          size="sm"
                          disabled={busy()}
                          label={tr('sync.tunnel.rename')}
                          onPress={() => {
                            renamingDeviceId.set(dev().deviceId)
                            renameDraft.set(dev().name)
                          }}
                        />
                        <If when={!dev().revoked}>
                          <Button
                            variant="ghost"
                            size="sm"
                            disabled={busy()}
                            label={tr('sync.tunnel.revoke')}
                            onPress={() => pendingRevokeDevice.set(dev())}
                          />
                        </If>
                      </View>
                    </View>
                  </If>
                </View>
              )}
            </Each>
          </View>
        </If>
      </View>

      {/* Peer / Client Role */}
      <View
        testID="tunnel-sync-peer-section"
        class="rounded-lg border border-border bg-background p-3 gap-3"
      >
        <View class="flex-row items-center justify-between gap-2 flex-wrap">
          <View class="flex-1 min-w-0 gap-0.5">
            <View class="flex-row items-center gap-2 flex-wrap">
              <Text class="text-sm font-medium text-foreground">{tr('sync.tunnel.peer')}</Text>
              <StatusPill
                status={
                  peerStatus()?.paired
                    ? peerStatus()?.phase === 'failed'
                      ? 'error'
                      : peerTransferring()
                        ? 'connecting'
                        : 'connected'
                    : 'idle'
                }
                label={
                  peerStatus()?.paired
                    ? tr(`sync.tunnel.phase.${peerStatus()!.phase}`)
                    : tr('sync.tunnel.notPairedStatus')
                }
              />
            </View>
            <If when={Boolean(peerStatus()?.paired)}>
              <Text class="text-xs font-mono text-muted-foreground truncate">
                {peerStatus()!.hostUrl} ({peerStatus()!.deviceName})
              </Text>
            </If>
          </View>

          <View class="flex-row items-center gap-1.5 shrink-0">
            <If when={!peerStatus()?.paired}>
              <Button
                testID="tunnel-peer-pair-toggle-btn"
                variant="outline"
                size="sm"
                icon="link"
                disabled={busy() || peerTransferring()}
                label={tr('sync.tunnel.pair')}
                onPress={() => pairFormOpen.update((v) => !v)}
              />
            </If>
            <If when={Boolean(peerStatus()?.paired)}>
              <Button
                testID="tunnel-peer-sync-now-btn"
                variant="primary"
                size="sm"
                icon="refresh-cw"
                disabled={busy() || peerTransferring()}
                label={tr('sync.tunnel.pull')}
                onPress={() => void runAction(() => createTunnelSyncClient().syncNow())}
              />
              <If when={peerTransferring()}>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={peerStatus()?.phase === 'importing'}
                  label={tr('common.cancel')}
                  onPress={() => void runAction(() => createTunnelSyncClient().cancel())}
                />
              </If>
            </If>
          </View>
        </View>

        <If when={!peerStatus()?.paired && pairFormOpen()}>
          <View class="gap-2.5 pt-2 border-t border-border/60">
            <TextArea
              label={tr('sync.tunnel.pairingPayload')}
              value={pairingPayload()}
              placeholder='{"hostUrl":"https://...","hostId":"...","code":"..."}'
              minHeight={68}
              onChange={(v) => pairingPayload.set(v)}
            />
            <View class="flex-row items-end gap-2">
              <Input
                label={tr('sync.tunnel.deviceName')}
                value={peerDeviceName()}
                placeholder={tr('sync.tunnel.deviceName')}
                class="flex-1"
                onChange={(v) => peerDeviceName.set(v)}
              />
              <Button
                variant="primary"
                size="md"
                loading={busy()}
                disabled={!pairingPayload().trim() || !peerDeviceName().trim()}
                label={tr('sync.tunnel.confirmConnect')}
                onPress={() => void submitPairPeer()}
              />
            </View>
            <View class="flex-row items-center justify-between gap-2">
              <Text class="text-xs text-muted-foreground">{tr('sync.tunnel.requestWrite')}</Text>
              <Switch
                checked={peerRequestWrite()}
                disabled={busy()}
                onChange={(v) => peerRequestWrite.set(v)}
              />
            </View>
          </View>
        </If>

        <If when={Boolean(peerStatus()?.paired)}>
          <View class="gap-2 pt-2 border-t border-border/60">
            <If when={Boolean(peerStatus()?.requestedWrite)}>
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-1">
                  <Text class="text-xs font-medium text-foreground">
                    {tr('sync.tunnel.automatic')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {tr('sync.tunnel.automaticHelp')}
                  </Text>
                </View>
                <Switch
                  checked={Boolean(peerStatus()?.automatic?.enabled)}
                  disabled={busy() || peerTransferring()}
                  onChange={(enabled) =>
                    void runAction(() => createTunnelSyncClient().setAutomatic(enabled))
                  }
                />
              </View>
            </If>

            <If when={peerTransferring() && (peerStatus()?.total ?? 0) > 0}>
              <Text class="text-xs text-muted-foreground">
                {tr(`sync.tunnel.phase.${peerStatus()!.phase}`)} {formatMib(peerStatus()!.received)}{' '}
                / {formatMib(peerStatus()!.total)}
              </Text>
            </If>

            <If when={Boolean(peerStatus()?.lastSuccessAt)}>
              <Text class="text-xs text-muted-foreground">
                {tr('sync.tunnel.lastSuccess', {
                  time: new Date(peerStatus()!.lastSuccessAt!).toLocaleString()
                })}
              </Text>
            </If>

            <If when={Boolean(peerStatus()?.error)}>
              <InlineError message={resolveTunnelText(peerStatus()!.error)} />
            </If>

            <View class="flex-row items-center gap-2 flex-wrap pt-1">
              <Button
                variant="outline"
                size="sm"
                disabled={busy() || peerTransferring()}
                label={tr('sync.tunnel.importFullBackup')}
                onPress={() => peerIncrementOpen.set(true)}
              />
              <Button
                variant="outline"
                size="sm"
                disabled={busy() || peerTransferring()}
                label={tr('sync.tunnel.overwrite')}
                onPress={() => peerOverwriteOpen.set(true)}
              />
              <Button
                testID="tunnel-peer-forget-btn"
                variant="destructive"
                size="sm"
                icon="trash-2"
                disabled={busy() || peerTransferring()}
                label={tr('sync.tunnel.forget')}
                onPress={() => peerForgetOpen.set(true)}
              />
            </View>
          </View>
        </If>
      </View>

      <ConfirmDialog
        open={enableConsentOpen()}
        title={tr('sync.tunnel.enable')}
        description={tr('sync.tunnel.consent')}
        confirmLabel={tr('sync.tunnel.enable')}
        cancelLabel={tr('common.cancel')}
        loading={busy()}
        onConfirm={() => void confirmEnableHost()}
        onCancel={() => {
          if (!busy()) enableConsentOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={Boolean(pendingRevokeDevice())}
        title={tr('sync.tunnel.revoke')}
        description={
          pendingRevokeDevice()
            ? tr('sync.tunnel.revokeConfirm', { name: pendingRevokeDevice()!.name })
            : ''
        }
        confirmLabel={tr('sync.tunnel.revoke')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={busy()}
        onConfirm={() => {
          const dev = pendingRevokeDevice()
          if (!dev) return
          void runAction(() => createTunnelSyncClient().revoke(dev.deviceId)).then((ok) => {
            if (ok) pendingRevokeDevice.set(null)
          })
        }}
        onCancel={() => {
          if (!busy()) pendingRevokeDevice.set(null)
        }}
      />

      <ConfirmDialog
        open={peerIncrementOpen()}
        title={tr('sync.tunnel.importFullBackup')}
        description={tr('sync.tunnel.fullBackupWarning')}
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        loading={busy()}
        onConfirm={() =>
          void runAction(() => createTunnelSyncClient().pull('increment')).then((ok) => {
            if (ok) peerIncrementOpen.set(false)
          })
        }
        onCancel={() => {
          if (!busy()) peerIncrementOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={peerOverwriteOpen()}
        title={tr('sync.tunnel.overwrite')}
        description={tr('sync.tunnel.overwriteWarning')}
        confirmLabel={tr('sync.tunnel.overwrite')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={busy()}
        onConfirm={() =>
          void runAction(() => createTunnelSyncClient().pull('overwrite', true)).then((ok) => {
            if (ok) peerOverwriteOpen.set(false)
          })
        }
        onCancel={() => {
          if (!busy()) peerOverwriteOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={peerForgetOpen()}
        title={tr('sync.tunnel.forget')}
        description={tr('sync.tunnel.forgetConfirm')}
        confirmLabel={tr('sync.tunnel.forget')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={busy()}
        onConfirm={() =>
          void runAction(() => createTunnelSyncClient().forget()).then((ok) => {
            if (ok) peerForgetOpen.set(false)
          })
        }
        onCancel={() => {
          if (!busy()) peerForgetOpen.set(false)
        }}
      />
    </SettingsSectionCard>
  )
}
