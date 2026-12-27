import {
  colorScheme,
  platform,
  reduceMotion,
  setColorScheme,
  setTheme,
  signal,
  Storage,
  type MacOSProps,
  type ViewStyle
} from 'nsh'
import { Window } from 'nsh/desktop'
import { availableLocales, setLocale, type LocaleTag } from 'nsh/i18n'
import type { SettingsChange, SettingsSnapshotValues } from '@shared/contracts/routes'
import baseTheme from '../../theme.json'
import { coreStatus, createConfigClient, createSettingsClient } from '../api'
import { setActiveToastWindow } from '../ui/Toast'

export type ThemePreference = 'system' | 'light' | 'dark'

export const themePreference = signal<ThemePreference>('system')
export const currentLocale = signal<string>('en-US')
export const uiFontScale = signal<number>(1)
export const fontSizeLevel = signal<number>(1)
export const fontFamilySetting = signal<string>('')
export const codeFontFamilySetting = signal<string>('')
export const autoScrollEnabled = signal<boolean>(true)
export const copyWithCotEnabled = signal<boolean>(true)
export const traceDebugEnabled = signal<boolean>(false)
export const privacyModeEnabled = signal<boolean>(false)
export const launchAtLoginEnabled = signal<boolean>(false)
export const thinkCollapsePreference = signal<boolean>(false)
export const nativeMaterialEnabled = signal<boolean>(true)
export const settingsWindowOpen = signal(false)
export const settingsActiveSection = signal<string>('overview')
export const unlockWindowOpen = signal(false)
export const appReady = signal(false)

const NATIVE_MATERIAL_STORAGE_KEY = 'deepchat.nativeMaterialEnabled'

export function setNativeMaterialEnabled(enabled: boolean): void {
  nativeMaterialEnabled.set(enabled)
  try {
    void Storage.setItem(NATIVE_MATERIAL_STORAGE_KEY, enabled ? '1' : '0').catch(() => {})
  } catch {
    // ignore in minimal environments without Storage
  }
}

export async function hydrateNativeMaterialPreference(): Promise<void> {
  try {
    const saved = await Storage.getItem(NATIVE_MATERIAL_STORAGE_KEY)
    if (saved === '0' || saved === 'false') {
      nativeMaterialEnabled.set(false)
    } else if (saved === '1' || saved === 'true') {
      nativeMaterialEnabled.set(true)
    }
  } catch {
    // ignore in minimal environments without Storage
  }
}

const FONT_SIZE_LEVEL_SCALES = [0.85, 1.0, 1.12, 1.25, 1.4] as const

export function fontSizeLevelToScale(level: number): number {
  const clamped = Math.max(0, Math.min(FONT_SIZE_LEVEL_SCALES.length - 1, Math.round(level)))
  return FONT_SIZE_LEVEL_SCALES[clamped]
}

const DEFAULT_SANS_STACK = baseTheme.cssVars.theme['font-sans']
const DEFAULT_MONO_STACK = baseTheme.cssVars.theme['font-mono']

function formatCssFontStack(font: string, fallback: string): string {
  const trimmed = font.trim()
  if (!trimmed) return fallback
  const wrapped = /\s/.test(trimmed) && !trimmed.includes(',') ? `"${trimmed}"` : trimmed
  return `${wrapped}, ${fallback}`
}

export function applyLiveFontTheme(fontFamily: string, codeFontFamily: string): void {
  try {
    const cleanText = fontFamily.trim()
    const cleanCode = codeFontFamily.trim()
    if (!cleanText && !cleanCode) {
      setTheme(null)
      return
    }
    setTheme({
      cssVars: {
        ...baseTheme.cssVars,
        theme: {
          ...baseTheme.cssVars.theme,
          'font-sans': formatCssFontStack(cleanText, DEFAULT_SANS_STACK),
          'font-mono': formatCssFontStack(cleanCode, DEFAULT_MONO_STACK)
        }
      }
    })
  } catch {
    // Ignore unsupported font names in theme validation
  }
}

