import { execFile } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { performance } from 'node:perf_hooks'
import type { z } from 'zod'
import type { SettingsStore } from '@/config/settingsStore'
import {
  AgentCommandShellConfigSchema,
  ResolvedCommandShellSchema,
  normalizeAgentCommandShellConfig,
  type AgentCommandShellConfig,
  type CommandShellProfile,
  type GitBashAvailability,
  type GitBashResolutionError,
  type GitBashResolutionSource,
  type ResolvedCommandShell,
  type WslAvailability
} from '@shared/commandShell'
import { getUserShell } from './shellEnvHelper'
import { resolveWindowsProgram } from './spawnGuard'

const GIT_BASH_PROBE_TIMEOUT_MS = 5_000
const WSL_PROBE_TIMEOUT_MS = 20_000
const WSL_ARGS = ['--exec', 'bash', '-lc'] as const
const WSL_PROBE = 'printf \'DEEPCHAT_WSL:%s\' "$WSL_DISTRO_NAME"'
const GIT_BASH_DISCOVERY_TIMEOUT_MS = 15_000
const GIT_BASH_FAILURE_CACHE_TTL_MS = 30_000
const COMMAND_PROBE_MAX_BUFFER_BYTES = 64 * 1_024
// Some Git for Windows builds report cygwin. Ask their own uname for the runtime.
const GIT_BASH_IDENTITY_PROBE =
  'printf "deepchat-bash:%s:%s" "$BASH_VERSION" "$OSTYPE"; ' +
  'if [[ $OSTYPE == cygwin ]]; then printf ":%s" "$(/usr/bin/uname.exe -o)"; fi'
const POWERSHELL_CORE_IDENTITY_PROBE =
  '[Console]::Out.Write("deepchat-pwsh:" + $PSVersionTable.PSVersion.ToString())'
const POWERSHELL_CORE_IDENTITY_PREFIX = 'deepchat-pwsh:'
const POWERSHELL_CORE_MIN_MAJOR_VERSION = 7

function isSupportedPowerShellCoreIdentity(stdout: string): boolean {
  const trimmed = stdout.trim()
  if (!trimmed.startsWith(POWERSHELL_CORE_IDENTITY_PREFIX)) return false
  const version = trimmed.slice(POWERSHELL_CORE_IDENTITY_PREFIX.length)
  const match = /^(\d+)(?:\.\d+)*(?:-[0-9A-Za-z.]+)?$/.exec(version)
  if (!match) return false
  return Number(match[1]) >= POWERSHELL_CORE_MIN_MAJOR_VERSION
}

const POSIX_SHELL_CANDIDATES = {
  bash: ['/bin/bash', '/usr/bin/bash', '/usr/local/bin/bash', '/opt/homebrew/bin/bash'],
  zsh: ['/bin/zsh', '/usr/bin/zsh', '/usr/local/bin/zsh', '/opt/homebrew/bin/zsh'],
  fish: ['/bin/fish', '/usr/bin/fish', '/usr/local/bin/fish', '/opt/homebrew/bin/fish']
} as const

export interface CommandProbeResult {
  stdout: string
  stderr: string
}

export type CommandProbeRunner = (
  executable: string,
  args: readonly string[],
  timeoutMs: number,
  env?: NodeJS.ProcessEnv
) => Promise<CommandProbeResult>

export interface CommandShellServiceDependencies {
  settings: Pick<SettingsStore, 'get' | 'set'>
  windowsShell?: {
    exists(): boolean
    read(): AgentCommandShellConfig
    update(
      config: AgentCommandShellConfig,
      override?: string,
      onlyIfAbsent?: boolean
    ): Promise<void>
  }
  getPlatform?: () => NodeJS.Platform
  getEnvironment?: () => NodeJS.ProcessEnv
  runCommand?: CommandProbeRunner
  statFile?: (candidate: string) => fs.Stats | null
  resolvePosixShell?: () => { shell: string; args: string[] }
  now?: () => number
}

interface GitBashCandidate {
  executable: string
  source: GitBashResolutionSource
}

interface ValidatedCandidateCacheEntry {
  fileIdentity: string
}

