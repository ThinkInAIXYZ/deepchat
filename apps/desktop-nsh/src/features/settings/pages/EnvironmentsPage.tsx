import { cleanup, effect, signal, Text, token, View } from 'nsh'
import type { EnvironmentSummary } from '@shared/types/agent-interface'
import {
  coreStatus,
  createConfigClient,
  createProjectClient,
  offlinePreviewMode
} from '../../../api'
import { currentLocale } from '../../../stores/app'
import { basenameOfPath, loadProjectsAndAgents } from '../../../stores/projectStore'
import { clearRemovedProject } from '../../../stores/sessionStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  EmptyState,
  Icon,
  InlineError,
  pushToast,
  Switch,
  Tabs,
  tr
} from '../../../ui'
import { SettingsPageShell } from '../components/SettingsPrimitives'

type EnvironmentListItem = EnvironmentSummary & {
  isSyntheticDefault?: boolean
}

type PendingEnvAction = {
  type: 'archive' | 'remove'
  environment: EnvironmentListItem
}

function formatEnvDate(timestamp: number, locale: string): string {
  if (!timestamp) return tr('settings.environments.meta.never')
  try {
    return new Intl.DateTimeFormat(locale === 'system' ? undefined : locale, {
      dateStyle: 'medium',
      timeStyle: 'short'
    }).format(new Date(timestamp))
  } catch {
    return new Date(timestamp).toLocaleString()
  }
}

