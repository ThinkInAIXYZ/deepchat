import { Storage } from 'nsh'
import { installNshApiBridge, offlinePreviewMode } from './api'
import { CliApprovalDialog } from './features/cli/CliApprovalDialog'
import { FreefallPermissionGuideDialog } from './features/computer-use/FreefallPermissionGuideDialog'
import { TapeInspectorPanel } from './features/inspector/TapeInspectorPanel'
import { TraceDialog } from './features/inspector/TraceDialog'
import { McpOverlaysHost } from './features/mcp/McpOverlaysHost'
import {
  InfographicBlock,
  InteractiveArtifactPreviewWindow,
  MermaidBlock
} from './features/mermaid/MermaidBlock'
import { PluginsHubView } from './features/plugins-hub/PluginsHubView'
import { renderAdvancedSettingsPage } from './features/settings/AdvancedSettingsRegistry'
import { updaterCardSlot } from './features/settings/pages/AboutPage'
import { advancedSettingsPageSlot, SettingsWindow } from './features/settings/SettingsWindow'
import { BrowserPanel } from './features/sidepanel/browser/BrowserPanel'
import { ChatSidePanel } from './features/sidepanel/ChatSidePanel'
import { ToolchainMissingBanner } from './features/toolchains/ToolchainMissingBanner'
import { scheduleStartupUpdateCheck, UpdateManager } from './features/updater/UpdateManager'
import {
  infographicCustomRenderer,
  mermaidCustomRenderer,
  messagesBySession
} from './stores/chatStreamStore'
import { onboardingRequired } from './stores/modelCatalogStore'
import { activeSessionId, sessions } from './stores/sessionStore'
import {
  browserPanelSlot,
  cliApprovalSlot,
  freefallGuideSlot,
  mcpOverlaysSlot,
  pluginsHubSlot,
  settingsWindowSlot,
  sidePanelSlot,
  startupUpdateCheckSlot,
  tapeInspectorSlot,
  toolchainMissingBannerSlot,
  traceDialogSlot
} from './stores/uiLayoutStore'

let registered = false

export function registerNshFeatureSlots(): void {
  if (registered) return
  registered = true
  installNshApiBridge()
  sidePanelSlot.set(() => <ChatSidePanel />)
  browserPanelSlot.set(() => <BrowserPanel />)
  settingsWindowSlot.set(() => <SettingsWindow />)
  advancedSettingsPageSlot.set(renderAdvancedSettingsPage)
  pluginsHubSlot.set(() => <PluginsHubView />)
  tapeInspectorSlot.set(() => <TapeInspectorPanel />)
  traceDialogSlot.set(() => <TraceDialog />)
  mermaidCustomRenderer.set((code, blockId) => <MermaidBlock code={code} blockId={blockId} />)
  infographicCustomRenderer.set((code, blockId) => (
    <InfographicBlock code={code} blockId={blockId} />
  ))
  freefallGuideSlot.set(() => (
    <>
      <FreefallPermissionGuideDialog />
      <InteractiveArtifactPreviewWindow />
    </>
  ))
  cliApprovalSlot.set(() => <CliApprovalDialog />)
  mcpOverlaysSlot.set(() => <McpOverlaysHost />)
  updaterCardSlot.set((props) => <UpdateManager channel={props.channel} />)
  startupUpdateCheckSlot.set(scheduleStartupUpdateCheck)
  toolchainMissingBannerSlot.set(() => <ToolchainMissingBanner />)

  // Standalone offline UI test hooks (strictly gated on TestApp `offlinePreviewMode`).
  if (offlinePreviewMode()) {
    void Storage.getItem('deepchat.nsh.test.seedOnboarding')
      .then((flag) => {
        if (flag === '1') {
          onboardingRequired.set(true)
        }
      })
      .catch(() => {})

    void Storage.getItem('deepchat.nsh.test.seedDiagrams')
      .then((flag) => {
        if (flag !== '1') return
        const sid = 'test-diagrams-session-1'
        const now = Date.now()
        const markdown = [
          'Here are the rendered diagrams:',
          '',
          '```mermaid',
          'flowchart LR',
          '    A[Earth] --> B[Moon]',
          '    B --> C[Mars]',
          '```',
          '',
          '```infographic',
          'title FruitCount',
          'Apples 92',
          'Pears 55',
          '```',
          '',
          '```mermaid',
          'sankey-beta',
          '    Alpha,Beta,12',
          '```'
        ].join('\n')
        sessions.update((list) => [
          {
            id: sid,
            title: 'Diagram Preview',
            agentId: 'deepchat',
            projectDir: null,
            providerId: 'openai',
            modelId: 'gpt-5',
            isPinned: false,
            updatedAt: now,
            status: 'idle',
            isGenerating: false
          },
          ...list.filter((item) => item.id !== sid)
        ])
        messagesBySession.update((map) => ({
          ...map,
          [sid]: [
            {
              id: 'test-diag-user-1',
              sessionId: sid,
              role: 'user',
              orderSeq: 1,
              createdAt: now - 1000,
              blocks: [{ id: 'test-diag-u-blk', type: 'content', content: 'Show diagrams' }]
            },
            {
              id: 'test-diag-assistant-1',
              sessionId: sid,
              role: 'assistant',
              status: 'sent',
              orderSeq: 2,
              createdAt: now,
              updatedAt: now,
              isStreaming: false,
              providerId: 'openai',
              modelId: 'gpt-5',
              modelName: 'GPT-5',
              blocks: [
                {
                  id: 'u01-diagrams-blk',
                  type: 'content',
                  status: 'success',
                  content: markdown
                }
              ]
            }
          ]
        }))
        activeSessionId.set(sid)
      })
      .catch(() => {})
  }
}
