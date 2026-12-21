import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { app, ipcMain, webContents as electronWebContents } from 'electron'
import { optimizer } from '@electron-toolkit/utils'
import { createElectronHostPorts } from '@/host/electronHost'
import { WindowPresenter } from '../desktop/window'
import { PluginSettingsWindow } from '../desktop/pluginSettingsWindow'
import { FreefallPermissionGuideWindow } from '../desktop/freefallPermissionGuideWindow'
import { ShortcutPresenter } from '../desktop/shortcut'
import { NotificationService } from '../desktop/notification'
import { ElectronWindowNotificationTargets } from '../notifications/electronWindowNotificationTargets'
import { TabPresenter } from '../desktop/tab'
import { TrayPresenter } from '../desktop/tray'
import { FloatingButtonPresenter } from '../desktop/floatingButton'
import { YoBrowserPresenter } from '../desktop/browser/YoBrowserPresenter'
import { ComputerUsePreviewPresenter } from '@/desktop/computerUse/ComputerUsePreviewPresenter'
import { AgentPreviewCoordinator } from '@/desktop/preview/AgentPreviewCoordinator'
import { registerClipboardIpc } from './clipboardIpc'
import { createRendererIpcAuthorizer } from './rendererIpcSecurity'
import { registerDeepchatRoutes } from './electronRoutes'
import {
  createCoreComposition,
  type CoreCompositionControl,
  type MainProcessControl
} from './coreComposition'
import type { CoreShellAdapterFactory } from './coreShellAdapters'
import type { SettingsStore } from '../config/settingsStore'
import type { SecretStore } from '../config/secretStore'
import type { PrivacySettings } from './privacy'
import type { ProxySettings } from '@/platform/proxySettings'
import type { McpSettings } from '@/mcp/settings'
import type { McpAppSandboxRegistry } from '@/mcp/apps/sandboxRegistry'
import type { AcpCatalogSettings } from '@/agent/acp/catalog/settings'
import type { MainDatabase } from '../data/mainDatabase'
import type { SettingsDatabase } from '@/settings/data/database'
import type { ProviderDatabase } from '../provider/data/database'
import type { AgentDatabase } from '@/agent/data/database'
import type { DatabaseSecurityService } from './databaseSecurity'
import type { StartupWorkloadCoordinator } from './startupWorkloadCoordinator'

export type { CoreCompositionControl, MainProcessControl } from './coreComposition'

