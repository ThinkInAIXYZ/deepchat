import fs from 'fs'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { AcpTerminalManager } from '@/agent/acp/runtime/acpTerminalManager'
import { spawnPty as spawn } from '@/terminal/nativePty'

vi.mock('@/terminal/nativePty', () => ({
  spawnPty: vi.fn()
}))

vi.mock('electron', () => ({
  app: {
    getPath: vi.fn((name: string) => (name === 'temp' ? '/tmp' : '/tmp'))
  }
}))

describe('AcpTerminalManager', () => {
  const createPty = () => ({
    onData: vi.fn(),
    onExit: vi.fn(),
    kill: vi.fn()
  })

  beforeEach(() => {
    vi.clearAllMocks()
    vi.spyOn(fs, 'mkdirSync').mockImplementation(() => undefined)
    vi.mocked(spawn).mockReturnValue(createPty() as never)
  })

  it('retains the latest terminal output when outputByteLimit is exceeded', async () => {
    const pty = createPty()
    vi.mocked(spawn).mockReturnValue(pty as never)
    const manager = new AcpTerminalManager()

    const response = await manager.createTerminal({
      sessionId: 'session-1',
      command: 'node',
      outputByteLimit: 6,
      cwd: '/tmp/workspace'
    })
    const onData = pty.onData.mock.calls[0][0] as (data: string) => void

    onData('abcdef')
    onData('ghij')

    await expect(
      manager.terminalOutput({ sessionId: 'session-1', terminalId: response.terminalId })
    ).resolves.toMatchObject({
      output: 'efghij',
      truncated: true
    })
  })
})
