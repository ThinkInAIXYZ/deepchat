import logger from '@shared/logger'
import { is } from '@electron-toolkit/utils'
import type {
  ITabPresenter,
  IWindowPresenter,
  TabCreateOptions,
  TabData
} from '@shared/types/desktop'
import {
  BrowserWindow,
  WebContentsView,
  nativeImage,
  webContents as electronWebContents,
  type WebPreferences
} from 'electron'
import { join } from 'path'
import contextMenu from './contextMenu'
import { getContextMenuLabels } from '@shared/i18n'
import { app } from 'electron'
import { addWatermarkToImage } from '@/lib/watermark'
import { stitchImagesVertically } from '@/lib/scrollCapture'
import { openExternalUrl } from '@/lib/externalUrl'
import { getYoBrowserSession } from './browser/yoBrowserSession'
import { DEEPCHAT_EVENT_CHANNEL } from '@shared/contracts/channels'
import { createDeepchatEventEnvelope } from '@shared/contracts/events'

export interface TabDesktopSessionBindingPort {
  unbind(webContentsId: number): void
}

export class TabPresenter implements ITabPresenter {
  private tabs: Map<number, WebContentsView> = new Map()

  private tabState: Map<number, TabData> = new Map()

  private windowTabs: Map<number, number[]> = new Map()

  private tabWindowMap: Map<number, number> = new Map()

  private tabContextMenuDisposers: Map<number, () => void> = new Map()

  private webContentsToTabId: Map<number, number> = new Map()

  private windowTypes: Map<number, 'chat' | 'browser'> = new Map()
  private chromeHeights: Map<number, number> = new Map()
  private static readonly DEFAULT_CHROME_HEIGHT = 60
  private static readonly DEFAULT_WINDOW_TYPE: 'chat' | 'browser' = 'chat'

  private windowPresenter: IWindowPresenter

  constructor(
    windowPresenter: IWindowPresenter,
    private readonly desktopSessionBinding: TabDesktopSessionBindingPort,
    private readonly onFirstContentLoaded: () => void
  ) {
    this.windowPresenter = windowPresenter
  }

  setWindowType(windowId: number, type: 'chat' | 'browser'): void {
    this.windowTypes.set(windowId, type)
  }

  getWindowType(windowId: number): 'chat' | 'browser' {
    return this.windowTypes.get(windowId) ?? TabPresenter.DEFAULT_WINDOW_TYPE
  }

  handleWindowSizeChanged(windowId: number): void {
    const views = this.windowTabs.get(windowId)
    const window = BrowserWindow.fromId(windowId)
    if (!window || window.isDestroyed()) {
      return
    }

    views?.forEach((viewId) => {
      const view = this.tabs.get(viewId)
      if (view) {
        this.updateViewBounds(window, view)
      }
    })
  }

  handleWindowClosed(windowId: number): void {
    const views = this.windowTabs.get(windowId)
    const window = BrowserWindow.fromId(windowId)
    if (window) {
      views?.forEach((viewId) => {
        const view = this.tabs.get(viewId)
        if (view) {
          this.detachViewFromWindow(window, view)
        }
      })
    }
    views?.forEach((viewId) => this.desktopSessionBinding.unbind(viewId))
    this.windowTabs.delete(windowId)
    this.windowTypes.delete(windowId)
    this.chromeHeights.delete(windowId)
  }

  async refreshLanguage(): Promise<void> {
    for (const [tabId] of this.tabWindowMap.entries()) {
      await this.setupTabContextMenu(tabId)
    }
  }

