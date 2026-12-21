import { Scroll, signal, Text, token, View, type JSX } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { settingsActiveSection, settingsWindowOpen } from '../../stores/app'
import { EmptyState, Icon, Input, tr, type IconName } from '../../ui'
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
  titleKey: string
  icon: IconName
  keywords: string[]
}

interface NavGroup {
  key: string
  titleKey: string
  items: NavItem[]
}

const SETTINGS_NAV_GROUPS: NavGroup[] = [
  {
    key: 'setup',
    titleKey: 'settings.controlCenter.groups.setup',
    items: [
      {
        id: 'common',
        titleKey: 'routes.settings-common',
        icon: 'settings',
        keywords: [
          'general',
          'common',
          'display',
          'theme',
          'language',
          '通用',
          '显示',
          '主题',
          '语言'
        ]
      },
      {
        id: 'shortcuts',
        titleKey: 'routes.settings-shortcut',
        icon: 'command',
        keywords: ['shortcut', 'hotkey', '快捷键']
      }
    ]
  },
  {
    key: 'models',
    titleKey: 'settings.controlCenter.groups.models',
    items: [
      {
        id: 'providers',
        titleKey: 'routes.settings-provider',
        icon: 'cpu',
        keywords: ['provider', 'model', 'llm', 'openai', '服务商', '模型']
      },
      {
        id: 'agents',
        titleKey: 'routes.settings-deepchat-agents',
        icon: 'bot',
        keywords: ['agent', 'deepchat', '智能体']
      },
      {
        id: 'acp',
        titleKey: 'routes.settings-acp',
        icon: 'shield-check',
        keywords: ['acp', 'agent client protocol', 'cli']
      },
      {
        id: 'dashboard',
        titleKey: 'routes.settings-dashboard',
        icon: 'activity',
        keywords: ['dashboard', 'usage', 'debug', '看板', '用量']
      }
    ]
  },
  {
    key: 'tools',
    titleKey: 'settings.controlCenter.groups.tools',
    items: [
      {
        id: 'mcp',
        titleKey: 'routes.settings-mcp',
        icon: 'puzzle',
        keywords: ['mcp', 'server', '工具']
      },
      {
        id: 'ocr',
        titleKey: 'routes.settings-ocr',
        icon: 'wrench',
        keywords: ['ocr', 'toolchain', '文字识别', '工具链']
      },
      {
        id: 'remote',
        titleKey: 'routes.settings-remote',
        icon: 'globe',
        keywords: ['remote', 'telegram', 'feishu', '远程']
      },
      {
        id: 'cron',
        titleKey: 'routes.settings-scheduled-tasks',
        icon: 'clock',
        keywords: ['cron', 'schedule', '定时任务']
      },
      {
        id: 'notifications',
        titleKey: 'routes.settings-notifications-hooks',
        icon: 'bell',
        keywords: ['hooks', 'notification', '通知']
      }
    ]
  },
  {
    key: 'knowledge',
    titleKey: 'settings.controlCenter.groups.knowledge',
    items: [
      {
        id: 'prompts',
        titleKey: 'routes.settings-prompt',
        icon: 'sparkles',
        keywords: ['prompt', 'system', '提示词']
      },
      {
        id: 'memory',
        titleKey: 'routes.settings-memory',
        icon: 'brain',
        keywords: ['memory', '记忆']
      },
      {
        id: 'knowledge',
        titleKey: 'routes.settings-knowledge-base',
        icon: 'book-open',
        keywords: ['knowledge', 'rag', '知识库']
      }
    ]
  },
  {
    key: 'system',
    titleKey: 'settings.controlCenter.groups.system',
    items: [
      {
        id: 'data',
        titleKey: 'routes.settings-database',
        icon: 'database',
        keywords: ['data', 'sync', 'backup', '数据', '同步']
      },
      {
        id: 'about',
        titleKey: 'routes.settings-about',
        icon: 'info',
        keywords: ['about', 'version', 'update', '关于', '更新']
      }
    ]
  }
]

/**
 * Settings window matching DeepChat's `src/renderer/settings/App.vue` 1:1:
 * borderless top drag strip on `bg-sidebar`, grouped searchable navigation with elevated
 * active white card, and inset rounded white content panel.
 */
