import { effect, signal, Text, View } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import { Button, Input, pushToast, tr } from '../../../ui'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface ShortcutEntry {
  id: string
  labelKey: string
  binding: string
}

const KNOWN_SHORTCUTS: Array<{ id: string; labelKey: string; defaultBinding: string }> = [
  {
    id: 'NewConversation',
    labelKey: 'settings.shortcuts.newConversation',
    defaultBinding: 'CommandOrControl+N'
  },
  {
    id: 'QuickSearch',
    labelKey: 'settings.shortcuts.quickSearch',
    defaultBinding: 'CommandOrControl+K'
  },
  {
    id: 'ToggleSidebar',
    labelKey: 'settings.shortcuts.toggleSidebar',
    defaultBinding: 'CommandOrControl+B'
  },
  {
    id: 'ToggleWorkspace',
    labelKey: 'settings.shortcuts.toggleWorkspace',
    defaultBinding: 'CommandOrControl+\\'
  },
  {
    id: 'ToggleTerminal',
    labelKey: 'settings.shortcuts.toggleTerminal',
    defaultBinding: 'CommandOrControl+J'
  },
  {
    id: 'GoSettings',
    labelKey: 'settings.shortcuts.goSettings',
    defaultBinding: 'CommandOrControl+,'
  },
  {
    id: 'ShowHideWindow',
    labelKey: 'settings.shortcuts.showHideWindow',
    defaultBinding: 'CommandOrControl+Shift+D'
  },
  { id: 'ZoomIn', labelKey: 'settings.shortcuts.zoomIn', defaultBinding: 'CommandOrControl+=' },
  { id: 'ZoomOut', labelKey: 'settings.shortcuts.zoomOut', defaultBinding: 'CommandOrControl+-' },
  {
    id: 'ZoomReset',
    labelKey: 'settings.shortcuts.zoomReset',
    defaultBinding: 'CommandOrControl+0'
  },
  {
    id: 'CleanChatHistory',
    labelKey: 'settings.shortcuts.cleanHistory',
    defaultBinding: 'CommandOrControl+L'
  },
  {
    id: 'DeleteConversation',
    labelKey: 'settings.shortcuts.deleteConversation',
    defaultBinding: 'CommandOrControl+D'
  }
]

export function ShortcutsPage() {
  const shortcuts = signal<ShortcutEntry[]>(
    KNOWN_SHORTCUTS.map((s) => ({ id: s.id, labelKey: s.labelKey, binding: s.defaultBinding }))
  )
  const rawRecord = signal<Record<string, string>>({})
  const saving = signal(false)
  let hydrated = false

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfg = await createConfigClient().getShortcutKey()
      if (cfg && typeof cfg === 'object') {
        rawRecord.set({ ...cfg })
        shortcuts.set(
          KNOWN_SHORTCUTS.map((item) => ({
            id: item.id,
            labelKey: item.labelKey,
            binding: cfg[item.id] ?? item.defaultBinding
          }))
        )
      }
    } catch {
      // keep defaults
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

  const handleSave = async () => {
    saving.set(true)
    try {
      const merged: Record<string, string> = { ...rawRecord() }
      for (const entry of shortcuts()) {
        merged[entry.id] = entry.binding.trim()
      }
      if (coreStatus().state === 'ready') {
        await createConfigClient().setShortcutKey(merged)
      }
      rawRecord.set(merged)
      markSettingsDirty(false)
      pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  const handleReset = async () => {
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .resetShortcutKeys()
        .catch(() => {})
      await refresh()
    } else {
      shortcuts.set(
        KNOWN_SHORTCUTS.map((s) => ({ id: s.id, labelKey: s.labelKey, binding: s.defaultBinding }))
      )
    }
    markSettingsDirty(false)
    pushToast({ title: tr('settings.display.fontReset'), tone: 'info', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title={tr('settings.shortcuts.title')}
      action={
        <View class="flex-row items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label={tr('settings.display.fontReset')}
            onPress={() => void handleReset()}
          />
          <Button
            variant="primary"
            size="sm"
            icon="save"
            label={tr('common.save')}
            loading={saving()}
            onPress={() => void handleSave()}
          />
        </View>
      }
    >
      <SettingsSectionCard title={tr('settings.shortcuts.title')}>
        <Each of={shortcuts()}>
          {(item) => (
            <SettingsFieldRow
              label={tr(item().labelKey)}
              control={
                <View class="flex-row items-center gap-1.5">
                  <View class="w-48">
                    <Input
                      value={item().binding}
                      placeholder={tr('settings.shortcuts.pressKeys')}
                      onChange={(val) => {
                        shortcuts.update((list) =>
                          list.map((entry) =>
                            entry.id === item().id ? { ...entry, binding: val } : entry
                          )
                        )
                        markSettingsDirty(true)
                      }}
                    />
                  </View>
                  <Button
                    variant="ghost"
                    size="icon"
                    icon="x"
                    accessibilityLabel={tr('settings.shortcuts.clearShortcut')}
                    onPress={() => {
                      shortcuts.update((list) =>
                        list.map((entry) =>
                          entry.id === item().id ? { ...entry, binding: '' } : entry
                        )
                      )
                      markSettingsDirty(true)
                    }}
                  />
                </View>
              }
            />
          )}
        </Each>
        <Text class="text-xs text-muted-foreground">
          {tr('settings.shortcuts.pressEnterToSave')}
        </Text>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
