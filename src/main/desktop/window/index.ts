import logger from '@shared/logger'
import {
  BrowserWindow,
  shell,
  nativeImage,
  screen,
  webContents as electronWebContents,
  type WebContents
} from 'electron'
import { join } from 'path'
import { pathToFileURL } from 'url'
import icon from '../../../../resources/icon.png?asset'
import iconWin from '../../../../resources/icon.ico?asset'
import { is } from '@electron-toolkit/utils'
import type { IWindowPresenter } from '@shared/types/desktop'
import type { DesktopSettings } from '../settings'
import {
  resolveSettingsNavigationPath,
  type SettingsNavigationPayload
} from '@shared/settingsNavigation'
import { DEEPLINK_EVENTS, DEV_EVENTS, SETTINGS_EVENTS, SHORTCUT_EVENTS } from '@/events'
import windowStateManager from 'electron-window-state'
import { TabPresenter } from '../tab'
import { FloatingChatWindow } from './FloatingChatWindow'
import type { ProviderInstallPreview } from '@shared/providerDeeplink'
import { StartupWorkloadCoordinator } from '../../app/startupWorkloadCoordinator'
import { openExternalUrl } from '@/lib/externalUrl'
import { activateAppOnMac } from '@/lib/activateApp'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import { createDeepchatEventEnvelope } from '@shared/contracts/events'

type PendingSettingsMessage = {
  channel: string
  args: unknown[]
}

export class WindowPresenter implements IWindowPresenter {
  windows: Map<number, BrowserWindow>
  private settings: Pick<DesktopSettings, 'getCloseToQuit' | 'getContentProtectionEnabled'>
  private isQuitting: boolean = false
  private focusedWindowId: number | null = null
  private mainWindowId: number | null = null
  private mainWindowHiddenByClose = false
  private floatingChatWindow: FloatingChatWindow | null = null
  private settingsWindow: BrowserWindow | null = null
  private settingsWindowReady = false
  private pendingSettingsMessages: PendingSettingsMessage[] = []
  private pendingSettingsProviderInstalls: ProviderInstallPreview[] = []
  private readonly startupWorkloadCoordinator?: StartupWorkloadCoordinator
  private readonly restartApp: () => void
  private tabPresenter!: TabPresenter
  private readonly windowTabDeliveryQueues = new Map<number, Promise<void>>()

  private publishWindowStateChanged(windowId: number, existsOverride?: boolean): void {
    const window = BrowserWindow.fromId(windowId)
    const exists = existsOverride ?? Boolean(window && !window.isDestroyed())

    this.sendToAllWindows(
      DEEPCHAT_EVENT_CHANNEL,
      createDeepchatEventEnvelope('window.state.changed', {
        windowId,
        exists,
        isMaximized: exists ? window!.isMaximized() : false,
        isFullScreen: exists ? window!.isFullScreen() : false,
        isFocused: exists ? window!.isFocused() : false,
        version: Date.now()
      })
    )
  }

  constructor(
    settings: Pick<DesktopSettings, 'getCloseToQuit' | 'getContentProtectionEnabled'>,
    restartApp: () => void,
    private readonly onWindowCreated: (isMainWindow: boolean) => void,
    startupWorkloadCoordinator?: StartupWorkloadCoordinator
  ) {
    this.windows = new Map()
    this.settings = settings
    this.restartApp = restartApp
    this.startupWorkloadCoordinator = startupWorkloadCoordinator
  }

  applyContentProtection(enabled: boolean): void {
    logger.info(`Content protection setting changed to ${enabled}, restarting application.`)
    this.windows.forEach((window) => {
      if (!window.isDestroyed()) this.updateContentProtection(window, enabled)
    })
    setTimeout(() => this.restartApp(), 1000)
  }

  bindTabPresenter(tabPresenter: TabPresenter): void {
    this.tabPresenter = tabPresenter
  }

  private setupManagedWindowOpenHandler(window: BrowserWindow): void {
    window.webContents.setWindowOpenHandler(({ url }) => {
      openExternalUrl(url, 'managed window')
      return { action: 'deny' }
    })
  }

  public async openOrFocusSettingsTab(_windowId: number): Promise<void> {
    console.warn('openOrFocusSettingsTab is deprecated. Use openOrFocusSettingsWindow() instead.')
    await this.openOrFocusSettingsWindow()
  }

  get mainWindow(): BrowserWindow | undefined {
    const focused = this.getFocusedWindow()
    if (focused && !focused.isDestroyed()) {
      return focused
    }
    const allWindows = this.getAllWindows()
    return allWindows.length > 0 && !allWindows[0].isDestroyed() ? allWindows[0] : undefined
  }

  previewFile(filePath: string): void {
    let targetWindow = this.getFocusedWindow()
    if (!targetWindow && this.floatingChatWindow && this.floatingChatWindow.isShowing()) {
      const floatingWindow = this.floatingChatWindow.getWindow()
      if (floatingWindow) {
        targetWindow = floatingWindow
      }
    }
    if (!targetWindow) {
      targetWindow = this.mainWindow
    }

    if (targetWindow && !targetWindow.isDestroyed()) {
      logger.info(`Previewing file: ${filePath}`)
      if (process.platform === 'darwin') {
        targetWindow.previewFile(filePath)
      } else {
        shell.openPath(filePath)
      }
    } else {
      console.warn('Cannot preview file, no valid window found.')
    }
  }

  minimize(windowId: number): void {
    const window = this.windows.get(windowId)
    if (window && !window.isDestroyed()) {
      logger.info(`Minimizing window ${windowId}.`)
      window.minimize()
    } else {
      console.warn(`Failed to minimize window ${windowId}, window does not exist or is destroyed.`)
    }
  }

  maximize(windowId: number): void {
    const window = this.windows.get(windowId)
    if (window && !window.isDestroyed()) {
      logger.info(`Maximizing/unmaximizing window ${windowId}.`)
      if (window.isMaximized()) {
        window.unmaximize()
      } else {
        window.maximize()
      }
      this.handleWindowRestore(windowId).catch((error) => {
        console.error(
          `Error handling restore logic after maximizing/unmaximizing window ${windowId}:`,
          error
        )
      })
    } else {
      console.warn(
        `Failed to maximize/unmaximize window ${windowId}, window does not exist or is destroyed.`
      )
    }
  }

