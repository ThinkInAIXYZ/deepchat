export const originalConsole = {
  log: console.log.bind(console),
  error: console.error.bind(console),
  warn: console.warn.bind(console),
  info: console.info.bind(console),
  debug: console.debug.bind(console),
  trace: console.trace.bind(console)
}

function isDevRuntime(): boolean {
  if (typeof process === 'undefined' || !process.env) {
    return false
  }
  if (process.env.DEEPCHAT_PACKAGED === '1' || process.env.NODE_ENV === 'production') {
    return false
  }
  const proc = process as NodeJS.Process & { defaultApp?: boolean; resourcesPath?: string }
  if (
    typeof proc.resourcesPath === 'string' &&
    !proc.defaultApp &&
    process.env.NODE_ENV !== 'development'
  ) {
    return false
  }
  return true
}

const debug = (...params: unknown[]): void => {
  if (isDevRuntime()) originalConsole.debug(...params)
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
