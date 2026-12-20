import { beforeEach, describe, expect, it, vi } from 'vitest'
import { BrowserWindow, ipcMain } from 'electron'

vi.mock('electron', () => {
  const electronMock = {
    BrowserWindow: vi.fn(),
    ipcMain: {
      handle: vi.fn(),
      removeHandler: vi.fn()
    },
    screen: {
      getPrimaryDisplay: vi.fn(() => ({
        workArea: { x: 0, y: 25, width: 1440, height: 875 }
      })),
      getCursorScreenPoint: vi.fn(() => ({ x: 700, y: 400 })),
      getDisplayNearestPoint: vi.fn(() => ({
        workArea: { x: 0, y: 25, width: 1440, height: 875 }
      })),
      getDisplayMatching: vi.fn(() => ({
        workArea: { x: 0, y: 25, width: 1440, height: 875 }
      }))
    }
  }
  return { ...electronMock, default: electronMock }
})

import {
  FreefallPermissionGuideWindow,
  resolveFreefallPermissionGuideBounds
} from '@/desktop/freefallPermissionGuideWindow'
import { FREEFALL_PERMISSION_GUIDE_CHANNELS } from '@shared/freefallPermissions'

type Handler = (...args: any[]) => any

type FakeGuideWindow = {
  webContents: {
    id: number
    on: ReturnType<typeof vi.fn>
    send: ReturnType<typeof vi.fn>
    setWindowOpenHandler: ReturnType<typeof vi.fn>
  }
  isDestroyed: ReturnType<typeof vi.fn>
  on: ReturnType<typeof vi.fn>
  show: ReturnType<typeof vi.fn>
  showInactive: ReturnType<typeof vi.fn>
  close: ReturnType<typeof vi.fn>
  destroy: ReturnType<typeof vi.fn>
  setVisibleOnAllWorkspaces: ReturnType<typeof vi.fn>
  setAlwaysOnTop: ReturnType<typeof vi.fn>
  loadFile: ReturnType<typeof vi.fn>
  loadURL: ReturnType<typeof vi.fn>
  handlers: Map<string, Handler>
  webContentsHandlers: Map<string, Handler>
}

function installMocks() {
  const created: FakeGuideWindow[] = []
  const ipcHandlers = new Map<string, Handler>()

  vi.mocked(BrowserWindow).mockImplementation(function () {
    const handlers = new Map<string, Handler>()
    const webContentsHandlers = new Map<string, Handler>()
    const win: FakeGuideWindow = {
      webContents: {
        id: 500 + created.length,
        on: vi.fn((event: string, cb: Handler) => webContentsHandlers.set(event, cb)),
        send: vi.fn(),
        setWindowOpenHandler: vi.fn()
      },
      isDestroyed: vi.fn(() => false),
      on: vi.fn((event: string, cb: Handler) => handlers.set(event, cb)),
      show: vi.fn(),
      showInactive: vi.fn(),
      close: vi.fn(() => {
        handlers.get('closed')?.()
      }),
      destroy: vi.fn(),
      setVisibleOnAllWorkspaces: vi.fn(),
      setAlwaysOnTop: vi.fn(),
      loadFile: vi.fn().mockResolvedValue(undefined),
      loadURL: vi.fn().mockResolvedValue(undefined),
      handlers,
      webContentsHandlers
    }
    created.push(win)
    return win as any
  })

  vi.spyOn(ipcMain, 'handle').mockImplementation((channel: string, handler: Handler) => {
    ipcHandlers.set(channel, handler)
  })
  vi.spyOn(ipcMain, 'removeHandler').mockImplementation((channel: string) => {
    ipcHandlers.delete(channel)
  })

  return { created, ipcHandlers }
}

const sampleState = {
  activePermission: 'accessibility' as const,
  snapshot: {
    platform: 'darwin',
    macosVersion: '27.3',
    accessibilityTier: 'protectionOverride' as const,
    helperAppPath: '/Applications/DeepChat.app/Contents/Helpers/DeepChat Freefall.app',
    accessibility: 'missing' as const,
    screenRecording: 'granted' as const,
    inputMonitoring: 'missing' as const,
    checkedAt: 1000
  }
}