  close(windowId: number): void {
    const window = this.windows.get(windowId)
    if (window && !window.isDestroyed()) {
      logger.info(`Requesting to close window ${windowId}, calling window.close().`)
      window.close()
    } else {
      console.warn(
        `Failed to request close for window ${windowId}, window does not exist or is destroyed.`
      )
    }
  }

  async closeWindow(windowId: number, forceClose: boolean = false): Promise<void> {
    logger.info(`closeWindow(${windowId}, ${forceClose}) called.`)
    const window = this.windows.get(windowId)
    if (window && !window.isDestroyed()) {
      window.close()
    } else {
      console.warn(
        `Failed to close window ${windowId} in closeWindow, window does not exist or is destroyed.`
      )
    }
    return Promise.resolve()
  }

  hide(windowId: number): void {
    const window = this.windows.get(windowId)
    if (window && !window.isDestroyed()) {
      logger.info(`Hiding window ${windowId}.`)
      if (window.isFullScreen()) {
        logger.info(`Window ${windowId} is fullscreen, exiting fullscreen before hiding.`)
        window.once('leave-full-screen', () => {
          logger.info(`Window ${windowId} left fullscreen, proceeding with hide.`)
          if (!window.isDestroyed()) {
            window.hide()
          } else {
            console.warn(`Window ${windowId} was destroyed after leaving fullscreen, cannot hide.`)
          }
        })
        window.setFullScreen(false)
      } else {
        logger.info(`Window ${windowId} is not fullscreen, hiding directly.`)
        window.hide()
      }
    } else {
      console.warn(`Failed to hide window ${windowId}, window does not exist or is destroyed.`)
    }
  }

  show(windowId?: number, shouldFocus: boolean = true): void {
    let targetWindow: BrowserWindow | undefined
    if (windowId === undefined) {
      targetWindow = this.getFocusedWindow() || this.getAllWindows()[0]
      if (targetWindow && !targetWindow.isDestroyed()) {
        logger.info(`Showing default window ${targetWindow.id}.`)
      } else {
        console.warn('No window found to show.')
        return
      }
    } else {
      targetWindow = this.windows.get(windowId)
      if (targetWindow && !targetWindow.isDestroyed()) {
        logger.info(`Showing window ${windowId}.`)
      } else {
        console.warn(`Failed to show window ${windowId}, window does not exist or is destroyed.`)
        return
      }
    }

    targetWindow.show()
    if (targetWindow.id === this.mainWindowId) {
      this.mainWindowHiddenByClose = false
    }
    if (shouldFocus) {
      targetWindow.focus()
      activateAppOnMac()
    }
    this.handleWindowRestore(targetWindow.id).catch((error) => {
      console.error(`Error handling restore logic after showing window ${targetWindow!.id}:`, error)
    })
  }

  private async handleWindowRestore(windowId: number): Promise<void> {
    logger.info(`Handling restore/show logic for window ${windowId}.`)
    const window = this.windows.get(windowId)
    if (!window || window.isDestroyed()) {
      console.warn(
        `Cannot handle restore/show logic for window ${windowId}, window does not exist or is destroyed.`
      )
      return
    }
  }

  isMaximized(windowId: number): boolean {
    const window = this.windows.get(windowId)
    return window && !window.isDestroyed() ? window.isMaximized() : false
  }

  isMainWindowFocused(windowId: number): boolean {
    const focusedWindow = this.getFocusedWindow()
    return focusedWindow ? focusedWindow.id === windowId : false
  }

  private queueWindowTabDelivery(
    windowId: number,
    channel: string,
    args: unknown[]
  ): Promise<void> {
    const previous = this.windowTabDeliveryQueues.get(windowId) ?? Promise.resolve()
    const delivery = previous
      .then(async () => {
        const tabPresenterInstance = this.tabPresenter
        const tabsData = await tabPresenterInstance.getWindowTabsData(windowId)
        if (tabsData && tabsData.length > 0) {
          await Promise.all(
            tabsData.map(async (tabData) => {
              const tab = await tabPresenterInstance.getTab(tabData.id)
              if (tab && !tab.webContents.isDestroyed()) {
                this.sendToWebContentsTarget(tab.webContents, channel, args)
              }
            })
          )
        }
      })
      .catch((error) => {
        console.error(`Error sending message "${channel}" to tabs of window ${windowId}:`, error)
      })
    this.windowTabDeliveryQueues.set(windowId, delivery)
    void delivery.then(() => {
      if (this.windowTabDeliveryQueues.get(windowId) === delivery) {
        this.windowTabDeliveryQueues.delete(windowId)
      }
    })
    return delivery
  }

  async sendToAllWindows(channel: string, ...args: unknown[]): Promise<void> {
    const tabDeliveries: Promise<void>[] = []
    for (const window of Array.from(this.windows.values())) {
      if (!window.isDestroyed()) {
        this.sendToWebContentsTarget(window.webContents, channel, args)

        tabDeliveries.push(this.queueWindowTabDelivery(window.id, channel, args))
      } else {
        console.warn(`Skipping sending message "${channel}" to destroyed window ${window.id}.`)
      }
    }

    await Promise.all(tabDeliveries)

    if (this.settingsWindow && !this.settingsWindow.isDestroyed()) {
      try {
        this.sendToWebContentsTarget(this.settingsWindow.webContents, channel, args)
      } catch (error) {
        console.error(`Error sending message "${channel}" to settings window:`, error)
      }
    }

    if (this.floatingChatWindow && this.floatingChatWindow.isShowing()) {
      const floatingWindow = this.floatingChatWindow.getWindow()
      if (floatingWindow && !floatingWindow.isDestroyed()) {
        try {
          this.sendToWebContentsTarget(floatingWindow.webContents, channel, args)
        } catch (error) {
          console.error(`Error sending message "${channel}" to floating chat window:`, error)
        }
      }
    }
  }

  sendSettingsNavigation(windowId: number, navigation: SettingsNavigationPayload): boolean {
    return this.sendToWindow(
      windowId,
      DEEPCHAT_EVENT_CHANNEL,
      createDeepchatEventEnvelope('settings.navigateRequested', navigation)
    )
  }

  sendSettingsCheckForUpdates(windowId: number): boolean {
    return this.sendToWindow(
      windowId,
      DEEPCHAT_EVENT_CHANNEL,
      createDeepchatEventEnvelope('settings.checkForUpdatesRequested', {})
    )
  }

