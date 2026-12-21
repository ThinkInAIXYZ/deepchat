import { signal, Text, View } from 'nsh'
import type { HookCommandItem } from '@shared/hooksNotifications'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Dialog, Input, pushToast, Switch } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

export function NotificationsHooksPage() {
  const hooks = signal<HookCommandItem[]>([])
  const addOpen = signal(false)
  const draftName = signal('')
  const draftCmd = signal('')

  if (coreStatus().state === 'ready') {
    void createConfigClient()
      .getHooksNotificationsConfig()
      .then((cfg) => hooks.set(cfg.hooks))
      .catch(() => {})
  }

  const persistHooks = async (next: HookCommandItem[]) => {
    hooks.set(next)
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .setHooksNotificationsConfig({ hooks: next })
        .catch(() => {})
    }
  }

  const addHook = () => {
    const name = draftName().trim()
    const command = draftCmd().trim()
    if (!name || !command) return
    const next: HookCommandItem[] = [
      ...hooks(),
      {
        id: `hook-${Date.now()}`,
        name,
        command,
        enabled: true,
        events: ['Stop']
      }
    ]
    void persistHooks(next)
    draftName.set('')
    draftCmd.set('')
    addOpen.set(false)
  }

  return (
    <SettingsPageShell
      title="Notifications & Lifecycle Hooks"
      description="Run local notification scripts when sessions finish, pause for approval, or encounter errors."
      action={
        <Button
          variant="primary"
          size="sm"
          icon="plus"
          label="Add Hook"
          onPress={() => addOpen.set(true)}
        />
      }
    >
      <SettingsSectionCard title={`Configured Hooks (${hooks().length})`}>
        <If when={hooks().length === 0}>
          <Text class="text-xs text-muted-foreground">No lifecycle hooks configured.</Text>
        </If>
        <Each of={hooks()}>
          {(hook) => (
            <View class="rounded-lg border border-border bg-background p-3 gap-2">
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2 flex-1">
                  <Text class="text-sm font-medium text-foreground">{hook().name}</Text>
                  <Badge label={hook().events.join(', ')} variant="outline" />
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
                  label="Test Hook"
                  onPress={() => {
                    if (coreStatus().state === 'ready') {
                      void createConfigClient()
                        .testHookCommand(hook().id)
                        .then((res) =>
                          pushToast({
                            title: res.success ? 'Hook test passed' : 'Hook test failed',
                            tone: res.success ? 'success' : 'error'
                          })
                        )
                    }
                  }}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  icon="trash-2"
                  label="Remove"
                  onPress={() => void persistHooks(hooks().filter((h) => h.id !== hook().id))}
                />
              </View>
            </View>
          )}
        </Each>
      </SettingsSectionCard>

      <Dialog
        open={addOpen()}
        title="Add Lifecycle Hook"
        onClose={() => addOpen.set(false)}
        footer={
          <>
            <Button variant="outline" label="Cancel" onPress={() => addOpen.set(false)} />
            <Button variant="primary" label="Add" onPress={addHook} />
          </>
        }
      >
        <View class="gap-3">
          <Input label="Name" value={draftName()} onChange={(v) => draftName.set(v)} />
          <Input
            label="Command"
            value={draftCmd()}
            placeholder={`osascript -e 'display notification "Done"'`}
            onChange={(v) => draftCmd.set(v)}
          />
        </View>
      </Dialog>
    </SettingsPageShell>
  )
}
