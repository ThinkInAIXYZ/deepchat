import { BrowserWindow, ipcMain, screen, type IpcMainInvokeEvent, type Rectangle } from 'electron'
import path from 'node:path'
import { pathToFileURL } from 'node:url'
import { is } from '@electron-toolkit/utils'
import {
  FREEFALL_PERMISSION_GUIDE_CHANNELS,
  isFreefallPermissionKey,
  type FreefallPermissionGuideState,
  type FreefallPermissionKey,
  type FreefallPermissionsSnapshot
} from '@shared/freefallPermissions'

const GUIDE_WINDOW_WIDTH = 360
const GUIDE_WINDOW_HEIGHT = 540
const GUIDE_WINDOW_RIGHT_MARGIN = 16

export interface FreefallPermissionGuideWindowPort {
  open(state: FreefallPermissionGuideState): Promise<void>
  updateSnapshot(snapshot: FreefallPermissionsSnapshot): void
  refreshLanguage(): void
  refreshTheme(): void
  close(): void
}

export interface FreefallPermissionGuideWindowDeps {
  getLanguage: () => string
  getTheme: () => 'dark' | 'light'
  getAnchorBounds?: () => Rectangle | null
  checkPermissions: () => Promise<FreefallPermissionsSnapshot>
  openSystemSettings: (permission: FreefallPermissionKey) => Promise<void>
  revealHelper: () => Promise<void>
  focusMainWindow: () => void
}

export function resolveFreefallPermissionGuideBounds(
  workArea: Rectangle,
  width = GUIDE_WINDOW_WIDTH,
  height = GUIDE_WINDOW_HEIGHT,
  rightMargin = GUIDE_WINDOW_RIGHT_MARGIN
): Rectangle {
  const clampedWidth = Math.min(width, workArea.width)
  const clampedHeight = Math.min(height, workArea.height)
  const x = Math.max(
    workArea.x,
    Math.round(workArea.x + workArea.width - clampedWidth - rightMargin)
  )
  const y = Math.round(workArea.y + Math.max(0, (workArea.height - clampedHeight) / 2))
  return {
    x,
    y,
    width: clampedWidth,
    height: clampedHeight
  }
}

export class FreefallPermissionGuideWindow implements FreefallPermissionGuideWindowPort {
  private window: BrowserWindow | null = null
  private state: FreefallPermissionGuideState | null = null
  private creatingPromise: Promise<void> | null = null
  private openGeneration = 0
  private ipcRegistered = false

  constructor(private readonly deps: FreefallPermissionGuideWindowDeps) {}

  async open(state: FreefallPermissionGuideState): Promise<void> {
    const generation = ++this.openGeneration
    this.state = {
      activePermission: state.activePermission,
      snapshot: { ...state.snapshot }
    }

    if (this.creatingPromise) {
      await this.creatingPromise
      if (this.openGeneration !== generation) {
        return
      }
    }

    if (this.window && !this.window.isDestroyed()) {
      this.pushStateToRenderer(true)
      this.showWindowNonIntrusively()
      return
    }

    const createTask = this.createWindow(generation)
    this.creatingPromise = createTask
    try {
      await createTask
    } finally {
      if (this.creatingPromise === createTask) {
        this.creatingPromise = null
      }
    }
  }

  updateSnapshot(snapshot: FreefallPermissionsSnapshot): void {
    if (!this.state) {
      return
    }
    this.state = {
      ...this.state,
      snapshot: this.mergeSnapshotMetadata(this.state.snapshot, snapshot)
    }
    this.pushStateToRenderer(false)
  }

  refreshLanguage(): void {
    if (!this.window || this.window.isDestroyed()) {
      return
    }
    this.window.webContents.send(
      FREEFALL_PERMISSION_GUIDE_CHANNELS.LANGUAGE_CHANGED,
      this.deps.getLanguage()
    )
  }

  refreshTheme(): void {
    if (!this.window || this.window.isDestroyed()) {
      return
    }
    this.window.webContents.send(
      FREEFALL_PERMISSION_GUIDE_CHANNELS.THEME_CHANGED,
      this.deps.getTheme()
    )
  }

