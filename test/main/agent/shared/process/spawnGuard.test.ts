import fs from 'fs'
import { describe, expect, it, vi } from 'vitest'
import { resolveWindowsProgram } from '@/agent/shared/process/spawnGuard'

describe('Windows workspace programs', () => {
  it.each([
    'C:\\Tools\\bash.exe',
    '\\\\server\\tools\\Git\\bin\\bash.exe',
    '\\\\?\\C:\\Tools\\bash.exe',
    '\\\\?\\UNC\\server\\tools\\bash.exe'
  ])('preserves the configured executable %s', (name) => {
    expect(resolveWindowsProgram(name, {})).toBe(name)
  })

  it.each(['C:bash.exe', '\\bin\\bash.exe', '.\\bash.exe', '\\\\.\\pipe\\name'])(
    'rejects ambiguous executable paths such as %s',
    (name) => expect(() => resolveWindowsProgram(name, {})).toThrow()
  )

  it.each(['\\\\server\\tools\\PowerShell', '\\\\server\\tools', '\\\\?\\UNC\\server\\tools'])(
    'looks up programs in the UNC PATH directory %s',
    (directory) => {
      vi.mocked(fs.statSync).mockReturnValueOnce({ isFile: () => true } as fs.Stats)
      expect(resolveWindowsProgram('pwsh', { Path: '.;C:tools;\\tools;"' + directory + '"' })).toBe(
        directory + '\\pwsh.exe'
      )
    }
  )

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
