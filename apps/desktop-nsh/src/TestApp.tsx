import { mount } from 'nsh'
import { registerNshFeatureSlots } from './bootstrapSlots'
import { AppShell } from './shell/AppShell'

registerNshFeatureSlots()

export function TestApp() {
  return <AppShell autoStartCore={false} autoConnectDesktop={false} />
}

mount(() => <TestApp />)