  close(): void {
    this.openGeneration += 1
    const current = this.window
    this.window = null
    this.state = null
    this.unregisterIpcHandlers()
    if (current && !current.isDestroyed()) {
      current.close()
    }
  }

  private resolveTargetDisplayWorkArea(): Rectangle {
    const anchorBounds = this.deps.getAnchorBounds?.()
    if (anchorBounds) {
      return screen.getDisplayMatching(anchorBounds).workArea
    }
    try {
      const cursorPoint = screen.getCursorScreenPoint()
      return screen.getDisplayNearestPoint(cursorPoint).workArea
    } catch {
      return screen.getPrimaryDisplay().workArea
    }
  }

  private resolveEntryTarget(): { devUrl?: string; filePath: string; allowedHref: string } {
    const filePath = path.join(__dirname, '../renderer/permission-guide/index.html')
    const rendererUrl = process.env['ELECTRON_RENDERER_URL']
    if (is.dev && rendererUrl) {
      const devUrl = new URL('/permission-guide/index.html', rendererUrl).href
      return { devUrl, filePath, allowedHref: devUrl }
    }
    return { filePath, allowedHref: pathToFileURL(filePath).href }
  }

  private async createWindow(generation: number): Promise<void> {
    if (this.openGeneration !== generation) {
      return
    }
    this.registerIpcHandlers()
    const workArea = this.resolveTargetDisplayWorkArea()
    const bounds = resolveFreefallPermissionGuideBounds(workArea)
    const isDark = this.deps.getTheme() === 'dark'
    const entry = this.resolveEntryTarget()

    const guideWindow = new BrowserWindow({
      x: bounds.x,
      y: bounds.y,
      width: bounds.width,
      height: bounds.height,
      frame: false,
      transparent: false,
      backgroundColor: isDark ? '#18181b' : '#ffffff',
      alwaysOnTop: true,
      skipTaskbar: true,
      resizable: false,
      minimizable: false,
      maximizable: false,
      closable: true,
      movable: true,
      show: false,
      hasShadow: true,
      roundedCorners: true,
      autoHideMenuBar: true,
      webPreferences: {
        nodeIntegration: false,
        contextIsolation: true,
        preload: path.join(__dirname, '../preload/permissionGuide.mjs'),
        webSecurity: true,
        devTools: is.dev,
        sandbox: false
      }
    })

    this.window = guideWindow
    guideWindow.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true })
    guideWindow.setAlwaysOnTop(true, 'floating')
    guideWindow.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
    guideWindow.webContents.on('will-navigate', (event, url) => {
      if (!this.isAllowedEntryUrl(url, entry.allowedHref)) {
        event.preventDefault()
      }
    })
    guideWindow.on('closed', () => {
      if (this.window === guideWindow) {
        this.openGeneration += 1
        this.window = null
        this.state = null
        this.unregisterIpcHandlers()
      }
    })

    try {
      if (entry.devUrl) {
        await guideWindow.loadURL(entry.devUrl)
      } else {
        await guideWindow.loadFile(entry.filePath)
      }
    } catch (error) {
      if (this.window === guideWindow) {
        this.window = null
        this.unregisterIpcHandlers()
      }
      if (!guideWindow.isDestroyed()) {
        guideWindow.destroy()
      }
      throw error
    }

    if (this.openGeneration !== generation) {
      if (this.window === guideWindow) {
        this.window = null
        this.unregisterIpcHandlers()
      }
      if (!guideWindow.isDestroyed()) {
        guideWindow.close()
      }
      return
    }

    if (this.window === guideWindow && !guideWindow.isDestroyed()) {
      this.pushStateToRenderer(true)
      this.showWindowNonIntrusively()
    }
  }

  private isAllowedEntryUrl(candidate: string, allowedHref: string): boolean {
    try {
      const target = new URL(candidate)
      const allowed = new URL(allowedHref)
      return (
        target.protocol === allowed.protocol &&
        target.host === allowed.host &&
        target.pathname === allowed.pathname
      )
    } catch {
      return false
    }
  }

  private showWindowNonIntrusively(): void {
    if (!this.window || this.window.isDestroyed()) {
      return
    }
    // Keep macOS System Settings in the foreground while floating the guide beside it.
    if (process.platform === 'darwin' && typeof this.window.showInactive === 'function') {
      this.window.showInactive()
      return
    }
    this.window.show()
  }

  private mergeSnapshotMetadata(
    previous: FreefallPermissionsSnapshot,
    next: FreefallPermissionsSnapshot
  ): FreefallPermissionsSnapshot {
    return {
      ...next,
      macosVersion: next.macosVersion ?? previous.macosVersion,
      accessibilityTier: next.macosVersion
        ? next.accessibilityTier
        : (next.accessibilityTier ?? previous.accessibilityTier),
      hostAppName: next.hostAppName ?? previous.hostAppName,
      hostAppPath: next.hostAppPath ?? previous.hostAppPath,
      helperAppPath: next.helperAppPath ?? previous.helperAppPath
    }
  }

  private pushStateToRenderer(focusPermission: boolean): void {
    if (!this.window || this.window.isDestroyed() || !this.state) {
      return
    }
    this.window.webContents.send(FREEFALL_PERMISSION_GUIDE_CHANNELS.STATE_UPDATED, {
      ...this.state,
      focusPermission
    })
  }

  private assertAuthorizedSender(event: IpcMainInvokeEvent): void {
    if (
      !this.window ||
      this.window.isDestroyed() ||
      event.sender.isDestroyed() ||
      !event.senderFrame ||
      event.senderFrame !== event.sender.mainFrame ||
      event.sender.id !== this.window.webContents.id
    ) {
      throw new Error('Freefall permission guide IPC requires the active guide window')
    }
  }

  private registerIpcHandlers(): void {
    if (this.ipcRegistered) {
      return
    }
    this.ipcRegistered = true

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_STATE, (event) => {
      this.assertAuthorizedSender(event)
      return this.state
    })

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_LANGUAGE, (event) => {
      this.assertAuthorizedSender(event)
      return this.deps.getLanguage()
    })

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_THEME, (event) => {
      this.assertAuthorizedSender(event)
      return this.deps.getTheme()
    })

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.CHECK_PERMISSIONS, async (event) => {
      this.assertAuthorizedSender(event)
      const generation = this.openGeneration
      const snapshot = await this.deps.checkPermissions()
      if (this.openGeneration !== generation) {
        return snapshot
      }
      if (this.state) {
        const merged = this.mergeSnapshotMetadata(this.state.snapshot, snapshot)
        this.state = {
          ...this.state,
          snapshot: merged
        }
        this.pushStateToRenderer(false)
        return merged
      }
      return snapshot
    })

    ipcMain.handle(
      FREEFALL_PERMISSION_GUIDE_CHANNELS.OPEN_SYSTEM_SETTINGS,
      async (event, permission: unknown) => {
        this.assertAuthorizedSender(event)
        if (!isFreefallPermissionKey(permission)) {
          throw new Error('Invalid Freefall permission key')
        }
        if (this.state) {
          this.state = {
            ...this.state,
            activePermission: permission
          }
        }
        await this.deps.openSystemSettings(permission)
        return { ok: true }
      }
    )

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.REVEAL_HELPER, async (event) => {
      this.assertAuthorizedSender(event)
      await this.deps.revealHelper()
      return { ok: true }
    })

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.RETURN_TO_APP, (event) => {
      this.assertAuthorizedSender(event)
      this.deps.focusMainWindow()
      this.close()
      return { ok: true }
    })

    ipcMain.handle(FREEFALL_PERMISSION_GUIDE_CHANNELS.CLOSE, (event) => {
      this.assertAuthorizedSender(event)
      this.close()
      return { ok: true }
    })
  }

  private unregisterIpcHandlers(): void {
    if (!this.ipcRegistered) {
      return
    }
    this.ipcRegistered = false
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_STATE)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_LANGUAGE)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_THEME)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.CHECK_PERMISSIONS)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.OPEN_SYSTEM_SETTINGS)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.REVEAL_HELPER)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.RETURN_TO_APP)
    ipcMain.removeHandler(FREEFALL_PERMISSION_GUIDE_CHANNELS.CLOSE)
  }
}