  sendToWindow(windowId: number, channel: string, ...args: unknown[]): boolean {
    logger.info(`Sending message "${channel}" to window ${windowId}.`)

    if (
      this.settingsWindow &&
      !this.settingsWindow.isDestroyed() &&
      this.settingsWindow.id === windowId
    ) {
      if (this.tryNavigateSettingsWindowByUrl(channel, args)) {
        return true
      }

      if (this.shouldQueueSettingsMessage(channel)) {
        this.pendingSettingsMessages.push({ channel, args })
        return true
      }
      try {
        this.sendToWebContentsTarget(this.settingsWindow.webContents, channel, args)
        return true
      } catch (error) {
        console.error(`Error sending message "${channel}" to settings window ${windowId}:`, error)
        return false
      }
    }

    const window = this.windows.get(windowId)
    if (window && !window.isDestroyed()) {
      this.sendToWebContentsTarget(window.webContents, channel, args)

      void this.queueWindowTabDelivery(windowId, channel, args)
      return true
    } else {
      console.warn(
        `Failed to send message "${channel}" to window ${windowId}, window does not exist or is destroyed.`
      )
    }
    return false
  }

  async sendToDefaultWindow(
    channel: string,
    switchToTarget: boolean = false,
    ...args: unknown[]
  ): Promise<boolean> {
    const targetWindow = this.getFocusedWindow() || this.getAllWindows()[0]
    if (!targetWindow || targetWindow.isDestroyed() || targetWindow.webContents.isDestroyed()) {
      return false
    }

    this.sendToWebContentsTarget(targetWindow.webContents, channel, args)

    if (switchToTarget) {
      targetWindow.show()
      targetWindow.focus()
      activateAppOnMac()
    }

    return true
  }

  async sendToWebContents(
    webContentsId: number,
    channel: string,
    ...args: unknown[]
  ): Promise<boolean> {
    const target = electronWebContents.fromId(webContentsId)
    if (!target || target.isDestroyed()) {
      return false
    }

    this.sendToWebContentsTarget(target, channel, args)
    return true
  }

  private sendToWebContentsTarget(target: WebContents, channel: string, args: unknown[]): void {
    const typedEnvelope = this.createTypedEnvelopeForLegacyRendererChannel(channel, args)
    if (typedEnvelope) {
      target.send(DEEPCHAT_EVENT_CHANNEL, typedEnvelope)
      return
    }

    target.send(channel, ...args)
  }

  private createTypedEnvelopeForLegacyRendererChannel(channel: string, args: unknown[]) {
    const firstArg = args[0]

    switch (channel) {
      case DEEPLINK_EVENTS.START: {
        const payload = firstArg && typeof firstArg === 'object' ? firstArg : {}
        return createDeepchatEventEnvelope('appRuntime.startDeeplinkRequested', payload)
      }
      case DEEPLINK_EVENTS.MCP_INSTALL: {
        const payload = firstArg && typeof firstArg === 'object' ? firstArg : {}
        return createDeepchatEventEnvelope('appRuntime.mcpInstallRequested', payload)
      }
      case DEV_EVENTS.START_GUIDED_ONBOARDING:
        return createDeepchatEventEnvelope('appRuntime.guidedOnboardingStartRequested', {})
      case SHORTCUT_EVENTS.CREATE_NEW_CONVERSATION:
        return createDeepchatEventEnvelope('appRuntime.shortcutRequested', {
          action: 'createNewConversation'
        })
      case SHORTCUT_EVENTS.TOGGLE_SIDEBAR:
        return createDeepchatEventEnvelope('appRuntime.shortcutRequested', {
          action: 'toggleSidebar'
        })
      case SHORTCUT_EVENTS.TOGGLE_WORKSPACE:
        return createDeepchatEventEnvelope('appRuntime.shortcutRequested', {
          action: 'toggleWorkspace'
        })
      case SHORTCUT_EVENTS.TOGGLE_TERMINAL:
        return createDeepchatEventEnvelope('appRuntime.shortcutRequested', {
          action: 'toggleTerminal'
        })
      case SHORTCUT_EVENTS.TOGGLE_SPOTLIGHT:
        return createDeepchatEventEnvelope('appRuntime.shortcutRequested', {
          action: 'toggleSpotlight'
        })
      default:
        return null
    }
  }

  public async createAppWindow(options?: {
    initialRoute?: string
    x?: number
    y?: number
  }): Promise<number | null> {
    return await this.createManagedWindow({
      initialTab: {
        url:
          options?.initialRoute === 'chat' || !options?.initialRoute
            ? 'local://chat'
            : `local://${options.initialRoute}`
      },
      windowType: 'chat',
      x: options?.x,
      y: options?.y
    })
  }

  public async createBrowserWindow(options?: { x?: number; y?: number }): Promise<number | null> {
    return await this.createManagedWindow({
      windowType: 'chat',
      x: options?.x,
      y: options?.y
    })
  }

  async createShellWindow(options?: {
    activateTabId?: number
    initialTab?: {
      url: string
      icon?: string
    }
    windowType?: 'chat' | 'browser'
    forMovedTab?: boolean
    x?: number
    y?: number
  }): Promise<number | null> {
    logger.info('Creating window via deprecated createShellWindow wrapper.')
    return await this.createManagedWindow(options)
  }

