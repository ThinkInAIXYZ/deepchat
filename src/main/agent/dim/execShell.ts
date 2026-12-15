import { win32 } from 'node:path'
import type { AgentCommandShellConfig } from '@shared/commandShell'
import type { CommandShellService } from '../shared/process/commandShellService'
import type { DimRuntimeSupervisor } from './runtimeSupervisor'

interface ExecShellSettings {
  revision: string
  shells: { name: string; executablePath: string }[]
}

export async function updateDimExecShell(
  host: Pick<DimRuntimeSupervisor, 'start'>,
  service: Pick<CommandShellService, 'resolveGitBashOverride'>,
  config: AgentCommandShellConfig
): Promise<void> {
  const override =
    config.preference === 'git-bash' && config.gitBashExecutableOverride
      ? await service.resolveGitBashOverride(config.gitBashExecutableOverride)
      : undefined
  const client = await host.start()
  const { revision, shells } = await client.call<ExecShellSettings>('host.exec_shell.get')
  if (config.preference === 'auto') {
    await client.call('host.exec_shell.update', { expectedRevision: revision })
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
    expectedRevision: revision,
    executablePath
  })
}
