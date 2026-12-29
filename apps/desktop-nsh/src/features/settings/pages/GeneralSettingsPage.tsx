import { cleanup, effect, platform, setTheme, signal, Text, View } from 'nsh'
import { Application } from 'nsh/desktop'
import { availableLocales } from 'nsh/i18n'
import type { AgentCommandShellConfig, AgentCommandShellPreference } from '@shared/commandShell'
import type { SettingsChange } from '@shared/contracts/routes'
import { isValidProxyUrl } from '@shared/proxyUrl'
import baseTheme from '../../../../theme.json'
import {
  coreStatus,
  createConfigClient,
  createDeviceClient,
  createSettingsClient,
  offlinePreviewMode,
  showNativeOpenDialog
} from '../../../api'
import {
  applyLocalePreference,
  applyThemePreference,
  autoScrollEnabled,
  codeFontFamilySetting,
  copyWithCotEnabled,
  currentLocale,
  fontFamilySetting,
  fontSizeLevel,
  launchAtLoginEnabled,
  nativeMaterialEnabled,
  privacyModeEnabled,
  setNativeMaterialEnabled,
  themePreference,
  traceDebugEnabled,
  uiFontScale,
  updateAppSettings,
  type ThemePreference
} from '../../../stores/app'
import {
  availableModels,
  selectedModelId,
  selectedProviderId,
  selectModel
} from '../../../stores/modelCatalogStore'
import {
  Badge,
  Button,
  InlineError,
  Input,
  pushToast,
  Select,
  Slider,
  Switch,
  tr
} from '../../../ui'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

const LOCALE_LABELS: Record<string, string> = {
  'zh-CN': '简体中文',
  'zh-TW': '繁體中文',
  'zh-HK': '繁體中文 (香港)',
  'en-US': 'English',
  'ja-JP': '日本語',
  'ko-KR': '한국어',
  'fr-FR': 'Français',
  'de-DE': 'Deutsch',
  'es-ES': 'Español',
  'pt-BR': 'Português',
  'ru-RU': 'Русский'
}

const FONT_SIZE_LABEL_KEYS = [
  'settings.display.text-sm',
  'settings.display.text-base',
  'settings.display.text-lg',
  'settings.display.text-xl',
  'settings.display.text-2xl'
]

const FALLBACK_FONTS = [
  'Geist',
  'Inter',
  'SF Pro Text',
  'SF Pro Display',
  'Helvetica Neue',
  'Helvetica',
  'Arial',
  'Segoe UI',
  'Roboto',
  'Noto Sans',
  'JetBrains Mono',
  'Fira Code',
  'Menlo',
  'Monaco',
  'Consolas',
  'Courier New'
]

const DEFAULT_SANS_STACK = baseTheme.cssVars.theme['font-sans']
const DEFAULT_MONO_STACK = baseTheme.cssVars.theme['font-mono']

function formatCssFontStack(font: string, fallback: string): string {
  const trimmed = font.trim()
  if (!trimmed) return fallback
  const wrapped = /\s/.test(trimmed) && !trimmed.includes(',') ? `"${trimmed}"` : trimmed
  return `${wrapped}, ${fallback}`
}

function applyLiveFontTheme(fontFamily: string, codeFontFamily: string): void {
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

function isUnavailablePlatformError(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err)
  const code = (err as { code?: unknown } | null)?.code
  return (
    code === 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM' ||
    msg.includes('ERR_FEATURE_UNAVAILABLE_ON_PLATFORM')
  )
}

