import { Image, Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Collapsible, Tooltip as BaseTooltip } from 'nsh/base'
import logoDark from '../../../assets/logo-dark.png'
import {
  cycleThemePreference,
  nativeMaterialEnabled,
  nativeSidebarActiveItemStyle,
  openSettingsSection,
  themePreference,
  uiFontScale
} from '../../stores/app'
import { loadSessionMessages } from '../../stores/chatStreamStore'
import {
  defaultChatWorkspacePath,
  enabledAgents,
  filterAgentId,
  openWorkspaceDirectory,
  pickWorkspaceFolder,
  projectsLoaded,
  projectsLoading
} from '../../stores/projectStore'
import {
  activeSessionId,
  CHAT_SECTION_GROUP_ID,
  chatSectionSessions,
  deleteSession,
  ensureGroupSessions,
  getGroupBatch,
  hasMoreForGroup,
  loadMoreSessions,
  pinnedSessions,
  regularSessions,
  renameSession,
  resetGroupBatchLimit,
  selectSession,
  SESSION_BATCH_SIZE,
  sessions,
  sessionsError,
  sessionsHasMore,
  sessionsLoaded,
  sessionsLoading,
  sessionsLoadingMore,
  setAgentFilterAndReload,
  setSidebarGroupMode,
  showMoreGroupSessions,
  sidebarGroupMode,
  startNewThread,
  togglePinSession,
  workspaceGroups,
  type SessionSummary
} from '../../stores/sessionStore'
import {
  commandPaletteOpen,
  pluginsHubOpen,
  sidebarOpen,
  toggleSidebar
} from '../../stores/uiLayoutStore'
import {
  Button,
  ConfirmDialog,
  ContextMenu,
  Dialog,
  DropdownMenu,
  Icon,
  Input,
  Skeleton,
  Spinner,
  tr,
  type DropdownItem,
  type IconName
} from '../../ui'

interface DateSessionGroup {
  id: string
  labelKey: string
  sessions: SessionSummary[]
}

function groupSessionsByDate(list: SessionSummary[]): DateSessionGroup[] {
  const now = new Date()
  const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
  const yesterdayStart = todayStart - 86_400_000
  const lastWeekStart = todayStart - 7 * 86_400_000

  const buckets: DateSessionGroup[] = [
    { id: 'today', labelKey: 'common.time.today', sessions: [] },
    { id: 'yesterday', labelKey: 'common.time.yesterday', sessions: [] },
    { id: 'lastWeek', labelKey: 'common.time.lastWeek', sessions: [] },
    { id: 'older', labelKey: 'common.time.older', sessions: [] }
  ]
  for (const s of list) {
    if (s.updatedAt >= todayStart) buckets[0].sessions.push(s)
    else if (s.updatedAt >= yesterdayStart) buckets[1].sessions.push(s)
    else if (s.updatedAt >= lastWeekStart) buckets[2].sessions.push(s)
    else buckets[3].sessions.push(s)
  }
  return buckets.filter((b) => b.sessions.length > 0)
}