  private async createManagedWindow(options?: {
    activateTabId?: number
    initialTab?: {
      url: string
      icon?: string
    }
    windowType?: 'chat' | 'browser'
    forMovedTab?: boolean
    x?: number
    y?: number
  }): Promise<number | null> {
    const iconFile = nativeImage.createFromPath(process.platform === 'win32' ? iconWin : icon)

    const defaultWidth = 800
    const defaultHeight = 620

    const managedWindowState = windowStateManager({
      defaultWidth,
      defaultHeight
    })

    const initialX =
      options?.x !== undefined
        ? options.x
        : this.validateWindowPosition(
            managedWindowState.x,
            managedWindowState.width,
            managedWindowState.y,
            managedWindowState.height
          ).x
    let initialY =
      options?.y !== undefined
        ? options?.y
        : this.validateWindowPosition(
            managedWindowState.x,
            managedWindowState.width,
            managedWindowState.y,
            managedWindowState.height
          ).y

    const appWindow = new BrowserWindow({
      width: managedWindowState.width,
      height: managedWindowState.height,
      minWidth: 900,
      minHeight: 640,
      x: initialX,
      y: initialY,
      show: false,
      autoHideMenuBar: true,
      icon: iconFile,
      titleBarStyle: process.platform === 'darwin' ? 'hiddenInset' : undefined,
      transparent: process.platform === 'darwin',
      vibrancy: process.platform === 'darwin' ? 'under-window' : undefined,
      visualEffectState: process.platform === 'darwin' ? 'followWindow' : undefined,
      backgroundMaterial: process.platform === 'win32' ? 'mica' : undefined,
      backgroundColor: '#00ffffff',
      maximizable: true,
      frame: process.platform === 'darwin',
      hasShadow: true,
      trafficLightPosition: process.platform === 'darwin' ? { x: 12, y: 10 } : undefined,
      webPreferences: {
        nodeIntegration: false,
        contextIsolation: true,
        preload: join(__dirname, '../preload/index.mjs'),
        sandbox: false,
        devTools: is.dev
      },
      roundedCorners: true
    })

    if (!appWindow) {
      console.error('Failed to create application window.')
      return null
    }

    const windowId = appWindow.id
    this.windows.set(windowId, appWindow)

    managedWindowState.manage(appWindow)
    this.setupManagedWindowOpenHandler(appWindow)
    const contentProtectionEnabled = this.settings.getContentProtectionEnabled()
    this.updateContentProtection(appWindow, contentProtectionEnabled)

    if (is.dev) {
      appWindow.webContents.openDevTools()
    }

    appWindow.on('ready-to-show', () => {
      logger.info(`Window ${windowId} is ready to show.`)
      if (!appWindow.isDestroyed()) {
        appWindow.show()
        appWindow.focus()
        activateAppOnMac()
        this.onWindowCreated(windowId === this.mainWindowId)
        this.publishWindowStateChanged(windowId)
      } else {
        console.warn(`Window ${windowId} was destroyed before ready-to-show.`)
      }
    })

    appWindow.on('show', () => {
      if (windowId === this.mainWindowId) {
        this.mainWindowHiddenByClose = false
      }
    })

    appWindow.on('focus', () => {
      logger.info(`Window ${windowId} gained focus.`)
      this.focusedWindowId = windowId
      this.publishWindowStateChanged(windowId)
      if (!appWindow.isDestroyed()) {
        appWindow.webContents.send(
          DEEPCHAT_EVENT_CHANNEL,
          createDeepchatEventEnvelope('appRuntime.windowFocused', { windowId })
        )
      }
    })

    appWindow.on('blur', () => {
      logger.info(`Window ${windowId} lost focus.`)
      if (this.focusedWindowId === windowId) {
        this.focusedWindowId = null
      }
      this.publishWindowStateChanged(windowId)
      if (!appWindow.isDestroyed()) {
        appWindow.webContents.send(
          DEEPCHAT_EVENT_CHANNEL,
          createDeepchatEventEnvelope('appRuntime.windowBlurred', { windowId })
        )
      }
    })

    appWindow.on('maximize', () => {
      logger.info(`Window ${windowId} maximized.`)
      if (!appWindow.isDestroyed()) {
        setTimeout(() => this.tabPresenter.handleWindowSizeChanged(windowId), 100)
        this.publishWindowStateChanged(windowId)
        this.handleWindowRestore(windowId).catch((error) => {
          console.error(`Error handling restore logic after maximizing window ${windowId}:`, error)
        })
      }
    })

    appWindow.on('unmaximize', () => {
      logger.info(`Window ${windowId} unmaximized.`)
      if (!appWindow.isDestroyed()) {
        setTimeout(() => this.tabPresenter.handleWindowSizeChanged(windowId), 100)
        this.publishWindowStateChanged(windowId)
        this.handleWindowRestore(windowId).catch((error) => {
          console.error(
            `Error handling restore logic after unmaximizing window ${windowId}:`,
            error
          )
        })
      }
    })

    const handleRestore = async () => {
      logger.info(`Window ${windowId} restored.`)
      this.handleWindowRestore(windowId).catch((error) => {
        console.error(`Error handling restore logic for window ${windowId}:`, error)
      })
    }
    appWindow.on('restore', handleRestore)

    appWindow.on('enter-full-screen', () => {
      logger.info(`Window ${windowId} entered fullscreen.`)
      if (!appWindow.isDestroyed()) {
        this.publishWindowStateChanged(windowId)
        this.handleWindowRestore(windowId).catch((error) => {
          console.error(
            `Error handling restore logic after entering fullscreen for window ${windowId}:`,
            error
          )
        })
      }
    })

    appWindow.on('leave-full-screen', () => {
      logger.info(`Window ${windowId} left fullscreen.`)
      if (!appWindow.isDestroyed()) {
        this.publishWindowStateChanged(windowId)
        this.handleWindowRestore(windowId).catch((error) => {
          console.error(
            `Error handling restore logic after leaving fullscreen for window ${windowId}:`,
            error
          )
        })
      }
    })

    appWindow.on('resize', () => {
      this.tabPresenter.handleWindowSizeChanged(windowId)
    })

    appWindow.on('close', (event) => {
      logger.info(
        `Window ${windowId} close event. isQuitting: ${this.isQuitting}, Platform: ${process.platform}.`
      )

      if (!this.isQuitting) {
        const shouldQuitOnClose = this.settings.getCloseToQuit()
        const shouldPreventDefault = windowId === this.mainWindowId && !shouldQuitOnClose

        if (shouldPreventDefault) {
          logger.info(`Window ${windowId}: Preventing default close behavior, hiding instead.`)
          event.preventDefault()
          this.mainWindowHiddenByClose = true

          if (appWindow.isFullScreen()) {
            logger.info(
              `Window ${windowId} is fullscreen, exiting fullscreen before hiding (close event).`
            )
            appWindow.once('leave-full-screen', () => {
              logger.info(`Window ${windowId} left fullscreen, proceeding with hide (close event).`)
              if (!appWindow.isDestroyed()) {
                appWindow.hide()
              } else {
                console.warn(
                  `Window ${windowId} was destroyed after leaving fullscreen, cannot hide (close event).`
                )
              }
            })
            appWindow.setFullScreen(false)
          } else {
            logger.info(`Window ${windowId} is not fullscreen, hiding directly (close event).`)
            appWindow.hide()
          }
        } else {
          logger.info(
            `Window ${windowId}: Allowing default close behavior (app is quitting or macOS last window configured to quit).`
          )
        }
      } else {
        logger.info(`Window ${windowId}: isQuitting is true, allowing default close behavior.`)
      }
    })

    appWindow.on('closed', () => {
      logger.info(
        `Window ${windowId} closed event triggered. isQuitting: ${this.isQuitting}, Map size BEFORE delete: ${this.windows.size}`
      )
      const windowIdBeingClosed = windowId

      appWindow.removeListener('restore', handleRestore)

      this.windows.delete(windowIdBeingClosed)
      if (windowIdBeingClosed === this.mainWindowId) {
        this.mainWindowId = null
        this.mainWindowHiddenByClose = false
      }
      managedWindowState.unmanage()
      this.tabPresenter.handleWindowClosed(windowIdBeingClosed)
      this.publishWindowStateChanged(windowIdBeingClosed, false)
      logger.info(
        `Window ${windowIdBeingClosed} closed event handled. Map size AFTER delete: ${this.windows.size}`
      )

      if (this.windows.size === 0 && process.platform !== 'darwin') {
        logger.info(`Last window closed on non-macOS platform.`)
        if (!this.isQuitting) {
          console.warn(
            `Warning: Last window on non-macOS platform triggered closed event, but app is not marked as quitting. This might indicate window destruction instead of hiding.`
          )
        }
      }
    })

    if (is.dev && process.env['ELECTRON_RENDERER_URL']) {
      logger.info(
        `Loading main renderer URL in dev mode: ${process.env['ELECTRON_RENDERER_URL']}#/chat`
      )
      appWindow.loadURL(process.env['ELECTRON_RENDERER_URL'] + '#/chat')
    } else {
      logger.info(
        `Loading packaged main renderer file: ${join(__dirname, '../renderer/index.html')}`
      )
      appWindow.loadFile(join(__dirname, '../renderer/index.html'), {
        hash: '/chat'
      })
    }

    if (is.dev) {
      appWindow.webContents.openDevTools({ mode: 'detach' })
    }

    logger.info(`Window ${windowId} created successfully.`)

    if (this.mainWindowId == null) {
      this.mainWindowId = windowId
    }
    return windowId
  }

