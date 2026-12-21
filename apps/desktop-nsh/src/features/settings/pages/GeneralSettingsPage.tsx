import { signal, Text, View } from 'nsh'
import { availableLocales } from 'nsh/i18n'
import { coreStatus, createConfigClient, createSettingsClient } from '../../../api'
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
import { Button, Input, pushToast, Select, Slider, Switch } from '../../../ui'
import {
  markSettingsDirty,
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

export function GeneralSettingsPage() {
  const fontSize = signal(14)
  const proxyMode = signal<'system' | 'none' | 'custom'>('system')
  const customProxyUrl = signal('')
  const loggingEnabled = signal(true)
  const telemetryEnabled = signal(false)
  const commandShellPath = signal('')
  const maxUploadSizeMb = signal(25)
  const saving = signal(false)

  if (coreStatus().state === 'ready') {
    const cfg = createConfigClient()
    void cfg
      .getProxySettings()
      .then((res) => {
        proxyMode.set(res.mode)
        customProxyUrl.set(res.customProxyUrl ?? '')
      })
      .catch(() => {})
    void createSettingsClient()
      .getCommandShell()
      .then((shell) => {
        if (shell?.gitBashExecutableOverride) {
          commandShellPath.set(shell.gitBashExecutableOverride)
        }
      })
      .catch(() => {})
  }

  const localeOptions = () => [
    { value: 'system', title: 'System Default' },
    ...availableLocales().map((loc) => ({ value: loc, title: loc }))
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
      }
      markSettingsDirty(false)
      pushToast({ title: 'General settings saved', tone: 'success', durationMs: 2000 })
    } catch (err) {
      pushToast({
        title: 'Failed to save settings',
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      saving.set(false)
    }
  }

  return (
    <SettingsPageShell
      title="General & Display"
      description="Configure appearance, language, default model, network proxy, command shell, and privacy. Floating button & floating chat window are retired in DeepChat NSH."
      action={
        <Button
          testID="settings-general-save-btn"
          variant="primary"
          size="sm"
          icon="save"
          label="Save"
          loading={saving()}
          onPress={() => void saveGeneral()}
        />
      }
    >
      <SettingsSectionCard title="Appearance & Language">
        <SettingsFieldRow
          label="Theme"
          description="Applies live across main and settings windows."
          control={
            <View class="w-44">
              <Select
                testID="settings-theme-select"
                value={themePreference()}
                items={[
                  { value: 'system', title: 'Follow System' },
                  { value: 'light', title: 'Light' },
                  { value: 'dark', title: 'Dark' }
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
          label="Language"
          description="24 locales generated from DeepChat's single source of truth."
          control={
            <View class="w-44">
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
          label="Editor & Chat Font Size (pt)"
          showValue
          value={fontSize()}
          min={11}
          max={22}
          step={1}
          onChange={(v) => {
            fontSize.set(v)
            markSettingsDirty(true)
          }}
        />
      </SettingsSectionCard>

      <SettingsSectionCard title="Default Chat Model">
        <SettingsFieldRow
          label="Default Model"
          description="Used automatically for newly created sessions."
          control={
            <View class="w-60">
              <Select
                value={`${selectedProviderId()}::${selectedModelId()}`}
                items={modelOptions()}
                placeholder="Select default model"
                onChange={(val) => {
                  if (!val) return
                  const [pid, mid] = val.split('::')
                  if (pid && mid) selectModel(pid, mid)
                }}
              />
            </View>
          }
        />
      </SettingsSectionCard>

      <SettingsSectionCard title="Network Proxy">
        <SettingsFieldRow
          label="Proxy Mode"
          description="Route LLM provider and MCP network requests."
          control={
            <View class="w-44">
              <Select
                value={proxyMode()}
                items={[
                  { value: 'system', title: 'System Proxy' },
                  { value: 'none', title: 'Direct (None)' },
                  { value: 'custom', title: 'Custom Proxy' }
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
            label="Custom Proxy URL"
            value={customProxyUrl()}
            placeholder="http://127.0.0.1:7890"
            onChange={(v) => {
              customProxyUrl.set(v)
              markSettingsDirty(true)
            }}
          />
        </If>
      </SettingsSectionCard>

      <SettingsSectionCard title="Command Shell, Uploads & Privacy">
        <Input
          label="Preferred Command Shell Override"
          description="Leave empty to auto-detect platform shell (zsh/bash/pwsh)."
          value={commandShellPath()}
          placeholder="/bin/zsh"
          onChange={(v) => {
            commandShellPath.set(v)
            markSettingsDirty(true)
          }}
        />
        <Slider
          label="Max Attachment Upload Size (MB)"
          showValue
          value={maxUploadSizeMb()}
          min={5}
          max={100}
          step={5}
          onChange={(v) => {
            maxUploadSizeMb.set(v)
            markSettingsDirty(true)
          }}
        />
        <SettingsFieldRow
          label="Diagnostic Logging"
          description="Store sanitized runtime logs locally for troubleshooting."
          control={
            <View class="flex-row items-center gap-2">
              <Switch
                checked={loggingEnabled()}
                onChange={(checked) => {
                  loggingEnabled.set(checked)
                  markSettingsDirty(true)
                }}
              />
              <Button
                variant="outline"
                size="sm"
                icon="folder-open"
                label="Open Logs"
                onPress={() => {
                  if (coreStatus().state === 'ready') {
                    void createConfigClient()
                      .openLoggingFolder()
                      .catch(() => {})
                  }
                }}
              />
            </View>
          }
        />
        <SettingsFieldRow
          label="Anonymous Usage Telemetry"
          description="Disabled by default. Never includes prompts, messages, or API keys."
          control={
            <Switch
              checked={telemetryEnabled()}
              onChange={(checked) => {
                telemetryEnabled.set(checked)
                markSettingsDirty(true)
              }}
            />
          }
        />
        <Text class="text-xs text-muted-foreground">
          Quick access tip: use the system tray or global shortcut (Cmd/Ctrl+Shift+D) instead of the
          retired floating widget.
        </Text>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
