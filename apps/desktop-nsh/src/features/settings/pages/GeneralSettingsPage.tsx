import { effect, signal, View } from 'nsh'
import { availableLocales } from 'nsh/i18n'
import {
  coreStatus,
  createConfigClient,
  createDeviceClient,
  createSettingsClient
} from '../../../api'
import {
  applyLocalePreference,
  applyThemePreference,
  currentLocale,
  themePreference,
  type ThemePreference
} from '../../../stores/app'
import {
  availableModels,
  selectedModelId,
  selectedProviderId,
  selectModel
} from '../../../stores/modelCatalogStore'
import { Button, Input, pushToast, Select, Slider, Switch, tr } from '../../../ui'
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

export function GeneralSettingsPage() {
  const fontSizeLevel = signal(1)
  const proxyMode = signal<'system' | 'none' | 'custom'>('system')
  const customProxyUrl = signal('')
  const loggingEnabled = signal(true)
  const commandShellPath = signal('')
  const defaultProjectPath = signal('')
  const saving = signal(false)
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
          .getSnapshot(['fontSizeLevel', 'loggingEnabled'])
          .then((snap) => {
            if (typeof snap.fontSizeLevel === 'number' && Number.isFinite(snap.fontSizeLevel)) {
              fontSizeLevel.set(snap.fontSizeLevel)
            }
            if (typeof snap.loggingEnabled === 'boolean') {
              loggingEnabled.set(snap.loggingEnabled)
            }
          })
          .catch(() => {})
        void settingsClient
          .getCommandShell()
          .then((shell) => {
            if (shell?.gitBashExecutableOverride) {
              commandShellPath.set(shell.gitBashExecutableOverride)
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

  const saveGeneral = async () => {
    saving.set(true)
    try {
      if (coreStatus().state === 'ready') {
        const cfg = createConfigClient()
        await cfg.setProxyMode(proxyMode())
        if (proxyMode() === 'custom') {
          await cfg.setCustomProxyUrl(customProxyUrl())
        }
        await cfg.setDefaultProjectPath(defaultProjectPath().trim() || null)
        await createSettingsClient().update([
          { key: 'fontSizeLevel', value: fontSizeLevel() },
          { key: 'loggingEnabled', value: loggingEnabled() }
        ])
      }
      markSettingsDirty(false)
      pushToast({ title: tr('common.save'), tone: 'success', durationMs: 1800 })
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
          label={`${tr('settings.display.fontSize')} (${tr(
            FONT_SIZE_LABEL_KEYS[Math.min(4, Math.max(0, fontSizeLevel()))]
          )})`}
          value={fontSizeLevel()}
          min={0}
          max={4}
          step={1}
          onChange={(v) => {
            fontSizeLevel.set(v)
            markSettingsDirty(true)
          }}
        />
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
        <Input
          label={tr('settings.common.commandShell.title')}
          value={commandShellPath()}
          placeholder="/bin/zsh"
          onChange={(v) => {
            commandShellPath.set(v)
            markSettingsDirty(true)
          }}
        />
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