  async createTab(
    windowId: number,
    url: string,
    options: TabCreateOptions = {}
  ): Promise<number | null> {
    logger.info('createTab', windowId, url, options)
    const window = BrowserWindow.fromId(windowId)
    if (!window) return null
    if (!this.windowTypes.has(windowId)) {
      this.windowTypes.set(windowId, TabPresenter.DEFAULT_WINDOW_TYPE)
    }
    const windowType = this.getWindowType(windowId)
    const isLocalUrl = url.startsWith('local://')

    if (windowType === 'browser' && isLocalUrl) {
      console.warn(`Browser window ${windowId} cannot open local tab: ${url}`)
      return null
    }

    if (windowType === 'chat' && !isLocalUrl && !options.allowNonLocal) {
      console.warn(
        `Chat window ${windowId} cannot open external tab without explicit opt-in: ${url}`
      )
      return null
    }

    if (!this.chromeHeights.has(windowId)) {
      this.chromeHeights.set(windowId, TabPresenter.DEFAULT_CHROME_HEIGHT)
    }

    const webPreferences: WebPreferences = {
      sandbox: false,
      devTools: is.dev
    }

    if (windowType !== 'browser') {
      webPreferences.preload = join(__dirname, '../preload/index.mjs')
    }

    if (windowType === 'browser') {
      webPreferences.session = getYoBrowserSession()
    }

    const view = new WebContentsView({
      webPreferences
    })

    view.setBorderRadius(0)
    view.setBackgroundColor('#00ffffff')

    if (url.startsWith('local://')) {
      const viewType = url.replace('local://', '')
      if (is.dev && process.env['ELECTRON_RENDERER_URL']) {
        view.webContents.loadURL(`${process.env['ELECTRON_RENDERER_URL']}#/${viewType}`)
      } else {
        view.webContents.loadFile(join(__dirname, '../renderer/index.html'), {
          hash: `/${viewType}`
        })
      }
    } else {
      view.webContents.loadURL(url)
    }

    if (is.dev) {
      view.webContents.openDevTools({ mode: 'detach' })
    }

    const tabId = view.webContents.id
    this.tabs.set(tabId, view)
    this.tabState.set(tabId, {
      id: tabId,
      title: url,
      isActive: options.active ?? true,
      url: url,
      closable: true,
      position: options?.position ?? 0
    })

    this.webContentsToTabId.set(view.webContents.id, tabId)

    if (!this.windowTabs.has(windowId)) {
      this.windowTabs.set(windowId, [])
    }

    const tabs = this.windowTabs.get(windowId)!
    const insertIndex = options.position !== undefined ? options.position : tabs.length
    tabs.splice(insertIndex, 0, tabId)

    this.tabWindowMap.set(tabId, windowId)

    this.attachViewToWindow(window, view)

    if (options.active ?? true) {
      await this.activateTab(tabId)
    }

    await this.setupTabContextMenu(tabId)

    this.setupWebContentsListeners(view.webContents, tabId, windowId)

    await this.notifyWindowTabsUpdate(windowId)

    return tabId
  }

  async closeTab(tabId: number): Promise<boolean> {
    return await this.destroyTab(tabId)
  }

  async closeTabs(windowId: number): Promise<void> {
    const tabs = [...(this.windowTabs.get(windowId) ?? [])]
    tabs.forEach((t) => this.closeTab(t))
  }

  async switchTab(tabId: number): Promise<boolean> {
    return await this.activateTab(tabId)
  }

  async getTab(tabId: number): Promise<WebContentsView | undefined> {
    return this.tabs.get(tabId)
  }

  private async destroyTab(tabId: number): Promise<boolean> {
    this.cleanupTabContextMenu(tabId)

    const view = this.tabs.get(tabId)
    if (!view) return false

    const windowId = this.tabWindowMap.get(tabId)
    if (!windowId) return false

    const window = BrowserWindow.fromId(windowId)
    if (window) {
      this.detachViewFromWindow(window, view)
    }

    this.desktopSessionBinding.unbind(view.webContents.id)

    this.removeWebContentsListeners(view.webContents)

    this.tabs.delete(tabId)
    this.tabState.delete(tabId)
    this.tabWindowMap.delete(tabId)

    if (view) {
      this.webContentsToTabId.delete(view.webContents.id)
    }

    if (this.windowTabs.has(windowId)) {
      const tabs = this.windowTabs.get(windowId)!
      const index = tabs.indexOf(tabId)
      if (index !== -1) {
        tabs.splice(index, 1)

        if (tabs.length > 0) {
          const newActiveIndex = Math.min(index, tabs.length - 1)
          await this.activateTab(tabs[newActiveIndex])
        }
      }

      await this.notifyWindowTabsUpdate(windowId)
    }

    view.webContents.close()
    return true
  }

