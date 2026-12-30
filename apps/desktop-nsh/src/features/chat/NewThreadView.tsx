import { cleanup, effect, Image, Text, token, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import logoDark from '../../../assets/logo-dark.png'
import { coreStatus } from '../../api'
import { nativeGlassPillStyle, nativeMaterialEnabled } from '../../stores/app'
import {
  activateNewThreadGenerationSettings,
  activateNewThreadPermissionMode,
  cancelAcpWarmup,
  ensureAcpComposerState,
  syncDraftAgentDefaults
} from '../../stores/modelCatalogStore'
import {
  defaultChatWorkspacePath,
  defaultProjectPath,
  enabledAgents,
  isSelectedProjectUnavailable,
  pickWorkspaceFolder,
  projects,
  projectsLoaded,
  selectedAgent,
  selectedAgentId,
  selectedProject,
  selectedProjectPath,
  selectProject,
  subscribeAgentsChangedEvents
} from '../../stores/projectStore'
import { sidePanelOpen, toggleSidePanel } from '../../stores/uiLayoutStore'
import { DropdownMenu, Icon, Skeleton, tr, type DropdownItem } from '../../ui'
import { ChatComposer } from '../composer/ChatComposer'

/**
 * Centered New Thread canvas matching DeepChat's NewThreadPage.vue 1:1:
 * top-right workspace toggle, centered whale logo + headline, elevated composer card,
 * and inline workspace + agent dropdown selectors underneath.
 */
export function NewThreadView() {
  activateNewThreadGenerationSettings()
  activateNewThreadPermissionMode()

  let lastWarmupKey = ''
  let warmupScheduleSeq = 0
  const stopAgentsChanged = subscribeAgentsChangedEvents()
  cleanup(() => {
    warmupScheduleSeq += 1
    stopAgentsChanged()
  })
  effect(() => {
    const agent = selectedAgent()
    const proj = selectedProjectPath() || defaultChatWorkspacePath() || defaultProjectPath() || null
    const ready = coreStatus().state === 'ready'
    if (agent.type === 'acp') {
      if (!ready) return
      const key = `${agent.id}:${proj ?? ''}`
      if (key === lastWarmupKey) return
      lastWarmupKey = key
      cancelAcpWarmup({ deferSignals: true, discardRemote: true })
      const scheduleSeq = ++warmupScheduleSeq
      queueMicrotask(() => {
        if (scheduleSeq !== warmupScheduleSeq) return
        if (selectedAgent().id !== agent.id || selectedAgent().type !== 'acp') return
        const liveProj =
          selectedProjectPath() || defaultChatWorkspacePath() || defaultProjectPath() || null
        if ((liveProj ?? '') !== (proj ?? '')) return
        void ensureAcpComposerState({
          agentId: agent.id,
          projectDir: proj,
          sessionId: null
        })
      })
    } else {
      lastWarmupKey = ''
      warmupScheduleSeq += 1
      cancelAcpWarmup({ deferSignals: true, discardRemote: true })
      if (ready) {
        void syncDraftAgentDefaults(agent.id)
      }
    }
  })

  const workspaceMenuItems = (): DropdownItem[] => [
    {
      id: '__chats__',
      label: tr('chat.sidebar.chats'),
      icon: 'message-square',
      selected: !selectedProjectPath(),
      onSelect: () => selectProject(null)
    },
    ...projects().map((proj) => ({
      id: proj.path,
      label: proj.name,
      icon: 'folder' as const,
      selected: selectedProjectPath() === proj.path,
      onSelect: () => selectProject(proj.path)
    })),
    {
      id: '__open_folder__',
      label: tr('common.project.openFolder'),
      icon: 'folder-open',
      separatorBefore: true,
      onSelect: () => {
        void pickWorkspaceFolder()
      }
    }
  ]

  const agentMenuItems = (): DropdownItem[] =>
    enabledAgents().map((agent) => ({
      id: agent.id,
      label: agent.name,
      ...(agent.type === 'deepchat' ? { image: logoDark } : { icon: 'bot' as const }),
      selected: selectedAgentId() === agent.id,
      onSelect: () => selectedAgentId.set(agent.id)
    }))

  return (
    <View testID="new-thread-view" class="flex-1 relative bg-background">
      <View class="absolute right-4 top-2.5 z-10">
        <BaseButton
          testID="new-thread-workspace-toggle"
          accessibilityLabel={tr('chat.workspace.title')}
          onPress={() => toggleSidePanel('workspace')}
          class={
            sidePanelOpen()
              ? nativeMaterialEnabled()
                ? 'h-8 w-8 rounded-full items-center justify-center bg-accent'
                : 'h-8 w-8 rounded-md items-center justify-center bg-accent'
              : nativeMaterialEnabled()
                ? 'h-8 w-8 rounded-full items-center justify-center hover:bg-accent'
                : 'h-8 w-8 rounded-md items-center justify-center hover:bg-accent'
          }
          style={
            nativeMaterialEnabled()
              ? nativeGlassPillStyle({ interactive: true, radius: 999 })
              : { borderCurve: 'continuous' as const }
          }
        >
          <Icon name="folder-tree" size={16} color={token('muted-foreground')} />
        </BaseButton>
      </View>

      <View class="flex-1 items-center justify-center px-6 pb-12">
        <View class="w-full items-center" style={{ maxWidth: 680 }}>
          <Image src={logoDark} style={{ width: 38, height: 38 }} class="rounded-lg mb-3.5" />

          <Text class="text-2xl font-semibold text-foreground mb-6">
            {tr('chat.newThread.title')}
          </Text>

          <ChatComposer inset />

          <View class="w-full mt-2 gap-1">
            <View class="flex-row items-center gap-1">
              <DropdownMenu
                placement="bottom"
                align="start"
                popupTestID="new-thread-project-menu"
                itemTestIDPrefix="new-thread-project-option"
                items={workspaceMenuItems()}
                trigger={
                  <View
                    testID="new-thread-project-trigger"
                    class="h-7 px-2 rounded-md flex-row items-center gap-1.5 transition-colors duration-150 hover:bg-accent"
                    style={{ borderCurve: 'continuous' }}
                  >
                    <Icon
                      testID={`new-thread-project-icon-${selectedProject() ? 'folder' : 'message-square'}`}
                      name={selectedProject() ? 'folder' : 'message-square'}
                      size={14}
                      color={token('muted-foreground')}
                      class={projectsLoaded() ? undefined : 'opacity-45'}
                    />
                    <If when={!projectsLoaded()}>
                      <Skeleton width={56} height={11} class="rounded-full" />
                    </If>
                    <If when={projectsLoaded()}>
                      <Text
                        class="text-xs text-muted-foreground truncate"
                        style={{ maxWidth: 200 }}
                      >
                        {selectedProject()?.name ?? tr('chat.sidebar.chats')}
                      </Text>
                      <If when={isSelectedProjectUnavailable()}>
                        <Icon name="circle-alert" size={14} color={token('warning')} />
                      </If>
                    </If>
                    <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
                  </View>
                }
              />

              <DropdownMenu
                placement="bottom"
                align="start"
                popupTestID="new-thread-agent-menu"
                itemTestIDPrefix="new-thread-agent-option"
                items={agentMenuItems()}
                trigger={
                  <View
                    testID="new-thread-agent-selector"
                    class="h-7 px-2 rounded-md flex-row items-center gap-1.5 transition-colors duration-150 hover:bg-accent"
                    style={{ borderCurve: 'continuous' }}
                  >
                    <If when={selectedAgent().type === 'deepchat'}>
                      <Image
                        testID="new-thread-agent-image"
                        src={logoDark}
                        style={{ width: 14, height: 14 }}
                        class={projectsLoaded() ? 'rounded-sm' : 'rounded-sm opacity-55'}
                      />
                    </If>
                    <If when={selectedAgent().type !== 'deepchat'}>
                      <Icon
                        testID="new-thread-agent-icon-bot"
                        name="bot"
                        size={14}
                        color={token('muted-foreground')}
                        class={projectsLoaded() ? undefined : 'opacity-45'}
                      />
                    </If>
                    <If when={!projectsLoaded()}>
                      <Skeleton width={52} height={11} class="rounded-full" />
                    </If>
                    <If when={projectsLoaded()}>
                      <Text
                        class="text-xs text-muted-foreground truncate"
                        style={{ maxWidth: 160 }}
                      >
                        {selectedAgent().name}
                      </Text>
                    </If>
                    <Icon name="chevron-down" size={12} color={token('muted-foreground')} />
                  </View>
                }
              />
            </View>

            <If when={isSelectedProjectUnavailable() && Boolean(selectedProjectPath())}>
              <View class="flex-row items-center gap-2 px-2">
                <Text class="text-xs text-muted-foreground">
                  {tr('chat.input.workspaceUnavailableTooltip', {
                    path: selectedProjectPath() ?? ''
                  })}
                </Text>
                <BaseButton onPress={() => void pickWorkspaceFolder()}>
                  <Text class="text-xs font-medium text-foreground">
                    {tr('common.project.openFolder')}
                  </Text>
                </BaseButton>
              </View>
            </If>
          </View>
        </View>
      </View>
    </View>
  )
}
