import { effect, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { HookCommandItem, HookEventName } from '@shared/hooksNotifications'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Dialog, Input, pushToast, Switch, tr } from '../../../ui'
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
  const dialogOpen = signal(false)
  const editingId = signal<string | null>(null)
  const draftName = signal('')
  const draftCmd = signal('')
  const draftEvents = signal<HookEventName[]>(['Stop'])
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = await createConfigClient().getHooksNotificationsConfig()
      hooks.set(cfg.hooks ?? [])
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

  const persistHooks = async (next: HookCommandItem[]) => {
    hooks.set(next)
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .setHooksNotificationsConfig({ hooks: next })
        .catch(() => {})
    }
  }

  const openCreate = () => {
    editingId.set(null)
    draftName.set('')
    draftCmd.set('')
    draftEvents.set(['Stop'])
    dialogOpen.set(true)
  }

  const openEdit = (item: HookCommandItem) => {
    editingId.set(item.id)
    draftName.set(item.name)
    draftCmd.set(item.command)
    draftEvents.set(item.events.length > 0 ? [...item.events] : ['Stop'])
    dialogOpen.set(true)
  }

  const toggleDraftEvent = (ev: HookEventName) => {
    draftEvents.update((list) =>
      list.includes(ev) ? (list.length > 1 ? list.filter((e) => e !== ev) : list) : [...list, ev]
    )
  }

  const saveHook = () => {
    const name = draftName().trim()
    const command = draftCmd().trim()
    if (!name || !command) return
    const events = draftEvents()
    const currentId = editingId()

    if (currentId) {
      const next = hooks().map((h) => (h.id === currentId ? { ...h, name, command, events } : h))
      void persistHooks(next)
    } else {
      const next: HookCommandItem[] = [
        ...hooks(),
        {
          id: `hook-${Date.now()}`,
          name,
          command,
          enabled: true,
          events
        }
      ]
      void persistHooks(next)
    }

    dialogOpen.set(false)
    pushToast({ title: tr('common.save'), description: name, tone: 'success' })
  }

  return (
    <SettingsPageShell
      title={tr('settings.notificationsHooks.title')}
      description={tr('settings.notificationsHooks.description')}
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label={tr('settings.notificationsHooks.commands.newHook')}
          onPress={openCreate}
        />
      }
    >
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
          {(hook) => (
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
                  onChange={(v) =>
                    void persistHooks(
                      hooks().map((h) => (h.id === hook().id ? { ...h, enabled: v } : h))
                    )
                  }
                />
              </View>
              <Text class="text-xs font-mono text-muted-foreground">{hook().command}</Text>
              <View class="flex-row gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  icon="play"
                  label={tr('settings.data.cloudSync.test')}
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createConfigClient()
                        .testHookCommand(hook().id)
                        .then((res) =>
                          pushToast({
                            title: res.success
                              ? tr('settings.data.cloudSync.testSuccessTitle')
                              : tr('settings.data.cloudSync.testFailedTitle'),
                            tone: res.success ? 'success' : 'error'
                          })
                        )
                    }
                  }}
                />
                <Button
                  variant="outline"
                  size="sm"
                  icon="edit-3"
                  label={tr('promptSetting.editTitle')}
                  onPress={() => openEdit(hook())}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label={tr('settings.mcp.removeServer')}
                  onPress={() => void persistHooks(hooks().filter((h) => h.id !== hook().id))}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={dialogOpen()}
        width={520}
        title={
          editingId()
            ? tr('promptSetting.editTitle')
            : tr('settings.notificationsHooks.commands.newHook')
        }
        onClose={() => dialogOpen.set(false)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => dialogOpen.set(false)}
            />
            <Button variant="primary" label={tr('common.save')} onPress={saveHook} />
          </>
        }
      >
        <View class="gap-3">
          <Input
            label={tr('settings.notificationsHooks.commands.name')}
            value={draftName()}
            placeholder={tr('settings.notificationsHooks.commands.namePlaceholder')}
            onChange={(v) => draftName.set(v)}
          />
          <Input
            label={tr('settings.notificationsHooks.commands.commandLabel')}
            value={draftCmd()}
            placeholder={tr('settings.notificationsHooks.commands.commandPlaceholder')}
            onChange={(v) => draftCmd.set(v)}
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
    </SettingsPageShell>
  )
}