  private async activateTab(tabId: number): Promise<boolean> {
    const view = this.tabs.get(tabId)
    if (!view) return false

    const windowId = this.tabWindowMap.get(tabId)
    if (!windowId) return false

    const window = BrowserWindow.fromId(windowId)
    if (!window) return false

    const tabs = this.windowTabs.get(windowId) || []

    for (const id of tabs) {
      const state = this.tabState.get(id)
      const tabView = this.tabs.get(id)
      if (state && tabView) {
        state.isActive = id === tabId
        tabView.setVisible(id === tabId)
      }
    }

    this.bringViewToFront(window, view)

    await this.notifyWindowTabsUpdate(windowId)

    return true
  }

  async detachTab(tabId: number): Promise<boolean> {
    const view = this.tabs.get(tabId)
    if (!view) return false

    const windowId = this.tabWindowMap.get(tabId)
    if (!windowId) return false

    const window = BrowserWindow.fromId(windowId)
    if (window) {
      this.detachViewFromWindow(window, view)
    }

    if (this.windowTabs.has(windowId)) {
      const tabs = this.windowTabs.get(windowId)!
      const index = tabs.indexOf(tabId)
      if (index !== -1) {
        tabs.splice(index, 1)
      }

      await this.notifyWindowTabsUpdate(windowId)

      if (tabs.length > 0) {
        await this.activateTab(tabs[Math.min(index, tabs.length - 1)])
      }
    }

    this.tabWindowMap.delete(tabId)

    return true
  }

  async attachTab(tabId: number, targetWindowId: number, index?: number): Promise<boolean> {
    const view = this.tabs.get(tabId)
    if (!view) return false

    const window = BrowserWindow.fromId(targetWindowId)
    if (!window || window.isDestroyed()) return false
    const state = this.tabState.get(tabId)
    if (!state) {
      console.warn(`attachTab: Tab ${tabId} state not found.`)
      return false
    }
    const targetWindowType = this.getWindowType(targetWindowId)
    const isLocal = state.url?.startsWith('local://')

    if (targetWindowType === 'browser' && isLocal) {
      console.warn(`Browser window ${targetWindowId} cannot attach local tab ${tabId}.`)
      return false
    }
    if (targetWindowType === 'chat' && !isLocal) {
      console.warn(`Chat window ${targetWindowId} cannot attach external tab ${tabId}.`)
      return false
    }
    if (!this.chromeHeights.has(targetWindowId)) {
      this.chromeHeights.set(targetWindowId, TabPresenter.DEFAULT_CHROME_HEIGHT)
    }

    if (!this.windowTabs.has(targetWindowId)) {
      this.windowTabs.set(targetWindowId, [])
    }

    const tabs = this.windowTabs.get(targetWindowId)!
    const insertIndex = index !== undefined ? index : tabs.length
    tabs.splice(insertIndex, 0, tabId)

    this.tabWindowMap.set(tabId, targetWindowId)

    this.attachViewToWindow(window, view)

    await this.activateTab(tabId)

    await this.notifyWindowTabsUpdate(targetWindowId)

    return true
  }