export function SettingsWindow() {
  const navQuery = signal('')

  const requestNavigate = (sectionId: string) => {
    if (sectionId === settingsActiveSection()) return
    if (settingsDirty()) {
      pendingSectionTarget.set(sectionId)
      return
    }
    settingsActiveSection.set(sectionId)
  }

  const filteredGroups = () => {
    const q = navQuery().trim().toLowerCase()
    if (!q) return SETTINGS_NAV_GROUPS
    return SETTINGS_NAV_GROUPS.map((group) => ({
      ...group,
      items: group.items.filter(
        (item) =>
          tr(item.titleKey).toLowerCase().includes(q) ||
          item.keywords.some((kw) => kw.toLowerCase().includes(q))
      )
    })).filter((group) => group.items.length > 0)
  }

  const renderAdvanced = () => {
    const renderer = advancedSettingsPageSlot()
    return renderer ? renderer(settingsActiveSection()) : null
  }

  return (
    <View testID="settings-window-root" class="flex-1 bg-sidebar">
      <View class="h-9 w-full bg-sidebar" />

      <View class="flex-1 flex-row pb-2 pr-2">
        <View class="w-56 bg-sidebar">
          <View class="px-3 pb-2.5 pt-0.5 gap-2">
            <BaseButton
              testID="settings-return-chat-btn"
              onPress={() => settingsWindowOpen.set(false)}
              class="h-8 w-full flex-row items-center gap-2 px-2 rounded-md hover:bg-sidebar-accent"
            >
              <Icon name="arrow-left" size={15} color={token('muted-foreground')} />
              <Text class="text-sm text-muted-foreground">
                {tr('settings.common.returnToChat')}
              </Text>
            </BaseButton>

            <Input
              testID="settings-nav-search"
              value={navQuery()}
              placeholder={tr('settings.common.navigationSearch')}
              onChange={(v) => navQuery.set(v)}
            />
          </View>

          <Scroll class="flex-1 px-3">
            <View class="pb-3 gap-4">
              <Each of={filteredGroups()}>
                {(group) => (
                  <View class="gap-1">
                    <Text class="px-2.5 text-xs font-medium text-muted-foreground">
                      {tr(group().titleKey)}
                    </Text>
                    <View class="gap-0.5">
                      <Each of={group().items}>
                        {(item) => {
                          const isActive = () => settingsActiveSection() === item().id
                          return (
                            <BaseButton
                              testID={`settings-nav-${item().id}`}
                              selected={isActive()}
                              onPress={() => requestNavigate(item().id)}
                              class={
                                isActive()
                                  ? 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-md border border-sidebar-border bg-card'
                                  : 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-md border border-transparent hover:bg-sidebar-accent'
                              }
                            >
                              <Icon
                                name={item().icon}
                                size={15}
                                color={isActive() ? token('foreground') : token('muted-foreground')}
                              />
                              <Text
                                class={
                                  isActive()
                                    ? 'text-sm font-medium text-foreground flex-1 truncate'
                                    : 'text-sm text-sidebar-foreground flex-1 truncate'
                                }
                              >
                                {tr(item().titleKey)}
                              </Text>
                            </BaseButton>
                          )
                        }}
                      </Each>
                    </View>
                  </View>
                )}
              </Each>

              <If when={filteredGroups().length === 0}>
                <Text class="px-2.5 py-4 text-xs text-muted-foreground">
                  {tr('settings.common.navigationSearchEmpty')}
                </Text>
              </If>
            </View>
          </Scroll>
        </View>

        <View class="flex-1 rounded-xl border border-border bg-background overflow-hidden">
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
            <View class="flex-1">
              {renderAdvanced() ?? (
                <EmptyState icon="settings" title={tr('routes.settings')} description="" />
              )}
            </View>
          </If>
        </View>
      </View>

      <SettingsLeaveGuard
        onConfirmNavigate={(target) => settingsActiveSection.set(target)}
        onConfirmCloseWindow={() => settingsWindowOpen.set(false)}
      />
    </View>
  )
}
