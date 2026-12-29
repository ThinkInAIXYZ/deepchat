import type { SemanticNotificationDelivery } from '../../notifications/semanticNotification'
import { defineEventContract, type } from '../common'

export const semanticNotificationEvent = defineEventContract({
  name: 'notification.semantic',
  payload: type<SemanticNotificationDelivery>()
})