  async moveTab(tabId: number, targetWindowId: number, index?: number): Promise<boolean> {
    const windowId = this.tabWindowMap.get(tabId)
    const tabState = this.tabState.get(tabId)
    if (!tabState) {
      console.warn(`moveTab: Tab ${tabId} state not found.`)
      return false
    }
    const targetWindowType = this.getWindowType(targetWindowId)
    const isLocal = tabState.url?.startsWith('local://')

    if (targetWindowType === 'browser' && isLocal) {
      console.warn(`Browser window ${targetWindowId} cannot receive local tab ${tabId}.`)
      return false
    }
    if (targetWindowType === 'chat' && !isLocal) {
      console.warn(`Chat window ${targetWindowId} cannot receive external tab ${tabId}.`)
      return false
    }

    if (windowId === targetWindowId) {
      if (index !== undefined && this.windowTabs.has(windowId)) {
        const tabs = this.windowTabs.get(windowId)!
        const currentIndex = tabs.indexOf(tabId)
        if (currentIndex !== -1 && currentIndex !== index) {
          tabs.splice(currentIndex, 1)

          const newIndex = index > currentIndex ? index - 1 : index

          tabs.splice(newIndex, 0, tabId)
          await this.notifyWindowTabsUpdate(windowId)
          return true
        }
      }
      return false
    }

    const detached = await this.detachTab(tabId)
    if (!detached) return false

    return await this.attachTab(tabId, targetWindowId, index)
  }

  async getActiveTabId(windowId: number): Promise<number | undefined> {
    const tabsInWindow = this.windowTabs.get(windowId)
    if (!tabsInWindow) {
      console.warn(
        `TabPresenter: No tab list found for window ${windowId} when getting active tab ID.`
      )
      return undefined
    }

    for (const tabId of tabsInWindow) {
      const state = this.tabState.get(tabId)
      if (state?.isActive) {
        return tabId
      }
    }

    logger.info(`TabPresenter: No active tab found for window ${windowId}.`)
    return undefined
  }

  async getWindowTabsData(windowId: number): Promise<TabData[]> {
    const tabsInWindow = this.windowTabs.get(windowId) || []
    return tabsInWindow.map((tabId) => {
      const state = this.tabState.get(tabId) || ({} as TabData)
      return state
    })
  }

  getTabIdByWebContentsId(webContentsId: number): number | undefined {
    return this.webContentsToTabId.get(webContentsId)
  }

  getWindowIdByWebContentsId(webContentsId: number): number | undefined {
    const tabId = this.getTabIdByWebContentsId(webContentsId)
    return tabId ? this.tabWindowMap.get(tabId) : undefined
  }

  getTabWindowId(tabId: number): number | undefined {
    return this.tabWindowMap.get(tabId)
  }

  async notifyWindowTabsUpdate(_windowId: number): Promise<void> {}

  private setupWebContentsListeners(
    webContents: Electron.WebContents,
    tabId: number,
    windowId: number
  ): void {
    webContents.setWindowOpenHandler(({ url }) => {
      openExternalUrl(url, 'tab window')
      return { action: 'deny' }
    })

    webContents.on('page-title-updated', (_event, title) => {
      const state = this.tabState.get(tabId)
      if (state) {
        state.title = title || state.url || 'Untitled'
        this.notifyWindowTabsUpdate(windowId).catch(console.error)
      }
    })

    const isFirstTab = this.windowTabs.get(windowId)?.length === 1
    const windowType = this.getWindowType(windowId)

    if (isFirstTab) {
      webContents.once('did-finish-load', () => {
        this.onFirstContentLoaded()
        if (windowType !== 'browser') {
          setTimeout(() => {
            const windowPresenter = this.windowPresenter as any
            if (windowPresenter && typeof windowPresenter.focusActiveTab === 'function') {
              windowPresenter.focusActiveTab(windowId, 'initial')
            }
          }, 300)
        }
      })
    }

    webContents.on('page-favicon-updated', (_event, favicons) => {
      if (favicons.length > 0) {
        const state = this.tabState.get(tabId)
        if (state) {
          if (state.icon !== favicons[0]) {
            logger.info('page-favicon-updated', state.icon, favicons[0])
            state.icon = favicons[0]
            this.notifyWindowTabsUpdate(windowId).catch(console.error)
          }
        }
      }
    })

    webContents.on('did-navigate', (_event, url) => {
      const state = this.tabState.get(tabId)
      if (state) {
        const isLocalTab = state.url?.startsWith('local://')
        if (!isLocalTab) {
          state.url = url
          if (!state.title || state.title === 'Untitled') {
            state.title = url
          }
          this.notifyWindowTabsUpdate(windowId).catch(console.error)
        }
      }
    })
  }

