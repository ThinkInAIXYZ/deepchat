import { Scroll, signal, Text, View, type JSX } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { settingsActiveSection, settingsWindowOpen } from '../../stores/app'
import { EmptyState, Icon, type IconName } from '../../ui'
import {
  pendingSectionTarget,
  settingsDirty,
  SettingsLeaveGuard
} from './components/SettingsPrimitives'
import { AboutPage } from './pages/AboutPage'
import { GeneralSettingsPage } from './pages/GeneralSettingsPage'
import { McpSettingsPage } from './pages/McpSettingsPage'
import { PromptsPage } from './pages/PromptsPage'
import { ProvidersPage } from './pages/ProvidersPage'
import { ShortcutsPage } from './pages/ShortcutsPage'

export type AdvancedSettingsRenderer = (sectionId: string) => JSX.Element | null
export const advancedSettingsPageSlot = signal<AdvancedSettingsRenderer | null>(null)

interface NavItem {
  id: string
  label: string
  icon: IconName
  group: 'core' | 'advanced'
}

const SETTINGS_NAV_ITEMS: NavItem[] = [
  { id: 'common', label: 'General & Display', icon: 'settings', group: 'core' },
  { id: 'providers', label: 'Providers & Models', icon: 'cpu', group: 'core' },
  { id: 'prompts', label: 'Prompts', icon: 'sparkles', group: 'core' },
  { id: 'mcp', label: 'MCP Servers', icon: 'puzzle', group: 'core' },
  { id: 'shortcuts', label: 'Shortcuts', icon: 'command', group: 'core' },
  { id: 'memory', label: 'Memory & Health', icon: 'brain', group: 'advanced' },
  { id: 'knowledge', label: 'Knowledge Base', icon: 'book-open', group: 'advanced' },
  { id: 'agents', label: 'Agents & ACP', icon: 'bot', group: 'advanced' },
  { id: 'remote', label: 'Remote Channels', icon: 'globe', group: 'advanced' },
  { id: 'cron', label: 'Scheduled Tasks', icon: 'clock', group: 'advanced' },
  { id: 'notifications', label: 'Hooks & Alerts', icon: 'bell', group: 'advanced' },
  { id: 'data', label: 'Data & Sync', icon: 'database', group: 'advanced' },
  { id: 'ocr', label: 'OCR & Toolchains', icon: 'wrench', group: 'advanced' },
  { id: 'dashboard', label: 'Usage & Debug', icon: 'activity', group: 'advanced' },
  { id: 'about', label: 'About', icon: 'info', group: 'core' }
]

export function SettingsWindow() {
  const requestNavigate = (sectionId: string) => {
    if (sectionId === settingsActiveSection()) return
    if (settingsDirty()) {
      pendingSectionTarget.set(sectionId)
      return
    }
    settingsActiveSection.set(sectionId)
  }

  const renderAdvanced = () => {
    const renderer = advancedSettingsPageSlot()
    return renderer ? renderer(settingsActiveSection()) : null
  }

  return (
    <View testID="settings-window-root" class="flex-1 flex-row bg-background">
      <View class="w-52 border-r border-border bg-sidebar">
        <View class="px-4 py-3 border-b border-sidebar-border">
          <Text class="text-sm font-semibold text-sidebar-foreground">Settings</Text>
        </View>
        <Scroll class="flex-1">
          <View class="p-2 gap-0.5">
            <Each of={SETTINGS_NAV_ITEMS}>
              {(item) => (
                <BaseButton
                  testID={`settings-nav-${item().id}`}
                  selected={settingsActiveSection() === item().id}
                  onPress={() => requestNavigate(item().id)}
                  class="w-full flex-row items-center gap-2 px-2.5 py-2 rounded-lg hover:bg-sidebar-accent selected:bg-sidebar-accent"
                >
                  <Icon name={item().icon} size={14} />
                  <Text class="text-xs font-medium text-sidebar-foreground truncate">
                    {item().label}
                  </Text>
                </BaseButton>
              )}
            </Each>
          </View>
        </Scroll>
      </View>

      <View class="flex-1 bg-background">
        <If when={settingsActiveSection() === 'common'}>
          <GeneralSettingsPage />
        </If>
        <If when={settingsActiveSection() === 'providers'}>
          <ProvidersPage />
        </If>
        <If when={settingsActiveSection() === 'prompts'}>
          <PromptsPage />
        </If>
        <If when={settingsActiveSection() === 'mcp'}>
          <McpSettingsPage />
        </If>
        <If when={settingsActiveSection() === 'shortcuts'}>
          <ShortcutsPage />
        </If>
        <If when={settingsActiveSection() === 'about'}>
          <AboutPage />
        </If>
        <If
          when={
            !['common', 'providers', 'prompts', 'mcp', 'shortcuts', 'about'].includes(
              settingsActiveSection()
            )
          }
        >
          <If when={renderAdvanced()}>{(el) => el()}</If>
          <If when={!renderAdvanced()}>
            <EmptyState
              icon="settings"
              title="Advanced Settings"
              description="This section loads automatically when M08 advanced settings module is registered."
            />
          </If>
        </If>
      </View>

      <SettingsLeaveGuard
        onConfirmNavigate={(target) => settingsActiveSection.set(target)}
        onConfirmCloseWindow={() => settingsWindowOpen.set(false)}
      />
    </View>
  )
}