export function applySettingsSnapshotValues(values: Partial<SettingsSnapshotValues>): void {
  if (typeof values.fontSizeLevel === 'number') {
    fontSizeLevel.set(values.fontSizeLevel)
    uiFontScale.set(fontSizeLevelToScale(values.fontSizeLevel))
  }
  let fontChanged = false
  if (typeof values.fontFamily === 'string') {
    fontFamilySetting.set(values.fontFamily)
    fontChanged = true
  }
  if (typeof values.codeFontFamily === 'string') {
    codeFontFamilySetting.set(values.codeFontFamily)
    fontChanged = true
  }
  if (fontChanged) {
    applyLiveFontTheme(fontFamilySetting(), codeFontFamilySetting())
  }
  if (typeof values.autoScrollEnabled === 'boolean') autoScrollEnabled.set(values.autoScrollEnabled)
  if (typeof values.copyWithCotEnabled === 'boolean')
    copyWithCotEnabled.set(values.copyWithCotEnabled)
  if (typeof values.traceDebugEnabled === 'boolean') traceDebugEnabled.set(values.traceDebugEnabled)
  if (typeof values.privacyModeEnabled === 'boolean')
    privacyModeEnabled.set(values.privacyModeEnabled)
  if (typeof values.launchAtLoginEnabled === 'boolean') {
    launchAtLoginEnabled.set(values.launchAtLoginEnabled)
  }
}

export async function updateAppSettings(changes: SettingsChange[]): Promise<void> {
  const localPatch: Partial<SettingsSnapshotValues> = {}
  for (const ch of changes) {
    ;(localPatch as Record<string, unknown>)[ch.key] = ch.value
  }
  applySettingsSnapshotValues(localPatch)
  if (coreStatus().state === 'ready') {
    const res = await createSettingsClient().update(changes)
    if (res?.values) {
      applySettingsSnapshotValues(res.values)
    }
  }
}

export function adjustUiFontScale(action: 'in' | 'out' | 'reset'): void {
  if (action === 'reset') {
    void updateAppSettings([{ key: 'fontSizeLevel', value: 1 }]).catch(() => {})
    uiFontScale.set(1)
    return
  }
  const nextLevel = Math.max(0, Math.min(4, fontSizeLevel() + (action === 'in' ? 1 : -1)))
  void updateAppSettings([{ key: 'fontSizeLevel', value: nextLevel }]).catch(() => {})
}

export function setThinkCollapsePreference(collapsed: boolean): void {
  thinkCollapsePreference.set(collapsed)
  if (coreStatus().state === 'ready') {
    void createConfigClient()
      .setSetting('think_collapse', collapsed)
      .catch(() => {})
  }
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
  const pref = themePreference()
  if (pref === 'dark') return true
  if (pref === 'light') return false
  return colorScheme() === 'dark'
}

export function nativeSpringTransition(stiffness = 360, damping = 28): ViewStyle {
  if (reduceMotion()) return {}
  return {
    transitionTimingFunction: `spring(${stiffness}, ${damping})`
  }
}

export function nativeWindowShellMacos(): MacOSProps | undefined {
  if (!nativeMaterialEnabled()) return undefined
  return {
    backdrop: {
      material: 'sidebar',
      blending: 'behindWindow',
      state: 'followsWindowActiveState'
    }
  }
}

export function nativeWindowShellStyle(): ViewStyle | undefined {
  if (!nativeMaterialEnabled()) return undefined
  if (platform.os === 'macos') {
    return { backgroundColor: 'transparent' }
  }
  const dark = isDarkAppearance()
  return {
    backgroundColor: dark ? 'rgba(21, 21, 22, 0.84)' : 'rgba(247, 247, 248, 0.86)'
  }
}

