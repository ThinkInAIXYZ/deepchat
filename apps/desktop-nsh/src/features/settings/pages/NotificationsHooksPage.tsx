import { effect, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { HookCommandItem, HookEventName } from '@shared/hooksNotifications'
import { coreStatus, createConfigClient, offlinePreviewMode } from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Switch,
  tr
} from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

const ALL_HOOK_EVENTS: HookEventName[] = [
  'SessionStart',
  'UserPromptSubmit',
  'PreToolUse',
  'PostToolUse',
  'PostToolUseFailure',
  'PermissionRequest',
  'Stop',
  'SessionEnd'
]

export function NotificationsHooksPage() {
  const hooks = signal<HookCommandItem[]>([])
  const loadError = signal<string | null>(null)
  const dialogOpen = signal(false)
  const editingId = signal<string | null>(null)
  const draftName = signal('')
  const draftCmd = signal('')
  const draftEvents = signal<HookEventName[]>(['Stop'])
  const savingDialog = signal(false)
  const dialogError = signal<string | null>(null)

  const busyHookId = signal<string | null>(null)
  const testingHookId = signal<string | null>(null)
  const pendingDeleteHook = signal<HookCommandItem | null>(null)
  const deletingHook = signal(false)
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = await createConfigClient().getHooksNotificationsConfig()
      hooks.set(cfg.hooks ?? [])
      loadError.set(null)
    } catch (error) {
      loadError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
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

  // K08: Await Core persistence BEFORE updating hooks or declaring success; never swallow rejection!
  const persistHooks = async (next: HookCommandItem[]): Promise<HookCommandItem[]> => {
    if (coreStatus().state === 'ready') {
      const saved = await createConfigClient().setHooksNotificationsConfig({ hooks: next })
      const canonical = saved?.hooks ?? next
      hooks.set(canonical)
      return canonical
    }
    if (offlinePreviewMode()) {
      hooks.set(next)
      return next
    }
    throw new Error('Core runtime is unavailable. Reconnect Core before saving hooks.')
  }

  const openCreate = () => {
    editingId.set(null)
    draftName.set('')
    draftCmd.set('')
    draftEvents.set(['Stop'])
    dialogError.set(null)
    dialogOpen.set(true)
  }

  const openEdit = (item: HookCommandItem) => {
    editingId.set(item.id)
    draftName.set(item.name)
    draftCmd.set(item.command)
    draftEvents.set(item.events.length > 0 ? [...item.events] : ['Stop'])
    dialogError.set(null)
    dialogOpen.set(true)
  }

  const toggleDraftEvent = (ev: HookEventName) => {
    draftEvents.update((list) =>
      list.includes(ev) ? (list.length > 1 ? list.filter((e) => e !== ev) : list) : [...list, ev]
    )
  }

  const saveHook = async () => {
    if (savingDialog()) return
    const name = draftName().trim()
    const command = draftCmd().trim()
    if (!name || !command) {
      dialogError.set('Hook name and command are required.')
      return
    }
    const events = [...draftEvents()]
    const currentId = editingId()

    const next: HookCommandItem[] = currentId
      ? hooks().map((h) => (h.id === currentId ? { ...h, name, command, events } : h))
      : [
          ...hooks(),
          {
            id: `hook-${Date.now()}`,
            name,
            command,
            enabled: true,
            events
          }
        ]

    savingDialog.set(true)
    dialogError.set(null)
    try {
      await persistHooks(next)
      dialogOpen.set(false)
      editingId.set(null)
      pushToast({ title: tr('common.saved'), description: name, tone: 'success' })
    } catch (error) {
      // K08: Keep dialog open with user draft intact and do NOT execute the hook command!
      const msg = error instanceof Error ? error.message : tr('common.error.operationFailed')
      dialogError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      savingDialog.set(false)
    }
  }

  const toggleHookEnabled = async (hook: HookCommandItem, enabled: boolean) => {
    if (busyHookId()) return
    busyHookId.set(hook.id)
    try {
      const next = hooks().map((h) => (h.id === hook.id ? { ...h, enabled } : h))
      await persistHooks(next)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      await refresh()
    } finally {
      busyHookId.set(null)
    }
  }

  const confirmDeleteHook = async () => {
    const target = pendingDeleteHook()
    if (!target || deletingHook()) return
    deletingHook.set(true)
    try {
      const next = hooks().filter((h) => h.id !== target.id)
      await persistHooks(next)
      pendingDeleteHook.set(null)
      pushToast({ title: tr('common.delete'), description: target.name, tone: 'success' })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      deletingHook.set(false)
    }
  }

  const runHookTest = async (hook: HookCommandItem) => {
    if (testingHookId()) return
    if (coreStatus().state !== 'ready') {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is unavailable.',
        tone: 'error'
      })
      return
    }
    testingHookId.set(hook.id)
    try {
      const res = await createConfigClient().testHookCommand(hook.id)
      pushToast({
        title: res.success
          ? tr('settings.data.cloudSync.testSuccessTitle')
          : tr('settings.data.cloudSync.testFailedTitle'),
        description:
          res.error ||
          (typeof res.exitCode === 'number' ? `Exit code: ${res.exitCode}` : undefined),
        tone: res.success ? 'success' : 'error'
      })
    } catch (error) {
      pushToast({
        title: tr('settings.data.cloudSync.testFailedTitle'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      testingHookId.set(null)
    }
  }

  return (
    <SettingsPageShell
      title={tr('settings.notificationsHooks.title')}
      description={tr('settings.notificationsHooks.description')}
      action={
        <Button
          testID="notifications-hooks-add-btn"
          variant="primary"
          size="sm"
          icon="plus"
          label={tr('settings.notificationsHooks.commands.newHook')}
          onPress={openCreate}
        />
      }
    >
      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} onRetry={() => void refresh()} />
      </If>

      <SettingsSectionCard
        title={`${tr('settings.notificationsHooks.commands.title')} (${hooks().length})`}
        description={tr('settings.notificationsHooks.commands.guideDescription')}
      >
        <If when={hooks().length === 0}>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.notificationsHooks.commands.empty')}
          </Text>
        </If>
        <Each of={hooks()}>
          {(hook) => {
            const isBusy = () => busyHookId() === hook().id
            const isTesting = () => testingHookId() === hook().id
            return (
              <View class="rounded-lg border border-border bg-background p-3 gap-2">
                <View class="flex-row items-center justify-between gap-2">
                  <View class="flex-row items-center gap-1.5 flex-1 min-w-0 flex-wrap">
                    <Text class="text-sm font-medium text-foreground">{hook().name}</Text>
                    <Each of={hook().events}>
                      {(ev) => (
                        <Badge
                          label={tr(`settings.notificationsHooks.events.${ev()}`)}
                          variant="outline"
                        />
                      )}
                    </Each>
                  </View>
                  <Switch
                    checked={hook().enabled}
                    disabled={isBusy()}
                    onChange={(v) => void toggleHookEnabled(hook(), v)}
                  />
                </View>
                <Text class="text-xs font-mono text-muted-foreground">{hook().command}</Text>
                <View class="flex-row gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    icon="play"
                    loading={isTesting()}
                    disabled={isBusy()}
                    label={tr('settings.data.cloudSync.test')}
                    onPress={() => void runHookTest(hook())}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    icon="edit-3"
                    disabled={isBusy()}
                    label={tr('common.edit')}
                    onPress={() => openEdit(hook())}
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    icon="trash-2"
                    disabled={isBusy()}
                    label={tr('common.delete')}
                    onPress={() => pendingDeleteHook.set(hook())}
                  />
                </View>
              </View>
            )
          }}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={dialogOpen()}
        width={520}
        title={editingId() ? tr('common.edit') : tr('settings.notificationsHooks.commands.newHook')}
        onClose={() => {
          if (!savingDialog()) dialogOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={savingDialog()}
              onPress={() => dialogOpen.set(false)}
            />
            <Button
              testID="notifications-hook-save-btn"
              variant="primary"
              label={tr('common.save')}
              loading={savingDialog()}
              onPress={() => void saveHook()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(dialogError())}>
            <InlineError message={dialogError()!} />
          </If>
          <Input
            label={tr('settings.notificationsHooks.commands.name')}
            value={draftName()}
            placeholder={tr('settings.notificationsHooks.commands.namePlaceholder')}
            onChange={(v) => {
              draftName.set(v)
              dialogError.set(null)
            }}
          />
          <Input
            label={tr('settings.notificationsHooks.commands.commandLabel')}
            value={draftCmd()}
            placeholder={tr('settings.notificationsHooks.commands.commandPlaceholder')}
            onChange={(v) => {
              draftCmd.set(v)
              dialogError.set(null)
            }}
          />
          <View class="gap-1.5">
            <Text class="text-xs font-medium text-foreground">
              {tr('settings.notificationsHooks.events.title')}
            </Text>
            <View class="flex-row flex-wrap gap-1.5">
              <Each of={ALL_HOOK_EVENTS}>
                {(ev) => {
                  const selected = () => draftEvents().includes(ev())
                  return (
                    <BaseButton
                      onPress={() => toggleDraftEvent(ev())}
                      class={
                        selected()
                          ? 'px-2.5 py-1 rounded-md bg-primary'
                          : 'px-2.5 py-1 rounded-md border border-border bg-card hover:bg-accent'
                      }
                    >
                      <Text
                        class={
                          selected()
                            ? 'text-xs font-medium text-primary-foreground'
                            : 'text-xs text-foreground'
                        }
                      >
                        {tr(`settings.notificationsHooks.events.${ev()}`)}
                      </Text>
                    </BaseButton>
                  )
                }}
              </Each>
            </View>
          </View>
        </View>
      </Dialog>

      <ConfirmDialog
        open={Boolean(pendingDeleteHook())}
        title={tr('common.delete')}
        description={pendingDeleteHook() ? `Delete hook "${pendingDeleteHook()!.name}"?` : ''}
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={deletingHook()}
        onConfirm={() => void confirmDeleteHook()}
        onCancel={() => {
          if (!deletingHook()) pendingDeleteHook.set(null)
        }}
      />
    </SettingsPageShell>
  )
}
