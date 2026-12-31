import { defineRouteContract, type } from '../common'

export const TERMINAL_INPUT_CHUNK_MAX = 16_384

export const TERMINAL_OUTPUT_CHUNK_MAX = 65_536

type TerminalDimension = { cols: number; rows: number }

export type TerminalStatus = 'running' | 'exited'

export type TerminalSnapshot = {
  terminalId: string
  cwd: string
  shell: string
  replay: string
  outputEnd: number
  status: TerminalStatus
  exitCode?: number
}

type TerminalOpenInput = TerminalDimension & { sessionId: string; draftWorkdir?: string }

export const terminalAttachRoute = defineRouteContract({
  name: 'terminal.attach',
  input: type<TerminalOpenInput>(),
  output: type<TerminalSnapshot>()
})

export const terminalRestartRoute = defineRouteContract({
  name: 'terminal.restart',
  input: type<TerminalOpenInput>(),
  output: type<TerminalSnapshot>()
})

export const terminalInputRoute = defineRouteContract({
  name: 'terminal.input',
  input: type<{ terminalId: string; data: string }>(),
  output: type<{ sent: true }>()
})

export const terminalResizeRoute = defineRouteContract({
  name: 'terminal.resize',
  input: type<TerminalDimension & { terminalId: string }>(),
  output: type<{ resized: boolean }>()
})

export const terminalKillRoute = defineRouteContract({
  name: 'terminal.kill',
  input: type<{ terminalId: string }>(),
  output: type<{ killed: boolean }>()
})
