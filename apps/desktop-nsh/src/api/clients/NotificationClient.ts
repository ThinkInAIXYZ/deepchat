import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/notification.events'
import * as routes from '@shared/contracts/routes/notification.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import { getDeepchatBridge } from './core'

export const createNotificationClient = (bridge: DeepchatBridge = getDeepchatBridge()) => ({
  onSemanticNotification: (
    listener: (payload: DeepchatEventPayload<typeof events.semanticNotificationEvent.name>) => void
  ) => bridge.on(events.semanticNotificationEvent.name, listener),

  notifyRendererReady: async (): Promise<boolean> => {
    const result = await bridge.invoke(routes.notificationRendererReadyRoute.name, {})
    return result.ready
  },

  acknowledgePresentation: async (episodeId: string): Promise<boolean> => {
    const result = await bridge.invoke(routes.notificationAcknowledgePresentationRoute.name, {
      episodeId
    })
    return result.accepted
  }
})

export type NotificationClient = ReturnType<typeof createNotificationClient>
