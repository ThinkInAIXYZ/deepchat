export function parseArgs(argv) {
  const options = {}
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === '--' || !arg.startsWith('--')) continue
    const [key, inlineValue] = arg.slice(2).split('=', 2)
    if (inlineValue !== undefined) {
      options[key] = inlineValue
      continue
    }
    const next = argv[++index]
    if (next === undefined || next.startsWith('--')) throw new Error(`Missing value for --${key}`)
    options[key] = next
  }
  return options
}

export function normalizePlatform(value, tool) {
  switch (value) {
    case 'darwin':
    case 'mac':
    case 'macos':
    case 'osx':
      return 'darwin'
    case 'win32':
    case 'windows':
    case 'win':
      return 'win32'
    case 'linux':
      return 'linux'
    default:
      throw new Error(`Unsupported ${tool} platform: ${value}`)
  }
}

export function normalizeArch(value, tool) {
  switch (value) {
    case 'x64':
    case 'amd64':
      return 'x64'
    case 'arm64':
    case 'aarch64':
      return 'arm64'
    default:
      throw new Error(`Unsupported ${tool} architecture: ${value}`)
  }
}