describe('FreefallPermissionGuideWindow', () => {
  beforeEach(() => {
    vi.restoreAllMocks()
    vi.clearAllMocks()
  })

  it('positions the floating guide on the right edge of the active display work area', () => {
    expect(
      resolveFreefallPermissionGuideBounds({ x: 100, y: 30, width: 1440, height: 900 })
    ).toEqual({
      x: 1164,
      y: 210,
      width: 360,
      height: 540
    })

    expect(resolveFreefallPermissionGuideBounds({ x: 0, y: 0, width: 320, height: 480 })).toEqual({
      x: 0,
      y: 0,
      width: 320,
      height: 480
    })
  })

  it('validates IPC senders, restricts navigation, and cleans up handlers on close', async () => {
    const { created, ipcHandlers } = installMocks()
    const checkPermissions = vi.fn().mockResolvedValue({
      ...sampleState.snapshot,
      accessibility: 'granted'
    })
    const openSystemSettings = vi.fn().mockResolvedValue(undefined)
    const revealHelper = vi.fn().mockResolvedValue(undefined)
    const focusMainWindow = vi.fn()

    const guide = new FreefallPermissionGuideWindow({
      getLanguage: () => 'zh-CN',
      getTheme: () => 'light',
      checkPermissions,
      openSystemSettings,
      revealHelper,
      focusMainWindow
    })

    await guide.open(sampleState)

    expect(created).toHaveLength(1)
    expect(created[0].setAlwaysOnTop).toHaveBeenCalledWith(true, 'floating')
    expect(created[0].setVisibleOnAllWorkspaces).toHaveBeenCalledWith(true, {
      visibleOnFullScreen: true
    })

    const onWillNavigate = created[0].webContentsHandlers.get('will-navigate')
    const externalEvent = { preventDefault: vi.fn() }
    onWillNavigate?.(externalEvent, 'https://example.com/')
    expect(externalEvent.preventDefault).toHaveBeenCalledTimes(1)

    const validFrame = { id: 'main' }
    const validEvent = {
      senderFrame: validFrame,
      sender: {
        id: created[0].webContents.id,
        mainFrame: validFrame,
        isDestroyed: () => false
      }
    }
    const foreignEvent = {
      senderFrame: validFrame,
      sender: {
        id: created[0].webContents.id + 1,
        mainFrame: validFrame,
        isDestroyed: () => false
      }
    }
    const subframeEvent = {
      senderFrame: { id: 'child' },
      sender: {
        id: created[0].webContents.id,
        mainFrame: validFrame,
        isDestroyed: () => false
      }
    }

    const getStateHandler = ipcHandlers.get(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_STATE)!
    expect(() => getStateHandler(foreignEvent)).toThrow('active guide window')
    expect(() => getStateHandler(subframeEvent)).toThrow('active guide window')
    expect(getStateHandler(validEvent)).toEqual(sampleState)

    const openSettingsHandler = ipcHandlers.get(
      FREEFALL_PERMISSION_GUIDE_CHANNELS.OPEN_SYSTEM_SETTINGS
    )!
    await expect(openSettingsHandler(validEvent, 'invalid_key')).rejects.toThrow(
      'Invalid Freefall permission key'
    )
    await openSettingsHandler(validEvent, 'input_monitoring')
    expect(openSystemSettings).toHaveBeenCalledWith('input_monitoring')

    const checkHandler = ipcHandlers.get(FREEFALL_PERMISSION_GUIDE_CHANNELS.CHECK_PERMISSIONS)!
    await expect(checkHandler(validEvent)).resolves.toMatchObject({ accessibility: 'granted' })
    expect(created[0].webContents.send).toHaveBeenCalledWith(
      FREEFALL_PERMISSION_GUIDE_CHANNELS.STATE_UPDATED,
      expect.objectContaining({
        focusPermission: false,
        snapshot: expect.objectContaining({ accessibility: 'granted' })
      })
    )

    const returnHandler = ipcHandlers.get(FREEFALL_PERMISSION_GUIDE_CHANNELS.RETURN_TO_APP)!
    returnHandler(validEvent)
    expect(focusMainWindow).toHaveBeenCalledTimes(1)
    expect(created[0].close).toHaveBeenCalledTimes(1)
    expect(ipcHandlers.size).toBe(0)
  })
})
