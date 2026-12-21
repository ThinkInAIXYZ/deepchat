import { mount } from 'nsh'
import { installNshApiBridge } from './src/api'
import { TapeInspectorPanel } from './src/features/inspector/TapeInspectorPanel'
import { TraceDialog } from './src/features/inspector/TraceDialog'
import { PluginsHubView } from './src/features/plugins-hub/PluginsHubView'
import { renderAdvancedSettingsPage } from './src/features/settings/AdvancedSettingsRegistry'
import { advancedSettingsPageSlot, SettingsWindow } from './src/features/settings/SettingsWindow'
import { ChatSidePanel } from './src/features/sidepanel/ChatSidePanel'
import { AppShell } from './src/shell/AppShell'
import {
  pluginsHubSlot,
  settingsWindowSlot,
  sidePanelSlot,
  tapeInspectorSlot,
  traceDialogSlot
} from './src/stores/uiLayoutStore'

installNshApiBridge()
sidePanelSlot.set(() => <ChatSidePanel />)
settingsWindowSlot.set(() => <SettingsWindow />)
advancedSettingsPageSlot.set(renderAdvancedSettingsPage)
pluginsHubSlot.set(() => <PluginsHubView />)
tapeInspectorSlot.set(() => <TapeInspectorPanel />)
traceDialogSlot.set(() => <TraceDialog />)

export function App() {
  return <AppShell />
}

mount(() => <App />)
