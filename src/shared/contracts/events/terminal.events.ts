import { defineEventContract, type } from '../common'
import { TERMINAL_OUTPUT_CHUNK_MAX } from '../routes/terminal.routes'

export const terminalOutputEvent = defineEventContract({
  name: 'terminal.output',
  payload: type<{
    terminalId: string
    offset: number
    data: string
  }>()
})

export const terminalExitEvent = defineEventContract({
  name: 'terminal.exit',
  payload: type<{
    terminalId: string
    exitCode: number
    signal?: number
  }>()
})
