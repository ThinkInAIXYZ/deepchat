import { colorScheme, setColorScheme, signal } from 'nsh'
import { availableLocales, setLocale, type LocaleTag } from 'nsh/i18n'
import { coreStatus, createConfigClient } from '../api'

export type ThemePreference = 'system' | 'light' | 'dark'

export const themePreference = signal<ThemePreference>('system')
export const currentLocale = signal<string>('en-US')
export const uiFontScale = signal<number>(1)
export const settingsWindowOpen = signal(false)
export const settingsActiveSection = signal<string>('common')
export const unlockWindowOpen = signal(false)
export const appReady = signal(false)

export function adjustUiFontScale(action: 'in' | 'out' | 'reset'): void {
  if (action === 'reset') {
    uiFontScale.set(1)
    return
  }
  uiFontScale.update((prev) => {
    const next = action === 'in' ? prev + 0.1 : prev - 0.1
    return Math.round(Math.min(1.5, Math.max(0.8, next)) * 10) / 10
  })
}

export function applyThemePreference(pref: ThemePreference): void {
  themePreference.set(pref)
  setColorScheme(pref)
}

export function cycleThemePreference(): void {
  const order: ThemePreference[] = ['system', 'light', 'dark']
  const next = order[(order.indexOf(themePreference()) + 1) % order.length]
  applyThemePreference(next)
  if (coreStatus().state === 'ready') {
    void createConfigClient()
      .setTheme(next)
      .catch(() => {})
  }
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
  const resolved = available.includes(locale)
    ? locale
    : (available.find((tag) => tag.toLowerCase().startsWith(locale.toLowerCase().split('-')[0])) ??
      'en-US')
  setLocale(resolved as LocaleTag)
  currentLocale.set(resolved)
}

export async function hydrateAppearanceFromCore(): Promise<void> {
  if (coreStatus().state !== 'ready') return
  const configClient = createConfigClient()
  const [langRes, themeRes] = await Promise.allSettled([
    configClient.getLanguage(),
    configClient.getTheme()
  ])
  if (langRes.status === 'fulfilled' && langRes.value) {
    applyLocalePreference(langRes.value)
  }
  if (
    themeRes.status === 'fulfilled' &&
    (themeRes.value === 'system' || themeRes.value === 'light' || themeRes.value === 'dark')
  ) {
    applyThemePreference(themeRes.value)
  }
}

export function openSettingsSection(section = 'common'): void {
  settingsActiveSection.set(section)
  settingsWindowOpen.set(true)
}
