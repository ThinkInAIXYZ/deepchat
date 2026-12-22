import type {
  DeepchatEventName,
  DeepchatEventPayload,
  DeepchatEventPublisher
} from '@shared/contracts/events'
import type {
  IComputerUsePreviewPresenter,
  IShortcutPresenter,
  ITabPresenter,
  IWindowPresenter,
  IYoBrowserPresenter
} from '@shared/types/desktop'
import type {
  FreefallPermissionGuideState,
  FreefallPermissionKey,
  FreefallPermissionsSnapshot
} from '@shared/freefallPermissions'
import type { ComputerUsePreviewObserver } from '@/mcp/toolManager'
import type { DesktopSettings } from '@/desktop/settings'
import type { DesktopSessionBinding } from '@/desktop/sessionBinding'
import type { AgentSettings } from '@/agent/settings'
import type { SessionQuery } from '@/session/query'
import type { PluginSettingsWindowPort } from '@/plugin'
import type { NotificationWindowTarget, WindowNotificationTargetPort } from '@/notifications'
import type { RouteDispatcher } from '@/routes'
import type { HostPorts } from '@/host/ports'

export interface SplashDebugPort {
  showDebugScenario(mode: 'loading' | 'recovery' | 'system-unlock' | 'unlock'): Promise<void>
  closeDebugScenario(): Promise<boolean>
}

export interface CoreTrayPort {
  init(): void
  destroy(): void
}

export interface CoreNotificationPort {
  showNotification(options: {
    id: string
    title: string
    body: string
    silent?: boolean
  }): Promise<string | undefined>
  showSessionCompletion(session: { id: string; title: string }): Promise<string | undefined>
  clearAllNotifications(): void
}

export interface CoreFloatingButtonPort {
  initialize(): Promise<void>
  refreshLanguage(): void
  refreshTheme(): Promise<void>
  refreshWidgetState(): Promise<void> | void
  setEnabled(enabled: boolean): void
  destroy(): void
}

export interface CorePreviewCoordinatorPort {
  shutdown(): void
}

export interface CoreTabPort extends ITabPresenter {
  refreshLanguage(): Promise<void> | void
  getWindowType(windowId: number): 'chat' | 'browser'
}

export type CoreComputerUsePreviewPort = IComputerUsePreviewPresenter &
  ComputerUsePreviewObserver & {
    shutdown(): void
  }

export interface CoreFreefallGuidePort {
  open(state: FreefallPermissionGuideState): Promise<void>
  updateSnapshot(snapshot: FreefallPermissionsSnapshot): void
  refreshLanguage(): void
  refreshTheme(): void
  close(): void
}

export interface CoreNotificationTargetsPort extends WindowNotificationTargetPort {
  sendDeepchatEvent<TName extends DeepchatEventName>(
    target: NotificationWindowTarget,
    name: TName,
    payload: DeepchatEventPayload<TName>
  ): Promise<boolean>
  markRendererReady(webContentsId: number): Promise<boolean> | boolean
  dispose(): void
}

export interface CoreShellAdapterFactory {
  readonly shouldCreateInitialWindow: boolean
  isChatWindowContext?(caller: { webContentsId: number; windowId: number | null }): boolean
  createWindowPresenter(deps: {
    getCloseToQuit(): boolean
    getContentProtectionEnabled(): boolean
    onRestartRequested(): void
  }): IWindowPresenter
  sendToWebContents(
    webContentsId: number,
    channel: string,
    ...args: unknown[]
  ): boolean | Promise<boolean> | void
  watchRendererDestroyed(webContentsId: number, listener: () => void): () => void
  applyContentProtection(windowPresenter: IWindowPresenter, enabled: boolean): void
  createNotificationTargets(
    windowPresenter: IWindowPresenter,
    getTabPresenter: () => CoreTabPort | undefined,
    onUnavailable: (webContentsId: number) => void
  ): CoreNotificationTargetsPort
  createShortcutPresenter(
    desktopSettings: DesktopSettings,
    windowPresenter: IWindowPresenter,
    publishEvent: DeepchatEventPublisher
  ): IShortcutPresenter
  createTrayPresenter(
    desktopSettings: DesktopSettings,
    windowPresenter: IWindowPresenter
  ): CoreTrayPort
  createNotificationService(
    desktopSettings: DesktopSettings,
    publishEvent: DeepchatEventPublisher
  ): CoreNotificationPort
  createPreviewCoordinator(): CorePreviewCoordinatorPort
  createBrowserAutomation(
    windowPresenter: IWindowPresenter,
    publishEvent: DeepchatEventPublisher,
    previewCoordinator: CorePreviewCoordinatorPort
  ): IYoBrowserPresenter
  createComputerUsePreview(
    windowPresenter: IWindowPresenter,
    previewCoordinator: CorePreviewCoordinatorPort
  ): CoreComputerUsePreviewPort
  createTabPresenter(
    windowPresenter: IWindowPresenter,
    desktopSessionBinding: DesktopSessionBinding,
    onStartupReady: () => void
  ): CoreTabPort
  createFloatingButton?(deps: {
    agentSettings: AgentSettings
    desktopSettings: DesktopSettings
    sessionQuery: SessionQuery
    desktopSessionBinding: DesktopSessionBinding
    windowPresenter: IWindowPresenter
    tabPresenter: CoreTabPort
  }): CoreFloatingButtonPort | null
  createPluginSettingsWindow(): PluginSettingsWindowPort
  createFreefallPermissionGuideWindow?(deps: {
    getLanguage: () => string
    getTheme: () => 'dark' | 'light'
    getAnchorBounds: () => { x: number; y: number; width: number; height: number } | null
    checkPermissions: () => Promise<FreefallPermissionsSnapshot>
    openSystemSettings: (permission: FreefallPermissionKey) => Promise<void>
    revealHelper: () => Promise<void>
    focusMainWindow: () => void
  }): CoreFreefallGuidePort | null
  registerTransport?(
    routeDispatcher: RouteDispatcher,
    pluginSettingsWindow: PluginSettingsWindowPort
  ): void
  onCoreRoutesReady?(routeDispatcher: RouteDispatcher): void
  setupShellLifecycle?(hooks: {
    isRunning: () => boolean
    isStopping: () => boolean
    publishEvent: DeepchatEventPublisher
    windowPresenter: IWindowPresenter
    shortcutPresenter: IShortcutPresenter
    onAppFocus: () => void
    onAvailabilityChanged: () => void
  }): void
  createSplashDebug?(): SplashDebugPort
}

