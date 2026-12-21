import { cleanup, Text, View } from 'nsh'
import { ResizablePanel, ResizablePanelGroup } from 'nsh/base'
import { Window } from 'nsh/desktop'
import { bootstrapNshCore, coreStatus, installNshApiBridge, onHostRequest } from '../api'
import { openSettingsSection, settingsWindowOpen, unlockWindowOpen } from '../stores/app'
import { createNewSession, loadSessions } from '../stores/sessionStore'
import { loadModelCatalog, onboardingRequired } from '../stores/modelCatalogStore'
import { subscribeChatStreamEvents } from '../stores/chatStreamStore'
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
import { Button, CommandPalette, Dialog, ToastViewport } from '../ui'
import { WelcomeView } from '../features/onboarding/WelcomeView'
import { Sidebar } from '../features/sidebar/Sidebar'
import { ChatView } from '../features/chat/ChatView'
import { installDesktopIntegration } from './DesktopIntegration'
import { DatabaseUnlockDialog, pendingUnlockRequest } from './DatabaseUnlockDialog'
import { TitleBar } from './TitleBar'

export interface AppShellProps {
  autoConnectDesktop?: boolean
  autoStartCore?: boolean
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
    void loadSessions()
    void loadModelCatalog()
  } else if (props.autoStartCore && coreStatus().state === 'stopped') {
    void bootstrapNshCore()
      .then(() => {
        void loadSessions()
        void loadModelCatalog()
      })
      .catch((error) => {
        console.warn('[AppShell] Headless Core auto-bootstrap failed:', error)
      })
  }

  return (
    <>
      <Window
        id="main"
        title="DeepChat"
        defaultSize={{ width: 1200, height: 800 }}
        minSize={{ width: 880, height: 600 }}
        titleBar={{ style: 'hidden' }}
      >
        <View class="flex-1 bg-background">
          <TitleBar />
          <View class="flex-1 flex-row">
            <ResizablePanelGroup
              axis="horizontal"
              class="flex-1"
              handleClass="w-1 bg-border hover:bg-primary/40"
            >
              <ResizablePanel visible={sidebarOpen()} size={260} minSize={200} maxSize={380}>
                <Sidebar />
              </ResizablePanel>

              <ResizablePanel minSize={420}>
                <View class="flex-1 bg-background">
                  <If when={onboardingRequired()}>
                    <WelcomeView />
                  </If>
                  <If when={!onboardingRequired()}>
                    <ChatView />
                  </If>
                </View>
              </ResizablePanel>

              <ResizablePanel visible={sidePanelOpen()} size={420} minSize={300} maxSize={680}>
                <View class="flex-1 border-l border-border bg-card">
                  <If when={sidePanelSlot()}>{(render) => render()()}</If>
                  <If when={!sidePanelSlot()}>
                    <View class="flex-1 items-center justify-center p-6">
                      <Text class="text-xs text-muted-foreground">Workspace panel loading...</Text>
                    </View>
                  </If>
                </View>
              </ResizablePanel>
            </ResizablePanelGroup>
          </View>

          <CommandPalette
            open={commandPaletteOpen()}
            testID="global-command-palette"
            items={[
              { id: 'new-chat', label: 'New Chat', shortcut: 'mod+n' },
              { id: 'toggle-sidebar', label: 'Toggle Sidebar', shortcut: 'mod+b' },
              { id: 'toggle-workspace', label: 'Toggle Workspace Panel', shortcut: 'mod+\\' },
              { id: 'open-terminal', label: 'Open Terminal', shortcut: 'mod+j' },
              { id: 'open-plugins', label: 'Open Plugins Hub' },
              { id: 'open-settings', label: 'Open Settings', shortcut: 'mod+,' }
            ]}
            onSelect={(id) => {
              if (id === 'new-chat') void createNewSession()
              else if (id === 'toggle-sidebar') toggleSidebar()
              else if (id === 'toggle-workspace') toggleSidePanel('workspace')
              else if (id === 'open-terminal') toggleSidePanel('terminal')
              else if (id === 'open-plugins') pluginsHubOpen.set(true)
              else if (id === 'open-settings') openSettingsSection('common')
            }}
            onClose={() => commandPaletteOpen.set(false)}
          />

          <If when={pluginsHubOpen() ? pluginsHubSlot() : null}>
            {(render) => (
              <Dialog
                open={pluginsHubOpen()}
                title="Plugins & Skills Hub"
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
        title="DeepChat Settings"
        open={settingsWindowOpen()}
        defaultSize={{ width: 960, height: 680 }}
        minSize={{ width: 760, height: 520 }}
        onOpenChange={(ev) => settingsWindowOpen.set(ev.open)}
      >
        <View class="flex-1 bg-background">
          <If when={settingsWindowSlot()}>{(render) => render()()}</If>
          <If when={!settingsWindowSlot()}>
            <View class="flex-1 items-center justify-center gap-3 p-6">
              <Text class="text-sm font-medium text-foreground">DeepChat Settings</Text>
              <Button
                variant="outline"
                label="Close"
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