export function nativeFloatingCanvasStyle(): ViewStyle {
  if (!nativeMaterialEnabled()) {
    return { borderCurve: 'continuous' }
  }
  const dark = isDarkAppearance()
  return {
    borderRadius: 14,
    borderCurve: 'continuous',
    borderColor: dark ? 'rgba(255, 255, 255, 0.10)' : 'rgba(0, 0, 0, 0.08)',
    boxShadow: dark
      ? [
          { x: 0, y: 2, blur: 14, color: 'rgba(0, 0, 0, 0.34)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.08)', inset: true }
        ]
      : [
          { x: 0, y: 2, blur: 12, color: 'rgba(0, 0, 0, 0.07)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.85)', inset: true }
        ]
  }
}

export function nativeSidebarActiveItemStyle(): ViewStyle {
  if (!nativeMaterialEnabled()) {
    return { borderCurve: 'continuous' }
  }
  const dark = isDarkAppearance()
  return {
    borderCurve: 'continuous',
    backgroundColor: dark ? 'rgba(255, 255, 255, 0.14)' : 'rgba(255, 255, 255, 0.72)',
    borderColor: dark ? 'rgba(255, 255, 255, 0.16)' : 'rgba(0, 0, 0, 0.07)',
    boxShadow: dark
      ? [
          { x: 0, y: 1, blur: 2, color: 'rgba(0, 0, 0, 0.18)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.14)', inset: true }
        ]
      : [
          { x: 0, y: 1, blur: 3, color: 'rgba(0, 0, 0, 0.05)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.92)', inset: true }
        ],
    ...nativeSpringTransition(360, 28)
  }
}

export function nativeComposerGlassStyle(): ViewStyle {
  if (!nativeMaterialEnabled()) {
    return { borderCurve: 'continuous' }
  }
  const dark = isDarkAppearance()
  return {
    glassEffect: 'regular',
    backdropFilter: 'blur(24px)',
    borderRadius: 20,
    borderCurve: 'continuous',
    backgroundColor: dark ? 'rgba(36, 38, 44, 0.74)' : 'rgba(255, 255, 255, 0.78)',
    borderColor: dark ? 'rgba(255, 255, 255, 0.16)' : 'rgba(255, 255, 255, 0.90)',
    boxShadow: dark
      ? [
          { x: 0, y: 10, blur: 28, color: 'rgba(0, 0, 0, 0.36)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.14)', inset: true }
        ]
      : [
          { x: 0, y: 8, blur: 24, color: 'rgba(0, 0, 0, 0.10)' },
          { x: 0, y: 1, blur: 2, color: 'rgba(0, 0, 0, 0.05)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.95)', inset: true }
        ],
    ...nativeSpringTransition(360, 28)
  }
}

export function nativeSubtlePillStyle(radius = 999): ViewStyle {
  if (!nativeMaterialEnabled()) {
    return { borderCurve: 'continuous' }
  }
  const dark = isDarkAppearance()
  return {
    borderCurve: 'continuous',
    borderRadius: radius,
    borderWidth: 1,
    backgroundColor: dark ? 'rgba(255, 255, 255, 0.08)' : 'rgba(0, 0, 0, 0.045)',
    borderColor: dark ? 'rgba(255, 255, 255, 0.12)' : 'rgba(0, 0, 0, 0.07)'
  }
}

export function nativeGlassPillStyle(
  options: {
    interactive?: boolean
    radius?: number
    elevated?: boolean
    borderColor?: string
  } = {}
): ViewStyle {
  if (!nativeMaterialEnabled()) {
    return { borderCurve: 'continuous' }
  }
  const dark = isDarkAppearance()
  const interactive = Boolean(options.interactive)
  return {
    glassEffect: interactive ? 'regular interactive' : 'regular',
    backdropFilter: 'blur(24px)',
    borderCurve: 'continuous',
    ...(options.radius !== undefined ? { borderRadius: options.radius } : {}),
    borderWidth: 1,
    backgroundColor: interactive
      ? dark
        ? 'rgba(255, 255, 255, 0.08)'
        : 'rgba(255, 255, 255, 0.62)'
      : dark
        ? 'rgba(36, 38, 44, 0.76)'
        : 'rgba(255, 255, 255, 0.80)',
    borderColor:
      options.borderColor ??
      (interactive
        ? dark
          ? 'rgba(255, 255, 255, 0.12)'
          : 'rgba(0, 0, 0, 0.07)'
        : dark
          ? 'rgba(255, 255, 255, 0.15)'
          : 'rgba(255, 255, 255, 0.88)'),
    ...(options.elevated
      ? {
          boxShadow: dark
            ? [
                { x: 0, y: 6, blur: 20, color: 'rgba(0, 0, 0, 0.34)' },
                { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.12)', inset: true }
              ]
            : [
                { x: 0, y: 5, blur: 16, color: 'rgba(0, 0, 0, 0.09)' },
                { x: 0, y: 1, blur: 2, color: 'rgba(0, 0, 0, 0.04)' },
                { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.92)', inset: true }
              ]
        }
      : {})
  }
}