export function createElectronShellAdapterFactory(options: {
  onWindowCreated: (isMainWindow: boolean) => void
  startupWorkloadCoordinator: StartupWorkloadCoordinator
}): CoreShellAdapterFactory {
  let boundWindowPresenter: WindowPresenter | null = null

  return {
    shouldCreateInitialWindow: true,
    createWindowPresenter: ({
      getCloseToQuit,
      getContentProtectionEnabled,
      onRestartRequested
    }) => {
      const presenter = new WindowPresenter(
        { getCloseToQuit, getContentProtectionEnabled },
        onRestartRequested,
        options.onWindowCreated,
        options.startupWorkloadCoordinator
      )
      boundWindowPresenter = presenter
      return presenter
    },
    sendToWebContents: (webContentsId, channel, ...args) => {
      if (boundWindowPresenter) {
        return boundWindowPresenter.sendToWebContents(webContentsId, channel, ...args)
      }
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) return false
      target.send(channel, ...args)
      return true
    },
    watchRendererDestroyed: (webContentsId, listener) => {
      const target = electronWebContents.fromId(webContentsId)
      if (!target || target.isDestroyed()) {
        queueMicrotask(listener)
        return () => {}
      }
      target.once('destroyed', listener)
      return () => target.removeListener('destroyed', listener)
    },
    applyContentProtection: (windowPresenter, enabled) => {
      ;(windowPresenter as WindowPresenter).applyContentProtection(enabled)
    },
    createNotificationTargets: (windowPresenter, getTabPresenter, onUnavailable) =>
      new ElectronWindowNotificationTargets(
        windowPresenter,
        () => getTabPresenter() as TabPresenter | undefined,
        onUnavailable
      ),
    createShortcutPresenter: (desktopSettings, windowPresenter, publishEvent) =>
      new ShortcutPresenter(desktopSettings, windowPresenter, publishEvent),
    createTrayPresenter: (desktopSettings, windowPresenter) =>
      new TrayPresenter(desktopSettings, windowPresenter),
    createNotificationService: (desktopSettings, publishEvent) =>
      new NotificationService(desktopSettings, publishEvent),
    createPreviewCoordinator: () => new AgentPreviewCoordinator(),
    createBrowserAutomation: (windowPresenter, publishEvent, previewCoordinator) =>
      new YoBrowserPresenter(
        windowPresenter,
        publishEvent,
        previewCoordinator as AgentPreviewCoordinator
      ),
    createComputerUsePreview: (windowPresenter, previewCoordinator) =>
      new ComputerUsePreviewPresenter(
        windowPresenter,
        previewCoordinator as AgentPreviewCoordinator
      ),
    createTabPresenter: (windowPresenter, desktopSessionBinding, onStartupReady) => {
      const presenter = new TabPresenter(windowPresenter, desktopSessionBinding, onStartupReady)
      ;(windowPresenter as WindowPresenter).bindTabPresenter(presenter)
      return presenter
    },
    createFloatingButton: ({
      agentSettings,
      desktopSettings,
      sessionQuery,
      desktopSessionBinding,
      windowPresenter,
      tabPresenter
    }) =>
      new FloatingButtonPresenter(
        agentSettings,
        desktopSettings,
        sessionQuery,
        desktopSessionBinding,
        windowPresenter as WindowPresenter,
        tabPresenter as TabPresenter
      ),
    createPluginSettingsWindow: () => new PluginSettingsWindow(),
    createFreefallPermissionGuideWindow: (deps) => new FreefallPermissionGuideWindow(deps),
    registerTransport: (routeDispatcher, pluginSettingsWindow) => {
      const authorizeRendererIpc = createRendererIpcAuthorizer({
        rendererDirectoryUrl: pathToFileURL(path.join(__dirname, '../renderer/')).href,
        developmentServerUrl: app.isPackaged ? undefined : process.env.ELECTRON_RENDERER_URL,
        pluginSettingsWindow: pluginSettingsWindow as PluginSettingsWindow
      })
      registerDeepchatRoutes(ipcMain, routeDispatcher, authorizeRendererIpc)
      registerClipboardIpc(ipcMain, authorizeRendererIpc)
    },
    setupShellLifecycle: ({
      isRunning,
      isStopping,
      publishEvent,
      windowPresenter,
      shortcutPresenter,
      onAppFocus,
      onAvailabilityChanged
    }) => {
      app.on('accessibility-support-changed', (_event, enabled) => {
        publishEvent('appRuntime.accessibilityChanged', { enabled })
      })

      app.on('browser-window-created', (_, window) => {
        optimizer.watchWindowShortcuts(window)
      })

      app.on('activate', () => {
        if (!isRunning()) return
        if (windowPresenter.restoreMainWindowHiddenByClose()) {
          return
        }

        if (windowPresenter.getAllWindows().length === 0) {
          void windowPresenter.createAppWindow({ initialRoute: 'chat' })
        }
      })

      app.on('did-resign-active', () => {
        setTimeout(() => {
          if (app.isHidden()) {
            windowPresenter.clearMainWindowHiddenByClose()
          }
        }, 0)
      })

      app.on('browser-window-focus', () => {
        if (isStopping()) return
        shortcutPresenter.registerShortcuts()
        onAppFocus()
        onAvailabilityChanged()
      })

      app.on('browser-window-blur', () => {
        setTimeout(() => {
          const isAnyWindowFocused = windowPresenter
            .getAllWindows()
            .some((window) => !window.isDestroyed() && window.isFocused())

          if (!isAnyWindowFocused) {
            shortcutPresenter.unregisterShortcuts()
          }
        }, 50)
      })
    }
  }
}

export async function createMainProcessControl(dependencies: {
  previousAppVersion?: string
  settingsStore: SettingsStore
  secretStore: SecretStore
  privacySettings: PrivacySettings
  proxySettings: ProxySettings
  mcpSettings: McpSettings
  mcpAppSandboxRegistry: McpAppSandboxRegistry
  acpCatalogSettings: AcpCatalogSettings
  database: MainDatabase
  settingsDatabase: SettingsDatabase
  providerDatabase: ProviderDatabase
  agentDatabase: AgentDatabase
  databaseSecurityService: DatabaseSecurityService
  startupWorkloadCoordinator: StartupWorkloadCoordinator
  startupRunId: string
  requestUpdateInstall: (installAction: () => void) => Promise<void>
  onWindowCreated: (isMainWindow: boolean) => void
  splash: import('./splashWindow').SplashWindow
  bindControl: (control: MainProcessControl) => void
}): Promise<CoreCompositionControl> {
  const host = createElectronHostPorts()
  const shell = createElectronShellAdapterFactory({
    onWindowCreated: dependencies.onWindowCreated,
    startupWorkloadCoordinator: dependencies.startupWorkloadCoordinator
  })
  return await createCoreComposition({
    ...dependencies,
    host,
    shell
  })
}
