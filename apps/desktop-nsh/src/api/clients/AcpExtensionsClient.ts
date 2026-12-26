import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/acp-extensions.events'
import * as routes from '@shared/contracts/routes/acp-extensions.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { AcpElicitationDecision } from '@shared/types/acp-elicitation'
import { getDeepchatBridge } from './core'

export function createAcpExtensionsClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  return {
    inspect: (sessionId: string, agentId: string) =>
      bridge.invoke(routes.acpExtensionsInspectRoute.name, { sessionId, agentId }),
    refreshRateLimits: (sessionId: string) =>
      bridge.invoke(routes.acpRateLimitsRefreshRoute.name, { sessionId }),
    listTasks: (sessionId: string) => bridge.invoke(routes.acpTasksListRoute.name, { sessionId }),
    controlTask: (sessionId: string, taskId: string, action: 'output' | 'cancel') =>
      bridge.invoke(routes.acpTaskControlRoute.name, { sessionId, taskId, action }),
    readHistory: (sessionId: string) =>
      bridge.invoke(routes.acpHistoryReadRoute.name, { sessionId }),
    importHistory: (sessionId: string) =>
      bridge.invoke(routes.acpHistoryImportRoute.name, { sessionId }),
    controlGoal: (
      sessionId: string,
      action: 'set' | 'pause' | 'resume' | 'clear',
      objective?: string
    ) => bridge.invoke(routes.acpGoalControlRoute.name, { sessionId, action, objective }),
    onExtensionsChanged: (
      listener: (event: DeepchatEventPayload<typeof events.acpExtensionsChangedEvent.name>) => void
    ) => bridge.on(events.acpExtensionsChangedEvent.name, listener),
    listElicitations: () => bridge.invoke(routes.acpElicitationListRoute.name, {}),
    respond: (decision: AcpElicitationDecision) =>
      bridge.invoke(
        routes.acpElicitationRespondRoute.name,
        routes.acpElicitationRespondRoute.input.parse(decision)
      ),
    onElicitationChanged: (listener: () => void) =>
      bridge.on(events.acpElicitationChangedEvent.name, listener)
  }
}