  private updateContentProtection(window: BrowserWindow, enabled: boolean): void {
    if (window.isDestroyed()) {
      console.warn(`Attempted to update content protection settings on a destroyed window.`)
      return
    }
    logger.info(`Updating content protection for window ${window.id}: ${enabled}`)

    window.setContentProtection(enabled)

    window.webContents.setBackgroundThrottling(!enabled)
    window.webContents.setFrameRate(60)
    window.setBackgroundColor('#00000000')

    if (process.platform === 'darwin') {
      window.setHiddenInMissionControl(enabled)
      window.setSkipTaskbar(enabled)
    }
  }

  getFocusedWindow(): BrowserWindow | undefined {
    const electronFocusedWindow = BrowserWindow.getFocusedWindow()

    if (electronFocusedWindow) {
      const windowId = electronFocusedWindow.id
      const ourWindow = this.windows.get(windowId)

      if (ourWindow && !ourWindow.isDestroyed()) {
        this.focusedWindowId = windowId
        return ourWindow
      } else if (this.settingsWindow) {
        if (windowId === this.settingsWindow.id) {
          return this.settingsWindow
        } else {
          return
        }
      } else {
        console.warn(
          `Electron reported window ${windowId} focused, but it is not managed or is destroyed.`
        )
        this.focusedWindowId = null
        return undefined
      }
    } else {
      this.focusedWindowId = null
      return undefined
    }
  }

  toggleMainWindowVisibility(mustShow = false): void {
    const allWindows = this.getAllWindows()
    if (allWindows.length === 0) {
      void this.createAppWindow({ initialRoute: 'chat' })
      return
    }

    const targetWindow = this.getFocusedWindow() || allWindows[0]
    if (targetWindow.isDestroyed()) {
      void this.createAppWindow({ initialRoute: 'chat' })
      return
    }

    if (targetWindow.isVisible() && !mustShow) {
      this.hide(targetWindow.id)
      return
    }

    this.show(targetWindow.id)
    targetWindow.focus()
  }

  getAllWindows(): BrowserWindow[] {
    return Array.from(this.windows.values()).filter((window) => !window.isDestroyed())
  }

  async getActiveTabId(windowId: number): Promise<number | undefined> {
    const window = this.windows.get(windowId)
    if (!window || window.isDestroyed()) {
      console.warn(
        `Cannot get active tab ID for window ${windowId}, window does not exist or is destroyed.`
      )
      return undefined
    }
    const tabPresenterInstance = this.tabPresenter
    const tabsData = await tabPresenterInstance.getWindowTabsData(windowId)
    const activeTab = tabsData.find((tab) => tab.isActive)
    return activeTab?.id
  }

  async sendToActiveTab(windowId: number, channel: string, ...args: unknown[]): Promise<boolean> {
    logger.info(`Sending event "${channel}" to active tab of window ${windowId}.`)
    const tabPresenterInstance = this.tabPresenter
    const activeTabId = await tabPresenterInstance.getActiveTabId(windowId)
    if (activeTabId) {
      const tab = await tabPresenterInstance.getTab(activeTabId)
      if (tab && !tab.webContents.isDestroyed()) {
        this.sendToWebContentsTarget(tab.webContents, channel, args)
        logger.info(`  - Event sent to tab ${activeTabId}.`)
        return true
      } else {
        console.warn(
          `  - Active tab ${activeTabId} does not exist or is destroyed, cannot send event.`
        )
      }
    } else {
      const targetWindow = BrowserWindow.fromId(windowId)
      if (targetWindow && !targetWindow.isDestroyed() && !targetWindow.webContents.isDestroyed()) {
        this.sendToWebContentsTarget(targetWindow.webContents, channel, args)
        logger.info(`  - No active tab, sent event directly to window ${windowId} webContents.`)
        return true
      }
      console.warn(`No active tab found in window ${windowId}, cannot send event "${channel}".`)
    }
    return false
  }

  async sendToMainWindow(channel: string, ...args: unknown[]): Promise<boolean> {
    if (this.mainWindowId == null) {
      return false
    }

    return await this.sendToActiveTab(this.mainWindowId, channel, ...args)
  }