interface PendingCandidateValidation {
  fileIdentity: string
  generation: number
  promise: Promise<boolean>
}

type AvailableGitBash = Extract<GitBashAvailability, { available: true }>

interface CandidateValidationResult {
  availability: AvailableGitBash
  cacheGeneration: number
}

type SupportedGitBashAvailability = Extract<GitBashAvailability, { supported: true }>

interface CachedGitBashFailure {
  availability: Extract<SupportedGitBashAvailability, { available: false }>
  configKey: string
  expiresAt: number
  generation: number
}

interface PendingGitBashCheck {
  configKey: string
  generation: number
  promise: Promise<GitBashAvailability>
}

export class CommandShellUnavailableError extends Error {
  constructor(
    readonly profile: CommandShellProfile,
    readonly reason:
      | GitBashResolutionError
      | 'not-installed'
      | 'unavailable'
      | 'unsupported-execution'
  ) {
    super(`Command shell profile "${profile}" is unavailable: ${reason}`)
    this.name = 'CommandShellUnavailableError'
  }
}

function runCommandProbe(
  executable: string,
  args: readonly string[],
  timeoutMs: number,
  env?: NodeJS.ProcessEnv
): Promise<CommandProbeResult> {
  return new Promise((resolve, reject) => {
    const program = process.platform === 'win32' ? resolveWindowsProgram(executable) : executable
    execFile(
      program,
      [...args],
      {
        encoding: 'utf8',
        maxBuffer: COMMAND_PROBE_MAX_BUFFER_BYTES,
        timeout: timeoutMs,
        env,
        windowsHide: true,
        ...(path.win32.isAbsolute(program) ? { cwd: path.win32.dirname(program) } : {})
      },
      (error, stdout, stderr) => {
        if (error) {
          reject(error)
          return
        }
        resolve({ stdout, stderr })
      }
    )
  })
}

function readFileStat(candidate: string): fs.Stats | null {
  try {
    const stat = fs.statSync(candidate)
    return stat.isFile() ? stat : null
  } catch {
    return null
  }
}

function freezeResolvedCommandShell(
  input: z.input<typeof ResolvedCommandShellSchema>
): ResolvedCommandShell {
  const parsed = ResolvedCommandShellSchema.parse(input)
  return Object.freeze({
    ...parsed,
    args: Object.freeze([...parsed.args])
  }) as ResolvedCommandShell
}

function resolveWindowsPowerShell(): ResolvedCommandShell {
  return freezeResolvedCommandShell({
    profile: 'windows-powershell',
    dialect: 'powershell',
    pathStyle: 'win32',
    executable: 'powershell.exe',
    args: ['-NoProfile', '-Command'],
    displayName: 'Windows PowerShell'
  })
}

function resolvePowerShellCore(): ResolvedCommandShell {
  return freezeResolvedCommandShell({
    profile: 'powershell-core',
    dialect: 'powershell',
    pathStyle: 'win32',
    executable: 'pwsh.exe',
    args: ['-NoProfile', '-Command'],
    displayName: 'PowerShell 7'
  })
}

function resolveCmdShell(): ResolvedCommandShell {
  return freezeResolvedCommandShell({
    profile: 'cmd',
    dialect: 'cmd',
    pathStyle: 'win32',
    executable: 'cmd.exe',
    args: ['/c'],
    displayName: 'Command Prompt'
  })
}

function resolveAutoWindowsShell(environment: NodeJS.ProcessEnv): ResolvedCommandShell {
  return environment.PSModulePath ? resolveWindowsPowerShell() : resolveCmdShell()
}

function normalizeWindowsExecutable(candidate: string): string | null {
  const trimmed = candidate.trim()
  if (!trimmed || !path.win32.isAbsolute(trimmed)) return null

  const normalized = path.win32.normalize(trimmed)
  return path.win32.basename(normalized).toLowerCase() === 'bash.exe' ? normalized : null
}

