import type { DialogButton, DialogIcon } from '@shared/types/dialog'
import { type EntityId, defineRouteContract, type } from '../common'

export const dialogRespondRoute = defineRouteContract({
  name: 'dialog.respond',
  input: type<{ id: EntityId; button: string }>(),
  output: type<{ handled: true }>()
})

export const dialogErrorRoute = defineRouteContract({
  name: 'dialog.error',
  input: type<{ id: EntityId }>(),
  output: type<{ handled: true }>()
})

export type DialogRequest = {
  id: EntityId
  title: string
  description?: string
  i18n: boolean
  icon?: DialogIcon
  buttons: DialogButton[]
  timeout: number
}
