import { win32 } from 'node:path'
import type { AgentCommandShellConfig } from '@shared/commandShell'
import type { DimRuntimeSupervisor } from './runtimeSupervisor'

interface ExecShellSettings {
  revision: string
  shells: { name: string; executablePath: string }[]
}

export async function updateDimExecShell(
  host: Pick<DimRuntimeSupervisor, 'start'>,
  config: AgentCommandShellConfig
): Promise<void> {
  const client = await host.start()
  const { revision, shells } = await client.call<ExecShellSettings>('host.exec_shell.get')
  if (config.preference === 'auto') {
    await client.call('host.exec_shell.update', { expectedRevision: revision })
    return
  }

  const name = config.preference === 'powershell-core' ? 'pwsh' : config.preference
  const override = name === 'git-bash' && config.gitBashExecutableOverride
  const choice = shells.find(
    (shell) =>
      shell.name === name &&
      (!override ||
        win32.normalize(shell.executablePath).toLowerCase() ===
          win32.normalize(override).toLowerCase())
  )
  if (!choice?.executablePath) {
    throw new Error(`Command shell "${override || name}" is unavailable in dim.`)
  }
  await client.call('host.exec_shell.update', {
    expectedRevision: revision,
    executablePath: choice.executablePath
  })
}
