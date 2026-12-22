import { describe, expect, it } from 'vitest'
import { resolveWindowsProgram } from '@/agent/shared/process/spawnGuard'

describe('Windows workspace programs', () => {
  it('uses system shells and rejects relative PATH entries', () => {
    const env = { SystemRoot: 'D:\\Windows', Path: '.;bin;\\tools' }
    expect(resolveWindowsProgram('cmd.exe', env)).toBe('D:\\Windows\\System32\\cmd.exe')
    expect(resolveWindowsProgram('powershell.exe', env)).toBe(
      'D:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe'
    )
    expect(() => resolveWindowsProgram('git.exe', env)).toThrow()
    expect(() => resolveWindowsProgram('pwsh.exe', env)).toThrow()
  })
})
