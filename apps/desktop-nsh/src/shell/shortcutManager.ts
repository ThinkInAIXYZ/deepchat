import { keymap, signal, type KeyEvent } from 'nsh'
import { focusedWindow, GlobalShortcut, isAvailable, Window } from 'nsh/desktop'
import { coreStatus, createConfigClient } from '../api'
import { adjustUiFontScale, openSettingsSection } from '../stores/app'
import { activeSessionId, startNewThread } from '../stores/sessionStore'
import {
  commandPaletteOpen,
  pluginsHubOpen,
  toggleSidebar,
  toggleSidePanel
} from '../stores/uiLayoutStore'

export interface ShortcutDefinition {
  id: string
  labelKey: string
  defaultBinding: string
}

export const KNOWN_SHORTCUTS: ShortcutDefinition[] = [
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

export const activeShortcutConfig = signal<Record<string, string>>(
  Object.fromEntries(KNOWN_SHORTCUTS.map((s) => [s.id, s.defaultBinding]))
)
export const globalShortcutConflict = signal<string | null>(null)
export const pendingSessionShortcutAction = signal<{
  type: 'clear' | 'delete'
  sessionId: string
  nonce: number
} | null>(null)

let activeKeymapCleanups: Array<() => void> = []
let registeredGlobalShortcut: string | null = null

export function toNshKeymapStroke(accelerator: string): string | null {
  const trimmed = accelerator.trim()
  if (!trimmed) return null
  const parts = trimmed
    .split('+')
    .map((p) => p.trim())
    .filter(Boolean)
  if (parts.length === 0) return null

  const mapped = parts.map((part) => {
    const lower = part.toLowerCase()
    if (lower === 'commandorcontrol' || lower === 'cmdorctrl' || lower === 'mod') return 'mod'
    if (lower === 'command' || lower === 'cmd' || lower === 'meta' || lower === 'super')
      return 'cmd'
    if (lower === 'control' || lower === 'ctrl') return 'ctrl'
    if (lower === 'alt' || lower === 'option' || lower === 'opt') return 'alt'
    if (lower === 'shift') return 'shift'
    if (lower === '=' || lower === 'plus') return 'plus'
    if (lower === '-' || lower === 'minus') return 'minus'
    if (lower === ' ') return 'space'
    return lower
  })
  return mapped.join('+')
}

export function toNshGlobalShortcut(accelerator: string): string | null {
  const trimmed = accelerator.trim()
  if (!trimmed) return null
  return trimmed
    .split('+')
    .map((part) => {
      const lower = part.trim().toLowerCase()
      if (lower === 'commandorcontrol' || lower === 'cmdorctrl' || lower === 'mod') {
        return 'CmdOrCtrl'
      }
      if (lower === 'shift') return 'Shift'
      if (lower === 'alt' || lower === 'option' || lower === 'opt') return 'Alt'
      if (lower === 'control' || lower === 'ctrl') return 'Ctrl'
      if (lower === 'command' || lower === 'cmd' || lower === 'meta') return 'Cmd'
      return part.trim().length === 1 ? part.trim().toUpperCase() : part.trim()
    })
    .filter(Boolean)
    .join('+')
}

const MODIFIER_ONLY_KEYS = new Set([
  'Shift',
  'Control',
  'Alt',
  'Meta',
  'CapsLock',
  'NumLock',
  'ScrollLock',
  'Unidentified'
])

export function formatKeyEventToShortcut(ev: KeyEvent): string | null {
  if (!ev.key || MODIFIER_ONLY_KEYS.has(ev.key)) return null

  const parts: string[] = []
  if (ev.modifiers.platform || ev.modifiers.control) {
    parts.push('CommandOrControl')
  }
  if (ev.modifiers.alt) {
    parts.push('Alt')
  }
  if (ev.modifiers.shift) {
    parts.push('Shift')
  }

  let key = ev.key
  if (key === ' ') key = 'Space'
  else if (key === '+') key = '='
  else if (key.length === 1) key = key.toUpperCase()

  if (parts.length === 0 && !/^F\d{1,2}$/i.test(key)) {
    return null
  }
  parts.push(key)
  return parts.join('+')
}

export function toggleMainWindowVisibility(): void {
  const main = Window.get('main')
  if (!main) return
  const st = main.state()
  if (st && st.visible && st.focused && !st.minimized) {
    main.hide()
  } else {
    main.show()
    main.focus()
  }
}

export async function applyGlobalSummonShortcut(accelerator: string): Promise<boolean> {
  if (!isAvailable) return true
  if (registeredGlobalShortcut) {
    try {
      GlobalShortcut.unregister(registeredGlobalShortcut)
    } catch {
      // ignore
    }
    registeredGlobalShortcut = null
  }
  globalShortcutConflict.set(null)

  const formatted = toNshGlobalShortcut(accelerator)
  if (!formatted) return true

  try {
    await GlobalShortcut.register(formatted, () => {
      toggleMainWindowVisibility()
    })
    registeredGlobalShortcut = formatted
    return true
  } catch (error) {
    const detail = error instanceof Error ? error.message : String(error)
    globalShortcutConflict.set(`Unable to register global shortcut "${formatted}": ${detail}`)
    return false
  }
}

export function disposeAppShortcuts(): void {
  for (const unbind of activeKeymapCleanups) {
    try {
      unbind()
    } catch {
      // ignore
    }
  }
  activeKeymapCleanups = []
  if (registeredGlobalShortcut && isAvailable) {
    try {
      GlobalShortcut.unregister(registeredGlobalShortcut)
    } catch {
      // ignore
    }
    registeredGlobalShortcut = null
  }
}

function safeFocusedWindowId(): string | null {
  try {
    return focusedWindow()?.id ?? null
  } catch {
    return null
  }
}

function focusMainWindowIfNeeded(): void {
  try {
    const main = Window.get('main')
    if (!main) return
    if (safeFocusedWindowId() !== 'main') {
      main.show()
      main.focus()
    }
  } catch {
    // ignore in headless/test environments
  }
}

export async function applyShortcutConfig(config: Record<string, string>): Promise<void> {
  const merged: Record<string, string> = {}
  for (const def of KNOWN_SHORTCUTS) {
    merged[def.id] = config[def.id] ?? def.defaultBinding
  }
  for (const [k, v] of Object.entries(config)) {
    if (!(k in merged)) merged[k] = v
  }
  activeShortcutConfig.set(merged)

  for (const unbind of activeKeymapCleanups) {
    try {
      unbind()
    } catch {
      // ignore
    }
  }
  activeKeymapCleanups = []

  const actionHandlers: Record<string, () => void> = {
    NewConversation: () => {
      focusMainWindowIfNeeded()
      startNewThread()
    },
    QuickSearch: () => {
      focusMainWindowIfNeeded()
      commandPaletteOpen.update((v) => !v)
    },
    ToggleSidebar: () => toggleSidebar(),
    ToggleWorkspace: () => toggleSidePanel('workspace'),
    ToggleTerminal: () => toggleSidePanel('terminal'),
    GoSettings: () => openSettingsSection('common'),
    ZoomIn: () => adjustUiFontScale('in'),
    ZoomOut: () => adjustUiFontScale('out'),
    ZoomReset: () => adjustUiFontScale('reset'),
    CleanChatHistory: () => {
      const focusedId = safeFocusedWindowId()
      if ((focusedId && focusedId !== 'main') || pluginsHubOpen()) return
      const sid = activeSessionId()
      if (sid) {
        focusMainWindowIfNeeded()
        pendingSessionShortcutAction.set({ type: 'clear', sessionId: sid, nonce: Date.now() })
      }
    },
    DeleteConversation: () => {
      const focusedId = safeFocusedWindowId()
      if ((focusedId && focusedId !== 'main') || pluginsHubOpen()) return
      const sid = activeSessionId()
      if (sid) {
        focusMainWindowIfNeeded()
        pendingSessionShortcutAction.set({ type: 'delete', sessionId: sid, nonce: Date.now() })
      }
    }
  }

  for (const [id, handler] of Object.entries(actionHandlers)) {
    const stroke = toNshKeymapStroke(merged[id] ?? '')
    if (!stroke) continue
    try {
      const unbind = keymap.bind(stroke, () => handler(), { when: 'always', scope: 'app' })
      activeKeymapCleanups.push(unbind)
    } catch (error) {
      console.warn(`[ShortcutManager] Failed to bind ${id} (${stroke}):`, error)
    }
  }

  await applyGlobalSummonShortcut(merged.ShowHideWindow ?? '')
}

export async function loadAndApplyShortcuts(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    await applyShortcutConfig(activeShortcutConfig())
    return
  }
  try {
    const cfg = await createConfigClient().getShortcutKey()
    await applyShortcutConfig(cfg && typeof cfg === 'object' ? cfg : {})
  } catch {
    await applyShortcutConfig(activeShortcutConfig())
  }
}
