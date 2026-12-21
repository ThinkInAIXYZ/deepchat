import { signal } from 'nsh'
import type { TerminalRef } from 'nsh/base'
import { coreStatus, createTerminalClient } from '../../../api'
import { activeSessionId } from '../../../stores/sessionStore'
import { activeWorkspacePath } from '../../../stores/uiLayoutStore'

export interface TerminalTabItem {
  id: string
  terminalId: string | null
  title: string
  exited: boolean
  exitCode?: number | null
}

export const terminalTabs = signal<TerminalTabItem[]>([])
export const activeTerminalTabId = signal<string | null>(null)

const terminalRefs = new Map<string, TerminalRef>()

export function registerTerminalRef(tabId: string, ref: TerminalRef | null): void {
  if (ref) {
    terminalRefs.set(tabId, ref)
  } else {
    terminalRefs.delete(tabId)
  }
}

export function writeToTerminalTab(tabId: string, data: string): void {
  const ref = terminalRefs.get(tabId)
  if (ref) {
    ref.write(data)
  }
}

export async function createTerminalTab(cols = 80, rows = 24): Promise<TerminalTabItem> {
  const tabId = `term-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
  const index = terminalTabs().length + 1
  const tab: TerminalTabItem = {
    id: tabId,
    terminalId: null,
    title: `Terminal ${index}`,
    exited: false
  }
  terminalTabs.update((list) => [...list, tab])
  activeTerminalTabId.set(tabId)

  if (coreStatus().state === 'ready') {
    try {
      const client = createTerminalClient()
      const res = await client.attach({
        sessionId: activeSessionId() ?? tabId,
        cols,
        rows,
        draftWorkdir: activeWorkspacePath() ?? undefined
      })
      terminalTabs.update((list) =>
        list.map((t) => (t.id === tabId ? { ...t, terminalId: res.terminalId } : t))
      )
      if (res.replay) {
        writeToTerminalTab(tabId, res.replay)
      }
      return { ...tab, terminalId: res.terminalId }
    } catch (error) {
      writeToTerminalTab(
        tabId,
        `\r\n[DeepChat Terminal] Failed to attach PTY: ${error instanceof Error ? error.message : String(error)}\r\n`
      )
    }
  } else {
    setTimeout(() => {
      writeToTerminalTab(tabId, 'DeepChat NSH Terminal ready (standalone mode)\r\n$ ')
    }, 0)
  }
  return tab
}

export async function sendTerminalData(tabId: string, data: string): Promise<void> {
  const tab = terminalTabs().find((t) => t.id === tabId)
  if (!tab) return
  if (tab.terminalId && coreStatus().state === 'ready') {
    try {
      await createTerminalClient().sendInput(tab.terminalId, data)
      return
    } catch {
      // fall through
    }
  }
  // Local echo fallback in standalone headless test mode
  writeToTerminalTab(tabId, data === '\r' ? '\r\n$ ' : data)
}

export async function resizeTerminalTab(tabId: string, cols: number, rows: number): Promise<void> {
  const tab = terminalTabs().find((t) => t.id === tabId)
  if (tab?.terminalId && coreStatus().state === 'ready') {
    await createTerminalClient()
      .resize(tab.terminalId, cols, rows)
      .catch(() => {})
  }
}

export async function closeTerminalTab(tabId: string): Promise<void> {
  const tab = terminalTabs().find((t) => t.id === tabId)
  terminalRefs.delete(tabId)
  terminalTabs.update((list) => list.filter((t) => t.id !== tabId))
  if (activeTerminalTabId() === tabId) {
    activeTerminalTabId.set(terminalTabs()[0]?.id ?? null)
  }
  if (tab?.terminalId && coreStatus().state === 'ready') {
    await createTerminalClient()
      .kill(tab.terminalId)
      .catch(() => {})
  }
}

export function subscribeTerminalEvents(): () => void {
  try {
    const client = createTerminalClient()
    const offOut = client.onOutput((ev) => {
      // Strict terminalId isolation: route bytes ONLY to the owning tab instance.
      const owner = terminalTabs().find((t) => t.terminalId === ev.terminalId)
      if (owner) {
        writeToTerminalTab(owner.id, ev.data)
      }
    })
    const offExit = client.onExit((ev) => {
      terminalTabs.update((list) =>
        list.map((t) =>
          t.terminalId === ev.terminalId ? { ...t, exited: true, exitCode: ev.exitCode ?? null } : t
        )
      )
    })
    return () => {
      offOut()
      offExit()
    }
  } catch {
    return () => {}
  }
}
