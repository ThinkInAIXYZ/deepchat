import { defineEventContract, type } from '../common'

export const acpElicitationChangedEvent = defineEventContract({
  name: 'acp.elicitation.changed',
  payload: type<{ version: number }>()
})

export const acpExtensionsChangedEvent = defineEventContract({
  name: 'acp.extensions.changed',
  payload: type<{
    conversationId: string
    agentId: string
    revision: number
  }>()
})
