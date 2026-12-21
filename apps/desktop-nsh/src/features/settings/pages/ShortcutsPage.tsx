import { signal, Text, View } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import { Badge, Button, Input, pushToast } from '../../../ui'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface ShortcutEntry {
  id: string
  label: string
  description: string
  binding: string
}

const DEFAULT_SHORTCUTS: ShortcutEntry[] = [
  {
    id: 'quickSummon',
    label: 'Summon DeepChat Window',
    description: 'Global shortcut to focus the main DeepChat window (replaces floating widget).',
    binding: 'CmdOrCtrl+Shift+D'
  },
  {
    id: 'newChat',
    label: 'New Chat Session',
    description: 'Create and focus a fresh conversation.',
    binding: 'CmdOrCtrl+N'
  },
  {
    id: 'commandPalette',
    label: 'Command Palette',
    description: 'Open quick navigation and actions.',
    binding: 'CmdOrCtrl+K'
  },
  {
    id: 'toggleSidebar',
    label: 'Toggle Sidebar',
    description: 'Show or collapse the session sidebar.',
    binding: 'CmdOrCtrl+B'
  },
  {
    id: 'toggleTerminal',
    label: 'Toggle Native Terminal',
    description: 'Open or hide the workspace terminal panel.',
    binding: 'CmdOrCtrl+J'
  }
]

export function ShortcutsPage() {
  const shortcuts = signal<ShortcutEntry[]>(DEFAULT_SHORTCUTS)

  const handleReset = async () => {
    shortcuts.set(DEFAULT_SHORTCUTS)
    if (coreStatus().state === 'ready') {
      await createConfigClient()
        .resetShortcutKeys()
        .catch(() => {})
    }
    markSettingsDirty(false)
    pushToast({ title: 'Shortcuts reset to defaults', tone: 'info', durationMs: 2000 })
  }

  return (
    <SettingsPageShell
      title="Keyboard Shortcuts"
      description="Customize global and in-window keyboard bindings."
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Reset Defaults"
          onPress={() => void handleReset()}
        />
      }
    >
      <SettingsSectionCard title="Global & Application Bindings">
        <Each of={shortcuts()}>
          {(item) => (
            <SettingsFieldRow
              label={item().label}
              description={item().description}
              control={
                <View class="flex-row items-center gap-2">
                  <View class="w-44">
                    <Input
                      value={item().binding}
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
                  <Badge label="Active" variant="outline" />
                </View>
              }
            />
          )}
        </Each>
        <Text class="text-xs text-muted-foreground">
          Use CmdOrCtrl, Shift, Alt modifiers (e.g. CmdOrCtrl+Shift+D).
        </Text>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
