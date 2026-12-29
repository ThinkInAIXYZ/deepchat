export const AGENT_COMMAND_SHELL_PREFERENCES = [
  'auto',
  'bash',
  'zsh',
  'fish',
  'windows-powershell',
  'powershell-core',
  'cmd',
  'git-bash',
  'wsl'
] as const

export type AgentCommandShellPreference = (typeof AGENT_COMMAND_SHELL_PREFERENCES)[number]

export interface AgentCommandShellConfig {
  preference: AgentCommandShellPreference
  gitBashExecutableOverride?: string
}

export type CommandShellProfile =
  | 'posix'
  | 'bash'
  | 'zsh'
  | 'fish'
  | 'cmd'
  | 'windows-powershell'
  | 'powershell-core'
  | 'git-bash'
  | 'wsl'

export type CommandShellDialect = 'posix' | 'cmd' | 'powershell'
export type CommandShellPathStyle = 'native' | 'win32' | 'msys' | 'wsl'

type ResolvedPosixCommandShell = {
  profile: 'posix'
  dialect: 'posix'
  pathStyle: 'native'
  executable: string
  args: ['-c']
  displayName: string
}

type ResolvedBashCommandShell = {
  profile: 'bash'
  dialect: 'posix'
  pathStyle: 'native'
  executable: string
  args: ['-c']
  displayName: 'Bash'
}

type ResolvedZshCommandShell = {
  profile: 'zsh'
  dialect: 'posix'
  pathStyle: 'native'
  executable: string
  args: ['-c']
  displayName: 'Zsh'
}

type ResolvedFishCommandShell = {
  profile: 'fish'
  dialect: 'posix'
  pathStyle: 'native'
  executable: string
  args: ['-c']
  displayName: 'Fish'
}

type ResolvedCmdCommandShell = {
  profile: 'cmd'
  dialect: 'cmd'
  pathStyle: 'win32'
  executable: 'cmd.exe'
  args: ['/c']
  displayName: 'Command Prompt'
}

type ResolvedWindowsPowerShell = {
  profile: 'windows-powershell'
  dialect: 'powershell'
  pathStyle: 'win32'
  executable: 'powershell.exe'
  args: ['-NoProfile', '-Command']
  displayName: 'Windows PowerShell'
}

type ResolvedPowerShellCore = {
  profile: 'powershell-core'
  dialect: 'powershell'
  pathStyle: 'win32'
  executable: 'pwsh.exe'
  args: ['-NoProfile', '-Command']
  displayName: 'PowerShell 7'
}

type ResolvedGitBashCommandShell = {
  profile: 'git-bash'
  dialect: 'posix'
  pathStyle: 'msys'
  executable: string
  args: ['-c']
  displayName: 'Git Bash'
}

type ResolvedWslCommandShell = {
  profile: 'wsl'
  dialect: 'posix'
  pathStyle: 'wsl'
  executable: string
  args: ['--exec', 'bash', '-lc']
  displayName: 'WSL'
}

type ResolvedCommandShellUnion =
  | ResolvedPosixCommandShell
  | ResolvedBashCommandShell
  | ResolvedZshCommandShell
  | ResolvedFishCommandShell
  | ResolvedCmdCommandShell
  | ResolvedWindowsPowerShell
  | ResolvedPowerShellCore
  | ResolvedGitBashCommandShell
  | ResolvedWslCommandShell

type DeepReadonlyCommandShell<Shell extends { args: readonly string[] }> = Shell extends unknown
  ? Readonly<Omit<Shell, 'args'> & { args: Readonly<Shell['args']> }>
  : never

export type ResolvedCommandShell = DeepReadonlyCommandShell<ResolvedCommandShellUnion>

export type GitBashResolutionSource = 'override' | 'common-path' | 'git-path'
export type GitBashResolutionError =
  | 'unsupported-platform'
  | 'override-invalid'
  | 'not-found'
  | 'validation-failed'

export type GitBashAvailability =
  | {
      supported: true
      available: true
      executable: string
      source: GitBashResolutionSource
    }
  | {
      supported: true
      available: false
      error: 'override-invalid' | 'not-found' | 'validation-failed'
    }
  | {
      supported: false
      available: false
      error: 'unsupported-platform'
    }

export type WslAvailability =
  | {
      supported: true
      available: true
      distribution: string
    }
  | {
      supported: true
      available: false
      error: 'not-installed' | 'unavailable'
    }
  | {
      supported: false
      available: false
      error: 'unsupported-platform'
    }

