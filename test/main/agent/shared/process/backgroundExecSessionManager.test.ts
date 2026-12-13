import { EventEmitter } from 'events'
import type { ChildProcess } from 'child_process'
import { spawn } from 'child_process'
import fs from 'fs'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const {
  mockUtilityProcessFork,
  mockAssertPackageTree,
  mockCleanupPackageTree,
  mockTerminateProcessTree,
  registryMock
} = vi.hoisted(() => ({
  mockUtilityProcessFork: vi.fn(),
  mockAssertPackageTree: vi.fn(),
  mockCleanupPackageTree: vi.fn(),
  mockTerminateProcessTree: vi.fn(),
  registryMock: {
    record: vi.fn(),
    clear: vi.fn(),
    reapStaleOnce: vi.fn().mockResolvedValue(null)
  }
}))

vi.mock('child_process', () => ({
  spawn: vi.fn()
}))

vi.mock('electron', () => ({
  app: {
    getAppPath: vi.fn(() => '/mock/app'),
    getPath: vi.fn((name: string) => (name === 'userData' ? '/mock/userData' : '/mock/home'))
  },
  utilityProcess: {
    fork: mockUtilityProcessFork
  }
}))

vi.mock('@electron-toolkit/utils', () => ({
  is: {
    dev: false
  }
}))

vi.mock('@shared/logger', () => ({
  default: {
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn()
  }
}))

vi.mock('@/skill/skillExecutionPackageTree', () => ({
  assertSkillExecutionPackageTreeIntact: mockAssertPackageTree,
  cleanupOwnedSkillExecutionPackageTree: mockCleanupPackageTree
}))

vi.mock('@/agent/shared/process/processTree', () => ({
  terminateProcessTree: mockTerminateProcessTree
}))

vi.mock('@/agent/shared/process/childProcessRegistry', () => ({
  childProcessRegistry: registryMock
}))

import {
  BackgroundExecSessionManager,
  backgroundExecSessionManager
} from '@/agent/shared/process/backgroundExecSessionManager'
import {
  CMD_COMMAND_SHELL,
  POSIX_COMMAND_SHELL,
  WINDOWS_POWERSHELL_COMMAND_SHELL,
  WSL_COMMAND_SHELL
} from '../../../../helpers/commandShell'

class MockStream extends EventEmitter {
  destroy = vi.fn()
}

class MockChildProcess extends EventEmitter {
  stdout = new MockStream()
  stderr = new MockStream()
  stdin = {
    write: vi.fn(),
    end: vi.fn(),
    destroy: vi.fn(),
    destroyed: false
  }
  pid = 321
  unref = vi.fn()
}

class MockUtilityProcess extends EventEmitter {
  postMessage = vi.fn()
  kill = vi.fn()
}

function mockStats(kind: 'file' | 'directory'): fs.Stats {
  return {
    isFile: () => kind === 'file',
    isDirectory: () => kind === 'directory'
  } as fs.Stats
}

const PLATFORM_COMMAND_SHELL =
  process.platform === 'win32' ? WINDOWS_POWERSHELL_COMMAND_SHELL : POSIX_COMMAND_SHELL

const ownedPackageTree = () => ({
  schemaVersion: 1 as const,
  rootPath: '/tmp/deepchat-skill-exec-fixture',
  ownershipToken: '12345678-1234-4234-9234-123456789abc',
  packageHash: 'a'.repeat(64),
  files: [
    {
      relativePath: 'scripts/run.js',
      byteCount: 1,
      sha256: 'b'.repeat(64)
    }
  ]
})