  private removeWebContentsListeners(webContents: Electron.WebContents): void {
    webContents.removeAllListeners('page-title-updated')
    webContents.removeAllListeners('page-favicon-updated')
    webContents.removeAllListeners('did-navigate')
    webContents.removeAllListeners('did-finish-load')
    webContents.setWindowOpenHandler(() => ({ action: 'allow' }))
  }

  private attachViewToWindow(window: BrowserWindow, view: WebContentsView): void {
    window.contentView.addChildView(view)
    this.updateViewBounds(window, view)
  }

  private detachViewFromWindow(window: BrowserWindow, view: WebContentsView): void {
    window.contentView.removeChildView(view)
  }

  private bringViewToFront(window: BrowserWindow, view: WebContentsView): void {
    window.contentView.addChildView(view)
    this.updateViewBounds(window, view)
    const windowType = this.getWindowType(window.id)
    const isVisible = window.isVisible()
    const isFocused = window.isFocused()

    const shouldFocus = windowType === 'browser' ? isVisible && isFocused : isVisible

    if (shouldFocus && !view.webContents.isDestroyed()) {
      view.webContents.focus()
    }
  }

  private updateViewBounds(window: BrowserWindow, view: WebContentsView): void {
    if (window.isDestroyed()) return
    const { width, height } = window.getContentBounds()

    const windowType = this.getWindowType(window.id)
    const topOffset = windowType === 'browser' ? 84 : 36
    const viewHeight = Math.max(0, height - topOffset)

    view.setBounds({
      x: 0,
      y: topOffset,
      width: width,
      height: viewHeight
    })
  }

  private async setupTabContextMenu(tabId: number): Promise<void> {
    const view = this.tabs.get(tabId)
    if (!view || view.webContents.isDestroyed()) return

    if (this.tabContextMenuDisposers.has(tabId)) {
      this.tabContextMenuDisposers.get(tabId)?.()
      this.tabContextMenuDisposers.delete(tabId)
    }

    const lang = app.getLocale()
    const labels = await getContextMenuLabels(lang)

    const disposer = contextMenu({
      webContents: view.webContents,
      publishEvent: (name, payload) => {
        void this.windowPresenter
          .sendToWebContents(
            view.webContents.id,
            DEEPCHAT_EVENT_CHANNEL,
            createDeepchatEventEnvelope(name, payload)
          )
          .then((sent) => {
            if (!sent) {
              console.warn(
                `webContents ${view.webContents.id} not found or destroyed, cannot publish deepchat event ${name}`
              )
            }
          })
          .catch((error) => {
            console.error(
              `Error publishing deepchat event ${name} to webContents ${view.webContents.id}:`,
              error
            )
          })
      },
      labels,
      shouldShowMenu() {
        return true
      }
    })

    this.tabContextMenuDisposers.set(tabId, disposer)
  }

  private cleanupTabContextMenu(tabId: number): void {
    if (this.tabContextMenuDisposers.has(tabId)) {
      this.tabContextMenuDisposers.get(tabId)?.()
      this.tabContextMenuDisposers.delete(tabId)
    }
  }

  public async destroy(): Promise<void> {
    for (const [tabId] of this.tabContextMenuDisposers) {
      this.cleanupTabContextMenu(tabId)
    }
    this.tabContextMenuDisposers.clear()

    for (const [tabId] of this.tabWindowMap.entries()) {
      logger.info(`Destroying resources for tab: ${tabId}`)
      await this.closeTab(tabId)
    }

    this.tabWindowMap.clear()
    this.tabs.clear()
    this.tabState.clear()
    this.windowTabs.clear()
    this.webContentsToTabId.clear()
    this.windowTypes.clear()
    this.chromeHeights.clear()
  }