export const DEFAULT_AGENT_COMMAND_SHELL_CONFIG: AgentCommandShellConfig = Object.freeze({
  preference: 'auto'
})

const VALID_PREFERENCES = new Set<string>(AGENT_COMMAND_SHELL_PREFERENCES)

export function normalizeAgentCommandShellConfig(value: unknown): AgentCommandShellConfig {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return DEFAULT_AGENT_COMMAND_SHELL_CONFIG
  }
  const record = value as Record<string, unknown>
  for (const key of Object.keys(record)) {
    if (key !== 'preference' && key !== 'gitBashExecutableOverride') {
      return DEFAULT_AGENT_COMMAND_SHELL_CONFIG
    }
  }
  const preference = record.preference
  if (typeof preference !== 'string' || !VALID_PREFERENCES.has(preference)) {
    return DEFAULT_AGENT_COMMAND_SHELL_CONFIG
  }
  const rawOverride = record.gitBashExecutableOverride
  if (rawOverride === undefined) {
    return { preference: preference as AgentCommandShellPreference }
  }
  if (typeof rawOverride !== 'string') {
    return DEFAULT_AGENT_COMMAND_SHELL_CONFIG
  }
  const trimmed = rawOverride.trim()
  if (trimmed.length < 1 || trimmed.length > 4_096) {
    return DEFAULT_AGENT_COMMAND_SHELL_CONFIG
  }
  return {
    preference: preference as AgentCommandShellPreference,
    gitBashExecutableOverride: trimmed
  }
}

const MAX_SHELL_DISPLAY_NAME_CHARS = 128

function sanitizeShellDisplayName(value: string): string {
  const trimmed = value.trim()
  return /^[A-Za-z0-9][A-Za-z0-9._+-]*$/.test(trimmed)
    ? trimmed.slice(0, MAX_SHELL_DISPLAY_NAME_CHARS)
    : ''
}

function executableBasename(executable: string): string {
  return executable.split(/[\\/]/).filter(Boolean).at(-1) ?? executable
}

const FISH_DIALECT_HINT = 'Fish is not POSIX; bash idioms such as export do not work.'

function isFishIdentity(shell: ResolvedCommandShell): boolean {
  const names = [
    sanitizeShellDisplayName(shell.displayName),
    sanitizeShellDisplayName(executableBasename(shell.executable))
  ]
  return names.some((name) => name.toLowerCase() === 'fish')
}

function commandShellDialectHint(shell: ResolvedCommandShell): string {
  switch (shell.profile) {
    case 'windows-powershell':
      return 'It does not support && or ||; use ; for unconditional sequential execution.'
    case 'powershell-core':
    case 'cmd':
      return 'It supports && and ||.'
    case 'git-bash':
      return 'Use POSIX syntax. Use Windows-native paths with file tools; MSYS drive paths such as /c/... are for shell commands.'
    case 'wsl':
      return 'Commands run in bash in the default WSL distribution, starting in the translated workspace directory. Use Linux paths such as /mnt/c/... in shell commands. Use Windows paths for read, write, and edit. Include .exe when invoking Windows programs.'
    case 'fish':
      return FISH_DIALECT_HINT
    case 'posix':
      return isFishIdentity(shell) ? FISH_DIALECT_HINT : ''
    case 'bash':
    case 'zsh':
      return ''
  }
}

function shellDisplayName(shell: ResolvedCommandShell): string {
  return shell.profile === 'posix'
    ? sanitizeShellDisplayName(shell.displayName) || 'POSIX shell'
    : shell.displayName
}

function withDialectHint(lead: string, shell: ResolvedCommandShell): string {
  const hint = commandShellDialectHint(shell)
  return hint ? `${lead} ${hint}` : lead
}

export function formatCommandShellPromptLine(shell: ResolvedCommandShell): string {
  return withDialectHint(`Shell: ${shellDisplayName(shell)}.`, shell)
}

export function formatCommandShellForModel(shell: ResolvedCommandShell): string {
  const displayName = shellDisplayName(shell)
  const executable = sanitizeShellDisplayName(executableBasename(shell.executable))
  const identity = executable ? `${displayName} (${executable})` : displayName
  return withDialectHint(`Selected shell: ${identity}.`, shell)
}

export function formatExecCommandDescription(shell: ResolvedCommandShell): string {
  return withDialectHint(`The ${shellDisplayName(shell)} command to execute.`, shell)
}

export interface CommandShellPort {
  resolveForTurn(): Promise<ResolvedCommandShell>
  resolveProfile(profile: CommandShellProfile): Promise<ResolvedCommandShell>
}
