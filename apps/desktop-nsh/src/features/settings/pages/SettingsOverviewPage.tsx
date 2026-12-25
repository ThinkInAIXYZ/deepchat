import { effect, signal, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { SettingsActivityRecord } from '@shared/contracts/routes'
import { SETTINGS_NAVIGATION_ITEMS, type SettingsNavigationItem } from '@shared/settingsNavigation'
import {
  coreStatus,
  createConfigClient,
  createMcpClient,
  createProviderClient,
  createSettingsClient
} from '../../../api'
import { currentLocale, privacyModeEnabled } from '../../../stores/app'
import { availableModels, enabledProviders } from '../../../stores/modelCatalogStore'
import {
  basenameOfPath,
  defaultProjectPath,
  enabledAgents,
  environments
} from '../../../stores/projectStore'
import { Badge, Button, EmptyState, Icon, Input, tr, type IconName } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

export interface SettingsOverviewPageProps {
  onNavigate: (sectionId: string) => void
}

interface OverviewSearchItem {
  id: string
  titleKey: string
  titleKeys: string[]
  icon: IconName
  keywords: string[]
}

export const SETTINGS_ROUTE_TO_SECTION: Record<string, string> = {
  'settings-overview': 'overview',
  'settings-common': 'common',
  'settings-display': 'common',
  'settings-environments': 'environments',
  'settings-shortcut': 'shortcuts',
  'settings-provider': 'providers',
  'settings-deepchat-agents': 'agents',
  'settings-acp': 'acp',
  'settings-dashboard': 'dashboard',
  'settings-mcp': 'mcp',
  'settings-ocr': 'ocr',
  'settings-toolchains': 'ocr',
  'settings-remote': 'remote',
  'settings-scheduled-tasks': 'cron',
  'settings-notifications-hooks': 'notifications',
  'settings-prompt': 'prompts',
  'settings-memory': 'memory',
  'settings-knowledge-base': 'knowledge',
  'settings-database': 'data',
  'settings-about': 'about'
}

const SKIPPED_SHARED_ROUTES = new Set<SettingsNavigationItem['routeName']>([
  'settings-overview',
  'settings-plugins'
])

const SHARED_KEYWORDS_BY_SECTION = new Map<string, string[]>()
const SHARED_TITLE_KEYS_BY_SECTION = new Map<string, string[]>()

for (const item of SETTINGS_NAVIGATION_ITEMS) {
  if (item.developmentOnly || SKIPPED_SHARED_ROUTES.has(item.routeName)) continue
  const sectionId = SETTINGS_ROUTE_TO_SECTION[item.routeName]
  if (!sectionId) continue

  const existingKeywords = SHARED_KEYWORDS_BY_SECTION.get(sectionId) ?? []
  for (const kw of item.keywords) {
    const trimmed = kw.trim()
    if (trimmed && !existingKeywords.some((k) => k.toLowerCase() === trimmed.toLowerCase())) {
      existingKeywords.push(trimmed)
    }
  }
  SHARED_KEYWORDS_BY_SECTION.set(sectionId, existingKeywords)

  const existingTitleKeys = SHARED_TITLE_KEYS_BY_SECTION.get(sectionId) ?? []
  if (!existingTitleKeys.includes(item.titleKey)) {
    existingTitleKeys.push(item.titleKey)
  }
  SHARED_TITLE_KEYS_BY_SECTION.set(sectionId, existingTitleKeys)
}

export function mergeSettingsSectionKeywords(
  sectionId: string,
  extraKeywords: readonly string[] = []
): string[] {
  const merged: string[] = []
  const appendUnique = (list: readonly string[]) => {
    for (const kw of list) {
      const trimmed = kw.trim()
      if (trimmed && !merged.some((k) => k.toLowerCase() === trimmed.toLowerCase())) {
        merged.push(trimmed)
      }
    }
  }
  appendUnique(SHARED_KEYWORDS_BY_SECTION.get(sectionId) ?? [])
  appendUnique(extraKeywords)
  return merged
}

export function getSettingsSectionTitleKeys(sectionId: string, primaryTitleKey: string): string[] {
  const keys = [primaryTitleKey]
  for (const titleKey of SHARED_TITLE_KEYS_BY_SECTION.get(sectionId) ?? []) {
    if (!keys.includes(titleKey)) {
      keys.push(titleKey)
    }
  }
  return keys
}

export function matchesSettingsSearchQuery(
  rawQuery: string,
  titles: readonly string[],
  keywords: readonly string[]
): boolean {
  const normalized = rawQuery.trim().toLowerCase()
  if (!normalized) return false

  const haystacks = [
    ...titles.map((title) => title.toLowerCase()),
    ...keywords.map((kw) => kw.toLowerCase())
  ]

  if (haystacks.some((entry) => entry.includes(normalized))) {
    return true
  }

  const tokens = normalized.split(/\s+/).filter(Boolean)
  if (tokens.length <= 1) return false
  return tokens.every((tok) => haystacks.some((entry) => entry.includes(tok)))
}

function buildOverviewSearchItem(
  id: string,
  titleKey: string,
  icon: IconName,
  extraKeywords: readonly string[] = []
): OverviewSearchItem {
  return {
    id,
    titleKey,
    titleKeys: getSettingsSectionTitleKeys(id, titleKey),
    icon,
    keywords: mergeSettingsSectionKeywords(id, extraKeywords)
  }
}

const OVERVIEW_SEARCH_ITEMS: OverviewSearchItem[] = [
  buildOverviewSearchItem('common', 'routes.settings-common', 'settings', [
    'language',
    'privacy',
    'shell',
    '语言',
    '隐私'
  ]),
  buildOverviewSearchItem('environments', 'routes.settings-environments', 'folder-open', [
    'directory',
    '项目'
  ]),
  buildOverviewSearchItem('shortcuts', 'routes.settings-shortcut', 'command', ['keyboard']),
  buildOverviewSearchItem('providers', 'routes.settings-provider', 'cpu', ['api key']),
  buildOverviewSearchItem('agents', 'routes.settings-deepchat-agents', 'bot'),
  buildOverviewSearchItem('acp', 'routes.settings-acp', 'shield-check', ['cli']),
  buildOverviewSearchItem('dashboard', 'routes.settings-dashboard', 'activity', [
    '看板',
    '数据看板'
  ]),
  buildOverviewSearchItem('mcp', 'routes.settings-mcp', 'puzzle'),
  buildOverviewSearchItem('ocr', 'routes.settings-ocr', 'wrench', ['toolchains']),
  buildOverviewSearchItem('remote', 'routes.settings-remote', 'globe'),
  buildOverviewSearchItem('cron', 'routes.settings-scheduled-tasks', 'clock'),
  buildOverviewSearchItem('notifications', 'routes.settings-notifications-hooks', 'bell', [
    'hooks',
    '钩子'
  ]),
  buildOverviewSearchItem('prompts', 'routes.settings-prompt', 'sparkles', ['system']),
  buildOverviewSearchItem('memory', 'routes.settings-memory', 'brain'),
  buildOverviewSearchItem('knowledge', 'routes.settings-knowledge-base', 'book-open'),
  buildOverviewSearchItem('data', 'routes.settings-database', 'database', ['sync', '同步']),
  buildOverviewSearchItem('about', 'routes.settings-about', 'info', ['update', '更新'])
]

const ACTIVITY_CATEGORY_KEYS: Record<SettingsActivityRecord['category'], string> = {
  provider: 'routes.settings-provider',
  model: 'settings.controlCenter.groups.models',
  mcp: 'settings.controlCenter.overview.mcp',
  privacy: 'settings.common.privacyMode',
  appearance: 'routes.settings-display',
  agent: 'routes.settings-deepchat-agents',
  knowledge: 'settings.controlCenter.groups.knowledge',
  prompt: 'routes.settings-prompt',
  shortcut: 'routes.settings-shortcut',
  data: 'routes.settings-database',
  system: 'settings.controlCenter.groups.system'
}

function formatActivityTime(timestamp: number, locale: string): string {
  try {
    return new Intl.DateTimeFormat(locale === 'system' ? undefined : locale, {
      dateStyle: 'medium',
      timeStyle: 'short'
    }).format(new Date(timestamp))
  } catch {
    return new Date(timestamp).toLocaleString()
  }
}

function stringifyActivityParams(
  params: Record<string, string | number | boolean> | undefined
): Record<string, string | number> | undefined {
  if (!params) return undefined
  const out: Record<string, string | number> = {}
  for (const [k, v] of Object.entries(params)) {
    out[k] = typeof v === 'boolean' ? String(v) : v
  }
  return out
}

export function SettingsOverviewPage(props: SettingsOverviewPageProps) {
  const searchQuery = signal('')
  const loading = signal(false)
  const activities = signal<SettingsActivityRecord[]>([])
  const mcpEnabled = signal(false)
  const mcpRunningCount = signal(0)
  const syncEnabled = signal(false)
  const hasConfiguredApiKey = signal(false)

  const refreshOverview = async () => {
    if (coreStatus().state !== 'ready') {
      activities.set([])
      return
    }
    loading.set(true)
    try {
      const [actRes, mcpEnabledRes, mcpClientsRes, syncRes, providersRes] =
        await Promise.allSettled([
          createSettingsClient().listRecentActivity(50),
          createMcpClient().getMcpEnabled(),
          createMcpClient().getMcpClients(),
          createConfigClient().getSyncEnabled(),
          createProviderClient().getProviders()
        ])
      if (actRes.status === 'fulfilled' && Array.isArray(actRes.value)) {
        activities.set(actRes.value)
      }
      if (mcpEnabledRes.status === 'fulfilled') {
        mcpEnabled.set(Boolean(mcpEnabledRes.value))
      }
      if (mcpClientsRes.status === 'fulfilled' && Array.isArray(mcpClientsRes.value)) {
        mcpRunningCount.set(
          mcpClientsRes.value.filter((c) => Boolean((c as { isRunning?: boolean }).isRunning))
            .length
        )
      }
      if (syncRes.status === 'fulfilled') {
        syncEnabled.set(Boolean(syncRes.value))
      }
      if (providersRes.status === 'fulfilled' && Array.isArray(providersRes.value)) {
        hasConfiguredApiKey.set(
          providersRes.value.some((p) => p.id !== 'acp' && Boolean(p.apiKey?.trim()))
        )
      }
    } finally {
      loading.set(false)
    }
  }

  let hydrated = false
  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refreshOverview())
    } else if (!ready) {
      hydrated = false
    }
  })

  const searchResults = () => {
    const q = searchQuery().trim()
    if (!q) return []
    return OVERVIEW_SEARCH_ITEMS.filter((item) =>
      matchesSettingsSearchQuery(
        q,
        item.titleKeys.map((titleKey) => tr(titleKey)),
        item.keywords
      )
    ).slice(0, 8)
  }

  const hasEmptySearchResults = () => Boolean(searchQuery().trim()) && searchResults().length === 0

  const deepchatAgentsCount = () =>
    enabledAgents().filter((agent) => agent.type === 'deepchat').length

  const quickTasks = () => [
    {
      key: 'api-key',
      label: tr('settings.controlCenter.quickStart.addApiKeyDesc'),
      section: 'providers',
      icon: 'key' as IconName,
      done: hasConfiguredApiKey()
    },
    {
      key: 'enable-model',
      label: tr('settings.controlCenter.quickStart.enableModelDesc'),
      section: 'providers',
      icon: 'cpu' as IconName,
      done: availableModels().length > 0
    },
    {
      key: 'environments',
      label: tr('settings.environments.default.title'),
      section: 'environments',
      icon: 'folder-open' as IconName,
      done: Boolean(defaultProjectPath())
    },
    {
      key: 'backup',
      label: tr('settings.controlCenter.quickStart.backupNowDesc'),
      section: 'data',
      icon: 'database' as IconName,
      done: syncEnabled()
    }
  ]

  return (
    <SettingsPageShell
      testID="settings-overview-page"
      title={tr('routes.settings-overview')}
      description={tr('settings.controlCenter.overview.description')}
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label={tr('settings.environments.actions.refresh')}
          loading={loading()}
          onPress={() => void refreshOverview()}
        />
      }
    >
      <Input
        testID="settings-overview-search"
        value={searchQuery()}
        placeholder={tr('settings.controlCenter.overview.searchPlaceholder')}
        onChange={(v) => searchQuery.set(v)}
        onSubmit={() => {
          const first = searchResults()[0]
          if (first) props.onNavigate(first.id)
        }}
      />

      <If when={searchResults().length > 0}>
        <View testID="settings-overview-search-results" class="flex-row flex-wrap gap-2">
          <Each of={searchResults()}>
            {(item) => (
              <Button
                testID={`settings-overview-result-${item().id}`}
                variant="outline"
                size="sm"
                icon={item().icon}
                label={tr(item().titleKey)}
                onPress={() => props.onNavigate(item().id)}
              />
            )}
          </Each>
        </View>
      </If>

      <If when={hasEmptySearchResults()}>
        <Text testID="settings-overview-search-empty" class="text-xs text-muted-foreground px-1">
          {tr('settings.common.navigationSearchEmpty')}
        </Text>
      </If>

      <View class="flex-row flex-wrap gap-3">
        <BaseButton
          testID="overview-card-providers"
          onPress={() => props.onNavigate('providers')}
          class="flex-1 min-w-52 rounded-xl border border-border bg-card p-4 gap-1.5 hover:bg-accent/40"
        >
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground">{tr('routes.settings-provider')}</Text>
            <Icon name="cpu" size={15} color={token('muted-foreground')} />
          </View>
          <Text class="text-base font-semibold text-foreground">
            {tr('settings.controlCenter.overview.enabledCount', {
              count: enabledProviders().length
            })}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.controlCenter.overview.providersDescription')}
          </Text>
        </BaseButton>

        <BaseButton
          testID="overview-card-agents"
          onPress={() => props.onNavigate('agents')}
          class="flex-1 min-w-52 rounded-xl border border-border bg-card p-4 gap-1.5 hover:bg-accent/40"
        >
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground">
              {tr('routes.settings-deepchat-agents')}
            </Text>
            <Icon name="bot" size={15} color={token('muted-foreground')} />
          </View>
          <Text class="text-base font-semibold text-foreground">
            {tr('settings.controlCenter.overview.enabledAgentCount', {
              count: deepchatAgentsCount()
            })}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.controlCenter.overview.deepchatAgentsDescription')}
          </Text>
        </BaseButton>

        <BaseButton
          testID="overview-card-environments"
          onPress={() => props.onNavigate('environments')}
          class="flex-1 min-w-52 rounded-xl border border-border bg-card p-4 gap-1.5 hover:bg-accent/40"
        >
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground">{tr('routes.settings-environments')}</Text>
            <Icon name="folder-open" size={15} color={token('muted-foreground')} />
          </View>
          <Text class="text-base font-semibold text-foreground">
            {defaultProjectPath()
              ? basenameOfPath(defaultProjectPath()!)
              : tr('settings.environments.tabs.active', { count: environments().length })}
          </Text>
          <Text class="text-xs text-muted-foreground truncate">
            {defaultProjectPath() || tr('settings.environments.default.empty')}
          </Text>
        </BaseButton>

        <BaseButton
          testID="overview-card-mcp"
          onPress={() => props.onNavigate('mcp')}
          class="flex-1 min-w-52 rounded-xl border border-border bg-card p-4 gap-1.5 hover:bg-accent/40"
        >
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground">
              {tr('settings.controlCenter.overview.mcp')}
            </Text>
            <Icon name="puzzle" size={15} color={token('muted-foreground')} />
          </View>
          <Text class="text-base font-semibold text-foreground">
            {mcpEnabled()
              ? tr('settings.controlCenter.overview.runningCount', { count: mcpRunningCount() })
              : tr('settings.controlCenter.overview.mcpOff')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {mcpEnabled()
              ? tr('settings.controlCenter.overview.mcpOn')
              : tr('settings.controlCenter.quickStart.startMcpDesc')}
          </Text>
        </BaseButton>

        <BaseButton
          testID="overview-card-privacy"
          onPress={() => props.onNavigate('common')}
          class="flex-1 min-w-52 rounded-xl border border-border bg-card p-4 gap-1.5 hover:bg-accent/40"
        >
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground">{tr('settings.common.privacyMode')}</Text>
            <Icon name="shield" size={15} color={token('muted-foreground')} />
          </View>
          <Text class="text-base font-semibold text-foreground">
            {privacyModeEnabled() ? tr('common.enabled') : tr('common.disabled')}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {syncEnabled()
              ? tr('settings.controlCenter.overview.syncOn')
              : tr('settings.controlCenter.overview.syncOff')}
          </Text>
        </BaseButton>

        <BaseButton
          testID="overview-card-dashboard"
          onPress={() => props.onNavigate('dashboard')}
          class="flex-1 min-w-52 rounded-xl border border-border bg-card p-4 gap-1.5 hover:bg-accent/40"
        >
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-xs text-muted-foreground">{tr('routes.settings-dashboard')}</Text>
            <Icon name="activity" size={15} color={token('muted-foreground')} />
          </View>
          <Text class="text-base font-semibold text-foreground">
            {tr('settings.data.providerImport.modelsImported', {
              count: availableModels().length
            })}
          </Text>
          <Text class="text-xs text-muted-foreground">{tr('routes.settings-dashboard')}</Text>
        </BaseButton>
      </View>

      <SettingsSectionCard title={tr('settings.controlCenter.groups.setup')}>
        <View class="gap-1.5">
          <Each of={quickTasks()}>
            {(task) => (
              <BaseButton
                onPress={() => props.onNavigate(task().section)}
                class="w-full flex-row items-center justify-between gap-2 px-3 py-2 rounded-lg bg-muted/50 hover:bg-muted"
              >
                <View class="flex-row items-center gap-2 flex-1 min-w-0">
                  <Icon
                    name={task().done ? 'check-circle-2' : task().icon}
                    size={15}
                    color={task().done ? token('success') : token('muted-foreground')}
                  />
                  <Text class="text-xs text-foreground truncate">{task().label}</Text>
                </View>
                <Icon name="chevron-right" size={14} color={token('muted-foreground')} />
              </BaseButton>
            )}
          </Each>
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard
        title={tr('settings.controlCenter.activity.title')}
        description={tr('settings.controlCenter.activity.description')}
      >
        <If when={activities().length === 0}>
          <EmptyState
            icon="history"
            title={tr('settings.controlCenter.activity.empty')}
            description={tr('settings.controlCenter.activity.emptyDescription')}
          />
        </If>
        <If when={activities().length > 0}>
          <View class="gap-1.5">
            <Each of={activities()}>
              {(act) => {
                const targetSection = () =>
                  act().routeName ? (SETTINGS_ROUTE_TO_SECTION[act().routeName!] ?? null) : null
                return (
                  <BaseButton
                    onPress={() => {
                      const sec = targetSection()
                      if (sec) props.onNavigate(sec)
                    }}
                    class="w-full flex-row items-center justify-between gap-3 px-3 py-2 rounded-lg border border-border/60 hover:bg-accent/40"
                  >
                    <View class="flex-1 min-w-0 gap-0.5">
                      <View class="flex-row items-center gap-2">
                        <Badge
                          label={tr(ACTIVITY_CATEGORY_KEYS[act().category])}
                          variant="outline"
                        />
                        <Text class="text-xs text-muted-foreground">
                          {formatActivityTime(act().createdAt, currentLocale())}
                        </Text>
                      </View>
                      <Text class="text-xs text-foreground truncate">
                        {tr(act().summaryKey, stringifyActivityParams(act().summaryParams))}
                      </Text>
                    </View>
                    <If when={Boolean(targetSection())}>
                      <Icon name="chevron-right" size={14} color={token('muted-foreground')} />
                    </If>
                  </BaseButton>
                )
              }}
            </Each>
          </View>
        </If>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
