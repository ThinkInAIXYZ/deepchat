import { installNshApiBridge } from './api'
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
import { infographicCustomRenderer, mermaidCustomRenderer } from './stores/chatStreamStore'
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
}
