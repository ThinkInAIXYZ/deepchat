import { EventEmitter } from 'events'
import fs from 'fs'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('child_process', () => ({
  spawn: vi.fn()
}))

vi.mock('electron', () => ({
  app: {
    getPath: vi.fn((name: string) => {
      if (name === 'home') {
        return process.platform === 'win32' ? 'C:\\Users\\tester' : '/Users/tester'
      }
      return '/tmp'
    })
  }
}))

import { spawn } from 'child_process'
import {
  clearShellEnvironmentCache,
  getShellEnvironment
} from '@/agent/shared/process/shellEnvHelper'

class MockStream extends EventEmitter {}

class MockChild extends EventEmitter {
  stdout = new MockStream()
  stderr = new MockStream()
  kill = vi.fn(() => true)
}

function mockShellStats(): fs.Stats {
  return {
    isFile: () => true,
    isDirectory: () => false
  } as fs.Stats
}

function getMarkers(command: string) {
  const matches = [...command.matchAll(/printf '%s\\n' '([^']+)'/g)].map((match) => match[1])
  return {
    start: matches[0] ?? '',
    end: matches[1] ?? ''
  }
}

describe('shellEnvHelper', () => {
  const originalPlatform = Object.getOwnPropertyDescriptor(process, 'platform')
  const originalEnv = { ...process.env }

  beforeEach(() => {
    clearShellEnvironmentCache()
    process.env = { ...originalEnv }
    vi.spyOn(fs, 'statSync').mockReturnValue(mockShellStats())
    vi.spyOn(fs, 'accessSync').mockReturnValue(undefined)
  })

  afterEach(() => {
    vi.restoreAllMocks()
    clearShellEnvironmentCache()
    process.env = { ...originalEnv }
    if (originalPlatform) {
      Object.defineProperty(process, 'platform', originalPlatform)
    }
  })

  it('falls back to process env on failure and retries instead of caching the failure', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/bin/zsh'
    process.env.PATH = '/usr/bin:/bin'

    vi.mocked(spawn)
      .mockImplementationOnce(() => {
        const child = new MockChild()
        queueMicrotask(() => {
          child.emit('error', new Error('boom'))
        })
        return child as never
      })
      .mockImplementationOnce((_shell, args) => {
        const child = new MockChild()
        const command = String(args?.[3] ?? '')
        const { start, end } = getMarkers(command)

        queueMicrotask(() => {
          child.stdout.emit(
            'data',
            [start, 'PATH=/custom/bin:/usr/local/bin', 'VOLTA_HOME=/Users/tester/.volta', end].join(
              '\n'
            )
          )
          child.emit('exit', 0, null)
          child.emit('close', 0, null)
        })

        return child as never
      })

    const fallbackEnv = await getShellEnvironment()
    expect(fallbackEnv.PATH.split(':')).toEqual(expect.arrayContaining(['/usr/bin', '/bin']))

    const recoveredEnv = await getShellEnvironment()
    expect(spawn).toHaveBeenCalledTimes(2)
    expect(recoveredEnv.VOLTA_HOME).toBe('/Users/tester/.volta')
    expect(recoveredEnv.PATH.split(':')).toEqual(
      expect.arrayContaining(['/custom/bin', '/usr/local/bin', '/usr/bin', '/bin'])
    )
  })

  it('does not pass login flags to a plain sh bootstrap fallback', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/missing/zsh'
    process.env.PATH = '/usr/bin:/bin'
    vi.spyOn(fs, 'statSync').mockImplementation((candidate) => {
      if (String(candidate) === '/bin/sh') {
        return mockShellStats()
      }
      throw new Error('missing')
    })

    vi.mocked(spawn).mockImplementation((shell, args) => {
      const child = new MockChild()
      const command = String(args?.[1] ?? '')
      const { start, end } = getMarkers(command)

      queueMicrotask(() => {
        child.stdout.emit('data', [start, 'PATH=/fallback/bin', end].join('\n'))
        child.emit('exit', 0, null)
        child.emit('close', 0, null)
      })

      expect(shell).toBe('/bin/sh')
      expect(args).toEqual(['-c', expect.any(String)])
      return child as never
    })

    await expect(getShellEnvironment()).resolves.toEqual(
      expect.objectContaining({
        PATH: expect.stringContaining('/fallback/bin')
      })
    )
  })

  it('waits for stdout to finish draining on close when data arrives after exit', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/bin/zsh'
    process.env.PATH = '/usr/bin:/bin'

    vi.mocked(spawn).mockImplementationOnce((_shell, args) => {
      const child = new MockChild()
      const command = String(args?.[3] ?? '')
      const { start, end } = getMarkers(command)

      queueMicrotask(() => {
        child.stdout.emit('data', `${start}\n`)
        child.emit('exit', 0, null)
        child.stdout.emit(
          'data',
          ['PATH=/after-exit/bin', 'VOLTA_HOME=/Users/tester/.volta', end].join('\n')
        )
        child.emit('close', 0, null)
      })

      return child as never
    })

    const env = await getShellEnvironment()
    expect(env.VOLTA_HOME).toBe('/Users/tester/.volta')
    expect(env.PATH.split(':')).toEqual(
      expect.arrayContaining(['/after-exit/bin', '/usr/bin', '/bin'])
    )
  })

  it('decodes multi-byte UTF-8 sequences split across stdout chunks', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/bin/zsh'
    process.env.PATH = '/usr/bin:/bin'

    vi.mocked(spawn).mockImplementationOnce((_shell, args) => {
      const child = new MockChild()
      const command = String(args?.[3] ?? '')
      const { start, end } = getMarkers(command)
      const payload = Buffer.from([start, 'PATH=/Users/用户/.local/bin', end].join('\n'), 'utf8')
      const splitOffset = payload.indexOf(Buffer.from('用', 'utf8')) + 1

      queueMicrotask(() => {
        child.stdout.emit('data', payload.subarray(0, splitOffset))
        child.stdout.emit('data', payload.subarray(splitOffset))
        child.emit('exit', 0, null)
        child.emit('close', 0, null)
      })

      return child as never
    })

    const env = await getShellEnvironment()
    expect(env.PATH.split(':')).toEqual(
      expect.arrayContaining(['/Users/用户/.local/bin', '/usr/bin', '/bin'])
    )
  })

  it('resolves after successful exit with complete markers even if close is withheld', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/bin/zsh'
    process.env.PATH = '/usr/bin:/bin'

    let spawnedChild: MockChild | null = null
    vi.mocked(spawn).mockImplementationOnce((_shell, args) => {
      const child = new MockChild()
      spawnedChild = child
      const command = String(args?.[3] ?? '')
      const { start, end } = getMarkers(command)

      queueMicrotask(() => {
        child.stdout.emit(
          'data',
          [start, 'PATH=/bg-job/bin', 'VOLTA_HOME=/Users/tester/.volta', end].join('\n')
        )
        child.emit('exit', 0, null)
      })

      return child as never
    })

    const env = await getShellEnvironment()
    expect(env.VOLTA_HOME).toBe('/Users/tester/.volta')
    expect(env.PATH.split(':')).toEqual(expect.arrayContaining(['/bg-job/bin', '/usr/bin', '/bin']))
    expect(spawnedChild?.listenerCount('close')).toBe(0)
    expect(spawnedChild?.stdout.listenerCount('data')).toBe(0)
  })

  it('resolves when trailing stdout completes markers after exit without close', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/bin/zsh'
    process.env.PATH = '/usr/bin:/bin'

    vi.mocked(spawn).mockImplementationOnce((_shell, args) => {
      const child = new MockChild()
      const command = String(args?.[3] ?? '')
      const { start, end } = getMarkers(command)

      queueMicrotask(() => {
        child.stdout.emit('data', `${start}\n`)
        child.emit('exit', 0, null)
        child.stdout.emit('data', ['PATH=/late-no-close/bin', end].join('\n'))
      })

      return child as never
    })

    const env = await getShellEnvironment()
    expect(env.PATH.split(':')).toEqual(
      expect.arrayContaining(['/late-no-close/bin', '/usr/bin', '/bin'])
    )
  })

  it('falls back to process env when close arrives without markers', async () => {
    Object.defineProperty(process, 'platform', {
      configurable: true,
      value: 'darwin'
    })
    process.env.SHELL = '/bin/zsh'
    process.env.PATH = '/usr/bin:/bin'

    vi.mocked(spawn).mockImplementationOnce(() => {
      const child = new MockChild()

      queueMicrotask(() => {
        child.stdout.emit('data', 'PATH=/unmarked/bin\n')
        child.emit('exit', 0, null)
        child.emit('close', 0, null)
      })

      return child as never
    })

    const env = await getShellEnvironment()
    expect(env.PATH.split(':')).toEqual(expect.arrayContaining(['/usr/bin', '/bin']))
    expect(env.PATH).not.toContain('/unmarked/bin')
  })
})
