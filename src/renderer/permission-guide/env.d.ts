/// <reference types="vite/client" />
import type {
  FreefallPermissionGuideState,
  FreefallPermissionKey,
  FreefallPermissionsSnapshot
} from '@shared/freefallPermissions'

declare global {
  interface Window {
    freefallPermissionGuide: {
      getState: () => Promise<FreefallPermissionGuideState | null>
      getLanguage: () => Promise<string>
      getTheme: () => Promise<'dark' | 'light'>
      checkPermissions: () => Promise<FreefallPermissionsSnapshot | null>
      openSystemSettings: (permission: FreefallPermissionKey) => Promise<void>
      revealHelper: () => Promise<void>
      returnToApp: () => Promise<void>
      close: () => Promise<void>
      onStateUpdated: (listener: (state: FreefallPermissionGuideState) => void) => () => void
      onLanguageChanged: (listener: (language: string) => void) => () => void
      onThemeChanged: (listener: (theme: 'dark' | 'light') => void) => () => void
    }
  }
}

export {}