describe('BackgroundExecSessionManager', () => {
  let manager: BackgroundExecSessionManager
  const originalPlatform = Object.getOwnPropertyDescriptor(process, 'platform')
  const originalPsModulePath = process.env.PSModulePath
  const originalShell = process.env.SHELL

  beforeEach(() => {
    manager = new BackgroundExecSessionManager()
    clearInterval((manager as never).cleanupIntervalId)
    mockUtilityProcessFork.mockReset()
    mockAssertPackageTree.mockResolvedValue(undefined)
    mockCleanupPackageTree.mockResolvedValue(undefined)
    mockTerminateProcessTree.mockResolvedValue(true)
    registryMock.record.mockReset()
    registryMock.clear.mockReset()
    vi.spyOn(fs, 'existsSync').mockReturnValue(true)
    vi.spyOn(fs, 'statSync').mockImplementation((candidate) =>
      String(candidate).includes('workspace') ? mockStats('directory') : mockStats('file')
    )
    vi.spyOn(fs, 'accessSync').mockReturnValue(undefined)
  })

  afterEach(() => {
    vi.useRealTimers()
    vi.restoreAllMocks()
    ;(manager as never).sessions.clear()
    if (originalPlatform) {
      Object.defineProperty(process, 'platform', originalPlatform)
    }
    if (originalPsModulePath === undefined) {
      delete process.env.PSModulePath
    } else {
      process.env.PSModulePath = originalPsModulePath
    }
    if (originalShell === undefined) {
      delete process.env.SHELL
    } else {
      process.env.SHELL = originalShell
    }
  })

  const createSession = (overrides: Record<string, unknown> = {}) => ({
    sessionId: 'bg_123',
    conversationId: 'conv-1',
    command: 'echo test',
    child: { pid: 123 } as ChildProcess,
    status: 'done',
    createdAt: Date.now(),
    lastAccessedAt: Date.now(),
    outputBuffer: '',
    outputFilePath: '/mock/session/bgexec_bg_123.log',
    outputWriteQueue: Promise.resolve(),
    totalOutputLength: 10001,
    totalOutputBytes: 10001,
    maxOutputBytes: null,
    outputLimitExceeded: false,
    previewChars: 500,
    offloadThresholdChars: 10000,
    offloadDisabled: false,
    stdoutEof: true,
    stderrEof: true,
    closePromise: Promise.resolve(),
    resolveClose: () => {},
    closeSettled: true,
    timedOut: false,
    ...overrides
  })

  const setSession = (session: Record<string, unknown>) => {
    ;(manager as never).sessions.set('conv-1', new Map([['bg_123', session]]))
  }

  it('keeps persisted output readable after future offloads are disabled', async () => {
    const session = createSession({
      outputBuffer: 'tail',
      totalOutputLength: 10004,
      offloadDisabled: true
    })
    setSession(session)

    const previewSpy = vi
      .spyOn(manager as never, 'readLastCharsFromFile' as never)
      .mockReturnValue('persisted-')
    const readSpy = vi
      .spyOn(manager as never, 'readFromFile' as never)
      .mockReturnValue('persisted-')

    const list = manager.list('conv-1')
    const poll = await manager.poll('conv-1', 'bg_123')
    const log = await manager.log('conv-1', 'bg_123', 0, 20)

    expect(list[0]?.offloaded).toBe(true)
    expect(poll.offloaded).toBe(true)
    expect(poll.output).toBe('persisted-tail')
    expect(log.offloaded).toBe(true)
    expect(log.output).toBe('persisted-tail')
    expect(previewSpy).toHaveBeenCalledTimes(1)
    expect(readSpy).toHaveBeenCalledTimes(1)
  })

  it('disables future offload attempts after an append failure', async () => {
    const session = createSession()
    const originalAppendFile = fs.promises.appendFile
    const appendFileMock = vi.fn().mockRejectedValue(new Error('disk full'))

    Object.defineProperty(fs.promises, 'appendFile', {
      configurable: true,
      value: appendFileMock
    })

    try {
      ;(manager as never).queueOutputWrite(session, 'failed-', 'append')
      await session.outputWriteQueue

      expect(session.offloadDisabled).toBe(true)
      expect(session.outputBuffer).toBe('failed-')
      ;(manager as never).appendOutput(session, 'later')

      expect(appendFileMock).toHaveBeenCalledTimes(1)
      expect(session.outputBuffer).toBe('failed-later')
    } finally {
      Object.defineProperty(fs.promises, 'appendFile', {
        configurable: true,
        value: originalAppendFile
      })
    }
  })

  it('bounds completion when an exited process never closes inherited stdio', async () => {
    vi.useFakeTimers()
    const child = new MockChildProcess()
    vi.mocked(spawn).mockReturnValue(child as never)

    const started = await manager.start('conv-1', 'echo test', '/workspace', {
      commandShell: PLATFORM_COMMAND_SHELL,
      timeout: 0
    })
    const onCompleted = vi.fn()
    const resultPromise = manager.getCompletionResult('conv-1', started.sessionId)
    void resultPromise.then(onCompleted)

    child.stdout.emit('data', 'complete')
    child.emit('exit', 0, null)
    await vi.advanceTimersByTimeAsync(1_999)
    expect(onCompleted).not.toHaveBeenCalled()

    await vi.advanceTimersByTimeAsync(1)
    await expect(resultPromise).resolves.toMatchObject({
      status: 'done',
      output: 'complete',
      exitCode: 0,
      timedOut: false
    })
    expect(child.stdout.destroy).toHaveBeenCalledOnce()
    expect(child.stderr.destroy).toHaveBeenCalledOnce()
    expect(child.stdin.destroy).toHaveBeenCalledOnce()

    child.emit('close', 7, null)
    await expect(manager.poll('conv-1', started.sessionId)).resolves.toMatchObject({
      status: 'done',
      exitCode: 0
    })
  })

  it('rejects WSL before starting a desktop background process on Windows', async () => {
    Object.defineProperty(process, 'platform', { configurable: true, value: 'win32' })
    await expect(
      manager.start('conv-1', 'pwd', '/workspace', { commandShell: WSL_COMMAND_SHELL, timeout: 0 })
    ).rejects.toMatchObject({ name: 'CommandShellUnavailableError', profile: 'wsl' })
    expect(spawn).not.toHaveBeenCalled()
  })

  it.each([
    { executable: '', args: [] },
    { executable: 'node.exe', args: ['valid', 1] }
  ])('rejects malformed direct invocations before spawning', async (directInvocation) => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'win32'
    })

    await expect(
      manager.start('conv-1', 'invalid direct invocation', '/workspace', {
        commandShell: CMD_COMMAND_SHELL,
        directInvocation: directInvocation as never,
        timeout: 0
      })
    ).rejects.toThrow()

    expect(spawn).not.toHaveBeenCalled()
  })

  it.each([
    undefined,
    { ...POSIX_COMMAND_SHELL, dialect: 'powershell' as const },
    WINDOWS_POWERSHELL_COMMAND_SHELL
  ])('rejects a missing or contradictory command shell before spawning', async (commandShell) => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'linux'
    })

    await expect(
      manager.start('conv-1', 'echo test', '/workspace', {
        commandShell: commandShell as never,
        timeout: 0
      })
    ).rejects.toThrow()

    expect(spawn).not.toHaveBeenCalled()
  })

  it('decodes split UTF-8 output from running sessions', async () => {
    const child = new MockChildProcess()
    vi.mocked(spawn).mockReturnValue(child as never)

    const result = await manager.start('conv-1', 'echo test', '/workspace', {
      commandShell: PLATFORM_COMMAND_SHELL,
      timeout: 0
    })
    const bytes = Buffer.from('中文.txt\n', 'utf8')

    child.stdout.emit('data', bytes.subarray(0, 2))
    child.stdout.emit('data', bytes.subarray(2))
    child.stdout.emit('end')
    child.stderr.emit('end')
    child.emit('close', 0, null)

    await expect(
      manager.waitForCompletionOrYield('conv-1', result.sessionId, 100)
    ).resolves.toMatchObject({
      kind: 'completed',
      result: {
        status: 'done',
        output: '中文.txt\n',
        exitCode: 0,
        offloaded: false,
        timedOut: false
      }
    })
  })

  it('fails closed and cleans before spawn when an owned package tree drifts', async () => {
    const descriptor = ownedPackageTree()
    mockAssertPackageTree.mockRejectedValueOnce(new Error('package drifted'))

    await expect(
      manager.start('conv-1', 'node script.js', '/workspace', {
        commandShell: PLATFORM_COMMAND_SHELL,
        timeout: 0,
        ownedSkillExecutionPackageTree: descriptor
      })
    ).rejects.toThrow('package drifted')

    expect(spawn).not.toHaveBeenCalled()
    expect(mockCleanupPackageTree).toHaveBeenCalledWith(descriptor)
  })
})

