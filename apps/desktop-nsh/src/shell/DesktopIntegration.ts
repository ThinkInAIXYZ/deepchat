import { UrlScheme, effect } from 'nsh'
import { Application, Tray, Window, isAvailable } from 'nsh/desktop'
import { getContextMenuLabels } from '@shared/i18n'
import { shutdownNshCore } from '../api'
import { currentLocale, openSettingsSection } from '../stores/app'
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
                void shutdownNshCore().finally(() => Application.quit())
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
        await shutdownNshCore().catch(() => {})
        Application.quit()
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
