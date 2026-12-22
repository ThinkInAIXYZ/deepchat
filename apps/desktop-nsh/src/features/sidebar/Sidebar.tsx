import { Scroll, signal, Text, token, View } from 'nsh'
import { Button as BaseButton, Collapsible } from 'nsh/base'
import { cycleThemePreference, openSettingsSection, themePreference } from '../../stores/app'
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
  chatSectionSessions,
  deleteSession,
  pinnedSessions,
  renameSession,
  selectSession,
  sessions,
  sessionsLoaded,
  sessionsLoading,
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
  tr,
  type DropdownItem,
  type IconName
} from '../../ui'

const INITIAL_CHAT_VISIBLE_COUNT = 5

export function Sidebar() {
  const renameTarget = signal<SessionSummary | null>(null)
  const renameDraft = signal('')
  const deleteTarget = signal<SessionSummary | null>(null)
  const chatExpanded = signal(false)
  const expandedWorkspaces = signal<Record<string, boolean>>({})

  const handleSelectSession = (session: SessionSummary) => {
    selectSession(session.id)
    void loadSessionMessages(session.id)
  }

  const activeFilterLabel = () => {
    const id = filterAgentId()
    if (!id) return tr('chat.sidebar.allAgents')
    return enabledAgents().find((a) => a.id === id)?.name ?? tr('chat.sidebar.allAgents')
  }

  const agentFilterItems = (): DropdownItem[] => [
    {
      id: '__all__',
      label: tr('chat.sidebar.allAgents'),
      icon: filterAgentId() === null ? 'check' : 'layers',
      onSelect: () => filterAgentId.set(null)
    },
    ...enabledAgents().map((agent) => ({
      id: agent.id,
      label: agent.name,
      icon: (filterAgentId() === agent.id ? 'check' : 'bot') as IconName,
      onSelect: () => filterAgentId.set(agent.id)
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

  const visibleChatSessions = () => {
    const all = chatSectionSessions()
    return chatExpanded() ? all : all.slice(0, INITIAL_CHAT_VISIBLE_COUNT)
  }

  const renderSessionRow = (getSession: () => SessionSummary) => {
    const isActive = () => activeSessionId() === getSession().id
    return (
      <ContextMenu
        items={[
          {
            id: 'pin',
            label: getSession().isPinned ? tr('thread.actions.unpin') : tr('thread.actions.pin'),
            icon: 'pin',
            onSelect: () => {
              void togglePinSession(getSession().id)
            }
          },
          {
            id: 'rename',
            label: tr('thread.actions.rename'),
            icon: 'pencil',
            onSelect: () => {
              renameTarget.set(getSession())
              renameDraft.set(getSession().title)
            }
          },
          {
            id: 'delete',
            label: tr('thread.actions.delete'),
            icon: 'trash-2',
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
              ? 'w-full flex-row items-center justify-between gap-2 px-2.5 py-2 rounded-lg border border-sidebar-border bg-card transition-colors duration-150 mb-0.5'
              : 'w-full flex-row items-center justify-between gap-2 px-2.5 py-2 rounded-lg border border-transparent transition-colors duration-150 hover:bg-sidebar-accent mb-0.5'
          }
        >
          <Text
            class={
              isActive()
                ? 'text-sm font-medium text-foreground flex-1 truncate'
                : 'text-sm text-sidebar-foreground flex-1 truncate'
            }
          >
            {getSession().title}
          </Text>
          <If when={getSession().status === 'error'}>
            <Icon name="circle-alert" size={15} color={token('destructive')} />
          </If>
          <If when={getSession().status !== 'error' && Boolean(getSession().isGenerating)}>
            <Icon
              name="loader-2"
              size={14}
              color={token('muted-foreground')}
              class="animate-spin"
            />
          </If>
        </BaseButton>
      </ContextMenu>
    )
  }

  return (
    <View class="flex-1 bg-sidebar">
      <If when={!sidebarOpen()}>
        <View class="flex-1 items-center px-1.5 py-1 gap-1.5">
          <BaseButton
            testID="sidebar-new-chat-btn"
            accessibilityLabel={tr('common.newChat')}
            onPress={() => startNewThread()}
            class="h-8 w-8 rounded-lg border border-sidebar-border bg-card items-center justify-center hover:bg-accent"
          >
            <Icon name="square-pen" size={15} color={token('foreground')} />
          </BaseButton>
          <BaseButton
            testID="sidebar-search-btn"
            accessibilityLabel={tr('chat.sidebar.searchCommand')}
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
              onPress={() => pluginsHubOpen.set(true)}
              class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
            >
              <Icon name="blocks" size={15} color={token('foreground')} />
            </BaseButton>
            <BaseButton
              testID="sidebar-theme-btn"
              accessibilityLabel={tr('chat.sidebar.themeToggle')}
              onPress={cycleThemePreference}
              class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
            >
              <Icon name={themeIconName()} size={15} color={token('muted-foreground')} />
            </BaseButton>
            <BaseButton
              testID="toggle-sidebar-btn"
              accessibilityLabel={tr('chat.sidebar.expandSidebar')}
              onPress={toggleSidebar}
              class="h-8 w-8 rounded-lg items-center justify-center hover:bg-sidebar-accent"
            >
              <Icon name="panel-left-open" size={15} color={token('muted-foreground')} />
            </BaseButton>
            <BaseButton
              testID="sidebar-settings-btn"
              accessibilityLabel={tr('routes.settings')}
              onPress={() => openSettingsSection('common')}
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
              items={agentFilterItems()}
              trigger={
                <View
                  testID="sidebar-agent-filter"
                  accessibilityLabel={activeFilterLabel()}
                  class="h-8 w-full flex-row items-center justify-between px-2 rounded-lg hover:bg-sidebar-accent"
                >
                  <View class="flex-row items-center gap-2 flex-1">
                    <Icon name="layers" size={15} color={token('muted-foreground')} />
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
              onPress={() => startNewThread()}
              class="h-9 w-full flex-row items-center gap-2 px-2.5 rounded-lg border border-input/70 bg-card hover:bg-accent"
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

          <Scroll class="flex-1 px-2.5">
            <View class="pb-3">
              <If when={pinnedSessions().length > 0}>
                <View class="mt-2">
                  <Text class="px-2 py-1 text-xs font-semibold text-muted-foreground">
                    {tr('chat.sidebar.pinned')}
                  </Text>
                  <Each of={pinnedSessions()}>{(item) => renderSessionRow(item)}</Each>
                </View>
              </If>

              <View class="mt-2">
                <View class="flex-row items-center justify-between px-2 py-1.5">
                  <Text class="text-xs font-semibold text-muted-foreground">
                    {tr('chat.sidebar.chatSection')}
                  </Text>
                  <BaseButton
                    testID="sidebar-chat-new-btn"
                    accessibilityLabel={tr('common.newChat')}
                    onPress={() => startNewThread(defaultChatWorkspacePath() || null)}
                    class="h-6 w-6 rounded-md items-center justify-center hover:bg-sidebar-accent"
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

                <If when={chatSectionSessions().length > INITIAL_CHAT_VISIBLE_COUNT}>
                  <BaseButton
                    testID="sidebar-chat-show-more"
                    onPress={() => chatExpanded.update((v) => !v)}
                    class="w-full px-2.5 py-2 rounded-md hover:bg-sidebar-accent"
                  >
                    <Text class="text-xs text-muted-foreground">
                      {chatExpanded() ? tr('common.collapse') : tr('chat.sidebar.showMore')}
                    </Text>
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
                      class="h-7 w-7 rounded-md items-center justify-center hover:bg-sidebar-accent"
                    >
                      <Icon name="folder-plus" size={15} color={token('muted-foreground')} />
                    </BaseButton>
                    <BaseButton
                      testID="sidebar-group-mode-btn"
                      accessibilityLabel={
                        sidebarGroupMode() === 'project'
                          ? tr('chat.sidebar.groupByDate')
                          : tr('chat.sidebar.groupByProject')
                      }
                      onPress={() =>
                        sidebarGroupMode.update((m) => (m === 'project' ? 'date' : 'project'))
                      }
                      class={
                        sidebarGroupMode() === 'project'
                          ? 'h-7 w-7 rounded-md items-center justify-center bg-sidebar-accent'
                          : 'h-7 w-7 rounded-md items-center justify-center hover:bg-sidebar-accent'
                      }
                    >
                      <Icon
                        name="folder-kanban"
                        size={15}
                        color={
                          sidebarGroupMode() === 'project'
                            ? token('foreground')
                            : token('muted-foreground')
                        }
                      />
                    </BaseButton>
                  </View>
                </View>

                <If
                  when={!projectsLoaded() || (projectsLoading() && workspaceGroups().length === 0)}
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
                    return (
                      <View class="mt-1">
                        <Collapsible
                          open={isOpen() && group().sessions.length > 0}
                          reveal
                          content={
                            <View class="pl-2 pt-0.5">
                              <Each of={group().sessions}>{(s) => renderSessionRow(s)}</Each>
                            </View>
                          }
                        >
                          <View class="flex-row items-center justify-between gap-1 px-1.5 py-1 rounded-md transition-colors duration-150 hover:bg-sidebar-accent">
                            <BaseButton
                              onPress={() =>
                                expandedWorkspaces.update((map) => ({
                                  ...map,
                                  [group().path]: !map[group().path]
                                }))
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
                            <DropdownMenu
                              align="end"
                              items={[
                                {
                                  id: 'new-in-workspace',
                                  label: tr('common.newChat'),
                                  icon: 'plus',
                                  onSelect: () => startNewThread(group().path)
                                },
                                {
                                  id: 'open-folder',
                                  label: tr('chat.sidebar.openWorkspaceFolder'),
                                  icon: 'folder-open',
                                  onSelect: () => void openWorkspaceDirectory(group().path)
                                },
                                {
                                  id: 'manage',
                                  label: tr('chat.sidebar.manageWorkspaces'),
                                  icon: 'settings',
                                  separatorBefore: true,
                                  onSelect: () => openSettingsSection('common')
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
                        </Collapsible>
                      </View>
                    )
                  }}
                </Each>
              </View>
            </View>
          </Scroll>

          <View class="px-2.5 pt-2 pb-0 border-t border-sidebar-border/70 gap-1">
            <BaseButton
              testID="sidebar-plugins-btn"
              onPress={() => pluginsHubOpen.set(true)}
              class="h-8 w-full flex-row items-center gap-2.5 px-2 rounded-md hover:bg-sidebar-accent"
            >
              <Icon name="blocks" size={15} color={token('foreground')} />
              <Text class="text-sm text-sidebar-foreground">{tr('routes.plugins')}</Text>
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

            <View class="flex-row items-center gap-1.5 pt-0.5">
              <BaseButton
                testID="toggle-sidebar-btn"
                onPress={toggleSidebar}
                class="h-9 flex-1 flex-row items-center gap-2 px-2.5 rounded-lg border border-sidebar-border bg-sidebar hover:bg-sidebar-accent"
              >
                <Icon name="panel-left-close" size={15} color={token('muted-foreground')} />
                <Text class="text-sm text-muted-foreground truncate">
                  {tr('chat.sidebar.collapseSidebar')}
                </Text>
              </BaseButton>
              <BaseButton
                testID="sidebar-settings-btn"
                accessibilityLabel={tr('routes.settings')}
                onPress={() => openSettingsSection('common')}
                class="h-9 w-9 rounded-lg items-center justify-center hover:bg-sidebar-accent"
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
        onConfirm={() => {
          const target = deleteTarget()
          if (target) {
            void deleteSession(target.id)
          }
          deleteTarget.set(null)
        }}
        onCancel={() => deleteTarget.set(null)}
      />
    </View>
  )
}
