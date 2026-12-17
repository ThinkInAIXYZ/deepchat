import { existsSync, readFileSync } from 'node:fs'
import { join, win32 } from 'node:path'
import { z } from 'zod'
import type { AgentCommandShellConfig } from '@shared/commandShell'
import type { DimRuntimeSupervisor } from './runtimeSupervisor'

interface ExecShellSettings {
  revision: string
  shells: { name: string; executablePath: string }[]
}

const shellDocument = z.strictObject({
  version: z.literal(1),
  executablePath: z.string().min(1).optional(),
  gitBashExecutableOverride: z.string().optional()
})

// Read the same preference as the host without starting it or probing any shells.
export function readDimExecShell(profileRoot: string): AgentCommandShellConfig {
  let contents: string
  try {
    contents = readFileSync(join(profileRoot, 'dim', 'exec-shell.json'), 'utf8')
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return { preference: 'auto' }
    throw error
  }
  const { executablePath, gitBashExecutableOverride } = shellDocument.parse(JSON.parse(contents))
  const config: AgentCommandShellConfig = { preference: 'auto' }
  if (gitBashExecutableOverride) config.gitBashExecutableOverride = gitBashExecutableOverride
  if (!executablePath) return config

  switch (win32.basename(executablePath).toLowerCase()) {
    case 'wsl.exe':
      return { ...config, preference: 'wsl' }
    case 'powershell.exe':
      return { ...config, preference: 'windows-powershell' }
    case 'pwsh.exe':
      return { ...config, preference: 'powershell-core' }
    case 'bash.exe':
      return { ...config, preference: 'git-bash' }
    case 'cmd.exe':
      return { ...config, preference: 'cmd' }
    default:
      // Dim also accepts a custom ComSpec for Command Prompt.
      if (process.env.ComSpec?.toLowerCase() === executablePath.toLowerCase())
        return { ...config, preference: 'cmd' }
      throw new Error('Unknown command shell in dim.')
  }
}

export function createDimShellSettings(
  host: Pick<DimRuntimeSupervisor, 'start'>,
  profileRoot: string
) {
  return {
    exists: () => existsSync(join(profileRoot, 'dim', 'exec-shell.json')),
    read: () => readDimExecShell(profileRoot),
    update: (config: AgentCommandShellConfig, override?: string, onlyIfAbsent?: boolean) =>
      updateDimExecShell(host, config, override, onlyIfAbsent)
  }
}

async function updateDimExecShell(
  host: Pick<DimRuntimeSupervisor, 'start'>,
  config: AgentCommandShellConfig,
  override?: string,
  onlyIfAbsent = false
): Promise<void> {
  const client = await host.start()
  const { revision, shells } = await client.call<ExecShellSettings>('host.exec_shell.get')
  // A selection made after the startup check must win over the legacy preference.
  if (onlyIfAbsent && revision !== 'absent') return
  const params = {
    expectedRevision: revision,
    ...(config.gitBashExecutableOverride && {
      gitBashExecutableOverride: config.gitBashExecutableOverride
    })
  }
  if (config.preference === 'auto') {
    await client.call('host.exec_shell.update', params)
    return
  }

  const name = config.preference === 'powershell-core' ? 'pwsh' : config.preference
  const choice = shells.find(
    (shell) =>
      shell.name === name &&
      (!override || win32.normalize(shell.executablePath).toLowerCase() === override.toLowerCase())
  )
  const executablePath = choice?.executablePath ?? override
  if (!executablePath) {
    throw new Error(`Command shell "${name}" is unavailable in dim.`)
  }
  await client.call('host.exec_shell.update', {
    ...params,
    executablePath
  })
}
