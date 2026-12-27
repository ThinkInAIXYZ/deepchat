import { Notifications, UrlScheme, effect, wakeCount } from 'nsh'
import { Application, Tray, Window, isAvailable, type WindowRef } from 'nsh/desktop'
import { getContextMenuLabels } from '@shared/i18n'
import { CoreBridge, coreStatus, shutdownNshCore } from '../api'
import { currentLocale, openSettingsSection } from '../stores/app'
import {
  activePendingInteractions,
  isSubmittingNewTurn,
  pendingApprovals,
  streamingSessionIds
} from '../stores/chatStreamStore'
import { startNewThread } from '../stores/sessionStore'
import { pushToast } from '../ui'
import trayIcon from '../../assets/tray-icon.svg'
import { redactDeepLinkUrl } from './DeepLinkHandler'

export interface DesktopIntegrationOptions {
  onOpenFiles?: (paths: string[]) => void
  onDeepLink?: (url: string) => void
}

function focusOrShowMainWindow(): void {
  const main = Window.get('main')
  if (main) {
    main.show()
    main.focus()
  }
}

function toggleMainWindowVisibility(): void {
  const main = Window.get('main')
  if (!main) return
  const st = main.state()
  if (st?.visible && !st.minimized) {
    main.hide()
  } else {
    main.show()
    main.focus()
  }
}

export function installDesktopIntegration(options: DesktopIntegrationOptions = {}): () => void {
  const cleanups: Array<() => void> = []

  // Deep link handler (`deepchat://...`) — never echo raw query strings or secrets.
  try {
    cleanups.push(
      UrlScheme.on('open', (ev) => {
        focusOrShowMainWindow()
        if (options.onDeepLink) {
          options.onDeepLink(ev.url)
        } else {
          pushToast({
            title: 'Deep link received',
            description: redactDeepLinkUrl(ev.url),
            tone: 'info'
          })
        }
      })
    )
  } catch {
    // UrlScheme unavailable in minimal headless environment
  }

  if (!isAvailable) {
    return () => {
      for (const fn of cleanups) fn()
    }
  }

  // Single-flight graceful quit so repeated Cmd+Q / Tray Quit / quitRequest events
  // always await the same in-flight shutdownNshCore() before terminating the app.
  let quitInFlight: Promise<void> | null = null
  const quitGracefully = (): Promise<void> => {
    if (!quitInFlight) {
      quitInFlight = shutdownNshCore()
        .catch(() => {})
        .finally(() => {
          Application.quit()
        })
    }
    return quitInFlight
  }

  // System Tray (NO floating button or floating chat window in NSH v1!)
  // Omit `onClick` so primary (left) click opens the same native tray menu as secondary (right) click.
  try {
    effect(() => {
      const labels = getContextMenuLabels(currentLocale())
      try {
        Tray.set({
          icon: trayIcon,
          tooltip: 'DeepChat',
          menu: [
            {
              label: labels.showHide,
              onSelect: () => toggleMainWindowVisibility()
            },
            {
              label: labels.newConversation,
              onSelect: () => {
                focusOrShowMainWindow()
                startNewThread()
              }
            },
            {
              label: labels.settings,
              onSelect: () => openSettingsSection('common')
            },
            { type: 'separator' },
            {
              label: labels.quit,
              onSelect: () => {
                void quitGracefully()
              }
            }
          ]
        })
      } catch {
        // Tray unavailable in headless tests
      }
    })
  } catch {
    // Effect / tray unavailable outside a reactive scope
  }

  // Forward OS wake-from-sleep events to Rust Core so due scheduled jobs reconcile immediately (A07).
  try {
    if (typeof wakeCount === 'function') {
      let lastWake = 0
      try {
        lastWake = wakeCount()
      } catch {
        lastWake = 0
      }
      effect(() => {
        const nextWake = wakeCount()
        if (nextWake > lastWake) {
          lastWake = nextWake
          if (coreStatus().state === 'ready') {
            try {
              CoreBridge.sendPowerEvent('resume')
            } catch {
              // ignore when native core bridge is unavailable
            }
          }
        }
      })
    }
  } catch {
    // wakeCount / effect unavailable outside reactive desktop runtime
  }

  // Sync native Dock / Taskbar progress indicator with active chat streaming state
  try {
    let lastProgress: { win: WindowRef; busy: boolean } | null = null
    effect(() => {
      const mainWin = Window.get('main')
      const busy = isSubmittingNewTurn() || Object.values(streamingSessionIds()).some(Boolean)
      if (!mainWin) {
        lastProgress = null
        return
      }
      if (lastProgress && lastProgress.win === mainWin && lastProgress.busy === busy) return
      lastProgress = { win: mainWin, busy }
      try {
        mainWin.set({ progress: busy ? { state: 'indeterminate' } : null })
      } catch {
        // ignore when progress indicator is unavailable
      }
    })
    cleanups.push(() => {
      try {
        Window.get('main')?.set({ progress: null })
      } catch {
        // ignore
      }
    })
  } catch {
    // ignore outside reactive desktop runtime
  }

  // Request native Dock attention & update app badge when pending tool/question approvals arrive while unfocused
  try {
    let knownPendingKeys = new Set<string>()
    let lastBadgeCount = -1
    effect(() => {
      const mainWin = Window.get('main')
      const interactions = activePendingInteractions()
      const approvals = pendingApprovals()
      const currentKeys = new Set<string>([
        ...interactions.map((item) => `interaction:${item.key}`),
        ...approvals.map((item) => `approval:${item.id}`)
      ])

      let hasNewPending = false
      for (const key of currentKeys) {
        if (!knownPendingKeys.has(key)) {
          hasNewPending = true
          break
        }
      }
      knownPendingKeys = currentKeys

      const winFocused = Boolean(mainWin?.state()?.focused)
      const count = currentKeys.size

      if (count === 0 || winFocused) {
        if (lastBadgeCount !== 0) {
          lastBadgeCount = 0
          try {
            void Notifications.setBadge(0).catch(() => {})
          } catch {
            // ignore in capability-restricted/test environments
          }
        }
        return
      }

      if (lastBadgeCount !== count) {
        lastBadgeCount = count
        try {
          void Notifications.setBadge(count).catch(() => {})
        } catch {
          // ignore
        }
      }

      if (hasNewPending && mainWin) {
        try {
          mainWin.requestAttention({ critical: false })
        } catch {
          // ignore
        }
      }
    })
    cleanups.push(() => {
      if (lastBadgeCount > 0) {
        lastBadgeCount = 0
        try {
          void Notifications.setBadge(0).catch(() => {})
        } catch {
          // ignore
        }
      }
    })
  } catch {
    // ignore outside reactive desktop runtime
  }

  // Application lifecycle hooks
  try {
    cleanups.push(
      Application.on('reopen', () => {
        focusOrShowMainWindow()
      })
    )
    cleanups.push(
      Application.on('secondInstance', () => {
        focusOrShowMainWindow()
      })
    )
    cleanups.push(
      Application.on('openFiles', (ev) => {
        focusOrShowMainWindow()
        options.onOpenFiles?.(ev.paths)
      })
    )
    cleanups.push(
      Application.on('quitRequest', async () => {
        await quitGracefully()
      })
    )
  } catch {
    // ignore in non-desktop test mode
  }

  return () => {
    for (const fn of cleanups) {
      try {
        fn()
      } catch {
        // ignore
      }
    }
  }
}
