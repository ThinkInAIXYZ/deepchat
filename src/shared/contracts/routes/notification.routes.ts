import { defineRouteContract, type } from '../common'

export const notificationRendererReadyRoute = defineRouteContract({
  name: 'notification.rendererReady',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ ready: boolean }>()
})

export const notificationAcknowledgePresentationRoute = defineRouteContract({
  name: 'notification.acknowledgePresentation',
  input: type<{ episodeId: string }>(),
  output: type<{ accepted: boolean }>()
})
