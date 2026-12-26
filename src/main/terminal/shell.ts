import path from 'node:path'
import { resolveWindowsProgram } from '@/agent/shared/process/spawnGuard'
import { getUserShell } from '@/agent/shared/process/shellEnvHelper'

export function resolveInteractiveShell(platform: NodeJS.Platform = process.platform): {
  shell: string
  args: string[]
} {
  if (platform === 'win32') {
    return process.env.PSModulePath
      ? { shell: resolveWindowsProgram('powershell.exe'), args: ['-NoLogo'] }
      : { shell: resolveWindowsProgram(process.env.COMSPEC || 'cmd.exe'), args: [] }
  }
  const { shell } = getUserShell()
  const name = path.basename(shell).toLowerCase()
  const loginCapable = ['zsh', 'bash', 'fish', 'sh', 'ksh'].some((candidate) =>
    name.includes(candidate)
  )
  return { shell, args: loginCapable ? ['-l'] : [] }
}
