import { cleanup, effect, Scroll, signal, Text, token, View, type JSX, type ViewRef } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import { currentWindow } from 'nsh/desktop'
import {
  nativeFloatingCanvasStyle,
  nativeMaterialEnabled,
  nativeSidebarActiveItemStyle,
  settingsActiveSection,
  settingsWindowOpen
} from '../../stores/app'
import { EmptyState, Icon, Input, tr, type IconName } from '../../ui'
import {
  hasUnsavedSettingsChanges,
  pendingSectionTarget,
  requestCloseSettingsWindow,
  settingsDirty,
  SettingsLeaveGuard
} from './components/SettingsPrimitives'
import { AboutPage } from './pages/AboutPage'
import { EnvironmentsPage } from './pages/EnvironmentsPage'
import { GeneralSettingsPage } from './pages/GeneralSettingsPage'
import { McpSettingsPage } from './pages/McpSettingsPage'
import { PromptsPage } from './pages/PromptsPage'
import { ProvidersPage } from './pages/ProvidersPage'
import {
  getSettingsSectionTitleKeys,
  matchesSettingsSearchQuery,
  mergeSettingsSectionKeywords,
  SettingsOverviewPage
} from './pages/SettingsOverviewPage'
import { ShortcutsPage } from './pages/ShortcutsPage'

export { hasUnsavedSettingsChanges, requestCloseSettingsWindow }

export type AdvancedSettingsRenderer = (sectionId: string) => JSX.Element | null
export const advancedSettingsPageSlot = signal<AdvancedSettingsRenderer | null>(null)

interface NavItem {
  id: string
  titleKey: string
  titleKeys: string[]
  icon: IconName
  keywords: string[]
}

interface NavGroup {
  key: string
  titleKey: string
  items: NavItem[]
}

function buildNavItem(
  id: string,
  titleKey: string,
  icon: IconName,
  extraKeywords: readonly string[] = []
): NavItem {
  return {
    id,
    titleKey,
    titleKeys: getSettingsSectionTitleKeys(id, titleKey),
    icon,
    keywords: mergeSettingsSectionKeywords(id, extraKeywords)
  }
}

const SETTINGS_NAV_GROUPS: NavGroup[] = [
  {
    key: 'overview',
    titleKey: 'settings.controlCenter.groups.overview',
    items: [
      buildNavItem('overview', 'routes.settings-overview', 'layout-dashboard', [
        'overview',
        'home',
        'summary',
        'control center',
        '概览',
        '总览',
        '控制台',
        '设置中心'
      ])
    ]
  },
  {
    key: 'setup',
    titleKey: 'settings.controlCenter.groups.setup',
    items: [
      buildNavItem('common', 'routes.settings-common', 'settings', [
        'language',
        'privacy',
        'shell',
        '语言',
        '隐私'
      ]),
      buildNavItem('environments', 'routes.settings-environments', 'folder-open', [
        'directory',
        '项目'
      ]),
      buildNavItem('shortcuts', 'routes.settings-shortcut', 'command', ['keyboard'])
    ]
  },
  {
    key: 'models',
    titleKey: 'settings.controlCenter.groups.models',
    items: [
      buildNavItem('providers', 'routes.settings-provider', 'cpu', ['api key']),
      buildNavItem('agents', 'routes.settings-deepchat-agents', 'bot'),
      buildNavItem('acp', 'routes.settings-acp', 'shield-check', ['cli']),
      buildNavItem('dashboard', 'routes.settings-dashboard', 'activity', ['看板', '数据看板'])
    ]
  },
  {
    key: 'tools',
    titleKey: 'settings.controlCenter.groups.tools',
    items: [
      buildNavItem('mcp', 'routes.settings-mcp', 'puzzle'),
      buildNavItem('ocr', 'routes.settings-ocr', 'wrench', ['toolchains']),
      buildNavItem('remote', 'routes.settings-remote', 'globe'),
      buildNavItem('cron', 'routes.settings-scheduled-tasks', 'clock'),
      buildNavItem('notifications', 'routes.settings-notifications-hooks', 'bell', [
        'hooks',
        '钩子'
      ])
    ]
  },
  {
    key: 'knowledge',
    titleKey: 'settings.controlCenter.groups.knowledge',
    items: [
      buildNavItem('prompts', 'routes.settings-prompt', 'sparkles', ['system']),
      buildNavItem('memory', 'routes.settings-memory', 'brain'),
      buildNavItem('knowledge', 'routes.settings-knowledge-base', 'book-open')
    ]
  },
  {
    key: 'system',
    titleKey: 'settings.controlCenter.groups.system',
    items: [
      buildNavItem('data', 'routes.settings-database', 'database', ['sync', '同步']),
      buildNavItem('about', 'routes.settings-about', 'info', ['update', '更新'])
    ]
  }
]

const CORE_SECTIONS = new Set([
  'overview',
  'common',
  'environments',
  'providers',
  'prompts',
  'mcp',
  'shortcuts',
  'about'
])

/**
 * Settings window matching DeepChat's `src/renderer/settings/App.vue` 1:1:
 * skip-to-content keyboard entry, borderless top drag strip on `bg-sidebar`,
 * grouped searchable navigation with elevated active card, and inset rounded content panel.
 */
