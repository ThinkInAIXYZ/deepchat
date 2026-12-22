import { mount } from 'nsh'
import { offlinePreviewMode } from './api'
import { registerNshFeatureSlots } from './bootstrapSlots'
import { seedOfflineWorkspaceDemo } from './features/sidepanel/workspace/useWorkspaceSync'
import { AppShell } from './shell/AppShell'
import { seedOfflinePreviewCatalog } from './stores/modelCatalogStore'
import { projectsLoaded } from './stores/projectStore'
import { sessionsLoaded } from './stores/sessionStore'

offlinePreviewMode.set(true)
registerNshFeatureSlots()
seedOfflinePreviewCatalog()
seedOfflineWorkspaceDemo()
sessionsLoaded.set(true)
projectsLoaded.set(true)

export function TestApp() {
  return <AppShell autoStartCore={false} autoConnectDesktop={false} />
}

mount(() => <TestApp />)
