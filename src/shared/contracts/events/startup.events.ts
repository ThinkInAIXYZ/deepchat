import { type StartupWorkloadChangedPayload, defineEventContract, type } from '../common'

export const startupWorkloadChangedEvent = defineEventContract({
  name: 'startup.workload.changed',
  payload: type<StartupWorkloadChangedPayload>()
})