  async sendToDefaultTab(
    channel: string,
    switchToTarget: boolean = false,
    ...args: unknown[]
  ): Promise<boolean> {
    logger.info(`Sending message "${channel}" to default tab. Switch to target: ${switchToTarget}.`)
    try {
      let targetWindow = this.getFocusedWindow()
      let windowId: number | undefined

      if (targetWindow) {
        windowId = targetWindow.id
        logger.info(`  - Using focused window ${windowId}`)
      } else {
        const windows = this.getAllWindows()
        if (windows.length === 0) {
          console.warn('No window found to send message to.')
          return false
        }
        targetWindow = windows[0]
        windowId = targetWindow.id
        logger.info(`  - No focused window, using first window ${windowId}`)
      }

      const tabPresenterInstance = this.tabPresenter
      const tabsData = await tabPresenterInstance.getWindowTabsData(windowId)
      if (tabsData.length === 0) {
        if (
          targetWindow &&
          !targetWindow.isDestroyed() &&
          !targetWindow.webContents.isDestroyed()
        ) {
          this.sendToWebContentsTarget(targetWindow.webContents, channel, args)
          logger.info(
            `  - Window ${windowId} has no tabs, sent message directly to window webContents.`
          )
          if (switchToTarget) {
            targetWindow.show()
            targetWindow.focus()
          }
          return true
        }
        console.warn(`Window ${windowId} has no tabs and window is unavailable.`)
        return false
      }

      const targetTabData = tabsData.find((tab) => tab.isActive) || tabsData[0]
      const targetTab = await tabPresenterInstance.getTab(targetTabData.id)

      if (targetTab && !targetTab.webContents.isDestroyed()) {
        this.sendToWebContentsTarget(targetTab.webContents, channel, args)
        logger.info(`  - Message sent to tab ${targetTabData.id} in window ${windowId}.`)

        if (switchToTarget) {
          try {
            if (targetWindow && !targetWindow.isDestroyed()) {
              logger.info(`  - Switching to window ${windowId}`)
              targetWindow.show()
              targetWindow.focus()
            }

            if (!targetTabData.isActive) {
              logger.info(`  - Switching to tab ${targetTabData.id}`)
              await tabPresenterInstance.switchTab(targetTabData.id)
            }
          } catch (error) {
            console.error('Error switching to target window/tab:', error)
          }
        }

        return true
      } else {
        console.warn(
          `Target tab ${targetTabData.id} in window ${windowId} is unavailable or destroyed.`
        )
        return false
      }
    } catch (error) {
      console.error('Error sending message to default tab:', error)
      return false
    }
  }

  public async createFloatingChatWindow(): Promise<void> {
    if (this.floatingChatWindow) {
      logger.info('FloatingChatWindow already exists')
      return
    }

    try {
      this.floatingChatWindow = new FloatingChatWindow(this.tabPresenter, () =>
        this.isApplicationQuitting()
      )
      await this.floatingChatWindow.create()
      logger.info('FloatingChatWindow created successfully')
    } catch (error) {
      console.error('Failed to create FloatingChatWindow:', error)
      this.floatingChatWindow = null
      throw error
    }
  }

  public async showFloatingChatWindow(floatingButtonPosition?: {
    x: number
    y: number
    width: number
    height: number
  }): Promise<void> {
    if (!this.floatingChatWindow) {
      await this.createFloatingChatWindow()
    }

    if (this.floatingChatWindow) {
      this.floatingChatWindow.show(floatingButtonPosition)
      logger.info('FloatingChatWindow shown')
    }
  }

  public hideFloatingChatWindow(): void {
    if (this.floatingChatWindow) {
      this.floatingChatWindow.hide()
      logger.info('FloatingChatWindow hidden')
    }
  }

  public async toggleFloatingChatWindow(floatingButtonPosition?: {
    x: number
    y: number
    width: number
    height: number
  }): Promise<void> {
    if (!this.floatingChatWindow) {
      await this.createFloatingChatWindow()
    }

    if (this.floatingChatWindow) {
      this.floatingChatWindow.toggle(floatingButtonPosition)
      logger.info('FloatingChatWindow toggled')
    }
  }

  public destroyFloatingChatWindow(): void {
    if (this.floatingChatWindow) {
      this.floatingChatWindow.destroy()
      this.floatingChatWindow = null
      logger.info('FloatingChatWindow destroyed')
    }
  }

  public isFloatingChatWindowVisible(): boolean {
    return this.floatingChatWindow?.isShowing() || false
  }

  public getFloatingChatWindow(): FloatingChatWindow | null {
    return this.floatingChatWindow
  }