export function GeneralSettingsPage() {
  const isWindows = platform.os === 'windows'
  const shellSupported =
    platform.os === 'macos' || platform.os === 'linux' || platform.os === 'windows'

  const proxyMode = signal<'system' | 'none' | 'custom'>('system')
  const customProxyUrl = signal('')
  const loggingEnabled = signal(true)
  const defaultProjectPath = signal('')
  const saving = signal(false)

  // Font settings (G03)
  const systemFonts = signal<string[]>([])
  const fontsLoading = signal(false)
  const fontBusy = signal(false)

  // Immediate toggle busy states (G05, M04-M07)
  const privacyBusy = signal(false)
  const launchBusy = signal(false)
  const autoScrollBusy = signal(false)
  const copyCotBusy = signal(false)
  const traceDebugBusy = signal(false)

  // Command shell state (G06)
  const shellConfig = signal<AgentCommandShellConfig>({ preference: 'auto' })
  const shellOverrideDraft = signal('')
  const shellSaving = signal(false)
  const shellChecking = signal(false)
  const shellError = signal<string | null>(null)
  const shellCheckResult = signal<Awaited<
    ReturnType<ReturnType<typeof createSettingsClient>['checkCommandShell']>
  > | null>(null)

  let offCommandShell: (() => void) | null = null
  cleanup(() => {
    offCommandShell?.()
    offCommandShell = null
  })

  // Apply live theme whenever font settings change
  effect(() => {
    applyLiveFontTheme(fontFamilySetting(), codeFontFamilySetting())
  })

  const refreshShellAvailability = async (forceRefresh = false) => {
    if (!isWindows || coreStatus().state !== 'ready') return
    const pref = shellConfig().preference
    if (pref !== 'git-bash' && pref !== 'wsl') return
    shellChecking.set(true)
    try {
      const res = await createSettingsClient().checkCommandShell(forceRefresh)
      shellCheckResult.set(res)
    } catch {
      shellCheckResult.set(null)
    } finally {
      shellChecking.set(false)
    }
  }

  let hydrated = false
  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        const cfg = createConfigClient()
        void cfg
          .getProxySettings()
          .then((res) => {
            if (res?.mode === 'system' || res?.mode === 'none' || res?.mode === 'custom') {
              proxyMode.set(res.mode)
            }
            if (typeof res?.customProxyUrl === 'string') {
              customProxyUrl.set(res.customProxyUrl)
            }
          })
          .catch(() => {})
        void cfg
          .getDefaultProjectPath()
          .then((p) => {
            if (typeof p === 'string') defaultProjectPath.set(p)
          })
          .catch(() => {})

        const settingsClient = createSettingsClient()
        void settingsClient
          .getSnapshot([
            'fontSizeLevel',
            'fontFamily',
            'codeFontFamily',
            'loggingEnabled',
            'privacyModeEnabled',
            'launchAtLoginEnabled',
            'autoScrollEnabled',
            'copyWithCotEnabled',
            'traceDebugEnabled'
          ])
          .then((snap) => {
            if (typeof snap.loggingEnabled === 'boolean') {
              loggingEnabled.set(snap.loggingEnabled)
            }
            if (typeof snap.privacyModeEnabled === 'boolean') {
              privacyModeEnabled.set(snap.privacyModeEnabled)
            }
            if (typeof snap.launchAtLoginEnabled === 'boolean') {
              launchAtLoginEnabled.set(snap.launchAtLoginEnabled)
            }
            if (typeof snap.autoScrollEnabled === 'boolean') {
              autoScrollEnabled.set(snap.autoScrollEnabled)
            }
            if (typeof snap.copyWithCotEnabled === 'boolean') {
              copyWithCotEnabled.set(snap.copyWithCotEnabled)
            }
            if (typeof snap.traceDebugEnabled === 'boolean') {
              traceDebugEnabled.set(snap.traceDebugEnabled)
            }
            if (typeof snap.fontSizeLevel === 'number' && Number.isFinite(snap.fontSizeLevel)) {
              fontSizeLevel.set(snap.fontSizeLevel)
            }
            if (typeof snap.fontFamily === 'string') {
              fontFamilySetting.set(snap.fontFamily)
            }
            if (typeof snap.codeFontFamily === 'string') {
              codeFontFamilySetting.set(snap.codeFontFamily)
            }
          })
          .catch(() => {})

        fontsLoading.set(true)
        void settingsClient
          .getSystemFonts()
          .then((fonts) => {
            if (Array.isArray(fonts)) systemFonts.set(fonts)
          })
          .catch(() => {})
          .finally(() => fontsLoading.set(false))

        if (shellSupported) {
          void settingsClient
            .getCommandShell()
            .then((shell) => {
              if (shell) {
                shellConfig.set(shell)
                shellOverrideDraft.set(shell.gitBashExecutableOverride ?? '')
                if (isWindows && (shell.preference === 'git-bash' || shell.preference === 'wsl')) {
                  void refreshShellAvailability(false)
                }
              }
            })
            .catch((err) => {
              shellError.set(
                err instanceof Error ? err.message : tr('settings.common.commandShell.loadFailed')
              )
            })
          if (!offCommandShell) {
            try {
              offCommandShell = settingsClient.onCommandShellChanged(({ config }) => {
                shellConfig.set(config)
                shellOverrideDraft.set(config.gitBashExecutableOverride ?? '')
                shellError.set(null)
              })
            } catch {
              // ignore outside bridge
            }
          }
        }

        // Check actual OS login-item status when supported in standalone desktop runtime
        void Application.launchAtLogin()
          .then((osEnabled) => {
            if (typeof osEnabled === 'boolean' && osEnabled) {
              launchAtLoginEnabled.set(osEnabled)
            }
          })
          .catch(() => {})
      })
    } else if (!ready) {
      hydrated = false
    }
  })

  const localeOptions = () => [
    { value: 'system', title: tr('settings.common.themeSystem') },
    ...availableLocales().map((loc) => ({
      value: loc,
      title: LOCALE_LABELS[loc] ? `${LOCALE_LABELS[loc]} (${loc})` : loc
    }))
  ]

  const modelOptions = () =>
    availableModels().map((m) => ({
      value: `${m.providerId}::${m.id}`,
      title: `${m.name} (${m.providerId})`
    }))

  const fontItems = () => {
    const source = systemFonts().length > 0 ? systemFonts() : FALLBACK_FONTS
    const unique = Array.from(new Set(source.filter(Boolean))).sort((a, b) => a.localeCompare(b))
    const currentText = fontFamilySetting().trim()
    const currentCode = codeFontFamilySetting().trim()
    if (currentText && !unique.includes(currentText)) unique.unshift(currentText)
    if (currentCode && !unique.includes(currentCode)) unique.unshift(currentCode)
    return [
      { value: '__default__', title: tr('settings.display.fontDefaultLabel') },
      ...unique.map((f) => ({ value: f, title: f }))
    ]
  }

  const shellPreferenceItems = () => {
    if (isWindows) {
      return [
        { value: 'auto', title: tr('settings.common.commandShell.auto') },
        {
          value: 'windows-powershell',
          title: tr('settings.common.commandShell.windowsPowerShell')
        },
        { value: 'powershell-core', title: tr('settings.common.commandShell.powerShellCore') },
        { value: 'cmd', title: tr('settings.common.commandShell.commandPrompt') },
        { value: 'git-bash', title: tr('settings.common.commandShell.gitBash') },
        { value: 'wsl', title: tr('settings.common.commandShell.wsl') }
      ]
    }
    return [
      { value: 'auto', title: tr('settings.common.commandShell.auto') },
      { value: 'bash', title: tr('settings.common.commandShell.bash') },
      { value: 'zsh', title: tr('settings.common.commandShell.zsh') },
      { value: 'fish', title: tr('settings.common.commandShell.fish') }
    ]
  }

  const persistSettingToggle = async <K extends SettingsChange['key']>(
    key: K,
    next: Extract<SettingsChange, { key: K }>['value'],
    prev: Extract<SettingsChange, { key: K }>['value'],
    busySig: { (): boolean; set: (v: boolean) => void },
    revert: () => void,
    extraBeforePersist?: () => Promise<void>
  ) => {
    if (busySig()) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      revert()
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    busySig.set(true)
    try {
      if (extraBeforePersist) {
        await extraBeforePersist()
      }
      await updateAppSettings([{ key, value: next } as SettingsChange])
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1500 })
    } catch (err) {
      revert()
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
      void prev
    } finally {
      busySig.set(false)
    }
  }

  const handleFontSizeChange = async (nextLevel: number) => {
    const prev = fontSizeLevel()
    if (nextLevel === prev) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    try {
      await updateAppSettings([{ key: 'fontSizeLevel', value: nextLevel }])
    } catch (err) {
      fontSizeLevel.set(prev)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    }
  }

  const handleFontChange = async (
    field: 'fontFamily' | 'codeFontFamily',
    rawVal: string | null
  ) => {
    if (fontBusy()) return
    const next = !rawVal || rawVal === '__default__' ? '' : rawVal
    const prev = field === 'fontFamily' ? fontFamilySetting() : codeFontFamilySetting()
    if (next === prev) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    fontBusy.set(true)
    try {
      await updateAppSettings([{ key: field, value: next }])
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1500 })
    } catch (err) {
      if (field === 'fontFamily') fontFamilySetting.set(prev)
      else codeFontFamilySetting.set(prev)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      fontBusy.set(false)
    }
  }

  const handleResetFonts = async () => {
    if (fontBusy()) return
    const prevText = fontFamilySetting()
    const prevCode = codeFontFamilySetting()
    if (!prevText && !prevCode) return
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    fontBusy.set(true)
    try {
      await updateAppSettings([
        { key: 'fontFamily', value: '' },
        { key: 'codeFontFamily', value: '' }
      ])
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1500 })
    } catch (err) {
      fontFamilySetting.set(prevText)
      codeFontFamilySetting.set(prevCode)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      fontBusy.set(false)
    }
  }

  const persistCommandShell = async (next: AgentCommandShellConfig): Promise<boolean> => {
    if (!shellSupported) {
      shellError.set(tr('settings.common.commandShell.errors.unsupported-platform'))
      return false
    }
    if (coreStatus().state !== 'ready') {
      if (offlinePreviewMode()) {
        shellConfig.set(next)
        shellOverrideDraft.set(next.gitBashExecutableOverride ?? '')
        return true
      }
      shellError.set(tr('settings.common.commandShell.updateFailed'))
      pushToast({
        title: tr('settings.common.commandShell.updateFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return false
    }
    shellSaving.set(true)
    shellError.set(null)
    try {
      const saved = await createSettingsClient().updateCommandShell(next)
      shellConfig.set(saved)
      shellOverrideDraft.set(saved.gitBashExecutableOverride ?? '')
      if (isWindows && (saved.preference === 'git-bash' || saved.preference === 'wsl')) {
        void refreshShellAvailability(false)
      } else {
        shellCheckResult.set(null)
      }
      return true
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      shellError.set(`${tr('settings.common.commandShell.updateFailed')} ${msg}`)
      pushToast({
        title: tr('settings.common.commandShell.updateFailed'),
        description: msg,
        tone: 'error'
      })
      return false
    } finally {
      shellSaving.set(false)
    }
  }

  const handleShellPreferenceChange = async (val: string | null) => {
    if (!val || shellSaving()) return
    const pref = val as AgentCommandShellPreference
    const override = shellOverrideDraft().trim()
    const next: AgentCommandShellConfig = {
      preference: pref,
      ...(isWindows && override ? { gitBashExecutableOverride: override } : {})
    }
    const ok = await persistCommandShell(next)
    if (ok) {
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1600 })
    }
  }

  const handleSaveGitBashOverride = async () => {
    if (!isWindows || shellSaving()) return
    const trimmed = shellOverrideDraft().trim()
    const next: AgentCommandShellConfig = {
      preference: 'git-bash',
      ...(trimmed ? { gitBashExecutableOverride: trimmed } : {})
    }
    const ok = await persistCommandShell(next)
    if (ok) {
      markSettingsDirty(false)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1600 })
    }
  }

  const handleBrowseGitBash = async () => {
    if (!isWindows || shellSaving()) return
    try {
      let pickedPath = ''
      if (coreStatus().state === 'ready') {
        const res = await createDeviceClient().selectFiles({
          filters: [{ name: 'Git Bash', extensions: ['exe'] }],
          multiple: false
        })
        if (!res.canceled && res.filePaths[0]) pickedPath = res.filePaths[0]
      } else {
        const res = await showNativeOpenDialog({
          title: tr('settings.common.commandShell.browse'),
          properties: ['openFile'],
          filters: [{ name: 'Git Bash', extensions: ['exe'] }]
        })
        if (!res.canceled && res.filePaths[0]) pickedPath = res.filePaths[0]
      }
      if (pickedPath) {
        shellOverrideDraft.set(pickedPath)
        await handleSaveGitBashOverride()
      }
    } catch {
      shellError.set(tr('settings.common.commandShell.browseFailed'))
    }
  }

  const shellStatusLabel = () => {
    const pref = shellConfig().preference
    if (!isWindows || (pref !== 'git-bash' && pref !== 'wsl')) return null
    if (shellChecking()) {
      return pref === 'wsl'
        ? tr('settings.common.commandShell.wslChecking')
        : tr('settings.common.commandShell.checking')
    }
    const res = shellCheckResult()
    if (!res) return null
    if (pref === 'wsl') {
      return res.wsl.available
        ? tr('settings.common.commandShell.wslAvailable', { distribution: res.wsl.distribution })
        : tr('settings.common.commandShell.wslUnavailable')
    }
    return res.gitBash.available
      ? tr('settings.common.commandShell.available', { path: res.gitBash.executable })
      : tr(`settings.common.commandShell.errors.${res.gitBash.error}`)
  }

  const saveGeneral = async () => {
    const proxy = customProxyUrl().trim() ? customProxyUrl() : ''
    if (proxyMode() === 'custom' && proxy && !isValidProxyUrl(proxy)) {
      pushToast({ title: tr('settings.common.invalidProxyUrl'), tone: 'error' })
      return
    }
    if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: tr('common.error.requestFailed'),
        tone: 'error'
      })
      return
    }
    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const cfg = createConfigClient()
        if (proxyMode() === 'custom') {
          await cfg.setCustomProxyUrl(proxy)
        }
        await cfg.setProxyMode(proxyMode())
        await cfg.setDefaultProjectPath(defaultProjectPath().trim() || null)
        await createSettingsClient().update([
          { key: 'fontSizeLevel', value: fontSizeLevel() },
          { key: 'loggingEnabled', value: loggingEnabled() }
        ])
        if (shellSupported) {
          const override = shellOverrideDraft().trim()
          const current = shellConfig()
          if (
            isWindows &&
            current.preference === 'git-bash' &&
            override !== (current.gitBashExecutableOverride ?? '')
          ) {
            const ok = await persistCommandShell({
              preference: 'git-bash',
              ...(override ? { gitBashExecutableOverride: override } : {})
            })
            if (!ok) return
          }
        }
      }
      markSettingsDirty(false)
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  return (
    <SettingsPageShell
      testID="settings-general-page"
      title={tr('settings.common.title')}
      action={
        <Button
          testID="settings-general-save-btn"
          variant="primary"
          size="sm"
          icon="save"
          label={tr('common.save')}
          loading={saving()}
          onPress={() => void saveGeneral()}
        />
      }
    >
      <SettingsSectionCard
        title={`${tr('settings.common.theme')} / ${tr('settings.common.language')}`}
      >
        <SettingsFieldRow
          label={tr('settings.common.theme')}
          control={
            <View class="w-48">
              <Select
                testID="settings-theme-select"
                value={themePreference()}
                items={[
                  { value: 'system', title: tr('settings.common.themeSystem') },
                  { value: 'light', title: tr('settings.common.themeLight') },
                  { value: 'dark', title: tr('settings.common.themeDark') }
                ]}
                onChange={(val) => {
                  const next = (val || 'system') as ThemePreference
                  applyThemePreference(next)
                  if (coreStatus().state === 'ready') {
                    void createConfigClient()
                      .setTheme(next)
                      .catch(() => {})
                  }
                }}
              />
            </View>
          }
        />

        <SettingsFieldRow
          label={tr('settings.common.nativeMaterialEnabled')}
          description={tr('settings.common.nativeMaterialEnabledDesc')}
          control={
            <Switch
              testID="native-material-switch"
              checked={nativeMaterialEnabled()}
              onChange={(checked) => setNativeMaterialEnabled(checked)}
            />
          }
        />

        <SettingsFieldRow
          label={tr('settings.common.language')}
          control={
            <View class="w-48">
              <Select
                testID="settings-locale-select"
                value={currentLocale()}
                items={localeOptions()}
                onChange={(val) => {
                  applyLocalePreference(val)
                  if (coreStatus().state === 'ready' && val) {
                    void createConfigClient()
                      .setLanguage(val)
                      .catch(() => {})
                  }
                }}
              />
            </View>
          }
        />

        <Slider
          testID="settings-font-size-slider"
          label={`${tr('settings.display.fontSize')} (${tr(
            FONT_SIZE_LABEL_KEYS[Math.min(4, Math.max(0, fontSizeLevel()))]
          )})`}
          value={fontSizeLevel()}
          min={0}
          max={4}
          step={1}
          onChange={(v) => {
            void handleFontSizeChange(v)
          }}
        />
        <View class="rounded-lg border border-border/70 bg-muted/30 px-3 py-2">
          <Text
            testID="settings-font-size-preview"
            class="text-foreground"
            style={{
              fontSize: Math.round(14 * uiFontScale()),
              ...(fontFamilySetting().trim() ? { fontFamily: fontFamilySetting().trim() } : {})
            }}
          >
            {tr('settings.display.fontFamilyDesc')}
          </Text>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard
        title={tr('settings.display.fontTitle')}
        description={
          fontsLoading()
            ? tr('settings.display.fontSystemLoading')
            : tr('settings.display.fontUsageHint')
        }
        action={
          <Button
            testID="settings-font-reset-btn"
            variant="outline"
            size="sm"
            icon="rotate-ccw"
            label={tr('settings.display.fontReset')}
            disabled={fontBusy() || (!fontFamilySetting() && !codeFontFamilySetting())}
            onPress={() => void handleResetFonts()}
          />
        }
      >
        <SettingsFieldRow
          label={tr('settings.display.fontFamily')}
          description={tr('settings.display.fontFamilyDesc')}
          control={
            <View class="w-56">
              <Select
                testID="settings-font-family-select"
                searchable
                disabled={fontBusy()}
                value={fontFamilySetting() || '__default__'}
                items={fontItems()}
                onChange={(val) => void handleFontChange('fontFamily', val)}
              />
            </View>
          }
        />

        <SettingsFieldRow
          label={tr('settings.display.codeFontFamily')}
          description={tr('settings.display.codeFontFamilyDesc')}
          control={
            <View class="w-56">
              <Select
                testID="settings-code-font-family-select"
                searchable
                disabled={fontBusy()}
                value={codeFontFamilySetting() || '__default__'}
                items={fontItems()}
                onChange={(val) => void handleFontChange('codeFontFamily', val)}
              />
            </View>
          }
        />

        <View class="rounded-lg border border-border/70 bg-muted/30 px-3 py-2 gap-1">
          <Text
            class="text-xs text-muted-foreground"
            style={{
              fontSize: Math.round(12 * uiFontScale()),
              ...(codeFontFamilySetting().trim()
                ? { fontFamily: codeFontFamilySetting().trim() }
                : {})
            }}
          >
            {'const preview = (font: string) => `${font} · 0123456789`'}
          </Text>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title={tr('settings.common.title')}>
        <SettingsFieldRow
          label={tr('settings.common.launchAtLoginEnabled')}
          control={
            <Switch
              testID="launch-at-login-switch"
              checked={launchAtLoginEnabled()}
              disabled={launchBusy()}
              onChange={(checked) => {
                const prev = launchAtLoginEnabled()
                void persistSettingToggle(
                  'launchAtLoginEnabled',
                  checked,
                  prev,
                  launchBusy,
                  () => launchAtLoginEnabled.set(prev),
                  async () => {
                    if (offlinePreviewMode()) return
                    try {
                      await Application.setLaunchAtLogin(checked)
                    } catch (err) {
                      if (!isUnavailablePlatformError(err)) {
                        throw err
                      }
                    }
                  }
                )
              }}
            />
          }
        />

        <SettingsFieldRow
          label={tr('settings.common.autoScrollEnabled')}
          control={
            <Switch
              testID="auto-scroll-switch"
              checked={autoScrollEnabled()}
              disabled={autoScrollBusy()}
              onChange={(checked) => {
                const prev = autoScrollEnabled()
                void persistSettingToggle('autoScrollEnabled', checked, prev, autoScrollBusy, () =>
                  autoScrollEnabled.set(prev)
                )
              }}
            />
          }
        />

        <SettingsFieldRow
          label={tr('settings.common.copyWithCotEnabled')}
          control={
            <Switch
              testID="copy-with-cot-switch"
              checked={copyWithCotEnabled()}
              disabled={copyCotBusy()}
              onChange={(checked) => {
                const prev = copyWithCotEnabled()
                void persistSettingToggle('copyWithCotEnabled', checked, prev, copyCotBusy, () =>
                  copyWithCotEnabled.set(prev)
                )
              }}
            />
          }
        />

        <SettingsFieldRow
          label={tr('settings.common.traceDebugEnabled')}
          description={tr('settings.common.traceDebugEnabledDesc')}
          control={
            <Switch
              testID="trace-debug-switch"
              checked={traceDebugEnabled()}
              disabled={traceDebugBusy()}
              onChange={(checked) => {
                const prev = traceDebugEnabled()
                void persistSettingToggle('traceDebugEnabled', checked, prev, traceDebugBusy, () =>
                  traceDebugEnabled.set(prev)
                )
              }}
            />
          }
        />
      </SettingsSectionCard>

      <SettingsSectionCard
        title={tr('settings.common.privacyMode')}
        description={tr('settings.common.privacyModeDescription')}
      >
        <SettingsFieldRow
          label={tr('settings.common.privacyMode')}
          control={
            <Switch
              testID="privacy-mode-switch"
              checked={privacyModeEnabled()}
              disabled={privacyBusy()}
              onChange={(checked) => {
                const prev = privacyModeEnabled()
                void persistSettingToggle('privacyModeEnabled', checked, prev, privacyBusy, () =>
                  privacyModeEnabled.set(prev)
                )
              }}
            />
          }
        />
        <View class="gap-1 pl-2 border-l-2 border-border">
          <Text class="text-xs text-muted-foreground">
            • {tr('settings.common.privacyModeAutoUpdate')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            • {tr('settings.common.privacyModeProviderDb')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            • {tr('settings.common.privacyModeAcpRegistry')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            • {tr('settings.common.privacyModeNpmRegistry')}
          </Text>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title={tr('settings.common.defaultModel.title')}>
        <SettingsFieldRow
          label={tr('settings.common.defaultModel.chatModel')}
          control={
            <View class="w-64">
              <Select
                value={`${selectedProviderId()}::${selectedModelId()}`}
                items={modelOptions()}
                placeholder={tr('chat.modelPicker.empty')}
                onChange={(val) => {
                  if (!val) return
                  const [pid, mid] = val.split('::')
                  if (pid && mid) {
                    selectModel(pid, mid, true)
                    if (coreStatus().state === 'ready') {
                      void createConfigClient()
                        .setSetting('defaultModel', { providerId: pid, modelId: mid } as never)
                        .catch(() => {})
                    }
                  }
                }}
              />
            </View>
          }
        />

        <View class="flex-row items-end gap-2">
          <Input
            label={tr('chat.workspace.title')}
            value={defaultProjectPath()}
            placeholder="/path/to/workspace"
            class="flex-1"
            onChange={(v) => {
              defaultProjectPath.set(v)
              markSettingsDirty(true)
            }}
          />
          <Button
            variant="outline"
            size="md"
            icon="folder-open"
            label={tr('common.open')}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              void createDeviceClient()
                .selectDirectory()
                .then((res) => {
                  if (!res.canceled && res.filePaths.length > 0) {
                    defaultProjectPath.set(res.filePaths[0])
                    markSettingsDirty(true)
                  }
                })
                .catch(() => {})
            }}
          />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title={tr('settings.common.proxyMode')}>
        <SettingsFieldRow
          label={tr('settings.common.proxyMode')}
          control={
            <View class="w-48">
              <Select
                value={proxyMode()}
                items={[
                  { value: 'system', title: tr('settings.common.proxyModeSystem') },
                  { value: 'none', title: tr('settings.common.proxyModeNone') },
                  { value: 'custom', title: tr('settings.common.proxyModeCustom') }
                ]}
                onChange={(val) => {
                  proxyMode.set((val || 'system') as 'system' | 'none' | 'custom')
                  markSettingsDirty(true)
                }}
              />
            </View>
          }
        />
        <If when={proxyMode() === 'custom'}>
          <Input
            label={tr('settings.common.customProxyUrl')}
            value={customProxyUrl()}
            placeholder="http://127.0.0.1:7890"
            onChange={(v) => {
              customProxyUrl.set(v)
              markSettingsDirty(true)
            }}
          />
        </If>
      </SettingsSectionCard>

      <SettingsSectionCard title={tr('settings.common.commandShell.title')}>
        <If when={!shellSupported}>
          <Badge
            label={tr('settings.common.commandShell.errors.unsupported-platform')}
            variant="outline"
          />
        </If>

        <If when={shellSupported}>
          <SettingsFieldRow
            label={tr('settings.common.commandShell.title')}
            control={
              <View class="w-48">
                <Select
                  testID="command-shell-preference"
                  disabled={shellSaving()}
                  value={shellConfig().preference}
                  items={shellPreferenceItems()}
                  onChange={(val) => void handleShellPreferenceChange(val)}
                />
              </View>
            }
          />

          <If when={isWindows && shellConfig().preference === 'git-bash'}>
            <View class="flex-row items-end gap-2">
              <Input
                testID="command-shell-executable"
                label={tr('settings.common.commandShell.executable')}
                value={shellOverrideDraft()}
                placeholder={tr('settings.common.commandShell.autoDetect')}
                class="flex-1"
                onChange={(v) => {
                  shellOverrideDraft.set(v)
                  markSettingsDirty(true)
                }}
                onSubmit={() => void handleSaveGitBashOverride()}
              />
              <Button
                variant="outline"
                size="md"
                icon="folder-open"
                disabled={shellSaving()}
                accessibilityLabel={tr('settings.common.commandShell.browse')}
                onPress={() => void handleBrowseGitBash()}
              />
              <Button
                variant="secondary"
                size="md"
                label={tr('common.save')}
                loading={shellSaving()}
                onPress={() => void handleSaveGitBashOverride()}
              />
              <If when={Boolean(shellConfig().gitBashExecutableOverride)}>
                <Button
                  variant="ghost"
                  size="icon"
                  icon="x"
                  disabled={shellSaving()}
                  accessibilityLabel={tr('settings.common.commandShell.clearOverride')}
                  onPress={() => {
                    shellOverrideDraft.set('')
                    void handleSaveGitBashOverride()
                  }}
                />
              </If>
            </View>
          </If>

          <If when={isWindows && shellConfig().preference === 'wsl'}>
            <Text class="text-xs text-muted-foreground">
              {tr('settings.common.commandShell.wslScope')}
            </Text>
          </If>

          <If when={Boolean(shellStatusLabel())}>
            <View class="flex-row items-center justify-between gap-2 rounded-lg border border-border/60 bg-muted/30 px-3 py-2">
              <Text testID="command-shell-status" class="text-xs text-muted-foreground flex-1">
                {shellStatusLabel()}
              </Text>
              <Button
                variant="ghost"
                size="icon"
                icon="refresh-cw"
                loading={shellChecking()}
                accessibilityLabel={tr('settings.common.commandShell.refresh')}
                onPress={() => void refreshShellAvailability(true)}
              />
            </View>
          </If>

          <If when={shellError()}>{(err) => <InlineError message={err()} />}</If>
        </If>

        <SettingsFieldRow
          label={tr('settings.common.loggingEnabled')}
          control={
            <View class="flex-row items-center gap-2">
              <Button
                variant="outline"
                size="sm"
                icon="folder-open"
                label={tr('settings.mcp.viewLogs')}
                onPress={() => {
                  if (coreStatus().state === 'ready') {
                    void createConfigClient().openLoggingFolder()
                  }
                }}
              />
              <Switch
                checked={loggingEnabled()}
                onChange={(checked) => {
                  loggingEnabled.set(checked)
                  markSettingsDirty(true)
                }}
              />
            </View>
          }
        />
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
