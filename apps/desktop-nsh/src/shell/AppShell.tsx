import { cleanup, Text, View } from 'nsh'
import { ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { Window } from 'nsh/desktop'
import { bootstrapNshCore, coreStatus, installNshApiBridge, onHostRequest } from '../api'
import {
  hydrateAppearanceFromCore,
  openSettingsSection,
  settingsWindowOpen,
  unlockWindowOpen
} from '../stores/app'
import { loadSessionMessages, subscribeChatStreamEvents } from '../stores/chatStreamStore'
import { loadModelCatalog, onboardingRequired } from '../stores/modelCatalogStore'
import { loadProjectsAndAgents } from '../stores/projectStore'
import {
  activeSessionId,
  loadSessions,
  selectSession,
  sessions,
  startNewThread
} from '../stores/sessionStore'
import {
  cliApprovalSlot,
  commandPaletteOpen,
  freefallGuideSlot,
  mcpOverlaysSlot,
  pluginsHubOpen,
  pluginsHubSlot,
  settingsWindowSlot,
  sidebarOpen,
  sidePanelOpen,
  sidePanelSlot,
  tapeInspectorOpen,
  tapeInspectorSlot,
  toggleSidebar,
  toggleSidePanel,
  traceDialogSlot
} from '../stores/uiLayoutStore'
import { Button, CommandPalette, Dialog, ToastViewport, tr, type CommandItem } from '../ui'
import { ChatView } from '../features/chat/ChatView'
import { NewThreadView } from '../features/chat/NewThreadView'
import { WelcomeView } from '../features/onboarding/WelcomeView'
import { Sidebar } from '../features/sidebar/Sidebar'
import { DatabaseUnlockDialog, pendingUnlockRequest } from './DatabaseUnlockDialog'
import { installDesktopIntegration } from './DesktopIntegration'
import { TitleBar } from './TitleBar'

export interface AppShellProps {
  autoConnectDesktop?: boolean
  autoStartCore?: boolean
}

function hydrateAllFromCore(): void {
  void hydrateAppearanceFromCore()
  void loadSessions()
  void loadModelCatalog()
  void loadProjectsAndAgents()
}

export function AppShell(props: AppShellProps) {
  installNshApiBridge()

  const stopStream = subscribeChatStreamEvents()
  const stopHostReq = onHostRequest((req) => {
    if (req.method === 'database.requestUnlock' || req.method === 'database.requestRecovery') {
      pendingUnlockRequest.set(req)
      unlockWindowOpen.set(true)
    }
  })
  const stopDesktop = props.autoConnectDesktop === false ? () => {} : installDesktopIntegration()

  cleanup(() => {
    stopStream()
    stopHostReq()
    stopDesktop()
  })

  if (coreStatus().state === 'ready') {
    hydrateAllFromCore()
  } else if (props.autoStartCore && coreStatus().state === 'stopped') {
    void bootstrapNshCore()
      .then(() => {
        hydrateAllFromCore()
      })
      .catch((error) => {
        console.warn('[AppShell] Headless Core auto-bootstrap failed:', error)
      })
  }

  const commandItems = (): CommandItem[] => [
    ...sessions()
      .slice(0, 30)
      .map((s) => ({
        id: `session::${s.id}`,
        label: s.title,
        group: tr('chat.spotlight.kind.session')
      })),
    {
      id: 'new-chat',
      label: tr('common.newChat'),
      group: tr('chat.spotlight.kind.action'),
      shortcut: 'mod+n'
    },
    {
      id: 'toggle-sidebar',
      label: tr('chat.sidebar.collapseSidebar'),
      group: tr('chat.spotlight.kind.action'),
      shortcut: 'mod+b'
    },
    {
      id: 'toggle-workspace',
      label: tr('chat.workspace.title'),
      group: tr('chat.spotlight.kind.action'),
      shortcut: 'mod+\\'
    },
    {
      id: 'open-inspector',
      label: 'Tape Inspector',
      group: tr('chat.spotlight.kind.action')
    },
    {
      id: 'open-plugins',
      label: tr('routes.plugins'),
      group: tr('chat.spotlight.kind.setting')
    },
    {
      id: 'open-settings',
      label: tr('routes.settings'),
      group: tr('chat.spotlight.kind.setting'),
      shortcut: 'mod+,'
    }
  ]

  const renderMainStage = () => (
    <View class="flex-1 bg-background">
      <If when={onboardingRequired()}>
        <WelcomeView />
      </If>
      <If when={!onboardingRequired() && !activeSessionId()}>
        <NewThreadView />
      </If>
      <If when={!onboardingRequired() && Boolean(activeSessionId())}>
        <ChatView />
      </If>
    </View>
  )

  return (
    <>
      <Window
        id="main"
        title="DeepChat"
        defaultSize={{ width: 1200, height: 800 }}
        minSize={{ width: 880, height: 600 }}
        titleBar={{ style: 'hidden' }}
      >
        <View class="flex-1 bg-sidebar">
          <TitleBar />
          <View class="flex-1 flex-row pb-2 pr-2">
            <View style={{ width: sidebarOpen() ? 260 : 48 }}>
              <Sidebar />
            </View>

            <View class="flex-1 rounded-xl border border-border bg-background overflow-hidden flex-row">
              <If when={!sidePanelOpen()}>{renderMainStage()}</If>

              <If when={sidePanelOpen()}>
                <ResizablePanelGroup
                  axis="horizontal"
                  class="flex-1"
                  handleClass="w-px bg-border hover:bg-primary/40"
                >
                  <ResizablePanel minSize={420}>{renderMainStage()}</ResizablePanel>

                  <ResizablePanel size={420} minSize={300} maxSize={680}>
                    <View class="flex-1 border-l border-border bg-card">
                      <If when={sidePanelSlot()}>{(render) => render()()}</If>
                      <If when={!sidePanelSlot()}>
                        <View class="flex-1 items-center justify-center p-6">
                          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                        </View>
                      </If>
                    </View>
                  </ResizablePanel>
                </ResizablePanelGroup>
              </If>
            </View>
          </View>

          <CommandPalette
            open={commandPaletteOpen()}
            testID="global-command-palette"
            placeholder={tr('chat.spotlight.placeholder')}
            items={commandItems()}
            onSelect={(id) => {
              if (id === 'new-chat') startNewThread()
              else if (id === 'toggle-sidebar') toggleSidebar()
              else if (id === 'toggle-workspace') toggleSidePanel('workspace')
              else if (id === 'open-inspector') tapeInspectorOpen.update((v) => !v)
              else if (id === 'open-plugins') pluginsHubOpen.set(true)
              else if (id === 'open-settings') openSettingsSection('common')
              else if (id.startsWith('session::')) {
                const sid = id.slice('session::'.length)
                selectSession(sid)
                void loadSessionMessages(sid)
              }
            }}
            onClose={() => commandPaletteOpen.set(false)}
          />

          <If when={pluginsHubOpen() ? pluginsHubSlot() : null}>
            {(render) => (
              <Dialog
                open={pluginsHubOpen()}
                title={tr('routes.plugins')}
                width={880}
                onClose={() => pluginsHubOpen.set(false)}
              >
                {render()()}
              </Dialog>
            )}
          </If>

          <If when={tapeInspectorOpen() ? tapeInspectorSlot() : null}>
            {(render) => (
              <Dialog
                open={tapeInspectorOpen()}
                title="Tape Inspector"
                width={920}
                onClose={() => tapeInspectorOpen.set(false)}
              >
                {render()()}
              </Dialog>
            )}
          </If>

          <If when={traceDialogSlot()}>{(render) => render()()}</If>
          <If when={freefallGuideSlot()}>{(render) => render()()}</If>
          <If when={cliApprovalSlot()}>{(render) => render()()}</If>
          <If when={mcpOverlaysSlot()}>{(render) => render()()}</If>

          <ToastViewport />
        </View>
      </Window>

      <Window
        id="settings"
        title={tr('routes.settings')}
        open={settingsWindowOpen()}
        defaultSize={{ width: 980, height: 680 }}
        minSize={{ width: 760, height: 520 }}
        titleBar={{ style: 'hidden' }}
        onOpenChange={(ev) => settingsWindowOpen.set(ev.open)}
      >
        <View class="flex-1 bg-sidebar">
          <If when={settingsWindowOpen() && Boolean(settingsWindowSlot())}>
            <View class="flex-1">{settingsWindowSlot()?.()}</View>
          </If>
          <If when={!settingsWindowSlot()}>
            <View class="flex-1 items-center justify-center gap-3 p-6">
              <Text class="text-sm font-medium text-foreground">{tr('routes.settings')}</Text>
              <Button
                variant="outline"
                label={tr('common.close')}
                onPress={() => settingsWindowOpen.set(false)}
              />
            </View>
          </If>
        </View>
      </Window>

      <Window
        id="unlock"
        title="Unlock DeepChat"
        kind="dialog"
        open={unlockWindowOpen()}
        defaultSize={{ width: 440, height: 280 }}
        onOpenChange={(ev) => unlockWindowOpen.set(ev.open)}
      >
        <DatabaseUnlockDialog />
      </Window>
    </>
  )
}