  public async createSettingsWindow(
    navigation?: SettingsNavigationPayload
  ): Promise<number | null> {
    const settingsStartupStart = Date.now()
    console.info('[Startup][Settings][Main] createSettingsWindow start')
    if (this.settingsWindow && !this.settingsWindow.isDestroyed()) {
      logger.info('Settings window already exists, showing and focusing.')
      this.settingsWindow.show()
      this.settingsWindow.focus()
      activateAppOnMac()
      if (navigation) {
        if (this.settingsWindowReady) {
          this.sendSettingsNavigation(this.settingsWindow.id, navigation)
        } else {
          this.pendingSettingsMessages.push({
            channel: DEEPCHAT_EVENT_CHANNEL,
            args: [createDeepchatEventEnvelope('settings.navigateRequested', navigation)]
          })

          const targetUrl = this.getSettingsWindowTargetUrl(navigation)
          logger.info(`Settings window is not ready, reloading to target URL: ${targetUrl}`)
          console.info('[Startup][Settings][Main] loadURL start', targetUrl)
          await this.settingsWindow.loadURL(targetUrl)
          console.info(
            `[Startup][Settings][Main] loadURL end windowId=${this.settingsWindow.id} elapsed=${Date.now() - settingsStartupStart}ms`
          )
        }
      }
      return this.settingsWindow.id
    }

    logger.info('Creating new settings window.')

    const iconFile = nativeImage.createFromPath(process.platform === 'win32' ? iconWin : icon)

    const settingsWindowState = windowStateManager({
      file: 'settings-window-state.json',
      defaultWidth: 1300,
      defaultHeight: 800
    })

    const settingsWindow = new BrowserWindow({
      x: settingsWindowState.x,
      y: settingsWindowState.y,
      width: settingsWindowState.width,
      height: settingsWindowState.height,
      minWidth: 900,
      minHeight: 640,
      show: false,
      autoHideMenuBar: true,
      fullscreenable: false,

      icon: iconFile,
      title: 'DeepChat - Settings',
      titleBarStyle: process.platform === 'darwin' ? 'hiddenInset' : undefined,
      transparent: process.platform === 'darwin',
      vibrancy: process.platform === 'darwin' ? 'under-window' : undefined,
      visualEffectState: process.platform === 'darwin' ? 'followWindow' : undefined,
      backgroundMaterial: process.platform === 'win32' ? 'mica' : undefined,
      backgroundColor: '#00ffffff',
      maximizable: true,
      minimizable: true,
      frame: process.platform === 'darwin',
      hasShadow: true,
      trafficLightPosition: process.platform === 'darwin' ? { x: 12, y: 10 } : undefined,
      webPreferences: {
        nodeIntegration: false,
        contextIsolation: true,
        preload: join(__dirname, '../preload/index.mjs'),
        sandbox: false,
        devTools: is.dev
      },
      roundedCorners: true
    })

    if (!settingsWindow) {
      console.error('Failed to create settings window.')
      return null
    }

    this.settingsWindow = settingsWindow
    this.resetSettingsWindowState()
    this.startupWorkloadCoordinator?.createRun('settings')
    const windowId = settingsWindow.id

    if (navigation) {
      this.pendingSettingsMessages.push({
        channel: DEEPCHAT_EVENT_CHANNEL,
        args: [createDeepchatEventEnvelope('settings.navigateRequested', navigation)]
      })
    }

    settingsWindowState.manage(settingsWindow)
    settingsWindow.webContents.setWindowOpenHandler(({ url }) => {
      openExternalUrl(url, 'settings window')
      return { action: 'deny' }
    })

    const contentProtectionEnabled = this.settings.getContentProtectionEnabled()
    this.updateContentProtection(settingsWindow, contentProtectionEnabled)

    settingsWindow.on('ready-to-show', () => {
      console.info(
        `[Startup][Settings][Main] ready-to-show windowId=${windowId} elapsed=${Date.now() - settingsStartupStart}ms`
      )
      if (!settingsWindow.isDestroyed()) {
        settingsWindow.show()
      }
    })

    settingsWindow.webContents.on('did-start-navigation', (details) => {
      this.handleSettingsWindowNavigationStart(
        windowId,
        details.isMainFrame,
        details.isSameDocument
      )
    })

    settingsWindow.on('closed', () => {
      logger.info(`Settings window ${windowId} closed.`)
      settingsWindowState.unmanage()
      this.startupWorkloadCoordinator?.cancelTarget('settings')
      this.settingsWindow = null
      this.resetSettingsWindowState(true)
    })

    const targetUrl = this.getSettingsWindowTargetUrl(navigation)
    logger.info(`Loading settings renderer URL: ${targetUrl}`)
    console.info('[Startup][Settings][Main] loadURL start', targetUrl)
    await settingsWindow.loadURL(targetUrl)

    console.info(
      `[Startup][Settings][Main] loadURL end windowId=${windowId} elapsed=${Date.now() - settingsStartupStart}ms`
    )

    if (is.dev) {
      settingsWindow.webContents.openDevTools({ mode: 'detach' })
    }

    logger.info(`Settings window ${windowId} created successfully.`)
    return windowId
  }

  public async openOrFocusSettingsWindow(): Promise<void> {
    await this.createSettingsWindow()
  }

  public getSettingsWindowId(): number | null {
    if (this.settingsWindow && !this.settingsWindow.isDestroyed()) {
      return this.settingsWindow.id
    }
    return null
  }

  public focusMainWindow(): boolean {
    if (this.mainWindowId == null) {
      return false
    }

    const mainWindow = BrowserWindow.fromId(this.mainWindowId)
    if (!mainWindow || mainWindow.isDestroyed() || mainWindow.webContents.isDestroyed()) {
      return false
    }

    if (mainWindow.isMinimized()) {
      mainWindow.restore()
    }

    mainWindow.show()
    mainWindow.focus()
    this.mainWindowHiddenByClose = false
    activateAppOnMac()
    return true
  }

  public restoreMainWindowHiddenByClose(): boolean {
    if (!this.mainWindowHiddenByClose) {
      return false
    }

    return this.focusMainWindow()
  }

  public clearMainWindowHiddenByClose(): void {
    this.mainWindowHiddenByClose = false
  }

  public setPendingSettingsProviderInstall(preview: ProviderInstallPreview): void {
    this.pendingSettingsProviderInstalls.push(this.clonePendingSettingsProviderInstall(preview))
  }

  public consumePendingSettingsProviderInstall(): ProviderInstallPreview | null {
    const preview = this.pendingSettingsProviderInstalls.shift()
    if (!preview) {
      return null
    }

    return this.clonePendingSettingsProviderInstall(preview)
  }

  public closeSettingsWindow(): void {
    if (this.settingsWindow && !this.settingsWindow.isDestroyed()) {
      logger.info('Closing settings window.')
      const windowId = this.settingsWindow.id
      this.windows.delete(windowId)
      this.settingsWindow.close()
    }
  }

  public isSettingsWindowOpen(): boolean {
    return this.settingsWindow !== null && !this.settingsWindow.isDestroyed()
  }

  private shouldQueueSettingsMessage(channel: string): boolean {
    return (
      !this.settingsWindowReady &&
      (channel.startsWith('settings:') ||
        channel === DEEPCHAT_EVENT_CHANNEL ||
        channel === DEEPLINK_EVENTS.MCP_INSTALL)
    )
  }

  public notifySettingsReady(senderWebContentsId: number): void {
    if (
      !this.settingsWindow ||
      this.settingsWindow.isDestroyed() ||
      this.settingsWindow.webContents.isDestroyed() ||
      this.settingsWindow.webContents.id !== senderWebContentsId
    ) {
      return
    }

    this.settingsWindowReady = true
    console.info(
      `[Startup][Settings][Main] window.notifySettingsReady windowId=${this.settingsWindow.id}`
    )
    this.startupWorkloadCoordinator?.replayTarget('settings')
    this.flushPendingSettingsMessages()
  }

  private handleSettingsWindowNavigationStart(
    windowId: number,
    isMainFrame: boolean,
    isSameDocument: boolean
  ): void {
    if (!isMainFrame || isSameDocument || this.settingsWindow?.id !== windowId) {
      return
    }

    this.settingsWindowReady = false
  }

