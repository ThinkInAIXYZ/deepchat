import { mount } from 'nsh'
import { registerNshFeatureSlots } from './bootstrapSlots'
import { AppShell } from './shell/AppShell'
import { seedOfflinePreviewCatalog } from './stores/modelCatalogStore'
import { projectsLoaded } from './stores/projectStore'
import { sessionsLoaded } from './stores/sessionStore'

registerNshFeatureSlots()
seedOfflinePreviewCatalog()
sessionsLoaded.set(true)
projectsLoaded.set(true)

export function TestApp() {
  return <AppShell autoStartCore={false} autoConnectDesktop={false} />
}

mount(() => <TestApp />)
