import { mount } from 'nsh'
import { installNshApiBridge } from './src/api'
import { ChatSidePanel } from './src/features/sidepanel/ChatSidePanel'
import { AppShell } from './src/shell/AppShell'
import { sidePanelSlot } from './src/stores/uiLayoutStore'

installNshApiBridge()
sidePanelSlot.set(() => <ChatSidePanel />)

export function App() {
  return <AppShell />
}

mount(() => <App />)
