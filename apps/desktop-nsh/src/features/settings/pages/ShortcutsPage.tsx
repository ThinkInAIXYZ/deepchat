import { effect, signal, Text, View, type KeyEvent } from 'nsh'
import { coreStatus, createConfigClient } from '../../../api'
import {
  applyShortcutConfig,
  formatKeyEventToShortcut,
  globalShortcutConflict,
  KNOWN_SHORTCUTS
} from '../../../shell/shortcutManager'
import { Button, InlineError, pushToast, tr } from '../../../ui'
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

export function ShortcutsPage() {
  const shortcuts = signal<ShortcutEntry[]>(
    KNOWN_SHORTCUTS.map((s) => ({ id: s.id, labelKey: s.labelKey, binding: s.defaultBinding }))
  )
  const rawRecord = signal<Record<string, string>>({})
  const recordingId = signal<string | null>(null)
  const recordingDraft = signal<string>('')
  const conflictWarning = signal<string | null>(null)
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

  const commitRecordedBinding = (id: string, binding: string) => {
    const normalized = binding.trim()
    if (normalized) {
      const duplicate = shortcuts().find(
        (entry) => entry.id !== id && entry.binding.toLowerCase() === normalized.toLowerCase()
      )
      if (duplicate) {
        conflictWarning.set(
          `Shortcut "${normalized}" conflicts with "${tr(duplicate.labelKey)}". Choose a different combination.`
        )
        return
      }
    }
    conflictWarning.set(null)
    shortcuts.update((list) =>
      list.map((entry) => (entry.id === id ? { ...entry, binding: normalized } : entry))
    )
    recordingId.set(null)
    recordingDraft.set('')
    markSettingsDirty(true)
  }

  const handleRecordKeyDown = (id: string, ev: KeyEvent) => {
    if (recordingId() !== id) return
    if (ev.key === 'Escape') {
      recordingId.set(null)
      recordingDraft.set('')
      conflictWarning.set(null)
      return
    }
    if (ev.key === 'Enter') {
      if (recordingDraft()) {
        commitRecordedBinding(id, recordingDraft())
      } else {
        recordingId.set(null)
      }
      return
    }
    if (ev.key === 'Backspace' || ev.key === 'Delete') {
      commitRecordedBinding(id, '')
      return
    }
    const formatted = formatKeyEventToShortcut(ev)
    if (formatted) {
      recordingDraft.set(formatted)
      conflictWarning.set(null)
    }
  }

  const handleSave = async () => {
    if (recordingId() && recordingDraft()) {
      commitRecordedBinding(recordingId()!, recordingDraft())
      if (conflictWarning()) return
    }
    saving.set(true)
    try {
      const merged: Record<string, string> = { ...rawRecord() }
      for (const entry of shortcuts()) {
        merged[entry.id] = entry.binding.trim()
      }
      if (coreStatus().state === 'ready') {
        await createConfigClient().setShortcutKey(merged)
      }
      await applyShortcutConfig(merged)
      rawRecord.set(merged)
      markSettingsDirty(false)
      if (globalShortcutConflict()) {
        pushToast({
          title: tr('common.save'),
          description: globalShortcutConflict()!,
          tone: 'warning',
          durationMs: 3600
        })
      } else {
        pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
      }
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
    recordingId.set(null)
    recordingDraft.set('')
    conflictWarning.set(null)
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
    const merged = Object.fromEntries(shortcuts().map((s) => [s.id, s.binding]))
    await applyShortcutConfig(merged)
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
      <If when={conflictWarning()}>{(msg) => <InlineError message={msg()} />}</If>
      <If when={globalShortcutConflict()}>{(msg) => <InlineError message={msg()} />}</If>

      <SettingsSectionCard title={tr('settings.shortcuts.title')}>
        <Each of={shortcuts()}>
          {(item) => {
            const isRecording = () => recordingId() === item().id
            return (
              <SettingsFieldRow
                label={tr(item().labelKey)}
                control={
                  <View class="flex-row items-center gap-1.5">
                    <View
                      testID={`shortcut-capture-${item().id}`}
                      focusable
                      onPress={() => {
                        conflictWarning.set(null)
                        recordingId.set(item().id)
                        recordingDraft.set('')
                      }}
                      onBlur={() => {
                        if (recordingId() === item().id) {
                          if (recordingDraft()) {
                            commitRecordedBinding(item().id, recordingDraft())
                          } else {
                            recordingId.set(null)
                          }
                        }
                      }}
                      onKeyDown={(ev) => handleRecordKeyDown(item().id, ev)}
                      class={
                        isRecording()
                          ? 'w-52 h-8 px-2.5 rounded-md border border-primary bg-accent/40 flex-row items-center justify-between'
                          : 'w-52 h-8 px-2.5 rounded-md border border-border bg-background hover:bg-accent/40 flex-row items-center justify-between'
                      }
                    >
                      <Text
                        class={
                          isRecording()
                            ? 'text-xs font-mono text-primary truncate'
                            : item().binding
                              ? 'text-xs font-mono text-foreground truncate'
                              : 'text-xs text-muted-foreground truncate'
                        }
                      >
                        {isRecording()
                          ? recordingDraft() || tr('settings.shortcuts.pressKeys')
                          : item().binding || tr('settings.shortcuts.pressKeys')}
                      </Text>
                      <If when={isRecording() && Boolean(recordingDraft())}>
                        <Text class="text-xs text-muted-foreground">↵</Text>
                      </If>
                    </View>
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="x"
                      accessibilityLabel={tr('settings.shortcuts.clearShortcut')}
                      onPress={() => {
                        if (recordingId() === item().id) {
                          recordingId.set(null)
                          recordingDraft.set('')
                        }
                        commitRecordedBinding(item().id, '')
                      }}
                    />
                  </View>
                }
              />
            )
          }}
        </Each>
        <Text class="text-xs text-muted-foreground">
          {tr('settings.shortcuts.pressEnterToSave')}
        </Text>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
