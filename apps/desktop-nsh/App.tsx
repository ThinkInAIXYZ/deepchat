import { mount } from 'nsh'
import { registerNshFeatureSlots } from './src/bootstrapSlots'
import { AppShell } from './src/shell/AppShell'

registerNshFeatureSlots()

export function App() {
  return <AppShell autoStartCore />
}

mount(() => <App />)