export function SettingsWindow() {
  const navQuery = signal('')
  let navAnchorRef: ViewRef | null = null
  let mainContentAnchorRef: ViewRef | null = null

  // Guard native window close button / Cmd+W when unsaved settings changes exist (G01)
  let offClosePress: (() => void) | null = null
  effect(() => {
    const dirty = settingsDirty()
    const isOpen = settingsWindowOpen()
    if (!isOpen) return
    try {
      const win = currentWindow()
      if (win && win.id === 'settings') {
        win.set({ closeOnPress: !dirty })
        if (!offClosePress) {
          offClosePress = win.on('closePress', () => {
            requestCloseSettingsWindow()
          })
        }
      }
    } catch {
      // ignore outside native desktop window context
    }
  })
  cleanup(() => {
    offClosePress?.()
    offClosePress = null
  })

  const requestNavigate = (sectionId: string) => {
    if (sectionId === settingsActiveSection()) return
    if (settingsDirty()) {
      pendingSectionTarget.set(sectionId)
      return
    }
    settingsActiveSection.set(sectionId)
  }

  const filteredGroups = () => {
    const q = navQuery().trim()
    if (!q) return SETTINGS_NAV_GROUPS
    return SETTINGS_NAV_GROUPS.map((group) => ({
      ...group,
      items: group.items.filter((item) =>
        matchesSettingsSearchQuery(
          q,
          item.titleKeys.map((titleKey) => tr(titleKey)),
          item.keywords
        )
      )
    })).filter((group) => group.items.length > 0)
  }

  const renderAdvanced = () => {
    const renderer = advancedSettingsPageSlot()
    return renderer ? renderer(settingsActiveSection()) : null
  }

  return (
    <View
      testID="settings-window-root"
      class={nativeMaterialEnabled() ? 'flex-1' : 'flex-1 bg-sidebar'}
      style={nativeMaterialEnabled() ? { backgroundColor: 'transparent' } : undefined}
    >
      <View
        class={
          nativeMaterialEnabled()
            ? 'h-9 w-full flex-row items-center justify-end px-3'
            : 'h-9 w-full bg-sidebar flex-row items-center justify-end px-3'
        }
        style={nativeMaterialEnabled() ? { backgroundColor: 'transparent' } : undefined}
      >
        <BaseButton
          testID="settings-skip-to-content"
          accessibilityLabel={tr('common.skipToContent')}
          onPress={() => mainContentAnchorRef?.focus()}
          class="px-2 py-0.5 rounded text-xs opacity-0 focus:opacity-100 focus:bg-card focus:border focus:border-ring"
        >
          <Text class="text-xs font-medium text-foreground">{tr('common.skipToContent')}</Text>
        </BaseButton>
      </View>

      <View class="flex-1 flex-row pb-2 pr-2">
        <View
          testID="settings-navigation"
          class={nativeMaterialEnabled() ? 'w-56' : 'w-56 bg-sidebar'}
          style={nativeMaterialEnabled() ? { backgroundColor: 'transparent' } : undefined}
        >
          <View class="px-3 pb-2.5 pt-0.5 gap-2">
            <BaseButton
              ref={(node) => {
                navAnchorRef = node
              }}
              testID="settings-return-chat-btn"
              onPress={() => requestCloseSettingsWindow()}
              class="h-8 w-full flex-row items-center gap-2 px-2 rounded-md hover:bg-sidebar-accent focus:border focus:border-ring"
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
                                  ? nativeMaterialEnabled()
                                    ? 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-lg border'
                                    : 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-md border border-sidebar-border bg-card'
                                  : 'w-full flex-row items-center gap-2 px-2.5 py-2 rounded-lg border border-transparent hover:bg-sidebar-accent/70'
                              }
                              style={
                                isActive()
                                  ? nativeSidebarActiveItemStyle()
                                  : { borderCurve: 'continuous' as const }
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

        <View
          testID="settings-main-content"
          class="flex-1 rounded-xl border border-border bg-background overflow-hidden"
          style={nativeFloatingCanvasStyle()}
        >
          <BaseButton
            ref={(node) => {
              mainContentAnchorRef = node
            }}
            testID="settings-main-focus-anchor"
            accessibilityLabel={tr('routes.settings')}
            onPress={() => navAnchorRef?.focus()}
            class="h-0.5 w-full opacity-0 focus:h-7 focus:opacity-100 focus:px-3 focus:bg-muted focus:border-b focus:border-border flex-row items-center gap-1.5"
          >
            <Icon name="arrow-left" size={13} color={token('muted-foreground')} />
            <Text class="text-xs text-muted-foreground">{tr('routes.settings')}</Text>
          </BaseButton>

          <If when={settingsActiveSection() === 'overview'}>
            <SettingsOverviewPage onNavigate={requestNavigate} />
          </If>
          <If when={settingsActiveSection() === 'common'}>
            <GeneralSettingsPage />
          </If>
          <If when={settingsActiveSection() === 'environments'}>
            <EnvironmentsPage />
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
          <If when={!CORE_SECTIONS.has(settingsActiveSection())}>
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
