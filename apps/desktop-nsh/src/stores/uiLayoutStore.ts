import { signal, type JSX } from 'nsh'
import {
  activeSessionId,
  getSessionDraft,
  onSessionNavigation,
  setSessionDraft
} from './sessionStore'

export type SidePanelMode = 'workspace' | 'terminal' | 'preview' | 'delegation' | 'browser'

export const sidebarOpen = signal(true)
export const sidebarWidth = signal(260)
export const sidePanelOpen = signal(false)
export const sidePanelMode = signal<SidePanelMode>('workspace')
export const sidePanelWidth = signal(420)
export const chatSearchOpen = signal(false)
export const commandPaletteOpen = signal(false)
export const pluginsHubOpen = signal(false)
export const tapeInspectorOpen = signal(false)
export const traceDialogOpen = signal(false)
export const freefallGuideOpen = signal(false)
export const cliApprovalOpen = signal(false)
export const pendingClearSessionRequest = signal<{ sessionId: string; nonce: number } | null>(null)
export const composerQuoteText = signal<string | null>(null)
export const activeWorkspacePath = signal<string | null>(null)

// Extensible UI slots registered by M06 (SidePanel), M07/M08 (Settings/Plugins/Inspector), M09 (Sandboxes/Mermaid)
export type SlotRenderer = () => JSX.Element

export const sidePanelSlot = signal<SlotRenderer | null>(null)
export const browserPanelSlot = signal<SlotRenderer | null>(null)
export const settingsWindowSlot = signal<SlotRenderer | null>(null)
export const pluginsHubSlot = signal<SlotRenderer | null>(null)
export const tapeInspectorSlot = signal<SlotRenderer | null>(null)
export const traceDialogSlot = signal<SlotRenderer | null>(null)
export const freefallGuideSlot = signal<SlotRenderer | null>(null)
export const cliApprovalSlot = signal<SlotRenderer | null>(null)
export const mcpOverlaysSlot = signal<SlotRenderer | null>(null)
export const toolchainMissingBannerSlot = signal<SlotRenderer | null>(null)
export const startupUpdateCheckSlot = signal<(() => void) | null>(null)

onSessionNavigation(() => {
  if (pluginsHubOpen()) {
    pluginsHubOpen.set(false)
  }
})

let sidebarAnimator: (() => void) | null = null

export function registerSidebarAnimator(fn: (() => void) | null): void {
  sidebarAnimator = fn
}

export function toggleSidebar(): void {
  sidebarAnimator?.()
  sidebarOpen.update((v) => !v)
}

export function openSidePanel(mode: SidePanelMode): void {
  sidePanelMode.set(mode)
  sidePanelOpen.set(true)
}

export function toggleSidePanel(mode?: SidePanelMode): void {
  if (mode && sidePanelOpen() && sidePanelMode() !== mode) {
    sidePanelMode.set(mode)
    return
  }
  if (mode) {
    sidePanelMode.set(mode)
  }
  sidePanelOpen.update((v) => !v)
}

let clearConfirmNonce = 0

export function requestClearSessionConfirm(sessionId: string): void {
  clearConfirmNonce += 1
  pendingClearSessionRequest.set({ sessionId, nonce: clearConfirmNonce })
}

export function quoteToComposer(text: string): void {
  const sid = activeSessionId() ?? '__new__'
  const prev = getSessionDraft(activeSessionId())
  setSessionDraft(sid, prev ? `${prev}\n${text}` : text)
}
