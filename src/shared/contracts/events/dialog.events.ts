import type { DialogRequest } from '../routes/dialog.routes'
import { defineEventContract, type } from '../common'

export const dialogRequestedEvent = defineEventContract({
  name: 'dialog.requested',
  payload: type<DialogRequest & { version: number }>()
})
