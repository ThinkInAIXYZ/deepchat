import { EventEmitter } from 'node:events'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.mock('node:child_process', async (importOriginal) => {
  const actual = await importOriginal<typeof import('node:child_process')>()
  return { ...actual, spawn: vi.fn(actual.spawn) }
})

import { spawn } from 'node:child_process'
import { runGit } from '@/plugin/userPluginSource'

afterEach(() => {
  vi.restoreAllMocks()
})

describe('runGit', () => {
  it('decodes multi-byte UTF-8 sequences split across stdout chunks', async () => {
    const expected = 'refs/heads/测试-branch'
    const fullBuffer = Buffer.from(`${expected}\n`, 'utf8')
    const splitIndex = fullBuffer.indexOf(Buffer.from('测试', 'utf8')) + 1

    vi.mocked(spawn).mockImplementationOnce(() => {
      const child = new EventEmitter() as ReturnType<typeof spawn>
      const stdout = new EventEmitter()
      const stderr = new EventEmitter()
      Object.assign(child, { stdout, stderr })
      queueMicrotask(() => {
        stdout.emit('data', fullBuffer.subarray(0, splitIndex))
        stdout.emit('data', fullBuffer.subarray(splitIndex))
        child.emit('close', 0)
      })
      return child
    })

    const output = await runGit(['rev-parse', 'HEAD'], process.cwd(), new AbortController().signal)
    expect(output).toBe(expected)
  })
})
