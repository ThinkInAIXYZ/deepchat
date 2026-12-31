import { type TimestampMs, defineEventContract, type } from '../common'
import type { WindowState } from '../domainSchemas'

export const windowStateChangedEvent = defineEventContract({
  name: 'window.state.changed',
  payload: type<WindowState & { version: TimestampMs }>()
})
