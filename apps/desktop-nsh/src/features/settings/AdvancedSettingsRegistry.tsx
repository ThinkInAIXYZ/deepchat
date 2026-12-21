import type { JSX } from 'nsh'
import { AcpAndAgentsPage } from './pages/AcpAndAgentsPage'
import { CronJobsPage } from './pages/CronJobsPage'
import { DashboardAndDebugPage } from './pages/DashboardAndDebugPage'
import { DataAndSyncPage } from './pages/DataAndSyncPage'
import { DeepChatAgentsPage } from './pages/DeepChatAgentsPage'
import { KnowledgeBasePage } from './pages/KnowledgeBasePage'
import { MemorySettingsPage } from './pages/MemorySettingsPage'
import { NotificationsHooksPage } from './pages/NotificationsHooksPage'
import { OcrAndToolchainsPage } from './pages/OcrAndToolchainsPage'
import { RemoteControlPage } from './pages/RemoteControlPage'

export function renderAdvancedSettingsPage(sectionId: string): JSX.Element | null {
  switch (sectionId) {
    case 'memory':
      return <MemorySettingsPage />
    case 'knowledge':
      return <KnowledgeBasePage />
    case 'agents':
      return <DeepChatAgentsPage />
    case 'acp':
      return <AcpAndAgentsPage />
    case 'remote':
      return <RemoteControlPage />
    case 'cron':
      return <CronJobsPage />
    case 'notifications':
      return <NotificationsHooksPage />
    case 'data':
      return <DataAndSyncPage />
    case 'ocr':
      return <OcrAndToolchainsPage />
    case 'dashboard':
      return <DashboardAndDebugPage />
    default:
      return null
  }
}
