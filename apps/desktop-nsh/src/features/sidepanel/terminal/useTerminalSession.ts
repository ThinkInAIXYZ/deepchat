import { computed, signal } from 'nsh'
import type { TerminalRef } from 'nsh/base'
import { coreStatus, createSessionClient, createTerminalClient } from '../../../api'
import { defaultChatWorkspacePath, selectedAgentId } from '../../../stores/projectStore'
import { activeSessionId } from '../../../stores/sessionStore'
import { resolveWorkspaceRootForSession, sessionKeyFor } from '../workspace/useWorkspaceSync'

const MAX_TERMINAL_HISTORY_CHARS = 256 * 1024

export interface TerminalTabItem {
  id: string
  ownerSessionKey: string
  sessionId: string | null
  ownedDraftSession?: boolean
  terminalId: string | null
  cwd?: string | null
  shell?: string | null
  title: string
  exited: boolean
  exitCode?: number | null
}

const allTerminalTabs = signal<TerminalTabItem[]>([])
const activeTerminalTabBySession = signal<Record<string, string | null>>({})

export const currentTerminalSessionKey = computed(() => sessionKeyFor(activeSessionId()))

export const terminalTabs = computed<TerminalTabItem[]>(() => {
  const key = currentTerminalSessionKey()
  return allTerminalTabs().filter((t) => t.ownerSessionKey === key)
})

export const activeTerminalTabId = computed<string | null>(() => {
  const key = currentTerminalSessionKey()
  const list = terminalTabs()
  const saved = activeTerminalTabBySession()[key]
  if (saved && list.some((t) => t.id === saved)) {
    return saved
  }
  return list[0]?.id ?? null
})

export function selectTerminalTab(tabId: string): void {
  const tab = allTerminalTabs().find((t) => t.id === tabId)
  if (!tab) return
  activeTerminalTabBySession.update((map) => ({
    ...map,
    [tab.ownerSessionKey]: tabId
  }))
}

export function updateTerminalTabTitle(tabId: string, title: string): void {
  if (!title) return
  allTerminalTabs.update((list) =>
    list.map((item) => (item.id === tabId ? { ...item, title } : item))
  )
}

const terminalRefs = new Map<string, TerminalRef>()
const outputHistoryByTab = new Map<string, string>()

function appendHistory(tabId: string, data: string): void {
  const prev = outputHistoryByTab.get(tabId) ?? ''
  let next = prev + data
  if (next.length > MAX_TERMINAL_HISTORY_CHARS) {
    next = next.slice(next.length - MAX_TERMINAL_HISTORY_CHARS)
  }
  outputHistoryByTab.set(tabId, next)
}

export function registerTerminalRef(
  tabId: string,
  ref: TerminalRef | null,
  expectedRef?: TerminalRef | null
): void {
  if (ref) {
    const existing = terminalRefs.get(tabId)
    if (existing === ref) return
    terminalRefs.set(tabId, ref)
    const history = outputHistoryByTab.get(tabId)
    if (history) {
      try {
        ref.reset()
        ref.write(history)
      } catch {
        // ignore replay errors on detached refs
      }
    }
  } else {
    if (expectedRef && terminalRefs.get(tabId) !== expectedRef) {
      return
    }
    terminalRefs.delete(tabId)
  }
}

export function writeToTerminalTab(tabId: string, data: string): void {
  if (!data) return
  appendHistory(tabId, data)
  const ref = terminalRefs.get(tabId)
  if (ref) {
    try {
      ref.write(data)
    } catch {
      // ref may be detaching during unmount
    }
  }
}

function resolveTerminalWorkdir(sessionId: string | null): string | undefined {
  return (
    resolveWorkspaceRootForSession(sessionId) ?? defaultChatWorkspacePath()?.trim() ?? undefined
  )
}