  async reorderTabs(windowId: number, tabIds: number[]): Promise<boolean> {
    logger.info('reorderTabs', windowId, tabIds)

    const windowTabs = this.windowTabs.get(windowId)
    if (!windowTabs) return false

    for (const tabId of tabIds) {
      if (!windowTabs.includes(tabId)) {
        console.warn(`Tab ${tabId} does not belong to window ${windowId}`)
        return false
      }
    }

    if (tabIds.length !== windowTabs.length) {
      console.warn('Tab count mismatch in reorder operation')
      return false
    }

    this.windowTabs.set(windowId, [...tabIds])

    tabIds.forEach((tabId, index) => {
      const tabState = this.tabState.get(tabId)
      if (tabState) {
        tabState.position = index
      }
    })

    await this.notifyWindowTabsUpdate(windowId)

    return true
  }

  async moveTabToNewWindow(tabId: number, screenX?: number, screenY?: number): Promise<boolean> {
    const tabInfo = this.tabState.get(tabId)
    const originalWindowId = this.tabWindowMap.get(tabId)

    if (!tabInfo || originalWindowId === undefined) {
      console.error(`moveTabToNewWindow: Tab ${tabId} not found or no window associated.`)
      return false
    }

    const detached = await this.detachTab(tabId)
    if (!detached) {
      console.error(
        `moveTabToNewWindow: Failed to detach tab ${tabId} from window ${originalWindowId}.`
      )
      return false
    }

    const sourceWindowType = this.getWindowType(originalWindowId)
    const newWindowOptions: Record<string, any> = {
      forMovedTab: true,
      windowType: sourceWindowType
    }
    if (screenX !== undefined && screenY !== undefined) {
      newWindowOptions.x = screenX
      newWindowOptions.y = screenY
    }

    const newWindowId =
      sourceWindowType === 'browser'
        ? await this.windowPresenter.createBrowserWindow({
            x: newWindowOptions.x,
            y: newWindowOptions.y
          })
        : await this.windowPresenter.createAppWindow({
            initialRoute: 'chat',
            x: newWindowOptions.x,
            y: newWindowOptions.y
          })

    if (newWindowId === null) {
      console.error('moveTabToNewWindow: Failed to create a new window.')
      await this.attachTab(tabId, originalWindowId)
      return false
    }

    const attached = await this.attachTab(tabId, newWindowId)
    if (!attached) {
      console.error(
        `moveTabToNewWindow: Failed to attach tab ${tabId} to new window ${newWindowId}.`
      )
      await this.attachTab(tabId, originalWindowId)
      return false
    }

    await this.notifyWindowTabsUpdate(originalWindowId)
    await this.notifyWindowTabsUpdate(newWindowId)

    return true
  }

  async captureTabArea(
    tabId: number,
    rect: { x: number; y: number; width: number; height: number }
  ): Promise<string | null> {
    try {
      let targetWebContents: Electron.WebContents | null = null

      const tabView = this.tabs.get(tabId)
      if (tabView && !tabView.webContents.isDestroyed()) {
        targetWebContents = tabView.webContents
      } else {
        const directWebContents = electronWebContents.fromId(tabId)
        if (directWebContents && !directWebContents.isDestroyed()) {
          targetWebContents = directWebContents
        }
      }

      if (!targetWebContents) {
        const window = BrowserWindow.fromId(tabId)
        if (window && !window.isDestroyed()) {
          const activeTabId = await this.getActiveTabId(window.id)
          if (activeTabId) {
            const activeView = this.tabs.get(activeTabId)
            if (activeView && !activeView.webContents.isDestroyed()) {
              targetWebContents = activeView.webContents
            }
          }

          if (!targetWebContents && !window.webContents.isDestroyed()) {
            targetWebContents = window.webContents
          }
        }
      }

      if (!targetWebContents || targetWebContents.isDestroyed()) {
        console.error(`captureTabArea: Tab ${tabId} not found or destroyed`)
        return null
      }

      const image = await targetWebContents.capturePage(rect)

      if (image.isEmpty()) {
        console.error('Capture tab area: Captured image is empty')
        return null
      }

      const base64Data = image.toDataURL()
      return base64Data
    } catch (error) {
      console.error('Capture tab area error:', error)
      return null
    }
  }

