import { afterEach, describe, expect, it } from 'vitest'
import { prepareShellCommandForUtf8Output } from '@/agent/shared/process/shellOutputEncoding'

describe('shellOutputEncoding', () => {
  const originalPlatform = Object.getOwnPropertyDescriptor(process, 'platform')

  afterEach(() => {
    if (originalPlatform) {
      Object.defineProperty(process, 'platform', originalPlatform)
    }
  })

  it('wraps Windows PowerShell commands with UTF-8 console encoding', () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'win32'
    })

    const command = prepareShellCommandForUtf8Output('powershell', 'dir')

    expect(command).toContain('[Console]::OutputEncoding')
    expect(command).toContain('$OutputEncoding')
    expect(command).toMatch(/; dir$/)
  })
})