export async function createTerminalTab(cols = 80, rows = 24): Promise<TerminalTabItem> {
  const currentSid = activeSessionId()
  const ownerKey = sessionKeyFor(currentSid)
  const tabId = `term-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
  const existingForSession = allTerminalTabs().filter((t) => t.ownerSessionKey === ownerKey)
  const index = existingForSession.length + 1
  const workdir = resolveTerminalWorkdir(currentSid)

  const tab: TerminalTabItem = {
    id: tabId,
    ownerSessionKey: ownerKey,
    sessionId: null,
    terminalId: null,
    cwd: workdir ?? null,
    shell: null,
    title: `Terminal ${index}`,
    exited: false
  }
  allTerminalTabs.update((list) => [...list, tab])
  activeTerminalTabBySession.update((map) => ({ ...map, [ownerKey]: tabId }))

  if (coreStatus().state === 'ready') {
    try {
      const sessionClient = createSessionClient()
      const terminalClient = createTerminalClient()
      const currentSidAlreadyAttached =
        currentSid !== null &&
        allTerminalTabs().some((t) => t.id !== tabId && t.sessionId === currentSid && !t.exited)

      let targetSessionId: string
      let isDraftSession = false

      if (currentSid && !currentSidAlreadyAttached) {
        await sessionClient.activate(currentSid)
        targetSessionId = currentSid
      } else {
        const draft = await sessionClient.createDraftSession(
          selectedAgentId() || 'deepchat',
          workdir ?? null
        )
        targetSessionId = draft.sessionId
        isDraftSession = true
      }

      // If tab was closed while awaiting session setup, discard any draft session we created.
      if (!allTerminalTabs().some((t) => t.id === tabId)) {
        if (isDraftSession) {
          await sessionClient.discardDraftSession(targetSessionId).catch(() => {})
        }
        return tab
      }

      const res = await terminalClient.attach({
        sessionId: targetSessionId,
        cols,
        rows,
        draftWorkdir: isDraftSession ? workdir : undefined
      })

      if (!allTerminalTabs().some((t) => t.id === tabId)) {
        await terminalClient.kill(res.terminalId).catch(() => {})
        if (isDraftSession) {
          await sessionClient.discardDraftSession(targetSessionId).catch(() => {})
        }
        return tab
      }

      allTerminalTabs.update((list) =>
        list.map((t) =>
          t.id === tabId
            ? {
                ...t,
                sessionId: targetSessionId,
                ownedDraftSession: isDraftSession,
                terminalId: res.terminalId,
                cwd: res.cwd ?? t.cwd ?? null,
                shell: res.shell ?? null,
                exited: res.status === 'exited',
                exitCode: res.exitCode ?? null
              }
            : t
        )
      )
      if (res.replay) {
        writeToTerminalTab(tabId, res.replay)
      }
      return {
        ...tab,
        sessionId: targetSessionId,
        ownedDraftSession: isDraftSession,
        terminalId: res.terminalId,
        cwd: res.cwd ?? tab.cwd ?? null,
        shell: res.shell ?? null
      }
    } catch (error) {
      writeToTerminalTab(
        tabId,
        `\r\n[DeepChat Terminal] Failed to attach PTY: ${error instanceof Error ? error.message : String(error)}\r\n`
      )
    }
  } else {
    setTimeout(() => {
      if (allTerminalTabs().some((t) => t.id === tabId)) {
        writeToTerminalTab(tabId, 'DeepChat NSH Terminal ready (standalone mode)\r\n$ ')
      }
    }, 0)
  }
  return tab
}

export async function restartTerminalTab(tabId: string, cols = 80, rows = 24): Promise<void> {
  const tab = allTerminalTabs().find((t) => t.id === tabId)
  if (!tab || !tab.sessionId || coreStatus().state !== 'ready') return
  try {
    const workdir =
      tab.cwd ??
      resolveTerminalWorkdir(tab.ownerSessionKey === '__new__' ? null : tab.ownerSessionKey)
    const res = await createTerminalClient().restart({
      sessionId: tab.sessionId,
      cols,
      rows,
      draftWorkdir: tab.ownedDraftSession ? workdir : undefined
    })
    outputHistoryByTab.set(tabId, '')
    terminalRefs.get(tabId)?.reset()
    allTerminalTabs.update((list) =>
      list.map((t) =>
        t.id === tabId
          ? {
              ...t,
              terminalId: res.terminalId,
              cwd: res.cwd ?? t.cwd ?? null,
              shell: res.shell ?? t.shell ?? null,
              exited: res.status === 'exited',
              exitCode: res.exitCode ?? null
            }
          : t
      )
    )
    if (res.replay) {
      writeToTerminalTab(tabId, res.replay)
    }
  } catch (error) {
    writeToTerminalTab(
      tabId,
      `\r\n[DeepChat Terminal] Failed to restart PTY: ${error instanceof Error ? error.message : String(error)}\r\n`
    )
  }
}

export async function sendTerminalData(tabId: string, data: string): Promise<void> {
  const tab = allTerminalTabs().find((t) => t.id === tabId)
  if (!tab || tab.exited) return
  // Strict per-session PTY isolation (D06): never forward input to another session's terminal.
  if (tab.ownerSessionKey !== currentTerminalSessionKey()) return

  if (tab.terminalId && coreStatus().state === 'ready') {
    try {
      await createTerminalClient().sendInput(tab.terminalId, data)
      return
    } catch {
      // fall through only in standalone mode
      return
    }
  }
  // Local echo fallback in standalone headless test mode
  writeToTerminalTab(tabId, data === '\r' ? '\r\n$ ' : data)
}

export async function resizeTerminalTab(tabId: string, cols: number, rows: number): Promise<void> {
  const tab = allTerminalTabs().find((t) => t.id === tabId)
  if (!tab || tab.exited) return
  if (tab.terminalId && coreStatus().state === 'ready') {
    await createTerminalClient()
      .resize(tab.terminalId, cols, rows)
      .catch(() => {})
  }
}

export async function closeTerminalTab(tabId: string): Promise<void> {
  const tab = allTerminalTabs().find((t) => t.id === tabId)
  terminalRefs.delete(tabId)
  outputHistoryByTab.delete(tabId)
  allTerminalTabs.update((list) => list.filter((t) => t.id !== tabId))
  if (tab) {
    const remaining = allTerminalTabs().filter((t) => t.ownerSessionKey === tab.ownerSessionKey)
    activeTerminalTabBySession.update((map) => {
      if (map[tab.ownerSessionKey] !== tabId) return map
      return {
        ...map,
        [tab.ownerSessionKey]: remaining[0]?.id ?? null
      }
    })
  }
  if (tab?.terminalId && coreStatus().state === 'ready') {
    await createTerminalClient()
      .kill(tab.terminalId)
      .catch(() => {})
  }
  if (tab?.ownedDraftSession && tab.sessionId && coreStatus().state === 'ready') {
    await createSessionClient()
      .discardDraftSession(tab.sessionId)
      .catch(() => {})
  }
}

export function subscribeTerminalEvents(): () => void {
  try {
    const client = createTerminalClient()
    const offOut = client.onOutput((ev) => {
      // Strict terminalId isolation: route bytes ONLY to the owning tab instance.
      const owner = allTerminalTabs().find((t) => t.terminalId === ev.terminalId)
      if (owner) {
        writeToTerminalTab(owner.id, ev.data)
      }
    })
    const offExit = client.onExit((ev) => {
      allTerminalTabs.update((list) =>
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