export function EnvironmentsPage() {
  const activeEnvironments = signal<EnvironmentSummary[]>([])
  const archivedEnvironments = signal<EnvironmentSummary[]>([])
  const defaultPath = signal<string | null>(null)
  const syntheticDefaultExists = signal(true)

  const currentTab = signal<'active' | 'archived'>('active')
  const showMissing = signal(false)
  const showTemp = signal(false)
  const loading = signal(false)
  const busy = signal(false)
  const pageError = signal<string | null>(null)
  const pendingAction = signal<PendingEnvAction | null>(null)
  const confirmBusy = signal(false)

  let offChanged: (() => void) | null = null
  cleanup(() => {
    offChanged?.()
    offChanged = null
  })

  const refreshSnapshot = async () => {
    if (coreStatus().state !== 'ready') {
      if (!offlinePreviewMode()) {
        pageError.set(tr('common.error.requestFailed'))
      }
      return
    }
    loading.set(true)
    pageError.set(null)
    try {
      const client = createProjectClient()
      const snap = await client.getSnapshot()
      const nextActive = (snap.environments ?? []) as EnvironmentSummary[]
      const nextArchived = (snap.archivedEnvironments ?? []) as EnvironmentSummary[]
      const nextDefault = snap.defaultProjectPath?.trim() || null
      activeEnvironments.set(nextActive)
      archivedEnvironments.set(nextArchived)
      defaultPath.set(nextDefault)

      if (nextDefault && !nextActive.some((env) => env.path === nextDefault)) {
        try {
          syntheticDefaultExists.set(await client.pathExists(nextDefault))
        } catch {
          syntheticDefaultExists.set(false)
        }
      } else {
        syntheticDefaultExists.set(true)
      }
    } catch (err) {
      pageError.set(err instanceof Error ? err.message : tr('common.error.operationFailed'))
    } finally {
      loading.set(false)
    }
  }

  let hydrated = false
  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        void refreshSnapshot()
        if (!offChanged) {
          try {
            offChanged = createProjectClient().onEnvironmentsChanged(() => {
              void refreshSnapshot()
            })
          } catch {
            // standalone mode
          }
        }
      })
    } else if (!ready) {
      hydrated = false
    }
  })

  const allActiveItems = (): EnvironmentListItem[] => {
    const list = activeEnvironments()
    const def = defaultPath()
    const archivedSet = new Set(archivedEnvironments().map((e) => e.path))
    if (def && !archivedSet.has(def) && !list.some((e) => e.path === def)) {
      const synthetic: EnvironmentListItem = {
        path: def,
        name: basenameOfPath(def),
        sessionCount: 0,
        lastUsedAt: 0,
        isTemp: false,
        exists: syntheticDefaultExists(),
        status: 'active',
        sortOrder: 2147483647,
        archivedAt: null,
        removedAt: null,
        isSyntheticDefault: true
      }
      return [...list, synthetic]
    }
    return list
  }

  const visibleActiveItems = (): EnvironmentListItem[] => {
    const def = defaultPath()
    return allActiveItems().filter((env) => {
      const tempAllowed = showTemp() || !env.isTemp || env.path === def
      const existsAllowed = showMissing() || env.exists
      return tempAllowed && existsAllowed
    })
  }

  const runOperation = async (failureTitle: string, work: () => Promise<void>) => {
    if (busy()) return
    if (coreStatus().state !== 'ready') {
      pushToast({ title: failureTitle, tone: 'error' })
      return
    }
    busy.set(true)
    try {
      await work()
      await refreshSnapshot()
      void loadProjectsAndAgents()
    } catch (err) {
      pushToast({
        title: failureTitle,
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      busy.set(false)
    }
  }

  const handleOpen = (path: string) =>
    void runOperation(tr('settings.environments.errors.openTitle'), async () => {
      await createProjectClient().openDirectory(path)
    })

  const handleSetDefault = (env: EnvironmentListItem) => {
    if (!env.exists) return
    void runOperation(tr('common.error.operationFailed'), async () => {
      await createConfigClient().setDefaultProjectPath(env.path)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    })
  }

  const handleClearDefault = () =>
    void runOperation(tr('common.error.operationFailed'), async () => {
      await createConfigClient().setDefaultProjectPath(null)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    })

  const handleMove = (envPath: string, delta: -1 | 1) => {
    const paths = activeEnvironments().map((e) => e.path)
    const idx = paths.indexOf(envPath)
    if (idx < 0) return
    const nextIdx = idx + delta
    if (nextIdx < 0 || nextIdx >= paths.length) return
    const reordered = [...paths]
    const [moved] = reordered.splice(idx, 1)
    reordered.splice(nextIdx, 0, moved)
    void runOperation(tr('settings.environments.errors.reorderTitle'), async () => {
      await createProjectClient().reorderEnvironments(reordered)
    })
  }

  const handleRestore = (env: EnvironmentListItem) =>
    void runOperation(tr('settings.environments.errors.restoreTitle'), async () => {
      await createProjectClient().restoreEnvironment(env.path)
      pushToast({ title: tr('settings.environments.actions.restore'), tone: 'success' })
    })

  const handleSelectDirectory = () =>
    void runOperation(tr('common.error.operationFailed'), async () => {
      await createProjectClient().selectDirectory()
    })

  const confirmEnvironmentAction = async () => {
    const action = pendingAction()
    if (!action || confirmBusy()) return
    if (coreStatus().state !== 'ready') {
      pushToast({ title: tr('common.error.operationFailed'), tone: 'error' })
      return
    }
    confirmBusy.set(true)
    try {
      const client = createProjectClient()
      if (action.type === 'archive') {
        await client.archiveEnvironment(action.environment.path)
      } else {
        const { clearedSessionIds } = await client.removeEnvironment(action.environment.path)
        await clearRemovedProject(action.environment.path, clearedSessionIds)
      }
      pendingAction.set(null)
      await refreshSnapshot()
      void loadProjectsAndAgents()
    } catch (err) {
      pushToast({
        title:
          action.type === 'archive'
            ? tr('settings.environments.errors.archiveTitle')
            : tr('settings.environments.errors.removeTitle'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      confirmBusy.set(false)
    }
  }

  const canMove = (env: EnvironmentListItem, delta: -1 | 1) => {
    if (env.isSyntheticDefault) return false
    const paths = activeEnvironments().map((e) => e.path)
    const idx = paths.indexOf(env.path)
    if (idx < 0) return false
    return delta < 0 ? idx > 0 : idx < paths.length - 1
  }

  return (
    <SettingsPageShell
      testID="settings-environments-page"
      title={tr('settings.environments.title')}
      description={tr('settings.environments.description')}
      action={
        <View class="flex-row items-center gap-1.5">
          <Button
            testID="environments-select-folder-btn"
            variant="outline"
            size="sm"
            icon="folder-plus"
            label={tr('common.project.openFolder')}
            disabled={busy()}
            onPress={handleSelectDirectory}
          />
          <Button
            testID="environments-refresh-btn"
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('settings.environments.actions.refresh')}
            loading={loading()}
            disabled={busy()}
            onPress={() => void refreshSnapshot()}
          />
        </View>
      }
    >
      <If when={pageError()}>{(err) => <InlineError message={err()} />}</If>

      <View class="flex-row items-center justify-between gap-3 flex-wrap">
        <Tabs
          value={currentTab()}
          onChange={(id) => currentTab.set(id as 'active' | 'archived')}
          items={[
            {
              id: 'active',
              label: tr('settings.environments.tabs.active', { count: allActiveItems().length }),
              icon: 'folder'
            },
            {
              id: 'archived',
              label: tr('settings.environments.tabs.archived', {
                count: archivedEnvironments().length
              }),
              icon: 'history'
            }
          ]}
        />

        <If when={currentTab() === 'active'}>
          <View class="flex-row items-center gap-4">
            <View class="flex-row items-center gap-2">
              <Text class="text-xs text-foreground">
                {tr('settings.environments.actions.showMissing')}
              </Text>
              <Switch
                testID="missing-toggle"
                checked={showMissing()}
                onChange={(v) => showMissing.set(v)}
              />
            </View>
            <View class="flex-row items-center gap-2">
              <Text class="text-xs text-foreground">
                {tr('settings.environments.actions.showTemp')}
              </Text>
              <Switch testID="temp-toggle" checked={showTemp()} onChange={(v) => showTemp.set(v)} />
            </View>
          </View>
        </If>
      </View>

      <If when={currentTab() === 'active'}>
        <If when={visibleActiveItems().length === 0 && !loading()}>
          <EmptyState
            icon="folder-open"
            title={tr('settings.environments.empty.regular')}
            description={tr('settings.environments.history.description')}
          />
        </If>

        <View class="gap-2">
          <Each of={visibleActiveItems()}>
            {(env) => {
              const isDefault = () => env().path === defaultPath()
              return (
                <View
                  testID="environment-row"
                  class="rounded-xl border border-border bg-card p-3.5 gap-2"
                >
                  <View class="flex-row items-start justify-between gap-3">
                    <View class="flex-row items-start gap-2.5 flex-1 min-w-0">
                      <View class="h-8 w-8 rounded-lg bg-muted/60 items-center justify-center shrink-0">
                        <Icon
                          name={env().exists ? 'folder' : 'alert-triangle'}
                          size={15}
                          color={env().exists ? token('muted-foreground') : token('destructive')}
                        />
                      </View>
                      <View class="flex-1 min-w-0 gap-1">
                        <View class="flex-row items-center gap-1.5 flex-wrap">
                          <Text class="text-sm font-medium text-foreground">{env().name}</Text>
                          <If when={isDefault()}>
                            <Badge
                              label={tr('settings.environments.badges.default')}
                              variant="info"
                            />
                          </If>
                          <If when={!env().exists}>
                            <Badge
                              label={tr('settings.environments.badges.missing')}
                              variant="destructive"
                            />
                          </If>
                          <If when={Boolean(env().isTemp)}>
                            <Badge
                              label={tr('settings.environments.badges.temp')}
                              variant="outline"
                            />
                          </If>
                          <If when={Boolean(env().isSyntheticDefault)}>
                            <Badge
                              label={tr('settings.environments.badges.notInHistory')}
                              variant="secondary"
                            />
                          </If>
                        </View>
                        <Text class="text-xs font-mono text-muted-foreground">{env().path}</Text>
                        <Text class="text-xs text-muted-foreground">
                          {`${tr('settings.environments.meta.sessions', {
                            count: env().sessionCount
                          })} · ${tr('settings.environments.meta.lastUsed', {
                            value: formatEnvDate(env().lastUsedAt, currentLocale())
                          })}`}
                        </Text>
                      </View>
                    </View>

                    <View class="flex-row items-center gap-1 shrink-0 flex-wrap">
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="chevron-up"
                        disabled={busy() || !canMove(env(), -1)}
                        accessibilityLabel={tr('settings.environments.actions.moveUp')}
                        onPress={() => handleMove(env().path, -1)}
                      />
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="chevron-down"
                        disabled={busy() || !canMove(env(), 1)}
                        accessibilityLabel={tr('settings.environments.actions.moveDown')}
                        onPress={() => handleMove(env().path, 1)}
                      />
                      <Button
                        variant="outline"
                        size="sm"
                        label={tr('settings.environments.actions.open')}
                        disabled={busy() || !env().exists}
                        onPress={() => handleOpen(env().path)}
                      />
                      <If when={isDefault()}>
                        <Button
                          variant="ghost"
                          size="sm"
                          label={tr('settings.environments.actions.clearDefault')}
                          disabled={busy()}
                          onPress={handleClearDefault}
                        />
                      </If>
                      <If when={!isDefault()}>
                        <Button
                          variant="ghost"
                          size="sm"
                          label={tr('settings.environments.actions.setDefault')}
                          disabled={busy() || !env().exists}
                          onPress={() => handleSetDefault(env())}
                        />
                      </If>
                      <Button
                        variant="ghost"
                        size="sm"
                        label={tr('settings.environments.actions.archive')}
                        disabled={busy() || Boolean(env().isSyntheticDefault)}
                        onPress={() => pendingAction.set({ type: 'archive', environment: env() })}
                      />
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="trash-2"
                        disabled={busy() || Boolean(env().isSyntheticDefault)}
                        accessibilityLabel={tr('settings.environments.actions.remove')}
                        onPress={() => pendingAction.set({ type: 'remove', environment: env() })}
                      />
                    </View>
                  </View>
                </View>
              )
            }}
          </Each>
        </View>
      </If>

      <If when={currentTab() === 'archived'}>
        <If when={archivedEnvironments().length === 0 && !loading()}>
          <EmptyState
            icon="history"
            title={tr('settings.environments.empty.archived')}
            description={tr('settings.environments.confirm.archiveDescription')}
          />
        </If>

        <View testID="environments-archived-panel" class="gap-2">
          <Each of={archivedEnvironments()}>
            {(env) => (
              <View
                testID="environment-archived-row"
                class="rounded-xl border border-border bg-card p-3.5 gap-2"
              >
                <View class="flex-row items-start justify-between gap-3">
                  <View class="flex-row items-start gap-2.5 flex-1 min-w-0">
                    <View class="h-8 w-8 rounded-lg bg-muted/60 items-center justify-center shrink-0">
                      <Icon name="history" size={15} color={token('muted-foreground')} />
                    </View>
                    <View class="flex-1 min-w-0 gap-1">
                      <View class="flex-row items-center gap-1.5 flex-wrap">
                        <Text class="text-sm font-medium text-foreground">{env().name}</Text>
                        <If when={!env().exists}>
                          <Badge
                            label={tr('settings.environments.badges.missing')}
                            variant="destructive"
                          />
                        </If>
                      </View>
                      <Text class="text-xs font-mono text-muted-foreground">{env().path}</Text>
                      <Text class="text-xs text-muted-foreground">
                        {tr('settings.environments.meta.archivedAt', {
                          value: formatEnvDate(env().archivedAt ?? 0, currentLocale())
                        })}
                      </Text>
                    </View>
                  </View>

                  <View class="flex-row items-center gap-1.5 shrink-0">
                    <Button
                      variant="outline"
                      size="sm"
                      label={tr('settings.environments.actions.open')}
                      disabled={busy() || !env().exists}
                      onPress={() => handleOpen(env().path)}
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      label={tr('settings.environments.actions.restore')}
                      disabled={busy()}
                      onPress={() => handleRestore(env())}
                    />
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="trash-2"
                      disabled={busy()}
                      accessibilityLabel={tr('settings.environments.actions.remove')}
                      onPress={() => pendingAction.set({ type: 'remove', environment: env() })}
                    />
                  </View>
                </View>
              </View>
            )}
          </Each>
        </View>
      </If>

      <ConfirmDialog
        open={Boolean(pendingAction())}
        title={
          pendingAction()?.type === 'archive'
            ? tr('settings.environments.confirm.archiveTitle', {
                name: pendingAction()?.environment.name ?? ''
              })
            : tr('settings.environments.confirm.removeTitle', {
                name: pendingAction()?.environment.name ?? ''
              })
        }
        description={
          pendingAction()?.type === 'archive'
            ? tr('settings.environments.confirm.archiveDescription')
            : tr('settings.environments.confirm.removeDescription')
        }
        confirmLabel={
          pendingAction()?.type === 'archive'
            ? tr('settings.environments.actions.archive')
            : tr('settings.environments.actions.remove')
        }
        cancelLabel={tr('common.cancel')}
        destructive={pendingAction()?.type === 'remove'}
        loading={confirmBusy()}
        onConfirm={() => void confirmEnvironmentAction()}
        onCancel={() => {
          if (!confirmBusy()) pendingAction.set(null)
        }}
      />
    </SettingsPageShell>
  )
}
