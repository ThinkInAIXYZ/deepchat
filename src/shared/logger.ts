import { is } from '@electron-toolkit/utils'

export const originalConsole = {
  log: console.log.bind(console),
  error: console.error.bind(console),
  warn: console.warn.bind(console),
  info: console.info.bind(console),
  debug: console.debug.bind(console),
  trace: console.trace.bind(console)
}

const debug = (...params: unknown[]): void => {
  if (is.dev) originalConsole.debug(...params)
}

const logger = {
  error: originalConsole.error,
  warn: originalConsole.warn,
  info: originalConsole.info,
  verbose: debug,
  debug,
  silly: debug,
  log: originalConsole.info
}

export default logger
