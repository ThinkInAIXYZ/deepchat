import { effect, platform, Scroll, signal, Text, View } from 'nsh'
import {
  FREEFALL_PLUGIN_ID,
  isComputerUsePluginId,
  type PluginListItem
} from '@shared/types/plugin'
import { coreStatus, createPluginClient, offlinePreviewMode } from '../../api'
import { openSettingsSection } from '../../stores/app'
import { pluginsHubOpen } from '../../stores/uiLayoutStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  StatusPill,
  tr
} from '../../ui'
import { openFreefallPermissionGuide } from '../computer-use/FreefallPermissionGuideDialog'

export interface PluginSettingsDialogProps {
  open: boolean
  pluginId: string | null
  pluginName: string
  onClose: () => void
  onChanged?: () => void
}

/**
 * Controlled dialog replacing Electron's `pluginSettingsWindow.ts`.
 * Plugins can never open unowned native windows; all configuration stays inside this host-owned surface.
 */
export function PluginSettingsDialog(props: PluginSettingsDialogProps) {
  const detail = signal<PluginListItem | null>(null)
  const loading = signal(false)
  const pending = signal(false)
  const errorMessage = signal<string | null>(null)
  const varDrafts = signal<Record<string, string>>({})
  const runtimeFeedback = signal<{ ok: boolean; message: string } | null>(null)
  const uninstallConfirmOpen = signal(false)

  const loadPluginDetail = async (id: string) => {
    if (coreStatus().state !== 'ready') {
      detail.set(null)
      if (!offlinePreviewMode()) {
        errorMessage.set(tr('settings.plugins.loadFailed'))
      }
      return
    }
    loading.set(true)
    errorMessage.set(null)
    try {
      const next = await createPluginClient().getPlugin(id)
      detail.set(next ?? null)
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.loadFailed'))
    } finally {
      loading.set(false)
    }
  }

  effect(() => {
    const isOpen = props.open
    const id = props.pluginId
    queueMicrotask(() => {
      if (isOpen && id) {
        varDrafts.set({})
        runtimeFeedback.set(null)
        errorMessage.set(null)
        void loadPluginDetail(id)
      } else if (!isOpen) {
        detail.set(null)
        varDrafts.set({})
        runtimeFeedback.set(null)
        errorMessage.set(null)
      }
    })
  })

  const setDraftValue = (fieldKey: string, val: string) => {
    varDrafts.update((map) => ({ ...map, [fieldKey]: val }))
  }

  const saveMcpVariables = async (pluginId: string, serverKey: string, requiredVars: string[]) => {
    if (pending()) return
    if (coreStatus().state !== 'ready') {
      errorMessage.set(tr('settings.plugins.actionFailed'))
      return
    }
    const payload: Record<string, string> = {}
    for (const varName of requiredVars) {
      const val = (varDrafts()[`${serverKey}:${varName}`] ?? '').trim()
      if (val) {
        payload[varName] = val
      }
    }
    if (Object.keys(payload).length === 0) {
      errorMessage.set(tr('settings.userPlugins.requiredVariables'))
      return
    }

    pending.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().configureMcp(pluginId, serverKey, payload)
      if (!res.ok) {
        throw new Error(res.error || tr('settings.plugins.actionFailed'))
      }
      if (res.status) {
        detail.set(res.status)
      } else {
        await loadPluginDetail(pluginId)
      }
      // Clear masked secret drafts after persistence
      varDrafts.update((map) => {
        const next = { ...map }
        for (const varName of requiredVars) {
          delete next[`${serverKey}:${varName}`]
        }
        return next
      })
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 2000 })
      props.onChanged?.()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const runRuntimeAction = async (actionId: 'runtime.test' | 'runtime.retry') => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    runtimeFeedback.set(null)
    try {
      const res = await createPluginClient().invokeAction({
        pluginId: current.id,
        actionId
      })
      if (res.status) {
        detail.set(res.status)
      } else {
        await loadPluginDetail(current.id)
      }
      if (res.ok) {
        runtimeFeedback.set({
          ok: true,
          message: tr('settings.plugins.runtimeTestPassed')
        })
      } else {
        runtimeFeedback.set({
          ok: false,
          message: tr('settings.plugins.runtimeTestFailed', {
            error: res.error || tr('settings.plugins.actionFailed')
          })
        })
      }
    } catch (err) {
      runtimeFeedback.set({
        ok: false,
        message: tr('settings.plugins.runtimeTestFailed', {
          error: err instanceof Error ? err.message : String(err)
        })
      })
    } finally {
      pending.set(false)
    }
  }

  const retryHookInvocation = async (invocationId: string) => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    try {
      await createPluginClient().retryHook(current.id, invocationId)
      await loadPluginDetail(current.id)
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const confirmUninstall = async () => {
    const current = detail()
    if (!current || pending() || coreStatus().state !== 'ready') return
    pending.set(true)
    errorMessage.set(null)
    try {
      const res = await createPluginClient().uninstallUserPlugin(current.id)
      if (!res.ok) {
        throw new Error(res.error || tr('settings.plugins.actionFailed'))
      }
      uninstallConfirmOpen.set(false)
      pushToast({
        title: `${tr('settings.userPlugins.uninstall')}: ${current.name}`,
        tone: 'success'
      })
      props.onChanged?.()
      props.onClose()
    } catch (err) {
      errorMessage.set(err instanceof Error ? err.message : tr('settings.plugins.actionFailed'))
    } finally {
      pending.set(false)
    }
  }

  const isFreefall = () =>
    props.pluginId === FREEFALL_PLUGIN_ID || props.pluginId === 'official-freefall'

  const isComputerUse = () => Boolean(props.pluginId && isComputerUsePluginId(props.pluginId))

  return (
    <>
      <Dialog
        open={props.open}
        testID="plugin-settings-dialog"
        title={props.pluginName || props.pluginId || tr('routes.plugins')}
        description={
          detail()
            ? `${detail()!.publisher} · v${detail()!.version} · ${detail()!.id}`
            : (props.pluginId ?? '')
        }
        width={620}
        onClose={props.onClose}
        footer={
          <>
            <If when={Boolean(detail()?.userPlugin)}>
              <Button
                testID="plugin-uninstall-btn"
                variant="destructive"
                size="sm"
                icon="trash-2"
                label={tr('settings.userPlugins.uninstall')}
                disabled={pending()}
                onPress={() => uninstallConfirmOpen.set(true)}
              />
            </If>
            <Button
              variant="outline"
              size="sm"
              label={tr('settings.userPlugins.manageMcp')}
              onPress={() => {
                props.onClose()
                pluginsHubOpen.set(false)
                openSettingsSection('mcp')
              }}
            />
            <Button
              variant="primary"
              size="sm"
              label={tr('common.close')}
              onPress={props.onClose}
            />
          </>
        }
      >
        <Scroll style={{ maxHeight: 420 }}>
          <View class="gap-3 pr-1">
            <If when={loading()}>
              <Text class="text-xs text-muted-foreground py-4">{tr('common.loading')}</Text>
            </If>

            <If when={errorMessage()}>{(err) => <InlineError message={err()} />}</If>

            <If when={Boolean(detail()?.activationError)}>
              <InlineError message={detail()!.activationError!} />
            </If>

            <If when={isFreefall() && platform.os === 'macos'}>
              <View class="rounded-lg border border-border bg-muted/30 p-3 flex-row items-center justify-between gap-3">
                <View class="gap-0.5 flex-1">
                  <Text class="text-xs font-semibold text-foreground">
                    {tr('settings.plugins.freefallPermissions.title')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.pluginsHub.freefallDescription')}
                  </Text>
                </View>
                <Button
                  testID="plugin-settings-freefall-guide-btn"
                  variant="outline"
                  size="sm"
                  icon="shield-check"
                  label={tr('settings.plugins.freefallPermissions.openSettings')}
                  onPress={() => openFreefallPermissionGuide()}
                />
              </View>
            </If>

            <If when={detail()?.userPlugin}>
              {(userPlugin) => (
                <View class="gap-3">
                  <View class="rounded-lg border border-border bg-card p-3 gap-1">
                    <Text class="text-xs font-semibold text-foreground">
                      {tr('settings.userPlugins.source')}
                    </Text>
                    <Text class="text-xs font-mono text-muted-foreground">
                      {(() => {
                        const src = userPlugin().source
                        return src.kind === 'git' ? src.url : src.path
                      })()}
                    </Text>
                    <If when={Boolean(userPlugin().package.description)}>
                      <Text class="text-xs text-muted-foreground">
                        {userPlugin().package.description}
                      </Text>
                    </If>
                    <Text class="text-xs font-mono text-muted-foreground">
                      SHA-256: {userPlugin().digest}
                    </Text>
                  </View>

                  <If when={userPlugin().package.mcpServers.length > 0}>
                    <View class="rounded-lg border border-border bg-card p-3 gap-3">
                      <View class="gap-1">
                        <Text class="text-xs font-semibold text-foreground">
                          {`MCP · ${
                            userPlugin().selection.mcp
                              ? tr('settings.userPlugins.selected')
                              : tr('settings.userPlugins.notSelected')
                          }`}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {tr('settings.userPlugins.mcpSetupDescription')}
                        </Text>
                      </View>

                      <Each of={userPlugin().package.mcpServers}>
                        {(server) => {
                          const serverKey = () => `${detail()!.id}.${server().name}`
                          const missingVars = () => userPlugin().setup[serverKey()] ?? []
                          return (
                            <View class="rounded-md border border-border/70 bg-background p-3 gap-2">
                              <View class="flex-row items-center justify-between gap-2">
                                <Text class="text-xs font-semibold text-foreground">
                                  {`${server().name} · ${server().type}`}
                                </Text>
                                <Badge
                                  label={
                                    missingVars().length === 0
                                      ? tr('settings.data.providerImport.badges.configured')
                                      : tr('settings.plugins.freefallPermissions.states.missing')
                                  }
                                  variant={missingVars().length === 0 ? 'success' : 'warning'}
                                />
                              </View>
                              <Text class="text-xs font-mono text-muted-foreground">
                                {server().url ??
                                  [server().command, ...(server().args ?? [])]
                                    .filter(Boolean)
                                    .join(' ')}
                              </Text>

                              <If when={server().requiredVariables.length > 0}>
                                <View class="gap-2 pt-1">
                                  <Each of={server().requiredVariables}>
                                    {(varName) => {
                                      const fieldKey = () => `${serverKey()}:${varName()}`
                                      const isConfigured = () => !missingVars().includes(varName())
                                      return (
                                        <View class="gap-1">
                                          <View class="flex-row items-center justify-between">
                                            <Text class="text-xs font-medium text-foreground">
                                              {varName()}
                                            </Text>
                                            <Badge
                                              label={
                                                isConfigured()
                                                  ? tr(
                                                      'settings.data.providerImport.badges.configured'
                                                    )
                                                  : tr(
                                                      'settings.plugins.freefallPermissions.states.missing'
                                                    )
                                              }
                                              variant={isConfigured() ? 'success' : 'outline'}
                                            />
                                          </View>
                                          <Input
                                            testID={`plugin-mcp-var-${varName()}`}
                                            masked
                                            value={varDrafts()[fieldKey()] ?? ''}
                                            placeholder={
                                              isConfigured()
                                                ? '••••••••'
                                                : tr('settings.userPlugins.requiredVariables')
                                            }
                                            readonly={pending() || !detail()?.enabled}
                                            onChange={(v) => setDraftValue(fieldKey(), v)}
                                          />
                                        </View>
                                      )
                                    }}
                                  </Each>
                                  <View class="flex-row justify-end">
                                    <Button
                                      testID={`plugin-mcp-save-${server().name}`}
                                      variant="primary"
                                      size="sm"
                                      label={tr('settings.userPlugins.saveMcp')}
                                      loading={pending()}
                                      disabled={pending() || !detail()?.enabled}
                                      onPress={() =>
                                        void saveMcpVariables(
                                          detail()!.id,
                                          serverKey(),
                                          server().requiredVariables
                                        )
                                      }
                                    />
                                  </View>
                                </View>
                              </If>
                            </View>
                          )
                        }}
                      </Each>
                    </View>
                  </If>

                  <If when={userPlugin().package.hooks.length > 0}>
                    <View class="rounded-lg border border-border bg-card p-3 gap-2">
                      <Text class="text-xs font-semibold text-foreground">
                        {`${tr('settings.userPlugins.hooks')} · ${
                          userPlugin().selection.hooks
                            ? tr('settings.userPlugins.reviewed')
                            : tr('settings.userPlugins.notSelected')
                        }`}
                      </Text>
                      <If when={userPlugin().diagnostics.length === 0}>
                        <Text class="text-xs text-muted-foreground">
                          {tr('settings.userPlugins.noInvocations')}
                        </Text>
                      </If>
                      <Each of={userPlugin().diagnostics}>
                        {(diag) => (
                          <View class="flex-row items-center justify-between gap-2 border-t border-border/60 pt-2">
                            <View class="flex-1 min-w-0">
                              <Text class="text-xs font-medium text-foreground">
                                {`${diag().event} · ${tr(`settings.userPlugins.hookStatus.${diag().status}`)}`}
                              </Text>
                              <If when={Boolean(diag().message)}>
                                <Text class="text-xs text-muted-foreground">{diag().message}</Text>
                              </If>
                            </View>
                            <If
                              when={
                                Boolean(detail()?.enabled) &&
                                (diag().status === 'failed' || diag().status === 'uncertain')
                              }
                            >
                              <Button
                                variant="outline"
                                size="sm"
                                label={tr('settings.userPlugins.retryHook')}
                                disabled={pending()}
                                onPress={() => void retryHookInvocation(diag().invocationId)}
                              />
                            </If>
                          </View>
                        )}
                      </Each>
                    </View>
                  </If>
                </View>
              )}
            </If>

            <If when={detail()?.runtime}>
              {(rt) => (
                <View class="rounded-lg border border-border bg-card p-3 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <Text class="text-xs font-semibold text-foreground">
                      {tr('settings.plugins.runtime')}
                    </Text>
                    <If when={isComputerUse() && Boolean(detail()?.enabled)}>
                      <View class="flex-row gap-1.5">
                        <Button
                          variant="outline"
                          size="sm"
                          icon="play"
                          label={tr('settings.plugins.testRuntime')}
                          loading={pending()}
                          onPress={() => void runRuntimeAction('runtime.test')}
                        />
                        <Button
                          variant="ghost"
                          size="sm"
                          icon="rotate-ccw"
                          label={tr('settings.plugins.retryRuntime')}
                          disabled={pending()}
                          onPress={() => void runRuntimeAction('runtime.retry')}
                        />
                      </View>
                    </If>
                  </View>
                  <Text class="text-xs text-muted-foreground">
                    {`${tr('settings.plugins.runtimeState')}: ${tr(`settings.plugins.runtimeStates.${rt().state}`)}`}
                  </Text>
                  <If when={Boolean(rt().version)}>
                    <Text class="text-xs text-muted-foreground">
                      {`${tr('settings.plugins.version')}: ${rt().version}`}
                    </Text>
                  </If>
                  <If when={Boolean(rt().command)}>
                    <Text class="text-xs font-mono text-muted-foreground">{rt().command}</Text>
                  </If>
                  <If when={Boolean(rt().lastError)}>
                    <InlineError message={rt().lastError!} />
                  </If>
                  <If when={runtimeFeedback()}>
                    {(fb) => (
                      <Badge label={fb().message} variant={fb().ok ? 'success' : 'destructive'} />
                    )}
                  </If>
                </View>
              )}
            </If>

            <If when={Boolean(detail()?.mcpServers?.length)}>
              <View class="rounded-lg border border-border bg-card p-3 gap-2">
                <Text class="text-xs font-semibold text-foreground">
                  {tr('routes.settings-mcp')}
                </Text>
                <Each of={detail()?.mcpServers ?? []}>
                  {(srv) => (
                    <View class="flex-row items-center justify-between gap-2 border-t border-border/60 pt-2">
                      <View class="flex-1 min-w-0">
                        <Text class="text-xs font-medium text-foreground truncate">
                          {srv().serverId}
                        </Text>
                        <If when={Boolean(srv().lastError)}>
                          <Text class="text-xs text-destructive">{srv().lastError}</Text>
                        </If>
                      </View>
                      <StatusPill
                        status={srv().running ? 'connected' : srv().lastError ? 'error' : 'idle'}
                        label={
                          srv().running
                            ? tr('settings.plugins.runtimeStates.running')
                            : srv().enabled
                              ? tr('settings.plugins.runtimeStates.readyOnDemand')
                              : tr('common.disabled')
                        }
                      />
                    </View>
                  )}
                </Each>
              </View>
            </If>
          </View>
        </Scroll>
      </Dialog>

      <ConfirmDialog
        open={uninstallConfirmOpen()}
        title={`${tr('settings.userPlugins.uninstall')} ${detail()?.name ?? ''}`}
        description={tr('settings.userPlugins.uninstallDescription')}
        confirmLabel={tr('settings.userPlugins.uninstall')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={pending()}
        onConfirm={() => void confirmUninstall()}
        onCancel={() => {
          if (!pending()) uninstallConfirmOpen.set(false)
        }}
      />
    </>
  )
}
