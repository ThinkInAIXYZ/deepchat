import { mkdtempSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

import {
  downloadVerifiedFile,
  resetProbeCacheForTests,
  selectDownloadUrl
} from '../../../src/main/toolchains/downloader'

afterEach(() => {
  resetProbeCacheForTests()
})

describe('toolchain downloader', () => {
  it('classifies a timed-out fetch as timeout instead of cancelled', async () => {
    const destPath = path.join(mkdtempSync(path.join(os.tmpdir(), 'dc-dl-')), 'archive.bin')
    await expect(
      downloadVerifiedFile({
        url: 'https://example.test/node.tar.gz',
        destPath,
        sha256: '0'.repeat(64),
        stallTimeoutMs: 20,
        fetch: (_url, init) =>
          new Promise((_, reject) => {
            init?.signal?.addEventListener(
              'abort',
              () => {
                const error = new Error('aborted')
                error.name = 'AbortError'
                reject(error)
              },
              { once: true }
            )
          })
      })
    ).rejects.toMatchObject({ reason: 'timeout' })
  })

  it('does not wait for a hung official probe past the probe timeout', async () => {
    const official = 'https://nodejs.org/dist/v24.18.0/node.tar.gz'
    const mirror = 'https://npmmirror.com/mirrors/node/v24.18.0/node.tar.gz'
    const started = Date.now()
    const url = await selectDownloadUrl(
      official,
      async (candidate, init) => {
        if (candidate === mirror) return new Response(Buffer.from('x'), { status: 206 })
        return await new Promise((_, reject) => {
          init?.signal?.addEventListener(
            'abort',
            () => {
              const error = new Error('aborted')
              error.name = 'AbortError'
              reject(error)
            },
            { once: true }
          )
        })
      },
      { mirrorUrl: mirror, allowProbe: true, probeTimeoutMs: 40 }
    )
    expect(url).toBe(mirror)
    expect(Date.now() - started).toBeLessThan(1000)
  })

  it.each(['pending', 'rejected'] as const)(
    'selects a download URL when response body cancellation stays %s',
    async (cancellation) => {
      const official = 'https://nodejs.org/dist/v24.18.0/node.tar.gz'
      const mirror = 'https://mirror.example/node.tar.gz'
      const cancelled: string[] = []
      const url = await selectDownloadUrl(
        official,
        async (candidate) =>
          new Response(
            new ReadableStream({
              cancel: () => {
                cancelled.push(candidate)
                return cancellation === 'pending'
                  ? new Promise<void>(() => {})
                  : Promise.reject(new Error('body cancellation failed'))
              }
            }),
            { status: candidate === mirror ? 500 : 206 }
          ),
        { mirrorUrl: mirror, allowProbe: true, probeTimeoutMs: 40 }
      )

      expect(url).toBe(official)
      expect(cancelled.sort()).toEqual([official, mirror].sort())
    },
    1000
  )
})