export function nativePopoverMacos(): MacOSProps | undefined {
  // Popovers and dialogs use `glassEffect: 'regular'` with `backdropFilter` fallback on earlier
  // macOS/Windows/Linux; avoid stacking a second NSVisualEffectView on the same surface.
  return undefined
}

export function nativePopoverGlassStyle(radius = 12): ViewStyle {
  if (!nativeMaterialEnabled()) {
    return { borderCurve: 'continuous' }
  }
  const dark = isDarkAppearance()
  return {
    glassEffect: 'regular',
    backdropFilter: 'blur(24px)',
    borderCurve: 'continuous',
    borderRadius: radius,
    backgroundColor: dark ? 'rgba(32, 34, 40, 0.78)' : 'rgba(255, 255, 255, 0.82)',
    borderColor: dark ? 'rgba(255, 255, 255, 0.15)' : 'rgba(0, 0, 0, 0.08)',
    boxShadow: dark
      ? [
          { x: 0, y: 12, blur: 32, color: 'rgba(0, 0, 0, 0.42)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.12)', inset: true }
        ]
      : [
          { x: 0, y: 10, blur: 28, color: 'rgba(0, 0, 0, 0.12)' },
          { x: 0, y: 1, blur: 3, color: 'rgba(0, 0, 0, 0.05)' },
          { x: 0, y: 0.5, blur: 0, color: 'rgba(255, 255, 255, 0.92)', inset: true }
        ]
  }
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

let settingsSubscribed = false

export async function hydrateAppearanceFromCore(): Promise<void> {
  await hydrateNativeMaterialPreference()
  if (coreStatus().state !== 'ready') return
  const configClient = createConfigClient()
  const settingsClient = createSettingsClient()
  if (!settingsSubscribed) {
    settingsSubscribed = true
    try {
      settingsClient.onChanged((ev) => {
        if (ev.values) applySettingsSnapshotValues(ev.values)
      })
    } catch {
      settingsSubscribed = false
    }
  }
  const [langRes, themeRes, snapRes, thinkCollapseRes] = await Promise.allSettled([
    configClient.getLanguage(),
    configClient.getTheme(),
    settingsClient.getSnapshot([
      'fontSizeLevel',
      'fontFamily',
      'codeFontFamily',
      'autoScrollEnabled',
      'copyWithCotEnabled',
      'traceDebugEnabled',
      'privacyModeEnabled',
      'launchAtLoginEnabled'
    ]),
    configClient.getSetting('think_collapse')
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
  if (snapRes.status === 'fulfilled' && snapRes.value) {
    applySettingsSnapshotValues(snapRes.value)
  }
  if (thinkCollapseRes.status === 'fulfilled' && typeof thinkCollapseRes.value === 'boolean') {
    thinkCollapsePreference.set(thinkCollapseRes.value)
  }
}

export function openSettingsSection(section = 'overview'): void {
  settingsActiveSection.set(section)
  settingsWindowOpen.set(true)
  setActiveToastWindow('settings')
  queueMicrotask(() => {
    try {
      Window.get('settings')?.focus()
    } catch {
      // ignore in headless/test environments
    }
  })
}