export interface HeadlessEventSink {
  broadcast(channel: string, payload: unknown): void
  sendToClient(clientId: number, channel: string, payload: unknown): boolean
  sendToWindow(windowId: number, channel: string, payload: unknown): boolean
  onClientDisconnected?(clientId: number, listener: () => void): () => void
  getConnectedClients?(): ReadonlyArray<{
    clientId: number
    windowId: number
    kind: 'main' | 'settings'
  }>
}

export function createHeadlessBrowserAutomationStub(): IYoBrowserPresenter {
  const unavailable = async (): Promise<never> => {
    throw new Error(
      'Embedded Electron browser is disabled in Headless Core; configure an external CDP Chromium adapter.'
    )
  }
  return {
    getBrowserStatus: async () => null,
    loadUrl: unavailable,
    goBack: async () => null,
    goForward: async () => null,
    reload: async () => null,
    attachSessionBrowser: async () => false,
    updateSessionBrowserBounds: async () => false,
    detachSessionBrowser: async () => false,
    destroySessionBrowser: async () => {},
    shutdown: () => {},
    hasSessionBrowser: () => false,
    listSessionIds: () => [],
    setPreviewMode: async () => ({ updated: false, surface: 'renderer-canvas' as const }),
    dismissPreview: async () => ({ dismissed: false })
  } as unknown as IYoBrowserPresenter
}

