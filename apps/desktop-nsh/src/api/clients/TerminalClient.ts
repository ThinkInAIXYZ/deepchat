import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/terminal.events'
import * as routes from '@shared/contracts/routes/terminal.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import { getDeepchatBridge } from './core'

export interface TerminalOpenInput {
  sessionId: string
  cols: number
  rows: number
  draftWorkdir?: string
}

export function createTerminalClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  const attach = (input: TerminalOpenInput) => bridge.invoke(routes.terminalAttachRoute.name, input)

  const restart = (input: TerminalOpenInput) =>
    bridge.invoke(routes.terminalRestartRoute.name, input)

  const sendInput = (terminalId: string, data: string) =>
    bridge.invoke(routes.terminalInputRoute.name, { terminalId, data })

  const resize = (terminalId: string, cols: number, rows: number) =>
    bridge.invoke(routes.terminalResizeRoute.name, { terminalId, cols, rows })

  const kill = (terminalId: string) => bridge.invoke(routes.terminalKillRoute.name, { terminalId })

  const onOutput = (
    listener: (payload: DeepchatEventPayload<typeof events.terminalOutputEvent.name>) => void
  ) => bridge.on(events.terminalOutputEvent.name, listener)

  const onExit = (
    listener: (payload: DeepchatEventPayload<typeof events.terminalExitEvent.name>) => void
  ) => bridge.on(events.terminalExitEvent.name, listener)

  return { attach, restart, sendInput, resize, kill, onOutput, onExit }
}

export type TerminalClient = ReturnType<typeof createTerminalClient>
