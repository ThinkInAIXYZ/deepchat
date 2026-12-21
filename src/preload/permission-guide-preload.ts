import { contextBridge, ipcRenderer, webFrame, type IpcRendererEvent } from 'electron'
import {
  FREEFALL_PERMISSION_GUIDE_CHANNELS,
  isFreefallPermissionKey,
  parseFreefallPermissionsSnapshot,
  type FreefallPermissionGuideState,
  type FreefallPermissionKey,
  type FreefallPermissionsSnapshot
} from '@shared/freefallPermissions'

if (!process.contextIsolated) {
  throw new Error('Permission guide preload requires contextIsolation')
}

type GuideTheme = 'dark' | 'light'

const parseGuideState = (payload: unknown): FreefallPermissionGuideState | null => {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) {
    return null
  }
  const record = payload as Record<string, unknown>
  if (!isFreefallPermissionKey(record.activePermission)) {
    return null
  }
  const snapshot = parseFreefallPermissionsSnapshot(record.snapshot)
  if (!snapshot) {
    return null
  }
  return {
    activePermission: record.activePermission,
    snapshot,
    ...(typeof record.focusPermission === 'boolean'
      ? { focusPermission: record.focusPermission }
      : {})
  }
}

const parseTheme = (payload: unknown): GuideTheme | null =>
  payload === 'dark' || payload === 'light' ? payload : null

const parseLanguage = (payload: unknown): string | null =>
  typeof payload === 'string' && payload.trim().length > 0 ? payload.trim() : null

const subscribe = <T>(
  channel: string,
  parse: (payload: unknown) => T | null,
  listener: (value: T) => void
): (() => void) => {
  const handler = (_event: IpcRendererEvent, payload: unknown) => {
    const parsed = parse(payload)
    if (parsed !== null) {
      listener(parsed)
    }
  }
  ipcRenderer.on(channel, handler)
  return () => {
    ipcRenderer.removeListener(channel, handler)
  }
}

const freefallPermissionGuideApi = Object.freeze({
  getState: async (): Promise<FreefallPermissionGuideState | null> => {
    return parseGuideState(await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_STATE))
  },
  getLanguage: async (): Promise<string> => {
    return (
      parseLanguage(await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_LANGUAGE)) ??
      'en-US'
    )
  },
  getTheme: async (): Promise<GuideTheme> => {
    return (
      parseTheme(await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.GET_THEME)) ?? 'light'
    )
  },
  checkPermissions: async (): Promise<FreefallPermissionsSnapshot | null> => {
    return parseFreefallPermissionsSnapshot(
      await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.CHECK_PERMISSIONS)
    )
  },
  openSystemSettings: async (permission: FreefallPermissionKey): Promise<void> => {
    if (!isFreefallPermissionKey(permission)) {
      throw new Error('Invalid Freefall permission key')
    }
    await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.OPEN_SYSTEM_SETTINGS, permission)
  },
  revealHelper: async (): Promise<void> => {
    await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.REVEAL_HELPER)
  },
  returnToApp: async (): Promise<void> => {
    await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.RETURN_TO_APP)
  },
  close: async (): Promise<void> => {
    await ipcRenderer.invoke(FREEFALL_PERMISSION_GUIDE_CHANNELS.CLOSE)
  },
  onStateUpdated: (listener: (state: FreefallPermissionGuideState) => void) =>
    subscribe(FREEFALL_PERMISSION_GUIDE_CHANNELS.STATE_UPDATED, parseGuideState, listener),
  onLanguageChanged: (listener: (language: string) => void) =>
    subscribe(FREEFALL_PERMISSION_GUIDE_CHANNELS.LANGUAGE_CHANGED, parseLanguage, listener),
  onThemeChanged: (listener: (theme: GuideTheme) => void) =>
    subscribe(FREEFALL_PERMISSION_GUIDE_CHANNELS.THEME_CHANGED, parseTheme, listener)
})

contextBridge.exposeInMainWorld('freefallPermissionGuide', freefallPermissionGuideApi)

window.addEventListener('DOMContentLoaded', () => {
  webFrame.setVisualZoomLevelLimits(1, 1)
  webFrame.setZoomFactor(1)
})
