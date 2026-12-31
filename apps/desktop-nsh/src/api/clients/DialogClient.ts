import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/dialog.events'
import * as routes from '@shared/contracts/routes/dialog.routes'

import type { DialogResponse } from '@shared/types/dialog'
import { getDeepchatBridge } from './core'

export function createDialogClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function handleDialogResponse(response: DialogResponse) {
    await bridge.invoke(routes.dialogRespondRoute.name, response)
  }

  async function handleDialogError(id: string) {
    await bridge.invoke(routes.dialogErrorRoute.name, { id })
  }

  function onRequested(
    listener: (payload: {
      id: string
      title: string
      description?: string
      i18n: boolean
      icon?: { icon: string; class: string }
      buttons: Array<{ key: string; label: string; default?: boolean }>
      timeout: number
      version: number
    }) => void
  ) {
    return bridge.on(events.dialogRequestedEvent.name, listener)
  }

  return {
    handleDialogResponse,
    handleDialogError,
    onRequested
  }
}

export type DialogClient = ReturnType<typeof createDialogClient>
