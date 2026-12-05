import type { DeepchatBridge } from '@shared/contracts/bridge'
import type { DeepchatEventPayload } from '@shared/contracts/events'
import * as events from '@shared/contracts/events/startup.events'
import * as routes from '@shared/contracts/routes/startup.routes'

import { getDeepchatBridge } from './core'

export function createStartupClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getBootstrap() {
    const result = await bridge.invoke(routes.startupGetBootstrapRoute.name, {})
    return result.bootstrap
  }

  function onWorkloadChanged(
    listener: (payload: DeepchatEventPayload<'startup.workload.changed'>) => void
  ) {
    return bridge.on(events.startupWorkloadChangedEvent.name, listener)
  }

  return {
    getBootstrap,
    onWorkloadChanged
  }
}

export type StartupClient = ReturnType<typeof createStartupClient>
