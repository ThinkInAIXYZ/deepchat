import { UrlScheme } from 'nsh'
import { Application, Tray, Window, isAvailable } from 'nsh/desktop'
import { shutdownNshCore } from '../api'
import { openSettingsSection } from '../stores/app'
import { startNewThread } from '../stores/sessionStore'
import { pushToast } from '../ui'
import trayIcon from '../../assets/icons/sparkles.svg'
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
  try {
    Tray.set({
      icon: trayIcon,
      tooltip: 'DeepChat',
      onClick: () => focusOrShowMainWindow(),
      menu: [
        {
          label: 'Show DeepChat',
          onSelect: () => focusOrShowMainWindow()
        },
        {
          label: 'New Chat',
          onSelect: () => {
            focusOrShowMainWindow()
            startNewThread()
          }
        },
        {
          label: 'Settings...',
          onSelect: () => openSettingsSection('common')
        },
        {
          label: 'Quit DeepChat',
          onSelect: () => {
            void shutdownNshCore().finally(() => Application.quit())
          }
        }
      ]
    })
  } catch {
    // Tray unavailable in headless tests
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