function dedupeCandidates(candidates: GitBashCandidate[]): GitBashCandidate[] {
  const seen = new Set<string>()
  return candidates.filter((candidate) => {
    const key = candidate.executable.toLowerCase()
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}

function getConfigCacheKey(config: AgentCommandShellConfig): string {
  return JSON.stringify([config.preference, config.gitBashExecutableOverride ?? null])
}

function getCommonGitBashCandidates(environment: NodeJS.ProcessEnv): GitBashCandidate[] {
  const roots = [
    path.win32.join(environment.ProgramFiles || 'C:\\Program Files', 'Git'),
    path.win32.join(environment['ProgramFiles(x86)'] || 'C:\\Program Files (x86)', 'Git'),
    ...(environment.LOCALAPPDATA
      ? [path.win32.join(environment.LOCALAPPDATA, 'Programs', 'Git')]
      : [])
  ]

  return roots.flatMap((root) => [
    { executable: path.win32.join(root, 'bin', 'bash.exe'), source: 'common-path' },
    { executable: path.win32.join(root, 'usr', 'bin', 'bash.exe'), source: 'common-path' }
  ])
}

function deriveGitBashCandidates(gitExecutable: string): GitBashCandidate[] {
  const normalized = path.win32.normalize(gitExecutable.trim())
  if (
    !path.win32.isAbsolute(normalized) ||
    path.win32.basename(normalized).toLowerCase() !== 'git.exe'
  ) {
    return []
  }

  const directory = path.win32.dirname(normalized)
  const directoryName = path.win32.basename(directory).toLowerCase()
  const root =
    directoryName === 'cmd' || directoryName === 'bin' ? path.win32.dirname(directory) : directory

  return dedupeCandidates([
    ...(directoryName === 'bin'
      ? [{ executable: path.win32.join(directory, 'bash.exe'), source: 'git-path' as const }]
      : []),
    { executable: path.win32.join(root, 'bin', 'bash.exe'), source: 'git-path' },
    { executable: path.win32.join(root, 'usr', 'bin', 'bash.exe'), source: 'git-path' }
  ])
}

export class CommandShellService {
  private readonly getPlatform: () => NodeJS.Platform
  private readonly getEnvironment: () => NodeJS.ProcessEnv
  private readonly runCommand: CommandProbeRunner
  private readonly statFile: (candidate: string) => fs.Stats | null
  private readonly resolvePosixShell: () => { shell: string; args: string[] }
  private readonly now: () => number
  private readonly validatedCandidates = new Map<string, ValidatedCandidateCacheEntry>()
  private readonly pendingValidations = new Map<string, PendingCandidateValidation>()
  private resolvedGitBashCandidate: GitBashCandidate | null = null
  private cachedGitBashFailure: CachedGitBashFailure | null = null
  private pendingGitBashCheck: PendingGitBashCheck | null = null
  private powerShellCoreAvailable: boolean | null = null
  private validationGeneration = 0

  constructor(private readonly dependencies: CommandShellServiceDependencies) {
    this.getPlatform = dependencies.getPlatform ?? (() => process.platform)
    this.getEnvironment = dependencies.getEnvironment ?? (() => process.env)
    this.runCommand = dependencies.runCommand ?? runCommandProbe
    this.statFile = dependencies.statFile ?? readFileStat
    this.resolvePosixShell = dependencies.resolvePosixShell ?? getUserShell
    this.now = dependencies.now ?? (() => performance.now())
  }

  getConfig(): AgentCommandShellConfig {
    if (this.getPlatform() === 'win32' && this.dependencies.windowsShell) {
      return AgentCommandShellConfigSchema.parse(this.dependencies.windowsShell.read())
    }
    return this.desktopConfig()
  }

  private desktopConfig(): AgentCommandShellConfig {
    return this.normalizeConfigForPlatform(
      normalizeAgentCommandShellConfig(this.dependencies.settings.get('agentCommandShell'))
    )
  }

  async migrateWindowsShell(): Promise<void> {
    const { windowsShell } = this.dependencies
    if (this.getPlatform() !== 'win32' || !windowsShell || windowsShell.exists()) return
    const legacy = this.desktopConfig()
    if (legacy.preference === 'auto' && !legacy.gitBashExecutableOverride) return
    await windowsShell.update(legacy, await this.resolveGitBashOverride(legacy), true)
  }

  async setConfig(value: AgentCommandShellConfig): Promise<AgentCommandShellConfig> {
    const parsed = this.normalizeConfigForPlatform(AgentCommandShellConfigSchema.parse(value))
    if (this.getPlatform() === 'win32' && this.dependencies.windowsShell) {
      await this.dependencies.windowsShell.update(parsed, await this.resolveGitBashOverride(parsed))
    } else {
      this.dependencies.settings.set('agentCommandShell', parsed)
    }
    this.clearValidationCache()
    return parsed
  }

  private normalizeConfigForPlatform(config: AgentCommandShellConfig): AgentCommandShellConfig {
    const preference = config.preference
    const platform = this.getPlatform()
    const incompatible =
      platform === 'win32'
        ? ['bash', 'zsh', 'fish'].includes(preference)
        : ['windows-powershell', 'powershell-core', 'cmd', 'git-bash', 'wsl'].includes(preference)
    return incompatible ? { ...config, preference: 'auto' } : config
  }

  clearValidationCache(): void {
    this.validationGeneration += 1
    this.validatedCandidates.clear()
    this.pendingValidations.clear()
    this.resolvedGitBashCandidate = null
    this.cachedGitBashFailure = null
    this.pendingGitBashCheck = null
    this.powerShellCoreAvailable = null
  }

  async resolveForTurn(agent: 'builtin' | 'acp' = 'builtin'): Promise<ResolvedCommandShell> {
    let config: AgentCommandShellConfig
    try {
      config = this.getConfig()
    } catch (error) {
      // ACP only needs a prompt hint. Keep Settings errors visible to the user.
      if (agent === 'acp' && this.getPlatform() === 'win32') {
        return resolveAutoWindowsShell(this.getEnvironment())
      }
      throw error
    }
    if (this.getPlatform() !== 'win32') {
      switch (config.preference) {
        case 'auto':
          return this.resolveProfile('posix')
        case 'bash':
        case 'zsh':
        case 'fish':
          return this.resolveProfile(config.preference)
        default:
          throw new Error(
            `Command shell preference "${config.preference}" is unavailable on this platform`
          )
      }
    }

    switch (config.preference) {
      case 'auto':
        return resolveAutoWindowsShell(this.getEnvironment())
      case 'windows-powershell':
        return this.resolveProfile('windows-powershell')
      case 'powershell-core':
        return this.resolveProfile('powershell-core')
      case 'cmd':
        return this.resolveProfile('cmd')
      case 'git-bash':
        return this.resolveProfile('git-bash')
      case 'wsl':
        return agent === 'acp'
          ? resolveAutoWindowsShell(this.getEnvironment())
          : this.resolveProfile('wsl')
      default:
        throw new Error(`Command shell preference "${config.preference}" is unavailable on Windows`)
    }
  }

  async resolveProfile(profile: CommandShellProfile): Promise<ResolvedCommandShell> {
    const platform = this.getPlatform()
    if (profile === 'posix' || profile === 'bash' || profile === 'zsh' || profile === 'fish') {
      if (platform === 'win32') {
        throw new Error(`The ${profile} command shell profile is unavailable on Windows`)
      }
      if (profile === 'posix') {
        const shell = this.resolvePosixShell().shell
        return freezeResolvedCommandShell({
          profile: 'posix',
          dialect: 'posix',
          pathStyle: 'native',
          executable: shell,
          args: ['-c'],
          displayName: path.basename(shell) || shell
        })
      }
      const shell = this.resolveNamedPosixShell(profile)
      switch (profile) {
        case 'bash':
          return freezeResolvedCommandShell({
            profile: 'bash',
            dialect: 'posix',
            pathStyle: 'native',
            executable: shell,
            args: ['-c'],
            displayName: 'Bash'
          })
        case 'zsh':
          return freezeResolvedCommandShell({
            profile: 'zsh',
            dialect: 'posix',
            pathStyle: 'native',
            executable: shell,
            args: ['-c'],
            displayName: 'Zsh'
          })
        case 'fish':
          return freezeResolvedCommandShell({
            profile: 'fish',
            dialect: 'posix',
            pathStyle: 'native',
            executable: shell,
            args: ['-c'],
            displayName: 'Fish'
          })
      }
    }

    if (platform !== 'win32') {
      throw new Error(`The ${profile} command shell profile is available only on Windows`)
    }

    switch (profile) {
      case 'cmd':
        return resolveCmdShell()
      case 'windows-powershell':
        return resolveWindowsPowerShell()
      case 'powershell-core':
        await this.assertPowerShellCoreAvailable()
        return resolvePowerShellCore()
      case 'wsl': {
        const availability = await this.checkWsl()
        if (!availability.available) {
          throw new CommandShellUnavailableError(profile, availability.error)
        }
        return freezeResolvedCommandShell({
          profile,
          dialect: 'posix',
          pathStyle: 'wsl',
          executable: this.wslExecutable(),
          args: [...WSL_ARGS],
          displayName: 'WSL'
        })
      }
      case 'git-bash': {
        const availability = await this.checkGitBash()
        if (!availability.available) {
          throw new CommandShellUnavailableError(profile, availability.error)
        }
        return freezeResolvedCommandShell({
          profile: 'git-bash',
          dialect: 'posix',
          pathStyle: 'msys',
          executable: availability.executable,
          args: ['-c'],
          displayName: 'Git Bash'
        })
      }
    }
  }

  private resolveNamedPosixShell(profile: 'bash' | 'zsh' | 'fish'): string {
    const configuredShell = this.resolvePosixShell().shell
    const candidates = [
      ...(path.basename(configuredShell) === profile ? [configuredShell] : []),
      ...POSIX_SHELL_CANDIDATES[profile]
    ]
    const resolved = candidates.find((candidate) => Boolean(this.statFile(candidate)))
    if (!resolved) {
      throw new Error(`The ${profile} command shell executable was not found.`)
    }
    return resolved
  }

  private async assertPowerShellCoreAvailable(): Promise<void> {
    if (this.powerShellCoreAvailable === true) return
    if (this.powerShellCoreAvailable === false) {
      throw new Error('PowerShell 7 is unavailable.')
    }
    try {
      const result = await this.runCommand(
        'pwsh.exe',
        ['-NoProfile', '-Command', POWERSHELL_CORE_IDENTITY_PROBE],
        GIT_BASH_PROBE_TIMEOUT_MS
      )
      this.powerShellCoreAvailable = isSupportedPowerShellCoreIdentity(result.stdout)
    } catch {
      this.powerShellCoreAvailable = false
    }
    if (!this.powerShellCoreAvailable) throw new Error('PowerShell 7 is unavailable.')
  }

  private wslExecutable(): string {
    const root = this.getEnvironment().SystemRoot
    return root && path.win32.isAbsolute(root) ? path.win32.join(root, 'System32', 'wsl.exe') : ''
  }

  async checkWsl(): Promise<WslAvailability> {
    if (this.getPlatform() !== 'win32') {
      return { supported: false, available: false, error: 'unsupported-platform' }
    }
    const executable = this.wslExecutable()
    if (!executable || !this.statFile(executable)) {
      return { supported: true, available: false, error: 'not-installed' }
    }
    // A launcher alone cannot establish availability. Only report a distribution after probing it.
    const unavailable = { supported: true, available: false, error: 'unavailable' } as const
    if (this.getConfig().preference !== 'wsl') return unavailable
    try {
      const { stdout } = await this.runCommand(
        executable,
        ['--exec', 'bash', '-pc', WSL_PROBE],
        WSL_PROBE_TIMEOUT_MS,
        {
          ...this.getEnvironment(),
          WSL_UTF8: '1'
        }
      )
      const distribution = /^DEEPCHAT_WSL:([^\r\n]+)$/.exec(stdout.trimEnd())?.[1]
      if (distribution) return { supported: true, available: true, distribution }
    } catch {
      // execFile rejects on a non-zero exit, launch failure, or timeout.
    }
    return unavailable
  }

  async checkGitBash(options: { forceRefresh?: boolean } = {}): Promise<GitBashAvailability> {
    if (this.getPlatform() !== 'win32') {
      return { supported: false, available: false, error: 'unsupported-platform' }
    }
    if (options.forceRefresh) this.clearValidationCache()
    const generation = this.validationGeneration
    const config = this.getConfig()
    const configKey = getConfigCacheKey(config)
    const cachedFailure = this.cachedGitBashFailure
    if (
      cachedFailure?.generation === generation &&
      cachedFailure.configKey === configKey &&
      this.now() < cachedFailure.expiresAt
    ) {
      return { ...cachedFailure.availability }
    }
    if (cachedFailure) this.cachedGitBashFailure = null

    const pendingCheck = this.pendingGitBashCheck
    if (pendingCheck?.generation === generation && pendingCheck.configKey === configKey) {
      return pendingCheck.promise
    }

    const promise = this.discoverGitBash(config, generation).then((availability) => {
      if (generation === this.validationGeneration) {
        if (availability.available || availability.error === 'override-invalid') {
          this.cachedGitBashFailure = null
        } else {
          this.cachedGitBashFailure = {
            availability: { ...availability },
            configKey,
            expiresAt: this.now() + GIT_BASH_FAILURE_CACHE_TTL_MS,
            generation
          }
        }
      }
      return availability
    })
    const pending = { configKey, generation, promise }
    this.pendingGitBashCheck = pending
    const clearPending = (): void => {
      if (this.pendingGitBashCheck === pending) {
        this.pendingGitBashCheck = null
      }
    }
    void promise.then(clearPending, clearPending)
    return promise
  }

  private async resolveGitBashOverride(
    config: AgentCommandShellConfig
  ): Promise<string | undefined> {
    if (config.preference !== 'git-bash' || !config.gitBashExecutableOverride) return
    // Validate the draft without saving it or using a cached discovery result.
    const availability = await this.discoverGitBash(config, this.validationGeneration)
    if (!availability.available) {
      throw new CommandShellUnavailableError('git-bash', availability.error)
    }
    return availability.executable
  }

  private async discoverGitBash(
    config: AgentCommandShellConfig,
    generation: number
  ): Promise<SupportedGitBashAvailability> {
    const deadline = this.now() + GIT_BASH_DISCOVERY_TIMEOUT_MS
    const override = config.gitBashExecutableOverride
    if (override !== undefined) {
      const normalized = normalizeWindowsExecutable(override)
      if (!normalized || this.isWslLauncher(normalized) || !this.statFile(normalized)) {
        return { supported: true, available: false, error: 'override-invalid' }
      }
      const result = await this.validateCandidate(
        { executable: normalized, source: 'override' },
        deadline,
        generation
      )
      return (
        result?.availability ?? {
          supported: true,
          available: false,
          error: 'validation-failed'
        }
      )
    }

    if (this.resolvedGitBashCandidate) {
      const cachedCandidate = this.resolvedGitBashCandidate
      const cachedResult = await this.validateCandidate(cachedCandidate, deadline, generation)
      if (cachedResult) return cachedResult.availability
      if (this.resolvedGitBashCandidate === cachedCandidate) {
        this.resolvedGitBashCandidate = null
      }
    }

    const environment = this.getEnvironment()
    const commonCandidates = getCommonGitBashCandidates(environment)
    const commonResult = await this.findValidatedCandidate(commonCandidates, deadline, generation)
    if (commonResult) return commonResult

    const gitCandidates = await this.findCandidatesFromGitPath(environment, deadline)
    const gitResult = await this.findValidatedCandidate(gitCandidates, deadline, generation)
    if (gitResult) return gitResult

    const hasExistingCandidate = [...commonCandidates, ...gitCandidates].some((candidate) =>
      Boolean(this.statFile(candidate.executable))
    )
    return {
      supported: true,
      available: false,
      error: hasExistingCandidate || this.now() >= deadline ? 'validation-failed' : 'not-found'
    }
  }

  private isWslLauncher(executable: string): boolean {
    const { SystemRoot, LOCALAPPDATA } = this.getEnvironment()
    const directory = path.win32.dirname(executable).toLowerCase()
    return (
      (!!SystemRoot &&
        ['System32', 'Sysnative', 'SysWOW64'].some(
          (name) => directory === path.win32.join(SystemRoot, name).toLowerCase()
        )) ||
      (!!LOCALAPPDATA &&
        directory === path.win32.join(LOCALAPPDATA, 'Microsoft', 'WindowsApps').toLowerCase())
    )
  }

  private async findCandidatesFromGitPath(
    environment: NodeJS.ProcessEnv,
    deadline: number
  ): Promise<GitBashCandidate[]> {
    try {
      const timeoutMs = this.remainingProbeTimeout(deadline)
      if (timeoutMs === null) return []
      const windowsDirectory = environment.SystemRoot || environment.windir || 'C:\\Windows'
      const whereExecutable = path.win32.join(windowsDirectory, 'System32', 'where.exe')
      const result = await this.runCommand(whereExecutable, ['git'], timeoutMs)
      return dedupeCandidates(
        result.stdout
          .split(/\r?\n/)
          .flatMap((gitExecutable) => deriveGitBashCandidates(gitExecutable))
      )
    } catch {
      return []
    }
  }

  private async findValidatedCandidate(
    candidates: GitBashCandidate[],
    deadline: number,
    generation: number
  ): Promise<AvailableGitBash | null> {
    for (const candidate of dedupeCandidates(candidates)) {
      if (this.now() >= deadline) return null
      if (!this.statFile(candidate.executable)) continue
      const result = await this.validateCandidate(candidate, deadline, generation)
      if (result) {
        if (result.cacheGeneration === this.validationGeneration) {
          this.resolvedGitBashCandidate = {
            executable: result.availability.executable,
            source: candidate.source
          }
        }
        return result.availability
      }
    }
    return null
  }

  private async validateCandidate(
    candidate: GitBashCandidate,
    deadline: number,
    generation: number
  ): Promise<CandidateValidationResult | null> {
    const normalized = normalizeWindowsExecutable(candidate.executable)
    if (!normalized) return null

    const stat = this.statFile(normalized)
    if (!stat) return null
    const cacheKey = normalized.toLowerCase()
    const fileIdentity = [stat.dev, stat.ino, stat.size, stat.mtimeMs, stat.ctimeMs].join(':')
    if (
      generation === this.validationGeneration &&
      this.validatedCandidates.get(cacheKey)?.fileIdentity === fileIdentity
    ) {
      return {
        availability: {
          supported: true,
          available: true,
          executable: normalized,
          source: candidate.source
        },
        cacheGeneration: generation
      }
    }

    let pending =
      generation === this.validationGeneration ? this.pendingValidations.get(cacheKey) : undefined
    if (!pending || pending.fileIdentity !== fileIdentity || pending.generation !== generation) {
      const versionTimeoutMs = this.remainingProbeTimeout(deadline)
      if (versionTimeoutMs === null) return null
      const promise = this.runCommand(normalized, ['--version'], versionTimeoutMs)
        .then(async () => {
          const identityTimeoutMs = this.remainingProbeTimeout(deadline)
          if (identityTimeoutMs === null) return false
          const identity = await this.runCommand(
            normalized,
            ['-c', GIT_BASH_IDENTITY_PROBE],
            identityTimeoutMs
          )
          return /^deepchat-bash:[^:\r\n]+:(?:msys2?|cygwin:msys)$/i.test(identity.stdout.trim())
        })
        .catch(() => false)
      pending = { fileIdentity, generation, promise }
      if (generation === this.validationGeneration) {
        this.pendingValidations.set(cacheKey, pending)
        void promise.finally(() => {
          if (this.pendingValidations.get(cacheKey)?.promise === promise) {
            this.pendingValidations.delete(cacheKey)
          }
        })
      }
    }

    const valid = await pending.promise
    if (!valid) return null
    if (generation === this.validationGeneration) {
      this.validatedCandidates.set(cacheKey, { fileIdentity })
    }
    return {
      availability: {
        supported: true,
        available: true,
        executable: normalized,
        source: candidate.source
      },
      cacheGeneration: generation
    }
  }

  private remainingProbeTimeout(deadline: number): number | null {
    const remaining = deadline - this.now()
    if (remaining <= 0) return null
    return Math.max(1, Math.min(GIT_BASH_PROBE_TIMEOUT_MS, Math.ceil(remaining)))
  }
}

export { deriveGitBashCandidates, getCommonGitBashCandidates, resolveAutoWindowsShell }
