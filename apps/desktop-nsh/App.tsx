import { mount } from 'nsh'
import { installNshApiBridge } from './src/api'
import { CliApprovalDialog } from './src/features/cli/CliApprovalDialog'
import { AgentPreviewPip } from './src/features/computer-use/AgentPreviewPip'
import { FreefallPermissionGuideDialog } from './src/features/computer-use/FreefallPermissionGuideDialog'
import { TapeInspectorPanel } from './src/features/inspector/TapeInspectorPanel'
import { TraceDialog } from './src/features/inspector/TraceDialog'
import { McpOverlaysHost } from './src/features/mcp/McpOverlaysHost'
import { InteractiveArtifactPreviewWindow, MermaidBlock } from './src/features/mermaid/MermaidBlock'
import { PluginsHubView } from './src/features/plugins-hub/PluginsHubView'
import { renderAdvancedSettingsPage } from './src/features/settings/AdvancedSettingsRegistry'
import { updaterCardSlot } from './src/features/settings/pages/AboutPage'
import { advancedSettingsPageSlot, SettingsWindow } from './src/features/settings/SettingsWindow'
import { BrowserPanel } from './src/features/sidepanel/browser/BrowserPanel'
import { ChatSidePanel } from './src/features/sidepanel/ChatSidePanel'
import { UpdateManager } from './src/features/updater/UpdateManager'
import { AppShell } from './src/shell/AppShell'
import { mermaidCustomRenderer } from './src/stores/chatStreamStore'
import {
  browserPanelSlot,
  cliApprovalSlot,
  freefallGuideSlot,
  mcpOverlaysSlot,
  pluginsHubSlot,
  settingsWindowSlot,
  sidePanelSlot,
  tapeInspectorSlot,
  traceDialogSlot
} from './src/stores/uiLayoutStore'

installNshApiBridge()
sidePanelSlot.set(() => <ChatSidePanel />)
browserPanelSlot.set(() => <BrowserPanel />)
settingsWindowSlot.set(() => <SettingsWindow />)
advancedSettingsPageSlot.set(renderAdvancedSettingsPage)
pluginsHubSlot.set(() => <PluginsHubView />)
tapeInspectorSlot.set(() => <TapeInspectorPanel />)
traceDialogSlot.set(() => <TraceDialog />)
mermaidCustomRenderer.set((code, blockId) => <MermaidBlock code={code} blockId={blockId} />)
freefallGuideSlot.set(() => (
  <>
    <FreefallPermissionGuideDialog />
    <AgentPreviewPip />
    <InteractiveArtifactPreviewWindow />
  </>
))
cliApprovalSlot.set(() => <CliApprovalDialog />)
mcpOverlaysSlot.set(() => <McpOverlaysHost />)
updaterCardSlot.set(() => <UpdateManager />)

export function App() {
  return <AppShell />
}

mount(() => <App />)