describe('backgroundExecSessionManager utility proxy', () => {
  const resetProxyState = () => {
    const proxy = backgroundExecSessionManager as any
    proxy.stopCompletedSessionReconciliation()
    proxy.host = null
    proxy.hostReady = null
    proxy.shuttingDown = false
    proxy.activeSessions.clear()
    proxy.completedSessions.clear()
    proxy.crashedSessions.clear()
    proxy.pendingRequests.clear()
  }

  beforeEach(() => {
    mockUtilityProcessFork.mockReset()
    mockAssertPackageTree.mockResolvedValue(undefined)
    mockCleanupPackageTree.mockResolvedValue(undefined)
    mockTerminateProcessTree.mockResolvedValue(true)
    resetProxyState()
  })

  afterEach(() => {
    resetProxyState()
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it('returns crashed completion results without starting a fresh utility host', async () => {
    const proxy = backgroundExecSessionManager as any
    proxy.crashedSessions.set('bg_crashed', {
      conversationId: 'conv-1',
      sessionId: 'bg_crashed',
      command: 'pnpm test',
      createdAt: 1,
      lastAccessedAt: 1
    })

    await expect(
      backgroundExecSessionManager.waitForCompletionOrYield('conv-1', 'bg_crashed', 10)
    ).resolves.toEqual({
      kind: 'completed',
      result: {
        status: 'error',
        output: expect.stringContaining('pnpm test'),
        exitCode: null,
        offloaded: false,
        timedOut: false
      }
    })
    expect(mockUtilityProcessFork).not.toHaveBeenCalled()
  })

  it.each([
    ['poll', 'remove'],
    ['log', 'clear']
  ] as const)(
    'allows the owning conversation to %s a completed session before %s',
    async (observation, mutation) => {
      const proxy = backgroundExecSessionManager as any
      const sessionId = `bg_${mutation}`
      proxy.activeSessions.set(sessionId, {
        conversationId: 'conv-1',
        sessionId,
        command: 'pnpm test',
        createdAt: 1,
        lastAccessedAt: 1
      })
      const beforeMutation = vi.fn()
      const request = vi.spyOn(proxy, 'request').mockImplementation(async (method: string) => {
        if (method === 'poll') {
          return {
            status: 'done',
            output: 'done',
            exitCode: 0,
            offloaded: false,
            timedOut: false
          }
        }
        if (method === 'log') {
          return {
            status: 'done',
            output: 'done',
            exitCode: 0,
            offloaded: false,
            timedOut: false,
            totalLength: 4
          }
        }
      })

      await backgroundExecSessionManager[observation]('conv-1', sessionId)
      await expect(
        backgroundExecSessionManager[mutation]('conv-other', sessionId, beforeMutation)
      ).rejects.toThrow(`Session ${sessionId} not found`)
      await backgroundExecSessionManager[mutation]('conv-1', sessionId, beforeMutation)

      expect(beforeMutation).toHaveBeenCalledOnce()
      expect(request).toHaveBeenCalledWith(mutation, ['conv-1', sessionId])
    }
  )

  it('treats killing a completed session as an authorized local no-op', async () => {
    const proxy = backgroundExecSessionManager as any
    proxy.completedSessions.set('bg_completed', {
      conversationId: 'conv-1',
      sessionId: 'bg_completed',
      command: 'pnpm test',
      createdAt: 1,
      lastAccessedAt: 1,
      status: 'done'
    })
    const beforeMutation = vi.fn()
    const request = vi.spyOn(proxy, 'request')

    await expect(
      backgroundExecSessionManager.kill('conv-other', 'bg_completed', beforeMutation)
    ).rejects.toThrow('Session bg_completed not found')
    await expect(
      backgroundExecSessionManager.kill('conv-1', 'bg_completed', beforeMutation)
    ).resolves.toBeUndefined()

    expect(beforeMutation).not.toHaveBeenCalled()
    expect(request).not.toHaveBeenCalled()
    expect(proxy.completedSessions.has('bg_completed')).toBe(true)
  })

  it('preserves completed metadata across host exit and resumes reconciliation after restart', async () => {
    vi.useFakeTimers()
    const proxy = backgroundExecSessionManager as any
    proxy.completedSessions.set('bg_completed', {
      conversationId: 'conv-1',
      sessionId: 'bg_completed',
      command: 'pnpm test',
      createdAt: 1,
      lastAccessedAt: 1,
      status: 'done'
    })
    const firstHost = new MockUtilityProcess()
    const secondHost = new MockUtilityProcess()
    mockUtilityProcessFork.mockReturnValueOnce(firstHost).mockReturnValueOnce(secondHost)

    const firstStart = proxy.startHost()
    await vi.waitFor(() => expect(mockUtilityProcessFork).toHaveBeenCalledTimes(1))
    firstHost.emit('spawn')
    await firstStart
    expect(proxy.completedSessionReconciliationTimer).not.toBeNull()

    firstHost.emit('exit', 1)
    expect(proxy.completedSessions.has('bg_completed')).toBe(true)
    expect(proxy.completedSessionReconciliationTimer).toBeNull()

    const secondStart = proxy.startHost()
    await vi.waitFor(() => expect(mockUtilityProcessFork).toHaveBeenCalledTimes(2))
    secondHost.emit('spawn')
    await secondStart

    expect(proxy.completedSessions.has('bg_completed')).toBe(true)
    expect(proxy.completedSessionReconciliationTimer).not.toBeNull()
  })

  it('reconciles completed ownership after the utility-host cleanup interval', async () => {
    vi.useFakeTimers()
    const proxy = backgroundExecSessionManager as any
    proxy.host = new MockUtilityProcess()
    proxy.activeSessions.set('bg_completed', {
      conversationId: 'conv-1',
      sessionId: 'bg_completed',
      command: 'pnpm test',
      createdAt: 1,
      lastAccessedAt: 1
    })
    const request = vi.spyOn(proxy, 'request').mockImplementation(async (method: string) => {
      if (method === 'poll') {
        return {
          status: 'done',
          output: 'done',
          exitCode: 0,
          offloaded: false,
          timedOut: false
        }
      }
      if (method === 'list') return []
      throw new Error(`Unexpected method: ${method}`)
    })

    await backgroundExecSessionManager.poll('conv-1', 'bg_completed')
    expect(proxy.completedSessions.has('bg_completed')).toBe(true)

    await vi.advanceTimersByTimeAsync(5 * 60 * 1000)

    expect(request).toHaveBeenCalledWith('list', ['conv-1'])
    expect(proxy.completedSessions.has('bg_completed')).toBe(false)
    expect(proxy.completedSessionReconciliationTimer).toBeNull()
  })

  it.each(['clear', 'remove'] as const)(
    'treats %s as idempotent when host TTL cleanup already removed a completed session',
    async (mutation) => {
      const proxy = backgroundExecSessionManager as any
      proxy.completedSessions.set('bg_expired', {
        conversationId: 'conv-1',
        sessionId: 'bg_expired',
        command: 'pnpm test',
        createdAt: 1,
        lastAccessedAt: 1
      })
      const beforeMutation = vi.fn()
      vi.spyOn(proxy, 'request').mockRejectedValue(new Error('Session bg_expired not found'))

      await expect(
        backgroundExecSessionManager[mutation]('conv-1', 'bg_expired', beforeMutation)
      ).resolves.toBeUndefined()

      expect(beforeMutation).toHaveBeenCalledOnce()
      expect(proxy.completedSessions.has('bg_expired')).toBe(false)
    }
  )

  it.each(['clear', 'remove'] as const)(
    'does not hide unrelated utility-host errors during completed-session %s',
    async (mutation) => {
      const proxy = backgroundExecSessionManager as any
      proxy.completedSessions.set('bg_completed', {
        conversationId: 'conv-1',
        sessionId: 'bg_completed',
        command: 'pnpm test',
        createdAt: 1,
        lastAccessedAt: 1
      })
      const transportError = new Error('Utility host transport failed')
      vi.spyOn(proxy, 'request').mockRejectedValue(transportError)

      await expect(backgroundExecSessionManager[mutation]('conv-1', 'bg_completed')).rejects.toBe(
        transportError
      )

      expect(proxy.completedSessions.has('bg_completed')).toBe(true)
    }
  )
})
