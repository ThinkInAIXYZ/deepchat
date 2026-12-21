import { colorScheme, setColorScheme, signal } from 'nsh'
import { availableLocales, setLocale, type LocaleTag } from 'nsh/i18n'

export type ThemePreference = 'system' | 'light' | 'dark'

export const themePreference = signal<ThemePreference>('system')
export const currentLocale = signal<string>('en-US')
export const settingsWindowOpen = signal(false)
export const settingsActiveSection = signal<string>('common')
export const unlockWindowOpen = signal(false)
export const appReady = signal(false)

export function applyThemePreference(pref: ThemePreference): void {
  themePreference.set(pref)
  setColorScheme(pref)
}

export function isDarkAppearance(): boolean {
  return colorScheme() === 'dark'
}

export function applyLocalePreference(locale: string | null): void {
  if (!locale || locale === 'system') {
    setLocale(null)
    currentLocale.set('system')
    return
  }
  const available = availableLocales()
  const resolved = available.includes(locale) ? locale : 'en-US'
  setLocale(resolved as LocaleTag)
  currentLocale.set(resolved)
}

export function openSettingsSection(section = 'common'): void {
  settingsActiveSection.set(section)
  settingsWindowOpen.set(true)
}