export function Sidebar() {
  const renameTarget = signal<SessionSummary | null>(null)
  const renameDraft = signal('')
  const deleteTarget = signal<SessionSummary | null>(null)
  const deletingSession = signal(false)
  const expandedWorkspaces = signal<Record<string, boolean>>({})

  const handleSelectSession = (session: SessionSummary) => {
    pluginsHubOpen.set(false)
    selectSession(session.id)
    void loadSessionMessages(session.id)
  }

  const handleStartNewThread = (projectDir?: string | null) => {
    pluginsHubOpen.set(false)
    startNewThread(projectDir)
  }

  const activeFilterAgent = () => {
    const id = filterAgentId()
    if (!id) return null
    return enabledAgents().find((a) => a.id === id) ?? null
  }

  const activeFilterLabel = () => {
    return activeFilterAgent()?.name ?? tr('chat.sidebar.allAgents')
  }

  const agentFilterItems = (): DropdownItem[] => [
    {
      id: '__all__',
      label: tr('chat.sidebar.allAgents'),
      icon: 'layers',
      selected: filterAgentId() === null,
      onSelect: () => {
        void setAgentFilterAndReload(null)
      }
    },
    ...enabledAgents().map((agent) => ({
      id: agent.id,
      label: agent.name,
      ...(agent.type === 'deepchat' ? { image: logoDark } : { icon: 'bot' as const }),
      selected: filterAgentId() === agent.id,
      onSelect: () => {
        void setAgentFilterAndReload(agent.id)
      }
    }))
  ]

  const themeIconName = (): IconName => {
    const mode = themePreference()
    if (mode === 'light') return 'sun'
    if (mode === 'dark') return 'moon'
    return 'monitor'
  }

  const themeModeLabel = () => {
    const mode = themePreference()
    if (mode === 'light') return tr('settings.common.themeLight')
    if (mode === 'dark') return tr('settings.common.themeDark')
    return tr('settings.common.themeSystem')
  }

  const chatBatch = () => getGroupBatch(CHAT_SECTION_GROUP_ID)

  const visibleChatSessions = () => {
    const all = chatSectionSessions()
    const limit = chatBatch().visibleLimit
    const slice = all.slice(0, limit)
    const activeId = activeSessionId()
    if (activeId && !slice.some((s) => s.id === activeId)) {
      const activeInChat = all.find((s) => s.id === activeId)
      if (activeInChat) return [...slice, activeInChat]
    }
    return slice
  }

  const dateGroups = () => groupSessionsByDate(regularSessions())

  const toggleWorkspaceGroup = (
    path: string,
    loadedSessionsCount: number,
    knownSessionCount?: number
  ) => {
    if (knownSessionCount === 0 && loadedSessionsCount === 0) {
      handleStartNewThread(path)
      return
    }
    const willOpen = !expandedWorkspaces()[path]
    expandedWorkspaces.update((map) => ({ ...map, [path]: willOpen }))
    if (willOpen) {
      void ensureGroupSessions(path)
    } else {
      resetGroupBatchLimit(path)
    }
  }

  const renderSessionRow = (getSession: () => SessionSummary) => {
    const isActive = () => !pluginsHubOpen() && activeSessionId() === getSession().id
    return (
      <ContextMenu
        items={[
          {
            id: 'pin',
            label: getSession().isPinned ? tr('thread.actions.unpin') : tr('thread.actions.pin'),
            icon: 'pin',
            symbol: getSession().isPinned ? 'pin.slash' : 'pin',
            onSelect: () => {
              void togglePinSession(getSession().id)
            }
          },
          {
            id: 'rename',
            label: tr('thread.actions.rename'),
            icon: 'pencil',
            symbol: 'pencil',
            onSelect: () => {
              renameTarget.set(getSession())
              renameDraft.set(getSession().title)
            }
          },
          {
            id: 'delete',
            label: tr('thread.actions.delete'),
            icon: 'trash-2',
            symbol: 'trash',
            destructive: true,
            separatorBefore: true,
            onSelect: () => deleteTarget.set(getSession())
          }
        ]}
      >
        <BaseButton
          testID={`session-row-${getSession().id}`}
          selected={isActive()}
          onPress={() => handleSelectSession(getSession())}
          class={
            isActive()
              ? nativeMaterialEnabled()
                ? 'w-full flex-row items-center justify-between gap-2 px-2.5 py-2 rounded-lg border transition-colors duration-150 mb-0.5'
                : 'w-full flex-row items-center justify-between gap-2 px-2.5 py-2 rounded-lg border border-sidebar-border bg-card transition-colors duration-150 mb-0.5'
              : 'w-full flex-row items-center justify-between gap-2 px-2.5 py-2 rounded-lg border border-transparent transition-colors duration-150 hover:bg-sidebar-accent/70 mb-0.5'
          }
          style={
            isActive() ? nativeSidebarActiveItemStyle() : { borderCurve: 'continuous' as const }
          }
        >
          <Text
            class={
              isActive()
                ? 'text-sm font-medium text-foreground flex-1 truncate'
                : 'text-sm text-sidebar-foreground flex-1 truncate'
            }
            style={{ fontSize: Math.round(13 * uiFontScale()) }}
          >
            {getSession().title}
          </Text>
          <If when={getSession().status === 'error'}>
            <Icon name="circle-alert" size={15} color={token('destructive')} />
          </If>
          <If when={getSession().status !== 'error' && Boolean(getSession().isGenerating)}>
            <Spinner size={14} color={token('muted-foreground')} />
          </If>
          <If when={getSession().status === 'completed' && !getSession().isGenerating}>
            <Icon name="check-circle-2" size={14} color={token('success')} />
          </If>
        </BaseButton>
      </ContextMenu>
    )
  }

  return (
    <View
      class={nativeMaterialEnabled() ? 'flex-1' : 'flex-1 bg-sidebar'}
      style={nativeMaterialEnabled() ? { backgroundColor: 'transparent' } : undefined}
    >
      <If when={!sidebarOpen()}>
        <View class="flex-1 items-center px-1.5 py-1 gap-1.5">
          <BaseButton
            testID="sidebar-new-chat-btn"
            accessibilityLabel={tr('common.newChat')}
            tooltip={
              <BaseTooltip
                placement="right"
                delay={200}
                class="rounded-md bg-popover border border-border px-2 py-1"
              >
                <Text class="text-xs text-popover-foreground">{tr('common.newChat')}</Text>
              </BaseTooltip>
            }
            onPress={() => handleStartNewThread()}
            class="h-8 w-8 rounded-lg border border-sidebar-border bg-card items-center justify-center hover:bg-accent"
          >
            <Icon name="square-pen" size={15} color={token('foreground')} />
          </BaseButton>
          <BaseButton
            testID="sidebar-search-btn"
            accessibilityLabel={tr('chat.sidebar.searchCommand')}
            tooltip={
              <BaseTooltip
                placement="right"
                delay={200}
                class="rounded-md bg-popover border border-border px-2 py-1"
              >
                <Text class="text-xs text-popover-foreground">
                  {tr('chat.sidebar.searchCommand')}
                </Text>
              </BaseTooltip>
            }
            onPress={() => commandPaletteOpen.set(true)}
            class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
          >
            <Icon name="search" size={15} color={token('foreground')} />
          </BaseButton>
          <View class="flex-1" />
          <View class="w-full items-center gap-1 border-t border-sidebar-border/70 pt-2">
            <BaseButton
              testID="sidebar-plugins-btn"
              accessibilityLabel={tr('routes.plugins')}
              tooltip={
                <BaseTooltip
                  placement="right"
                  delay={200}
                  class="rounded-md bg-popover border border-border px-2 py-1"
                >
                  <Text class="text-xs text-popover-foreground">{tr('routes.plugins')}</Text>
                </BaseTooltip>
              }
              selected={pluginsHubOpen()}
              onPress={() => pluginsHubOpen.set(true)}
              class={
                pluginsHubOpen()
                  ? 'h-8 w-8 rounded-lg border border-sidebar-border bg-card items-center justify-center'
                  : 'h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent'
              }
            >
              <Icon name="blocks" size={15} color={token('foreground')} />
            </BaseButton>
            <BaseButton
              testID="sidebar-theme-btn"
              accessibilityLabel={tr('chat.sidebar.themeToggle')}
              tooltip={
                <BaseTooltip
                  placement="right"
                  delay={200}
                  class="rounded-md bg-popover border border-border px-2 py-1"
                >
                  <Text class="text-xs text-popover-foreground">
                    {`${tr('chat.sidebar.themeToggle')} · ${themeModeLabel()}`}
                  </Text>
                </BaseTooltip>
              }
              onPress={cycleThemePreference}
              class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
            >
              <Icon name={themeIconName()} size={15} color={token('muted-foreground')} />
            </BaseButton>
            <BaseButton
              testID="toggle-sidebar-btn"
              accessibilityLabel={tr('chat.sidebar.expandSidebar')}
              tooltip={
                <BaseTooltip
                  placement="right"
                  delay={200}
                  class="rounded-md bg-popover border border-border px-2 py-1"
                >
                  <Text class="text-xs text-popover-foreground">
                    {tr('chat.sidebar.expandSidebar')}
                  </Text>
                </BaseTooltip>
              }
              onPress={toggleSidebar}
              class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
            >
              <Icon name="panel-left-open" size={15} color={token('muted-foreground')} />
            </BaseButton>
            <BaseButton
              testID="sidebar-settings-btn"
              accessibilityLabel={tr('routes.settings')}
              tooltip={
                <BaseTooltip
                  placement="right"
                  delay={200}
                  class="rounded-md bg-popover border border-border px-2 py-1"
                >
                  <Text class="text-xs text-popover-foreground">{tr('routes.settings')}</Text>
                </BaseTooltip>
              }
              onPress={() => openSettingsSection('overview')}
              class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
            >
              <Icon name="settings" size={15} color={token('muted-foreground')} />
            </BaseButton>
          </View>
        </View>
      </If>

      <If when={sidebarOpen()}>
        <View class="flex-1">
          <View class="px-2.5 pb-2 pt-0.5 gap-1">
            <DropdownMenu
              align="start"
              popupTestID="sidebar-agent-filter-menu"
              itemTestIDPrefix="sidebar-agent-filter-option"
              items={agentFilterItems()}
              trigger={
                <View
                  testID="sidebar-agent-filter"
                  accessibilityLabel={activeFilterLabel()}
                  class="h-8 w-full flex-row items-center justify-between px-2 rounded-lg hover:bg-sidebar-accent"
                >
                  <View class="flex-row items-center gap-2 flex-1">
                    <If when={!activeFilterAgent()}>
                      <Icon name="layers" size={15} color={token('muted-foreground')} />
                    </If>
                    <If when={activeFilterAgent()?.type === 'deepchat'}>
                      <Image src={logoDark} style={{ width: 15, height: 15 }} class="rounded-sm" />
                    </If>
                    <If when={activeFilterAgent()?.type === 'acp'}>
                      <Icon name="bot" size={15} color={token('muted-foreground')} />
                    </If>
                    <Text class="text-sm font-medium text-sidebar-foreground truncate">
                      {activeFilterLabel()}
                    </Text>
                  </View>
                  <Icon name="chevron-down" size={13} color={token('muted-foreground')} />
                </View>
              }
            />

            <BaseButton
              testID="sidebar-new-chat-btn"
              onPress={() => handleStartNewThread()}
              class={
                nativeMaterialEnabled()
                  ? 'h-9 w-full flex-row items-center gap-2 px-2.5 rounded-lg border hover:opacity-90'
                  : 'h-9 w-full flex-row items-center gap-2 px-2.5 rounded-lg border border-input/70 bg-card hover:bg-accent'
              }
              style={
                nativeMaterialEnabled()
                  ? nativeSidebarActiveItemStyle()
                  : { borderCurve: 'continuous' as const }
              }
            >
              <Icon name="square-pen" size={15} color={token('foreground')} />
              <Text class="text-sm font-medium text-foreground">{tr('common.newChat')}</Text>
            </BaseButton>

            <BaseButton
              testID="sidebar-search-btn"
              onPress={() => commandPaletteOpen.set(true)}
              class="h-8 w-full flex-row items-center gap-2 px-2.5 rounded-lg hover:bg-sidebar-accent"
            >
              <Icon name="search" size={15} color={token('foreground')} />
              <Text class="text-sm text-sidebar-foreground">
                {tr('chat.sidebar.searchCommand')}
              </Text>
            </BaseButton>
          </View>

          <Scroll
            class="flex-1 px-2.5"
            onScroll={(ev) => {
              const distanceToBottom = ev.contentSize.height - (ev.offset.y + ev.size.height)
              if (
                sidebarGroupMode() === 'date' &&
                distanceToBottom <= 120 &&
                sessionsHasMore() &&
                !sessionsLoadingMore()
              ) {
                void loadMoreSessions()
              }
            }}
          >
            <View class="pb-3">
              <If when={pinnedSessions().length > 0}>
                <View class="mt-2">
                  <Text class="px-2 py-1 text-xs font-semibold text-muted-foreground">
                    {tr('chat.sidebar.pinned')}
                  </Text>
                  <Each of={pinnedSessions()}>{(item) => renderSessionRow(item)}</Each>
                </View>
              </If>

              <If when={sidebarGroupMode() === 'project'}>
                <View class="mt-2">
                  <View class="flex-row items-center justify-between px-2 py-1.5">
                    <Text class="text-xs font-semibold text-muted-foreground">
                      {tr('chat.sidebar.chatSection')}
                    </Text>
                    <BaseButton
                      testID="sidebar-chat-new-btn"
                      accessibilityLabel={tr('common.newChat')}
                      onPress={() => handleStartNewThread(defaultChatWorkspacePath() || null)}
                      class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-sidebar-accent"
                    >
                      <Icon name="plus" size={14} color={token('muted-foreground')} />
                    </BaseButton>
                  </View>

                  <If when={!sessionsLoaded() || (sessionsLoading() && sessions().length === 0)}>
                    <View testID="sidebar-sessions-loading" class="gap-1 py-0.5">
                      <View class="px-2.5 py-2">
                        <Skeleton width="82%" height={13} class="rounded-full" />
                      </View>
                      <View class="px-2.5 py-2">
                        <Skeleton width="66%" height={13} class="rounded-full" />
                      </View>
                      <View class="px-2.5 py-2">
                        <Skeleton width="90%" height={13} class="rounded-full" />
                      </View>
                      <View class="px-2.5 py-2">
                        <Skeleton width="56%" height={13} class="rounded-full" />
                      </View>
                      <View class="px-2.5 py-2">
                        <Skeleton width="74%" height={13} class="rounded-full" />
                      </View>
                    </View>
                  </If>

                  <Each of={visibleChatSessions()}>{(item) => renderSessionRow(item)}</Each>

                  <If when={hasMoreForGroup(CHAT_SECTION_GROUP_ID, chatSectionSessions().length)}>
                    <BaseButton
                      testID="sidebar-chat-show-more"
                      disabled={chatBatch().loading}
                      onPress={() => void showMoreGroupSessions(CHAT_SECTION_GROUP_ID)}
                      class="w-full flex-row items-center gap-1.5 px-2.5 py-2 rounded-md transition-colors duration-150 hover:bg-sidebar-accent disabled:opacity-60"
                    >
                      <If when={chatBatch().loading}>
                        <Spinner size={12} color={token('muted-foreground')} />
                      </If>
                      <Text
                        class={
                          chatBatch().error
                            ? 'text-xs text-destructive'
                            : 'text-xs text-muted-foreground'
                        }
                      >
                        {chatBatch().loading
                          ? tr('common.loading')
                          : chatBatch().error
                            ? tr('chat.sidebar.loadMoreFailed')
                            : tr('chat.sidebar.showMore')}
                      </Text>
                    </BaseButton>
                  </If>

                  <If
                    when={
                      !hasMoreForGroup(CHAT_SECTION_GROUP_ID, chatSectionSessions().length) &&
                      chatBatch().visibleLimit > SESSION_BATCH_SIZE &&
                      chatSectionSessions().length > SESSION_BATCH_SIZE
                    }
                  >
                    <BaseButton
                      testID="sidebar-chat-collapse"
                      onPress={() => resetGroupBatchLimit(CHAT_SECTION_GROUP_ID)}
                      class="w-full px-2.5 py-2 rounded-md transition-colors duration-150 hover:bg-sidebar-accent"
                    >
                      <Text class="text-xs text-muted-foreground">{tr('common.collapse')}</Text>
                    </BaseButton>
                  </If>
                </View>

                <View class="mt-3 pt-3 border-t border-sidebar-border/70">
                  <View class="flex-row items-center justify-between px-2 pb-1.5">
                    <Text class="text-xs font-semibold text-muted-foreground">
                      {tr('chat.sidebar.workspace')}
                    </Text>
                    <View class="flex-row items-center gap-0.5">
                      <BaseButton
                        testID="sidebar-add-workspace-btn"
                        accessibilityLabel={tr('chat.sidebar.addWorkspace')}
                        onPress={() => void pickWorkspaceFolder()}
                        class="h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-sidebar-accent"
                      >
                        <Icon name="folder-plus" size={15} color={token('muted-foreground')} />
                      </BaseButton>
                      <BaseButton
                        testID="sidebar-group-mode-btn"
                        accessibilityLabel={tr('chat.sidebar.groupByDate')}
                        onPress={() => setSidebarGroupMode('date')}
                        class="h-7 w-7 rounded-md items-center justify-center bg-sidebar-accent transition-colors duration-150"
                      >
                        <Icon name="folder-kanban" size={15} color={token('foreground')} />
                      </BaseButton>
                    </View>
                  </View>

                  <If
                    when={
                      !projectsLoaded() || (projectsLoading() && workspaceGroups().length === 0)
                    }
                  >
                    <View testID="sidebar-workspaces-loading" class="gap-1 py-0.5">
                      <View class="flex-row items-center gap-2 px-2.5 py-2">
                        <Skeleton width={14} height={14} class="rounded" />
                        <Skeleton width="60%" height={12} class="rounded-full" />
                      </View>
                      <View class="flex-row items-center gap-2 px-2.5 py-2">
                        <Skeleton width={14} height={14} class="rounded" />
                        <Skeleton width="46%" height={12} class="rounded-full" />
                      </View>
                      <View class="flex-row items-center gap-2 px-2.5 py-2">
                        <Skeleton width={14} height={14} class="rounded" />
                        <Skeleton width="72%" height={12} class="rounded-full" />
                      </View>
                    </View>
                  </If>

                  <Each of={workspaceGroups()}>
                    {(group) => {
                      const isOpen = () => Boolean(expandedWorkspaces()[group().path])
                      const batch = () => getGroupBatch(group().path)
                      const visibleGroupSessions = () =>
                        group().sessions.slice(0, batch().visibleLimit)
                      const showGroupMore = () =>
                        hasMoreForGroup(group().path, group().sessions.length, group().sessionCount)
                      const hasExpandedContent = () =>
                        batch().loading || group().sessions.length > 0 || showGroupMore()
                      const isEmptyWorkspace = () =>
                        group().sessionCount === 0 && group().sessions.length === 0
                      return (
                        <View class="mt-1">
                          <Collapsible
                            open={isOpen() && hasExpandedContent()}
                            reveal
                            content={
                              <View class="pl-2 pt-0.5">
                                <If when={batch().loading && group().sessions.length === 0}>
                                  <View class="gap-1 py-1 px-2">
                                    <Skeleton width="78%" height={12} class="rounded-full" />
                                    <Skeleton width="56%" height={12} class="rounded-full" />
                                  </View>
                                </If>
                                <Each of={visibleGroupSessions()}>
                                  {(s) => renderSessionRow(s)}
                                </Each>
                                <If when={showGroupMore()}>
                                  <BaseButton
                                    testID={`sidebar-group-show-more-${group().name}`}
                                    disabled={batch().loading}
                                    onPress={() => void showMoreGroupSessions(group().path)}
                                    class="w-full flex-row items-center gap-1.5 px-2.5 py-1.5 rounded-md transition-colors duration-150 hover:bg-sidebar-accent disabled:opacity-60"
                                  >
                                    <If when={batch().loading}>
                                      <Spinner size={12} color={token('muted-foreground')} />
                                    </If>
                                    <Text
                                      class={
                                        batch().error
                                          ? 'text-xs text-destructive'
                                          : 'text-xs text-muted-foreground'
                                      }
                                    >
                                      {batch().loading
                                        ? tr('common.loading')
                                        : batch().error
                                          ? tr('chat.sidebar.loadMoreFailed')
                                          : tr('chat.sidebar.showMore')}
                                    </Text>
                                  </BaseButton>
                                </If>
                              </View>
                            }
                          >
                            <ContextMenu
                              items={[
                                {
                                  id: 'new-in-workspace',
                                  label: tr('common.newChat'),
                                  icon: 'plus',
                                  symbol: 'plus.bubble',
                                  onSelect: () => handleStartNewThread(group().path)
                                },
                                {
                                  id: 'open-folder',
                                  label: tr('chat.sidebar.openWorkspaceFolder'),
                                  icon: 'folder-open',
                                  symbol: 'folder',
                                  onSelect: () => void openWorkspaceDirectory(group().path)
                                },
                                {
                                  id: 'manage',
                                  label: tr('chat.sidebar.manageWorkspaces'),
                                  icon: 'settings',
                                  symbol: 'gearshape',
                                  separatorBefore: true,
                                  onSelect: () => openSettingsSection('environments')
                                }
                              ]}
                            >
                              <View
                                class="group flex-row items-center justify-between gap-1 px-1.5 py-1 rounded-md transition-colors duration-150 hover:bg-sidebar-accent/70"
                                style={{ borderCurve: 'continuous' }}
                              >
                                <BaseButton
                                  testID={`sidebar-workspace-row-${group().name}`}
                                  onPress={() =>
                                    toggleWorkspaceGroup(
                                      group().path,
                                      group().sessions.length,
                                      group().sessionCount
                                    )
                                  }
                                  class="flex-1 flex-row items-center gap-2 py-0.5 px-1"
                                >
                                  <Icon name="folder" size={15} color={token('muted-foreground')} />
                                  <Text class="text-xs font-medium text-muted-foreground flex-1 truncate">
                                    {group().name}
                                  </Text>
                                  <If when={!group().exists}>
                                    <Icon name="circle-alert" size={13} color={token('warning')} />
                                  </If>
                                </BaseButton>
                                <If when={group().exists}>
                                  <BaseButton
                                    testID={`sidebar-workspace-new-${group().name}`}
                                    accessibilityLabel={tr('common.newChat')}
                                    tooltip={
                                      <BaseTooltip
                                        placement="top"
                                        class="rounded-md bg-popover border border-border px-2 py-1"
                                      >
                                        <Text class="text-xs text-popover-foreground">
                                          {tr('common.newChat')}
                                        </Text>
                                      </BaseTooltip>
                                    }
                                    onPress={() => handleStartNewThread(group().path)}
                                    class={
                                      isEmptyWorkspace()
                                        ? 'h-6 w-6 rounded-md items-center justify-center transition-all duration-150 hover:bg-accent opacity-100'
                                        : 'h-6 w-6 rounded-md items-center justify-center transition-all duration-150 hover:bg-accent opacity-60 hover:opacity-100 group-hover:opacity-100 focus-visible:opacity-100'
                                    }
                                  >
                                    <Icon name="plus" size={13} color={token('muted-foreground')} />
                                  </BaseButton>
                                </If>
                                <DropdownMenu
                                  align="end"
                                  items={[
                                    {
                                      id: 'new-in-workspace',
                                      label: tr('common.newChat'),
                                      icon: 'plus',
                                      symbol: 'plus.bubble',
                                      onSelect: () => handleStartNewThread(group().path)
                                    },
                                    {
                                      id: 'open-folder',
                                      label: tr('chat.sidebar.openWorkspaceFolder'),
                                      icon: 'folder-open',
                                      symbol: 'folder',
                                      onSelect: () => void openWorkspaceDirectory(group().path)
                                    },
                                    {
                                      id: 'manage',
                                      label: tr('chat.sidebar.manageWorkspaces'),
                                      icon: 'settings',
                                      symbol: 'gearshape',
                                      separatorBefore: true,
                                      onSelect: () => openSettingsSection('environments')
                                    }
                                  ]}
                                  trigger={
                                    <View
                                      accessibilityLabel={tr('chat.sidebar.projectGroupActions')}
                                      class="h-6 w-6 rounded-md items-center justify-center transition-colors duration-150 hover:bg-accent"
                                    >
                                      <Icon
                                        name="more-horizontal"
                                        size={14}
                                        color={token('muted-foreground')}
                                      />
                                    </View>
                                  }
                                />
                              </View>
                            </ContextMenu>
                          </Collapsible>
                        </View>
                      )
                    }}
                  </Each>
                </View>
              </If>

              <If when={sidebarGroupMode() === 'date'}>
                <View class="mt-2">
                  <View class="flex-row items-center justify-between px-2 pb-1.5">
                    <Text class="text-xs font-semibold text-muted-foreground">
                      {tr('chat.sidebar.chatSection')}
                    </Text>
                    <BaseButton
                      testID="sidebar-group-mode-btn"
                      accessibilityLabel={tr('chat.sidebar.groupByProject')}
                      onPress={() => setSidebarGroupMode('project')}
                      class="h-7 w-7 rounded-md items-center justify-center transition-colors duration-150 hover:bg-sidebar-accent"
                    >
                      <Icon name="folder-kanban" size={15} color={token('muted-foreground')} />
                    </BaseButton>
                  </View>

                  <Each of={dateGroups()}>
                    {(group) => (
                      <View class="mt-1.5">
                        <Text class="px-2 py-1 text-xs font-medium text-muted-foreground">
                          {tr(group().labelKey)}
                        </Text>
                        <Each of={group().sessions}>{(s) => renderSessionRow(s)}</Each>
                      </View>
                    )}
                  </Each>

                  <If when={sessionsHasMore() || sessionsLoadingMore() || Boolean(sessionsError())}>
                    <BaseButton
                      testID="sidebar-date-load-more"
                      disabled={sessionsLoadingMore()}
                      onPress={() => void loadMoreSessions()}
                      class="w-full flex-row items-center justify-center gap-1.5 px-2.5 py-2 mt-1 rounded-md transition-colors duration-150 hover:bg-sidebar-accent disabled:opacity-60"
                    >
                      <If when={sessionsLoadingMore()}>
                        <Spinner size={12} color={token('muted-foreground')} />
                      </If>
                      <Text
                        class={
                          sessionsError()
                            ? 'text-xs text-destructive'
                            : 'text-xs text-muted-foreground'
                        }
                      >
                        {sessionsLoadingMore()
                          ? tr('common.loading')
                          : sessionsError()
                            ? tr('chat.sidebar.loadMoreFailed')
                            : tr('chat.sidebar.showMore')}
                      </Text>
                    </BaseButton>
                  </If>
                </View>
              </If>
            </View>
          </Scroll>

          <View class="px-2.5 pt-2 pb-0 border-t border-sidebar-border/70 gap-1">
            <BaseButton
              testID="sidebar-plugins-btn"
              selected={pluginsHubOpen()}
              onPress={() => pluginsHubOpen.set(true)}
              class={
                pluginsHubOpen()
                  ? nativeMaterialEnabled()
                    ? 'h-8 w-full flex-row items-center gap-2.5 px-2 rounded-md border'
                    : 'h-8 w-full flex-row items-center gap-2.5 px-2 rounded-md border border-sidebar-border bg-card'
                  : 'h-8 w-full flex-row items-center gap-2.5 px-2 rounded-md hover:bg-sidebar-accent/70'
              }
              style={
                pluginsHubOpen()
                  ? nativeSidebarActiveItemStyle()
                  : { borderCurve: 'continuous' as const }
              }
            >
              <Icon name="blocks" size={15} color={token('foreground')} />
              <Text
                class={
                  pluginsHubOpen()
                    ? 'text-sm font-medium text-foreground'
                    : 'text-sm text-sidebar-foreground'
                }
              >
                {tr('routes.plugins')}
              </Text>
            </BaseButton>

            <BaseButton
              testID="sidebar-theme-btn"
              onPress={cycleThemePreference}
              class="h-8 w-full flex-row items-center justify-between px-2 rounded-md hover:bg-sidebar-accent"
            >
              <View class="flex-row items-center gap-2.5">
                <Icon name={themeIconName()} size={15} color={token('muted-foreground')} />
                <Text class="text-sm text-muted-foreground">{tr('settings.common.theme')}</Text>
              </View>
              <Text class="text-xs text-muted-foreground">{themeModeLabel()}</Text>
            </BaseButton>

            <View class="flex-row items-center gap-1">
              <BaseButton
                testID="toggle-sidebar-btn"
                onPress={toggleSidebar}
                class="h-8 min-w-0 flex-1 flex-row items-center gap-2.5 px-2 rounded-md hover:bg-sidebar-accent"
              >
                <Icon name="panel-left-close" size={15} color={token('muted-foreground')} />
                <Text class="text-sm text-muted-foreground truncate">
                  {tr('chat.sidebar.collapseSidebar')}
                </Text>
              </BaseButton>
              <BaseButton
                testID="sidebar-settings-btn"
                accessibilityLabel={tr('routes.settings')}
                onPress={() => openSettingsSection('overview')}
                class="h-8 w-8 rounded-md items-center justify-center hover:bg-sidebar-accent"
              >
                <Icon name="settings" size={16} color={token('muted-foreground')} />
              </BaseButton>
            </View>
          </View>
        </View>
      </If>

      <Dialog
        open={Boolean(renameTarget())}
        title={tr('thread.actions.rename')}
        onClose={() => renameTarget.set(null)}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              onPress={() => renameTarget.set(null)}
            />
            <Button
              variant="primary"
              label={tr('common.save')}
              onPress={() => {
                const target = renameTarget()
                if (target) {
                  void renameSession(target.id, renameDraft())
                }
                renameTarget.set(null)
              }}
            />
          </>
        }
      >
        <Input value={renameDraft()} autoFocus onChange={(v) => renameDraft.set(v)} />
      </Dialog>

      <ConfirmDialog
        open={Boolean(deleteTarget())}
        title={tr('dialog.delete.title')}
        description={deleteTarget()?.title ?? tr('dialog.delete.description')}
        confirmLabel={tr('dialog.delete.confirm')}
        cancelLabel={tr('dialog.cancel')}
        destructive
        loading={deletingSession()}
        onConfirm={() => {
          const target = deleteTarget()
          if (!target || deletingSession()) return
          deletingSession.set(true)
          void deleteSession(target.id).finally(() => {
            deletingSession.set(false)
            deleteTarget.set(null)
          })
        }}
        onCancel={() => {
          if (!deletingSession()) deleteTarget.set(null)
        }}
      />
    </View>
  )
}