  async stitchImagesWithWatermark(
    imageDataList: string[],
    options: {
      isDark?: boolean
      version?: string
      texts?: {
        brand?: string
        time?: string
        tip?: string
        model?: string
        provider?: string
      }
    } = {}
  ): Promise<string | null> {
    try {
      if (imageDataList.length === 0) {
        console.error('stitchImagesWithWatermark: No images provided')
        return null
      }

      if (imageDataList.length === 1) {
        const nativeImageInstance = nativeImage.createFromDataURL(imageDataList[0])
        const watermarkedBuffer = await addWatermarkToImage(nativeImageInstance.toPNG(), options)
        const watermarkedImage = nativeImage.createFromBuffer(watermarkedBuffer)
        return watermarkedImage.toDataURL()
      }

      const imageBuffers = imageDataList.map((data) => {
        const image = nativeImage.createFromDataURL(data)
        return image.toPNG()
      })

      const stitchedImage = await stitchImagesVertically(imageBuffers)

      const watermarkedBuffer = await addWatermarkToImage(stitchedImage.toPNG(), options)
      const watermarkedImage = nativeImage.createFromBuffer(watermarkedBuffer)

      const base64Data = watermarkedImage.toDataURL()

      logger.info(`Successfully stitched ${imageDataList.length} images with watermark`)
      return base64Data
    } catch (error) {
      console.error('Stitch images with watermark error:', error)
      return null
    }
  }

  async isLastTabInWindow(tabId: number): Promise<boolean> {
    const windowId = this.tabWindowMap.get(tabId)
    if (windowId === undefined) return false
    const tabsInWindow = this.windowTabs.get(windowId) || []
    return tabsInWindow.length === 1
  }

  async resetTabToBlank(tabId: number): Promise<void> {
    const view = this.tabs.get(tabId)
    if (view && !view.webContents.isDestroyed()) {
      const url = 'local://chat'
      if (is.dev && process.env['ELECTRON_RENDERER_URL']) {
        view.webContents.loadURL(`${process.env['ELECTRON_RENDERER_URL']}#/chat`)
      } else {
        view.webContents.loadFile(join(__dirname, '../renderer/index.html'), {
          hash: `/chat`
        })
      }
      const state = this.tabState.get(tabId)
      if (state) {
        state.title = 'New Chat'
        state.url = url
        const windowId = this.tabWindowMap.get(tabId)
        if (windowId) {
          await this.notifyWindowTabsUpdate(windowId)
        }
      }
    }
  }

  registerFloatingWindow(webContentsId: number, webContents: Electron.WebContents): void {
    try {
      logger.info(`TabPresenter: Registering floating window as virtual tab, ID: ${webContentsId}`)
      if (this.tabs.has(webContentsId)) {
        console.warn(`TabPresenter: Tab ${webContentsId} already exists, skipping registration`)
        return
      }
      const virtualView = {
        webContents: webContents,
        setVisible: () => {},
        setBounds: () => {},
        getBounds: () => ({ x: 0, y: 0, width: 400, height: 600 })
      } as any
      this.webContentsToTabId.set(webContentsId, webContentsId)
      this.tabs.set(webContentsId, virtualView)
      logger.info(
        `TabPresenter: Virtual tab registered successfully for floating window ${webContentsId}`
      )
    } catch (error) {
      console.error('TabPresenter: Failed to register floating window:', error)
    }
  }

  unregisterFloatingWindow(webContentsId: number): void {
    try {
      logger.info(`TabPresenter: Unregistering floating window virtual tab, ID: ${webContentsId}`)
      this.webContentsToTabId.delete(webContentsId)
      this.tabs.delete(webContentsId)
      logger.info(
        `TabPresenter: Virtual tab unregistered successfully for floating window ${webContentsId}`
      )
    } catch (error) {
      console.error('TabPresenter: Failed to unregister floating window:', error)
    }
  }
}
