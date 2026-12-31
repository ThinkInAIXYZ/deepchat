import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/acp-auth.events'
import * as routes from '@shared/contracts/routes/acp-auth.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import { getDeepchatBridge } from './core'

export function createAcpAuthClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  const inspect = (agentId: string, workdir?: string) =>
    bridge.invoke(routes.acpAuthInspectRoute.name, { agentId, workdir })

  const start = (challengeId: string, methodId: string) =>
    bridge.invoke(routes.acpAuthStartRoute.name, { challengeId, methodId })

  const sendInput = (runId: string, data: string) =>
    bridge.invoke(routes.acpAuthInputRoute.name, { runId, data })

  const cancel = (runId: string) => bridge.invoke(routes.acpAuthCancelRoute.name, { runId })

  const getStatus = (challengeId: string) =>
    bridge.invoke(routes.acpAuthStatusRoute.name, { challengeId })

  const onOutput = (
    listener: (payload: DeepchatEventPayload<typeof events.acpAuthOutputEvent.name>) => void
  ) => bridge.on(events.acpAuthOutputEvent.name, listener)

  const onStateChanged = (
    listener: (payload: DeepchatEventPayload<typeof events.acpAuthStateChangedEvent.name>) => void
  ) => bridge.on(events.acpAuthStateChangedEvent.name, listener)

  return { inspect, start, sendInput, cancel, getStatus, onOutput, onStateChanged }
}

export type AcpAuthClient = ReturnType<typeof createAcpAuthClient>