export function createHeadlessShellAdapterFactory(options: {
  host: HostPorts
  sink: HeadlessEventSink
  browserAutomation?: IYoBrowserPresenter
  onRoutesReady?: (routeDispatcher: RouteDispatcher) => void
}): CoreShellAdapterFactory {
  let pendingProviderInstall: unknown = null
  let activeBrowserAutomation: IYoBrowserPresenter =
    options.browserAutomation ?? createHeadlessBrowserAutomationStub()

  const headlessWindowPresenter = {
    mainWindow: null,
    isApplicationQuitting: false,
    setApplicationQuitting: () => {},
    getSettingsWindowId: () => 2,
    getAllWindows: () => [],
    getFocusedWindow: () => null,
    isMainWindowFocused: () => true,
    createAppWindow: async () => 1,
    createSettingsWindow: async () => 2,
    closeSettingsWindow: () => true,
    focusMainWindow: () => true,
    show: () => {},
    hide: () => {},
    close: () => {},
    minimize: () => {},
    maximize: () => {},
    unmaximize: () => {},
    restoreMainWindowHiddenByClose: () => false,
    clearMainWindowHiddenByClose: () => {},
    destroyFloatingChatWindow: () => {},
    sendToAllWindows: (channel: string, ...args: unknown[]) => {
      options.sink.broadcast(channel, args[0])
      return true
    },
    sendToWindow: (windowId: number, channel: string, ...args: unknown[]) =>
      options.sink.sendToWindow(windowId, channel, args[0]),
    sendToMainWindow: async (channel: string, ...args: unknown[]) =>
      options.sink.sendToWindow(1, channel, args[0]),
    sendToWebContents: (webContentsId: number, channel: string, ...args: unknown[]) =>
      options.sink.sendToClient(webContentsId, channel, args[0]),
    sendSettingsNavigation: (windowId: number, payload: unknown) =>
      options.sink.sendToWindow(windowId, 'settings:navigate', payload),
    setPendingSettingsProviderInstall: (preview: unknown) => {
      pendingProviderInstall = preview
    },
    consumePendingSettingsProviderInstall: () => {
      const value = pendingProviderInstall
      pendingProviderInstall = null
      return value
    },
    notifySettingsReady: () => true,
    previewFile: async () => false
  } as unknown as IWindowPresenter

  return {
    shouldCreateInitialWindow: false,
    isChatWindowContext: (caller) => {
      if (caller.windowId === null) {
        return false
      }
      const connected = options.sink.getConnectedClients?.() ?? []
      return connected.some(
        (client) =>
          client.clientId === caller.webContentsId &&
          client.windowId === caller.windowId &&
          client.kind === 'main'
      )
    },
    createWindowPresenter: () => headlessWindowPresenter,
    sendToWebContents: (webContentsId, channel, ...args) =>
      options.sink.sendToClient(webContentsId, channel, args[0]),
    watchRendererDestroyed: (webContentsId, listener) =>
      options.sink.onClientDisconnected?.(webContentsId, listener) ?? (() => {}),
    applyContentProtection: () => {},
    createNotificationTargets: () => {
      const getTargets = (): NotificationWindowTarget[] => {
        const connected = options.sink.getConnectedClients?.() ?? []
        if (connected.length > 0) {
          return connected.map((c) => ({
            windowId: c.windowId,
            webContentsId: c.clientId,
            kind: c.kind
          }))
        }
        return [{ windowId: 1, webContentsId: 1, kind: 'main' }]
      }
      return {
        getTargetForWindow: async (windowId) => getTargets().find((t) => t.windowId === windowId),
        getTargetByWebContents: async (webContentsId) =>
          getTargets().find((t) => t.webContentsId === webContentsId),
        getFocusedTarget: async () => getTargets()[0],
        getExistingTargets: async () => getTargets(),
        send: async (target, delivery) =>
          options.sink.sendToClient(target.webContentsId, 'deepchat:event', {
            name: 'notification.delivered',
            payload: delivery
          }),
        sendDeepchatEvent: async (target, name, payload) =>
          options.sink.sendToClient(target.webContentsId, 'deepchat:event', {
            name,
            payload
          }),
        markRendererReady: () => true,
        dispose: () => {}
      }
    },
    createShortcutPresenter: () =>
      ({
        registerShortcuts: () => {},
        unregisterShortcuts: () => {},
        destroy: () => {}
      }) as unknown as IShortcutPresenter,
    createTrayPresenter: () => ({
      init: () => {},
      destroy: () => {}
    }),
    createNotificationService: (_desktopSettings, publishEvent) => ({
      showNotification: async (payload) => {
        publishEvent('notification.sysNotifyRequested' as DeepchatEventName, payload as never)
        return payload.id
      },
      showSessionCompletion: async () => undefined,
      clearAllNotifications: () => {}
    }),
    createPreviewCoordinator: () => ({
      shutdown: () => {}
    }),
    createBrowserAutomation: () =>
      new Proxy({} as IYoBrowserPresenter, {
        get(_target, prop) {
          if (prop === '__setAdapter') {
            return (next: IYoBrowserPresenter) => {
              activeBrowserAutomation = next
            }
          }
          const value = (activeBrowserAutomation as unknown as Record<PropertyKey, unknown>)[prop]
          return typeof value === 'function' ? value.bind(activeBrowserAutomation) : value
        }
      }),
    createComputerUsePreview: () =>
      ({
        setPreviewMode: async () => ({ updated: false, surface: 'renderer-canvas' as const }),
        dismissPreview: async () => ({ dismissed: false }),
        started: () => {},
        completed: () => {},
        failed: () => {},
        shutdown: () => {}
      }) as unknown as CoreComputerUsePreviewPort,
    createTabPresenter: (_win, _binding, onStartupReady) => {
      queueMicrotask(onStartupReady)
      return {
        getWindowType: () => 'chat',
        refreshLanguage: async () => {},
        destroy: () => {}
      } as unknown as CoreTabPort
    },
    // Floating button & floating chat window are explicitly removed in NSH v1.
    createFloatingButton: () => null,
    createPluginSettingsWindow: () => ({
      open: async () => undefined,
      close: () => {},
      closeAll: () => {},
      getPluginIdForWebContents: () => null
    }),
    createFreefallPermissionGuideWindow: () => null,
    onCoreRoutesReady: (routeDispatcher) => {
      options.onRoutesReady?.(routeDispatcher)
    },
    createSplashDebug: () => ({
      showDebugScenario: async () => {},
      closeDebugScenario: async () => false
    })
  }
}