  private tryNavigateSettingsWindowByUrl(channel: string, args: unknown[]): boolean {
    if (
      (channel !== SETTINGS_EVENTS.NAVIGATE && channel !== DEEPCHAT_EVENT_CHANNEL) ||
      !this.settingsWindow ||
      this.settingsWindow.isDestroyed() ||
      this.settingsWindow.webContents.isDestroyed()
    ) {
      return false
    }

    const navigation =
      channel === DEEPCHAT_EVENT_CHANNEL
        ? this.toSettingsNavigationPayloadFromDeepchatEnvelope(args[0])
        : this.toSettingsNavigationPayload(args[0])
    if (!navigation || navigation.routeName !== 'settings-provider') {
      return false
    }

    const targetUrl = this.getSettingsWindowTargetUrl(navigation)
    const currentUrl = this.settingsWindow.webContents.getURL()

    if (currentUrl === targetUrl && this.settingsWindowReady) {
      return false
    }

    this.pendingSettingsMessages.push({
      channel,
      args:
        channel === DEEPCHAT_EVENT_CHANNEL
          ? [createDeepchatEventEnvelope('settings.navigateRequested', navigation)]
          : [navigation]
    })
    logger.info(`Reloading settings window to target URL: ${targetUrl}`)
    console.info('[Startup][Settings][Main] loadURL start', targetUrl)
    void this.settingsWindow.webContents
      .loadURL(targetUrl)
      .then(() => {
        if (!this.settingsWindow || this.settingsWindow.isDestroyed()) {
          return
        }

        console.info(
          `[Startup][Settings][Main] loadURL end windowId=${this.settingsWindow.id} target=${targetUrl}`
        )
      })
      .catch((error) => {
        console.error(`Failed to reload settings window for navigation: ${targetUrl}`, error)
      })
    return true
  }

  private toSettingsNavigationPayloadFromDeepchatEnvelope(
    raw: unknown
  ): SettingsNavigationPayload | null {
    if (!raw || typeof raw !== 'object') {
      return null
    }

    const envelope = raw as { name?: unknown; payload?: unknown }
    if (envelope.name !== 'settings.navigateRequested') {
      return null
    }

    return this.toSettingsNavigationPayload(envelope.payload)
  }

  private toSettingsNavigationPayload(raw: unknown): SettingsNavigationPayload | null {
    if (!raw || typeof raw !== 'object') {
      return null
    }

    const candidate = raw as {
      routeName?: unknown
      params?: unknown
      section?: unknown
    }

    if (typeof candidate.routeName !== 'string') {
      return null
    }

    const params =
      candidate.params && typeof candidate.params === 'object'
        ? Object.entries(candidate.params as Record<string, unknown>).reduce<
            Record<string, string>
          >((acc, [key, value]) => {
            if (typeof value === 'string' && value.trim().length > 0) {
              acc[key] = value
            }
            return acc
          }, {})
        : undefined

    return {
      routeName: candidate.routeName as SettingsNavigationPayload['routeName'],
      params: params && Object.keys(params).length > 0 ? params : undefined,
      section: typeof candidate.section === 'string' ? candidate.section : undefined
    }
  }

  private getSettingsWindowTargetUrl(navigation?: SettingsNavigationPayload): string {
    const initialNavigationPath = navigation
      ? resolveSettingsNavigationPath(
          navigation.routeName,
          navigation.params,
          process.platform,
          process.arch
        )
      : null

    if (is.dev && process.env['ELECTRON_RENDERER_URL']) {
      const settingsUrl = new URL('/settings/index.html', process.env['ELECTRON_RENDERER_URL'])
      if (initialNavigationPath) {
        settingsUrl.hash = initialNavigationPath
      }
      return settingsUrl.toString()
    }

    const packagedSettingsUrl = pathToFileURL(
      join(__dirname, '../renderer/settings/index.html')
    ).toString()
    return initialNavigationPath
      ? `${packagedSettingsUrl}#${initialNavigationPath}`
      : packagedSettingsUrl
  }

  private flushPendingSettingsMessages(): void {
    if (
      !this.settingsWindow ||
      this.settingsWindow.isDestroyed() ||
      this.settingsWindow.webContents.isDestroyed() ||
      !this.settingsWindowReady ||
      this.pendingSettingsMessages.length === 0
    ) {
      return
    }

    const pending = [...this.pendingSettingsMessages]
    this.pendingSettingsMessages = []
    pending.forEach(({ channel, args }) => {
      try {
        if (this.settingsWindow?.webContents) {
          this.sendToWebContentsTarget(this.settingsWindow.webContents, channel, args)
        }
      } catch (error) {
        console.error(`Error flushing settings message "${channel}":`, error)
      }
    })
  }

  private resetSettingsWindowState(clearQueue = false): void {
    this.settingsWindowReady = false
    if (clearQueue) {
      this.pendingSettingsMessages = []
      this.clearPendingSettingsProviderInstalls()
    }
  }

  private clonePendingSettingsProviderInstall(
    preview: ProviderInstallPreview
  ): ProviderInstallPreview {
    return { ...preview }
  }

  private clearPendingSettingsProviderInstalls(): void {
    this.pendingSettingsProviderInstalls.forEach((preview) => {
      preview.apiKey = ''
    })
    this.pendingSettingsProviderInstalls = []
  }

  public isApplicationQuitting(): boolean {
    return this.isQuitting
  }

  public setApplicationQuitting(isQuitting: boolean): void {
    this.isQuitting = isQuitting
  }

  private validateWindowPosition(
    x: number,
    width: number,
    y: number,
    height: number
  ): { x: number; y: number } {
    const primaryDisplay = screen.getPrimaryDisplay()
    const { workArea } = primaryDisplay
    const isXValid = x >= workArea.x && x + width <= workArea.x + workArea.width
    const isYValid = y >= workArea.y && y + height <= workArea.y + workArea.height
    if (!isXValid || !isYValid) {
      logger.info(
        `Window position out of bounds (x: ${x}, y: ${y}, width: ${width}, height: ${height}), centering window`
      )
      return {
        x: workArea.x + Math.max(0, (workArea.width - width) / 2),
        y: workArea.y + Math.max(0, (workArea.height - height) / 2)
      }
    }
    return { x, y }
  }
}
