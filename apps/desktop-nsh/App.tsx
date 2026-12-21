import { mount } from 'nsh'
import { installNshApiBridge } from './src/api'
import { SettingsWindow } from './src/features/settings/SettingsWindow'
import { ChatSidePanel } from './src/features/sidepanel/ChatSidePanel'
import { AppShell } from './src/shell/AppShell'
import { settingsWindowSlot, sidePanelSlot } from './src/stores/uiLayoutStore'

installNshApiBridge()
sidePanelSlot.set(() => <ChatSidePanel />)
settingsWindowSlot.set(() => <SettingsWindow />)

export function App() {
  return <AppShell />
}

mount(() => <App />)
